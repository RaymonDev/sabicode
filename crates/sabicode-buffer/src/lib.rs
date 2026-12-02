//! Rope-backed shared TextBuffer (`src/vs/editor/common/model/pieceTreeTextBuffer`)
//! with UTF-8 ↔ UTF-16 position conversion (for LSP & VS Code Extension Host API),
//! transaction undo/redo stack, line-ending preservation, batch multi-cursor edits,
//! and shared-model cloning across split editor panes & diff views.

use parking_lot::RwLock;
use ropey::Rope;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;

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

/// Exact line/column (char-offset) edit span recorded sequentially for incremental caches
/// such as VS Code's `BracketPairsTree` (`BeforeEditPositionMapper` / `TextEditInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineColEdit {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub new_lines: usize,
    pub new_cols: usize,
}

#[derive(Debug, Clone)]
struct ChangeLogEntry {
    version: u64,
    first_line: usize,
    /// Sequential `LineColEdit`s applied in this version, or `None` for a full-document replacement.
    edits: Option<Vec<LineColEdit>>,
}

#[derive(Debug, Clone)]
struct UndoEntry {
    inverse_edits: Vec<TextEdit>,
    forward_edits: Vec<TextEdit>,
    alt_version_before: u64,
    alt_version_after: u64,
    /// `(anchor, head)` char offsets of all cursors before and after the transaction.
    cursors_before: Vec<(usize, usize)>,
    cursors_after: Vec<(usize, usize)>,
    /// `(before, after)` when the transaction changed the buffer's end of line (Change End of Line Sequence).
    eol_change: Option<(LineEnding, LineEnding)>,
}

#[derive(Debug, Clone)]
struct TextBufferInner {
    rope: Rope,
    line_ending: LineEnding,
    version: u64,
    alt_version: u64,
    saved_alt_version: u64,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    /// Recent changes, so caches (tokenization, folding, bracket pair AST) can invalidate or
    /// incrementally update instead of re-processing the whole document.
    change_log: VecDeque<ChangeLogEntry>,
}

/// Mirrors VS Code's `TextModel` split between `versionId` (strictly increasing on every change,
/// as LSP `didChange` requires) and `alternativeVersionId` (restored by undo/redo, used for dirty state).
///
/// Cloning a `TextBuffer` shares the same underlying text model, undo/redo stack, version and dirty state
/// across split editor panes and diff views (like VS Code's shared `ITextModel`).
#[derive(Debug, Clone)]
pub struct TextBuffer {
    inner: Arc<RwLock<TextBufferInner>>,
}

impl TextBufferInner {
    const CHANGE_LOG_CAPACITY: usize = 512;

    fn record_change(&mut self, first_line: usize, edits: Option<Vec<LineColEdit>>) {
        self.change_log.push_back(ChangeLogEntry {
            version: self.version,
            first_line,
            edits,
        });
        if self.change_log.len() > Self::CHANGE_LOG_CAPACITY {
            self.change_log.pop_front();
        }
    }

    fn apply_raw(&mut self, edit: &TextEdit) -> LineColEdit {
        let start = edit.range.start.min(self.rope.len_chars());
        let end = edit.range.end.min(self.rope.len_chars()).max(start);
        let start_line = self.rope.char_to_line(start);
        let start_col = (start - self.rope.line_to_char(start_line)).min(self.line_content_len_chars(start_line));
        let end_line = self.rope.char_to_line(end);
        let end_col = (end - self.rope.line_to_char(end_line)).min(self.line_content_len_chars(end_line));
        self.rope.remove(start..end);
        if !edit.new_text.is_empty() {
            self.rope.insert(start, &edit.new_text);
        }
        let new_end = (start + edit.new_text.chars().count()).min(self.rope.len_chars());
        let new_end_line = self.rope.char_to_line(new_end);
        let new_end_col = (new_end - self.rope.line_to_char(new_end_line)).min(self.line_content_len_chars(new_end_line));
        let (new_lines, new_cols) = if new_end_line == start_line {
            (0, new_end_col.saturating_sub(start_col))
        } else {
            (new_end_line - start_line, new_end_col)
        };
        LineColEdit {
            start_line,
            start_col,
            end_line,
            end_col,
            new_lines,
            new_cols,
        }
    }

