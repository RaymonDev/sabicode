//! Bracket Pair Colorization (`editor.bracketPairColorization.enabled`) and Sticky Scroll
//! (`editor.stickyScroll.enabled`). They follow the behavior of VS Code's `bracketPairsTextModelPart` and
//! `stickyScrollProvider`; the bracket depths come from a small lexer, not from VS Code's bracket pair AST.

use sabicode_syntax::{HighlightSpan, highlight_line};
use sabicode_theme::{Rgba, VsCodeTheme};

use crate::{EditorTab, line_without_eol};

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

/// Lexer state is saved every this many lines, so an edit only rescans from the checkpoint before it.
const CHECKPOINT_EVERY: usize = 128;

/// Cached per-line bracket color assignments `(char_col, color_index: None = unexpected)`.
///
/// Lines are scanned lazily, only as far as the editor asks for, and an edit drops the lines from the
/// checkpoint before the first changed line. Typing therefore rescans a few hundred lines, not the file.
#[derive(Clone, Debug)]
pub(crate) struct BracketColorCache {
    pub buffer_version: u64,
    pub language_id: String,
    /// Per line: `(char_col, Option<depth_index>)` where `None` means unexpected/unmatched closer.
    pub lines: Vec<Vec<(usize, Option<usize>)>>,
    /// `checkpoints[k]` = lexer state at the start of line `k * CHECKPOINT_EVERY`.
    checkpoints: Vec<(LexState, Vec<char>)>,
    /// Lexer state at the start of line `lines.len()`.
    state: LexState,
    stack: Vec<char>,
}

impl BracketColorCache {
    fn new(tab: &EditorTab) -> Self {
        Self {
            buffer_version: tab.buffer.version(),
            language_id: tab.language.id.clone(),
            lines: Vec::new(),
            checkpoints: Vec::new(),
            state: LexState::Code,
            stack: Vec::with_capacity(64),
        }
    }

    /// Drops every scanned line from the checkpoint at or before `first_changed`.
    fn invalidate_from(&mut self, first_changed: usize) {
        if first_changed >= self.lines.len() {
            return;
        }
        let k = first_changed / CHECKPOINT_EVERY;
        let (state, stack) = self.checkpoints[k].clone();
        self.checkpoints.truncate(k + 1);
        self.lines.truncate(k * CHECKPOINT_EVERY);
        self.state = state;
        self.stack = stack;
    }

    /// Scans lines until `last_line` (inclusive) is known.
    fn extend_to(&mut self, tab: &EditorTab, last_line: usize) {
        let rope = tab.buffer.rope();
        let end = last_line.min(rope.len_lines().saturating_sub(1));
        if self.lines.len() > end {
            return;
        }
        let lang_id = tab.language.id.as_str();
        let flags = LexFlags {
            use_hash: hash_line_comments(lang_id),
            use_c: c_style_comments(lang_id),
            rust_lifetimes: lang_id == "rust",
            backtick_strings: matches!(lang_id, "javascript" | "typescript" | "javascriptreact" | "typescriptreact" | "go"),
        };
        let mut chars: Vec<char> = Vec::new();
        for line_idx in self.lines.len()..=end {
            if line_idx % CHECKPOINT_EVERY == 0 && self.checkpoints.len() == line_idx / CHECKPOINT_EVERY {
                self.checkpoints.push((self.state, self.stack.clone()));
            }
            chars.clear();
            chars.extend(line_without_eol(&rope, line_idx).chars());
            let line = scan_line(&chars, flags, &mut self.state, &mut self.stack);
            self.lines.push(line);
        }
    }
}

#[derive(Clone, Copy)]
struct LexFlags {
    use_hash: bool,
    use_c: bool,
    rust_lifetimes: bool,
    backtick_strings: bool,
}

/// Minimal multi-line lexical state so whole-file bracket nesting ignores strings & comments
/// even for lines below the incremental TextMate tokenization frontier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LexState {
    Code,
    BlockComment,
    BacktickString,
}

fn hash_line_comments(lang_id: &str) -> bool {
    matches!(
        lang_id,
        "python" | "ruby" | "shellscript" | "bash" | "sh" | "yaml" | "toml" | "perl" | "dockerfile" | "makefile" | "r"
    )
}

fn c_style_comments(lang_id: &str) -> bool {
    !hash_line_comments(lang_id) && !matches!(lang_id, "html" | "xml" | "markdown" | "plaintext")
}

