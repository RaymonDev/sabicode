//! Rope-backed TextBuffer (`src/vs/editor/common/model/pieceTreeTextBuffer`)
//! with UTF-8 ↔ UTF-16 position conversion (for LSP & VS Code Extension Host API),
//! transaction undo/redo stack, line-ending preservation, and batch multi-cursor edits.

use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn detect(text: &str) -> Self {
        if text.contains("\r\n") {
            Self::CrLf
        } else {
            Self::Lf
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// 0-indexed `(line, column_utf16)` matching `vscode.Position` and `lsp_types::Position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Position {
    pub line: usize,
    pub character_utf16: usize,
}

impl Position {
    pub const fn new(line: usize, character_utf16: usize) -> Self {
        Self {
            line,
            character_utf16,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub new_text: String,
}

#[derive(Debug, Clone)]
struct UndoEntry {
    inverse_edits: Vec<TextEdit>,
    forward_edits: Vec<TextEdit>,
    alt_version_before: u64,
    alt_version_after: u64,
}

/// Mirrors VS Code's `TextModel` split between `versionId` (strictly increasing on every change,
/// as LSP `didChange` requires) and `alternativeVersionId` (restored by undo/redo, used for dirty state).
#[derive(Debug, Clone)]
pub struct TextBuffer {
    rope: Rope,
    line_ending: LineEnding,
    version: u64,
    alt_version: u64,
    saved_alt_version: u64,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    /// `(version after change, first line touched)` for recent changes, so caches (tokenization, folding)
    /// can invalidate only from the first changed line instead of re-processing the whole document.
    change_log: VecDeque<(u64, usize)>,
}

impl TextBuffer {
    pub fn from_text(text: &str) -> Self {
        let line_ending = LineEnding::detect(text);
        Self {
            rope: Rope::from_str(text),
            line_ending,
            version: 1,
            alt_version: 1,
            saved_alt_version: 1,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            change_log: VecDeque::new(),
        }
    }

    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Strictly increasing on every content change (including undo/redo).
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_dirty(&self) -> bool {
        self.alt_version != self.saved_alt_version
    }

    pub fn mark_saved(&mut self) {
        self.saved_alt_version = self.alt_version;
    }

    const CHANGE_LOG_CAPACITY: usize = 512;

    fn record_change(&mut self, first_char: usize) {
        let line = self.rope.char_to_line(first_char.min(self.rope.len_chars()));
        self.change_log.push_back((self.version, line));
        if self.change_log.len() > Self::CHANGE_LOG_CAPACITY {
            self.change_log.pop_front();
        }
    }

    /// First line that may differ from the document as it was at `version`, or `None` if nothing changed.
    /// Falls back to line 0 when `version` is older than the retained change log.
    pub fn first_changed_line_since(&self, version: u64) -> Option<usize> {
        if version >= self.version {
            return None;
        }
        match self.change_log.front() {
            Some(&(oldest, _)) if oldest <= version + 1 => self
                .change_log
                .iter()
                .filter(|(v, _)| *v > version)
                .map(|(_, l)| *l)
                .min(),
            _ => Some(0),
        }
    }

    fn apply_raw(&mut self, edit: &TextEdit) {
        let start = edit.range.start.min(self.rope.len_chars());
        let end = edit.range.end.min(self.rope.len_chars()).max(start);
        self.rope.remove(start..end);
        if !edit.new_text.is_empty() {
            self.rope.insert(start, &edit.new_text);
        }
    }

    /// Length of `line` in chars, excluding its trailing line break (`\n`, `\r\n` or `\r`).
    pub fn line_content_len_chars(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
        }
        if len > 0 && slice.char(len - 1) == '\r' {
            len -= 1;
        }
        len
    }

    /// Converts a char index in the rope to a 0-based `(line, character_utf16)` VS Code / LSP `Position`.
    pub fn char_to_position(&self, char_idx: usize) -> Position {
        let clamped = char_idx.min(self.rope.len_chars());
        let line = self.rope.char_to_line(clamped);
        let line_start_char = self.rope.line_to_char(line);
        let line_start_utf16 = self.rope.char_to_utf16_cu(line_start_char);
        let target_utf16 = self.rope.char_to_utf16_cu(clamped);
        Position::new(line, target_utf16 - line_start_utf16)
    }

    /// Converts a 0-based `(line, character_utf16)` VS Code / LSP `Position` to a char index in the rope.
    pub fn position_to_char(&self, pos: Position) -> usize {
        let line = pos.line.min(self.rope.len_lines().saturating_sub(1));
        let line_start_char = self.rope.line_to_char(line);
        let content_end_char = line_start_char + self.line_content_len_chars(line);
        let max_line_utf16 =
            self.rope.char_to_utf16_cu(content_end_char) - self.rope.char_to_utf16_cu(line_start_char);
        let col_utf16 = pos.character_utf16.min(max_line_utf16);
        let line_start_utf16 = self.rope.char_to_utf16_cu(line_start_char);
        self.rope.utf16_cu_to_char(line_start_utf16 + col_utf16)
    }

    /// Applies a batch of char-range edits (e.g. multi-cursor or LSP `WorkspaceEdit`) as a single undoable transaction.
    pub fn apply_edits(&mut self, edits: Vec<TextEdit>) {
        self.apply_edits_with_undo(edits, false);
    }

    /// Like [`Self::apply_edits`]; with `merge` the edits join the previous undo transaction instead of
    /// starting a new one (consecutive typing undone as a unit, like VS Code's undo stops).
    pub fn apply_edits_with_undo(&mut self, mut edits: Vec<TextEdit>, merge: bool) {
        if edits.is_empty() {
            return;
        }
        // Sort descending by start offset so earlier offsets remain valid
        edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));

        let alt_version_before = self.alt_version;
        let mut inverse_edits = Vec::with_capacity(edits.len());
        let mut forward_edits = Vec::with_capacity(edits.len());

        for edit in &edits {
            let start = edit.range.start.min(self.rope.len_chars());
            let end = edit.range.end.min(self.rope.len_chars()).max(start);
            if start == end && edit.new_text.is_empty() {
                continue;
            }
            let old_text = self.rope.slice(start..end).to_string();
            let inserted_chars = edit.new_text.chars().count();

            let clamped = TextEdit {
                range: start..end,
                new_text: edit.new_text.clone(),
            };
            self.apply_raw(&clamped);
            forward_edits.push(clamped);

            inverse_edits.push(TextEdit {
                range: start..(start + inserted_chars),
                new_text: old_text,
            });
        }
        if forward_edits.is_empty() {
            return;
        }

        // Edits were applied in descending order, so inverses must be applied ascending.
        inverse_edits.reverse();

        // Fresh ids come from the monotonic `version`, so an alt id is never reused after undo.
        self.version += 1;
        self.alt_version = self.version;
        let first = forward_edits.last().map_or(0, |e| e.range.start);
        self.record_change(first);
        if merge
            && self.redo_stack.is_empty()
            && let Some(prev) = self.undo_stack.last_mut()
        {
            // Undo applies the newer inverses first; redo replays the older forward edits first.
            let mut inv = inverse_edits;
            inv.append(&mut prev.inverse_edits);
            prev.inverse_edits = inv;
            prev.forward_edits.append(&mut forward_edits);
            prev.alt_version_after = self.alt_version;
        } else {
            self.undo_stack.push(UndoEntry {
                inverse_edits,
                forward_edits,
                alt_version_before,
                alt_version_after: self.alt_version,
            });
        }
        self.redo_stack.clear();
    }

    /// Undoes the last transaction. Returns the char index where the caret should land.
    pub fn undo(&mut self) -> Option<usize> {
        let entry = self.undo_stack.pop()?;
        for edit in &entry.inverse_edits {
            self.apply_raw(edit);
        }
        // The last inverse applied restores the oldest edit: the caret goes where that edit started.
        let caret = entry
            .inverse_edits
            .last()
            .map(|e| e.range.start + e.new_text.chars().count());
        self.version += 1;
        self.alt_version = entry.alt_version_before;
        let first = entry.inverse_edits.first().map_or(0, |e| e.range.start);
        self.record_change(first);
        self.redo_stack.push(entry);
        caret.map(|c| c.min(self.rope.len_chars()))
    }

    /// Redoes the last undone transaction. Returns the char index where the caret should land.
    pub fn redo(&mut self) -> Option<usize> {
        let entry = self.redo_stack.pop()?;
        for edit in &entry.forward_edits {
            self.apply_raw(edit);
        }
        // forward_edits are descending; the caret goes after the lowest (last) edit.
        let caret = entry
            .forward_edits
            .last()
            .map(|e| e.range.start + e.new_text.chars().count());
        self.version += 1;
        self.alt_version = entry.alt_version_after;
        let first = entry.forward_edits.last().map_or(0, |e| e.range.start);
        self.record_change(first);
        self.undo_stack.push(entry);
        caret.map(|c| c.min(self.rope.len_chars()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_buffer_edits_undo_redo_and_utf16_positions() {
        let mut buf = TextBuffer::from_text("fn main() {\n    println!(\"🦀\");\n}\n");
        assert!(!buf.is_dirty());

        // Emoji "🦀" is 1 char (4 UTF-8 bytes, 2 UTF-16 code units)
        let pos_after_crab = buf.char_to_position(27);
        assert_eq!(pos_after_crab, Position::new(1, 16));
        assert_eq!(buf.position_to_char(pos_after_crab), 27);

        buf.apply_edits(vec![TextEdit {
            range: 26..27,
            new_text: "SabiCode".into(),
        }]);
        assert!(buf.is_dirty());
        assert!(buf.text().contains("println!(\"SabiCode\")"));

        assert!(buf.undo().is_some());
        assert!(!buf.is_dirty());
        assert!(buf.text().contains("println!(\"🦀\")"));

        assert!(buf.redo().is_some());
        assert!(buf.is_dirty());
        assert!(buf.text().contains("println!(\"SabiCode\")"));
    }

    #[test]
    fn test_dirty_after_save_undo_and_divergent_edit() {
        let mut buf = TextBuffer::from_text("abc");
        buf.apply_edits(vec![TextEdit { range: 3..3, new_text: "X".into() }]);
        buf.mark_saved();
        buf.undo();
        assert!(buf.is_dirty());
        buf.apply_edits(vec![TextEdit { range: 3..3, new_text: "Y".into() }]);
        assert_eq!(buf.text(), "abcY");
        assert!(buf.is_dirty(), "content differs from disk ('abcX') so buffer must be dirty");
        let v = buf.version();
        buf.undo();
        assert!(buf.version() > v, "LSP versions must strictly increase");
    }

    #[test]
    fn test_position_to_char_clamps_before_line_break() {
        let buf = TextBuffer::from_text("long line\r\nab\r\nnext");
        // Column 8 on the short line "ab" must clamp to its end, not jump past "\r\n".
        let idx = buf.position_to_char(Position::new(1, 8));
        assert_eq!(idx, 13);
        assert_eq!(buf.char_to_position(idx), Position::new(1, 2));
    }

    #[test]
    fn test_change_log_reports_first_changed_line() {
        let mut buf = TextBuffer::from_text("a
b
c
d
");
        let v0 = buf.version();
        assert_eq!(buf.first_changed_line_since(v0), None);
        buf.apply_edits(vec![TextEdit { range: 4..4, new_text: "X".into() }]); // line 2
        let v1 = buf.version();
        buf.apply_edits(vec![TextEdit { range: 2..2, new_text: "Y".into() }]); // line 1
        assert_eq!(buf.first_changed_line_since(v0), Some(1));
        assert_eq!(buf.first_changed_line_since(v1), Some(1));
        buf.undo();
        assert_eq!(buf.first_changed_line_since(buf.version() - 1), Some(1));
    }

    #[test]
    fn test_multi_edit_undo_restores_original() {
        let mut buf = TextBuffer::from_text("aa bb cc");
        buf.apply_edits(vec![
            TextEdit { range: 0..2, new_text: "x".into() },
            TextEdit { range: 3..5, new_text: "yyyy".into() },
            TextEdit { range: 6..8, new_text: String::new() },
        ]);
        assert_eq!(buf.text(), "x yyyy ");
        buf.undo();
        assert_eq!(buf.text(), "aa bb cc");
        buf.redo();
        assert_eq!(buf.text(), "x yyyy ");
    }
}
