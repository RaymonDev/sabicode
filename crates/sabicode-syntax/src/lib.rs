//! Language registry & syntax highlighting:
//! - Scans VS Code built-in extensions (`reference/vscode/extensions/*/package.json`) for languages,
//!   `language-configuration.json` comment tokens and `.tmLanguage.json` grammars.
//! - Real TextMate tokenization via the [`textmate`] engine (port of `vscode-textmate`).
//! - A fast heuristic tokenizer (`highlight_line`) used only as a fallback for languages without a grammar
//!   and for lines the TextMate tokenizer has not reached yet.
//! - Brace-based code folding regions (`src/vs/editor/contrib/folding`).

pub mod textmate;

use sabicode_core::parse_jsonc;
use sabicode_theme::{Rgba, VsCodeTheme};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use textmate::{GrammarRegistry, Token};

/// An auto-closing pair from `language-configuration.json` (`autoClosingPairs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoClosingPair {
    pub open: String,
    pub close: String,
    /// Scopes where this pair should not auto-close (`"string"`, `"comment"`).
    #[serde(default)]
    pub not_in: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageInfo {
    pub id: String,
    pub name: String,
    pub extensions: Vec<String>,
    /// `comments.lineComment` from the language's `language-configuration.json` (empty = none).
    pub line_comment: String,
    /// `comments.blockComment` (start and end token).
    #[serde(default)]
    pub block_comment: Option<(String, String)>,
    pub grammar_path: Option<PathBuf>,
    /// TextMate root scope of the language's grammar (e.g. `source.rust`).
    #[serde(default)]
    pub scope_name: Option<String>,
    /// Bracket pairs (`brackets` from `language-configuration.json`).
    #[serde(default)]
    pub brackets: Vec<(String, String)>,
    /// Explicitly colorized bracket pairs (`colorizedBracketPairs` from `language-configuration.json`).
    /// `None` means use `brackets` minus `("<", ">")` (matching VS Code's `LanguageBracketsConfiguration`).
    #[serde(default)]
    pub colorized_bracket_pairs: Option<Vec<(String, String)>>,
    /// Auto-closing pairs (`autoClosingPairs` from `language-configuration.json`).
    #[serde(default)]
    pub auto_closing_pairs: Vec<AutoClosingPair>,
    /// Surrounding pairs (`surroundingPairs` from `language-configuration.json`).
    #[serde(default)]
    pub surrounding_pairs: Vec<(String, String)>,
    /// Characters after the caret that allow auto-closing (`autoCloseBefore`).
    #[serde(default)]
    pub auto_close_before: Option<String>,
    /// `folding.offSide` from `language-configuration.json`: blank lines at the end of a block belong to
    /// the next block (Python, YAML).
    #[serde(default)]
    pub folding_off_side: bool,
    /// `folding.markers` `(start, end)` regexes from `language-configuration.json` (`#region` markers).
    #[serde(default)]
    pub folding_markers: Option<(String, String)>,
}

impl LanguageInfo {
    /// Default bracket pairs for code languages that do not define `language-configuration.json`.
    pub fn default_brackets() -> Vec<(String, String)> {
        vec![("(".into(), ")".into()), ("[".into(), "]".into()), ("{".into(), "}".into())]
    }

    /// Default auto-closing pairs (VS Code fallback when a language does not specify them).
    pub fn default_auto_closing_pairs() -> Vec<AutoClosingPair> {
        vec![
            AutoClosingPair { open: "{".into(), close: "}".into(), not_in: Vec::new() },
            AutoClosingPair { open: "[".into(), close: "]".into(), not_in: Vec::new() },
            AutoClosingPair { open: "(".into(), close: ")".into(), not_in: Vec::new() },
            AutoClosingPair { open: "\"".into(), close: "\"".into(), not_in: vec!["string".into()] },
            AutoClosingPair { open: "'".into(), close: "'".into(), not_in: vec!["string".into(), "comment".into()] },
            AutoClosingPair { open: "`".into(), close: "`".into(), not_in: vec!["string".into(), "comment".into()] },
        ]
    }

    /// Default surrounding pairs.
    pub fn default_surrounding_pairs() -> Vec<(String, String)> {
        vec![
            ("{".into(), "}".into()),
            ("[".into(), "]".into()),
            ("(".into(), ")".into()),
            ("\"".into(), "\"".into()),
            ("'".into(), "'".into()),
            ("`".into(), "`".into()),
        ]
    }
}

/// Standard token classification matching `StandardTokenType` in `vscode-textmate` and
/// `vs/editor/common/encodedTokenAttributes.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandardTokenType {
    Other = 0,
    Comment = 1,
    String = 2,
    RegEx = 3,
}

fn scope_has_segment(scope: &str, seg: &str) -> bool {
    scope.split('.').any(|part| part == seg)
}

fn scope_is_meta_embedded(scope: &str) -> bool {
    let mut parts = scope.split('.');
    while let Some(p) = parts.next() {
        if p == "meta" && parts.clone().next() == Some("embedded") {
            return true;
        }
    }
    false
}

/// Classifies a single scope name into a `StandardTokenType`, or `None` if it does not override the parent scope.
/// Mirrors `BasicScopeAttributesProvider._toStandardTokenType` in `vscode-textmate`
/// (`/\b(comment|string|regex|meta\.embedded)\b/`).
pub fn standard_token_type_for_single_scope(scope: &str) -> Option<StandardTokenType> {
    if scope_is_meta_embedded(scope) {
        return Some(StandardTokenType::Other);
    }
    if scope_has_segment(scope, "comment") {
        return Some(StandardTokenType::Comment);
    }
    if scope_has_segment(scope, "string") {
        return Some(StandardTokenType::String);
    }
    if scope_has_segment(scope, "regex") || scope_has_segment(scope, "regexp") {
        return Some(StandardTokenType::RegEx);
    }
    None
}

