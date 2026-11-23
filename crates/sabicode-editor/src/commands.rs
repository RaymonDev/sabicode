//! Editor commands behind the Edit / Selection / Go menus, ported from `reference/vscode/src/vs/editor/contrib`:
//! - `linesOperations`: copy / move lines, duplicate selection
//! - `multicursor`: cursors above / below / at line ends, previous and all occurrences
//! - `comment/blockCommentCommand.ts`: toggle block comment
//! - `find`: find previous, replace, replace all
//! - `bracketMatching`: go to bracket
//! and `workbench/contrib/scm` next / previous change.

use super::*;

/// Whole lines `start..=end` touched by one or more cursors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LineBlock {
    start: usize,
    end: usize,
}

/// Shift of the document position `pos` after applying `edits` (expressed against the old document).
/// `at` = whether an insertion exactly at `pos` counts.
fn shift_at(edits: &[TextEdit], pos: usize, at: bool) -> isize {
    edits
        .iter()
        .filter(|e| e.range.end < pos || (e.range.end == pos && (at || !e.range.is_empty())))
        .map(|e| e.new_text.chars().count() as isize - e.range.len() as isize)
        .sum()
}

fn offset(pos: usize, shift: isize) -> usize {
    (pos as isize + shift).max(0) as usize
}

/// JavaScript's `lastIndexOf(needle, from)` on chars.
fn last_index_of(hay: &[char], needle: &[char], from: isize) -> Option<usize> {
    let max = hay.len().checked_sub(needle.len())?;
    let from = (from.max(0) as usize).min(max);
    (0..=from).rev().find(|&i| hay[i..i + needle.len()] == *needle)
}

/// JavaScript's `indexOf(needle, from)` on chars.
fn index_of(hay: &[char], needle: &[char], from: isize) -> Option<usize> {
    let max = hay.len().checked_sub(needle.len())?;
    (from.max(0) as usize..=max).find(|&i| hay[i..i + needle.len()] == *needle)
}

impl EditorTab {
    /// Applies `edits` as one undo step and places `cursors` (already in post-edit offsets).
    fn apply_edits_with_cursors(&mut self, mut edits: Vec<TextEdit>, cursors: Vec<Cursor>) {
        if edits.is_empty() {
            return;
        }
        edits.sort_by_key(|e| e.range.start);
        self.buffer.apply_edits_with_undo(edits, false);
        let max = self.buffer.len_chars();
        self.cursors = cursors
            .into_iter()
            .map(|c| Cursor { head: c.head.min(max), anchor: c.anchor.min(max) })
            .collect();
        self.dedup_cursors();
        self.ensure_primary_cursor_visible();
        self.last_edit = None;
    }

    /// Scrolls so the line of `pos` is visible (the primary cursor may be elsewhere).
    fn reveal_char(&mut self, pos: usize) {
        let rope = self.buffer.rope();
        let line = rope.char_to_line(pos.min(rope.len_chars()));
        if line < self.scroll_top_line {
            self.scroll_top_line = line;
        } else if line >= self.scroll_top_line + self.visible_line_count {
            self.scroll_top_line = line.saturating_sub(self.visible_line_count.saturating_sub(1));
        }
    }

    fn line_end(&self, line: usize) -> usize {
        self.buffer.rope().line_to_char(line) + self.buffer.line_content_len_chars(line)
    }

    fn line_of(&self, pos: usize) -> usize {
        let rope = self.buffer.rope();
        rope.char_to_line(pos.min(rope.len_chars()))
    }

    /// Lines covered by a cursor; a selection ending at column 0 leaves that last line out.
    fn cursor_lines(&self, c: &Cursor) -> LineBlock {
        let r = c.selection_range();
        let start = self.line_of(r.start);
        let mut end = self.line_of(r.end);
        if end > start && self.buffer.rope().line_to_char(end) == r.end {
            end -= 1;
        }
        LineBlock { start, end }
    }

