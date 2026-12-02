//! Bracket Pair Colorization (`editor.bracketPairColorization.enabled`) and Sticky Scroll
//! (`editor.stickyScroll.enabled`).
//!
//! Bracket pair colorization is powered by our Rust port of VS Code's incremental
//! `bracketPairsTextModelPart/bracketPairsTree` (2,3)-tree AST driven directly by TextMate
//! `StandardTokenType` tokens (skipping comments, strings, raw strings, and regexes while honoring
//! `meta.embedded` template interpolations).

use sabicode_syntax::{HighlightSpan, StandardTokenType, highlight_line, standard_token_type_from_scope};
use sabicode_theme::{Rgba, VsCodeTheme};
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use crate::bracket_pairs_tree::{
    AstNode, BracketConfig, Length, LineTokenSource, ParseStats, TextEditInfo, collect_brackets_on_line,
    combine_text_edit_infos, parse_document,
};
use crate::{EditorTab, TokenizationCache, line_without_eol};

/// Official VS Code Dark Modern defaults for `editorBracketHighlight.foreground1..6` and unexpected closer.
const DEFAULT_BRACKET_PALETTE: [Rgba; 3] = [
    Rgba::new(0xFF, 0xD7, 0x00, 0xFF), // #FFD700 Gold
    Rgba::new(0xDA, 0x70, 0xD6, 0xFF), // #DA70D6 Orchid
    Rgba::new(0x17, 0x9F, 0xFF, 0xFF), // #179FFF Sky Blue
];
const DEFAULT_UNEXPECTED_BRACKET: Rgba = Rgba::new(0xFF, 0x12, 0x12, 0xFF);

/// Theme-resolved bracket color pool + unexpected-closer color.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BracketPalette {
    pub colors: Vec<Rgba>,
    pub unexpected: Rgba,
}

impl BracketPalette {
    pub fn from_theme(theme: &VsCodeTheme) -> Self {
        let keys = [
            "editorBracketHighlight.foreground1",
            "editorBracketHighlight.foreground2",
            "editorBracketHighlight.foreground3",
            "editorBracketHighlight.foreground4",
            "editorBracketHighlight.foreground5",
            "editorBracketHighlight.foreground6",
        ];
        let mut colors: Vec<Rgba> = keys
            .iter()
            .filter_map(|k| theme.colors.get(*k).copied())
            .collect();
        if colors.len() < 2 {
            colors = DEFAULT_BRACKET_PALETTE.to_vec();
        }
        let unexpected = theme.color_or(
            "editorBracketHighlight.unexpectedBracket.foreground",
            DEFAULT_UNEXPECTED_BRACKET,
        );
        Self { colors, unexpected }
    }
}

struct TabTokenSource<'a> {
    rope: ropey::Rope,
    lang_id: &'a str,
    token_cache: Option<&'a TokenizationCache>,
}

impl LineTokenSource for TabTokenSource<'_> {
    fn line_count(&self) -> usize {
        self.rope.len_lines()
    }

    fn line_text(&self, line_idx: usize) -> String {
        line_without_eol(&self.rope, line_idx)
    }

    fn line_token_types(&self, line_idx: usize, line_text: &str) -> Vec<(Range<usize>, StandardTokenType)> {
        if let Some(cache) = self.token_cache {
            if let Some(Some(types)) = cache.token_types.get(line_idx) {
                return types.clone();
            }
            // Not tokenized yet (below the viewport): plain code until its tokens arrive, as in VS Code. Each
            // line records a token change when it is tokenized, which reparses it. Visible brackets are not
            // affected, because their nesting comes from the lines above, which are tokenized first.
            return vec![(0..line_text.len(), StandardTokenType::Other)];
        }
        // No TextMate grammar: the fallback highlighter is all there will be.
        let spans = highlight_line(line_text, self.lang_id, EditorTab::fallback_theme());
        let mut out: Vec<(Range<usize>, StandardTokenType)> = Vec::with_capacity(spans.len());
        for sp in spans {
            let ty = standard_token_type_from_scope(&sp.scope);
            if let Some(last) = out.last_mut()
                && last.0.end == sp.byte_range.start
                && last.1 == ty
            {
                last.0.end = sp.byte_range.end;
            } else {
                out.push((sp.byte_range, ty));
            }
        }
        out
    }
}

