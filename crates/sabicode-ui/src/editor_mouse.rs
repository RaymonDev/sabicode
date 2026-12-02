//! Mouse in the code editor (`reference/vscode/src/vs/editor/browser/controller/mouseHandler.ts`):
//! - click places the caret, Shift+click extends the selection, Alt+click adds/toggles a cursor
//! - double-click selects a word + word-drag extends word-by-word
//! - triple-click selects the line + line-drag extends line-by-line
//! - Ctrl+Click (Cmd+Click on macOS) opens `http://`/`https://` URLs or runs Go to Definition
//! - 300ms mouse-pause dwell triggers hover over the hovered symbol (dismisses on mouse move away)
//! - hit-testing uses real GPUI measured bounds (falling back to layout widths before first paint)

use std::ops::Range;
use std::time::{Duration, Instant};

use super::*;
use sabicode_editor::{Cursor, char_column_at_visual_with_inlays};

pub(crate) const VSCROLLBAR_WIDTH_PX: f32 = 10.0;
const HOVER_DWELL_MS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DragMode {
    Char,
    Word,
    Line,
    /// `Shift+Alt+Drag` column/box selection anchored at `(line, visual_col)`.
    Column { anchor_line: usize, anchor_vcol: usize },
}

#[derive(Debug, Clone)]
pub(crate) struct EditorDrag {
    pub group: usize,
    pub mode: DragMode,
    pub anchor_range: Range<usize>,
}

/// Mouse hover dwell state (`hoverOperation.ts`): triggers hover after 300ms of stillness.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HoverDwell {
    pub group: usize,
    pub line: usize,
    pub col_char: usize,
    pub col_utf16: usize,
    pub moved_at: Instant,
    pub triggered: bool,
}

/// Detects an `http://` or `https://` URL containing char column `col` in `line`.
pub(crate) fn url_at_column(line: &str, col: usize) -> Option<(String, Range<usize>)> {
    let chars: Vec<char> = line.chars().collect();
    if col >= chars.len() {
        return None;
    }
    let mut byte_idx = 0usize;
    let mut char_idx = 0usize;
    while byte_idx < line.len() {
        let rest = &line[byte_idx..];
        let found = rest
            .find("https://")
            .into_iter()
            .chain(rest.find("http://"))
            .min();
        let Some(rel) = found else { break };
        char_idx += rest[..rel].chars().count();
        byte_idx += rel;
        let url_start_char = char_idx;
        let mut url_end_char = url_start_char;
        let mut paren_depth = 0i32;
        while url_end_char < chars.len() {
            let c = chars[url_end_char];
            if c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '[' | ']' | '{' | '}') {
                break;
            }
            if c == '(' {
                paren_depth += 1;
            } else if c == ')' {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
            }
            url_end_char += 1;
        }
        // Trim trailing sentence punctuation (`foo.`, `foo,`, `foo;`, `foo:`).
        while url_end_char > url_start_char
            && matches!(chars[url_end_char - 1], '.' | ',' | ';' | ':' | '!' | '?')
        {
            url_end_char -= 1;
        }
        if col >= url_start_char && col < url_end_char {
            let url: String = chars[url_start_char..url_end_char].iter().collect();
            if url.len() > "http://".len() {
                return Some((url, url_start_char..url_end_char));
            }
        }
        let step = (url_end_char - url_start_char).max(1);
        let step_bytes: usize = chars[url_start_char..url_start_char + step]
            .iter()
            .map(|c| c.len_utf8())
            .sum();
        char_idx += step;
        byte_idx += step_bytes;
    }
    None
}

impl SabiWorkbench {
    pub(crate) fn minimap_enabled(&self) -> bool {
        self.config.get_bool("editor.minimap.enabled").unwrap_or(true)
    }

    /// Effective minimap width in pixels (0 when `editor.minimap.enabled` is false).
    pub(crate) fn minimap_width(&self) -> f32 {
        if self.minimap_enabled() { vscode_layout::MINIMAP_WIDTH_PX } else { 0.0 }
    }

    /// Window-x where the code text of editor group `group_idx` starts (uses measured GPUI bounds when painted).
    fn editor_code_left(&self, group_idx: usize, window: &Window) -> f32 {
        if let Some(cell) = self.editor_bounds.get(group_idx) {
            let b = cell.get();
            if f32::from(b.size.width) > 0.0 {
                return f32::from(b.origin.x) + self.metrics.gutter_width;
            }
        }
        let mut left = 1.0 + self.metrics.ui(vscode_layout::ACTIVITY_BAR_WIDTH_PX);
        if self.sidebar_visible {
            left += self.sidebar_width + 1.0;
        }
        if group_idx == 1 {
            let editor_w = f32::from(window.viewport_size().width) - left;
            left += editor_w * self.split_ratio + 1.0;
        }
        left + self.metrics.gutter_width
    }

