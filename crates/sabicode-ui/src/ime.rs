//! GPUI `EntityInputHandler` implementation for `SabiWorkbench`:
//! - Native OS IME composition (`WM_IME_COMPOSITION` on Windows, `NSTextInputClient` on macOS, Wayland/X11 IME)
//! - Dead keys (`´`+`a` -> `á`, `` ` ``+`e` -> `è`, `~`+`n` -> `ñ`, `^`, `¨`)
//! - AltGr symbols on international keyboard layouts (`@`, `{`, `}`, `[`, `]`, `\`, `€`)
//! - Pre-edit underlined marked text in the code editor and non-editor `TextInput` fields
//! - Accurate caret screen bounds (`bounds_for_range`) so the OS IME candidate popup sits at the caret.

use std::ops::Range;

use gpui::{Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size};
use sabicode_buffer::TextEdit;
use sabicode_editor::Cursor;

use crate::{InputFocus, SabiWorkbench, text_input};

/// Tracks an active IME / dead-key composition range (in char indices) for the focused input.
#[derive(Debug, Default, Clone)]
pub(crate) struct ImeState {
    pub focus: Option<InputFocus>,
    pub marked_chars: Option<Range<usize>>,
}

fn char_to_utf16_in_str(s: &str, char_idx: usize) -> usize {
    s.chars().take(char_idx).map(char::len_utf16).sum()
}

fn utf16_to_char_in_str(s: &str, utf16_idx: usize) -> usize {
    let mut cu = 0usize;
    for (i, ch) in s.chars().enumerate() {
        if cu >= utf16_idx {
            return i;
        }
        cu += ch.len_utf16();
    }
    s.chars().count()
}

fn char_to_byte_in_str(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(b, _)| b).unwrap_or(s.len())
}