fn token_ranges_to_edits(
    mut ranges: Vec<Range<usize>>,
    total_lines: usize,
    last_line_char_len: usize,
) -> Vec<TextEditInfo> {
    if total_lines == 0 || ranges.is_empty() {
        return Vec::new();
    }
    ranges.retain_mut(|r| {
        r.start = r.start.min(total_lines);
        r.end = r.end.min(total_lines);
        r.start < r.end
    });
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            merged.push(r);
        }
    }
    merged
        .into_iter()
        .filter_map(|r| {
            let start = Length::from_usize(r.start, 0);
            let (end, new_length) = if r.end >= total_lines {
                let last_line = total_lines - 1;
                let end = Length::from_usize(last_line, last_line_char_len);
                let new_len = Length::diff(r.start, 0, last_line, last_line_char_len);
                (end, new_len)
            } else {
                let end = Length::from_usize(r.end, 0);
                let new_len = Length::from_usize(r.end - r.start, 0);
                (end, new_len)
            };
            if start == end && new_length.is_zero() {
                return None;
            }
            Some(TextEditInfo {
                start_offset: start,
                end_offset: end,
                new_length,
            })
        })
        .collect()
}

/// Cached incremental bracket-pair (2,3)-tree AST (`BracketPairsTree`), synced lazily against both
/// `TextBuffer` edits and `TokenizationCache` TextMate token updates.
#[derive(Clone, Debug)]
pub(crate) struct BracketColorCache {
    language_id: String,
    config: BracketConfig,
    ast: Arc<AstNode>,
    buffer_version: u64,
    tokens_revision: u64,
    has_token_cache: bool,
    #[allow(dead_code)]
    last_stats: ParseStats,
}

impl BracketColorCache {
    fn build_full(tab: &EditorTab, token_cache: Option<&TokenizationCache>) -> Self {
        let config = BracketConfig::from_language(&tab.language);
        let buffer_version = tab.buffer.version();
        let tokens_revision = token_cache.map_or(0, |c| c.tokens_revision);
        let has_token_cache = token_cache.is_some();
        let (ast, last_stats) = if config.is_empty() {
            (AstNode::empty_list(), ParseStats::default())
        } else {
            let source = TabTokenSource {
                rope: tab.buffer.rope(),
                lang_id: &tab.language.id,
                token_cache,
            };
            parse_document(&source, &config, &[], None)
        };
        Self {
            language_id: tab.language.id.clone(),
            config,
            ast,
            buffer_version,
            tokens_revision,
            has_token_cache,
            last_stats,
        }
    }

    fn sync(&mut self, tab: &EditorTab, token_cache: Option<&TokenizationCache>) {
        let cur_version = tab.buffer.version();
        let cur_tokens_rev = token_cache.map_or(0, |c| c.tokens_revision);
        let has_tm = token_cache.is_some();

        if self.language_id != tab.language.id || self.has_token_cache != has_tm {
            *self = Self::build_full(tab, token_cache);
            return;
        }
        if self.buffer_version == cur_version && self.tokens_revision == cur_tokens_rev {
            return;
        }
        if self.config.is_empty() {
            self.buffer_version = cur_version;
            self.tokens_revision = cur_tokens_rev;
            return;
        }

        let Some(raw_buf_edits) = tab.buffer.edits_since(self.buffer_version) else {
            *self = Self::build_full(tab, token_cache);
            return;
        };

        let mut combined: Vec<TextEditInfo> = Vec::new();
        for edit in raw_buf_edits {
            combined = combine_text_edit_infos(combined, vec![TextEditInfo::from_line_col_edit(edit)]);
        }

        let rope = tab.buffer.rope();
        let total_lines = rope.len_lines();
        let last_line_char_len = if total_lines == 0 {
            0
        } else {
            line_without_eol(&rope, total_lines - 1).chars().count()
        };

        if let Some(cache) = token_cache
            && self.tokens_revision != cur_tokens_rev
        {
            let Some(ranges) = cache.token_changes_since(self.tokens_revision, cur_version) else {
                *self = Self::build_full(tab, token_cache);
                return;
            };
            let token_edits = token_ranges_to_edits(ranges, total_lines, last_line_char_len);
            if !token_edits.is_empty() {
                combined = combine_text_edit_infos(combined, token_edits);
            }
        }

        if combined.is_empty() {
            self.buffer_version = cur_version;
            self.tokens_revision = cur_tokens_rev;
            return;
        }

        let source = TabTokenSource {
            rope,
            lang_id: &tab.language.id,
            token_cache,
        };
        let (ast, stats) = parse_document(&source, &self.config, &combined, Some(Arc::clone(&self.ast)));
        self.ast = ast;
        self.buffer_version = cur_version;
        self.tokens_revision = cur_tokens_rev;
        self.last_stats = stats;
    }
}

