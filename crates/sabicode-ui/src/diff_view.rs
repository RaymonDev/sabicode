//! 2-Way Diff Editor UI (`reference/vscode/src/vs/editor/browser/widget/diffEditor/`):
//! - Side-by-side (synchronized scroll, left read-only original, right live-editable shared buffer)
//!   and unified inline mode toggle
//! - Intra-line word-level change highlights (`diffEditor.insertedTextBackground` / `removedTextBackground`)
//! - Hunk navigation (`Alt+F5` / `Shift+Alt+F5`), undoable Revert Hunk, git Stage Hunk, and Open File
//! - Opened from Source Control file clicks (Working Tree vs Index/HEAD, Staged Index vs HEAD),
//!   `File: Compare Active File with Saved`, and the external Disk Conflict banner.

use std::ops::Range;
use std::path::Path;

use gpui::{Context, MouseButton, ScrollWheelEvent, SharedString, div, prelude::*, px, rgba};
use sabicode_editor::{Cursor, DiffRowKind, DiffViewState, EditorTab, InlineRowKind};
use sabicode_git::{git_apply_patch_cached, git_show_head_file, git_show_index_file};
use sabicode_syntax::highlight_line;

use crate::palette::tca;
use crate::{InputFocus, MONO_FONT, SabiWorkbench, UI_FONT, codicon, codicons};

/// What every code line of one diff editor is drawn with.
struct CodeLineStyle<'a> {
    lang_id: &'a str,
    theme: &'a sabicode_theme::VsCodeTheme,
    tab_size: usize,
    caret_color: gpui::Rgba,
    caret_h: f32,
}

