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
            let remaining = self.auto_closed().iter().copied().filter(|p| !passed.contains(p)).collect();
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
            let mut closed_positions = self.auto_closed_after(&sorted);
            closed_positions.extend(new_cursors.iter().map(|c| c.head));
            self.apply_edits_with_cursors(edits, new_cursors);
            self.set_auto_closed(closed_positions);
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
        // Always overtype if we just auto-closed at these positions.
        let auto_closed = self.auto_closed();
        if !auto_closed.is_empty() && self.cursors.iter().all(|c| auto_closed.contains(&c.head)) {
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
    /// (`bracketMatching.ts`). Checks the bracket at the caret first, then immediately before it.
    pub fn matching_brackets(&self) -> Option<(usize, usize)> {
        let primary = self.primary_cursor();
        if !primary.is_empty() {
            return None;
        }
        let pos = primary.head;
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
        const MAX_SCAN: usize = 50_000;
        for cand in [Some(pos), pos.checked_sub(1)].into_iter().flatten().filter(|&i| i < total) {
            let ch = rope.char(cand);
            if let Some(&(_, close)) = pairs.iter().find(|&&(o, _)| o == ch) {
                let mut depth = 0usize;
                for (n, c) in rope.chars_at(cand).take(MAX_SCAN).enumerate() {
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
}
