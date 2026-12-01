//! Reusable single-line & multi-line text input state, keyboard editing, and caret/selection rendering
//! for all non-editor inputs (Quick Open, Command Palette, In-Editor Find/Replace, Workspace Search,
//! Include/Exclude globs, SCM Commit Message, Explorer Rename, Settings, Extensions, Debug).

use std::collections::HashMap;
use std::ops::Range;

use gpui::{Div, Rgba, SharedString, div, prelude::*, px};

use crate::InputFocus;

/// Caret and selection range in char indices into a `String`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextCursor {
    pub anchor: usize,
    pub head: usize,
}

impl TextCursor {
    pub const fn collapsed(pos: usize) -> Self {
        Self { anchor: pos, head: pos }
    }

    pub fn end_of(text: &str) -> Self {
        Self::collapsed(text.chars().count())
    }

    pub fn select_all(text: &str) -> Self {
        Self { anchor: 0, head: text.chars().count() }
    }

    pub fn clamp(&mut self, text: &str) {
        let len = text.chars().count();
        self.anchor = self.anchor.min(len);
        self.head = self.head.min(len);
    }

    pub fn range(self, len: usize) -> Range<usize> {
        let a = self.anchor.min(len);
        let h = self.head.min(len);
        if a <= h { a..h } else { h..a }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }

    pub fn byte_range(self, text: &str) -> Range<usize> {
        let len = text.chars().count();
        let r = self.range(len);
        char_to_byte(text, r.start)..char_to_byte(text, r.end)
    }

    pub fn selected_text(self, text: &str) -> &str {
        &text[self.byte_range(text)]
    }
}

/// Per-field cursor store kept on `SabiWorkbench`.
#[derive(Debug, Default)]
pub struct InputCursors {
    cursors: HashMap<InputFocus, TextCursor>,
}

impl InputCursors {
    pub fn get(&self, focus: InputFocus, text: &str) -> TextCursor {
        let mut c = self.cursors.get(&focus).copied().unwrap_or_else(|| TextCursor::end_of(text));
        c.clamp(text);
        c
    }

    pub fn get_mut(&mut self, focus: InputFocus, text: &str) -> &mut TextCursor {
        let c = self.cursors.entry(focus).or_insert_with(|| TextCursor::end_of(text));
        c.clamp(text);
        c
    }

    pub fn set(&mut self, focus: InputFocus, cursor: TextCursor) {
        self.cursors.insert(focus, cursor);
    }

    pub fn set_end(&mut self, focus: InputFocus, text: &str) {
        self.cursors.insert(focus, TextCursor::end_of(text));
    }

    pub fn select_all(&mut self, focus: InputFocus, text: &str) {
        self.cursors.insert(focus, TextCursor::select_all(text));
    }