    fn line_content_len_chars(&self, line: usize) -> usize {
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
}

impl TextBuffer {
    pub fn from_text(text: &str) -> Self {
        let line_ending = LineEnding::detect(text);
        Self {
            inner: Arc::new(RwLock::new(TextBufferInner {
                rope: Rope::from_str(text),
                line_ending,
                version: 1,
                alt_version: 1,
                saved_alt_version: 1,
                undo_stack: Vec::new(),
                redo_stack: Vec::new(),
                change_log: VecDeque::new(),
            })),
        }
    }

    /// Returns a handle sharing the exact same underlying buffer, undo stack, and dirty state.
    pub fn share(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }

    /// Returns true if two `TextBuffer` handles point to the exact same underlying document model.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// Replaces the entire buffer contents in place (used for external file reload or revert) while
    /// preserving the shared identity across all split panes, clearing undo/redo and marking saved.
    pub fn replace_all_text(&self, text: &str) {
        let mut inner = self.inner.write();
        inner.rope = Rope::from_str(text);
        inner.line_ending = LineEnding::detect(text);
        inner.version += 1;
        inner.alt_version = inner.version;
        inner.saved_alt_version = inner.alt_version;
        inner.undo_stack.clear();
        inner.redo_stack.clear();
        inner.record_change(0, None);
    }

    /// O(1) cloned snapshot of the underlying `Rope` (Ropey clones via atomic refcount).
    pub fn rope(&self) -> Rope {
        self.inner.read().rope.clone()
    }

    pub fn text(&self) -> String {
        self.inner.read().rope.to_string()
    }

    pub fn len_chars(&self) -> usize {
        self.inner.read().rope.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.inner.read().rope.len_lines()
    }

    pub fn line_ending(&self) -> LineEnding {
        self.inner.read().line_ending
    }

    /// Converts all line breaks in the buffer to `eol` as a single undoable edit and updates `line_ending`.
    pub fn set_line_ending(&mut self, eol: LineEnding) -> bool {
        self.set_line_ending_with_cursors(eol, &[]).0
    }

    /// [`Self::set_line_ending`] that keeps `(anchor, head)` cursors on the same line and column, returns
    /// them mapped to the new text, and records them so undo and redo restore them too.
    pub fn set_line_ending_with_cursors(&mut self, eol: LineEnding, cursors: &[(usize, usize)]) -> (bool, Vec<(usize, usize)>) {
        let line_cols: Vec<((usize, usize), (usize, usize))> = {
            let inner = self.inner.read();
            let at = |c: usize| {
                let c = c.min(inner.rope.len_chars());
                let line = inner.rope.char_to_line(c);
                (line, c - inner.rope.line_to_char(line))
            };
            cursors.iter().map(|&(a, h)| (at(a), at(h))).collect()
        };
        let edits = {
            let inner = self.inner.read();
            let mut edits = Vec::new();
            let target = eol.as_str();
            let mut char_idx = 0usize;
            for line in inner.rope.lines() {
                let len = line.len_chars();
                if len >= 2 && line.char(len - 2) == '\r' && line.char(len - 1) == '\n' {
                    if target != "\r\n" {
                        edits.push(TextEdit {
                            range: (char_idx + len - 2)..(char_idx + len),
                            new_text: target.to_string(),
                        });
                    }
                } else if len >= 1 && line.char(len - 1) == '\n' {
                    if target != "\n" {
                        edits.push(TextEdit {
                            range: (char_idx + len - 1)..(char_idx + len),
                            new_text: target.to_string(),
                        });
                    }
                } else if len >= 1 && line.char(len - 1) == '\r' {
                    edits.push(TextEdit {
                        range: (char_idx + len - 1)..(char_idx + len),
                        new_text: target.to_string(),
                    });
                }
                char_idx += len;
            }
            edits
        };
        let prev = {
            let mut inner = self.inner.write();
            std::mem::replace(&mut inner.line_ending, eol)
        };
        if edits.is_empty() {
            return (prev != eol, cursors.to_vec());
        }
        self.apply_edits(edits);
        let mut inner = self.inner.write();
        let back = |(line, col): (usize, usize)| {
            let line = line.min(inner.rope.len_lines().saturating_sub(1));
            let text_len = inner.rope.line(line).chars().take_while(|c| *c != '\r' && *c != '\n').count();
            inner.rope.line_to_char(line) + col.min(text_len)
        };
        let mapped: Vec<(usize, usize)> = line_cols.into_iter().map(|(a, h)| (back(a), back(h))).collect();
        // Undo and redo restore the end of line too, so Enter keeps inserting the document's line break.
        if let Some(entry) = inner.undo_stack.last_mut() {
            entry.eol_change = Some((prev, eol));
            if !cursors.is_empty() {
                entry.cursors_before = cursors.to_vec();
                entry.cursors_after = mapped.clone();
            }
        }
        (true, mapped)
    }