/// A pinned Sticky Scroll scope header rendered at the top of the editor viewport.
#[derive(Clone, Debug)]
pub struct StickyLine {
    pub line_index: usize,
    pub line_number: usize,
    pub spans: Vec<HighlightSpan>,
}

/// True when `trimmed` looks like a structural declaration header worthy of Sticky Scroll pinning
/// (functions, structs, impls, classes, modules, namespaces, traits, enums, test blocks, config sections).
fn is_sticky_header_line(trimmed: &str) -> bool {
    if trimmed.is_empty()
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with('#') && !trimmed.starts_with("#[")
    {
        return false;
    }
    // Skip control-flow blocks unless they are declarations.
    let first_word = trimmed
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .find(|w| !w.is_empty())
        .unwrap_or("");
    if matches!(
        first_word,
        "if" | "else" | "for" | "while" | "loop" | "match" | "switch" | "case" | "try" | "catch" | "finally" | "do" | "return"
    ) {
        return false;
    }
    // Common declaration prefixes across Rust, TS/JS, Python, Go, C/C++, Java, C#, Ruby, PHP.
    let decl_keywords = [
        "fn", "struct", "enum", "trait", "impl", "mod", "pub", "async", "unsafe", "extern",
        "class", "interface", "namespace", "type", "function", "export", "default",
        "def", "func", "package", "module", "describe", "context", "it", "test", "suite",
    ];
    if decl_keywords.contains(&first_word) {
        return true;
    }
    // JSON / YAML / TOML object headers like `"scripts": {` or `dependencies:` or `[package]`
    if (trimmed.starts_with('"') && trimmed.contains("\":"))
        || (trimmed.starts_with('[') && trimmed.ends_with(']') && !trimmed.starts_with("#["))
        || (trimmed.ends_with(':') && !trimmed.contains(' '))
    {
        return true;
    }
    // Method declarations like `render_foo(&self) {` or `foo(bar) {`
    if trimmed.contains('(') && (trimmed.ends_with('{') || trimmed.ends_with(':')) {
        return true;
    }
    false
}