/// Classifies a full TextMate scope stack (outermost-first) into a [`StandardTokenType`].
/// Innermost matching scope wins, and `meta.embedded` resets an outer `string` scope back to `Other`
/// (e.g. template string interpolations `${...}` in JS/TS).
pub fn standard_token_type_from_scopes<S: AsRef<str>>(scopes: &[S]) -> StandardTokenType {
    for s in scopes.iter().rev() {
        if let Some(ty) = standard_token_type_for_single_scope(s.as_ref()) {
            return ty;
        }
    }
    StandardTokenType::Other
}

/// Classifies a single fallback highlighter scope into a [`StandardTokenType`].
pub fn standard_token_type_from_scope(scope: &str) -> StandardTokenType {
    standard_token_type_for_single_scope(scope).unwrap_or(StandardTokenType::Other)
}

/// Extracts coalesced `(byte_range, StandardTokenType)` runs directly from TextMate tokens before
/// theme style merging, preserving full scope-stack accuracy for bracket parsing and scope checks.
pub fn token_types_from_tokens(line_len: usize, tokens: &[Token]) -> Vec<(Range<usize>, StandardTokenType)> {
    let mut out: Vec<(Range<usize>, StandardTokenType)> = Vec::with_capacity(tokens.len());
    for t in tokens {
        let s = t.start.min(line_len);
        let e = t.end.min(line_len);
        if s >= e {
            continue;
        }
        let ty = standard_token_type_from_scopes(t.scopes.as_slice());
        if let Some(last) = out.last_mut()
            && last.0.end == s
            && last.1 == ty
        {
            last.0.end = e;
            continue;
        }
        out.push((s..e, ty));
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub byte_range: Range<usize>,
    pub text: String,
    /// Innermost TextMate scope of the span.
    pub scope: String,
    pub color: Rgba,
    pub italic: bool,
    pub bold: bool,
}

/// Converts TextMate tokens into theme-colored spans for `line`.
/// `style_cache` memoises theme resolution per scope stack (themes have ~100 rules).
pub fn spans_from_tokens(
    line: &str,
    tokens: &[Token],
    theme: &VsCodeTheme,
    style_cache: &mut HashMap<Vec<Arc<str>>, sabicode_theme::ResolvedTokenStyle>,
) -> Vec<HighlightSpan> {
    let default_fg = theme.color_or("editor.foreground", Rgba::new(0xCC, 0xCC, 0xCC, 0xFF));
    let mut out: Vec<HighlightSpan> = Vec::with_capacity(tokens.len());
    for t in tokens {
        let (s, e) = (t.start.min(line.len()), t.end.min(line.len()));
        if s >= e || !line.is_char_boundary(s) || !line.is_char_boundary(e) {
            continue;
        }
        let style = *style_cache.entry(t.scopes.as_ref().clone()).or_insert_with(|| {
            let scopes: Vec<&str> = t.scopes.iter().map(|s| s.as_ref()).collect();
            theme.resolve_token_style(&scopes)
        });
        let color = style.foreground.unwrap_or(default_fg);
        // Merge adjacent spans that render identically (fewer GPU text runs).
        if let Some(last) = out.last_mut()
            && last.byte_range.end == s
            && last.color == color
            && last.italic == style.italic
            && last.bold == style.bold
        {
            last.byte_range.end = e;
            last.text.push_str(&line[s..e]);
            continue;
        }
        out.push(HighlightSpan {
            byte_range: s..e,
            text: line[s..e].to_string(),
            scope: t.scopes.last().map(|s| s.to_string()).unwrap_or_default(),
            color,
            italic: style.italic,
            bold: style.bold,
        });
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldRegion {
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Deserialize)]
struct ExtPackageJson {
    contributes: Option<ExtContributes>,
}

#[derive(Debug, Deserialize)]
struct ExtContributes {
    #[serde(default)]
    languages: Vec<ExtLanguage>,
    #[serde(default)]
    grammars: Vec<ExtGrammar>,
}

#[derive(Debug, Deserialize)]
struct ExtLanguage {
    id: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    extensions: Vec<String>,
    configuration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LanguageConfiguration {
    comments: Option<LanguageComments>,
    #[serde(default)]
    brackets: Option<Vec<serde_json::Value>>,
    #[serde(rename = "colorizedBracketPairs", default)]
    colorized_bracket_pairs: Option<Vec<serde_json::Value>>,
    #[serde(rename = "autoClosingPairs", default)]
    auto_closing_pairs: Option<Vec<serde_json::Value>>,
    #[serde(rename = "surroundingPairs", default)]
    surrounding_pairs: Option<Vec<serde_json::Value>>,
    #[serde(rename = "autoCloseBefore", default)]
    auto_close_before: Option<String>,
    #[serde(default)]
    folding: Option<FoldingConfig>,
}

#[derive(Debug, Deserialize)]
struct FoldingConfig {
    #[serde(rename = "offSide", default)]
    off_side: bool,
    markers: Option<FoldingMarkersConfig>,
}

#[derive(Debug, Deserialize)]
struct FoldingMarkersConfig {
    start: String,
    end: String,
}

#[derive(Debug, Deserialize)]
struct LanguageComments {
    #[serde(rename = "lineComment")]
    line_comment: Option<serde_json::Value>,
    #[serde(rename = "blockComment")]
    block_comment: Option<(String, String)>,
}

/// Parsed fields from `language-configuration.json`.
#[derive(Default)]
struct ParsedLangConfig {
    line_comment: Option<String>,
    block_comment: Option<(String, String)>,
    brackets: Option<Vec<(String, String)>>,
    colorized_bracket_pairs: Option<Vec<(String, String)>>,
    auto_closing_pairs: Option<Vec<AutoClosingPair>>,
    surrounding_pairs: Option<Vec<(String, String)>>,
    auto_close_before: Option<String>,
    folding_off_side: bool,
    folding_markers: Option<(String, String)>,
}

/// One extension's `contributes.grammars` (with the resolved path and whether it exists) and
/// `contributes.languages` (with its parsed `language-configuration.json`), read off-thread.
struct PreparedExtension {
    grammars: Vec<(ExtGrammar, PathBuf, bool)>,
    languages: Vec<(ExtLanguage, ParsedLangConfig)>,
}

fn prepare_extension(root: &Path) -> Option<PreparedExtension> {
    let manifest = sabicode_core::manifest::read_manifest(root)?;
    let contrib = ExtPackageJson::deserialize(&*manifest).ok()?.contributes?;
    let grammars = contrib
        .grammars
        .into_iter()
        .filter_map(|g| {
            let full = root.join(g.path.as_deref()?);
            let exists = full.exists();
            Some((g, full, exists))
        })
        .collect();
    let languages = contrib
        .languages
        .into_iter()
        .map(|l| {
            let cfg = l.configuration.as_deref().and_then(|rel| read_lang_config(&root.join(rel)));
            (l, cfg.unwrap_or_default())
        })
        .collect();
    Some(PreparedExtension { grammars, languages })
}

/// `items.iter().map(f)` on up to 8 scoped threads, results in input order.
fn parallel_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(items.len());
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = items.chunks(chunk).map(|c| s.spawn(move || c.iter().map(f).collect::<Vec<R>>())).collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

fn parse_pair_tuple(v: &serde_json::Value) -> Option<(String, String)> {
    if let Some(arr) = v.as_array()
        && arr.len() >= 2
    {
        return Some((arr[0].as_str()?.to_string(), arr[1].as_str()?.to_string()));
    }
    if let Some(obj) = v.as_object() {
        return Some((obj.get("open")?.as_str()?.to_string(), obj.get("close")?.as_str()?.to_string()));
    }
    None
}

fn parse_auto_closing_pair(v: &serde_json::Value) -> Option<AutoClosingPair> {
    if let Some(arr) = v.as_array()
        && arr.len() >= 2
    {
        return Some(AutoClosingPair {
            open: arr[0].as_str()?.to_string(),
            close: arr[1].as_str()?.to_string(),
            not_in: Vec::new(),
        });
    }
    if let Some(obj) = v.as_object() {
        let not_in = obj
            .get("notIn")
            .and_then(|n| n.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        return Some(AutoClosingPair {
            open: obj.get("open")?.as_str()?.to_string(),
            close: obj.get("close")?.as_str()?.to_string(),
            not_in,
        });
    }
    None
}

/// Reads comments, brackets, auto-closing pairs and surrounding pairs from a `language-configuration.json`.
fn read_lang_config(config_path: &Path) -> Option<ParsedLangConfig> {
    let raw = fs::read_to_string(config_path).ok()?;
    let cfg: LanguageConfiguration = parse_jsonc(&raw).ok()?;
    let (line_comment, block_comment) = match cfg.comments {
        Some(comments) => {
            let line = match comments.line_comment {
                Some(serde_json::Value::String(s)) => Some(s.trim().to_string()),
                Some(serde_json::Value::Object(o)) => o.get("comment").and_then(|c| c.as_str()).map(|s| s.trim().to_string()),
                _ => None,
            };
            (line, comments.block_comment)
        }
        None => (None, None),
    };
    let brackets = cfg.brackets.map(|v| v.iter().filter_map(parse_pair_tuple).collect());
    let colorized_bracket_pairs = cfg
        .colorized_bracket_pairs
        .map(|v| v.iter().filter_map(parse_pair_tuple).collect());
    let auto_closing_pairs = cfg.auto_closing_pairs.map(|v| v.iter().filter_map(parse_auto_closing_pair).collect());
    let surrounding_pairs = cfg.surrounding_pairs.map(|v| v.iter().filter_map(parse_pair_tuple).collect());
    Some(ParsedLangConfig {
        line_comment,
        block_comment,
        brackets,
        colorized_bracket_pairs,
        auto_closing_pairs,
        surrounding_pairs,
        auto_close_before: cfg.auto_close_before,
        folding_off_side: cfg.folding.as_ref().is_some_and(|f| f.off_side),
        folding_markers: cfg.folding.and_then(|f| f.markers).map(|m| (m.start, m.end)),
    })
}

/// Languages whose line comments do not start with `//` (so `//` must not be highlighted as a comment).
fn uses_slash_line_comments(lang_id: &str) -> bool {
    !matches!(
        lang_id,
        "python" | "toml" | "yaml" | "shellscript" | "powershell" | "markdown" | "html" | "css"
            | "plaintext" | "ini" | "properties" | "makefile" | "dockerfile" | "perl" | "r"
            | "ruby" | "julia" | "lua" | "sql" | "bat" | "xml" | "coffeescript" | "diff"
    )
}

fn uses_hash_line_comments(lang_id: &str) -> bool {
    matches!(
        lang_id,
        "python" | "toml" | "yaml" | "shellscript" | "powershell" | "ini" | "properties"
            | "makefile" | "dockerfile" | "perl" | "r" | "ruby" | "julia" | "coffeescript"
    )
}

#[derive(Debug, Deserialize)]
struct ExtGrammar {
    language: Option<String>,
    path: Option<String>,
    #[serde(rename = "scopeName")]
    scope_name: Option<String>,
    #[serde(rename = "injectTo", default)]
    inject_to: Vec<String>,
}

/// Cloning shares the compiled grammars until either copy registers new ones.
#[derive(Clone)]
pub struct SyntaxRegistry {
    by_ext: HashMap<String, LanguageInfo>,
    by_id: HashMap<String, LanguageInfo>,
    grammars: Arc<GrammarRegistry>,
}

impl Default for SyntaxRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntaxRegistry {
    pub fn new() -> Self {
        let mut reg = Self {
            by_ext: HashMap::new(),
            by_id: HashMap::new(),
            grammars: Arc::new(GrammarRegistry::default()),
        };
        reg.register_builtins();
        reg
    }

    /// Shared TextMate grammar registry (grammars compile lazily on first use and are shared by all editors).
    pub fn grammars(&self) -> Arc<GrammarRegistry> {
        Arc::clone(&self.grammars)
    }

    fn grammars_mut(&mut self) -> &mut GrammarRegistry {
        if Arc::get_mut(&mut self.grammars).is_none() {
            // Someone already holds the registry: continue with a copy of the registered paths.
            self.grammars = Arc::new(self.grammars.fresh_copy());
        }
        Arc::get_mut(&mut self.grammars).expect("unique after copy")
    }

    fn register_builtins(&mut self) {
        let builtins = [
            ("rust", "Rust", &[".rs"][..], "//"),
            ("typescript", "TypeScript", &[".ts", ".tsx", ".mts"][..], "//"),
            ("javascript", "JavaScript", &[".js", ".jsx", ".mjs"][..], "//"),
            ("json", "JSON", &[".json", ".jsonc"][..], "//"),
            ("toml", "TOML", &[".toml"][..], "#"),
            ("python", "Python", &[".py"][..], "#"),
            // Markdown, HTML and CSS only have block comments.
            ("markdown", "Markdown", &[".md", ".markdown"][..], ""),
            ("c", "C", &[".c", ".h"][..], "//"),
            ("cpp", "C++", &[".cpp", ".hpp", ".cc"][..], "//"),
            ("go", "Go", &[".go"][..], "//"),
            ("html", "HTML", &[".html", ".htm"][..], ""),
            ("css", "CSS", &[".css"][..], ""),
            ("yaml", "YAML", &[".yaml", ".yml"][..], "#"),
            ("shellscript", "Shell Script", &[".sh", ".bash"][..], "#"),
            ("powershell", "PowerShell", &[".ps1", ".psm1", ".psd1"][..], "#"),
        ];
        for (id, name, exts, comment) in builtins {
            let mut auto_closing_pairs = LanguageInfo::default_auto_closing_pairs();
            // Rust uses `'` for lifetimes (`'a`), so single quotes do not auto-close (matches VS Code's rust/language-configuration.json).
            if id == "rust" {
                auto_closing_pairs.retain(|p| p.open != "'");
            }
            let info = LanguageInfo {
                id: id.into(),
                name: name.into(),
                extensions: exts.iter().map(|e| (*e).to_owned()).collect(),
                line_comment: comment.to_string(),
                block_comment: None,
                grammar_path: None,
                scope_name: None,
                brackets: LanguageInfo::default_brackets(),
                colorized_bracket_pairs: None,
                auto_closing_pairs,
                surrounding_pairs: LanguageInfo::default_surrounding_pairs(),
                auto_close_before: None,
                folding_off_side: false,
                folding_markers: None,
            };
            for ext in exts {
                self.by_ext.insert((*ext).to_owned(), info.clone());
            }
            self.by_id.insert(id.into(), info);
        }
    }

    /// Scans `reference/vscode/extensions/` to link `.tmLanguage.json` files from the 77 built-in extensions.
    pub fn scan_vscode_extensions_dir(&mut self, extensions_dir: impl AsRef<Path>) -> usize {
        let Ok(entries) = fs::read_dir(extensions_dir.as_ref()) else {
            return 0;
        };
        let mut roots: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        roots.sort();
        self.scan_extensions(roots, false)
    }

    /// Registers the `contributes.languages` / `contributes.grammars` of each extension folder in `roots`
    /// (VS Code's `TMGrammarFactory` + `LanguagesRegistry`). With `override_existing` (user extensions,
    /// scanned after the built-ins) a grammar replaces an already registered one for the same scope.
    pub fn scan_extensions(&mut self, roots: impl IntoIterator<Item = PathBuf>, override_existing: bool) -> usize {
        let roots: Vec<PathBuf> = roots.into_iter().collect();
        // Reading each manifest and language configuration is file I/O plus JSON parsing: done on a few
        // threads, then registered in the original order (so later extensions win exactly as before).
        let prepared = parallel_map(&roots, |root| prepare_extension(root));
        let mut linked = 0;

        for PreparedExtension { grammars, languages } in prepared.into_iter().flatten() {
            let mut grammar_for_lang: HashMap<String, (PathBuf, Option<String>)> = HashMap::new();
            for (g, full, exists) in grammars {
                if !exists {
                    continue;
                }
                // Every grammar is registered by scope name, including embedded-only ones
                // (e.g. `source.css` inside HTML, fenced code languages inside Markdown).
                if let Some(scope) = &g.scope_name {
                    if override_existing {
                        self.grammars_mut().register_override(scope.clone(), full.clone());
                    } else {
                        self.grammars_mut().register(scope.clone(), full.clone());
                    }
                    if !g.inject_to.is_empty() {
                        self.grammars_mut().register_injection(scope, &g.inject_to);
                    }
                }
                if let Some(lang) = g.language {
                    grammar_for_lang.insert(lang, (full, g.scope_name));
                    linked += 1;
                }
            }

            for (l, cfg) in languages {
                let Some(id) = l.id else { continue };
                let (gpath, scope_name) = match grammar_for_lang.get(&id).cloned() {
                    Some((p, s)) => (Some(p), s),
                    None => (None, None),
                };
                if let Some(existing) = self.by_id.get_mut(&id) {
                    if gpath.is_some() {
                        existing.grammar_path = gpath.clone();
                        existing.scope_name = scope_name.clone();
                    }
                    if let Some(lc) = cfg.line_comment {
                        existing.line_comment = lc;
                    }
                    if cfg.block_comment.is_some() {
                        existing.block_comment = cfg.block_comment;
                    }
                    if let Some(b) = cfg.brackets {
                        existing.brackets = b;
                    }
                    if let Some(cb) = cfg.colorized_bracket_pairs {
                        existing.colorized_bracket_pairs = Some(cb);
                    }
                    if let Some(ac) = cfg.auto_closing_pairs {
                        existing.auto_closing_pairs = ac;
                    }
                    if let Some(sp) = cfg.surrounding_pairs {
                        existing.surrounding_pairs = sp;
                    }
                    if cfg.auto_close_before.is_some() {
                        existing.auto_close_before = cfg.auto_close_before;
                    }
                    for ext in &l.extensions {
                        let ext = ext.to_ascii_lowercase();
                        if !existing.extensions.contains(&ext) {
                            existing.extensions.push(ext);
                        }
                    }
                } else {
                    let display = l.aliases.first().cloned().unwrap_or_else(|| id.clone());
                    let brackets = cfg.brackets.unwrap_or_else(LanguageInfo::default_brackets);
                    let auto_closing_pairs = cfg.auto_closing_pairs.unwrap_or_else(|| {
                        brackets
                            .iter()
                            .map(|(o, c)| AutoClosingPair { open: o.clone(), close: c.clone(), not_in: Vec::new() })
                            .collect()
                    });
                    let surrounding_pairs = cfg.surrounding_pairs.unwrap_or_else(|| {
                        auto_closing_pairs.iter().map(|p| (p.open.clone(), p.close.clone())).collect()
                    });
                    let info = LanguageInfo {
                        id: id.clone(),
                        name: display,
                        extensions: l.extensions.iter().map(|e| e.to_ascii_lowercase()).collect(),
                        line_comment: cfg.line_comment.unwrap_or_default(),
                        block_comment: cfg.block_comment,
                        grammar_path: gpath,
                        scope_name,
                        brackets,
                        colorized_bracket_pairs: cfg.colorized_bracket_pairs,
                        auto_closing_pairs,
                        surrounding_pairs,
                        auto_close_before: cfg.auto_close_before,
                        folding_off_side: cfg.folding_off_side,
                        folding_markers: cfg.folding_markers,
                    };
                    self.by_id.insert(id, info);
                }
            }
        }
        // Rebuild the extension index from the final language table so every extension
        // points at the fully-merged entry (grammar + comment token), not a stale clone.
        // Iterate in id order so an extension claimed by two languages (e.g. `.h`) resolves deterministically.
        self.by_ext.clear();
        let mut ids: Vec<&String> = self.by_id.keys().collect();
        ids.sort();
        for id in ids {
            let info = &self.by_id[id];
            for ext in &info.extensions {
                self.by_ext.entry(ext.clone()).or_insert_with(|| info.clone());
            }
        }
        linked
    }

    /// All known language ids, sorted (`vscode.languages.getLanguages()`).
    pub fn language_ids(&self) -> Vec<String> {
        let mut v: Vec<String> = self.by_id.keys().cloned().collect();
        v.sort();
        v
    }

    /// Resolves a language by its VS Code language ID (e.g. `"rust"`, `"typescript"`), falling back to Plain Text.
    pub fn language_by_id(&self, id: &str) -> LanguageInfo {
        self.by_id.get(id).cloned().unwrap_or_else(|| self.detect_language("untitled.txt"))
    }

    pub fn detect_language(&self, path: impl AsRef<Path>) -> LanguageInfo {
        let ext = path
            .as_ref()
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        self.by_ext.get(&ext).cloned().unwrap_or(LanguageInfo {
            id: "plaintext".into(),
            name: "Plain Text".into(),
            extensions: vec![],
            line_comment: String::new(),
            block_comment: None,
            grammar_path: None,
            scope_name: None,
            brackets: LanguageInfo::default_brackets(),
            colorized_bracket_pairs: None,
            auto_closing_pairs: LanguageInfo::default_auto_closing_pairs(),
            surrounding_pairs: LanguageInfo::default_surrounding_pairs(),
            auto_close_before: None,
            folding_off_side: false,
            folding_markers: None,
        })
    }
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "pub", "use", "mod", "struct", "enum", "impl", "trait", "where", "for",
    "in", "while", "loop", "if", "else", "match", "return", "break", "continue", "async", "await",
    "const", "static", "type", "unsafe", "extern", "crate", "self", "super", "as", "ref", "move",
    "function", "var", "class", "interface", "export", "import", "from", "default", "try", "catch",
    "finally", "throw", "new", "delete", "typeof", "instanceof", "def", "elif", "lambda", "yield",
    "package", "defer", "go", "select", "chan", "switch", "case",
];

const PRIMITIVE_TYPES: &[&str] = &[
    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32",
    "f64", "bool", "char", "str", "String", "Vec", "Option", "Result", "Self", "Box", "Arc", "Rc",
    "any", "void", "number", "string", "boolean", "never", "unknown", "true", "false", "null",
    "None", "Some", "Ok", "Err",
];

/// Tokenizes a single source line into TextMate-scoped `HighlightSpan`s resolved against a `VsCodeTheme`.
pub fn highlight_line(line: &str, lang_id: &str, theme: &VsCodeTheme) -> Vec<HighlightSpan> {
    let default_fg = theme.color_or("editor.foreground", Rgba::new(0xCC, 0xCC, 0xCC, 0xFF));
    let comment_fg = theme
        .resolve_scope_color("comment")
        .unwrap_or(Rgba::new(0x6A, 0x99, 0x55, 0xFF));
    let keyword_fg = theme
        .resolve_scope_color("keyword.control")
        .or_else(|| theme.resolve_scope_color("keyword"))
        .unwrap_or(Rgba::new(0xC5, 0x86, 0xC0, 0xFF));
    let storage_fg = theme
        .resolve_scope_color("storage.type")
        .or_else(|| theme.resolve_scope_color("keyword"))
        .unwrap_or(Rgba::new(0x56, 0x9C, 0xD6, 0xFF));
    let type_fg = theme
        .resolve_scope_color("entity.name.type")
        .unwrap_or(Rgba::new(0x4E, 0xC9, 0xB0, 0xFF));
    let func_fg = theme
        .resolve_scope_color("entity.name.function")
        .unwrap_or(Rgba::new(0xDC, 0xDC, 0xAA, 0xFF));
    let string_fg = theme
        .resolve_scope_color("string")
        .unwrap_or(Rgba::new(0xCE, 0x91, 0x78, 0xFF));
    let number_fg = theme
        .resolve_scope_color("constant.numeric")
        .unwrap_or(Rgba::new(0xB5, 0xCE, 0xA8, 0xFF));

    let clean = line.trim_end_matches(&['\r', '\n'][..]);
    if clean.is_empty() {
        return Vec::new();
    }

    let bytes = clean.as_bytes();
    let len = bytes.len();
    let mut spans = Vec::new();
    let mut i = 0;

    while i < len {
        let b = bytes[i];

        // Line comment (`//` or `#` in python/toml/yaml/shell)
        let is_hash_comment = b == b'#' && uses_hash_line_comments(lang_id);
        let is_slash_comment =
            b == b'/' && i + 1 < len && bytes[i + 1] == b'/' && uses_slash_line_comments(lang_id);
        if is_slash_comment || is_hash_comment {
            spans.push(HighlightSpan {
                byte_range: i..len,
                text: clean[i..len].to_owned(),
                scope: "comment.line".into(),
                italic: false,
                bold: false,
                color: comment_fg,
            });
            break;
        }

        // String literals (`"..."` or `'...'`)
        if b == b'"' || (b == b'\'' && lang_id != "rust") {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            spans.push(HighlightSpan {
                byte_range: start..i,
                text: clean[start..i].to_owned(),
                scope: "string.quoted".into(),
                italic: false,
                bold: false,
                color: string_fg,
            });
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.') {
                i += 1;
            }
            spans.push(HighlightSpan {
                byte_range: start..i,
                text: clean[start..i].to_owned(),
                scope: "constant.numeric".into(),
                italic: false,
                bold: false,
                color: number_fg,
            });
            continue;
        }

        // Identifiers / Keywords / Types / Function calls
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            // Include `!` for Rust macros like `println!`
            if i < len && bytes[i] == b'!' {
                i += 1;
            }
            let word = &clean[start..i];
            let next_non_ws = bytes[i..].iter().copied().find(|c| !c.is_ascii_whitespace());

            let (scope, color) = if word.ends_with('!') || next_non_ws == Some(b'(') {
                if KEYWORDS.contains(&word) {
                    ("keyword.control", keyword_fg)
                } else {
                    ("entity.name.function", func_fg)
                }
            } else if matches!(word, "fn" | "let" | "mut" | "pub" | "struct" | "enum" | "impl" | "trait" | "use" | "mod" | "const" | "static" | "type" | "function" | "class" | "interface") {
                ("storage.type", storage_fg)
            } else if KEYWORDS.contains(&word) {
                ("keyword.control", keyword_fg)
            } else if PRIMITIVE_TYPES.contains(&word) || word.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) {
                ("entity.name.type", type_fg)
            } else {
                ("variable.other", default_fg)
            };

            spans.push(HighlightSpan {
                byte_range: start..i,
                text: word.to_owned(),
                scope: scope.into(),
                italic: false,
                bold: false,
                color,
            });
            continue;
        }

        // Whitespace and punctuation runs
        let start = i;
        i += 1;
        while i < len
            && !bytes[i].is_ascii_alphanumeric()
            && bytes[i] != b'_'
            && bytes[i] != b'"'
            && bytes[i] != b'\''
            && bytes[i] != b'/'
            && bytes[i] != b'#'
        {
            i += 1;
        }
        spans.push(HighlightSpan {
            byte_range: start..i,
            text: clean[start..i].to_owned(),
            scope: "punctuation".into(),
            italic: false,
            bold: false,
            color: default_fg,
        });
    }

    spans
}

/// VS Code's `foldingRangesLimit` default (`editor.foldingMaximumRegions`).
const FOLDING_RANGES_LIMIT: usize = 5000;

/// `computeIndentLevel` (`model/utils.ts`): visual indent of `line`, `None` when it is only whitespace.
fn compute_indent_level(line: &str, tab_size: usize) -> Option<usize> {
    let mut indent = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => indent += 1,
            '\t' => indent = indent - indent % tab_size + tab_size,
            '\r' | '\n' => return None,
            _ => return Some(indent),
        }
    }
    None
}