    /// Strictly increasing on every content change (including undo/redo).
    pub fn version(&self) -> u64 {
        self.inner.read().version
    }

    pub fn is_dirty(&self) -> bool {
        let inner = self.inner.read();
        inner.alt_version != inner.saved_alt_version
    }

    pub fn mark_saved(&mut self) {
        let mut inner = self.inner.write();
        inner.saved_alt_version = inner.alt_version;
    }

    /// First line that may differ from the document as it was at `version`, or `None` if nothing changed.
    /// Falls back to line 0 when `version` is older than the retained change log.
    pub fn first_changed_line_since(&self, version: u64) -> Option<usize> {
        let inner = self.inner.read();
        if version >= inner.version {
            return None;
        }
        match inner.change_log.front() {
            Some(oldest) if oldest.version <= version + 1 => inner
                .change_log
                .iter()
                .filter(|c| c.version > version)
                .map(|c| c.first_line)
                .min(),
            _ => Some(0),
        }
    }

    /// Exact sequential [`LineColEdit`]s applied since `version`, or `None` when a full-document
    /// replacement occurred or `version` fell out of the retained change log.
    /// Returns `Some(Vec::new())` when nothing changed.
    pub fn edits_since(&self, version: u64) -> Option<Vec<LineColEdit>> {
        let inner = self.inner.read();
        if version >= inner.version {
            return Some(Vec::new());
        }
        let oldest = inner.change_log.front()?;
        if oldest.version > version + 1 {
            return None;
        }
        let mut out = Vec::new();
        for entry in inner.change_log.iter().filter(|c| c.version > version) {
            let edits = entry.edits.as_ref()?;
            out.extend_from_slice(edits);
        }
        Some(out)
    }

    /// Length of `line` in chars, excluding its trailing line break (`\n`, `\r\n` or `\r`).
    pub fn line_content_len_chars(&self, line: usize) -> usize {
        self.inner.read().line_content_len_chars(line)
    }

    /// Converts a char index in the rope to a 0-based `(line, character_utf16)` VS Code / LSP `Position`.
    pub fn char_to_position(&self, char_idx: usize) -> Position {
        let inner = self.inner.read();
        let clamped = char_idx.min(inner.rope.len_chars());
        let line = inner.rope.char_to_line(clamped);
        let line_start_char = inner.rope.line_to_char(line);
        let line_start_utf16 = inner.rope.char_to_utf16_cu(line_start_char);
        let target_utf16 = inner.rope.char_to_utf16_cu(clamped);
        Position::new(line, target_utf16 - line_start_utf16)
    }

    /// Converts a 0-based `(line, character_utf16)` VS Code / LSP `Position` to a char index in the rope.
    pub fn position_to_char(&self, pos: Position) -> usize {
        let inner = self.inner.read();
        let line = pos.line.min(inner.rope.len_lines().saturating_sub(1));
        let line_start_char = inner.rope.line_to_char(line);
        let content_end_char = line_start_char + inner.line_content_len_chars(line);
        let max_line_utf16 =
            inner.rope.char_to_utf16_cu(content_end_char) - inner.rope.char_to_utf16_cu(line_start_char);
        let col_utf16 = pos.character_utf16.min(max_line_utf16);
        let line_start_utf16 = inner.rope.char_to_utf16_cu(line_start_char);
        inner.rope.utf16_cu_to_char(line_start_utf16 + col_utf16)
    }