    /// Width of the code text area of `group_idx` (between the gutter and the minimap + vertical scrollbar).
    pub(crate) fn editor_text_width_for(&self, group_idx: usize) -> f32 {
        let right_chrome = self.minimap_width() + VSCROLLBAR_WIDTH_PX;
        if let Some(cell) = self.editor_bounds.get(group_idx) {
            let b = cell.get();
            let w = f32::from(b.size.width);
            if w > 0.0 {
                return (w - self.metrics.gutter_width - right_chrome).max(self.metrics.char_width * 10.0);
            }
        }
        let mut area = self.viewport_width - 2.0 - self.metrics.ui(vscode_layout::ACTIVITY_BAR_WIDTH_PX);
        if self.sidebar_visible {
            area -= self.sidebar_width + 1.0;
        }
        if self.split_editor_active {
            let frac = if group_idx == 0 { self.split_ratio } else { 1.0 - self.split_ratio };
            area = area * frac - 2.0;
        }
        (area - self.metrics.gutter_width - right_chrome).max(self.metrics.char_width * 10.0)
    }

    /// Width of the focused group's text area (for word wrap).
    pub(crate) fn editor_text_width(&self) -> f32 {
        self.editor_text_width_for(self.focused_group.min(1))
    }

    fn tab_for_group(&self, group_idx: usize) -> Option<&EditorTab> {
        if group_idx == 1 && self.split_editor_active {
            self.split_tabs.get(self.active_split_tab_idx)
        } else {
            self.tabs.get(self.active_tab_idx)
        }
    }

    /// Char index under the mouse on row `row` of line `line_idx` of `group_idx`'s active editor.
    fn editor_hit_test(&self, group_idx: usize, (line_idx, row): (usize, usize), x: f32, window: &Window) -> Option<usize> {
        let left = self.editor_code_left(group_idx, window);
        let cw = self.metrics.char_width;
        let tab = self.tab_for_group(group_idx)?;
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

    fn line_range_at(tab: &EditorTab, pos: usize) -> Range<usize> {
        let rope = tab.buffer.rope();
        let line = rope.char_to_line(pos.min(rope.len_chars()));
        let start = rope.line_to_char(line);
        let end = if line + 1 < rope.len_lines() {
            rope.line_to_char(line + 1)
        } else {
            rope.len_chars()
        };
        start..end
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
        self.hover_anchor = None;
        self.hover_dwell = None;
        self.lang.menu_open = false;
        let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window) else {
            return;
        };
        let clicks = ev.click_count;
        let ctrl_click = (ev.modifiers.control || ev.modifiers.platform) && !ev.modifiers.alt && !ev.modifiers.shift && clicks == 1;

        if ctrl_click {
            // Check URL under cursor first; otherwise jump to symbol definition (F12).
            let url = self.active_tab().and_then(|tab| {
                let rope = tab.buffer.rope();
                let line = rope.char_to_line(pos.min(rope.len_chars()));
                let col = pos.saturating_sub(rope.line_to_char(line));
                let raw = rope.line(line).to_string();
                let trimmed = raw.trim_end_matches(['\r', '\n']);
                url_at_column(trimmed, col).map(|(u, _)| u)
            });
            if let Some(url) = url {
                crate::webview_view::open_external(&url);
                return;
            }
            if let Some(tab) = self.active_tab_mut() {
                tab.break_undo_group();
                tab.cursors = vec![Cursor::new(pos)];
            }
            self.trigger_go_to_definition();
            return;
        }

        let left_x = self.editor_code_left(group_idx, window);
        let cw = self.metrics.char_width;
        let Some(tab) = self.active_tab_mut() else { return };
        tab.break_undo_group();
        if ev.modifiers.shift && ev.modifiers.alt && clicks == 1 {
            // `Shift+Alt+Drag`: column/box multi-cursor selection.
            let vcol = ((f32::from(ev.position.x) - left_x + tab.scroll_left.get()) / cw).round().max(0.0) as usize;
            tab.set_column_selection(line_idx.0, vcol, line_idx.0, vcol);
            self.editor_drag = Some(EditorDrag {
                group: group_idx,
                mode: DragMode::Column { anchor_line: line_idx.0, anchor_vcol: vcol },
                anchor_range: pos..pos,
            });
            return;
        }
        if clicks >= 3 {
            // Triple click: select whole line and arm line-by-line drag.
            let r = Self::line_range_at(tab, pos);
            tab.cursors = vec![Cursor { anchor: r.start, head: r.end }];
            self.editor_drag = Some(EditorDrag {
                group: group_idx,
                mode: DragMode::Line,
                anchor_range: r,
            });
        } else if clicks == 2 {
            // Double click: select word (or separator/whitespace run) and arm word-by-word drag.
            let r = tab.double_click_range_at(pos);
            tab.cursors = vec![Cursor { anchor: r.start, head: r.end }];
            self.editor_drag = Some(EditorDrag {
                group: group_idx,
                mode: DragMode::Word,
                anchor_range: r,
            });
        } else if ev.modifiers.shift {
            let anchor = tab.primary_cursor().anchor;
            tab.cursors = vec![Cursor { anchor, head: pos }];
            self.editor_drag = Some(EditorDrag {
                group: group_idx,
                mode: DragMode::Char,
                anchor_range: anchor..anchor,
            });
        } else if ev.modifiers.alt {
            // Alt+click toggles a cursor at `pos` (`editor.multiCursorModifier: alt`).
            if let Some(i) = tab.cursors.iter().position(|c| c.head == pos && c.is_empty()) {
                if tab.cursors.len() > 1 {
                    tab.cursors.remove(i);
                }
            } else {
                tab.cursors.push(Cursor::new(pos));
            }
            self.editor_drag = None;
        } else {
            tab.cursors = vec![Cursor::new(pos)];
            self.editor_drag = Some(EditorDrag {
                group: group_idx,
                mode: DragMode::Char,
                anchor_range: pos..pos,
            });
        }
    }