impl SabiWorkbench {
    /// Clears any active IME composition range (e.g., when switching focus or closing a widget).
    pub(crate) fn clear_ime_mark(&mut self) {
        self.ime.marked_chars = None;
        self.ime.focus = None;
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            tab.ime_marked_range = None;
        }
    }

    fn ime_target_focus(&self) -> InputFocus {
        if self.quick_input_open {
            InputFocus::QuickInput
        } else {
            self.input_focus
        }
    }

    /// Commits regular or IME-resolved text into the active Editor, TextInput, or Terminal.
    fn ime_commit_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() || self.menubar.is_open() {
            return;
        }
        // Reject raw control characters (Enter/Backspace/Tab/Escape are handled in key_down).
        if text.chars().all(|c| c.is_control()) {
            return;
        }
        if self.keybindings_ui.active && self.keybindings_ui.recording.is_some() {
            return;
        }
        let target = self.ime_target_focus();

        if target == InputFocus::Terminal {
            self.terminal_service.ensure_terminal(&self.workspace_root);
            if let Some(s) = self.terminal_service.active_session_mut() {
                s.write(text.as_bytes());
            }
            cx.notify();
            return;
        }

        if target == InputFocus::Explorer {
            return;
        }

        if target == InputFocus::Editor {
            // If Settings or Keyboard Shortcuts covers Group 0, route typing into its search box.
            if self.settings_ui.active && self.focused_group == 0 && !self.quick_input_open {
                self.input_focus = InputFocus::SettingsSearch;
                self.ime_commit_into_text_input(InputFocus::SettingsSearch, text, cx);
                return;
            }
            if self.keybindings_ui.active && self.focused_group == 0 && !self.quick_input_open {
                self.input_focus = InputFocus::KeybindingsSearch;
                self.ime_commit_into_text_input(InputFocus::KeybindingsSearch, text, cx);
                return;
            }
            if self.active_tab().is_some_and(|t| t.webview.is_some() || t.special.is_some() || t.diff.as_ref().is_some_and(|d| d.modified_readonly)) {
                return;
            }
            let marked = self.ime.marked_chars.take();
            self.ime.focus = None;

            if let Some(mark_range) = marked {
                if let Some(tab) = self.active_tab_mut() {
                    tab.ime_marked_range = None;
                    let max = tab.buffer.len_chars();
                    let r = mark_range.start.min(max)..mark_range.end.min(max);
                    let caret = r.start + text.chars().count();
                    tab.buffer.apply_edits_with_undo(
                        vec![TextEdit {
                            range: r,
                            new_text: text.to_string(),
                        }],
                        true,
                    );
                    tab.cursors = vec![Cursor::new(caret.min(tab.buffer.len_chars()))];
                    tab.ensure_primary_cursor_visible();
                }
                self.after_editor_typed(text);
            } else {
                // Linked editing (HTML tag mirroring), else normal editor typing (auto-close/surround/overtype).
                if !self.extra_linked_edit("", Some(text)) {
                    let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4) as usize;
                    let insert_spaces = self.config.get_bool("editor.insertSpaces").unwrap_or(true);
                    if let Some(tab) = self.active_tab_mut() {
                        tab.tab_size = tab_size.max(1);
                        tab.insert_spaces = insert_spaces;
                        tab.type_text(text);
                    }
                    self.after_editor_typed(text);
                }
            }
            self.lang.menu_open = false;
            self.lang_after_input(Some(text));
            self.lsp_sync_all();
            cx.notify();
            return;
        }

        // All 14 non-editor TextInput fields.
        self.ime_commit_into_text_input(target, text, cx);
    }

    fn ime_commit_into_text_input(&mut self, focus: InputFocus, text: &str, cx: &mut Context<Self>) {
        let marked = if self.ime.focus == Some(focus) { self.ime.marked_chars.take() } else { None };
        self.ime.focus = None;

        if focus == InputFocus::QuickInput && std::mem::take(&mut self.quick_input_select_all) {
            self.input_cursors.select_all(InputFocus::QuickInput, &self.quick_input_query);
        }
        if focus == InputFocus::ExplorerInput
            && let Some(edit) = self.explorer.edit.as_mut()
            && let Some(r) = edit.selection.take()
        {
            let start_c = edit.text[..r.start.min(edit.text.len())].chars().count();
            let end_c = edit.text[..r.end.min(edit.text.len())].chars().count();
            self.input_cursors.set(InputFocus::ExplorerInput, text_input::TextCursor { anchor: start_c, head: end_c });
        }

        let multiline = focus == InputFocus::ScmCommitMessage;
        let Some(snap) = self.ime_text_ref(focus).map(str::to_owned) else { return };
        let mut cur = if let Some(m) = marked {
            text_input::TextCursor { anchor: m.start, head: m.end }
        } else {
            self.input_cursors.get(focus, &snap)
        };
        let Some(buf) = self.ime_text_mut(focus) else { return };
        let outcome = text_input::apply_key(buf, &mut cur, "", Some(text), false, false, multiline);
        self.input_cursors.set(focus, cur);
        if outcome == text_input::TextEditOutcome::Changed {
            self.ime_after_input_changed(focus, cx);
        }
        cx.notify();
    }

    fn ime_text_ref(&self, focus: InputFocus) -> Option<&str> {
        match focus {
            InputFocus::QuickInput => Some(self.quick_input_query.as_str()),
            InputFocus::SearchQuery => Some(self.search_pattern.pattern.as_str()),
            InputFocus::SearchReplace => Some(self.search_replace_text.as_str()),
            InputFocus::SearchInclude => Some(self.search_include.as_str()),
            InputFocus::SearchExclude => Some(self.search_exclude.as_str()),
            InputFocus::EditorFind => self.active_tab().map(|t| t.find_query.as_str()),
            InputFocus::EditorReplace => self.active_tab().map(|t| t.replace_text.as_str()),
            InputFocus::ScmCommitMessage => Some(self.git_commit_message.as_str()),
            InputFocus::ExtensionsSearch => Some(self.ext.query.as_str()),
            InputFocus::DebugConsole => Some(self.dbg.console_input.as_str()),
            InputFocus::DebugWatch => Some(self.dbg.watch_input.as_str()),
            InputFocus::ExplorerInput => self.explorer.edit.as_ref().map(|e| e.text.as_str()),
            InputFocus::SettingsSearch => Some(self.settings_ui.query.as_str()),
            InputFocus::SettingsValue => self.settings_ui.editing.as_ref().map(|(_, t)| t.as_str()),
            InputFocus::TerminalFind => Some(self.terminal_find_query.as_str()),
            InputFocus::KeybindingsSearch => Some(self.keybindings_ui.query.as_str()),
            InputFocus::KeybindingsWhen => self.keybindings_ui.editing_when.as_ref().map(|e| e.text.as_str()),
            InputFocus::PortForwardInput => Some(self.remote.port_input.as_str()),
            InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer => None,
        }
    }

    fn ime_text_mut(&mut self, focus: InputFocus) -> Option<&mut String> {
        match focus {
            InputFocus::QuickInput => Some(&mut self.quick_input_query),
            InputFocus::SearchQuery => Some(&mut self.search_pattern.pattern),
            InputFocus::SearchReplace => Some(&mut self.search_replace_text),
            InputFocus::SearchInclude => Some(&mut self.search_include),
            InputFocus::SearchExclude => Some(&mut self.search_exclude),
            InputFocus::EditorFind => self.active_tab_mut().map(|t| &mut t.find_query),
            InputFocus::EditorReplace => self.active_tab_mut().map(|t| &mut t.replace_text),
            InputFocus::ScmCommitMessage => Some(&mut self.git_commit_message),
            InputFocus::ExtensionsSearch => Some(&mut self.ext.query),
            InputFocus::DebugConsole => Some(&mut self.dbg.console_input),
            InputFocus::DebugWatch => Some(&mut self.dbg.watch_input),
            InputFocus::ExplorerInput => self.explorer.edit.as_mut().map(|e| &mut e.text),
            InputFocus::SettingsSearch => Some(&mut self.settings_ui.query),
            InputFocus::SettingsValue => self.settings_ui.editing.as_mut().map(|(_, t)| t),
            InputFocus::TerminalFind => Some(&mut self.terminal_find_query),
            InputFocus::KeybindingsSearch => Some(&mut self.keybindings_ui.query),
            InputFocus::KeybindingsWhen => self.keybindings_ui.editing_when.as_mut().map(|e| &mut e.text),
            InputFocus::PortForwardInput => Some(&mut self.remote.port_input),
            InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer => None,
        }
    }

    fn ime_after_input_changed(&mut self, focus: InputFocus, cx: &mut Context<Self>) {
        match focus {
            InputFocus::QuickInput => self.quick_input_selected_idx = 0,
            InputFocus::SearchQuery | InputFocus::SearchInclude | InputFocus::SearchExclude => {
                self.run_workspace_search(cx);
            }
            InputFocus::EditorFind => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.find_select_nearest();
                }
            }
            InputFocus::ExtensionsSearch => self.ext_search(true, cx),
            InputFocus::ExplorerInput => {
                if let Some(e) = self.explorer.edit.as_mut() {
                    e.error = None;
                }
            }
            InputFocus::SettingsSearch => self.settings_ui.scroll.scroll_to_item(0),
            InputFocus::TerminalFind => self.refresh_terminal_find(true),
            InputFocus::KeybindingsSearch => {
                self.keybindings_ui.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            }
            _ => {}
        }
    }
}