    /// Applies a batch of char-range edits (e.g. multi-cursor or LSP `WorkspaceEdit`) as a single undoable transaction.
    pub fn apply_edits(&mut self, edits: Vec<TextEdit>) {
        self.apply_edits_with_undo(edits, false);
    }

    /// Like [`Self::apply_edits`]; with `merge` the edits join the previous undo transaction instead of
    /// starting a new one (consecutive typing undone as a unit, like VS Code's undo stops).
    pub fn apply_edits_with_undo(&mut self, edits: Vec<TextEdit>, merge: bool) {
        self.apply_edits_with_cursors_and_undo(edits, merge, Vec::new(), Vec::new());
    }

    /// Like [`Self::apply_edits_with_undo`], recording `(anchor, head)` cursor snapshots before and after
    /// the transaction so multi-cursor undo/redo restores every cursor cleanly.
    pub fn apply_edits_with_cursors_and_undo(
        &mut self,
        mut edits: Vec<TextEdit>,
        merge: bool,
        cursors_before: Vec<(usize, usize)>,
        cursors_after: Vec<(usize, usize)>,
    ) {
        if edits.is_empty() {
            return;
        }
        let mut inner = self.inner.write();
        // Sort descending by start offset so earlier offsets remain valid
        edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));

        let alt_version_before = inner.alt_version;
        let mut inverse_edits = Vec::with_capacity(edits.len());
        let mut forward_edits = Vec::with_capacity(edits.len());
        let mut recorded_edits = Vec::with_capacity(edits.len());

        for edit in &edits {
            let start = edit.range.start.min(inner.rope.len_chars());
            let end = edit.range.end.min(inner.rope.len_chars()).max(start);
            if start == end && edit.new_text.is_empty() {
                continue;
            }
            let old_text = inner.rope.slice(start..end).to_string();
            let inserted_chars = edit.new_text.chars().count();

            let clamped = TextEdit {
                range: start..end,
                new_text: edit.new_text.clone(),
            };
            recorded_edits.push(inner.apply_raw(&clamped));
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
        inner.version += 1;
        inner.alt_version = inner.version;
        let first_line = recorded_edits.iter().map(|e| e.start_line).min().unwrap_or(0);
        inner.record_change(first_line, Some(recorded_edits));
        let alt_after = inner.alt_version;
        if merge
            && inner.redo_stack.is_empty()
            && let Some(prev) = inner.undo_stack.last_mut()
        {
            let mut inv = inverse_edits;
            inv.append(&mut prev.inverse_edits);
            prev.inverse_edits = inv;
            prev.forward_edits.append(&mut forward_edits);
            prev.alt_version_after = alt_after;
            if !cursors_after.is_empty() {
                prev.cursors_after = cursors_after;
            }
        } else {
            inner.undo_stack.push(UndoEntry {
                inverse_edits,
                forward_edits,
                alt_version_before,
                alt_version_after: alt_after,
                cursors_before,
                cursors_after,
                eol_change: None,
            });
        }
        inner.redo_stack.clear();
    }

    /// Updates the post-edit cursor snapshot of the most recent undo transaction.
    pub fn set_last_undo_cursors_after(&mut self, cursors: Vec<(usize, usize)>) {
        let mut inner = self.inner.write();
        if let Some(last) = inner.undo_stack.last_mut() {
            last.cursors_after = cursors;
        }
    }

    /// Undoes the last transaction. Returns the char index where the caret should land.
    pub fn undo(&mut self) -> Option<usize> {
        self.undo_with_cursors().map(|cs| cs.first().map_or(0, |&(_, head)| head))
    }

    /// Undoes the last transaction, restoring every saved `(anchor, head)` cursor if recorded.
    pub fn undo_with_cursors(&mut self) -> Option<Vec<(usize, usize)>> {
        let mut inner = self.inner.write();
        let entry = inner.undo_stack.pop()?;
        let mut recorded_edits = Vec::with_capacity(entry.inverse_edits.len());
        for edit in &entry.inverse_edits {
            recorded_edits.push(inner.apply_raw(edit));
        }
        let max = inner.rope.len_chars();
        let cursors = if !entry.cursors_before.is_empty() {
            entry.cursors_before.iter().map(|&(a, h)| (a.min(max), h.min(max))).collect()
        } else {
            let caret = entry
                .inverse_edits
                .last()
                .map_or(0, |e| (e.range.start + e.new_text.chars().count()).min(max));
            vec![(caret, caret)]
        };
        inner.version += 1;
        inner.alt_version = entry.alt_version_before;
        if let Some((before, _)) = entry.eol_change {
            inner.line_ending = before;
        }
        let first_line = recorded_edits.iter().map(|e| e.start_line).min().unwrap_or(0);
        inner.record_change(first_line, Some(recorded_edits));
        inner.redo_stack.push(entry);
        Some(cursors)
    }