    /// Right click: the caret moves to the click unless it is inside a selection (`editor.contextmenu`),
    /// then the editor's context menu opens.
    pub(crate) fn editor_context_menu(&mut self, group_idx: usize, line_idx: (usize, usize), ev: &gpui::MouseDownEvent, window: &Window) {
        self.focused_group = group_idx;
        self.input_focus = InputFocus::Editor;
        self.suggest_open = false;
        self.hover_info = None;
        self.hover_anchor = None;
        self.hover_dwell = None;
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
        let Some(drag) = self.editor_drag.clone() else {
            return false;
        };
        if drag.group != group_idx || ev.pressed_button != Some(MouseButton::Left) {
            if ev.pressed_button != Some(MouseButton::Left) {
                self.editor_drag = None;
            }
            return false;
        }
        if let DragMode::Column { anchor_line, anchor_vcol } = drag.mode {
            let left_x = self.editor_code_left(group_idx, window);
            let cw = self.metrics.char_width;
            let Some(tab) = self.active_tab_mut() else { return false };
            let vcol = ((f32::from(ev.position.x) - left_x + tab.scroll_left.get()) / cw).round().max(0.0) as usize;
            tab.set_column_selection(anchor_line, anchor_vcol, line_idx.0, vcol);
            return true;
        }
        let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window) else {
            return false;
        };
        let Some(tab) = self.active_tab_mut() else { return false };
        let new_cursor = match drag.mode {
            DragMode::Char => Cursor { anchor: drag.anchor_range.start, head: pos },
            DragMode::Column { .. } => unreachable!(),
            DragMode::Word => {
                let target = tab.double_click_range_at(pos);
                if target.start < drag.anchor_range.start {
                    Cursor { anchor: drag.anchor_range.end, head: target.start }
                } else {
                    Cursor { anchor: drag.anchor_range.start, head: target.end }
                }
            }
            DragMode::Line => {
                let target = Self::line_range_at(tab, pos);
                if target.start < drag.anchor_range.start {
                    Cursor { anchor: drag.anchor_range.end, head: target.start }
                } else {
                    Cursor { anchor: drag.anchor_range.start, head: target.end }
                }
            }
        };
        if tab.primary_cursor() == new_cursor {
            return false;
        }
        tab.cursors = vec![new_cursor];
        true
    }

    /// Tracks mouse hover over a code row for 300ms dwell hover (`hoverOperation.ts`).
    pub(crate) fn editor_mouse_hover_move(
        &mut self,
        group_idx: usize,
        line_idx: (usize, usize),
        ev: &gpui::MouseMoveEvent,
        window: &Window,
    ) -> bool {
        if ev.pressed_button.is_some()
            || self.editor_drag.is_some()
            || self.sash_drag.is_some()
            || self.quick_input_open
            || self.suggest_open
            || self.menubar.is_open()
        {
            self.hover_dwell = None;
            return false;
        }
        let Some(pos) = self.editor_hit_test(group_idx, line_idx, f32::from(ev.position.x), window) else {
            return false;
        };
        let Some(tab) = self.tab_for_group(group_idx) else { return false };
        let lsp_pos = tab.buffer.char_to_position(pos);
        let rope = tab.buffer.rope();
        let line_start = rope.line_to_char(lsp_pos.line);
        let col_char = pos.saturating_sub(line_start);
        let line_len = tab.buffer.line_content_len_chars(lsp_pos.line);
        // Hovering in empty space past the end of a line clears hover.
        if col_char >= line_len {
            self.hover_dwell = None;
            if self.hover_anchor.is_some() {
                self.hover_info = None;
                self.hover_anchor = None;
                return true;
            }
            return false;
        }
        if let Some(prev) = self.hover_dwell
            && prev.group == group_idx
            && prev.line == lsp_pos.line
            && prev.col_char == col_char
        {
            return false;
        }
        // Dismiss existing mouse-triggered hover if cursor moved to another line or away from the word.
        let mut dismissed = false;
        if let Some((hg, hl, hc)) = self.hover_anchor
            && (hg != group_idx || hl != lsp_pos.line || hc.abs_diff(col_char) > 6)
        {
            self.hover_info = None;
            self.hover_anchor = None;
            dismissed = true;
        }
        self.hover_dwell = Some(HoverDwell {
            group: group_idx,
            line: lsp_pos.line,
            col_char,
            col_utf16: lsp_pos.character_utf16,
            moved_at: Instant::now(),
            triggered: false,
        });
        dismissed
    }

    /// Fires hover when the mouse has dwelled on a token for >= 300ms. Returns true if UI should repaint.
    pub(crate) fn hover_dwell_tick(&mut self) -> bool {
        let Some(dwell) = self.hover_dwell else {
            return false;
        };
        if dwell.triggered
            || self.quick_input_open
            || self.suggest_open
            || self.menubar.is_open()
            || self.editor_drag.is_some()
        {
            return false;
        }
        if dwell.moved_at.elapsed() < Duration::from_millis(HOVER_DWELL_MS) {
            return false;
        }
        if let Some(d) = self.hover_dwell.as_mut() {
            d.triggered = true;
        }
        let Some(tab) = self.tab_for_group(dwell.group) else {
            return false;
        };
        if tab.webview.is_some() {
            return false;
        }
        let rope = tab.buffer.rope();
        let line_idx = dwell.line.min(rope.len_lines().saturating_sub(1));
        let line_start = rope.line_to_char(line_idx);
        let char_pos = (line_start + dwell.col_char).min(rope.len_chars());
        let word_range = tab.double_click_range_at(char_pos);
        let word = rope.slice(word_range).to_string();
        if word.trim().is_empty() || !word.chars().any(|c| c.is_alphanumeric() || c == '_') {
            return false;
        }
        let path = tab.file_path.clone();
        let lang = tab.language.id.clone();
        self.hover_anchor = Some((dwell.group, dwell.line, dwell.col_char));

        // 1. Real LSP hover at the hovered (line, col_utf16).
        if let Some(p) = path {
            self.lsp_sync_all();
            if let Some(client) = self.lsp.client_for(&lang) {
                self.pending_hover = Some(client.hover(&p, dwell.line, dwell.col_utf16, &word));
                return false;
            }
        }
        // 2. Heuristic fallback hover (instant).
        if let Some(info) = self.lsp_engine.compute_hover(&word) {
            self.hover_info = Some(info);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::url_at_column;

    #[test]
    fn detects_urls_and_strips_trailing_punctuation() {
        let line = "See https://example.com/docs(v1). And http://localhost:8080/api, ok!";
        let (u1, r1) = url_at_column(line, 10).expect("first url");
        assert_eq!(u1, "https://example.com/docs(v1)");
        assert_eq!(r1, 4..32);

        let (u2, _) = url_at_column(line, 42).expect("second url");
        assert_eq!(u2, "http://localhost:8080/api");

        assert!(url_at_column(line, 0).is_none());
        assert!(url_at_column(line, 35).is_none());
    }
}