/// Splits syntax highlight spans at intra-line diff change ranges and optional caret column.
fn render_diff_code_line(
    style: &CodeLineStyle<'_>,
    raw_line: &str,
    inline_changes: &[Range<usize>],
    inline_bg: gpui::Rgba,
    caret_col: Option<usize>,
) -> gpui::Div {
    let CodeLineStyle { lang_id, theme, tab_size, caret_color: caret_col_color, caret_h } = *style;
    let spans = highlight_line(raw_line, lang_id, theme);
    let mut cuts: Vec<usize> = Vec::new();
    for r in inline_changes {
        cuts.extend([r.start, r.end]);
    }
    if let Some(c) = caret_col {
        cuts.push(c);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let tab_size = tab_size.max(1);
    let mut vcol = 0usize;
    let mut col = 0usize;
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .h_full()
        .whitespace_nowrap();

    for span in &spans {
        let chars: Vec<char> = span.text.chars().collect();
        let (start, end) = (col, col + chars.len());
        let mut piece_start = start;
        let inner = cuts.iter().copied().filter(|&c| c > start && c < end);
        for piece_end in inner.chain(std::iter::once(end)) {
            if piece_end > piece_start {
                let a = piece_start;
                let mut text = String::with_capacity(piece_end - a);
                for &ch in &chars[a - start..piece_end - start] {
                    if ch == '\t' {
                        let n = tab_size - vcol % tab_size;
                        text.extend(std::iter::repeat_n(' ', n));
                        vcol += n;
                    } else {
                        text.push(ch);
                        vcol += 1;
                    }
                }
                let changed = inline_changes.iter().any(|r| r.start <= a && a < r.end);
                let has_caret = caret_col == Some(a);
                row = row.child(
                    div()
                        .relative()
                        .h_full()
                        .flex()
                        .items_center()
                        .text_color(rgba(span.color.to_u32()))
                        .when(span.italic, |d| d.italic())
                        .when(span.bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                        .when(changed, |d| d.bg(inline_bg))
                        .child(SharedString::from(text))
                        .children(has_caret.then(|| {
                            div()
                                .absolute()
                                .left(px(-1.0))
                                .w(px(2.0))
                                .h(px(caret_h))
                                .bg(caret_col_color)
                        })),
                );
            }
            piece_start = piece_end;
        }
        col = end;
    }

    if caret_col.is_some_and(|c| c >= col) {
        row = row.child(div().w(px(2.0)).h(px(caret_h)).ml(px(-1.0)).bg(caret_col_color));
    }
    row
}

impl SabiWorkbench {
    /// Opens a 2-way Git Diff tab (`staged == false`: Index/HEAD vs live editable Working Tree;
    /// `staged == true`: HEAD vs read-only Index).
    pub fn open_git_diff(&mut self, path: &Path, repo_relative_path: String, staged: bool) {
        if self.open_git_image_diff(path, staged) {
            return;
        }
        self.leave_custom_editors();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Diff")
            .to_string();
        let title = if staged {
            format!("{file_name} (Index)")
        } else {
            format!("{file_name} (Working Tree)")
        };

        // Focus existing diff tab if already open in the active group.
        let group_tabs = if self.focused_group == 1 && self.split_editor_active {
            &self.split_tabs
        } else {
            &self.tabs
        };
        if let Some(idx) = group_tabs
            .iter()
            .position(|t| t.diff.is_some() && t.title == title && t.file_path.as_deref() == Some(path))
        {
            if self.focused_group == 1 && self.split_editor_active {
                self.active_split_tab_idx = idx;
            } else {
                self.active_tab_idx = idx;
            }
            self.input_focus = InputFocus::Editor;
            return;
        }

        let (orig_label, mod_label, original_text, mut tab) = if staged {
            let head = git_show_head_file(&self.workspace_root, path).unwrap_or_default();
            let index = git_show_index_file(&self.workspace_root, path).unwrap_or_default();
            let lang = self.syntax_registry.detect_language(path);
            let mut t = EditorTab::new_untitled(title.clone(), &index, lang);
            t.file_path = Some(path.to_path_buf());
            t.attach_syntax(&self.syntax_registry);
            ("HEAD", "Index (Staged)", head, t)
        } else {
            // Working tree compares against staged Index (falling back to HEAD, or empty for untracked).
            let base = git_show_index_file(&self.workspace_root, path)
                .or_else(|| git_show_head_file(&self.workspace_root, path))
                .unwrap_or_default();
            // Share the live TextBuffer if this file is already open in any editor group!
            let mut t = if let Some(existing) = self
                .tabs
                .iter()
                .chain(self.split_tabs.iter())
                .find(|t| t.diff.is_none() && t.file_path.as_deref() == Some(path))
            {
                existing.share_view()
            } else if let Ok(opened) = EditorTab::open_file(path, &self.syntax_registry) {
                opened
            } else {
                let lang = self.syntax_registry.detect_language(path);
                let mut empty = EditorTab::new_untitled(title.clone(), "", lang);
                empty.file_path = Some(path.to_path_buf());
                empty
            };
            t.title = title.clone();
            ("HEAD / Index", "Working Tree", base, t)
        };

        let mut diff_state = DiffViewState::new(
            orig_label,
            mod_label,
            original_text,
            (!staged).then_some(repo_relative_path),
            staged,
        );
        // Jump immediately to the first changed hunk so users see changes without scrolling!
        let model = diff_state.model(&tab.buffer);
        if let Some(h) = model.hunks.first() {
            diff_state.scroll_row = h.first_row.saturating_sub(3);
            diff_state.active_hunk = 0;
        }
        tab.diff = Some(diff_state);

        if self.focused_group == 1 && self.split_editor_active {
            self.split_tabs.push(tab);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            self.tabs.push(tab);
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.input_focus = InputFocus::Editor;
    }

    /// `workbench.action.files.compareActiveFileWithSaved`: compares the active buffer against disk.
    pub fn compare_active_file_with_saved(&mut self) {
        let Some((path, mut tab)) = self
            .active_tab()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
            .and_then(|t| Some((t.file_path.clone()?, t.share_view())))
        else {
            self.status_message = "Open a saved file to compare with disk.".into();
            return;
        };
        let disk_text = sabicode_fs::read_text_file(&path)
            .map(|d| d.text)
            .unwrap_or_default();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("File");
        tab.title = format!("{file_name} (Saved ↔ Modified)");
        let mut diff_state = DiffViewState::new("Saved on Disk", "Editor Buffer", disk_text, None, false);
        let model = diff_state.model(&tab.buffer);
        if let Some(h) = model.hunks.first() {
            diff_state.scroll_row = h.first_row.saturating_sub(3);
        }
        tab.diff = Some(diff_state);

        if self.focused_group == 1 && self.split_editor_active {
            self.split_tabs.push(tab);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            self.tabs.push(tab);
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.input_focus = InputFocus::Editor;
    }

    /// Navigates to the next or previous diff hunk in an active Diff Editor (`Alt+F5` / `Shift+Alt+F5`).
    pub fn diff_navigate(&mut self, forward: bool) -> bool {
        let Some(tab) = self.active_tab_mut() else { return false };
        let Some(diff) = tab.diff.as_mut() else { return false };
        let model = diff.model(&tab.buffer);
        let total = model.hunks.len();
        if total == 0 {
            return false;
        }
        let next_idx = if forward {
            (diff.active_hunk + 1) % total
        } else {
            (diff.active_hunk + total - 1) % total
        };
        diff.active_hunk = next_idx;
        let hunk = &model.hunks[next_idx];
        let target_row = if diff.inline_mode { hunk.first_inline_row } else { hunk.first_row };
        diff.scroll_row = target_row.saturating_sub(3);
        if !diff.modified_readonly {
            let line = hunk.mod_range.start.min(tab.buffer.len_lines().saturating_sub(1));
            let pos = tab.buffer.rope().line_to_char(line);
            tab.cursors = vec![Cursor::new(pos)];
        }
        true
    }

    /// Reverts the active (or specified) hunk in the live editable modified buffer (undoable via Ctrl+Z).
    pub fn diff_revert_hunk(&mut self, hunk_idx: usize) {
        let Some(tab) = self.active_tab_mut() else { return };
        let Some(diff) = tab.diff.as_ref() else { return };
        if diff.modified_readonly {
            return;
        }
        let model = diff.model(&tab.buffer);
        if let Some(edit) = model.revert_hunk_edit(&tab.buffer, hunk_idx) {
            let caret = edit.range.start;
            tab.buffer.apply_edits(vec![edit]);
            tab.cursors = vec![Cursor::new(caret.min(tab.buffer.len_chars()))];
            if let Some(d) = tab.diff.as_mut() {
                d.invalidate();
                let new_len = d.model(&tab.buffer).hunks.len();
                if new_len > 0 {
                    d.active_hunk = hunk_idx.min(new_len - 1);
                } else {
                    d.active_hunk = 0;
                }
            }
            self.lsp_sync_all();
        }
    }

    /// Stages the active (or specified) hunk into the git index (`git apply --cached`).
    pub fn diff_stage_hunk(&mut self, hunk_idx: usize) {
        let Some((rel, patch, path)) = self.active_tab().and_then(|tab| {
            let diff = tab.diff.as_ref()?;
            let rel = diff.repo_relative_path.clone()?;
            let model = diff.model(&tab.buffer);
            let patch = model.hunk_unified_patch(&rel, hunk_idx)?;
            Some((rel, patch, tab.file_path.clone()))
        }) else {
            return;
        };
        match git_apply_patch_cached(&self.workspace_root, &patch) {
            Ok(()) => {
                self.status_message = format!("Staged hunk in {rel}");
                if let Some(p) = path {
                    let updated_index = git_show_index_file(&self.workspace_root, &p).unwrap_or_default();
                    for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
                        if let Some(d) = tab.diff.as_mut()
                            && !d.modified_readonly
                            && d.repo_relative_path.as_deref() == Some(rel.as_str())
                        {
                            d.original_text = updated_index.clone();
                            d.invalidate();
                            let new_len = d.model(&tab.buffer).hunks.len();
                            d.active_hunk = if new_len > 0 { hunk_idx.min(new_len - 1) } else { 0 };
                        }
                    }
                }
                self.refresh_git_state();
            }
            Err(e) => self.status_message = format!("Stage hunk failed: {e}"),
        }
    }

    /// Renders a 2-way Diff Editor (side-by-side or inline) inside editor group `group_idx`.
    pub(crate) fn render_diff_editor(&self, group_idx: usize, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let Some(diff) = tab.diff.as_ref() else {
            return div().flex_1();
        };
        let model = diff.model(&tab.buffer);
        let inline_mode = diff.inline_mode;
        let readonly = diff.modified_readonly;
        let hunk_count = model.hunks.len();
        let active_hunk = if hunk_count > 0 { diff.active_hunk.min(hunk_count - 1) } else { 0 };
        let can_stage = !readonly && diff.repo_relative_path.is_some() && hunk_count > 0;
        let open_file_path = tab.file_path.clone();

        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let header_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let removed_line_bg = self.c("diffEditor.removedLineBackground", 0x4B1818);
        let removed_text_bg = self.c("diffEditor.removedTextBackground", 0x8F2D2D);
        let inserted_line_bg = self.c("diffEditor.insertedLineBackground", 0x1E3A24);
        let inserted_text_bg = self.c("diffEditor.insertedTextBackground", 0x2F6E3E);
        let empty_filler_bg = self.c("diffEditor.diagonalFill", 0x252526);
        let active_hunk_border = self.c("focusBorder", 0x0078D4);
        let caret_col = self.c("editorCursor.foreground", 0xAEAFAD);

        let m = self.metrics;
        let lh = m.line_height;
        let cw = m.char_width;
        let caret_h = (m.font_size * 16.0 / 14.0).round();
        let is_focused = self.focused_group == group_idx && self.input_focus == InputFocus::Editor && !readonly;
        let caret_pos = tab.buffer.char_to_position(tab.primary_cursor().head.min(tab.buffer.len_chars()));
        let caret_line_col = is_focused.then(|| {
            let rope = tab.buffer.rope();
            let line = caret_pos.line.min(rope.len_lines().saturating_sub(1));
            let col = tab.primary_cursor().head.min(rope.len_chars()).saturating_sub(rope.line_to_char(line));
            (line, col)
        });

        let summary = match hunk_count {
            0 => "No differences".to_string(),
            1 => "1 change".to_string(),
            n => format!("{} of {n} changes", active_hunk + 1),
        };

        let toolbar_btn = |icon: &'static str, tooltip: &'static str| {
            div()
                .h(px(22.0))
                .px(px(6.0))
                .rounded(px(2.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .text_size(px(11.0))
                .text_color(fg)
                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                .child(codicon(icon, 14.0))
                .children((!tooltip.is_empty()).then(|| SharedString::from(tooltip)))
        };

        let visible_rows = tab.visible_line_count.max(1);
        let total_rows = if inline_mode { model.inline_rows.len() } else { model.rows.len() };
        let max_scroll = total_rows.saturating_sub(5);
        let start_row = diff.scroll_row.min(max_scroll);
        let end_row = (start_row + visible_rows).min(total_rows);
        let lang_id = tab.language.id.clone();
        let line_style = CodeLineStyle { lang_id: &lang_id, theme: &self.theme, tab_size: tab.tab_size, caret_color: caret_col, caret_h };

        let body = if inline_mode {
            div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .font_family(MONO_FONT)
                .text_size(px(m.font_size))
                .children((start_row..end_row).map(|idx| {
                    let row = &model.inline_rows[idx];
                    let bg = match row.kind {
                        InlineRowKind::Context => ed_bg,
                        InlineRowKind::Removed => removed_line_bg,
                        InlineRowKind::Added => inserted_line_bg,
                    };
                    let inline_bg = if row.kind == InlineRowKind::Removed { removed_text_bg } else { inserted_text_bg };
                    let sign = match row.kind {
                        InlineRowKind::Context => " ",
                        InlineRowKind::Removed => "-",
                        InlineRowKind::Added => "+",
                    };
                    let orig_num = row.orig_line.map_or_else(String::new, |n| format!("{}", n + 1));
                    let mod_num = row.mod_line.map_or_else(String::new, |n| format!("{}", n + 1));
                    let is_active_hunk = hunk_count > 0 && row.hunk_index == Some(active_hunk);
                    let caret_c = row.mod_line.and_then(|ml| caret_line_col.filter(|(cl, _)| *cl == ml).map(|(_, cc)| cc));
                    let mod_line_target = row.mod_line;
                    div()
                        .h(px(lh))
                        .w_full()
                        .bg(bg)
                        .border_l_2()
                        .border_color(if is_active_hunk { active_hunk_border } else { bg })
                        .flex()
                        .flex_row()
                        .items_center()
                        .overflow_hidden()
                        .when(!readonly && mod_line_target.is_some(), |d| {
                            let target = mod_line_target.unwrap();
                            d.cursor_text().on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.focused_group = group_idx;
                                    this.input_focus = InputFocus::Editor;
                                    if let Some(t) = this.active_tab_mut() {
                                        let pos = t.buffer.rope().line_to_char(target.min(t.buffer.len_lines().saturating_sub(1)));
                                        t.cursors = vec![Cursor::new(pos)];
                                    }
                                    cx.notify();
                                }),
                            )
                        })
                        .child(div().w(px(36.0)).pr(px(6.0)).flex().justify_end().text_color(muted).text_size(px(12.0)).child(SharedString::from(orig_num)))
                        .child(div().w(px(36.0)).pr(px(6.0)).flex().justify_end().text_color(muted).text_size(px(12.0)).child(SharedString::from(mod_num)))
                        .child(div().w(px(16.0)).flex().justify_center().text_color(muted).child(sign))
                        .child(div().flex_1().min_w(px(0.0)).h_full().overflow_hidden().child(render_diff_code_line(
                            &line_style,
                            &row.text,
                            &row.inline_changes,
                            inline_bg,
                            caret_c,
                        )))
                }))
        } else {
            // Side-by-side 2-pane diff view (synchronized row-by-row)
            div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .font_family(MONO_FONT)
                .text_size(px(m.font_size))
                .children((start_row..end_row).map(|idx| {
                    let row = &model.rows[idx];
                    let is_active_hunk = hunk_count > 0 && row.hunk_index == Some(active_hunk);
                    let left_bg = match (row.kind, row.orig_line) {
                        (_, None) => empty_filler_bg,
                        (DiffRowKind::Removed | DiffRowKind::Modified, Some(_)) => removed_line_bg,
                        _ => ed_bg,
                    };
                    let right_bg = match (row.kind, row.mod_line) {
                        (_, None) => empty_filler_bg,
                        (DiffRowKind::Added | DiffRowKind::Modified, Some(_)) => inserted_line_bg,
                        _ => ed_bg,
                    };
                    let left_num = row.orig_line.map_or_else(String::new, |n| format!("{}", n + 1));
                    let right_num = row.mod_line.map_or_else(String::new, |n| format!("{}", n + 1));
                    let left_text = row.orig_line.and_then(|i| model.orig_lines.get(i)).map(String::as_str).unwrap_or("");
                    let right_text = row.mod_line.and_then(|i| model.mod_lines.get(i)).map(String::as_str).unwrap_or("");
                    let caret_c = row.mod_line.and_then(|ml| caret_line_col.filter(|(cl, _)| *cl == ml).map(|(_, cc)| cc));
                    let mod_line_target = row.mod_line;
                    let right_len = right_text.chars().count();

                    div()
                        .h(px(lh))
                        .w_full()
                        .flex()
                        .flex_row()
                        .overflow_hidden()
                        // Left: Original (read-only)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .bg(left_bg)
                                .border_r_1()
                                .border_color(border_col)
                                .flex()
                                .flex_row()
                                .items_center()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .w(px(2.0))
                                        .h_full()
                                        .flex_shrink_0()
                                        .bg(if is_active_hunk { active_hunk_border } else { left_bg }),
                                )
                                .child(
                                    div()
                                        .w(px(40.0))
                                        .flex_shrink_0()
                                        .pr(px(8.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(muted)
                                        .text_size(px(12.0))
                                        .child(SharedString::from(left_num)),
                                )
                                .child(div().flex_1().min_w(px(0.0)).h_full().overflow_hidden().child(render_diff_code_line(
                                    &line_style,
                                    left_text,
                                    &row.orig_inline,
                                    removed_text_bg,
                                    None,
                                ))),
                        )
                        // Right: Modified (live editable when Working Tree / Compare with Saved!)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .h_full()
                                .bg(right_bg)
                                .flex()
                                .flex_row()
                                .items_center()
                                .overflow_hidden()
                                .when(!readonly && mod_line_target.is_some(), |d| {
                                    let target = mod_line_target.unwrap();
                                    let right_pane_x = {
                                        let b = self.editor_bounds[group_idx.min(1)].get();
                                        let w = f32::from(b.size.width);
                                        if w > 0.0 { f32::from(b.origin.x) + w * 0.5 + 42.0 } else { 0.0 }
                                    };
                                    d.cursor_text().on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                            this.focused_group = group_idx;
                                            this.input_focus = InputFocus::Editor;
                                            let click_col = if right_pane_x > 0.0 {
                                                (((f32::from(ev.position.x) - right_pane_x) / cw).round().max(0.0) as usize).min(right_len)
                                            } else {
                                                0
                                            };
                                            if let Some(t) = this.active_tab_mut() {
                                                let rope = t.buffer.rope();
                                                let l = target.min(rope.len_lines().saturating_sub(1));
                                                let line_start = rope.line_to_char(l);
                                                let line_len = t.buffer.line_content_len_chars(l);
                                                t.cursors = vec![Cursor::new(line_start + click_col.min(line_len))];
                                                t.break_undo_group();
                                            }
                                            cx.notify();
                                        }),
                                    )
                                })
                                .child(
                                    div()
                                        .w(px(42.0))
                                        .flex_shrink_0()
                                        .pr(px(8.0))
                                        .flex()
                                        .justify_end()
                                        .text_color(muted)
                                        .text_size(px(12.0))
                                        .child(SharedString::from(right_num)),
                                )
                                .child(div().flex_1().min_w(px(0.0)).h_full().overflow_hidden().child(render_diff_code_line(
                                    &line_style,
                                    right_text,
                                    &row.mod_inline,
                                    inserted_text_bg,
                                    caret_c,
                                ))),
                        )
                }))
        };

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .relative()
            .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                this.focused_group = group_idx;
                let dy = f32::from(ev.delta.pixel_delta(px(lh)).y);
                if let Some(t) = this.active_tab_mut()
                    && let Some(d) = t.diff.as_mut()
                {
                    if dy < 0.0 {
                        d.scroll_row = (d.scroll_row + 3).min(max_scroll);
                    } else if dy > 0.0 {
                        d.scroll_row = d.scroll_row.saturating_sub(3);
                    }
                }
                cx.notify();
            }))
            // Diff Editor Header Toolbar (Original vs Modified labels + actions)
            .child(
                div()
                    .h(px(28.0))
                    .w_full()
                    .px(px(12.0))
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border_col)
                    .font_family(UI_FONT)
                    .text_size(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(div().text_color(muted).child(SharedString::from(diff.original_label.clone())))
                            .child(div().text_color(muted).child("↔"))
                            .child(div().text_color(fg).child(SharedString::from(diff.modified_label.clone())))
                            .child(div().px(px(6.0)).text_size(px(11.0)).text_color(muted).child(SharedString::from(summary))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(toolbar_btn(codicons::ARROW_UP, "").on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.focused_group = group_idx;
                                    this.diff_navigate(false);
                                    cx.notify();
                                }),
                            ))
                            .child(toolbar_btn(codicons::ARROW_DOWN, "").on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.focused_group = group_idx;
                                    this.diff_navigate(true);
                                    cx.notify();
                                }),
                            ))
                            .child(
                                toolbar_btn(
                                    if inline_mode { codicons::DIFF } else { codicons::DIFF_SINGLE },
                                    if inline_mode { "Side by Side" } else { "Inline" },
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        if let Some(t) = this.active_tab_mut()
                                            && let Some(d) = t.diff.as_mut()
                                        {
                                            d.inline_mode = !d.inline_mode;
                                            d.scroll_row = 0;
                                        }
                                        cx.notify();
                                    }),
                                ),
                            )
                            .children((!readonly && hunk_count > 0).then(|| {
                                toolbar_btn(codicons::DISCARD, "Revert Hunk").on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        this.diff_revert_hunk(active_hunk);
                                        cx.notify();
                                    }),
                                )
                            }))
                            .children(can_stage.then(|| {
                                toolbar_btn(codicons::ADD, "Stage Hunk").on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        this.diff_stage_hunk(active_hunk);
                                        cx.notify();
                                    }),
                                )
                            }))
                            .children(open_file_path.map(|p| {
                                toolbar_btn(codicons::GO_TO_FILE, "Open File").on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        this.open_or_focus_file(&p);
                                        cx.notify();
                                    }),
                                )
                            })),
                    ),
            )
            // Zero-cost bounds probe so right-pane click columns align accurately
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .relative()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child({
                        let slot = std::rc::Rc::clone(&self.editor_bounds[group_idx.min(1)]);
                        gpui::canvas(
                            move |bounds: gpui::Bounds<gpui::Pixels>, _, _| slot.set(bounds),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    })
                    .child(body),
            )
    }
}
