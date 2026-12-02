//! Word navigation/deletion, line indentation & operations, auto-closing brackets/quotes,
//! bracket-pair matching, and indent guides.
//!
//! Ported from `reference/vscode/src/vs/editor/common`:
//! - `core/wordCharacterClassifier.ts` & `cursor/cursorWordOperations.ts`
//! - `commands/shiftCommand.ts` & `contrib/linesOperations/browser/linesOperations.ts`
//! - `cursor/cursorTypeEditOperations.ts`
//! - `contrib/bracketMatching/browser/bracketMatching.ts`
//! - `model/guidesTextModelPart.ts`

use super::*;

/// VS Code's default `editor.wordSeparators` (`USUAL_WORD_SEPARATORS`).
const WORD_SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// Default `autoCloseBefore` for brackets (`languageConfiguration.ts`).
const DEFAULT_AUTO_CLOSE_BEFORE_BRACKET: &str = ";:.,=}])> \t\r\n";
/// Default `autoCloseBefore` for quotes.
const DEFAULT_AUTO_CLOSE_BEFORE_QUOTE: &str = ";:.,=}])>`\"' \t\r\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordCharClass {
    Regular,
    Whitespace,
    Separator,
}

fn classify_word_char(c: char) -> WordCharClass {
    if c == ' ' || c == '\t' || c.is_whitespace() {
        WordCharClass::Whitespace
    } else if WORD_SEPARATORS.contains(c) {
        WordCharClass::Separator
    } else {
        WordCharClass::Regular
    }
}

fn is_quote_char(c: char) -> bool {
    matches!(c, '\'' | '"' | '`')
}