/// Scans one line, updating the multi-line lexer `state` and the open-bracket `stack`, and returns the
/// nesting depth of every `()[]{}` bracket on it.
fn scan_line(chars: &[char], flags: LexFlags, state: &mut LexState, stack: &mut Vec<char>) -> Vec<(usize, Option<usize>)> {
    let LexFlags { use_hash, use_c, rust_lifetimes, backtick_strings } = flags;
    {
        let len = chars.len();
        let mut line_brackets: Vec<(usize, Option<usize>)> = Vec::new();
        let mut i = 0usize;
        let mut in_string: Option<char> = None;

        while i < len {
            let c = chars[i];
            match *state {
                LexState::BlockComment => {
                    if c == '*' && i + 1 < len && chars[i + 1] == '/' {
                        *state = LexState::Code;
                        i += 2;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                LexState::BacktickString => {
                    if c == '\\' && i + 1 < len {
                        i += 2;
                    } else if c == '`' {
                        *state = LexState::Code;
                        i += 1;
                    } else {
                        i += 1;
                    }
                    continue;
                }
                LexState::Code => {}
            }

            if let Some(q) = in_string {
                if c == '\\' && i + 1 < len {
                    i += 2;
                } else if c == q {
                    in_string = None;
                    i += 1;
                } else {
                    i += 1;
                }
                continue;
            }

            // Line comments
            if use_c && c == '/' && i + 1 < len && chars[i + 1] == '/' {
                break;
            }
            if use_hash && c == '#' {
                break;
            }
            // Block comments
            if use_c && c == '/' && i + 1 < len && chars[i + 1] == '*' {
                *state = LexState::BlockComment;
                i += 2;
                continue;
            }
            // String literals
            if c == '"' {
                in_string = Some('"');
                i += 1;
                continue;
            }
            if c == '`' && backtick_strings {
                *state = LexState::BacktickString;
                i += 1;
                continue;
            }
            if c == '\'' {
                if rust_lifetimes {
                    // Distinguish char literal `'x'` / `'\n'` from lifetime `'a` / `'static`.
                    if i + 2 < len && chars[i + 1] != '\\' && chars[i + 2] == '\'' {
                        i += 3;
                        continue;
                    }
                    if i + 3 < len && chars[i + 1] == '\\' && chars[i + 3] == '\'' {
                        i += 4;
                        continue;
                    }
                    // Otherwise it's a Rust lifetime (`'a`), not a string!
                    i += 1;
                    continue;
                } else {
                    in_string = Some('\'');
                    i += 1;
                    continue;
                }
            }

            // Brackets
            match c {
                '(' | '[' | '{' => {
                    let expected = match c {
                        '(' => ')',
                        '[' => ']',
                        _ => '}',
                    };
                    let depth = stack.len();
                    stack.push(expected);
                    line_brackets.push((i, Some(depth)));
                }
                ')' | ']' | '}' => {
                    if stack.last() == Some(&c) {
                        stack.pop();
                        line_brackets.push((i, Some(stack.len())));
                    } else if let Some(pos) = stack.iter().rposition(|&exp| exp == c) {
                        // Error recovery: unwind unmatched inner openers so outer pairs keep matching.
                        stack.truncate(pos);
                        line_brackets.push((i, Some(stack.len())));
                    } else {
                        line_brackets.push((i, None));
                    }
                }
                _ => {}
            }
            i += 1;
        }
        line_brackets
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
    pub(crate) fn bracket_color_overrides(
        &self,
        line_idx: usize,
        theme: &VsCodeTheme,
    ) -> Vec<crate::ForegroundRun> {
        if !self.bracket_pair_colorization {
            return Vec::new();
        }
        {
            let mut slot = self.bracket_cache.borrow_mut();
            if slot.as_ref().is_none_or(|c| c.language_id != self.language.id) {
                *slot = Some(BracketColorCache::new(self));
            }
            let cache = slot.as_mut().expect("just initialised");
            let version = self.buffer.version();
            if cache.buffer_version != version {
                if let Some(first) = self.buffer.first_changed_line_since(cache.buffer_version) {
                    cache.invalidate_from(first);
                }
                cache.buffer_version = version;
            }
            cache.extend_to(self, line_idx);
        }
        let palette = BracketPalette::from_theme(theme);
        let cache = self.bracket_cache.borrow();
        let Some(entries) = cache.as_ref().and_then(|c| c.lines.get(line_idx)) else {
            return Vec::new();
        };
        if entries.is_empty() {
            return Vec::new();
        }
        let non_code = self.line_non_code_mask(line_idx);
        let mut out = Vec::with_capacity(entries.len());
        for &(col, depth_opt) in entries {
            if non_code.get(col).copied().unwrap_or(false) {
                continue;
            }
            let color = match depth_opt {
                Some(d) => palette.colors[d % palette.colors.len()],
                None => palette.unexpected,
            };
            out.push((col..col + 1, Some(color), None, None));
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
            src.push_str(if i % 7 == 0 { "fn f() {\n" } else if i % 7 == 6 { "}\n" } else { "    g(a[1], /* ( */ b);\n" });
        }
        let lang = reg.language_by_id("rust");
        let mut tab = EditorTab::new_untitled("a.rs", &src, lang.clone());
        let all = |t: &EditorTab| (0..t.buffer.rope().len_lines()).map(|l| t.bracket_color_overrides(l, &theme)).collect::<Vec<_>>();
        let _ = all(&tab);
        // An unmatched opener deep in the file shifts the depth of every bracket after it.
        let at = tab.buffer.rope().line_to_char(400);
        tab.buffer.apply_edits(vec![sabicode_buffer::TextEdit { range: at..at, new_text: "{\n".into() }]);
        let fresh = EditorTab::new_untitled("a.rs", &tab.buffer.text(), lang);
        assert_eq!(all(&tab), all(&fresh));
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
