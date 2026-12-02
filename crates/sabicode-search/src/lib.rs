/// Direct Rust port of `reference/vscode/src/vs/workbench/services/search/common/search.ts`,
/// `replace.ts`, `base/common/search.ts`, and `contrib/search/browser/searchView.ts`.
///
/// Provides:
/// - `PatternInfo` & `TextSearchQuery` (port of `IPatternInfo` & `ITextQuery`, multi-glob include/exclude,
///   preserve case, ignore-files toggle, cancellation)
/// - `LineSearchMatch` & `FileSearchMatch` (port of `ITextSearchMatch` & `IFileMatch`)
/// - Parallel, cancellable `search_workspace` & `replace_all_in_workspace`
/// - `WorkspaceFileEntry` & `quick_open_files` scored with `sabicode_core::score_item_fuzzy`
mod replace;

pub use replace::{ReplacePattern, build_replace_string_with_case_preserved};

use globset::{Glob, GlobSet, GlobSetBuilder};
use regex::{Captures, Regex, RegexBuilder};
use sabicode_core::{FuzzyMatchSpan, score_item_fuzzy};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Maximum file size scanned during workspace text search (4 MiB, preventing giant logs/dumps from spiking RAM).
const MAX_SEARCH_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Bytes sniffed for NUL (`0x00`) to skip extensionless or unlisted binary files.
const BINARY_SNIFF_BYTES: usize = 8192;

/// Port of `IPatternInfo` from `reference/vscode/src/vs/workbench/services/search/common/search.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternInfo {
    pub pattern: String,
    pub is_reg_exp: bool,
    pub is_case_sensitive: bool,
    pub is_word_match: bool,
    pub preserve_case: bool,
}

impl PatternInfo {
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            is_reg_exp: false,
            is_case_sensitive: false,
            is_word_match: false,
            preserve_case: false,
        }
    }

    /// Ports `strings.createRegExp` used by `SearchModel` and `ReplacePattern` in VS Code.
    /// Always sets `.multi_line(true)` so `^` and `$` behave identically in search and replace.
    pub fn build_regex(&self) -> Result<Regex, String> {
        if self.pattern.is_empty() {
            return Err("Empty search pattern".to_string());
        }
        let base_expr = if self.is_reg_exp {
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        let expr = if self.is_word_match {
            if self.is_reg_exp {
                format!(r"\b(?:{})\b", base_expr)
            } else {
                // Only add `\b` on sides that actually begin/end with a word character so symbols like
                // `$foo` or `c++` still match cleanly under Whole Word.
                let start_word = self
                    .pattern
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                let end_word = self
                    .pattern
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                format!(
                    "{}(?:{}){}",
                    if start_word { r"\b" } else { "" },
                    base_expr,
                    if end_word { r"\b" } else { "" }
                )
            }
        } else {
            base_expr
        };
        // `crlf`: `^` and `$` also match next to `\r\n`, so a replace runs on the file as it is.
        RegexBuilder::new(&expr)
            .case_insensitive(!self.is_case_sensitive)
            .multi_line(true)
            .crlf(true)
            .unicode(true)
            .build()
            .map_err(|e| e.to_string())
    }
}

/// Port of `ITextQuery` from `reference/vscode/src/vs/workbench/services/search/common/search.ts`.
#[derive(Debug, Clone)]
pub struct TextSearchQuery {
    pub content_pattern: PatternInfo,
    pub include_pattern: Option<String>,
    pub exclude_pattern: Option<String>,
    pub use_ignore_files: bool,
    pub max_results: usize,
}

impl TextSearchQuery {
    pub fn new(pattern: PatternInfo) -> Self {
        Self {
            content_pattern: pattern,
            include_pattern: None,
            exclude_pattern: None,
            use_ignore_files: true,
            max_results: 2000,
        }
    }
}