/// Finds the start of the previous word on `line` before `col` (0-based char offset in `line`),
/// ported from `WordOperations._doFindPreviousWordOnLine` / `moveWordLeft(WordStartFast)`.
fn prev_word_col(line: &[char], col: usize, fast: bool) -> usize {
    let mut i = col.min(line.len());
    // Skip whitespace leftwards.
    while i > 0 && classify_word_char(line[i - 1]) == WordCharClass::Whitespace {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let first_class = classify_word_char(line[i - 1]);
    let end = i;
    while i > 0 && classify_word_char(line[i - 1]) == first_class {
        i -= 1;
    }
    // VS Code `WordStartFast`: skip over a single separator character immediately preceded by a regular word
    // (e.g. jumping left from after `foo.` lands at `foo`, not `.`).
    if fast
        && first_class == WordCharClass::Separator
        && end - i == 1
        && i > 0
        && classify_word_char(line[i - 1]) == WordCharClass::Regular
    {
        while i > 0 && classify_word_char(line[i - 1]) == WordCharClass::Regular {
            i -= 1;
        }
    }
    i
}

/// Finds the end of the next word on `line` from `col` (0-based char offset in `line`),
/// ported from `WordOperations.moveWordRight(WordEnd)`.
fn next_word_col(line: &[char], col: usize) -> usize {
    let len = line.len();
    let mut i = col.min(len);
    // Skip whitespace rightwards.
    while i < len && classify_word_char(line[i]) == WordCharClass::Whitespace {
        i += 1;
    }
    if i >= len {
        return len;
    }
    let first_class = classify_word_char(line[i]);
    let start = i;
    while i < len && classify_word_char(line[i]) == first_class {
        i += 1;
    }
    // VS Code `WordEnd`: skip over a single separator immediately followed by a regular word.
    if first_class == WordCharClass::Separator
        && i - start == 1
        && i < len
        && classify_word_char(line[i]) == WordCharClass::Regular
    {
        while i < len && classify_word_char(line[i]) == WordCharClass::Regular {
            i += 1;
        }
    }
    i
}

impl EditorTab {
    /// One level of indentation according to `editor.insertSpaces` and `editor.tabSize`.
    pub fn indent_unit(&self) -> String {
        if self.insert_spaces {
            " ".repeat(self.tab_size.max(1))
        } else {
            "\t".to_string()
        }
    }

    /// Word / separator / whitespace range around `pos` (for double-click selection).
    pub fn double_click_range_at(&self, pos: usize) -> Range<usize> {
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        if total == 0 {
            return 0..0;
        }
        let line = rope.char_to_line(pos.min(total));
        let line_start = rope.line_to_char(line);
        let chars: Vec<char> = line_without_eol(&rope, line).chars().collect();
        if chars.is_empty() {
            return line_start..line_start;
        }
        let col = (pos.saturating_sub(line_start)).min(chars.len());
        // Pick the character under the click, falling back to the one immediately before.
        let idx = if col < chars.len() {
            col
        } else {
            col.saturating_sub(1)
        };
        let target_class = classify_word_char(chars[idx]);
        let mut s = idx;
        while s > 0 && classify_word_char(chars[s - 1]) == target_class {
            s -= 1;
        }
        let mut e = idx + 1;
        while e < chars.len() && classify_word_char(chars[e]) == target_class {
            e += 1;
        }
        (line_start + s)..(line_start + e)
    }

    /// Target char index for `cursorWordLeft` (`Ctrl+Left`).
    fn word_left_from(&self, pos: usize) -> usize {
        let rope = self.buffer.rope();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let line_start = rope.line_to_char(line);
        let col = pos - line_start;
        if col == 0 {
            if line == 0 {
                return 0;
            }
            let prev = line - 1;
            return rope.line_to_char(prev) + self.buffer.line_content_len_chars(prev);
        }
        let chars: Vec<char> = line_without_eol(&rope, line).chars().collect();
        let fast = self.cursors.len() == 1;
        line_start + prev_word_col(&chars, col, fast)
    }

    /// Target char index for `cursorWordRight` (`Ctrl+Right`).
    fn word_right_from(&self, pos: usize) -> usize {
        let rope = self.buffer.rope();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let line_start = rope.line_to_char(line);
        let content_len = self.buffer.line_content_len_chars(line);
        let col = pos - line_start;
        if col >= content_len {
            if line + 1 >= self.buffer.len_lines() {
                return line_start + content_len;
            }
            return rope.line_to_char(line + 1);
        }
        let chars: Vec<char> = line_without_eol(&rope, line).chars().collect();
        line_start + next_word_col(&chars, col)
    }

    /// `cursorWordLeft` / `cursorWordLeftSelect` (`Ctrl+Left` / `Ctrl+Shift+Left`).
    pub fn move_word_left(&mut self, extend: bool) {
        self.clear_desired_columns();
        self.move_cursors_with(extend, |this, c| this.word_left_from(c.head));
    }

    /// `cursorWordRight` / `cursorWordRightSelect` (`Ctrl+Right` / `Ctrl+Shift+Right`).
    pub fn move_word_right(&mut self, extend: bool) {
        self.clear_desired_columns();
        self.move_cursors_with(extend, |this, c| this.word_right_from(c.head));
    }

    /// `deleteWordLeft` (`Ctrl+Backspace`).
    pub fn delete_word_left(&mut self) {
        self.dedup_cursors();
        self.clear_desired_columns();
        self.next_edit_kind = self.cursors.iter().all(Cursor::is_empty).then_some(EditKind::DeletingLeft);
        let edits: Vec<TextEdit> = self
            .cursors
            .iter()
            .map(|c| {
                let range = if !c.is_empty() {
                    c.selection_range()
                } else {
                    self.word_left_from(c.head)..c.head
                };
                TextEdit { range, new_text: String::new() }
            })
            .filter(|e| !e.range.is_empty())
            .collect();
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, true);
        }
    }

    /// `deleteWordRight` (`Ctrl+Delete`).
    pub fn delete_word_right(&mut self) {
        self.dedup_cursors();
        self.clear_desired_columns();
        self.next_edit_kind = self.cursors.iter().all(Cursor::is_empty).then_some(EditKind::DeletingRight);
        let edits: Vec<TextEdit> = self
            .cursors
            .iter()
            .map(|c| {
                let range = if !c.is_empty() {
                    c.selection_range()
                } else {
                    c.head..self.word_right_from(c.head)
                };
                TextEdit { range, new_text: String::new() }
            })
            .filter(|e| !e.range.is_empty())
            .collect();
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, true);
        }
    }

    /// `tab`: VS Code's smart Tab behavior.
    /// - If any cursor selects across multiple lines (or spans an entire line), indents the selected lines.
    /// - Otherwise inserts spaces up to the next tab stop (or `\t` when `insertSpaces: false`).
    pub fn tab_indent(&mut self) {
        let multiline = self.cursors.iter().any(|c| {
            if c.is_empty() {
                return false;
            }
            let r = c.selection_range();
            let s_line = self.line_of(r.start);
            let e_line = self.line_of(r.end);
            if s_line != e_line {
                return true;
            }
            let line_start = self.buffer.rope().line_to_char(s_line);
            let line_len = self.buffer.line_content_len_chars(s_line);
            line_len > 0 && r.start == line_start && r.end == line_start + line_len
        });
        if multiline {
            self.indent_lines();
            return;
        }
        self.dedup_cursors();
        self.clear_desired_columns();
        let tab_size = self.tab_size.max(1);
        let insert_spaces = self.insert_spaces;
        let rope = self.buffer.rope();
        let edits: Vec<TextEdit> = self
            .cursors
            .iter()
            .map(|c| {
                let r = c.selection_range();
                let new_text = if insert_spaces {
                    let line = rope.char_to_line(r.start.min(rope.len_chars()));
                    let line_start = rope.line_to_char(line);
                    let raw = line_without_eol(&rope, line);
                    let vcol = visual_column(&raw, r.start - line_start, tab_size);
                    let spaces = tab_size - (vcol % tab_size);
                    " ".repeat(spaces)
                } else {
                    "\t".to_string()
                };
                TextEdit { range: r, new_text }
            })
            .collect();
        self.apply_cursor_edits(edits, true);
    }

    /// `editor.action.indentLines` (`Ctrl+]`) — ported from `ShiftCommand` (with tab stops).
    pub fn indent_lines(&mut self) {
        self.shift_lines(false);
    }

    /// `outdent` / `editor.action.outdentLines` (`Shift+Tab`, `Ctrl+[`) — ported from `ShiftCommand`.
    pub fn outdent_lines(&mut self) {
        self.shift_lines(true);
    }

    fn shift_lines(&mut self, unshift: bool) {
        self.clear_desired_columns();
        let blocks = self.line_blocks(false);
        let tab_size = self.tab_size.max(1);
        let rope = self.buffer.rope();
        let mut edits: Vec<TextEdit> = Vec::new();
        for b in &blocks {
            let single_line = b.start == b.end;
            for line in b.start..=b.end {
                let raw = line_without_eol(&rope, line);
                let line_start = rope.line_to_char(line);
                if unshift {
                    let ws_chars = raw.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                    if ws_chars == 0 {
                        continue;
                    }
                    let vcol = visual_column(&raw, ws_chars, tab_size);
                    let target_vcol = if vcol == 0 {
                        0
                    } else {
                        ((vcol - 1) / tab_size) * tab_size
                    };
                    let new_ws = if self.insert_spaces {
                        " ".repeat(target_vcol)
                    } else {
                        "\t".repeat(target_vcol / tab_size)
                    };
                    edits.push(TextEdit {
                        range: line_start..(line_start + ws_chars),
                        new_text: new_ws,
                    });
                } else {
                    if !single_line && raw.is_empty() {
                        continue;
                    }
                    let ws_chars = raw.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                    let vcol = visual_column(&raw, ws_chars, tab_size);
                    let target_vcol = (vcol / tab_size + 1) * tab_size;
                    let new_ws = if self.insert_spaces {
                        " ".repeat(target_vcol)
                    } else {
                        "\t".repeat(target_vcol / tab_size)
                    };
                    edits.push(TextEdit {
                        range: line_start..(line_start + ws_chars),
                        new_text: new_ws,
                    });
                }
            }
        }
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, false);
        }
    }

    /// `editor.action.deleteLines` (`Ctrl+Shift+K`, `DeleteLinesAction`).
    pub fn delete_lines(&mut self) {
        self.clear_desired_columns();
        let blocks = self.line_blocks(true);
        let rope = self.buffer.rope();
        let total_lines = self.buffer.len_lines();
        let mut edits = Vec::new();
        for b in &blocks {
            let start = rope.line_to_char(b.start);
            let end = if b.end + 1 < total_lines {
                rope.line_to_char(b.end + 1)
            } else if b.start > 0 {
                // Deleting the last line(s): also remove the newline at the end of the preceding line.
                let prev_end = self.line_end(b.start - 1);
                edits.push(TextEdit {
                    range: prev_end..rope.len_chars(),
                    new_text: String::new(),
                });
                continue;
            } else {
                rope.len_chars()
            };
            if end > start {
                edits.push(TextEdit { range: start..end, new_text: String::new() });
            }
        }
        if edits.is_empty() {
            return;
        }
        // Keep each cursor on the same column of the line that moves into its slot.
        let desired_cols: Vec<usize> = self
            .cursors
            .iter()
            .map(|c| {
                let p = self.buffer.char_to_position(c.head);
                p.character_utf16
            })
            .collect();
        let cursors_before: Vec<(usize, usize)> = self.cursors.iter().map(|c| (c.anchor, c.head)).collect();
        let mut sorted = edits;
        sorted.sort_by_key(|e| e.range.start);
        let mapped_heads: Vec<usize> = self.cursors.iter().map(|c| map_offset(c.head, &sorted)).collect();
        self.buffer.apply_edits_with_cursors_and_undo(sorted, false, cursors_before, Vec::new());
        let max = self.buffer.len_chars();
        self.cursors = mapped_heads
            .into_iter()
            .zip(desired_cols)
            .map(|(h, col)| {
                let line = self.buffer.rope().char_to_line(h.min(max));
                Cursor::new(self.buffer.position_to_char(Position::new(line, col)).min(max))
            })
            .collect();
        self.dedup_cursors();
        self.update_last_undo_cursors_after();
        self.ensure_primary_cursor_visible();
        self.last_edit = None;
    }

    /// `editor.action.insertLineAfter` (`Ctrl+Enter`).
    pub fn insert_line_below(&mut self) {
        self.clear_desired_columns();
        let eol = self.buffer.line_ending().as_str().to_string();
        let rope = self.buffer.rope();
        let mut lines: Vec<usize> = self.cursors.iter().map(|c| self.line_of(c.head)).collect();
        lines.sort_unstable();
        lines.dedup();
        let mut edits = Vec::new();
        for &line in &lines {
            let raw = line_without_eol(&rope, line);
            let leading: String = raw.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let extra = if raw.trim_end().ends_with(['{', '[', '('])
                || (matches!(self.language.id.as_str(), "python" | "yaml") && raw.trim_end().ends_with(':'))
            {
                self.indent_unit()
            } else {
                String::new()
            };
            let end = self.line_end(line);
            edits.push(TextEdit {
                range: end..end,
                new_text: format!("{eol}{leading}{extra}"),
            });
        }
        let mut shift = 0usize;
        let cursors: Vec<Cursor> = edits
            .iter()
            .map(|e| {
                shift += e.new_text.chars().count();
                Cursor::new(e.range.start + shift)
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `editor.action.insertLineBefore` (`Ctrl+Shift+Enter`).
    pub fn insert_line_above(&mut self) {
        self.clear_desired_columns();
        let eol = self.buffer.line_ending().as_str().to_string();
        let rope = self.buffer.rope();
        let mut lines: Vec<usize> = self.cursors.iter().map(|c| self.line_of(c.head)).collect();
        lines.sort_unstable();
        lines.dedup();
        let mut edits = Vec::new();
        let mut indents = Vec::new();
        for &line in &lines {
            let raw = line_without_eol(&rope, line);
            let leading: String = raw.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let start = rope.line_to_char(line);
            indents.push(leading.chars().count());
            edits.push(TextEdit {
                range: start..start,
                new_text: format!("{leading}{eol}"),
            });
        }
        let mut shift = 0usize;
        let cursors: Vec<Cursor> = edits
            .iter()
            .zip(indents)
            .map(|(e, indent_len)| {
                let pos = e.range.start + shift + indent_len;
                shift += e.new_text.chars().count();
                Cursor::new(pos)
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `expandLineSelection` (`Ctrl+L`): selects the entire current line (including its line break);
    /// repeated invocations extend the selection by one more line.
    pub fn select_line(&mut self) {
        self.clear_desired_columns();
        self.break_undo_group();
        let rope = self.buffer.rope();
        let total_lines = self.buffer.len_lines();
        let total_chars = rope.len_chars();
        let moved: Vec<Cursor> = self
            .cursors
            .iter()
            .map(|c| {
                let r = c.selection_range();
                let start_line = rope.char_to_line(r.start.min(total_chars));
                let anchor = rope.line_to_char(start_line);
                let end_line = rope.char_to_line(r.end.min(total_chars));
                let next_line = if end_line + 1 < total_lines {
                    rope.line_to_char(end_line + 1)
                } else {
                    total_chars
                };
                Cursor { anchor, head: next_line }
            })
            .collect();
        self.cursors = moved;
        self.dedup_cursors();
        self.ensure_primary_cursor_visible();
    }

    /// Interactive character typing with VS Code's auto-surrounding, auto-closing brackets/quotes,
    /// and closing-character overtype (`cursorTypeEditOperations.ts`).
    pub fn type_text(&mut self, text: &str) {
        let mut chars = text.chars();
        let Some(ch) = chars.next() else {
            return;
        };
        if chars.next().is_some() {
            self.insert_text(text);
            return;
        }
        self.dedup_cursors();
        self.clear_desired_columns();

        // 1. Auto-surround: any non-empty selection + opener in `surrounding_pairs`.
        if self.cursors.iter().any(|c| !c.is_empty())
            && let Some((open, close)) = self
                .language
                .surrounding_pairs
                .iter()
                .find(|(o, _)| o.chars().count() == 1 && o.starts_with(ch))
                .cloned()
        {
            let rope = self.buffer.rope();
            let mut edits = Vec::new();
            let mut after = Vec::new();
            for c in &self.cursors {
                let r = c.selection_range();
                if r.is_empty() {
                    edits.push(TextEdit { range: r.clone(), new_text: open.clone() });
                    after.push((r.start, r.start, true));
                } else {
                    let selected = rope.slice(r.clone()).to_string();
                    edits.push(TextEdit {
                        range: r.clone(),
                        new_text: format!("{open}{selected}{close}"),
                    });
                    after.push((r.start, r.end, false));
                }
            }
            let open_len = open.chars().count();
            let new_cursors: Vec<Cursor> = after
                .iter()
                .zip(starts_after_edits(&edits))
                .map(|(&(s, e, was_empty), start)| {
                    if was_empty {
                        Cursor::new(start + open_len)
                    } else {
                        Cursor { anchor: start + open_len, head: start + open_len + (e - s) }
                    }
                })
                .collect();
            self.apply_edits_with_cursors(edits, new_cursors);
            return;
        }

        // 2. Overtype closing character (`AutoClosingOvertypeOperation`):
        // If all cursors are carets sitting right before `ch` and `ch` is a closing pair token
        // (and for quotes, quotes are already balanced on the line; for brackets, the char was auto-closed
        // or the closing char is balanced on the line), skip over it instead of duplicating.
        if self.cursors.iter().all(Cursor::is_empty)
            && self.should_overtype_close(ch)
        {
            self.break_undo_group();
            for c in &mut self.cursors {
                c.head = (c.head + 1).min(self.buffer.len_chars());
                c.anchor = c.head;
            }
            // The characters just passed are done; an outer auto-closed pair stays.
            let passed: Vec<usize> = self.cursors.iter().map(|c| c.head - 1).collect();
            let remaining = self.auto_closed().iter().filter(|r| !passed.contains(&r.end)).cloned().collect();
            self.set_auto_closed(remaining);
            self.ensure_primary_cursor_visible();
            return;
        }

        // 3. Auto-close opener (`AutoClosingOpenCharTypeOperation`):
        if self.cursors.iter().all(Cursor::is_empty)
            && let Some(close) = self.auto_close_match(ch)
        {
            let mut edits = Vec::with_capacity(self.cursors.len());
            for c in &self.cursors {
                edits.push(TextEdit {
                    range: c.head..c.head,
                    new_text: format!("{ch}{close}"),
                });
            }
            let new_cursors: Vec<Cursor> = starts_after_edits(&edits).into_iter().map(|s| Cursor::new(s + 1)).collect();
            // The new closing characters, plus earlier ones (an outer pair) moved by this edit.
            let mut sorted = edits.clone();
            sorted.sort_by_key(|e| e.range.start);
            let mut closed_ranges = self.auto_closed_after(&sorted);
            closed_ranges.extend(new_cursors.iter().map(|c| c.head..c.head));
            self.apply_edits_with_cursors(edits, new_cursors);
            self.set_auto_closed(closed_ranges);
            return;
        }

        self.insert_text(text);
    }

    fn should_overtype_close(&self, ch: char) -> bool {
        let is_closer = self
            .language
            .auto_closing_pairs
            .iter()
            .any(|p| p.close.chars().count() == 1 && p.close.starts_with(ch));
        if !is_closer {
            return false;
        }
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        // Every cursor must sit directly before `ch`.
        if !self.cursors.iter().all(|c| c.head < total && rope.char(c.head) == ch) {
            return false;
        }
        // Always overtype if we auto-closed at these positions (preserved across typing & Left/Right arrows).
        let auto_closed = self.auto_closed();
        if !auto_closed.is_empty() && self.cursors.iter().all(|c| auto_closed.iter().any(|r| r.end == c.head)) {
            return true;
        }
        // For symmetric quotes (`"`, `'`, `` ` ``): overtype when the quote isn't escaped and count on line is even.
        if is_quote_char(ch) {
            return self.cursors.iter().all(|c| {
                let line = rope.char_to_line(c.head);
                let line_start = rope.line_to_char(line);
                let col = c.head - line_start;
                let line_chars: Vec<char> = line_without_eol(&rope, line).chars().collect();
                let escaped = col > 0 && line_chars.get(col - 1) == Some(&'\\');
                if escaped {
                    return false;
                }
                let count = line_chars.iter().filter(|&&x| x == ch).count();
                count % 2 == 0
            });
        }
        false
    }

    fn auto_close_match(&self, ch: char) -> Option<String> {
        let pair = self
            .language
            .auto_closing_pairs
            .iter()
            .find(|p| p.open.chars().count() == 1 && p.open.starts_with(ch) && p.close.chars().count() == 1)?;
        let quote = is_quote_char(ch);
        let allowed_before = self.language.auto_close_before.as_deref().unwrap_or(if quote {
            DEFAULT_AUTO_CLOSE_BEFORE_QUOTE
        } else {
            DEFAULT_AUTO_CLOSE_BEFORE_BRACKET
        });
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        for c in &self.cursors {
            // Respect `autoClosingPairs.notIn` (`"string"`, `"comment"`) using TextMate/syntax scopes.
            if !pair.not_in.is_empty() {
                let line = rope.char_to_line(c.head.min(total));
                let col = c.head.saturating_sub(rope.line_to_char(line));
                let probe_col = col.saturating_sub(1);
                let scope = self.scope_at_line_col(line, probe_col);
                if pair.not_in.iter().any(|forbid| scope.contains(forbid.as_str())) {
                    return None;
                }
            }
            // Next character must allow auto-closing (or end of document / line).
            if c.head < total {
                let next = rope.char(c.head);
                if !allowed_before.contains(next) {
                    return None;
                }
            }
            if quote {
                let line = rope.char_to_line(c.head);
                let line_start = rope.line_to_char(line);
                let col = c.head - line_start;
                let line_chars: Vec<char> = line_without_eol(&rope, line).chars().collect();
                // Don't auto-close a quote immediately after an identifier char (e.g. `don't`) or backslash (`\"`).
                if col > 0 {
                    let prev = line_chars[col - 1];
                    if prev == '\\' || prev.is_alphanumeric() || prev == '_' || prev == ch {
                        return None;
                    }
                }
                // Don't auto-close if there is already an odd number of this quote on the line.
                let unescaped_quotes = line_chars
                    .iter()
                    .enumerate()
                    .filter(|&(i, &x)| x == ch && (i == 0 || line_chars[i - 1] != '\\'))
                    .count();
                if unescaped_quotes % 2 == 1 {
                    return None;
                }
            }
        }
        Some(pair.close.clone())
    }

    /// True if `before` and `after` form an auto-closing pair (used by backspace and smart Enter).
    pub(crate) fn is_auto_closing_pair(&self, before: char, after: char) -> bool {
        self.language.auto_closing_pairs.iter().any(|p| {
            p.open.chars().count() == 1
                && p.close.chars().count() == 1
                && p.open.starts_with(before)
                && p.close.starts_with(after)
        })
    }

    /// True if `before` and `after` form a bracket pair (for splitting `{|}` across 3 lines on Enter).
    pub(crate) fn is_bracket_pair(&self, before: char, after: char) -> bool {
        self.language.brackets.iter().any(|(o, c)| {
            o.chars().count() == 1 && c.chars().count() == 1 && o.starts_with(before) && c.starts_with(after)
        })
    }

    /// Matching bracket pair touching the primary cursor: `Some((pos_a, pos_b))` as char indices
    /// (`bracketMatching.ts`), ignoring brackets inside string, comment, and regex scopes.
    pub fn matching_brackets(&self) -> Option<(usize, usize)> {
        let primary = self.primary_cursor();
        if !primary.is_empty() {
            return None;
        }
        let key = (self.buffer.version(), primary.head);
        if let Some((k, found)) = self.bracket_match_cache.get()
            && k == key
        {
            return found;
        }
        let found = self.compute_matching_brackets(primary.head);
        self.bracket_match_cache.set(Some((key, found)));
        found
    }

    fn compute_matching_brackets(&self, pos: usize) -> Option<(usize, usize)> {
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        let pairs: Vec<(char, char)> = self
            .language
            .brackets
            .iter()
            .filter_map(|(o, c)| {
                let mut oc = o.chars();
                let mut cc = c.chars();
                let (a, b) = (oc.next()?, cc.next()?);
                (oc.next().is_none() && cc.next().is_none()).then_some((a, b))
            })
            .collect();
        if pairs.is_empty() {
            return None;
        }
        let mut mask_cache: HashMap<usize, Vec<bool>> = HashMap::new();
        let mut is_non_code = |char_idx: usize| -> bool {
            let line = rope.char_to_line(char_idx);
            let col = char_idx - rope.line_to_char(line);
            let mask = mask_cache.entry(line).or_insert_with(|| self.line_non_code_mask(line));
            mask.get(col).copied().unwrap_or(false)
        };
        const MAX_SCAN: usize = 50_000;
        for cand in [Some(pos), pos.checked_sub(1)].into_iter().flatten().filter(|&i| i < total) {
            if is_non_code(cand) {
                continue;
            }
            let ch = rope.char(cand);
            if let Some(&(_, close)) = pairs.iter().find(|&&(o, _)| o == ch) {
                let mut depth = 0usize;
                for (n, c) in rope.chars_at(cand).take(MAX_SCAN).enumerate() {
                    if c != ch && c != close {
                        continue;
                    }
                    if is_non_code(cand + n) {
                        continue;
                    }
                    if c == ch {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            return Some((cand, cand + n));
                        }
                    }
                }
            } else if let Some(&(open, _)) = pairs.iter().find(|&&(_, cl)| cl == ch) {
                let mut depth = 0usize;
                for (n, c) in rope.chars_at(cand + 1).reversed().take(MAX_SCAN).enumerate() {
                    if c != ch && c != open {
                        continue;
                    }
                    if is_non_code(cand - n) {
                        continue;
                    }
                    if c == ch {
                        depth += 1;
                    } else if c == open {
                        depth -= 1;
                        if depth == 0 {
                            return Some((cand - n, cand));
                        }
                    }
                }
            }
        }
        None
    }

    /// Guesses `(insert_spaces, tab_size)` from the first 1,000 lines (`indentationGuesser.ts`).
    pub fn detect_indentation(&self) -> Option<(bool, usize)> {
        let rope = self.buffer.rope();
        let scan_lines = rope.len_lines().min(1_000);
        let mut lines_with_tabs = 0usize;
        let mut lines_with_spaces = 0usize;
        let mut diff_counts = [0usize; 9]; // indices 2..=8
        let mut prev_spaces: Option<usize> = None;

        for l in 0..scan_lines {
            let raw = line_without_eol(&rope, l);
            if raw.trim().is_empty() {
                continue;
            }
            let first = raw.chars().next().unwrap_or(' ');
            if first == '\t' {
                lines_with_tabs += 1;
                prev_spaces = None;
            } else if first == ' ' {
                let spaces = raw.chars().take_while(|&c| c == ' ').count();
                // Skip lone-space continuation lines like ` * doc comment`
                if spaces == 1 && raw.get(1..2) == Some("*") {
                    continue;
                }
                lines_with_spaces += 1;
                if let Some(prev) = prev_spaces {
                    let delta = spaces.abs_diff(prev);
                    if (2..=8).contains(&delta) {
                        diff_counts[delta] += 1;
                    }
                } else if (2..=8).contains(&spaces) {
                    diff_counts[spaces] += 1;
                }
                prev_spaces = Some(spaces);
            } else {
                prev_spaces = Some(0);
            }
        }
        if lines_with_tabs == 0 && lines_with_spaces == 0 {
            return None;
        }
        if lines_with_tabs > lines_with_spaces {
            return Some((false, self.tab_size.max(1)));
        }
        // Pick the most frequent positive delta in 2..=8 (preferring 2 or 4 on ties).
        let mut best_size = 4usize;
        let mut best_score = 0usize;
        for size in [2usize, 4, 3, 6, 8, 5, 7] {
            if diff_counts[size] > best_score {
                best_score = diff_counts[size];
                best_size = size;
            }
        }
        if best_score == 0 {
            return Some((true, self.tab_size.max(1)));
        }
        Some((true, best_size))
    }

    /// Runs `detect_indentation()` and stores the result as this tab's indentation overrides.
    pub fn apply_detected_indentation(&mut self) -> Option<(bool, usize)> {
        let detected = self.detect_indentation()?;
        self.insert_spaces = detected.0;
        self.insert_spaces_override = Some(detected.0);
        if detected.0 {
            self.tab_size = detected.1;
            self.tab_size_override = Some(detected.1);
        }
        Some(detected)
    }

    /// Converts leading indentation of every line to spaces (`to_spaces == true`) or tabs (`false`)
    /// in one undoable transaction (`editor.action.indentationToSpaces` / `indentationToTabs`).
    pub fn convert_indentation(&mut self, to_spaces: bool) {
        let tab_size = self.tab_size.max(1);
        let rope = self.buffer.rope();
        let mut edits = Vec::new();
        for l in 0..rope.len_lines() {
            let raw = line_without_eol(&rope, l);
            let ws_chars = raw.chars().take_while(|&c| c == ' ' || c == '\t').count();
            if ws_chars == 0 {
                continue;
            }
            let vcol = visual_column(&raw, ws_chars, tab_size);
            let new_ws = if to_spaces {
                " ".repeat(vcol)
            } else {
                format!("{}{}", "\t".repeat(vcol / tab_size), " ".repeat(vcol % tab_size))
            };
            let current_ws: String = raw.chars().take(ws_chars).collect();
            if new_ws != current_ws {
                let start = rope.line_to_char(l);
                edits.push(TextEdit {
                    range: start..(start + ws_chars),
                    new_text: new_ws,
                });
            }
        }
        self.insert_spaces = to_spaces;
        self.insert_spaces_override = Some(to_spaces);
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, false);
        }
    }

    /// Strips trailing spaces and tabs from every line in one undoable step (`files.trimTrailingWhitespace`).
    /// Returns the number of lines trimmed.
    pub fn trim_trailing_whitespace(&mut self) -> usize {
        self.trim_trailing_whitespace_except(&[])
    }

    /// Trims trailing whitespace except on `keep_lines`. Auto Save passes the caret lines, like VS Code's
    /// `TrimWhitespaceParticipant`, so a space typed just before the save stays.
    pub fn trim_trailing_whitespace_except(&mut self, keep_lines: &[usize]) -> usize {
        let rope = self.buffer.rope();
        let mut edits = Vec::new();
        for l in (0..rope.len_lines()).filter(|l| !keep_lines.contains(l)) {
            let raw = line_without_eol(&rope, l);
            let total_chars = raw.chars().count();
            let trimmed_chars = raw.trim_end_matches([' ', '\t']).chars().count();
            if trimmed_chars < total_chars {
                let line_start = rope.line_to_char(l);
                edits.push(TextEdit {
                    range: (line_start + trimmed_chars)..(line_start + total_chars),
                    new_text: String::new(),
                });
            }
        }
        let n = edits.len();
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, false);
        }
        n
    }

    /// Ensures a non-empty document ends with its line ending (`files.insertFinalNewline`).
    pub fn ensure_final_newline(&mut self) -> bool {
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        if total == 0 || rope.char(total - 1) == '\n' {
            return false;
        }
        let eol = self.buffer.line_ending().as_str().to_string();
        self.apply_cursor_edits(
            vec![TextEdit {
                range: total..total,
                new_text: eol,
            }],
            false,
        );
        true
    }

    /// `editor.action.sortLinesAscending` / `sortLinesDescending` (`sortLinesCommand.ts`).
    /// Sorts the selected lines (or all lines if the selection is empty / single-line).
    pub fn sort_lines(&mut self, ascending: bool) {
        let rope = self.buffer.rope();
        let total_lines = rope.len_lines();
        if total_lines <= 1 {
            return;
        }
        let sel = self.primary_cursor().selection_range();
        let mut start_line = rope.char_to_line(sel.start.min(rope.len_chars()));
        let mut end_line = rope.char_to_line(sel.end.min(rope.len_chars()));
        if !sel.is_empty() && end_line > start_line && sel.end == rope.line_to_char(end_line) {
            end_line -= 1;
        }
        if start_line == end_line {
            // Single line / empty selection -> sort entire document (excluding trailing empty line).
            start_line = 0;
            end_line = total_lines - 1;
            if end_line > 0 && line_without_eol(&rope, end_line).is_empty() {
                end_line -= 1;
            }
        }
        if start_line >= end_line {
            return;
        }
        let mut lines: Vec<String> = (start_line..=end_line).map(|l| line_without_eol(&rope, l)).collect();
        lines.sort_by(|a, b| {
            let ord = a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b));
            if ascending { ord } else { ord.reverse() }
        });
        let eol = self.buffer.line_ending().as_str();
        let start_char = rope.line_to_char(start_line);
        let end_char = self.line_end(end_line);
        let new_text = lines.join(eol);
        let new_len = new_text.chars().count();
        self.apply_edits_with_cursors(
            vec![TextEdit {
                range: start_char..end_char,
                new_text,
            }],
            vec![Cursor { anchor: start_char, head: start_char + new_len }],
        );
    }

    /// `editor.action.joinLines` (`JoinLinesAction`): joins selected lines (or current line with the next)
    /// collapsing leading indentation of joined lines into a single space.
    pub fn join_lines(&mut self) {
        let rope = self.buffer.rope();
        let total_lines = rope.len_lines();
        if total_lines <= 1 {
            return;
        }
        let mut blocks = self.line_blocks(false);
        for b in &mut blocks {
            if b.start == b.end && b.end + 1 < total_lines {
                b.end += 1;
            }
        }
        let mut edits = Vec::new();
        for b in &blocks {
            if b.start >= b.end {
                continue;
            }
            for l in b.start..b.end {
                let eol_start = self.line_end(l);
                let next_start = rope.line_to_char(l + 1);
                let next_raw = line_without_eol(&rope, l + 1);
                let next_ws = next_raw.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                let prev_raw = line_without_eol(&rope, l);
                let sep = if prev_raw.trim().is_empty() || next_raw.trim().is_empty() || prev_raw.ends_with(' ') {
                    ""
                } else {
                    " "
                };
                edits.push(TextEdit {
                    range: eol_start..(next_start + next_ws),
                    new_text: sep.to_string(),
                });
            }
        }
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, true);
        }
    }

    /// `editor.action.transformToUppercase` / `Lowercase` / `Titlecase` (`linesOperations.ts`).
    pub fn transform_case(&mut self, mode: CaseTransform) {
        let rope = self.buffer.rope();
        let mut edits = Vec::new();
        let mut new_ranges = Vec::new();
        for c in &self.cursors {
            let r = if c.is_empty() {
                self.word_bounds_at(c.head)
            } else {
                c.selection_range()
            };
            if r.is_empty() {
                continue;
            }
            let text = rope.slice(r.clone()).to_string();
            let transformed = match mode {
                CaseTransform::Uppercase => text.to_uppercase(),
                CaseTransform::Lowercase => text.to_lowercase(),
                CaseTransform::TitleCase => to_title_case(&text),
            };
            new_ranges.push((transformed.chars().count(), c.is_empty()));
            edits.push(TextEdit { range: r, new_text: transformed });
        }
        if edits.is_empty() {
            return;
        }
        let starts = starts_after_edits(&edits);
        let cursors: Vec<Cursor> = starts
            .into_iter()
            .zip(new_ranges)
            .map(|(s, (len, was_empty))| {
                if was_empty {
                    Cursor::new(s + len)
                } else {
                    Cursor { anchor: s, head: s + len }
                }
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// Sets multi-line column/box cursors spanning visual columns `start_vcol..end_vcol` across
    /// `start_line..=end_line` (`Shift+Alt+Drag`).
    pub fn set_column_selection(
        &mut self,
        start_line: usize,
        start_vcol: usize,
        end_line: usize,
        end_vcol: usize,
    ) {
        let rope = self.buffer.rope();
        let total = rope.len_lines();
        if total == 0 {
            return;
        }
        let lo = start_line.min(end_line).min(total - 1);
        let hi = start_line.max(end_line).min(total - 1);
        let tab_size = self.tab_size.max(1);
        let mut cursors = Vec::with_capacity(hi - lo + 1);
        let line_iter: Box<dyn Iterator<Item = usize>> = if end_line >= start_line {
            Box::new(lo..=hi)
        } else {
            Box::new((lo..=hi).rev())
        };
        for l in line_iter {
            let raw = line_without_eol(&rope, l);
            let line_start = rope.line_to_char(l);
            let a_col = char_column_at_visual(&raw, start_vcol as f32, tab_size);
            let h_col = char_column_at_visual(&raw, end_vcol as f32, tab_size);
            cursors.push(Cursor {
                anchor: line_start + a_col,
                head: line_start + h_col,
            });
        }
        if !cursors.is_empty() {
            self.break_undo_group();
            self.clear_desired_columns();
            self.cursors = cursors;
        }
    }
}

/// Case transformation modes (`editor.action.transformTo*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseTransform {
    Uppercase,
    Lowercase,
    TitleCase,
}

fn to_title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut word_start = true;
    for ch in s.chars() {
        if ch.is_alphanumeric() {
            if word_start {
                out.extend(ch.to_uppercase());
                word_start = false;
            } else {
                out.extend(ch.to_lowercase());
            }
        } else {
            out.push(ch);
            word_start = true;
        }
    }
    out
}