/// Compiled `folding.markers` `(start, end)` regexes.
type CompiledMarkers = Arc<(fancy_regex::Regex, fancy_regex::Regex)>;
type MarkerCache = std::sync::Mutex<HashMap<(String, String), Option<CompiledMarkers>>>;

/// Compiled `folding.markers` regexes, shared by every document of a language.
fn compiled_markers(markers: &(String, String)) -> Option<CompiledMarkers> {
    static CACHE: std::sync::OnceLock<MarkerCache> = std::sync::OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    cache
        .entry(markers.clone())
        .or_insert_with(|| {
            let start = fancy_regex::Regex::new(&markers.0).ok()?;
            let end = fancy_regex::Regex::new(&markers.1).ok()?;
            Some(Arc::new((start, end)))
        })
        .clone()
}

/// Fold regions when no folding range provider is active: a port of `computeRanges` in VS Code's
/// `indentRangeProvider.ts`. Lines are scanned bottom-up; a block is the lines indented deeper than its
/// first line, and `folding.markers` (`#region` / `#endregion`) add explicit regions. `line_at(i)` returns
/// the 0-based line `i`.
pub fn compute_fold_regions<'a>(
    line_count: usize,
    line_at: impl Fn(usize) -> std::borrow::Cow<'a, str>,
    tab_size: usize,
    off_side: bool,
    markers: Option<&(String, String)>,
) -> Vec<FoldRegion> {
    struct PreviousRegion {
        /// Indent, `-1` for the sentinel and `-2` for an end marker.
        indent: isize,
        /// 1-based line just below the block.
        end_above: usize,
        /// 1-based start line.
        line: usize,
    }
    let tab_size = tab_size.max(1);
    let markers = markers.and_then(compiled_markers);
    // `(start, end, indent)` in bottom-up order, both lines 1-based (`RangesCollector`).
    let mut ranges: Vec<(usize, usize, usize)> = Vec::new();
    let mut previous_regions = vec![PreviousRegion { indent: -1, end_above: line_count + 1, line: line_count + 1 }];

    for line in (1..=line_count).rev() {
        let content = line_at(line - 1);
        let Some(indent) = compute_indent_level(&content, tab_size) else {
            if off_side {
                // For off-side languages, empty lines are associated with the previous block.
                previous_regions.last_mut().expect("sentinel").end_above = line;
            }
            continue;
        };
        let (mut is_start, mut is_end) = (false, false);
        if let Some(m) = &markers {
            is_start = m.0.is_match(content.as_ref()).unwrap_or(false);
            is_end = !is_start && m.1.is_match(content.as_ref()).unwrap_or(false);
        }
        if is_start {
            // Discard all regions until the end marker.
            if let Some(i) = (1..previous_regions.len()).rev().find(|&i| previous_regions[i].indent == -2) {
                previous_regions.truncate(i + 1);
                let previous = &mut previous_regions[i];
                // New folding range from the markers, including the end line.
                ranges.push((line, previous.line, indent));
                previous.line = line;
                previous.indent = indent as isize;
                previous.end_above = line;
                continue;
            }
            // No end marker found: treat the line as a regular line.
        } else if is_end {
            previous_regions.push(PreviousRegion { indent: -2, end_above: line, line });
            continue;
        }
        let ind = indent as isize;
        if previous_regions.last().expect("sentinel").indent > ind {
            // Discard all regions with a larger indent.
            while previous_regions.last().expect("sentinel").indent > ind {
                previous_regions.pop();
            }
            let end_line = previous_regions.last().expect("sentinel").end_above - 1;
            if end_line > line {
                ranges.push((line, end_line, indent));
            }
        }
        let previous = previous_regions.last_mut().expect("sentinel");
        if previous.indent == ind {
            previous.end_above = line;
        } else {
            // A new region with a bigger indent.
            previous_regions.push(PreviousRegion { indent: ind, end_above: line, line });
        }
    }

    // `toIndentRanges`: over the limit, keep the least indented regions.
    let max_indent = if ranges.len() > FOLDING_RANGES_LIMIT {
        let mut occurrences: Vec<usize> = Vec::new();
        for &(_, _, indent) in &ranges {
            if indent < 1000 {
                if occurrences.len() <= indent {
                    occurrences.resize(indent + 1, 0);
                }
                occurrences[indent] += 1;
            }
        }
        let mut entries = 0usize;
        let mut max_indent = occurrences.len();
        for (i, &n) in occurrences.iter().enumerate() {
            if n > 0 {
                if n + entries > FOLDING_RANGES_LIMIT {
                    max_indent = i;
                    break;
                }
                entries += n;
            }
        }
        Some((max_indent, entries))
    } else {
        None
    };
    let mut entries = max_indent.map_or(0, |m| m.1);
    ranges
        .into_iter()
        .rev()
        .filter(|&(_, _, indent)| match max_indent {
            None => true,
            Some((max, _)) => {
                indent < max
                    || (indent == max && {
                        entries += 1;
                        entries <= FOLDING_RANGES_LIMIT
                    })
            }
        })
        .map(|(start, end, _)| FoldRegion { start_line: start - 1, end_line: end - 1 })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_scan_real_vscode_extensions_grammars_and_highlight() {
        let mut reg = SyntaxRegistry::new();
        let ext_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions");
        let linked = reg.scan_vscode_extensions_dir(&ext_dir);
        assert!(linked >= 50, "Expected 50+ linked TextMate grammars, found {linked}");

        let rust_lang = reg.detect_language("src/main.rs");
        assert_eq!(rust_lang.id, "rust");
        assert!(rust_lang.grammar_path.is_some());
        assert_eq!(rust_lang.line_comment, "//");
        // Comment tokens come from each language-configuration.json, not a hard-coded `//`.
        assert_eq!(reg.detect_language("q.sql").line_comment, "--");
        assert_eq!(reg.detect_language("x.py").line_comment, "#");
        assert_eq!(reg.detect_language("README.md").line_comment, "");
        assert_eq!(rust_lang.block_comment, Some(("/*".into(), "*/".into())));
        assert_eq!(reg.detect_language("a.html").block_comment, Some(("<!--".into(), "-->".into())));

        let theme_md = VsCodeTheme::dark_modern_default();
        let md = highlight_line("see https://example.com", "markdown", &theme_md);
        assert!(!md.iter().any(|s| s.scope == "comment.line"));

        let theme = VsCodeTheme::dark_modern_default();
        let spans = highlight_line("pub fn main() { // entry", "rust", &theme);
        assert!(spans.iter().any(|s| s.text == "pub" && s.scope == "storage.type"));
        assert!(spans.iter().any(|s| s.text == "main" && s.scope == "entity.name.function"));
        assert!(spans.iter().any(|s| s.scope == "comment.line"));
    }

    #[test]
    fn fold_regions_follow_vscode_indent_ranges() {
        let folds = |src: &str, off_side: bool, markers: Option<&(String, String)>| {
            let lines: Vec<&str> = src.lines().collect();
            compute_fold_regions(lines.len(), |i| std::borrow::Cow::Borrowed(lines[i]), 4, off_side, markers)
                .into_iter()
                .map(|r| (r.start_line, r.end_line))
                .collect::<Vec<_>>()
        };
        // Python (off-side): the trailing blank line belongs to the next block.
        let py = "def outer():\n    if True:\n        x = 1\n        y = 2\n    return x\n\nprint(outer())";
        assert_eq!(folds(py, true, None), vec![(0, 4), (1, 3)]);
        // Braces: the closing `}` stays visible, as in VS Code.
        let rs = "fn a() {\n    let x = 1;\n\n    x\n}\nfn b() {}";
        assert_eq!(folds(rs, false, None), vec![(0, 3)]);
        // `folding.markers` from the Rust language configuration.
        let markers = ("^\\s*//\\s*#?region\\b".to_string(), "^\\s*//\\s*#?endregion\\b".to_string());
        let region = "// #region helpers\nfn a() {\n    1\n}\n// #endregion\nfn b() {}";
        assert_eq!(folds(region, false, Some(&markers)), vec![(0, 4), (1, 2)]);
    }
}

