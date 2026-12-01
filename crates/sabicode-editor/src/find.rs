//! In-editor Find & Replace (`reference/vscode/src/vs/editor/contrib/find/`):
//! - Match Case (`Aa`), Whole Word (`ab`), Regular Expression (`.*`), Find in Selection, Preserve Case
//! - Cached match ranges for O(visible_lines) editor & minimap highlighting
//! - Incremental nearest-match search while typing, wrapping Next / Previous navigation, and
//!   capture-group / case-preserving Replace & Replace All.

use super::*;
use regex::{Regex, RegexBuilder};
use sabicode_search::ReplacePattern;

/// Maximum matches materialized for a single document search (matches VS Code's `MATCHES_LIMIT`).
const MAX_FIND_MATCHES: usize = 20_000;

/// Options for the in-editor Find & Replace widget.
/// Matches VS Code defaults (`match_case: false`, `whole_word: false`, `is_regex: false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FindOptions {
    pub match_case: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub find_in_selection: bool,
    pub preserve_case: bool,
}

#[derive(Clone)]
pub(crate) struct FindCache {
    version: u64,
    query: String,
    options: FindOptions,
    scope: Option<Range<usize>>,
    matches: Arc<Vec<Range<usize>>>,
    error: Option<String>,
}

/// Compiles an in-editor find pattern using VS Code's case / whole-word / regex rules.
pub fn compile_find_regex(query: &str, options: FindOptions) -> Result<Regex, String> {
    let base = if options.is_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let pattern = if options.whole_word {
        if options.is_regex {
            format!(r"\b(?:{base})\b")
        } else {
            let starts_word = query.chars().next().is_some_and(is_word_char);
            let ends_word = query.chars().last().is_some_and(is_word_char);
            let prefix = if starts_word { r"\b" } else { "" };
            let suffix = if ends_word { r"\b" } else { "" };
            format!("{prefix}{base}{suffix}")
        }
    } else {
        base
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.match_case)
        .multi_line(true)
        .crlf(true)
        .build()
        .map_err(|e| e.to_string())
}

impl FindOptions {
    fn replace_pattern(&self, replace_text: &str) -> ReplacePattern {
        if self.is_regex {
            ReplacePattern::parse(replace_text)
        } else {
            ReplacePattern::from_static(replace_text)
        }
    }
}

impl EditorTab {
    /// Cached char ranges of every match for `self.find_query` under `self.find_options`, plus any regex error.
    pub fn find_matches(&self) -> (Arc<Vec<Range<usize>>>, Option<String>) {
        if self.find_query.is_empty() {
            return (Arc::new(Vec::new()), None);
        }
        let version = self.buffer.version();
        let scope = if self.find_options.find_in_selection {
            self.find_selection_scope.clone()
        } else {
            None
        };
        if let Some(cached) = self.find_cache.borrow().as_ref()
            && cached.version == version
            && cached.query == self.find_query
            && cached.options == self.find_options
            && cached.scope == scope
        {
            return (Arc::clone(&cached.matches), cached.error.clone());
        }

        let (matches, error) = match compile_find_regex(&self.find_query, self.find_options) {
            Err(err) => (Vec::new(), Some(err)),
            Ok(re) => {
                let rope = self.buffer.rope();
                let total_chars = rope.len_chars();
                let (scope_start, scope_end) = match &scope {
                    Some(r) => (r.start.min(total_chars), r.end.min(total_chars)),
                    None => (0, total_chars),
                };
                let slice_text = rope.slice(scope_start..scope_end).to_string();
                let mut found = Vec::new();
                let mut prev_byte = 0usize;
                let mut prev_char = scope_start;
                for m in re.find_iter(&slice_text) {
                    if found.len() >= MAX_FIND_MATCHES {
                        break;
                    }
                    let start_b = m.start();
                    let end_b = m.end();
                    prev_char += slice_text[prev_byte..start_b].chars().count();
                    let start_c = prev_char;
                    let match_chars = slice_text[start_b..end_b].chars().count();
                    prev_char += match_chars;
                    prev_byte = end_b;
                    found.push(start_c..start_c + match_chars);
                }
                (found, None)
            }
        };

        let matches = Arc::new(matches);
        *self.find_cache.borrow_mut() = Some(FindCache {
            version,
            query: self.find_query.clone(),
            options: self.find_options,
            scope,
            matches: Arc::clone(&matches),
            error: error.clone(),
        });
        (matches, error)
    }

    /// `(current_1based_match, total_matches, regex_error)` for the Find widget status counter.
    pub fn find_status(&self) -> (Option<usize>, usize, Option<String>) {
        if self.find_query.is_empty() {
            return (None, 0, None);
        }
        let (matches, err) = self.find_matches();
        if err.is_some() {
            return (None, 0, err);
        }
        let sel = self.primary_cursor().selection_range();
        let current = matches.iter().position(|r| *r == sel).map(|i| i + 1);
        (current, matches.len(), None)
    }