/// Port of `ITextSearchMatch` from `reference/vscode/src/vs/workbench/services/search/common/search.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineSearchMatch {
    /// 0-based line number in the file.
    pub line_number: usize,
    /// 0-based character column start.
    pub column_start: usize,
    /// 0-based character column end.
    pub column_end: usize,
    /// Leading trimmed preview text before the matched span.
    pub preview_before: String,
    /// Exact matched substring.
    pub preview_match: String,
    /// Trailing preview text after the matched span.
    pub preview_after: String,
}

/// Port of `IFileMatch` from `reference/vscode/src/vs/workbench/services/search/common/search.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSearchMatch {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub dir_display: String,
    pub matches: Vec<LineSearchMatch>,
    pub expanded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceSearchResult {
    pub file_matches: Vec<FileSearchMatch>,
    pub total_matches: usize,
    pub limit_hit: bool,
}

/// Indexed workspace file entry for `Ctrl+P` Quick Open (`FileQuickAccessProvider`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFileEntry {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub dir_display: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickOpenFileMatch {
    pub entry: WorkspaceFileEntry,
    pub score: i32,
    pub label_matches: Vec<FuzzyMatchSpan>,
    pub description_matches: Vec<FuzzyMatchSpan>,
}

/// Always-excluded folders (VS Code's `files.exclude` / `search.exclude` defaults when ignore files are active).
const DEFAULT_EXCLUDED_DIRS: &[&str] = &[".git", "node_modules", "bower_components", ".vscode-test"];

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "woff", "woff2", "ttf", "otf", "eot", "pdf", "zip",
    "tar", "gz", "7z", "exe", "dll", "so", "dylib", "pdb", "rlib", "rmeta", "o", "obj", "wasm",
    "mp3", "mp4", "webm", "ogg", "wav", "sqlite", "db", "pyc", "class", "jar",
];

fn is_ignored_dir(name: &str) -> bool {
    DEFAULT_EXCLUDED_DIRS.contains(&name)
}

fn is_binary_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| BINARY_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Checks file size and sniffs the first 8 KiB for NUL bytes (ignoring UTF-16 BOM files).
fn is_searchable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() > MAX_SEARCH_FILE_BYTES {
        return false;
    }
    if meta.len() == 0 {
        return true;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut buf = [0u8; BINARY_SNIFF_BYTES];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    let slice = &buf[..n];
    // UTF-16 LE / BE BOM files legitimately contain NUL bytes.
    if slice.starts_with(&[0xFF, 0xFE]) || slice.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    !slice.contains(&0)
}

/// Walks the workspace and collects all searchable text files, sorted by relative path.
/// Honors `.gitignore`, `.ignore`, and `.git/info/exclude`.
pub fn index_workspace_files(root: &Path, max_files: usize) -> Vec<WorkspaceFileEntry> {
    index_workspace_files_with_options(root, max_files, true)
}

/// Indexes multiple workspace root folders (multi-root `.code-workspace`).
/// When `roots.len() > 1`, prefixes each entry's `relative_path` and `dir_display` with its folder name.
pub fn index_workspace_roots(
    roots: &[(PathBuf, String)],
    max_files: usize,
    use_ignore_files: bool,
) -> Vec<WorkspaceFileEntry> {
    if roots.len() == 1 {
        return index_workspace_files_with_options(&roots[0].0, max_files, use_ignore_files);
    }
    let mut out = Vec::new();
    let per_root = (max_files / roots.len().max(1)).max(500);
    for (root_path, folder_name) in roots {
        if out.len() >= max_files {
            break;
        }
        let budget = per_root.min(max_files.saturating_sub(out.len()));
        for mut e in index_workspace_files_with_options(root_path, budget, use_ignore_files) {
            e.relative_path = format!("{folder_name}/{}", e.relative_path);
            e.dir_display = if e.dir_display.is_empty() {
                folder_name.clone()
            } else {
                format!("{folder_name}/{}", e.dir_display)
            };
            out.push(e);
        }
    }
    out
}