#[cfg(test)]
mod textmate_real_grammar_tests {
    use super::*;
    use std::path::PathBuf;

    fn registry() -> SyntaxRegistry {
        let mut reg = SyntaxRegistry::new();
        let ext_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions");
        reg.scan_vscode_extensions_dir(&ext_dir);
        reg
    }

    fn tokenize_all(scope: &str, text: &str) -> Vec<(String, Vec<textmate::Token>)> {
        let reg = registry();
        let g = reg.grammars().grammar(scope).expect("grammar compiles");
        let mut state = g.initial_state();
        let mut out = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let (toks, next) = g.tokenize_line(line, &state, i == 0);
            out.push((line.to_string(), toks));
            state = next;
        }
        out
    }

    fn scope_at(lines: &[(String, Vec<textmate::Token>)], line: usize, needle: &str) -> String {
        let (text, toks) = &lines[line];
        let at = text.find(needle).unwrap();
        toks.iter()
            .find(|t| t.start <= at && at < t.end)
            .map(|t| t.scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(" "))
            .unwrap_or_default()
    }

    /// Compiles every regex of every built-in grammar (~78k; slow in debug builds).
    /// Run with `cargo test -p sabicode-syntax --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn test_every_builtin_grammar_compiles_and_reports_regex_support() {
        let reg = registry();
        let grammars = reg.grammars();
        let mut total = 0;
        let mut failed = 0;
        let mut built = 0;
        for scope in grammars.scope_names() {
            let Some(g) = grammars.grammar(&scope) else { continue };
            built += 1;
            let (t, f) = g.regex_compile_stats();
            total += t;
            failed += f;
        }
        eprintln!("grammars built: {built}/{}, regexes: {total}, unsupported: {failed}", grammars.len());
        assert!(built >= 50);
        assert!((failed as f64) / (total as f64) < 0.02, "{failed}/{total} regexes failed to compile");
    }

    #[test]
    fn test_rust_grammar_multiline_comment_and_strings() {
        let src = "/* block\n   still comment */\nfn main() {\n    let s = \"hi\";\n}\n";
        let lines = tokenize_all("source.rust", src);
        assert!(scope_at(&lines, 1, "still").contains("comment.block"), "{}", scope_at(&lines, 1, "still"));
        assert!(scope_at(&lines, 2, "fn").contains("keyword"));
        assert!(scope_at(&lines, 2, "main").contains("entity.name.function"));
        assert!(scope_at(&lines, 3, "hi").contains("string.quoted.double"));
    }

    #[test]
    fn test_markdown_fenced_code_embeds_other_grammars() {
        let src = "# Title\n\n```rust\nfn x() {}\n```\n";
        let lines = tokenize_all("text.html.markdown", src);
        assert!(scope_at(&lines, 0, "Title").contains("markup.heading"));
        let fenced = scope_at(&lines, 3, "x");
        assert!(fenced.contains("source.rust") || fenced.contains("meta.embedded"), "{fenced}");
    }

    #[test]
    fn test_go_grammar_tokenizes() {
        let lines = tokenize_all("source.go", "package main\n\nfunc main() {\n\tx := 1\n\tif x > 0 {\n\t\tprintln(x)\n\t}\n}\n");
        assert!(scope_at(&lines, 2, "func").contains("keyword"), "{}", scope_at(&lines, 2, "func"));
    }

    #[test]
    fn test_real_injection_grammars() {
        // markdown-math injects `markdown.math.inline` into Markdown paragraphs (`injectTo`).
        let lines = tokenize_all("text.html.markdown", "Euler: $e^{i\\pi}$ done\n");
        let math = scope_at(&lines, 0, "e^");
        assert!(math.contains("math"), "{math}");
        // typescript-basics injects JSDoc highlighting into TypeScript comments.
        let lines = tokenize_all("source.ts", "/** @param x the value */\nlet a = 1;\n");
        let tag = scope_at(&lines, 0, "@param");
        assert!(tag.contains("jsdoc") || tag.contains("storage.type.class"), "{tag}");
        // HTML's own `injections` (`R:` priority): a stray `<` in text is flagged, tags are not.
        let lines = tokenize_all("text.html.basic", "<p>1 < 2</p>\n");
        let bad = scope_at(&lines, 0, "< 2");
        assert!(bad.contains("invalid.illegal.bad-angle-bracket"), "{bad}");
        let tag = scope_at(&lines, 0, "p>");
        assert!(tag.contains("entity.name.tag"), "{tag}");
    }

    #[test]
    fn test_tokenizer_throughput_on_real_file() {
        let reg = registry();
        let g = reg.grammars().grammar("source.rust").unwrap();
        let text = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../sabicode-ui/src/lib.rs"),
        )
        .unwrap();
        let t0 = std::time::Instant::now();
        let mut state = g.initial_state();
        let mut n = 0;
        for (i, line) in text.lines().enumerate() {
            let (_, next) = g.tokenize_line(line, &state, i == 0);
            state = next;
            n += 1;
        }
        let el = t0.elapsed();
        eprintln!("tokenized {n} lines in {el:?} ({:.1} us/line)", el.as_micros() as f64 / n as f64);
    }
}