    /// Redoes the last undone transaction. Returns the char index where the caret should land.
    pub fn redo(&mut self) -> Option<usize> {
        self.redo_with_cursors().map(|cs| cs.first().map_or(0, |&(_, head)| head))
    }

    /// Redoes the last undone transaction, restoring every saved `(anchor, head)` cursor if recorded.
    pub fn redo_with_cursors(&mut self) -> Option<Vec<(usize, usize)>> {
        let mut inner = self.inner.write();
        let entry = inner.redo_stack.pop()?;
        let mut recorded_edits = Vec::with_capacity(entry.forward_edits.len());
        for edit in &entry.forward_edits {
            recorded_edits.push(inner.apply_raw(edit));
        }
        let max = inner.rope.len_chars();
        let cursors = if !entry.cursors_after.is_empty() {
            entry.cursors_after.iter().map(|&(a, h)| (a.min(max), h.min(max))).collect()
        } else {
            let caret = entry
                .forward_edits
                .last()
                .map_or(0, |e| (e.range.start + e.new_text.chars().count()).min(max));
            vec![(caret, caret)]
        };
        inner.version += 1;
        inner.alt_version = entry.alt_version_after;
        if let Some((_, after)) = entry.eol_change {
            inner.line_ending = after;
        }
        let first_line = recorded_edits.iter().map(|e| e.start_line).min().unwrap_or(0);
        inner.record_change(first_line, Some(recorded_edits));
        inner.undo_stack.push(entry);
        Some(cursors)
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
    fn test_shared_buffer_syncs_edits_undo_and_save_across_split_views() {
        let mut left = TextBuffer::from_text("hello");
        let mut right = left.share();
        assert!(left.ptr_eq(&right));

        left.apply_edits(vec![TextEdit { range: 5..5, new_text: " world".into() }]);
        assert_eq!(right.text(), "hello world");
        assert!(right.is_dirty());

        // Undo from the right pane updates the left pane too.
        assert!(right.undo().is_some());
        assert_eq!(left.text(), "hello");
        assert!(!left.is_dirty());

        // Replace-all reload preserves shared Arc identity.
        left.replace_all_text("reloaded");
        assert_eq!(right.text(), "reloaded");
        assert!(left.ptr_eq(&right));
        assert!(!right.is_dirty());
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
        let mut buf = TextBuffer::from_text("a\nb\nc\nd\n");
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

    #[test]
    fn test_set_line_ending_converts_and_undoes_cleanly() {
        let mut buf = TextBuffer::from_text("a\nb\nc\n");
        assert_eq!(buf.line_ending(), LineEnding::Lf);
        assert!(buf.set_line_ending(LineEnding::CrLf));
        assert_eq!(buf.line_ending(), LineEnding::CrLf);
        assert_eq!(buf.text(), "a\r\nb\r\nc\r\n");
        assert!(buf.undo().is_some());
        // The caret on "c" (char 4 in LF) stays on "c" (char 6 in CRLF), and undo puts it back.
        let (_, mapped) = buf.set_line_ending_with_cursors(LineEnding::CrLf, &[(4, 4)]);
        assert_eq!(mapped, vec![(6, 6)]);
        assert_eq!(buf.undo_with_cursors(), Some(vec![(4, 4)]));
        assert!(buf.redo().is_some());
        assert!(buf.is_dirty());

        assert!(buf.undo().is_some());
        assert_eq!(buf.text(), "a\nb\nc\n");
        assert_eq!(buf.line_ending(), LineEnding::Lf);
        assert!(!buf.is_dirty());
        assert!(buf.redo().is_some());
        assert_eq!(buf.line_ending(), LineEnding::CrLf);
    }
}
