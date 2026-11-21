/// Direct Rust port of `reference/vscode/src/vs/workbench/services/search/common/search.ts`,
/// `replace.ts`, and `contrib/search/browser/searchView.ts`.
///
/// Provides:
/// - `PatternInfo` & `TextSearchQuery` (port of `IPatternInfo` & `ITextQuery`)
/// - `LineSearchMatch` & `FileSearchMatch` (port of `ITextSearchMatch` & `IFileMatch`)
/// - `WorkspaceSearchResult` with total match & file counts and `replace_all_in_workspace`
/// - `WorkspaceFileEntry` & `quick_open_files` scored with `sabicode_core::score_item_fuzzy`

use globset::{Glob, GlobMatcher};
use regex::{Regex, RegexBuilder};
use sabicode_core::{FuzzyMatchSpan, score_item_fuzzy};
use std::path::{Path, PathBuf};

/// Port of `IPatternInfo` from `reference/vscode/src/vs/workbench/services/search/common/search.ts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternInfo {
    pub pattern: String,
    pub is_reg_exp: bool,
    pub is_case_sensitive: bool,
    pub is_word_match: bool,
}

impl PatternInfo {
    pub fn new(pattern: impl Into<String>) -> Self {
        Self {
            pattern: pattern.into(),
            is_reg_exp: false,
            is_case_sensitive: false,
            is_word_match: false,
        }
    }

    /// Ports `strings.createRegExp` used by `SearchModel` and `ReplacePattern` in VS Code.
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
            format!(r"\b(?:{})\b", base_expr)
        } else {
            base_expr
        };
        RegexBuilder::new(&expr)
            .case_insensitive(!self.is_case_sensitive)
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
    pub max_results: usize,
}

impl TextSearchQuery {
    pub fn new(pattern: PatternInfo) -> Self {
        Self {
            content_pattern: pattern,
            include_pattern: None,
            exclude_pattern: None,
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

/// Always-excluded folders (VS Code's `files.exclude` / `search.exclude` defaults). Everything else is
/// governed by the workspace's `.gitignore` / `.ignore` files, like VS Code's ripgrep-backed search.
const DEFAULT_EXCLUDED_DIRS: &[&str] = &[".git", "node_modules", "bower_components", ".vscode-test"];

const BINARY_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "ico", "woff", "woff2", "ttf", "otf", "eot", "pdf", "zip",
    "tar", "gz", "7z", "exe", "dll", "so", "dylib", "pdb", "rlib", "rmeta", "o", "obj", "wasm",
    "mp3", "mp4", "webm", "ogg", "wav",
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

/// Walks the workspace and collects all searchable text files, sorted by relative path.
///
/// Honors `.gitignore`, `.ignore` and `.git/info/exclude` (via the `ignore` crate that powers ripgrep),
/// includes dotfiles like VS Code does, and never follows symlinks (so link cycles cannot hang the walk).
pub fn index_workspace_files(root: &Path, max_files: usize) -> Vec<WorkspaceFileEntry> {
    let mut entries = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            !(is_dir && e.file_name().to_str().is_some_and(is_ignored_dir))
        })
        .build();

    for dent in walker.flatten() {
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
        if is_binary_path(&path) || name == "Cargo.lock" || name.ends_with(".sabicode-tmp") {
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

fn compile_optional_glob(pattern: Option<&str>) -> Option<GlobMatcher> {
    let pat = pattern?.trim();
    if pat.is_empty() {
        return None;
    }
    Glob::new(pat).ok().map(|g| g.compile_matcher())
}

/// Executes a full-text workspace search matching VS Code's `TextSearchEngine` behavior.
pub fn search_workspace(
    root: &Path,
    files: &[WorkspaceFileEntry],
    query: &TextSearchQuery,
) -> Result<WorkspaceSearchResult, String> {
    let regex = query.content_pattern.build_regex()?;
    let include_matcher = compile_optional_glob(query.include_pattern.as_deref());
    let exclude_matcher = compile_optional_glob(query.exclude_pattern.as_deref());

    let mut file_matches = Vec::new();
    let mut total_matches = 0;
    let mut limit_hit = false;

    let candidates: Vec<WorkspaceFileEntry>;
    let slice = if files.is_empty() {
        candidates = index_workspace_files(root, 5000);
        &candidates
    } else {
        files
    };

    for entry in slice {
        if let Some(ref inc) = include_matcher {
            if !inc.is_match(&entry.relative_path) && !inc.is_match(&entry.file_name) {
                continue;
            }
        }
        if let Some(ref exc) = exclude_matcher {
            if exc.is_match(&entry.relative_path) || exc.is_match(&entry.file_name) {
                continue;
            }
        }

        // Decode via BOM detection so UTF-16 files are searchable too.
        let Ok(decoded) = sabicode_fs::read_text_file(&entry.path) else {
            continue;
        };
        let content = decoded.text;

        let mut matches_in_file = Vec::new();

        for (line_idx, line) in content.lines().enumerate() {
            for m in regex.find_iter(line) {
                let byte_start = m.start();
                let byte_end = m.end();
                let col_start = line[..byte_start].chars().count();
                let match_str = &line[byte_start..byte_end];
                let col_end = col_start + match_str.chars().count();

                let before_raw = line[..byte_start].trim_start();
                let preview_before = if before_raw.chars().count() > 36 {
                    let skip = before_raw.chars().count() - 36;
                    format!("…{}", before_raw.chars().skip(skip).collect::<String>())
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

                total_matches += 1;
                if total_matches >= query.max_results {
                    limit_hit = true;
                    break;
                }
            }
            if limit_hit {
                break;
            }
        }

        if !matches_in_file.is_empty() {
            file_matches.push(FileSearchMatch {
                path: entry.path.clone(),
                relative_path: entry.relative_path.clone(),
                file_name: entry.file_name.clone(),
                dir_display: entry.dir_display.clone(),
                matches: matches_in_file,
                expanded: true,
            });
        }

        if limit_hit {
            break;
        }
    }

    Ok(WorkspaceSearchResult {
        file_matches,
        total_matches,
        limit_hit,
    })
}

/// Replaces all occurrences matching `pattern` in a single file atomically (supporting `$1`, `$2` capture groups when `is_reg_exp` is enabled).
pub fn replace_in_file(
    path: &Path,
    pattern: &PatternInfo,
    replacement: &str,
) -> Result<usize, String> {
    let regex = pattern.build_regex()?;
    let decoded = sabicode_fs::read_text_file(path).map_err(|e| e.to_string())?;
    let content = decoded.text;
    let count = regex.find_iter(&content).count();
    if count == 0 {
        return Ok(0);
    }

    let updated = if pattern.is_reg_exp {
        regex.replace_all(&content, replacement).into_owned()
    } else {
        regex
            .replace_all(&content, regex::NoExpand(replacement))
            .into_owned()
    };

    // Preserve the file's original encoding / BOM (previously every file was rewritten as plain UTF-8).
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
    }

    #[test]
    fn test_search_and_replace_in_temp_workspace() {
        let temp_dir = std::env::temp_dir().join("sabicode_search_test");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let file_a = temp_dir.join("alpha.rs");
        let file_b = temp_dir.join("beta.rs");
        fs::write(&file_a, "fn hello_world() {\n    println!(\"hello\");\n}\n").unwrap();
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
        assert!(updated_a.contains("fn hi_world()"));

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
