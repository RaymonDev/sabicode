//! Mouse in the code editor (`reference/vscode/src/vs/editor/browser/controller/mouseHandler.ts`):
//! click places the caret, Shift+click extends the selection, drag selects, double-click selects a word,
//! triple-click selects the line. Columns are hit-tested against the monospace grid with tabs expanded; with
//! word wrap on, against the row of the line that was clicked.

use super::*;
use sabicode_editor::{Cursor, char_column_at_visual_with_inlays};

impl SabiWorkbench {
    /// Window-x where the code text of editor group `group_idx` starts.
    fn editor_code_left(&self, group_idx: usize, window: &Window) -> f32 {
        let mut left = 1.0 + vscode_layout::ACTIVITY_BAR_WIDTH_PX;
        if self.sidebar_visible {
            left += vscode_layout::DEFAULT_SIDEBAR_WIDTH_PX + 1.0;
        }
        if group_idx == 1 {
            let editor_w = f32::from(window.viewport_size().width) - left;
            left += editor_w / 2.0 + 1.0;
        }
        left + self.metrics.gutter_width
    }

    /// Width of the text area of group `group_idx` (between the gutter and the minimap).
    pub(crate) fn editor_text_width(&self) -> f32 {
        let mut area = self.viewport_width - 2.0 - vscode_layout::ACTIVITY_BAR_WIDTH_PX;
        if self.sidebar_visible {
            area -= vscode_layout::DEFAULT_SIDEBAR_WIDTH_PX + 1.0;
        }
        if self.split_editor_active {
            area = area / 2.0 - 1.0;
        }
        (area - self.metrics.gutter_width - vscode_layout::MINIMAP_WIDTH_PX).max(self.metrics.char_width * 10.0)
    }

    /// Char index under the mouse on row `row` of line `line_idx` of the focused group's active editor.
    fn editor_hit_test(&mut self, group_idx: usize, (line_idx, row): (usize, usize), x: f32, window: &Window) -> Option<usize> {
        let left = self.editor_code_left(group_idx, window);
        let cw = self.metrics.char_width;
        let tab = self.active_tab()?;
        if tab.wrap.is_some() {
            return Some(tab.char_at_row_x(line_idx, row, (x - left + tab.scroll_left.get()) / cw));
        }
        let rope = tab.buffer.rope();
        let line_idx = line_idx.min(rope.len_lines().saturating_sub(1));
        let line = rope.line(line_idx).to_string();
        let line = line.trim_end_matches(['\r', '\n']);
        let vcol = ((x - left + tab.scroll_left.get()) / cw).max(0.0);
        let inlays = self.lang_inlay_cells(tab, line_idx);
        let col = char_column_at_visual_with_inlays(line, vcol, tab.tab_size, &inlays);
        Some(rope.line_to_char(line_idx) + col)
    }

    pub(crate) fn editor_mouse_down(
        &mut self,
        group_idx: usize,
        line_idx: (usize, usize),
        ev: &gpui::MouseDownEvent,
        window: &Window,
    ) {
        self.focused_group = group_idx;
        self.input_focus = InputFocus::Editor;
        self.suggest_open = false;
        self.hover_info = None;
        self.lang.menu_open = false;
        let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window) else {
            return;
        };
        let clicks = ev.click_count;
        let Some(tab) = self.active_tab_mut() else { return };
        tab.break_undo_group();
        let rope = tab.buffer.rope();
        if clicks >= 3 {
            // Triple click: the whole line, including its line break.
            let line = rope.char_to_line(pos);
            let start = rope.line_to_char(line);
            let end = if line + 1 < rope.len_lines() { rope.line_to_char(line + 1) } else { rope.len_chars() };
            tab.cursors = vec![Cursor { anchor: start, head: end }];
        } else if clicks == 2 {
            // Double click: the word under the mouse (`getWordAtPosition`).
            let is_word = |c: char| c.is_alphanumeric() || c == '_';
            let line = rope.char_to_line(pos);
            let (ls, le) = (rope.line_to_char(line), rope.line_to_char(line) + tab.buffer.line_content_len_chars(line));
            let mut s = pos;
            while s > ls && is_word(rope.char(s - 1)) {
                s -= 1;
            }
            let mut e = pos;
            while e < le && is_word(rope.char(e)) {
                e += 1;
            }
            tab.cursors = vec![Cursor { anchor: s, head: e }];
        } else if ev.modifiers.shift {
            let anchor = tab.primary_cursor().anchor;
            tab.cursors = vec![Cursor { anchor, head: pos }];
        } else if ev.modifiers.alt {
            // Alt+click adds a cursor (`editor.multiCursorModifier: alt`).
            tab.cursors.push(Cursor::new(pos));
        } else {
            tab.cursors = vec![Cursor::new(pos)];
        }
        self.editor_dragging = clicks == 1 && !ev.modifiers.alt;
    }

    /// Right click: the caret moves to the click unless it is inside a selection (`editor.contextmenu`),
    /// then the editor's context menu opens.
    pub(crate) fn editor_context_menu(&mut self, group_idx: usize, line_idx: (usize, usize), ev: &gpui::MouseDownEvent, window: &Window) {
        self.focused_group = group_idx;
        self.input_focus = InputFocus::Editor;
        self.suggest_open = false;
        self.hover_info = None;
        self.lang.menu_open = false;
        if let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window)
            && let Some(tab) = self.active_tab_mut()
            && !tab.cursors.iter().any(|c| c.selection_range().contains(&pos) || c.head == pos)
        {
            tab.break_undo_group();
            tab.cursors = vec![Cursor::new(pos)];
        }
        self.open_context_menu(crate::menubar::ContextMenuKind::Editor, ev.position);
    }

    pub(crate) fn editor_mouse_drag(&mut self, group_idx: usize, line_idx: (usize, usize), ev: &gpui::MouseMoveEvent, window: &Window) -> bool {
        if !self.editor_dragging || ev.pressed_button != Some(MouseButton::Left) {
            self.editor_dragging = false;
            return false;
        }
        let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window) else {
            return false;
        };
        let Some(tab) = self.active_tab_mut() else { return false };
        let anchor = tab.primary_cursor().anchor;
        if tab.primary_cursor().head == pos {
            return false;
        }
        tab.cursors = vec![Cursor { anchor, head: pos }];
        true
    }
}