impl EntityInputHandler for SabiWorkbench {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let target = self.ime_target_focus();
        if target == InputFocus::Editor {
            let tab = self.active_tab().filter(|t| t.webview.is_none())?;
            let rope = tab.buffer.rope();
            let total_cu = rope.len_utf16_cu();
            let s = range_utf16.start.min(total_cu);
            let e = range_utf16.end.min(total_cu).max(s);
            let sc = rope.utf16_cu_to_char(s);
            let ec = rope.utf16_cu_to_char(e);
            adjusted_range.replace(rope.char_to_utf16_cu(sc)..rope.char_to_utf16_cu(ec));
            return Some(rope.slice(sc..ec).to_string());
        }
        let s = self.ime_text_ref(target)?;
        let sc = utf16_to_char_in_str(s, range_utf16.start);
        let ec = utf16_to_char_in_str(s, range_utf16.end).max(sc);
        adjusted_range.replace(char_to_utf16_in_str(s, sc)..char_to_utf16_in_str(s, ec));
        Some(s[char_to_byte_in_str(s, sc)..char_to_byte_in_str(s, ec)].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let target = self.ime_target_focus();
        if target == InputFocus::Editor {
            let tab = self.active_tab().filter(|t| t.webview.is_none())?;
            let rope = tab.buffer.rope();
            let c = tab.primary_cursor();
            let len = rope.len_chars();
            let r = c.selection_range();
            let s = rope.char_to_utf16_cu(r.start.min(len));
            let e = rope.char_to_utf16_cu(r.end.min(len));
            return Some(UTF16Selection {
                range: s..e,
                reversed: c.head < c.anchor,
            });
        }
        if let Some(s) = self.ime_text_ref(target) {
            let cur = self.input_cursors.get(target, s);
            let r = cur.range(s.chars().count());
            return Some(UTF16Selection {
                range: char_to_utf16_in_str(s, r.start)..char_to_utf16_in_str(s, r.end),
                reversed: cur.head < cur.anchor,
            });
        }
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        let mark = self.ime.marked_chars.as_ref()?;
        let target = self.ime_target_focus();
        if self.ime.focus != Some(target) {
            return None;
        }
        if target == InputFocus::Editor {
            let tab = self.active_tab()?;
            let rope = tab.buffer.rope();
            let len = rope.len_chars();
            return Some(rope.char_to_utf16_cu(mark.start.min(len))..rope.char_to_utf16_cu(mark.end.min(len)));
        }
        let s = self.ime_text_ref(target)?;
        Some(char_to_utf16_in_str(s, mark.start)..char_to_utf16_in_str(s, mark.end))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.clear_ime_mark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.ime_target_focus();
        // If OS passed an explicit UTF-16 replacement range (e.g., macOS/Windows IME correction), map it first.
        if let Some(r16) = range_utf16 {
            if target == InputFocus::Editor
                && let Some(tab) = self.active_tab()
                && tab.webview.is_none()
            {
                let rope = tab.buffer.rope();
                let max = rope.len_utf16_cu();
                let sc = rope.utf16_cu_to_char(r16.start.min(max));
                let ec = rope.utf16_cu_to_char(r16.end.min(max).max(r16.start.min(max)));
                self.ime.marked_chars = Some(sc..ec);
                self.ime.focus = Some(InputFocus::Editor);
            } else if let Some(s) = self.ime_text_ref(target) {
                let sc = utf16_to_char_in_str(s, r16.start);
                let ec = utf16_to_char_in_str(s, r16.end).max(sc);
                self.ime.marked_chars = Some(sc..ec);
                self.ime.focus = Some(target);
            }
        }

        // Empty text with an active composition cancels the composition (e.g. Escape during Japanese IME).
        if text.is_empty() && self.ime.marked_chars.is_some() {
            if let Some(m) = self.ime.marked_chars.take() {
                self.ime.focus = None;
                if target == InputFocus::Editor {
                    if let Some(tab) = self.active_tab_mut() {
                        tab.ime_marked_range = None;
                        let max = tab.buffer.len_chars();
                        let r = m.start.min(max)..m.end.min(max);
                        tab.buffer.apply_edits(vec![TextEdit { range: r.clone(), new_text: String::new() }]);
                        tab.cursors = vec![Cursor::new(r.start.min(tab.buffer.len_chars()))];
                    }
                } else if let Some(buf) = self.ime_text_mut(target) {
                    let sb = char_to_byte_in_str(buf, m.start);
                    let eb = char_to_byte_in_str(buf, m.end);
                    buf.replace_range(sb..eb, "");
                    self.input_cursors.set(target, text_input::TextCursor::collapsed(m.start));
                    self.ime_after_input_changed(target, cx);
                }
                cx.notify();
            }
            return;
        }

        self.ime_commit_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menubar.is_open() || (self.keybindings_ui.active && self.keybindings_ui.recording.is_some()) {
            return;
        }
        let target = self.ime_target_focus();
        if matches!(target, InputFocus::Terminal | InputFocus::Explorer) {
            return;
        }
        let new_chars = new_text.chars().count();

        if target == InputFocus::Editor {
            if self.settings_ui.active && self.focused_group == 0 && !self.quick_input_open {
                self.input_focus = InputFocus::SettingsSearch;
                self.replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range_utf16, _window, cx);
                return;
            }
            let prev_marked = self
                .ime
                .marked_chars
                .clone()
                .filter(|_| self.ime.focus == Some(InputFocus::Editor));
            let merge = prev_marked.is_some();
            let Some(tab) = self.active_tab_mut() else { return };
            if tab.webview.is_some() || tab.special.is_some() || tab.diff.as_ref().is_some_and(|d| d.modified_readonly) {
                return;
            }
            let rope = tab.buffer.rope();
            let max_c = rope.len_chars();
            let replace_range = if let Some(r16) = range_utf16 {
                let max_u16 = rope.len_utf16_cu();
                let sc = rope.utf16_cu_to_char(r16.start.min(max_u16));
                let ec = rope.utf16_cu_to_char(r16.end.min(max_u16).max(r16.start.min(max_u16)));
                sc..ec
            } else if let Some(m) = prev_marked {
                m.start.min(max_c)..m.end.min(max_c)
            } else {
                let r = tab.primary_cursor().selection_range();
                r.start.min(max_c)..r.end.min(max_c)
            };

            let start = replace_range.start;
            tab.buffer.apply_edits_with_undo(
                vec![TextEdit {
                    range: replace_range,
                    new_text: new_text.to_string(),
                }],
                merge,
            );
            let marked = if new_chars > 0 { Some(start..start + new_chars) } else { None };
            tab.ime_marked_range = marked.clone();

            let caret = if let Some(sel16) = new_selected_range_utf16 {
                start + utf16_to_char_in_str(new_text, sel16.end)
            } else {
                start + new_chars
            };
            tab.cursors = vec![Cursor::new(caret.min(tab.buffer.len_chars()))];
            tab.ensure_primary_cursor_visible();
            self.ime.marked_chars = marked;
            self.ime.focus = self.ime.marked_chars.as_ref().map(|_| InputFocus::Editor);
            cx.notify();
            return;
        }