    /// Toggles `Find in Selection` (`Alt+L`): locks search to the active selection (or current line if empty).
    pub fn toggle_find_in_selection(&mut self) {
        self.find_options.find_in_selection = !self.find_options.find_in_selection;
        if self.find_options.find_in_selection {
            let sel = self.primary_cursor().selection_range();
            if !sel.is_empty() {
                self.find_selection_scope = Some(sel);
            } else {
                let line = self.line_of(sel.start);
                let start = self.buffer.rope().line_to_char(line);
                let end = self.line_end(line);
                self.find_selection_scope = Some(start..end);
            }
        } else {
            self.find_selection_scope = None;
        }
    }

    /// Incremental search while typing: selects the first match at or after the current selection start
    /// (so typing `"f"`, `"fo"`, `"foo"` stays on the same match instead of skipping ahead).
    pub fn find_select_nearest(&mut self) -> bool {
        let (matches, err) = self.find_matches();
        if err.is_some() || matches.is_empty() {
            return false;
        }
        let from = self.primary_cursor().selection_range().start;
        let target = matches
            .iter()
            .find(|r| r.start >= from)
            .or_else(|| matches.first())
            .cloned();
        if let Some(r) = target {
            self.cursors = vec![Cursor { anchor: r.start, head: r.end }];
            self.ensure_primary_cursor_visible();
            true
        } else {
            false
        }
    }

    /// In-file Find Next (`Ctrl+F` / `Enter` / `F3`), wrapping around to the top.
    pub fn find_next(&mut self) -> bool {
        let (matches, err) = self.find_matches();
        if err.is_some() || matches.is_empty() {
            return false;
        }
        let sel = self.primary_cursor().selection_range();
        let target = matches
            .iter()
            .find(|r| if sel.is_empty() { r.start > sel.end } else { r.start >= sel.end })
            .or_else(|| matches.first())
            .cloned();
        if let Some(r) = target {
            self.cursors = vec![Cursor { anchor: r.start, head: r.end }];
            self.ensure_primary_cursor_visible();
            true
        } else {
            false
        }
    }

    /// In-file Find Previous (`Shift+Enter` / `Shift+F3`), wrapping around to the bottom.
    pub fn find_previous(&mut self) -> bool {
        let (matches, err) = self.find_matches();
        if err.is_some() || matches.is_empty() {
            return false;
        }
        let before = self.primary_cursor().selection_range().start;
        let target = matches
            .iter()
            .rev()
            .find(|r| r.start < before)
            .or_else(|| matches.last())
            .cloned();
        if let Some(r) = target {
            self.cursors = vec![Cursor { anchor: r.start, head: r.end }];
            self.ensure_primary_cursor_visible();
            true
        } else {
            false
        }
    }

    /// `editor.action.replaceOne`: replaces the active match if selected, then advances to the next match.
    pub fn replace_one(&mut self) -> bool {
        if self.find_query.is_empty() {
            return false;
        }
        let (matches, err) = self.find_matches();
        if err.is_some() || matches.is_empty() {
            return false;
        }
        let sel = self.primary_cursor().selection_range();
        if matches.contains(&sel)
            && let Ok(re) = compile_find_regex(&self.find_query, self.find_options)
        {
            // The groups come from matching in place, so anchors and `\b` see the surrounding text.
            let rope = self.buffer.rope();
            let text = rope.to_string();
            let (start_b, end_b) = (rope.char_to_byte(sel.start), rope.char_to_byte(sel.end));
            let pattern = self.find_options.replace_pattern(&self.replace_text);
            let replacement = match re.captures_at(&text, start_b).filter(|c| c.get(0).is_some_and(|m| m.start() == start_b && m.end() == end_b)) {
                Some(caps) => pattern.build_from_captures(&caps, self.find_options.preserve_case),
                None => pattern.build(&[&text[start_b..end_b]], self.find_options.preserve_case),
            };
            let caret = sel.start + replacement.chars().count();
            let edits = vec![TextEdit {
                range: sel,
                new_text: replacement,
            }];
            if let Some(scope) = self.find_selection_scope.as_mut() {
                scope.start = map_offset(scope.start, &edits);
                scope.end = map_offset(scope.end, &edits);
            }
            self.apply_edits_with_cursors(edits, vec![Cursor::new(caret)]);
        }
        self.find_next()
    }