    pub fn clear(&mut self, focus: InputFocus) {
        self.cursors.remove(&focus);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEditOutcome {
    /// Key is not a text-editing key (caller handles Enter, Tab, Escape, Up/Down, etc.).
    Unhandled,
    /// Cursor or selection moved without changing text.
    Moved,
    /// Buffer text changed.
    Changed,
}

fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    Word,
    Symbol,
}

fn char_class(c: char) -> CharClass {
    if c.is_whitespace() {
        CharClass::Whitespace
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Symbol
    }
}

fn prev_word_boundary(chars: &[char], pos: usize) -> usize {
    let mut i = pos.min(chars.len());
    while i > 0 && char_class(chars[i - 1]) == CharClass::Whitespace {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let cls = char_class(chars[i - 1]);
    while i > 0 && char_class(chars[i - 1]) == cls {
        i -= 1;
    }
    i
}

fn next_word_boundary(chars: &[char], pos: usize) -> usize {
    let len = chars.len();
    let mut i = pos.min(len);
    if i >= len {
        return len;
    }
    let cls = char_class(chars[i]);
    while i < len && char_class(chars[i]) == cls {
        i += 1;
    }
    if cls != CharClass::Whitespace {
        return i;
    }
    if i < len {
        let next_cls = char_class(chars[i]);
        while i < len && char_class(chars[i]) == next_cls {
            i += 1;
        }
    }
    i
}

fn replace_char_range(text: &mut String, range: Range<usize>, replacement: &str) -> usize {
    let start_b = char_to_byte(text, range.start);
    let end_b = char_to_byte(text, range.end);
    text.replace_range(start_b..end_b, replacement);
    range.start + replacement.chars().count()
}

/// Applies cursor movement, word navigation, deletion, or character typing to a text field.
pub fn apply_key(
    text: &mut String,
    cursor: &mut TextCursor,
    key: &str,
    typed: Option<&str>,
    ctrl: bool,
    shift: bool,
    multiline: bool,
) -> TextEditOutcome {
    cursor.clamp(text);
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();

    match key {
        "left" => {
            if !shift && !ctrl && !cursor.is_empty() {
                let start = cursor.range(len).start;
                *cursor = TextCursor::collapsed(start);
                return TextEditOutcome::Moved;
            }
            let target = if ctrl {
                prev_word_boundary(&chars, cursor.head)
            } else {
                cursor.head.saturating_sub(1)
            };
            cursor.head = target;
            if !shift {
                cursor.anchor = target;
            }
            TextEditOutcome::Moved
        }
        "right" => {
            if !shift && !ctrl && !cursor.is_empty() {
                let end = cursor.range(len).end;
                *cursor = TextCursor::collapsed(end);
                return TextEditOutcome::Moved;
            }
            let target = if ctrl {
                next_word_boundary(&chars, cursor.head)
            } else {
                (cursor.head + 1).min(len)
            };
            cursor.head = target;
            if !shift {
                cursor.anchor = target;
            }
            TextEditOutcome::Moved
        }
        "home" => {
            let target = if multiline && !ctrl {
                chars[..cursor.head].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1)
            } else {
                0
            };
            cursor.head = target;
            if !shift {
                cursor.anchor = target;
            }
            TextEditOutcome::Moved
        }
        "end" => {
            let target = if multiline && !ctrl {
                chars[cursor.head..].iter().position(|&c| c == '\n').map_or(len, |i| cursor.head + i)
            } else {
                len
            };
            cursor.head = target;
            if !shift {
                cursor.anchor = target;
            }
            TextEditOutcome::Moved
        }
        "backspace" => {
            if !cursor.is_empty() {
                let r = cursor.range(len);
                let pos = replace_char_range(text, r, "");
                *cursor = TextCursor::collapsed(pos);
                return TextEditOutcome::Changed;
            }
            if cursor.head == 0 {
                return TextEditOutcome::Moved;
            }
            let start = if ctrl {
                prev_word_boundary(&chars, cursor.head)
            } else {
                cursor.head - 1
            };
            let pos = replace_char_range(text, start..cursor.head, "");
            *cursor = TextCursor::collapsed(pos);
            TextEditOutcome::Changed
        }
        "delete" => {
            if !cursor.is_empty() {
                let r = cursor.range(len);
                let pos = replace_char_range(text, r, "");
                *cursor = TextCursor::collapsed(pos);
                return TextEditOutcome::Changed;
            }
            if cursor.head >= len {
                return TextEditOutcome::Moved;
            }
            let end = if ctrl {
                next_word_boundary(&chars, cursor.head)
            } else {
                cursor.head + 1
            };
            let pos = replace_char_range(text, cursor.head..end, "");
            *cursor = TextCursor::collapsed(pos);
            TextEditOutcome::Changed
        }
        "enter" if multiline && !ctrl => {
            let r = cursor.range(len);
            let pos = replace_char_range(text, r, "\n");
            *cursor = TextCursor::collapsed(pos);
            TextEditOutcome::Changed
        }
        _ => {
            let Some(ch) = typed else {
                return TextEditOutcome::Unhandled;
            };
            let insert = if multiline {
                ch.replace("\r\n", "\n")
            } else {
                ch.lines().collect::<Vec<_>>().join(" ")
            };
            let r = cursor.range(len);
            let pos = replace_char_range(text, r, &insert);
            *cursor = TextCursor::collapsed(pos);
            TextEditOutcome::Changed
        }
    }
}

/// Inserts pasted text at the cursor, replacing any active selection.
pub fn insert_paste(text: &mut String, cursor: &mut TextCursor, pasted: &str, multiline: bool) {
    cursor.clamp(text);
    let len = text.chars().count();
    let insert = if multiline {
        pasted.replace("\r\n", "\n")
    } else {
        pasted.lines().collect::<Vec<_>>().join(" ")
    };
    let r = cursor.range(len);
    let pos = replace_char_range(text, r, &insert);
    *cursor = TextCursor::collapsed(pos);
}

/// Cuts the active selection, returning the removed text (or `None` if nothing is selected).
pub fn cut_selection(text: &mut String, cursor: &mut TextCursor) -> Option<String> {
    cursor.clamp(text);
    if cursor.is_empty() {
        return None;
    }
    let len = text.chars().count();
    let r = cursor.range(len);
    let removed = cursor.selected_text(text).to_string();
    let pos = replace_char_range(text, r, "");
    *cursor = TextCursor::collapsed(pos);
    Some(removed)
}

/// Copies the active selection (or returns `None` if empty).
pub fn copy_selection(text: &str, cursor: TextCursor) -> Option<String> {
    if cursor.is_empty() {
        return None;
    }
    Some(cursor.selected_text(text).to_string())
}

/// Renders single-line input text with a live caret and selection highlight when focused.
#[allow(clippy::too_many_arguments)]
pub fn render_single_line(
    text: &str,
    placeholder: &str,
    focused: bool,
    mut cursor: TextCursor,
    text_col: Rgba,
    placeholder_col: Rgba,
    sel_bg: Rgba,
    caret_col: Rgba,
) -> Div {
    cursor.clamp(text);
    let caret = || div().w(px(1.5)).h(px(14.0)).flex_shrink_0().bg(caret_col);

    if text.is_empty() {
        return div()
            .flex()
            .flex_row()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .children(focused.then(caret))
            .child(div().text_color(placeholder_col).child(SharedString::from(placeholder.to_string())));
    }

    if !focused {
        return div()
            .flex()
            .flex_row()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(text_col)
            .child(SharedString::from(text.to_string()));
    }

    let len = text.chars().count();
    let r = cursor.range(len);
    let b_start = char_to_byte(text, r.start);
    let b_end = char_to_byte(text, r.end);
    let before = &text[..b_start];
    let selected = &text[b_start..b_end];
    let after = &text[b_end..];
    let head_at_start = cursor.head <= cursor.anchor;

    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_color(text_col);
    if !before.is_empty() {
        row = row.child(SharedString::from(before.to_string()));
    }
    if cursor.is_empty() {
        row = row.child(caret());
    } else {
        if head_at_start {
            row = row.child(caret());
        }
        row = row.child(div().bg(sel_bg).child(SharedString::from(selected.to_string())));
        if !head_at_start {
            row = row.child(caret());
        }
    }
    if !after.is_empty() {
        row = row.child(SharedString::from(after.to_string()));
    }
    row
}

/// Renders multi-line input text (e.g., Source Control commit message) with caret and selection per line.
#[allow(clippy::too_many_arguments)]
pub fn render_multiline(
    text: &str,
    placeholder: &str,
    focused: bool,
    mut cursor: TextCursor,
    text_col: Rgba,
    placeholder_col: Rgba,
    sel_bg: Rgba,
    caret_col: Rgba,
) -> Div {
    cursor.clamp(text);
    if text.is_empty() {
        return render_single_line(text, placeholder, focused, cursor, text_col, placeholder_col, sel_bg, caret_col);
    }
    let len = text.chars().count();
    let sel = cursor.range(len);
    let mut container = div().w_full().flex().flex_col();
    let mut char_offset = 0usize;
    for raw_line in text.split('\n') {
        let line_len = raw_line.chars().count();
        let line_end = char_offset + line_len;
        let caret_here = focused && cursor.head >= char_offset && cursor.head <= line_end;
        let has_sel = focused && !sel.is_empty() && sel.start < line_end && sel.end > char_offset;

        if !caret_here && !has_sel {
            container = container.child(
                div()
                    .min_h(px(17.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .whitespace_nowrap()
                    .text_color(text_col)
                    .child(SharedString::from(raw_line.to_string())),
            );
        } else {
            let local_anchor = sel.start.clamp(char_offset, line_end) - char_offset;
            let local_end = sel.end.clamp(char_offset, line_end) - char_offset;
            let local_cursor = if has_sel {
                if cursor.head <= cursor.anchor {
                    TextCursor { anchor: local_end, head: local_anchor }
                } else {
                    TextCursor { anchor: local_anchor, head: local_end }
                }
            } else {
                TextCursor::collapsed(cursor.head.saturating_sub(char_offset).min(line_len))
            };
            container = container.child(
                div().min_h(px(17.0)).flex().items_center().child(render_single_line(
                    raw_line,
                    "",
                    true,
                    local_cursor,
                    text_col,
                    placeholder_col,
                    sel_bg,
                    caret_col,
                )),
            );
        }
        char_offset = line_end + 1; // +1 for '\n'
    }
    container
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_navigation_word_delete_selection_and_paste() {
        let mut text = String::from("hello world foo");
        let mut cur = TextCursor::end_of(&text);

        // Ctrl+Left moves to start of "foo"
        assert_eq!(apply_key(&mut text, &mut cur, "left", None, true, false, false), TextEditOutcome::Moved);
        assert_eq!(cur, TextCursor::collapsed(12));

        // Ctrl+Shift+Left selects "world "
        assert_eq!(apply_key(&mut text, &mut cur, "left", None, true, true, false), TextEditOutcome::Moved);
        assert_eq!(cur.selected_text(&text), "world ");

        // Typing replaces the selection
        assert_eq!(apply_key(&mut text, &mut cur, "r", Some("rust "), false, false, false), TextEditOutcome::Changed);
        assert_eq!(text, "hello rust foo");
        assert_eq!(cur, TextCursor::collapsed(11));

        // Home + Ctrl+Delete removes "hello"
        apply_key(&mut text, &mut cur, "home", None, false, false, false);
        assert_eq!(cur, TextCursor::collapsed(0));
        apply_key(&mut text, &mut cur, "delete", None, true, false, false);
        assert_eq!(text, " rust foo");

        // Paste replaces selected text
        cur = TextCursor::select_all(&text);
        let copied = copy_selection(&text, cur).unwrap();
        assert_eq!(copied, " rust foo");
        insert_paste(&mut text, &mut cur, "line1\nline2", false);
        assert_eq!(text, "line1 line2");
        assert_eq!(cur, TextCursor::collapsed(11));

        // Cut removes selection
        cur = TextCursor { anchor: 0, head: 5 };
        assert_eq!(cut_selection(&mut text, &mut cur).as_deref(), Some("line1"));
        assert_eq!(text, " line2");
    }

    #[test]
    fn multiline_enter_and_home_end() {
        let mut text = String::from("feat: title");
        let mut cur = TextCursor::end_of(&text);
        assert_eq!(apply_key(&mut text, &mut cur, "enter", None, false, false, true), TextEditOutcome::Changed);
        apply_key(&mut text, &mut cur, "b", Some("body"), false, false, true);
        assert_eq!(text, "feat: title\nbody");
        apply_key(&mut text, &mut cur, "home", None, false, false, true);
        assert_eq!(cur, TextCursor::collapsed(12));
        apply_key(&mut text, &mut cur, "end", None, false, false, true);
        assert_eq!(cur, TextCursor::collapsed(16));
    }
}