        // Non-editor TextInput composition (pre-edit text in Search, Quick Open, Find, SCM, etc.)
        let Some(snap) = self.ime_text_ref(target).map(str::to_owned) else { return };
        let len_c = snap.chars().count();
        let replace_range = if let Some(r16) = range_utf16 {
            let sc = utf16_to_char_in_str(&snap, r16.start);
            let ec = utf16_to_char_in_str(&snap, r16.end).max(sc);
            sc..ec
        } else if let Some(m) = self.ime.marked_chars.clone().filter(|_| self.ime.focus == Some(target)) {
            m.start.min(len_c)..m.end.min(len_c)
        } else {
            self.input_cursors.get(target, &snap).range(len_c)
        };
        let start = replace_range.start;
        if let Some(buf) = self.ime_text_mut(target) {
            let sb = char_to_byte_in_str(buf, replace_range.start);
            let eb = char_to_byte_in_str(buf, replace_range.end);
            buf.replace_range(sb..eb, new_text);
            let marked = if new_chars > 0 { Some(start..start + new_chars) } else { None };
            self.ime.marked_chars = marked.clone();
            self.ime.focus = marked.as_ref().map(|_| target);
            let caret = if let Some(sel16) = new_selected_range_utf16 {
                start + utf16_to_char_in_str(new_text, sel16.end)
            } else {
                start + new_chars
            };
            self.input_cursors.set(target, text_input::TextCursor::collapsed(caret));
            self.ime_after_input_changed(target, cx);
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let target = self.ime_target_focus();
        // Position the OS IME candidate popup directly below the active caret.
        if target == InputFocus::Editor
            && let Some(tab) = self.active_tab()
            && tab.webview.is_none()
        {
            let eb = self.group_bounds_slot(self.focused_group).get();
            if f32::from(eb.size.width) > 0.0 {
                let (line, _row, vcol) = tab.row_of_char(tab.primary_cursor().head);
                if let Some(diff) = tab.diff.as_ref() {
                    let model = diff.model(&tab.buffer);
                    let row_idx = if diff.inline_mode {
                        model.inline_rows.iter().position(|r| r.mod_line == Some(line)).unwrap_or(diff.scroll_row)
                    } else {
                        model.rows.iter().position(|r| r.mod_line == Some(line)).unwrap_or(diff.scroll_row)
                    };
                    let rel_row = row_idx.saturating_sub(diff.scroll_row) as f32;
                    let base_x = if diff.inline_mode {
                        f32::from(eb.origin.x) + 88.0
                    } else {
                        f32::from(eb.origin.x) + f32::from(eb.size.width) * 0.5 + 42.0
                    };
                    let x = base_x + vcol as f32 * self.metrics.char_width;
                    let y = f32::from(eb.origin.y) + rel_row * self.metrics.line_height;
                    return Some(Bounds::new(point(px(x.max(0.0)), px(y.max(0.0))), size(px(2.0), px(self.metrics.line_height))));
                }
                let sticky_rows = if self.config.get_bool("editor.stickyScroll.enabled").unwrap_or(true) {
                    tab.sticky_scroll_lines(&self.theme, 5, None).len()
                } else {
                    0
                };
                let (rel_row, caret_vcol) = tab
                    .visible_row_offset_of(tab.primary_cursor().head)
                    .unwrap_or_else(|| (line.saturating_sub(tab.scroll_top_line), vcol));
                let x = f32::from(eb.origin.x) + self.metrics.gutter_width + caret_vcol as f32 * self.metrics.char_width - tab.scroll_left.get();
                let y = f32::from(eb.origin.y) + (sticky_rows + rel_row) as f32 * self.metrics.line_height;
                return Some(Bounds::new(point(px(x.max(0.0)), px(y.max(0.0))), size(px(2.0), px(self.metrics.line_height))));
            }
        }
        if target == InputFocus::QuickInput {
            let x = (self.viewport_width - 600.0).max(0.0) / 2.0 + 24.0;
            return Some(Bounds::new(point(px(x), px(72.0)), size(px(2.0), px(22.0))));
        }
        Some(Bounds::new(element_bounds.origin + point(px(120.0), px(90.0)), size(px(2.0), px(22.0))))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{char_to_byte_in_str, char_to_utf16_in_str, utf16_to_char_in_str};

    #[test]
    fn utf16_and_byte_conversions_handle_unicode_and_surrogates() {
        // 'a' (1 u16), 'á' (1 u16), '日' (1 u16), '🦀' (2 u16 surrogate pair), '!' (1 u16)
        let s = "aá日🦀!";
        assert_eq!(char_to_utf16_in_str(s, 0), 0);
        assert_eq!(char_to_utf16_in_str(s, 3), 3);
        assert_eq!(char_to_utf16_in_str(s, 4), 5);
        assert_eq!(char_to_utf16_in_str(s, 5), 6);

        assert_eq!(utf16_to_char_in_str(s, 0), 0);
        assert_eq!(utf16_to_char_in_str(s, 3), 3);
        assert_eq!(utf16_to_char_in_str(s, 5), 4);
        assert_eq!(utf16_to_char_in_str(s, 6), 5);
        assert_eq!(utf16_to_char_in_str(s, 99), 5);

        let sb = char_to_byte_in_str(s, 1);
        let eb = char_to_byte_in_str(s, 4);
        assert_eq!(&s[sb..eb], "á日🦀");
    }
}