/// Like [`index_workspace_files`], with `use_ignore_files` controlling `.gitignore` / default directory excludes.
pub fn index_workspace_files_with_options(
    root: &Path,
    max_files: usize,
    use_ignore_files: bool,
) -> Vec<WorkspaceFileEntry> {
    let mut entries = Vec::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .git_ignore(use_ignore_files)
        .git_global(use_ignore_files)
        .git_exclude(use_ignore_files)
        .ignore(use_ignore_files)
        .parents(use_ignore_files)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            if !is_dir {
                return true;
            }
            let name = e.file_name().to_str().unwrap_or("");
            if name == ".git" {
                return false;
            }
            !(use_ignore_files && is_ignored_dir(name))
        });

    for dent in builder.build().flatten() {
        if entries.len() >= max_files {
            break;
        }
        if !dent.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = dent.into_path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_binary_path(&path) || name.ends_with(".sabicode-tmp") {
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let file_name = name.to_string();
        let dir_display = Path::new(&rel)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("")
            .to_string();
        entries.push(WorkspaceFileEntry {
            path,
            relative_path: rel,
            file_name,
            dir_display,
        });
    }
    entries.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    entries
}

/// Scores and ranks workspace files for `Ctrl+P` Quick Open using VS Code's `score_item_fuzzy`.
pub fn quick_open_files(
    files: &[WorkspaceFileEntry],
    query: &str,
    limit: usize,
) -> Vec<QuickOpenFileMatch> {
    let query_trimmed = query.trim();
    if query_trimmed.is_empty() {
        return files
            .iter()
            .take(limit)
            .map(|entry| QuickOpenFileMatch {
                entry: entry.clone(),
                score: 0,
                label_matches: Vec::new(),
                description_matches: Vec::new(),
            })
            .collect();
    }

    let mut matches: Vec<QuickOpenFileMatch> = files
        .iter()
        .filter_map(|entry| {
            let dir_opt = if entry.dir_display.is_empty() {
                None
            } else {
                Some(entry.dir_display.as_str())
            };
            let item_score = score_item_fuzzy(
                &entry.file_name,
                dir_opt,
                Some(&entry.relative_path),
                query_trimmed,
                true,
            );
            if item_score.score > 0 {
                Some(QuickOpenFileMatch {
                    entry: entry.clone(),
                    score: item_score.score,
                    label_matches: item_score.label_matches,
                    description_matches: item_score.description_matches,
                })
            } else {
                None
            }
        })
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.entry.file_name.len().cmp(&b.entry.file_name.len()))
            .then_with(|| a.entry.relative_path.cmp(&b.entry.relative_path))
    });
    matches.truncate(limit);
    matches
}