/// Lines beyond the viewport scanned to find the active guide when the caret is off screen.
const ACTIVE_GUIDE_REACH: usize = 1000;

/// Start offset of each edit once all of them are applied. `edits` do not overlap and may come in any
/// order (one per cursor, in cursor order: Ctrl+Alt+Up and Alt+Click add cursors above).
pub(crate) fn starts_after_edits(edits: &[TextEdit]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&i| edits[i].range.start);
    let mut out = vec![0; edits.len()];
    let mut shift = 0isize;
    for i in order {
        let e = &edits[i];
        out[i] = (e.range.start as isize + shift).max(0) as usize;
        shift += e.new_text.chars().count() as isize - e.range.len() as isize;
    }
    out
}

/// Computes VS Code-style indentation guide columns `(visual_col, is_active)` for each visible line
/// (`guidesTextModelPart.ts`): blank lines inherit the minimum indent of their surrounding non-blank lines;
/// the active guide is the deepest guide enclosing `active_line`. Runs every frame: it reads only the
/// leading whitespace of the lines around the viewport (and up to `ACTIVE_GUIDE_REACH` lines more to
/// reach the caret), in linear time.
pub(crate) fn compute_indent_guides(
    rope: &ropey::Rope,
    visible_line_indices: &[usize],
    active_line: usize,
    tab_size: usize,
) -> HashMap<usize, Vec<(usize, bool)>> {
    let tab_size = tab_size.max(1);
    let total = rope.len_lines();
    if visible_line_indices.is_empty() || total == 0 {
        return HashMap::new();
    }
    let min_l = visible_line_indices.iter().copied().min().unwrap_or(0);
    let max_l = visible_line_indices.iter().copied().max().unwrap_or(0);
    // Scan a modest margin above/below the viewport to resolve blank-line indentation and active scope.
    let reaches_caret = active_line + ACTIVE_GUIDE_REACH >= min_l && active_line <= max_l + ACTIVE_GUIDE_REACH;
    let (lo, hi) = if reaches_caret { (min_l.min(active_line), max_l.max(active_line)) } else { (min_l, max_l) };
    let scan_start = lo.saturating_sub(64);
    let scan_end = (hi + 65).min(total);

    // Visual column of the first non-whitespace character, `None` for blank or whitespace-only lines.
    let line_indent = |l: usize| -> Option<usize> {
        let mut vcol = 0usize;
        for ch in rope.line(l).chars() {
            match ch {
                ' ' => vcol += 1,
                '\t' => vcol += tab_size - vcol % tab_size,
                '\n' | '\r' => return None,
                _ => return Some(vcol),
            }
        }
        None
    };

    let raw_indents: Vec<Option<usize>> = (scan_start..scan_end).map(line_indent).collect();
    let len = raw_indents.len();
    // Nearest non-blank indent before and after each line, for the blank ones.
    let mut prev_indent = vec![None; len];
    let mut running = None;
    for i in 0..len {
        prev_indent[i] = running;
        if raw_indents[i].is_some() {
            running = raw_indents[i];
        }
    }
    let mut next_indent = vec![None; len];
    running = None;
    for i in (0..len).rev() {
        next_indent[i] = running;
        if raw_indents[i].is_some() {
            running = raw_indents[i];
        }
    }
    let mut levels = vec![0usize; len];

    // Effective indent level (in tab stops) for each line in the scan window.
    for i in 0..len {
        let vcol = match raw_indents[i] {
            Some(v) => v,
            None => match (prev_indent[i], next_indent[i]) {
                (Some(p), Some(n)) => p.max(n),
                (Some(p), None) => p,
                (None, Some(n)) => n,
                (None, None) => 0,
            },
        };
        levels[i] = vcol / tab_size;
    }

    // Active guide: find the enclosing block around `active_line`.
    let active_guide: Option<(usize, usize, usize)> = if active_line >= scan_start && active_line < scan_end {
        let ai = active_line - scan_start;
        // If `active_line` itself opens a deeper block on the next non-blank line, highlight that inner block.
        let cur_level = levels[ai];
        let next_non_blank = (ai + 1..len).find(|&j| raw_indents[j].is_some());
        let target_level = if let Some(nj) = next_non_blank
            && levels[nj] > cur_level
        {
            cur_level + 1
        } else {
            cur_level
        };
        if target_level == 0 {
            None
        } else {
            let col = (target_level - 1) * tab_size;
            let mut top = ai;
            while top > 0 && levels[top - 1] >= target_level {
                top -= 1;
            }
            let mut bot = ai;
            while bot + 1 < len && levels[bot + 1] >= target_level {
                bot += 1;
            }
            Some((col, scan_start + top, scan_start + bot))
        }
    } else {
        None
    };

    let mut out = HashMap::new();
    for &l in visible_line_indices {
        if l < scan_start || l >= scan_end {
            continue;
        }
        let lvl = levels[l - scan_start];
        if lvl == 0 {
            continue;
        }
        let guides: Vec<(usize, bool)> = (0..lvl)
            .map(|k| {
                let col = k * tab_size;
                let active = active_guide.is_some_and(|(ac, top, bot)| ac == col && l >= top && l <= bot);
                (col, active)
            })
            .collect();
        out.insert(l, guides);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_tab(text: &str) -> EditorTab {
        let reg = SyntaxRegistry::new();
        EditorTab::new_untitled("main.rs", text, reg.detect_language("main.rs"))
    }

    #[test]
    fn word_navigation_and_deletion_match_vscode() {
        let mut t = rust_tab("foo_bar.baz(123) + qux\nnext_line");
        t.cursors = vec![Cursor::new(0)];
        t.move_word_right(false);
        assert_eq!(t.primary_cursor().head, 7); // after "foo_bar"
        t.move_word_right(false);
        assert_eq!(t.primary_cursor().head, 11); // skips single "." into "baz"
        t.move_word_right(false);
        assert_eq!(t.primary_cursor().head, 15); // skips "(" into "123"
        t.move_word_left(false);
        assert_eq!(t.primary_cursor().head, 12); // start of "123"
        t.move_word_left(true);
        assert_eq!(t.primary_cursor().selection_range(), 8..12); // selects "baz("

        // Ctrl+Backspace deletes word left.
        let mut t = rust_tab("let alpha = beta;");
        t.cursors = vec![Cursor::new(16)]; // before ';'
        t.delete_word_left();
        assert_eq!(t.buffer.text(), "let alpha = ;");
        t.delete_word_left();
        assert_eq!(t.buffer.text(), "let alpha ;");

        // Ctrl+Delete deletes word right.
        let mut t = rust_tab("alpha beta gamma");
        t.cursors = vec![Cursor::new(0)];
        t.delete_word_right();
        assert_eq!(t.buffer.text(), " beta gamma");
        t.delete_word_right();
        assert_eq!(t.buffer.text(), " gamma");
    }

    #[test]
    fn tab_indent_outdent_and_line_commands() {
        // Multi-line selection + Tab indents instead of replacing text!
        let mut t = rust_tab("line1\nline2\nline3\n");
        t.cursors = vec![Cursor { anchor: 2, head: 9 }];
        t.tab_indent();
        assert_eq!(t.buffer.text(), "    line1\n    line2\nline3\n");
        t.outdent_lines();
        assert_eq!(t.buffer.text(), "line1\nline2\nline3\n");

        // Caret + Tab advances to next tab stop (not always 4 spaces).
        let mut t = rust_tab("ab");
        t.cursors = vec![Cursor::new(2)];
        t.tab_indent();
        assert_eq!(t.buffer.text(), "ab  ");

        // Delete line (Ctrl+Shift+K)
        let mut t = rust_tab("one\ntwo\nthree");
        t.cursors = vec![Cursor::new(5)]; // on "two"
        t.delete_lines();
        assert_eq!(t.buffer.text(), "one\nthree");

        // Insert line below (Ctrl+Enter) and above (Ctrl+Shift+Enter)
        let mut t = rust_tab("    let a = 1;\n    let b = 2;");
        t.cursors = vec![Cursor::new(6)];
        t.insert_line_below();
        assert_eq!(t.buffer.text(), "    let a = 1;\n    \n    let b = 2;");
        assert_eq!(t.primary_cursor().head, 19);
        t.insert_line_above();
        assert_eq!(t.buffer.text(), "    let a = 1;\n    \n    \n    let b = 2;");

        // Select line (Ctrl+L) repeated
        let mut t = rust_tab("aa\nbb\ncc");
        t.cursors = vec![Cursor::new(1)];
        t.select_line();
        assert_eq!(t.primary_cursor().selection_range(), 0..3);
        t.select_line();
        assert_eq!(t.primary_cursor().selection_range(), 0..6);
    }

    #[test]
    fn auto_close_surround_overtype_backspace_and_smart_enter() {
        let mut t = rust_tab("");
        t.type_text("(");
        assert_eq!(t.buffer.text(), "()");
        assert_eq!(t.primary_cursor().head, 1);
        // Typing closer overtypes instead of doubling.
        t.type_text(")");
        assert_eq!(t.buffer.text(), "()");
        assert_eq!(t.primary_cursor().head, 2);

        // Backspace deletes empty pair.
        let mut t = rust_tab("");
        t.type_text("{");
        assert_eq!(t.buffer.text(), "{}");
        t.backspace();
        assert_eq!(t.buffer.text(), "");

        // Enter inside `{|}` splits onto 3 lines using tabSize!
        let mut t = rust_tab("fn f() ");
        t.tab_size = 2;
        t.cursors = vec![Cursor::new(7)];
        t.type_text("{");
        assert_eq!(t.buffer.text(), "fn f() {}");
        t.insert_newline_auto_indent();
        assert_eq!(t.buffer.text(), "fn f() {\n  \n}");
        assert_eq!(t.primary_cursor().head, 11);

        // Auto-surround selection
        let mut t = rust_tab("hello");
        t.cursors = vec![Cursor { anchor: 0, head: 5 }];
        t.type_text("\"");
        assert_eq!(t.buffer.text(), "\"hello\"");
        assert_eq!(t.primary_cursor().selection_range(), 1..6);
    }

    #[test]
    fn sticky_column_multi_cursor_undo_and_bracket_match() {
        // Sticky column across blank line
        let mut t = rust_tab("abcdefghij\n\nabcdefghij");
        t.cursors = vec![Cursor::new(7)];
        t.move_down();
        assert_eq!(t.primary_cursor().head, 11); // blank line
        t.move_down();
        assert_eq!(t.primary_cursor().head, 19); // column 7 restored!

        // Multi-cursor undo restores ALL cursors
        let mut t = rust_tab("x\nx\n");
        t.cursors = vec![Cursor::new(1), Cursor::new(3)];
        t.insert_text("!");
        assert_eq!(t.buffer.text(), "x!\nx!\n");
        assert!(t.undo());
        assert_eq!(t.buffer.text(), "x\nx\n");
        assert_eq!(t.cursors.len(), 2);

        // Matching brackets
        let mut t = rust_tab("fn f(a: [i32; 2]) {}");
        t.cursors = vec![Cursor::new(4)]; // at '('
        assert_eq!(t.matching_brackets(), Some((4, 16)));
        t.cursors = vec![Cursor::new(17)]; // right after ')'
        assert_eq!(t.matching_brackets(), Some((4, 16)));
    }

    #[test]
    fn closing_characters_are_overtyped_after_typing_inside_the_pair() {
        let mut t = rust_tab("");
        for ch in ["f", "(", "x", ")"] {
            t.type_text(ch);
        }
        assert_eq!(t.buffer.text(), "f(x)");
        assert_eq!(t.primary_cursor().head, 4);

        // Nested pairs, a typo fixed with Backspace, then both closers typed.
        let mut t = rust_tab("");
        for ch in ["(", "[", "a", "b"] {
            t.type_text(ch);
        }
        t.backspace();
        for ch in ["]", ")"] {
            t.type_text(ch);
        }
        assert_eq!(t.buffer.text(), "([a])");
        assert_eq!(t.primary_cursor().head, 5);

        // A closing bracket that was in the file is not overtyped.
        let mut t = rust_tab("()");
        t.cursors = vec![Cursor::new(1)];
        t.type_text(")");
        assert_eq!(t.buffer.text(), "())");
    }

    #[test]
    fn carets_follow_the_document_order_of_edits() {
        // Cursors added above the first one (Ctrl+Alt+Up) come later in `cursors`.
        let mut t = rust_tab("a\nb");
        t.cursors = vec![Cursor::new(3), Cursor::new(1)];
        t.type_text("(");
        assert_eq!(t.buffer.text(), "a()\nb()");
        let mut heads: Vec<usize> = t.cursors.iter().map(|c| c.head).collect();
        heads.sort_unstable();
        assert_eq!(heads, vec![2, 6]);

        let mut t = rust_tab("ab\ncd");
        t.cursors = vec![Cursor { anchor: 3, head: 5 }, Cursor { anchor: 0, head: 2 }];
        t.type_text("[");
        assert_eq!(t.buffer.text(), "[ab]\n[cd]");
        let mut sels: Vec<_> = t.cursors.iter().map(|c| c.selection_range()).collect();
        sels.sort_by_key(|r| r.start);
        assert_eq!(sels, vec![1..3, 6..8]);

        let mut t = rust_tab("{}\n{}");
        t.tab_size = 2;
        t.cursors = vec![Cursor::new(4), Cursor::new(1)];
        t.insert_newline_auto_indent();
        assert_eq!(t.buffer.text(), "{\n  \n}\n{\n  \n}");
        let mut heads: Vec<usize> = t.cursors.iter().map(|c| c.head).collect();
        heads.sort_unstable();
        assert_eq!(heads, vec![4, 11]);
    }

    #[test]
    fn sticky_column_is_dropped_when_the_caret_is_placed_elsewhere() {
        let mut t = rust_tab("0123456789\n0123456789\n0123456789\n0123456789");
        t.cursors = vec![Cursor::new(8)];
        t.move_down();
        assert_eq!(t.primary_cursor().head, 19);
        // A click (the UI sets the cursors directly) at column 2 of line 3.
        t.cursors = vec![Cursor::new(24)];
        t.move_down();
        assert_eq!(t.primary_cursor().head, 35);
    }

    #[test]
    fn indent_guides_stay_bounded_when_the_caret_is_far_away() {
        let mut text = String::new();
        for i in 0..20_000 {
            text.push_str(if i % 3 == 0 { "fn f() {\n" } else if i % 3 == 1 { "    body\n" } else { "\n" });
        }
        let rope = ropey::Rope::from_str(&text);
        let visible: Vec<usize> = (15_000..15_040).collect();
        let guides = compute_indent_guides(&rope, &visible, 3, 4);
        // Line 15_001 is `    body`: one guide, not active (the caret is 15_000 lines above).
        assert_eq!(guides.get(&15_001), Some(&vec![(0, false)]));
        let guides = compute_indent_guides(&rope, &visible, 15_001, 4);
        assert_eq!(guides.get(&15_001), Some(&vec![(0, true)]));
    }

    #[test]
    fn detect_convert_indentation_trim_whitespace_and_final_newline() {
        let mut t = rust_tab("fn a() {\n  let x = 1;  \n  if x > 0 {\n    foo();\t\n  }\n}");
        assert_eq!(t.detect_indentation(), Some((true, 2)));
        t.apply_detected_indentation();
        assert_eq!(t.tab_size, 2);
        assert!(t.insert_spaces);

        t.convert_indentation(false);
        assert!(!t.insert_spaces);
        assert!(t.buffer.text().contains("\tlet x = 1;  \n\tif x > 0 {\n\t\tfoo();\t"));

        assert_eq!(t.trim_trailing_whitespace(), 2);
        let mut kept = rust_tab("a  \nb  \n");
        assert_eq!(kept.trim_trailing_whitespace_except(&[1]), 1);
        assert_eq!(kept.buffer.text(), "a\nb  \n");
        assert!(!t.buffer.text().contains("1;  "));
        assert!(!t.buffer.text().contains("foo();\t"));

        assert!(t.ensure_final_newline());
        assert!(t.buffer.text().ends_with("}\n"));
        assert!(!t.ensure_final_newline());
    }

    #[test]
    fn render_whitespace_modes_visualize_expected_ranges() {
        let theme = VsCodeTheme::dark_modern_default();
        let mut t = rust_tab("  a b  ");
        t.render_whitespace = RenderWhitespace::All;
        let vis = t.visible_highlighted_lines(&theme);
        let joined: String = vis[0].segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "··a·b··");

        t.render_whitespace = RenderWhitespace::Boundary;
        let vis = t.visible_highlighted_lines(&theme);
        let joined: String = vis[0].segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "··a b··");

        t.render_whitespace = RenderWhitespace::Trailing;
        let vis = t.visible_highlighted_lines(&theme);
        let joined: String = vis[0].segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "  a b··");

        t.render_whitespace = RenderWhitespace::Selection;
        t.cursors = vec![Cursor { anchor: 2, head: 5 }]; // "a b"
        let vis = t.visible_highlighted_lines(&theme);
        let joined: String = vis[0].segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "  a·b  ");
    }

    #[test]
    fn scope_aware_brackets_and_arrow_overtype_and_text_transforms() {
        // Brackets inside string/comment are ignored by matching_brackets!
        let mut t = rust_tab("fn f() { let s = \"(\"; /* ) */ }");
        t.cursors = vec![Cursor::new(7)]; // '{'
        assert_eq!(t.matching_brackets(), Some((7, 30)));
        // Caret on '(' inside string literal -> no bogus match
        t.cursors = vec![Cursor::new(18)];
        assert_eq!(t.matching_brackets(), None);

        // Auto-closed bracket overtype survives Left/Right movement inside the pair!
        let mut t = rust_tab("f");
        t.cursors = vec![Cursor::new(1)];
        t.type_text("(");
        t.type_text("a");
        t.type_text("b");
        t.move_left();
        t.move_right();
        t.type_text(")");
        assert_eq!(t.buffer.text(), "f(ab)");

        // Sort lines, Join lines, Transform case, Column selection
        let mut t = rust_tab("cherry\napple\nbanana");
        t.sort_lines(true);
        assert_eq!(t.buffer.text(), "apple\nbanana\ncherry");
        t.sort_lines(false);
        assert_eq!(t.buffer.text(), "cherry\nbanana\napple");

        let mut t = rust_tab("hello\n    world");
        t.cursors = vec![Cursor::new(0)];
        t.join_lines();
        assert_eq!(t.buffer.text(), "hello world");

        let mut t = rust_tab("hello world");
        t.cursors = vec![Cursor { anchor: 0, head: 11 }];
        t.transform_case(CaseTransform::TitleCase);
        assert_eq!(t.buffer.text(), "Hello World");
        t.transform_case(CaseTransform::Uppercase);
        assert_eq!(t.buffer.text(), "HELLO WORLD");
        t.transform_case(CaseTransform::Lowercase);
        assert_eq!(t.buffer.text(), "hello world");

        let mut t = rust_tab("aaaa\nbbbb\ncccc");
        t.set_column_selection(0, 1, 2, 3);
        assert_eq!(t.cursors.len(), 3);
        t.insert_text("X");
        assert_eq!(t.buffer.text(), "aXa\nbXb\ncXc");
    }
}