    /// `editor.action.replaceAll`: replaces all matches in one undoable step; returns replacement count.
    /// Every match in the scope is replaced, not only the `MAX_FIND_MATCHES` the widget highlights.
    pub fn replace_all(&mut self) -> usize {
        if self.find_query.is_empty() {
            return 0;
        }
        let Ok(re) = compile_find_regex(&self.find_query, self.find_options) else {
            return 0;
        };
        let rope = self.buffer.rope();
        let total_chars = rope.len_chars();
        let scope = match self.find_selection_scope.clone().filter(|_| self.find_options.find_in_selection) {
            Some(r) => r.start.min(total_chars)..r.end.min(total_chars),
            None => 0..total_chars,
        };
        let text = rope.slice(scope.clone()).to_string();
        let pattern = self.find_options.replace_pattern(&self.replace_text);
        let mut edits: Vec<TextEdit> = Vec::new();
        let (mut prev_byte, mut prev_char) = (0usize, scope.start);
        for caps in re.captures_iter(&text) {
            let Some(m) = caps.get(0) else { continue };
            prev_char += text[prev_byte..m.start()].chars().count();
            let start = prev_char;
            prev_char += m.as_str().chars().count();
            prev_byte = m.end();
            edits.push(TextEdit {
                range: start..prev_char,
                new_text: pattern.build_from_captures(&caps, self.find_options.preserve_case),
            });
        }
        let count = edits.len();
        if count > 0 {
            let caret = map_offset(self.primary_cursor().head, &edits);
            if let Some(scope) = self.find_selection_scope.as_mut() {
                scope.start = map_offset(scope.start, &edits);
                scope.end = map_offset(scope.end, &edits);
            }
            self.apply_edits_with_cursors(edits, vec![Cursor::new(caret)]);
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::rust_tab;

    #[test]
    fn case_insensitive_default_and_whole_word_and_regex() {
        let mut tab = rust_tab("Foo foo foobar FOO\n");
        tab.find_query = "foo".into();
        // Default: case-insensitive, non-whole-word -> matches all 4!
        let (matches, err) = tab.find_matches();
        assert!(err.is_none());
        assert_eq!(matches.len(), 4);

        // Match Case -> only "foo" and "foobar" (2 matches)
        tab.find_options.match_case = true;
        assert_eq!(tab.find_matches().0.len(), 2);

        // Whole Word + Match Case -> only "foo" (1 match)
        tab.find_options.whole_word = true;
        assert_eq!(tab.find_matches().0.len(), 1);
        assert!(tab.find_next());
        assert_eq!(tab.find_status(), (Some(1), 1, None));

        // Invalid regex reports an error without panicking
        tab.find_options = FindOptions { is_regex: true, ..Default::default() };
        tab.find_query = "[unclosed".into();
        let (cur, total, err) = tab.find_status();
        assert_eq!((cur, total), (None, 0));
        assert!(err.is_some());
    }

    #[test]
    fn regex_capture_replace_and_preserve_case_and_selection_scope() {
        let mut tab = rust_tab("fn foo_1() {}\nfn foo_2() {}\n");
        tab.find_options.is_regex = true;
        tab.find_query = r"foo_(\d+)".into();
        tab.replace_text = "bar_$1".into();
        assert_eq!(tab.replace_all(), 2);
        assert_eq!(tab.buffer.text(), "fn bar_1() {}\nfn bar_2() {}\n");

        // VS Code's replace patterns: a group next to word characters, the whole match, case operations.
        let mut tab = rust_tab("foo_1 foo_2\n");
        tab.find_options.is_regex = true;
        tab.find_query = r"foo_(\d)".into();
        tab.replace_text = r"$1_v2 [$&] \u$0".into();
        assert_eq!(tab.replace_all(), 2);
        assert_eq!(tab.buffer.text(), "1_v2 [foo_1] Foo_1 2_v2 [foo_2] Foo_2\n");

        // Replace All is not limited to the matches the widget highlights.
        let mut tab = rust_tab(&"x ".repeat(MAX_FIND_MATCHES + 5));
        tab.find_query = "x".into();
        tab.replace_text = "y".into();
        assert_eq!(tab.replace_all(), MAX_FIND_MATCHES + 5);
        assert!(!tab.buffer.text().contains('x'));

        // Preserve case
        let mut tab = rust_tab("foo Foo FOO");
        tab.find_options = FindOptions { preserve_case: true, ..Default::default() };
        tab.find_query = "foo".into();
        tab.replace_text = "bar".into();
        assert_eq!(tab.replace_all(), 3);
        assert_eq!(tab.buffer.text(), "bar Bar BAR");

        // Find in selection restricts matches & replace_all to the captured range
        let mut tab = rust_tab("aaa\naaa\naaa\n");
        tab.cursors = vec![Cursor { anchor: 4, head: 7 }]; // second "aaa"
        tab.toggle_find_in_selection();
        tab.find_query = "aaa".into();
        tab.replace_text = "bbb".into();
        assert_eq!(tab.find_matches().0.len(), 1);
        assert_eq!(tab.replace_all(), 1);
        assert_eq!(tab.buffer.text(), "aaa\nbbb\naaa\n");
    }

    #[test]
    fn incremental_nearest_stays_on_current_match() {
        let mut tab = rust_tab("alpha beta alpha\n");
        tab.cursors = vec![Cursor::new(0)];
        tab.find_query = "a".into();
        assert!(tab.find_select_nearest());
        assert_eq!(tab.primary_cursor().selection_range(), 0..1);
        tab.find_query = "alp".into();
        assert!(tab.find_select_nearest());
        assert_eq!(tab.primary_cursor().selection_range(), 0..3);
        // Next advances to second "alpha"
        assert!(tab.find_next());
        assert_eq!(tab.primary_cursor().selection_range(), 11..14);
        // Previous returns to first "alpha"
        assert!(tab.find_previous());
        assert_eq!(tab.primary_cursor().selection_range(), 0..3);
    }
}