    /// Line blocks of all cursors, sorted; blocks sharing a line (or touching, with `adjacent`) are joined.
    fn line_blocks(&self, adjacent: bool) -> Vec<LineBlock> {
        let mut blocks: Vec<LineBlock> = self.cursors.iter().map(|c| self.cursor_lines(c)).collect();
        blocks.sort_by_key(|b| (b.start, b.end));
        let mut out: Vec<LineBlock> = Vec::new();
        for b in blocks {
            match out.last_mut() {
                Some(last) if b.start <= last.end + usize::from(adjacent) => last.end = last.end.max(b.end),
                _ => out.push(b),
            }
        }
        out
    }

    /// `editor.action.copyLinesUpAction` / `copyLinesDownAction` (`CopyLinesCommand`): the cursor stays on the
    /// upper copy (up) or follows the lower one (down).
    pub fn copy_lines(&mut self, down: bool) {
        let eol = self.buffer.line_ending().as_str();
        let rope = self.buffer.rope();
        let blocks = self.line_blocks(false);
        let mut edits = Vec::new();
        for b in &blocks {
            let (start, end) = (rope.line_to_char(b.start), self.line_end(b.end));
            let text = rope.slice(start..end).to_string();
            edits.push(if down {
                TextEdit { range: start..start, new_text: format!("{text}{eol}") }
            } else {
                TextEdit { range: end..end, new_text: format!("{eol}{text}") }
            });
        }
        let cursors = self
            .cursors
            .iter()
            .map(|c| {
                let line = self.cursor_lines(c).start;
                let own = blocks.iter().position(|b| b.start <= line && line <= b.end).unwrap_or(0);
                let count = own + usize::from(down);
                let shift: usize = edits[..count].iter().map(|e| e.new_text.chars().count()).sum();
                Cursor { head: c.head + shift, anchor: c.anchor + shift }
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `editor.action.moveLinesUpAction` / `moveLinesDownAction` (`MoveLinesCommand`, without re-indenting).
    pub fn move_lines(&mut self, down: bool) {
        let rope = self.buffer.rope();
        let last_line = self.buffer.len_lines().saturating_sub(1);
        let mut edits = Vec::new();
        // Block -> how far its cursors move.
        let mut moved: Vec<(LineBlock, isize)> = Vec::new();
        for b in self.line_blocks(true) {
            if (down && b.end >= last_line) || (!down && b.start == 0) {
                continue;
            }
            let (first, last) = if down { (b.start, b.end + 1) } else { (b.start - 1, b.end) };
            // The text keeps its line breaks; only the two parts around one of them swap.
            let split = if down { b.end } else { b.start - 1 };
            let upper = rope.slice(rope.line_to_char(first)..self.line_end(split)).to_string();
            let eol = rope.slice(self.line_end(split)..rope.line_to_char(split + 1)).to_string();
            let lower = rope.slice(rope.line_to_char(split + 1)..self.line_end(last)).to_string();
            let by = if down { &lower } else { &upper }.chars().count() + eol.chars().count();
            moved.push((b, if down { by as isize } else { -(by as isize) }));
            edits.push(TextEdit {
                range: rope.line_to_char(first)..self.line_end(last),
                new_text: format!("{lower}{eol}{upper}"),
            });
        }
        let cursors = self
            .cursors
            .iter()
            .map(|c| {
                let line = self.cursor_lines(c).start;
                let by = moved.iter().find(|(b, _)| b.start <= line && line <= b.end).map_or(0, |(_, by)| *by);
                Cursor { head: offset(c.head, by), anchor: offset(c.anchor, by) }
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `editor.action.duplicateSelection`: a selection is repeated after itself (and the copy selected); a
    /// caret duplicates its line.
    pub fn duplicate_selection(&mut self) {
        if self.cursors.iter().all(Cursor::is_empty) {
            self.copy_lines(true);
            return;
        }
        let rope = self.buffer.rope();
        let eol = self.buffer.line_ending().as_str();
        let edits: Vec<TextEdit> = self
            .cursors
            .iter()
            .map(|c| {
                if c.is_empty() {
                    let line = self.line_of(c.head);
                    let start = rope.line_to_char(line);
                    let text = rope.slice(start..self.line_end(line)).to_string();
                    TextEdit { range: start..start, new_text: format!("{text}{eol}") }
                } else {
                    let r = c.selection_range();
                    TextEdit { range: r.end..r.end, new_text: rope.slice(r.clone()).to_string() }
                }
            })
            .collect();
        let cursors = self
            .cursors
            .iter()
            .map(|c| {
                let r = c.selection_range();
                if c.is_empty() {
                    Cursor::new(offset(c.head, shift_at(&edits, c.head, true)))
                } else {
                    let start = offset(r.end, shift_at(&edits, r.end, false));
                    Cursor { anchor: start, head: start + r.len() }
                }
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `editor.action.blockComment` (`BlockCommentCommand`, `editor.comments.insertSpace` on).
    pub fn toggle_block_comment(&mut self) {
        let Some((open, close)) = self.language.block_comment.clone() else { return };
        let (open, close): (Vec<char>, Vec<char>) = (open.chars().collect(), close.chars().collect());
        if open.is_empty() || close.is_empty() {
            return;
        }
        self.dedup_cursors();
        let rope = self.buffer.rope();
        let mut edits: Vec<TextEdit> = Vec::new();
        // Per cursor: where its selection ends up, in old offsets: `(start, end)`, or a caret `(pos, extra)`.
        enum After {
            Selection(usize, usize),
            Caret(usize, usize),
        }
        let mut after = Vec::new();
        for c in &self.cursors {
            let r = c.selection_range();
            let (start_line, end_line) = (self.line_of(r.start), self.line_of(r.end));
            let (start_base, end_base) = (rope.line_to_char(start_line), rope.line_to_char(end_line));
            let start_text: Vec<char> = line_without_eol(rope, start_line).chars().collect();
            let end_text: Vec<char> = line_without_eol(rope, end_line).chars().collect();
            let (start_col, end_col) = (r.start - start_base, r.end - end_base);

            let mut found = last_index_of(&start_text, &open, (start_col + open.len()) as isize)
                .zip(index_of(&end_text, &close, end_col as isize - close.len() as isize));
            if let Some((s, e)) = found {
                // A comment that closes in between is not the one around the selection: add a new one.
                let closes_between = if start_line == end_line {
                    e < s + open.len() || index_of(&start_text[s + open.len()..e], &close, 0).is_some()
                } else {
                    index_of(&start_text[s + open.len()..], &close, 0).is_some()
                        || index_of(&end_text[..e], &close, 0).is_some()
                };
                if closes_between {
                    found = None;
                }
            }
            match found {
                Some((s, e)) => {
                    // The spaces next to the tokens belong to them.
                    let mut inner_start = s + open.len();
                    let mut inner_end = e;
                    if start_text.get(inner_start) == Some(&' ') {
                        inner_start += 1;
                    }
                    let same_line = start_line == end_line;
                    if inner_end > 0 && end_text[inner_end - 1] == ' ' && (!same_line || inner_end > inner_start) {
                        inner_end -= 1;
                    }
                    let (s, inner_start) = (start_base + s, start_base + inner_start);
                    let (inner_end, e) = (end_base + inner_end, end_base + e + close.len());
                    if inner_start < inner_end {
                        edits.push(TextEdit { range: s..inner_start, new_text: String::new() });
                        edits.push(TextEdit { range: inner_end..e, new_text: String::new() });
                        after.push(After::Selection(inner_start, inner_end));
                    } else {
                        edits.push(TextEdit { range: s..e, new_text: String::new() });
                        after.push(After::Caret(s, 0));
                    }
                }
                None => {
                    let (open, close): (String, String) = (open.iter().collect(), close.iter().collect());
                    if r.is_empty() {
                        after.push(After::Caret(r.start, open.chars().count() + 1));
                        edits.push(TextEdit { range: r.clone(), new_text: format!("{open}  {close}") });
                    } else {
                        edits.push(TextEdit { range: r.start..r.start, new_text: format!("{open} ") });
                        edits.push(TextEdit { range: r.end..r.end, new_text: format!(" {close}") });
                        after.push(After::Selection(r.start, r.end));
                    }
                }
            }
        }
        // Two carets in the same comment find the same tokens.
        edits.sort_by_key(|e| (e.range.start, e.range.end));
        edits.dedup();
        let cursors = after
            .into_iter()
            .map(|a| match a {
                After::Selection(s, e) => Cursor {
                    anchor: offset(s, shift_at(&edits, s, true)),
                    head: offset(e, shift_at(&edits, e, false)),
                },
                After::Caret(pos, extra) => Cursor::new(offset(pos, shift_at(&edits, pos, false)) + extra),
            })
            .collect();
        self.apply_edits_with_cursors(edits, cursors);
    }

    /// `editor.action.insertCursorAbove` / `insertCursorBelow`: every cursor is repeated one line up / down.
    pub fn add_cursor_vertical(&mut self, down: bool) {
        self.break_undo_group();
        let last_line = self.buffer.len_lines().saturating_sub(1);
        let column = |pos: usize| self.buffer.char_to_position(pos);
        // A caret clamped by a short line goes back to the column the cursors started from.
        let sticky = column(self.primary_cursor().head).character_utf16;
        let translate = |pos: usize| {
            let p = column(pos);
            let line = if down { p.line + 1 } else { p.line.wrapping_sub(1) };
            if (down && p.line >= last_line) || (!down && p.line == 0) {
                return pos;
            }
            let clamped = pos == self.line_end(p.line);
            let col = if clamped { p.character_utf16.max(sticky) } else { p.character_utf16 };
            self.buffer.position_to_char(Position::new(line, col))
        };
        let mut all = Vec::with_capacity(self.cursors.len() * 2);
        for c in &self.cursors {
            all.push(*c);
            all.push(Cursor { head: translate(c.head), anchor: translate(c.anchor) });
        }
        self.cursors = all;
        self.dedup_cursors();
        let edge = self.cursors.iter().map(|c| c.head);
        if let Some(pos) = if down { edge.max() } else { edge.min() } {
            self.reveal_char(pos);
        }
    }

    /// `editor.action.insertCursorAtEndOfEachLineSelected`.
    pub fn add_cursors_to_line_ends(&mut self) {
        self.break_undo_group();
        let mut out = Vec::new();
        for c in self.cursors.iter().filter(|c| !c.is_empty()) {
            let r = c.selection_range();
            let (start, end) = (self.line_of(r.start), self.line_of(r.end));
            out.extend((start..end).map(|l| Cursor::new(self.line_end(l))));
            if r.end > self.buffer.rope().line_to_char(end) {
                out.push(Cursor::new(r.end));
            }
        }
        if !out.is_empty() {
            self.cursors = out;
            self.dedup_cursors();
        }
    }

    /// `editor.action.addSelectionToPreviousFindMatch`: like Ctrl+D, upwards.
    pub fn add_cursor_previous_occurrence(&mut self) {
        let last = *self.cursors.last().unwrap_or(&Cursor::new(0));
        if last.is_empty() {
            self.add_cursor_next_occurrence();
            return;
        }
        let rope = self.buffer.rope();
        let needle = rope.slice(last.selection_range()).to_string();
        let len = needle.chars().count();
        let text = rope.to_string();
        let before = rope.char_to_byte(last.selection_range().start);
        let Some(b) = text[..before].rfind(&needle).or_else(|| text.rfind(&needle)) else { return };
        let start = rope.byte_to_char(b);
        if self.cursors.iter().any(|c| c.selection_range() == (start..start + len)) {
            return;
        }
        self.cursors.push(Cursor { anchor: start, head: start + len });
        self.reveal_char(start);
    }

    /// `editor.action.selectHighlights`: a cursor on every occurrence of the selection (or of the word at the
    /// caret, whole words only). The occurrence the cursor is on stays the primary one.
    pub fn select_all_occurrences(&mut self) {
        self.break_undo_group();
        let primary = self.primary_cursor();
        let whole_word = primary.is_empty();
        let current = if whole_word { self.word_bounds_at(primary.head) } else { primary.selection_range() };
        if current.is_empty() {
            return;
        }
        let rope = self.buffer.rope();
        let needle = rope.slice(current.clone()).to_string();
        let total = rope.len_chars();
        let mut cursors = vec![Cursor { anchor: current.start, head: current.end }];
        for r in self.matches_of(&needle) {
            let is_word = || {
                (r.start == 0 || !is_word_char(rope.char(r.start - 1))) && (r.end == total || !is_word_char(rope.char(r.end)))
            };
            if r != current && (!whole_word || is_word()) {
                cursors.push(Cursor { anchor: r.start, head: r.end });
            }
        }
        self.cursors = cursors;
        self.dedup_cursors();
    }

    /// Non-overlapping occurrences of `needle`, as char ranges.
    fn matches_of(&self, needle: &str) -> Vec<Range<usize>> {
        if needle.is_empty() {
            return Vec::new();
        }
        let text = self.buffer.rope().to_string();
        let len = needle.chars().count();
        // Char offsets are counted incrementally: one pass over the text, whatever the number of matches.
        let (mut byte, mut chars) = (0, 0);
        text.match_indices(needle)
            .map(|(b, _)| {
                chars += text[byte..b].chars().count();
                byte = b;
                chars..chars + len
            })
            .collect()
    }

    /// `editor.find.seedSearchStringFromSelection`: a selection within a line becomes the search text.
    pub fn seed_find_from_selection(&mut self) {
        let r = self.primary_cursor().selection_range();
        if !r.is_empty() && self.line_of(r.start) == self.line_of(r.end) {
            self.find_query = self.buffer.rope().slice(r).to_string();
        }
    }

    /// `editor.action.previousMatchFindAction`, wrapping around to the end of the document.
    pub fn find_previous(&mut self) -> bool {
        if self.find_query.is_empty() {
            return false;
        }
        let rope = self.buffer.rope();
        let text = rope.to_string();
        let before = rope.char_to_byte(self.primary_cursor().selection_range().start.min(rope.len_chars()));
        let found = text[..before].rfind(&self.find_query).or_else(|| text.rfind(&self.find_query));
        let Some(b) = found else { return false };
        let start = rope.byte_to_char(b);
        self.cursors = vec![Cursor { anchor: start, head: start + self.find_query.chars().count() }];
        self.ensure_primary_cursor_visible();
        true
    }

    /// `editor.action.replaceOne`: replaces the selected match and goes to the next one; with no match
    /// selected it only goes to the next one.
    pub fn replace_one(&mut self) -> bool {
        let r = self.primary_cursor().selection_range();
        if !self.find_query.is_empty() && self.buffer.rope().slice(r.clone()) == self.find_query.as_str() {
            let edit = TextEdit { range: r.clone(), new_text: self.replace_text.clone() };
            let caret = r.start + edit.new_text.chars().count();
            self.apply_edits_with_cursors(vec![edit], vec![Cursor::new(caret)]);
        }
        self.find_next()
    }

    /// `editor.action.replaceAll`; returns the number of replacements.
    pub fn replace_all(&mut self) -> usize {
        let edits: Vec<TextEdit> = self
            .matches_of(&self.find_query)
            .into_iter()
            .map(|range| TextEdit { range, new_text: self.replace_text.clone() })
            .collect();
        let count = edits.len();
        if count > 0 {
            let caret = map_offset(self.primary_cursor().head, &edits);
            self.apply_edits_with_cursors(edits, vec![Cursor::new(caret)]);
        }
        count
    }

    /// `editor.action.jumpToBracket`: from a bracket to its pair, else to the end of the enclosing pair, else
    /// to the next bracket.
    pub fn jump_to_bracket(&mut self) {
        let pos = self.primary_cursor().selection_range().start;
        if let Some(target) = self.bracket_target(pos) {
            self.break_undo_group();
            self.cursors = vec![Cursor::new(target)];
            self.ensure_primary_cursor_visible();
        }
    }

    fn bracket_target(&self, pos: usize) -> Option<usize> {
        const OPEN: &str = "([{";
        const CLOSE: &str = ")]}";
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        let pair = |open: char| CLOSE.chars().nth(OPEN.find(open).unwrap_or(0)).unwrap_or(')');
        // First bracket touching the caret: the one after it, then the one before.
        for i in [Some(pos), pos.checked_sub(1)].into_iter().flatten().filter(|&i| i < total) {
            let c = rope.char(i);
            if OPEN.contains(c) {
                let mut depth = 0usize;
                for (n, ch) in rope.chars_at(i).enumerate() {
                    if ch == c {
                        depth += 1;
                    } else if ch == pair(c) {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + n);
                        }
                    }
                }
            } else if CLOSE.contains(c) {
                let open = OPEN.chars().nth(CLOSE.find(c)?)?;
                let mut depth = 0usize;
                for (n, ch) in rope.chars_at(i + 1).reversed().enumerate() {
                    if ch == c {
                        depth += 1;
                    } else if ch == open {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i - n);
                        }
                    }
                }
            }
        }
        // Enclosing pair: the first unmatched closing bracket ahead.
        let mut stack: Vec<char> = Vec::new();
        for (n, ch) in rope.chars_at(pos).enumerate() {
            if OPEN.contains(ch) {
                stack.push(pair(ch));
            } else if CLOSE.contains(ch) && stack.pop() != Some(ch) {
                return Some(pos + n);
            }
        }
        rope.chars_at(pos).position(|ch| OPEN.contains(ch) || CLOSE.contains(ch)).map(|n| pos + n)
    }

    /// Next / previous block of lines changed since HEAD (`workbench.action.editor.nextChange`), wrapping around.
    pub fn go_to_change(&mut self, forward: bool) -> bool {
        self.ensure_view_cache();
        let mut lines: Vec<usize> = match self.view_cache.borrow().as_ref() {
            Some(c) => c.diff_markers.keys().copied().collect(),
            None => return false,
        };
        lines.sort_unstable();
        let starts: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|&(i, l)| i == 0 || lines[i - 1] + 1 != *l)
            .map(|(_, l)| *l)
            .collect();
        let caret = self.line_of(self.primary_cursor().head);
        let target = if forward {
            starts.iter().find(|&&l| l > caret).or(starts.first())
        } else {
            starts.iter().rev().find(|&&l| l < caret).or(starts.last())
        };
        let Some(&line) = target else { return false };
        self.break_undo_group();
        self.reveal_line_column(line, 0);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(text: &str) -> EditorTab {
        let reg = SyntaxRegistry::new();
        let mut language = reg.detect_language("a.rs");
        language.block_comment = Some(("/*".into(), "*/".into()));
        EditorTab::new_untitled("a.rs", text, language)
    }

    fn sel(anchor: usize, head: usize) -> Cursor {
        Cursor { anchor, head }
    }

    #[test]
    fn copy_lines_keeps_the_caret_on_its_copy() {
        let mut t = tab("a\nb\nc");
        t.cursors = vec![Cursor::new(3)]; // end of "b"
        t.copy_lines(true);
        assert_eq!(t.buffer.text(), "a\nb\nb\nc");
        assert_eq!(t.primary_cursor(), Cursor::new(5));
        t.copy_lines(false);
        assert_eq!(t.buffer.text(), "a\nb\nb\nb\nc");
        assert_eq!(t.primary_cursor(), Cursor::new(5));
        assert!(t.undo());
        assert_eq!(t.buffer.text(), "a\nb\nb\nc");

        // Last line without a line break, and several cursors.
        let mut t = tab("a\nb");
        t.cursors = vec![Cursor::new(0), Cursor::new(2)];
        t.copy_lines(true);
        assert_eq!(t.buffer.text(), "a\na\nb\nb");
        assert_eq!(t.cursors, vec![Cursor::new(2), Cursor::new(6)]);
    }

    #[test]
    fn copy_lines_of_a_selection_uses_whole_lines() {
        let mut t = tab("one\r\ntwo\r\nthree\r\n");
        // "ne" .. start of "three": the third line is not part of it.
        t.cursors = vec![sel(1, 10)];
        t.copy_lines(true);
        assert_eq!(t.buffer.text(), "one\r\ntwo\r\none\r\ntwo\r\nthree\r\n");
        assert_eq!(t.primary_cursor(), sel(11, 20));
    }

    #[test]
    fn move_lines_swaps_with_the_neighbour() {
        let mut t = tab("a\nbb\nccc");
        t.cursors = vec![Cursor::new(1)];
        t.move_lines(true);
        assert_eq!(t.buffer.text(), "bb\na\nccc");
        assert_eq!(t.primary_cursor(), Cursor::new(4));
        t.move_lines(true);
        assert_eq!(t.buffer.text(), "bb\nccc\na");
        assert_eq!(t.primary_cursor(), Cursor::new(8));
        t.move_lines(true);
        assert_eq!(t.buffer.text(), "bb\nccc\na", "already last");
        t.move_lines(false);
        t.move_lines(false);
        assert_eq!(t.buffer.text(), "a\nbb\nccc");
        t.move_lines(false);
        assert_eq!(t.buffer.text(), "a\nbb\nccc", "already first");

        // Cursors on adjacent lines move as one block.
        t.cursors = vec![Cursor::new(0), Cursor::new(2)];
        t.move_lines(true);
        assert_eq!(t.buffer.text(), "ccc\na\nbb");
        assert_eq!(t.cursors, vec![Cursor::new(4), Cursor::new(6)]);
    }

    #[test]
    fn duplicate_selection_selects_the_copy() {
        let mut t = tab("foo bar");
        t.cursors = vec![sel(0, 3)];
        t.duplicate_selection();
        assert_eq!(t.buffer.text(), "foofoo bar");
        assert_eq!(t.primary_cursor(), sel(3, 6));
        let mut t = tab("x\ny");
        t.duplicate_selection();
        assert_eq!(t.buffer.text(), "x\nx\ny");
    }

    #[test]
    fn block_comment_toggles() {
        let mut t = tab("let a = 1;");
        t.cursors = vec![sel(4, 9)];
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "let /* a = 1 */;");
        assert_eq!(t.primary_cursor().selection_range(), 7..12);
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "let a = 1;");
        assert_eq!(t.primary_cursor().selection_range(), 4..9);

        // A caret gets an empty comment with the caret inside; toggling again removes it.
        let mut t = tab("x");
        t.cursors = vec![Cursor::new(1)];
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "x/*  */");
        assert_eq!(t.primary_cursor(), Cursor::new(4));
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "x");
        assert_eq!(t.primary_cursor(), Cursor::new(1));

        // Between two comments nothing is removed.
        let mut t = tab("/* a */  b  /* c */");
        t.cursors = vec![sel(9, 10)];
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "/* a */  /* b */  /* c */");

        // Across lines, and a language without block comments.
        let mut t = tab("a\nb");
        t.cursors = vec![sel(0, 3)];
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "/* a\nb */");
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "a\nb");
        t.language.block_comment = None;
        t.toggle_block_comment();
        assert_eq!(t.buffer.text(), "a\nb");
    }

    #[test]
    fn cursors_above_below_and_line_ends() {
        let mut t = tab("abcd\nx\nabcd");
        t.cursors = vec![Cursor::new(3)];
        t.add_cursor_vertical(true);
        t.add_cursor_vertical(true);
        // The short line clamps the column; the line after it gets the original one back.
        assert_eq!(t.cursors, vec![Cursor::new(3), Cursor::new(6), Cursor::new(10)]);
        t.cursors = vec![Cursor::new(10)];
        t.add_cursor_vertical(false);
        assert_eq!(t.cursors, vec![Cursor::new(10), Cursor::new(6)]);
        t.cursors = vec![sel(1, 9)];
        t.add_cursors_to_line_ends();
        assert_eq!(t.cursors, vec![Cursor::new(4), Cursor::new(6), Cursor::new(9)]);
    }

    #[test]
    fn occurrences() {
        let mut t = tab("foo food foo");
        t.cursors = vec![Cursor::new(10)];
        t.select_all_occurrences();
        // Whole words from a caret; the one under the caret is the primary.
        assert_eq!(t.cursors, vec![sel(9, 12), sel(0, 3)]);
        t.cursors = vec![sel(9, 12)];
        t.select_all_occurrences();
        assert_eq!(t.cursors, vec![sel(9, 12), sel(0, 3), sel(4, 7)]);
        t.cursors = vec![sel(9, 12)];
        t.add_cursor_previous_occurrence();
        assert_eq!(t.cursors, vec![sel(9, 12), sel(4, 7)]);
        t.add_cursor_previous_occurrence();
        t.add_cursor_previous_occurrence();
        assert_eq!(t.cursors, vec![sel(9, 12), sel(4, 7), sel(0, 3)], "wraps and stops");
    }

    #[test]
    fn find_previous_and_replace() {
        let mut t = tab("añb añb añb");
        t.find_query = "añb".into();
        t.replace_text = "x".into();
        assert!(t.find_previous());
        assert_eq!(t.primary_cursor(), sel(8, 11));
        assert!(t.find_previous());
        assert_eq!(t.primary_cursor(), sel(4, 7));
        // Replaces the selected match and moves on to the next.
        assert!(t.replace_one());
        assert_eq!(t.buffer.text(), "añb x añb");
        assert_eq!(t.primary_cursor(), sel(6, 9));
        assert_eq!(t.replace_all(), 2);
        assert_eq!(t.buffer.text(), "x x x");
        assert!(t.undo(), "Replace All is one undo step");
        assert_eq!(t.buffer.text(), "añb x añb");
        t.find_query.clear();
        assert_eq!(t.replace_all(), 0);
    }

    #[test]
    fn brackets() {
        let mut t = tab("f(a, [b]) { x }");
        t.cursors = vec![Cursor::new(1)];
        t.jump_to_bracket();
        assert_eq!(t.primary_cursor().head, 8);
        t.jump_to_bracket();
        assert_eq!(t.primary_cursor().head, 1);
        // Inside a pair: its end. Outside any pair: the next bracket.
        t.cursors = vec![Cursor::new(3)];
        t.jump_to_bracket();
        assert_eq!(t.primary_cursor().head, 8);
        t.cursors = vec![Cursor::new(0)];
        t.jump_to_bracket();
        assert_eq!(t.primary_cursor().head, 1);
        let mut t = tab("plain");
        t.jump_to_bracket();
        assert_eq!(t.primary_cursor().head, 0);
    }

    #[test]
    fn changes() {
        let mut t = tab("a\nB\nc\nd\nE\nF\n");
        t.git_head_text = Some("a\nb\nc\nd\ne\nf\n".into());
        assert!(t.go_to_change(true));
        assert_eq!(t.primary_position_1based().0, 2);
        assert!(t.go_to_change(true));
        assert_eq!(t.primary_position_1based().0, 5);
        assert!(t.go_to_change(true));
        assert_eq!(t.primary_position_1based().0, 2, "wraps around");
        assert!(t.go_to_change(false));
        assert_eq!(t.primary_position_1based().0, 5);
        t.git_head_text = None;
        assert!(!t.go_to_change(true));
    }
}