impl EditorTab {
    /// Returns per-character foreground overrides for bracket pair colorization on `line_idx`.
    /// When called outside `visible_lines_with` (e.g. in tests), ensures TextMate tokens are
    /// initialized up to `line_idx` within a single tokenization budget.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn bracket_color_overrides(
        &self,
        line_idx: usize,
        theme: &VsCodeTheme,
    ) -> Vec<crate::ForegroundRun> {
        self.bracket_color_overrides_inner(line_idx, theme, true)
    }

    pub(crate) fn bracket_color_overrides_with_deadline(
        &self,
        line_idx: usize,
        theme: &VsCodeTheme,
        allow_tokenize: bool,
    ) -> Vec<crate::ForegroundRun> {
        self.bracket_color_overrides_inner(line_idx, theme, allow_tokenize)
    }

    fn bracket_color_overrides_inner(
        &self,
        line_idx: usize,
        theme: &VsCodeTheme,
        allow_tokenize: bool,
    ) -> Vec<crate::ForegroundRun> {
        if !self.bracket_pair_colorization || self.large_file {
            return Vec::new();
        }
        let rope = self.buffer.rope();
        let total_lines = rope.len_lines();
        if line_idx >= total_lines {
            return Vec::new();
        }

        if allow_tokenize && self.sync_token_cache(theme) {
            let needs_tok = self
                .token_cache
                .borrow()
                .as_ref()
                .is_some_and(|c| !matches!(c.token_types.get(line_idx), Some(Some(_))));
            if needs_tok {
                let target = total_lines.saturating_sub(1).min(line_idx.saturating_add(256));
                // Start the budget *after* grammar compilation in `sync_token_cache` (matching `visible_lines_with`).
                self.advance_tokenization_to(target, theme, Instant::now() + crate::TOKENIZATION_BUDGET);
            }
        }

        {
            let token_slot = self.token_cache.borrow();
            let token_cache = token_slot.as_ref();
            let mut slot = self.bracket_cache.borrow_mut();
            match slot.as_mut() {
                Some(cache) => cache.sync(self, token_cache),
                None => *slot = Some(BracketColorCache::build_full(self, token_cache)),
            }
        }

        let line_char_len = line_without_eol(&rope, line_idx).chars().count();
        let cache = self.bracket_cache.borrow();
        let Some(cache) = cache.as_ref() else {
            return Vec::new();
        };
        let collected = collect_brackets_on_line(&cache.ast, line_idx, line_char_len, true);
        if collected.is_empty() {
            return Vec::new();
        }
        let palette = BracketPalette::from_theme(theme);
        let mut out = Vec::with_capacity(collected.len());
        for b in collected {
            let color = if b.is_invalid {
                palette.unexpected
            } else {
                palette.colors[b.nesting_level % palette.colors.len()]
            };
            out.push((b.col_start..b.col_end, Some(color), None, None));
        }
        out
    }

    /// Computes up to `max_lines` enclosing Sticky Scroll header lines for `self.scroll_top_line`.
    /// Prefers LSP/document symbol ranges `(start_line, end_line)` when provided, falling back to
    /// cached fold regions filtered for structural declaration headers.
    pub fn sticky_scroll_lines(
        &self,
        theme: &VsCodeTheme,
        max_lines: usize,
        symbol_ranges: Option<&[(usize, usize)]>,
    ) -> Vec<StickyLine> {
        if max_lines == 0 || self.scroll_top_line == 0 || self.webview.is_some() {
            return Vec::new();
        }
        self.ensure_view_cache();
        let rope = self.buffer.rope();
        let total = rope.len_lines();
        let top = self.scroll_top_line.min(total.saturating_sub(1));

        let mut enclosing: Vec<(usize, usize)> = Vec::new();
        if let Some(ranges) = symbol_ranges
            && !ranges.is_empty()
        {
            for &(s, e) in ranges {
                if s < top && e >= top && e > s && s < total {
                    enclosing.push((s, e));
                }
            }
        }
        if enclosing.is_empty()
            && let Some(cache) = self.view_cache.borrow().as_ref()
        {
            for (&s, &e) in &cache.folds {
                if s < top && e >= top && e > s && s < total {
                    let raw = line_without_eol(&rope, s);
                    if is_sticky_header_line(raw.trim()) {
                        enclosing.push((s, e));
                    }
                }
            }
        }
        if enclosing.is_empty() {
            return Vec::new();
        }
        // Sort outermost -> innermost (`start` ascending, larger span first on ties) and deduplicate start lines.
        enclosing.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));
        enclosing.dedup_by_key(|x| x.0);
        // Keep the innermost `max_lines` enclosing scopes if deeply nested.
        if enclosing.len() > max_lines {
            let drop_n = enclosing.len() - max_lines;
            enclosing.drain(..drop_n);
        }

        enclosing
            .into_iter()
            .map(|(line_idx, _)| {
                let raw = line_without_eol(&rope, line_idx);
                let spans = highlight_line(&raw, &self.language.id, theme);
                StickyLine {
                    line_index: line_idx,
                    line_number: line_idx + 1,
                    spans,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sabicode_syntax::SyntaxRegistry;

    fn registry_with_vscode_grammars() -> SyntaxRegistry {
        let mut reg = SyntaxRegistry::new();
        reg.scan_vscode_extensions_dir(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions"),
        );
        reg
    }

    #[test]
    fn bracket_pair_colorization_cycles_depths_skips_strings_and_flags_unexpected() {
        let reg = SyntaxRegistry::new();
        let theme = VsCodeTheme::dark_modern_default();
        let src = "fn demo(a: Vec<i32>) {\n    let s = \"([{\"; // )\n    let x = [1, (2 + 3)];\n}\n)\n";
        let mut tab = EditorTab::new_untitled("demo.rs", src, reg.language_by_id("rust"));
        tab.attach_syntax(&reg);
        tab.bracket_pair_colorization = true;

        let l0 = tab.bracket_color_overrides(0, &theme);
        // `(` depth 0, `)` depth 0, `{` depth 0
        assert_eq!(l0.len(), 3);
        assert_eq!(l0[0].1, l0[1].1);
        assert_eq!(l0[0].1, Some(DEFAULT_BRACKET_PALETTE[0]));

        // String `"([{"` and comment `// )` produce zero bracket overrides.
        let l1 = tab.bracket_color_overrides(1, &theme);
        assert!(l1.is_empty(), "brackets inside string/comment must be ignored: {l1:?}");

        // Inside `{` (depth 1): `[` depth 1, `(` depth 2, `)` depth 2, `]` depth 1.
        let l2 = tab.bracket_color_overrides(2, &theme);
        assert_eq!(l2.len(), 4);
        assert_eq!(l2[0].1, Some(DEFAULT_BRACKET_PALETTE[1]));
        assert_eq!(l2[1].1, Some(DEFAULT_BRACKET_PALETTE[2]));
        assert_eq!(l2[2].1, Some(DEFAULT_BRACKET_PALETTE[2]));
        assert_eq!(l2[3].1, Some(DEFAULT_BRACKET_PALETTE[1]));

        // Unmatched `)` on line 4 gets unexpected bracket color.
        let l4 = tab.bracket_color_overrides(4, &theme);
        assert_eq!(l4.len(), 1);
        assert_eq!(l4[0].1, Some(DEFAULT_UNEXPECTED_BRACKET));
    }

    #[test]
    fn bracket_colors_after_an_edit_match_a_full_rescan() {
        let reg = SyntaxRegistry::new();
        let theme = VsCodeTheme::dark_modern_default();
        let mut src = String::new();
        for i in 0..700 {
            src.push_str(if i % 7 == 0 {
                "fn f() {\n"
            } else if i % 7 == 6 {
                "}\n"
            } else {
                "    g(a[1], /* ( */ b);\n"
            });
        }
        let lang = reg.language_by_id("rust");
        let mut tab = EditorTab::new_untitled("a.rs", &src, lang.clone());
        let all = |t: &EditorTab| {
            (0..t.buffer.rope().len_lines())
                .map(|l| t.bracket_color_overrides(l, &theme))
                .collect::<Vec<_>>()
        };
        let _ = all(&tab);
        // An unmatched opener deep in the file shifts the depth of every bracket after it.
        let at = tab.buffer.rope().line_to_char(400);
        tab.buffer.apply_edits(vec![sabicode_buffer::TextEdit {
            range: at..at,
            new_text: "{\n".into(),
        }]);
        let fresh = EditorTab::new_untitled("a.rs", &tab.buffer.text(), lang);
        assert_eq!(all(&tab), all(&fresh));
        // Incremental 2-3 tree parse must have reused untouched subtrees before line 400.
        let reused = tab.bracket_cache.borrow().as_ref().unwrap().last_stats.nodes_reused;
        assert!(reused > 0, "expected incremental AST reuse after edit, got {reused}");
    }

    #[test]
    fn bracket_ast_follows_textmate_tokens_for_rust_raw_strings_and_nested_comments() {
        let reg = registry_with_vscode_grammars();
        let theme = VsCodeTheme::dark_modern_default();
        // A small regex/char lexer gets raw strings `r#"..."#` and nested `/* /* */ */` comments wrong.
        let src = "\
fn raw_demo() {
    let raw = r#\"
        \" } ] ) (
    \"#;
    /* outer /* inner } */ still comment ( */
    let ok = [1, (2)];
}
";
        let mut tab = EditorTab::new_untitled("raw.rs", src, reg.language_by_id("rust"));
        tab.attach_syntax(&reg);
        tab.bracket_pair_colorization = true;

        // Line 0: `(` depth 0, `)` depth 0, `{` depth 0 (matched with line 6 `}`, NOT corrupted by raw string!)
        let l0 = tab.bracket_color_overrides(0, &theme);
        assert_eq!(l0.len(), 3);
        assert_eq!(l0[2].1, Some(DEFAULT_BRACKET_PALETTE[0]));

        // Lines 2 & 4 (inside multi-line raw string and nested block comment) must emit NO brackets.
        assert!(tab.bracket_color_overrides(2, &theme).is_empty());
        assert!(tab.bracket_color_overrides(4, &theme).is_empty());

        // Line 5: inside `{` (depth 1): `[` depth 1, `(` depth 2, `)` depth 2, `]` depth 1.
        let l5 = tab.bracket_color_overrides(5, &theme);
        assert_eq!(l5.len(), 4);
        assert_eq!(l5[0].1, Some(DEFAULT_BRACKET_PALETTE[1]));
        assert_eq!(l5[1].1, Some(DEFAULT_BRACKET_PALETTE[2]));
        assert_eq!(l5[2].1, Some(DEFAULT_BRACKET_PALETTE[2]));
        assert_eq!(l5[3].1, Some(DEFAULT_BRACKET_PALETTE[1]));

        // Line 6: closing `}` matches line 0 `{` at depth 0.
        let l6 = tab.bracket_color_overrides(6, &theme);
        assert_eq!(l6.len(), 1);
        assert_eq!(l6[0].1, Some(DEFAULT_BRACKET_PALETTE[0]));
    }

    #[test]
    fn bracket_ast_colorizes_typescript_template_interpolations_via_meta_embedded() {
        let reg = registry_with_vscode_grammars();
        let theme = VsCodeTheme::dark_modern_default();
        let src = "function f() {\n    return `text (not bracket) ${(1 + 2)} }`;\n}\n";
        let mut tab = EditorTab::new_untitled("t.ts", src, reg.language_by_id("typescript"));
        tab.attach_syntax(&reg);
        tab.bracket_pair_colorization = true;

        // Pump the viewport tokenizer just like the workbench frame loop until TextMate finishes
        // compiling and tokenizing `TypeScript.tmLanguage.json`.
        for _ in 0..32 {
            let _ = tab.visible_highlighted_lines(&theme);
            if !tab.tokenization_pending() {
                break;
            }
        }
        assert!(!tab.tokenization_pending(), "TypeScript tokenization should finish within a few frames");

        let l1 = tab.bracket_color_overrides(1, &theme);
        // Only the `(` and `)` inside `${(1 + 2)}` are code brackets; `(not bracket)` and trailing `}` are string text.
        assert_eq!(l1.len(), 2, "expected only interpolation parens, got {l1:?}");
        assert_eq!(l1[0].1, Some(DEFAULT_BRACKET_PALETTE[1]));
        assert_eq!(l1[1].1, Some(DEFAULT_BRACKET_PALETTE[1]));
    }

    #[test]
    fn bracket_ast_respects_colorized_bracket_pairs_in_markdown() {
        let reg = registry_with_vscode_grammars();
        let theme = VsCodeTheme::dark_modern_default();
        // Markdown defines `"colorizedBracketPairs": []` in VS Code's language-configuration.json.
        let src = "See [link](https://example.com) and {braces}.\n";
        let mut tab = EditorTab::new_untitled("README.md", src, reg.language_by_id("markdown"));
        tab.attach_syntax(&reg);
        tab.bracket_pair_colorization = true;
        assert!(tab.bracket_color_overrides(0, &theme).is_empty());
    }

    #[test]
    fn sticky_scroll_extracts_enclosing_scopes() {
        let reg = SyntaxRegistry::new();
        let theme = VsCodeTheme::dark_modern_default();
        let src = "\
mod outer {
    impl Widget {
        pub fn render(&self) {
            let a = 1;
            let b = 2;
            let c = 3;
        }
    }
}
";
        let mut tab = EditorTab::new_untitled("widget.rs", src, reg.language_by_id("rust"));
        tab.scroll_top_line = 4;
        let sticky = tab.sticky_scroll_lines(&theme, 5, None);
        let lines: Vec<usize> = sticky.iter().map(|s| s.line_index).collect();
        assert_eq!(lines, vec![0, 1, 2]);
    }
}