/// Splits a VS Code `files to include` / `files to exclude` pattern list on commas outside `{...}` braces
/// (`splitGlobAware` in `reference/vscode/src/vs/base/common/glob.ts`).
fn split_glob_aware(pattern: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (i, ch) in pattern.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let s = pattern[start..i].trim();
                if !s.is_empty() {
                    parts.push(s);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = pattern[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// Compiled VS Code glob list with positive and `!negated` entries.
struct MultiGlob {
    positive: Option<GlobSet>,
    negative: Option<GlobSet>,
}

impl MultiGlob {
    fn compile(pattern: Option<&str>) -> Result<Option<Self>, String> {
        let Some(raw) = pattern.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let mut pos = GlobSetBuilder::new();
        let mut neg = GlobSetBuilder::new();
        let mut has_pos = false;
        let mut has_neg = false;
        for part in split_glob_aware(raw) {
            let (is_neg, body) = match part.strip_prefix('!') {
                Some(rest) => (true, rest.trim()),
                None => (false, part),
            };
            let clean = body
                .trim_start_matches("./")
                .trim_start_matches(".\\")
                .replace('\\', "/");
            if clean.is_empty() {
                continue;
            }
            let target = if is_neg {
                has_neg = true;
                &mut neg
            } else {
                has_pos = true;
                &mut pos
            };
            // Expand VS Code shorthand: `src` matches `src`, `src/**`, `**/src/**`; `*.rs` matches `**/*.rs`.
            let candidates = if clean.ends_with('/') {
                let trimmed = clean.trim_end_matches('/');
                vec![format!("{trimmed}/**"), format!("**/{trimmed}/**")]
            } else if !clean.contains('/') {
                if clean.contains('*') || clean.contains('?') || clean.contains('[') || clean.contains('{') {
                    vec![clean.clone(), format!("**/{clean}")]
                } else {
                    // Could be a filename (`Cargo.toml`) or folder name (`src`).
                    vec![
                        clean.clone(),
                        format!("**/{clean}"),
                        format!("{clean}/**"),
                        format!("**/{clean}/**"),
                    ]
                }
            } else if clean.ends_with('*') || clean.contains('.') {
                vec![clean.clone(), format!("**/{clean}")]
            } else {
                vec![clean.clone(), format!("{clean}/**"), format!("**/{clean}/**")]
            };
            for c in candidates {
                let g = Glob::new(&c).map_err(|e| format!("Invalid glob '{part}': {e}"))?;
                target.add(g);
            }
        }
        Ok(Some(Self {
            positive: has_pos.then(|| pos.build().map_err(|e| e.to_string())).transpose()?,
            negative: has_neg.then(|| neg.build().map_err(|e| e.to_string())).transpose()?,
        }))
    }

    fn matches_include(&self, rel: &str, name: &str) -> bool {
        let neg_hit = self
            .negative
            .as_ref()
            .is_some_and(|n| n.is_match(rel) || n.is_match(name));
        if neg_hit {
            return false;
        }
        match &self.positive {
            Some(p) => p.is_match(rel) || p.is_match(name),
            None => true,
        }
    }

    fn matches_exclude(&self, rel: &str, name: &str) -> bool {
        let neg_hit = self
            .negative
            .as_ref()
            .is_some_and(|n| n.is_match(rel) || n.is_match(name));
        if neg_hit {
            return false;
        }
        self.positive
            .as_ref()
            .is_some_and(|p| p.is_match(rel) || p.is_match(name))
    }
}

/// Scans a single file for matches of `regex`.
fn search_one_file(entry: &WorkspaceFileEntry, regex: &Regex, max_in_file: usize) -> Option<FileSearchMatch> {
    if !is_searchable_file(&entry.path) {
        return None;
    }
    let decoded = sabicode_fs::read_text_file(&entry.path).ok()?;
    let content = decoded.text;
    let mut matches_in_file = Vec::new();

    for (line_idx, line) in content.lines().enumerate() {
        let mut last_byte = 0;
        let mut last_char = 0;
        for m in regex.find_iter(line) {
            let byte_start = m.start();
            let byte_end = m.end();
            last_char += line[last_byte..byte_start].chars().count();
            let col_start = last_char;
            let match_str = &line[byte_start..byte_end];
            let match_chars = match_str.chars().count();
            last_char += match_chars;
            last_byte = byte_end;
            let col_end = last_char;

            let before_raw = line[..byte_start].trim_start();
            let before_len = before_raw.chars().count();
            let preview_before = if before_len > 36 {
                format!("…{}", before_raw.chars().skip(before_len - 36).collect::<String>())
            } else {
                before_raw.to_string()
            };

            let after_raw = line[byte_end..].trim_end();
            let preview_after = if after_raw.chars().count() > 60 {
                format!("{}…", after_raw.chars().take(60).collect::<String>())
            } else {
                after_raw.to_string()
            };

            matches_in_file.push(LineSearchMatch {
                line_number: line_idx,
                column_start: col_start,
                column_end: col_end,
                preview_before,
                preview_match: match_str.to_string(),
                preview_after,
            });
            if matches_in_file.len() >= max_in_file {
                break;
            }
        }
        if matches_in_file.len() >= max_in_file {
            break;
        }
    }

    if matches_in_file.is_empty() {
        None
    } else {
        Some(FileSearchMatch {
            path: entry.path.clone(),
            relative_path: entry.relative_path.clone(),
            file_name: entry.file_name.clone(),
            dir_display: entry.dir_display.clone(),
            matches: matches_in_file,
            expanded: true,
        })
    }
}

/// Executes a parallel full-text workspace search matching VS Code's `TextSearchEngine` behavior.
pub fn search_workspace(
    root: &Path,
    files: &[WorkspaceFileEntry],
    query: &TextSearchQuery,
) -> Result<WorkspaceSearchResult, String> {
    let never_cancel = AtomicBool::new(false);
    search_workspace_cancellable(root, files, query, &never_cancel)
}

/// Like [`search_workspace_cancellable`], searching across multiple workspace roots when `use_ignore_files == false`.
pub fn search_workspace_roots_cancellable(
    roots: &[(PathBuf, String)],
    files: &[WorkspaceFileEntry],
    query: &TextSearchQuery,
    cancelled: &AtomicBool,
) -> Result<WorkspaceSearchResult, String> {
    let candidates: Vec<WorkspaceFileEntry>;
    let slice = if files.is_empty() || !query.use_ignore_files {
        candidates = index_workspace_roots(roots, 10_000, query.use_ignore_files);
        &candidates
    } else {
        files
    };
    let primary = roots.first().map(|(p, _)| p.as_path()).unwrap_or_else(|| Path::new("."));
    search_workspace_cancellable(primary, slice, query, cancelled)
}

/// Like [`search_workspace`], aborting promptly when `cancelled` becomes `true`.
pub fn search_workspace_cancellable(
    root: &Path,
    files: &[WorkspaceFileEntry],
    query: &TextSearchQuery,
    cancelled: &AtomicBool,
) -> Result<WorkspaceSearchResult, String> {
    let regex = query.content_pattern.build_regex()?;
    let include_matcher = MultiGlob::compile(query.include_pattern.as_deref())?;
    let exclude_matcher = MultiGlob::compile(query.exclude_pattern.as_deref())?;

    let candidates: Vec<WorkspaceFileEntry>;
    let slice = if files.is_empty() || !query.use_ignore_files {
        candidates = index_workspace_files_with_options(root, 10_000, query.use_ignore_files);
        &candidates
    } else {
        files
    };

    let filtered: Vec<&WorkspaceFileEntry> = slice
        .iter()
        .filter(|entry| {
            if let Some(ref inc) = include_matcher
                && !inc.matches_include(&entry.relative_path, &entry.file_name)
            {
                return false;
            }
            if let Some(ref exc) = exclude_matcher
                && exc.matches_exclude(&entry.relative_path, &entry.file_name)
            {
                return false;
            }
            true
        })
        .collect();

    if filtered.is_empty() || cancelled.load(Ordering::Relaxed) {
        return Ok(WorkspaceSearchResult::default());
    }

    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(8)
        .min(filtered.len());

    let raw_results: Vec<FileSearchMatch> = if threads <= 1 || filtered.len() < 16 {
        let mut out = Vec::new();
        let mut count = 0usize;
        for entry in filtered {
            if cancelled.load(Ordering::Relaxed) || count >= query.max_results {
                break;
            }
            if let Some(fm) = search_one_file(entry, &regex, query.max_results - count) {
                count += fm.matches.len();
                out.push(fm);
            }
        }
        out
    } else {
        let chunk = filtered.len().div_ceil(threads);
        let regex_ref = &regex;
        let max_per_file = query.max_results.max(1);
        std::thread::scope(|s| {
            let handles: Vec<_> = filtered
                .chunks(chunk)
                .map(|part| {
                    s.spawn(move || {
                        let mut local = Vec::new();
                        for entry in part {
                            if cancelled.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Some(fm) = search_one_file(entry, regex_ref, max_per_file) {
                                local.push(fm);
                            }
                        }
                        local
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        })
    };

    let mut file_matches = Vec::new();
    let mut total_matches = 0;
    let mut limit_hit = false;
    for mut fm in raw_results {
        if total_matches >= query.max_results {
            limit_hit = true;
            break;
        }
        let room = query.max_results - total_matches;
        if fm.matches.len() > room {
            fm.matches.truncate(room);
            limit_hit = true;
        }
        total_matches += fm.matches.len();
        file_matches.push(fm);
    }

    Ok(WorkspaceSearchResult {
        file_matches,
        total_matches,
        limit_hit,
    })
}

/// Replaces all occurrences matching `pattern` in a single file atomically (preserving encoding/BOM and
/// line endings, with VS Code's replace patterns: groups, case operations and Preserve Case).
pub fn replace_in_file(
    path: &Path,
    pattern: &PatternInfo,
    replacement: &str,
) -> Result<usize, String> {
    let regex = pattern.build_regex()?;
    let decoded = sabicode_fs::read_text_file(path).map_err(|e| e.to_string())?;
    let replace = if pattern.is_reg_exp {
        ReplacePattern::parse(replacement)
    } else {
        ReplacePattern::from_static(replacement)
    };

    let mut count = 0usize;
    let updated = regex
        .replace_all(&decoded.text, |caps: &Captures| {
            count += 1;
            replace.build_from_captures(caps, pattern.preserve_case)
        })
        .into_owned();

    if count == 0 {
        return Ok(0);
    }

    sabicode_fs::write_text_file_atomic(path, &updated, decoded.encoding)
        .map_err(|e| e.to_string())?;
    Ok(count)
}

/// Replaces all matches across all `FileSearchMatch` items in the workspace.
/// Returns `(total_replacements, files_modified)`.
pub fn replace_all_in_workspace(
    file_matches: &[FileSearchMatch],
    pattern: &PatternInfo,
    replacement: &str,
) -> Result<(usize, usize), String> {
    let mut total_replacements = 0;
    let mut files_modified = 0;

    for fm in file_matches {
        let count = replace_in_file(&fm.path, pattern, replacement)?;
        if count > 0 {
            total_replacements += count;
            files_modified += 1;
        }
    }

    Ok((total_replacements, files_modified))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_pattern_info_case_word_and_regex() {
        let mut pat = PatternInfo::new("foo");
        let re_insensitive = pat.build_regex().unwrap();
        assert!(re_insensitive.is_match("FOO_BAR"));

        pat.is_case_sensitive = true;
        let re_sensitive = pat.build_regex().unwrap();
        assert!(!re_sensitive.is_match("FOO_BAR"));
        assert!(re_sensitive.is_match("foo_bar"));

        pat.is_word_match = true;
        let re_word = pat.build_regex().unwrap();
        assert!(!re_word.is_match("foobar"));
        assert!(re_word.is_match("foo bar"));

        // Non-word leading char under Whole Word (`$foo`) still matches.
        let mut sym = PatternInfo::new("$foo");
        sym.is_word_match = true;
        let re_sym = sym.build_regex().unwrap();
        assert!(re_sym.is_match("let x = $foo + 1"));
        assert!(!re_sym.is_match("let x = $foobar"));
    }

    #[test]
    fn test_preserve_case_and_multi_glob() {
        let preserve_case_replace = |m: &str, r: &str| build_replace_string_with_case_preserved(&[m], r);
        assert_eq!(preserve_case_replace("FOO", "bar"), "BAR");
        assert_eq!(preserve_case_replace("Foo", "bar"), "Bar");
        assert_eq!(preserve_case_replace("foo", "Bar"), "bar");
        assert_eq!(preserve_case_replace("foo_Bar", "baz_qux"), "baz_Qux");

        let inc = MultiGlob::compile(Some("*.rs, !**/skip/**")).unwrap().unwrap();
        assert!(inc.matches_include("src/main.rs", "main.rs"));
        assert!(!inc.matches_include("src/skip/main.rs", "main.rs"));
        assert!(!inc.matches_include("README.md", "README.md"));

        let folder = MultiGlob::compile(Some("crates")).unwrap().unwrap();
        assert!(folder.matches_include("crates/sabicode/src/main.rs", "main.rs"));
    }

    #[test]
    fn test_search_and_replace_in_temp_workspace() {
        let temp_dir = std::env::temp_dir().join("sabicode_search_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let file_a = temp_dir.join("alpha.rs");
        let file_b = temp_dir.join("beta.rs");
        fs::write(&file_a, "fn hello_world() {\r\n    println!(\"hello\");\r\n}\r\n").unwrap();
        fs::write(&file_b, "pub const HELLO: &str = \"hello\";\n").unwrap();

        let indexed = index_workspace_files(&temp_dir, 100);
        assert_eq!(indexed.len(), 2);

        let mut pat = PatternInfo::new("hello");
        pat.is_case_sensitive = true;
        let query = TextSearchQuery::new(pat.clone());
        let res = search_workspace(&temp_dir, &indexed, &query).unwrap();
        assert_eq!(res.total_matches, 3);
        assert_eq!(res.file_matches.len(), 2);

        let (replaced, modified) =
            replace_all_in_workspace(&res.file_matches, &pat, "hi").unwrap();
        assert_eq!(replaced, 3);
        assert_eq!(modified, 2);

        let updated_a = fs::read_to_string(&file_a).unwrap();
        assert!(updated_a.contains("fn hi_world()\r\n") || updated_a.contains("fn hi_world() {\r\n"));

        // Anchor `$` matches identically on CRLF in search & replace.
        let mut eol_pat = PatternInfo::new(r"\);$");
        eol_pat.is_reg_exp = true;
        let eol_res = search_workspace(&temp_dir, &indexed, &TextSearchQuery::new(eol_pat.clone())).unwrap();
        assert_eq!(eol_res.total_matches, 1);
        let (rep_eol, _) = replace_all_in_workspace(&eol_res.file_matches, &eol_pat, "); // ok").unwrap();
        assert_eq!(rep_eol, 1);

        // Mixed line endings stay as they were; groups next to word characters expand like VS Code.
        let mixed = temp_dir.join("mixed.txt");
        fs::write(&mixed, "a\r\nb\nfoo_1\n").unwrap();
        let mut mixed_pat = PatternInfo::new(r"foo_(\d)$");
        mixed_pat.is_reg_exp = true;
        replace_in_file(&mixed, &mixed_pat, "$1_v2").unwrap();
        assert_eq!(fs::read_to_string(&mixed).unwrap(), "a\r\nb\n1_v2\n");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_index_honors_gitignore_and_replace_keeps_encoding() {
        let temp_dir = std::env::temp_dir().join(format!("sabicode_search_ign_{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("vendor")).unwrap();
        fs::create_dir_all(temp_dir.join("src")).unwrap();
        fs::write(temp_dir.join(".gitignore"), "/vendor/\n").unwrap();
        fs::write(temp_dir.join("vendor/skip.rs"), "needle\n").unwrap();
        let bom_file = temp_dir.join("src/keep.rs");
        sabicode_fs::write_text_file_atomic(&bom_file, "needle\n", sabicode_fs::TextEncoding::Utf16Le)
            .unwrap();

        let indexed = index_workspace_files(&temp_dir, 100);
        let rels: Vec<&str> = indexed.iter().map(|e| e.relative_path.as_str()).collect();
        assert!(rels.contains(&"src/keep.rs"));
        assert!(rels.contains(&".gitignore"), "dotfiles are indexed like VS Code");
        assert!(!rels.contains(&"vendor/skip.rs"), "gitignored paths are excluded");

        let pat = PatternInfo::new("needle");
        let res = search_workspace(&temp_dir, &indexed, &TextSearchQuery::new(pat.clone())).unwrap();
        assert_eq!(res.total_matches, 1, "UTF-16 files are searchable");
        replace_all_in_workspace(&res.file_matches, &pat, "pin").unwrap();
        let after = sabicode_fs::read_text_file(&bom_file).unwrap();
        assert_eq!(after.encoding, sabicode_fs::TextEncoding::Utf16Le);
        assert_eq!(after.text, "pin\n");

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
