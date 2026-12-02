//! Interactive Status Bar Quick Pickers, Notifications Center popover, and save-time formatting
//! participants (`editor.formatOnSave`, `files.trimTrailingWhitespace`, `files.insertFinalNewline`).
//!
//! Provides a reusable `PickerState` (`QuickInputMode::Picker`) shared across Status Bar pickers
//! (Indentation, Encoding, End of Line, Language Mode), Git branch/stash/history pickers, and
//! Terminal shell profile selection.

use gpui::{Context, MouseButton, SharedString, div, prelude::*, px};
use sabicode_buffer::LineEnding;
use sabicode_core::score_item_fuzzy;
use sabicode_editor::EditorTab;
use sabicode_fs::{TextEncoding, read_text_file_with_encoding};

use crate::palette::{tc, tca};
use crate::{InputFocus, QuickInputMode, SabiWorkbench, codicon, codicons, vscode_layout};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PickerKind {
    Indentation,
    TabSize { insert_spaces: bool },
    EndOfLine,
    EncodingAction,
    ReopenEncoding,
    SaveEncoding,
    LanguageMode,
    GitBranch,
    GitStash,
    GitFileHistory { rel_path: String },
    TerminalProfile,
    ImageZoom { tab_id: u64 },
    IconTheme,
    EmmetWrap,
    RemoveWorkspaceFolder,
    RemoteMenu,
    RemoteSshHost,
    RemoteWslDistro,
    RemoteContainer,
}

#[derive(Debug, Clone)]
pub(crate) struct PickerItem {
    pub id: String,
    pub label: String,
    pub description: String,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PickerState {
    pub kind: Option<PickerKind>,
    pub placeholder: String,
    pub items: Vec<PickerItem>,
    /// When set, typing a query that does not exactly match an item offers a "Create <query>" row at the top.
    pub create_label: Option<String>,
}

impl SabiWorkbench {
    pub(crate) fn open_picker(
        &mut self,
        kind: PickerKind,
        placeholder: impl Into<String>,
        items: Vec<PickerItem>,
        create_label: Option<String>,
    ) {
        self.clear_ime_mark();
        self.picker = PickerState {
            kind: Some(kind),
            placeholder: placeholder.into(),
            items,
            create_label,
        };
        self.quick_input_open = true;
        self.quick_input_mode = QuickInputMode::Picker;
        self.quick_input_query.clear();
        self.quick_input_select_all = false;
        self.input_cursors.set_end(InputFocus::QuickInput, "");
        self.quick_input_selected_idx = 0;
        self.input_focus = InputFocus::QuickInput;
    }

    pub(crate) fn filtered_picker_items(&self) -> Vec<PickerItem> {
        let q = self.quick_input_query.trim();
        let mut out: Vec<PickerItem> = if q.is_empty() {
            self.picker.items.clone()
        } else {
            let mut scored: Vec<(i32, PickerItem)> = self
                .picker
                .items
                .iter()
                .filter_map(|it| {
                    let sc = score_item_fuzzy(&it.label, Some(&it.description), Some(&it.id), q, true);
                    (sc.score > 0).then(|| (sc.score, it.clone()))
                })
                .collect();
            scored.sort_by_key(|s| std::cmp::Reverse(s.0));
            scored.into_iter().map(|(_, it)| it).collect()
        };
        if let Some(prefix) = &self.picker.create_label
            && !q.is_empty()
            && !self.picker.items.iter().any(|it| it.id == q || it.label == q)
        {
            out.insert(
                0,
                PickerItem {
                    id: format!("__create__:{q}"),
                    label: format!("{prefix} '{q}'"),
                    description: "Create and switch".into(),
                    active: false,
                },
            );
        }
        out
    }

    pub(crate) fn render_picker_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let items = self.filtered_picker_items();
        if items.is_empty() {
            return vec![
                div()
                    .h(px(28.0))
                    .w_full()
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(tc(0x868686))
                    .child("No matching results."),
            ];
        }
        let sel = self.quick_input_selected_idx.min(items.len().saturating_sub(1));
        let first = (sel + 1).saturating_sub(14);
        let focus_bg = self.c("list.activeSelectionBackground", 0x04395E);
        let focus_fg = self.c("list.activeSelectionForeground", 0xFFFFFF);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);

        items
            .into_iter()
            .enumerate()
            .skip(first)
            .take(14)
            .map(|(idx, item)| {
                let is_sel = idx == sel;
                div()
                    .h(px(26.0))
                    .w_full()
                    .px(px(10.0))
                    .rounded(px(2.0))
                    .bg(if is_sel { focus_bg } else { tca(0x00000000) })
                    .text_color(if is_sel { focus_fg } else { fg })
                    .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.quick_input_selected_idx = idx;
                            this.accept_picker_selection(cx);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .children(item.active.then(|| codicon(codicons::CHECK, 14.0)))
                            .child(div().text_size(px(13.0)).child(SharedString::from(item.label))),
                    )
                    .children((!item.description.is_empty()).then(|| {
                        div()
                            .text_size(px(11.0))
                            .text_color(if is_sel { focus_fg } else { muted })
                            .child(SharedString::from(item.description))
                    }))
            })
            .collect()
    }

    pub(crate) fn accept_picker_selection(&mut self, cx: &mut Context<Self>) {
        let items = self.filtered_picker_items();
        let Some(kind) = self.picker.kind.clone() else {
            self.quick_input_open = false;
            self.quick_input_mode = QuickInputMode::Default;
            self.input_focus = InputFocus::Editor;
            return;
        };
        let Some(chosen) = items.get(self.quick_input_selected_idx.min(items.len().saturating_sub(1))).cloned() else {
            self.quick_input_open = false;
            self.quick_input_mode = QuickInputMode::Default;
            self.input_focus = InputFocus::Editor;
            return;
        };
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.input_focus = InputFocus::Editor;

        match kind {
            PickerKind::Indentation => match chosen.id.as_str() {
                "indent_spaces" => self.open_tab_size_picker(true),
                "indent_tabs" => self.open_tab_size_picker(false),
                "detect" => self.command_detect_indentation(),
                "convert_spaces" => self.command_convert_indentation(true),
                "convert_tabs" => self.command_convert_indentation(false),
                _ => {}
            },
            PickerKind::TabSize { insert_spaces } => {
                if let Ok(size) = chosen.id.parse::<usize>()
                    && let Some(tab) = self.active_tab_mut()
                {
                    tab.tab_size = size.max(1);
                    tab.tab_size_override = Some(size.max(1));
                    tab.insert_spaces = insert_spaces;
                    tab.insert_spaces_override = Some(insert_spaces);
                    self.status_message = if insert_spaces {
                        format!("Indentation set to Spaces: {size}.")
                    } else {
                        format!("Indentation set to Tab Size: {size}.")
                    };
                }
            }
            PickerKind::EndOfLine => {
                let target = if chosen.id == "crlf" { LineEnding::CrLf } else { LineEnding::Lf };
                if let Some(tab) = self
                    .active_tab_mut()
                    .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
                {
                    let cursors: Vec<(usize, usize)> = tab.cursors.iter().map(|c| (c.anchor, c.head)).collect();
                    let (_, mapped) = tab.buffer.set_line_ending_with_cursors(target, &cursors);
                    for (c, (anchor, head)) in tab.cursors.iter_mut().zip(mapped) {
                        c.anchor = anchor;
                        c.head = head;
                    }
                    self.status_message = format!("Line ending changed to {}.", if target == LineEnding::CrLf { "CRLF" } else { "LF" });
                }
            }
            PickerKind::EncodingAction => match chosen.id.as_str() {
                "reopen" => self.open_encoding_list_picker(false),
                "save" => self.open_encoding_list_picker(true),
                _ => {}
            },
            PickerKind::ReopenEncoding => {
                if let Some(enc) = parse_encoding(&chosen.id) {
                    self.reopen_active_with_encoding(enc);
                }
            }
            PickerKind::SaveEncoding => {
                if let Some(enc) = parse_encoding(&chosen.id) {
                    self.save_active_with_encoding(enc, cx);
                }
            }
            PickerKind::LanguageMode => {
                let lang = self.syntax_registry.language_by_id(&chosen.id);
                let reg = std::sync::Arc::clone(&self.syntax_registry);
                let name = lang.name.clone();
                if let Some(tab) = self.active_tab_mut().filter(|t| t.webview.is_none()) {
                    tab.set_language(lang, &reg);
                    self.status_message = format!("Language mode set to {name}.");
                }
            }
            PickerKind::GitBranch => {
                self.accept_git_branch_pick(&chosen.id, cx);
            }
            PickerKind::GitStash => {
                self.accept_git_stash_pick(&chosen.id, cx);
            }
            PickerKind::GitFileHistory { rel_path } => {
                self.accept_git_history_pick(&rel_path, &chosen.id);
            }
            PickerKind::TerminalProfile => {
                self.accept_terminal_profile_pick(&chosen.id);
            }
            PickerKind::ImageZoom { tab_id } => {
                let z = if chosen.id == "fit" {
                    0.0
                } else {
                    chosen.id.parse::<f32>().unwrap_or(1.0)
                };
                self.adjust_image_zoom(tab_id, None, Some(z));
            }
            PickerKind::IconTheme => {
                self.set_file_icon_theme(&chosen.id);
            }
            PickerKind::EmmetWrap => {
                let abbr = chosen.id.strip_prefix("__create__:").unwrap_or(&chosen.id).trim().to_string();
                if !abbr.is_empty() {
                    self.emmet_wrap_active(&abbr);
                }
            }
            PickerKind::RemoveWorkspaceFolder => {
                self.remove_folder_from_workspace(std::path::Path::new(&chosen.id));
            }
            PickerKind::RemoteMenu => {
                self.accept_remote_menu_pick(&chosen.id, cx);
            }
            PickerKind::RemoteSshHost => {
                self.connect_remote_ssh(&chosen.id, cx);
            }
            PickerKind::RemoteWslDistro => {
                self.connect_remote_wsl(&chosen.id, cx);
            }
            PickerKind::RemoteContainer => {
                self.connect_remote_container(&chosen.id, cx);
            }
        }
    }

    // ----------------------------------------------------------------------------------------------
    // Status Bar Picker Launchers
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn open_indentation_picker(&mut self) {
        let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) else {
            self.status_message = "Open a text editor to change indentation.".into();
            return;
        };
        let cur = if tab.insert_spaces {
            format!("Spaces: {}", tab.tab_size)
        } else {
            format!("Tab Size: {}", tab.tab_size)
        };
        let items = vec![
            PickerItem { id: "indent_spaces".into(), label: "Indent Using Spaces".into(), description: cur.clone(), active: tab.insert_spaces },
            PickerItem { id: "indent_tabs".into(), label: "Indent Using Tabs".into(), description: cur, active: !tab.insert_spaces },
            PickerItem { id: "detect".into(), label: "Detect Indentation from Content".into(), description: String::new(), active: false },
            PickerItem { id: "convert_spaces".into(), label: "Convert Indentation to Spaces".into(), description: String::new(), active: false },
            PickerItem { id: "convert_tabs".into(), label: "Convert Indentation to Tabs".into(), description: String::new(), active: false },
        ];
        self.open_picker(PickerKind::Indentation, "Select Action", items, None);
    }

    fn open_tab_size_picker(&mut self, insert_spaces: bool) {
        let cur_size = self.active_tab().map_or(4, |t| t.tab_size);
        let items = (1..=8)
            .map(|n| PickerItem {
                id: n.to_string(),
                label: n.to_string(),
                description: if insert_spaces { format!("{n} spaces") } else { format!("Tab width {n}") },
                active: n == cur_size,
            })
            .collect();
        self.open_picker(
            PickerKind::TabSize { insert_spaces },
            "Select Tab Size for Current File",
            items,
            None,
        );
    }

    pub(crate) fn open_eol_picker(&mut self) {
        let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) else {
            return;
        };
        let cur = tab.buffer.line_ending();
        let items = vec![
            PickerItem { id: "lf".into(), label: "LF".into(), description: "\\n (Unix / macOS)".into(), active: cur == LineEnding::Lf },
            PickerItem { id: "crlf".into(), label: "CRLF".into(), description: "\\r\\n (Windows)".into(), active: cur == LineEnding::CrLf },
        ];
        self.open_picker(PickerKind::EndOfLine, "Select End of Line Sequence", items, None);
    }

    pub(crate) fn open_encoding_picker(&mut self) {
        let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) else {
            return;
        };
        let label = tab.encoding.label().to_string();
        let mut items = Vec::new();
        if tab.file_path.is_some() {
            items.push(PickerItem {
                id: "reopen".into(),
                label: "Reopen with Encoding".into(),
                description: format!("Current: {label}"),
                active: false,
            });
        }
        items.push(PickerItem {
            id: "save".into(),
            label: "Save with Encoding".into(),
            description: format!("Current: {label}"),
            active: false,
        });
        self.open_picker(PickerKind::EncodingAction, "Select Action", items, None);
    }

    fn open_encoding_list_picker(&mut self, for_save: bool) {
        let cur = self.active_tab().map_or(TextEncoding::Utf8, |t| t.encoding);
        let items = TextEncoding::all()
            .iter()
            .map(|&enc| PickerItem {
                id: encoding_id(enc).into(),
                label: enc.label().into(),
                description: encoding_id(enc).into(),
                active: enc == cur,
            })
            .collect();
        self.open_picker(
            if for_save { PickerKind::SaveEncoding } else { PickerKind::ReopenEncoding },
            if for_save { "Select File Encoding to Save With" } else { "Select File Encoding to Reopen File" },
            items,
            None,
        );
    }

    pub(crate) fn open_language_picker(&mut self) {
        let Some(cur_id) = self.active_tab().filter(|t| t.webview.is_none()).map(|t| t.language.id.clone()) else {
            return;
        };
        let mut items: Vec<PickerItem> = self
            .syntax_registry
            .language_ids()
            .into_iter()
            .map(|id| {
                let info = self.syntax_registry.language_by_id(&id);
                let active = info.id == cur_id;
                PickerItem {
                    id: info.id.clone(),
                    label: info.name,
                    description: info.id,
                    active,
                }
            })
            .collect();
        items.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
        self.open_picker(PickerKind::LanguageMode, "Select Language Mode", items, None);
    }

    pub(crate) fn command_detect_indentation(&mut self) {
        if let Some(tab) = self.active_tab_mut().filter(|t| t.webview.is_none()) {
            match tab.apply_detected_indentation() {
                Some((true, n)) => self.status_message = format!("Detected indentation: Spaces ({n})."),
                Some((false, n)) => self.status_message = format!("Detected indentation: Tabs (width {n})."),
                None => self.status_message = "Could not detect indentation from file content.".into(),
            }
        }
    }

    pub(crate) fn command_convert_indentation(&mut self, to_spaces: bool) {
        if let Some(tab) = self
            .active_tab_mut()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
        {
            tab.convert_indentation(to_spaces);
            self.status_message = if to_spaces {
                "Converted indentation to spaces.".into()
            } else {
                "Converted indentation to tabs.".into()
            };
        }
    }

    fn reopen_active_with_encoding(&mut self, encoding: TextEncoding) {
        let Some(path) = self
            .active_tab()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
            .and_then(|t| t.file_path.clone())
        else {
            return;
        };
        if self.active_tab().is_some_and(|t| t.is_dirty()) {
            self.status_message = "Save the file before reopening it with another encoding.".into();
            return;
        }
        match read_text_file_with_encoding(&path, encoding) {
            Ok(decoded) => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.buffer.replace_all_text(&decoded.text);
                    tab.encoding = decoded.encoding;
                    tab.clamp_cursors();
                }
                for t in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                    if t.file_path.as_deref() == Some(path.as_path()) && !t.diff.as_ref().is_some_and(|d| d.modified_readonly) {
                        t.encoding = decoded.encoding;
                    }
                }
                self.status_message = format!("Reopened with {}.", encoding.label());
                self.lsp_sync_all();
            }
            Err(e) => self.status_message = format!("Could not reopen file: {e}"),
        }
    }

    fn save_active_with_encoding(&mut self, encoding: TextEncoding, cx: &mut Context<Self>) {
        if let Some(tab) = self
            .active_tab_mut()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
        {
            let path = tab.file_path.clone();
            tab.encoding = encoding;
            if let Some(p) = path {
                for t in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                    if t.file_path.as_deref() == Some(p.as_path()) {
                        t.encoding = encoding;
                    }
                }
            }
            self.files_save_active(cx);
        }
    }

    // ----------------------------------------------------------------------------------------------
    // Save-time formatting participants (`files.trimTrailingWhitespace`, `files.insertFinalNewline`,
    // `editor.formatOnSave`)
    // ----------------------------------------------------------------------------------------------

    /// Applies synchronous save participants (`files.trimTrailingWhitespace`, `files.insertFinalNewline`)
    /// to `tab` right before writing to disk.
    pub(crate) fn apply_save_participants_to_tab(
        config: &sabicode_core::ConfigurationService,
        tab: &mut EditorTab,
        auto_save: bool,
    ) {
        if tab.webview.is_some()
            || tab.diff.as_ref().is_some_and(|d| d.modified_readonly)
            || tab.is_non_text_special()
        {
            return;
        }
        if config.get_bool("files.trimTrailingWhitespace").unwrap_or(false) {
            let keep: Vec<usize> = if auto_save {
                tab.cursors.iter().map(|c| tab.buffer.char_to_position(c.head).line).collect()
            } else {
                Vec::new()
            };
            tab.trim_trailing_whitespace_except(&keep);
        }
        if config.get_bool("files.insertFinalNewline").unwrap_or(false) {
            tab.ensure_final_newline();
        }
    }

    /// Triggers LSP formatting before saving when `editor.formatOnSave` is enabled and a language server
    /// supports this document. Returns `true` when saving is deferred until the formatter responds.
    pub(crate) fn maybe_start_format_on_save(&mut self) -> bool {
        if !self.config.get_bool("editor.formatOnSave").unwrap_or(false) {
            return false;
        }
        let Some((tab_id, path, lang, tab_size, insert_spaces)) = self
            .active_tab()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
            .and_then(|t| Some((t.id, t.file_path.clone()?, t.language.id.clone(), t.tab_size as u32, t.insert_spaces)))
        else {
            return false;
        };
        if !self.lsp.supports(&lang) {
            return false;
        }
        self.lsp_sync_all();
        if let Some(client) = self.lsp.client_for(&lang)
            && client.is_ready()
        {
            let req = client.formatting(&path, tab_size, insert_spaces);
            self.pending_format = Some(req);
            self.pending_format_save = Some((req, tab_id, std::time::Instant::now()));
            return true;
        }
        false
    }

    /// Completes a deferred `formatOnSave` if the language server took longer than 1.5s.
    pub(crate) fn format_on_save_timeout_tick(&mut self) -> bool {
        let timed_out = self
            .pending_format_save
            .is_some_and(|(_, _, started)| started.elapsed() >= std::time::Duration::from_millis(1500));
        if timed_out
            && let Some((req, tab_id, _)) = self.pending_format_save.take()
        {
            if self.pending_format == Some(req) {
                self.pending_format = None;
            }
            self.write_tab_now(tab_id);
            return true;
        }
        false
    }

    // ----------------------------------------------------------------------------------------------
    // Notifications Center popover (Status Bar Bell icon)
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn render_notifications_center(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.notifications_open {
            return None;
        }
        let bg = self.c("notifications.background", 0x1F1F1F);
        let header_bg = self.c("notificationCenterHeader.background", 0x181818);
        let border = self.c("notifications.border", 0x2B2B2B);
        let fg = self.c("notifications.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let count = self.xh.notifications.len();

        Some(
            div()
                .absolute()
                .right(px(8.0))
                .bottom(px(vscode_layout::STATUS_BAR_HEIGHT_PX + 6.0))
                .w(px(420.0))
                .max_h(px(340.0))
                .bg(bg)
                .border_1()
                .border_color(border)
                .rounded(px(4.0))
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .h(px(30.0))
                        .w_full()
                        .px(px(12.0))
                        .bg(header_bg)
                        .border_b_1()
                        .border_color(border)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .text_color(fg)
                        .child(if count == 0 {
                            "NO NEW NOTIFICATIONS".to_string()
                        } else {
                            format!("NOTIFICATIONS ({count})")
                        })
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .children((count > 0).then(|| {
                                    div()
                                        .px(px(6.0))
                                        .h(px(20.0))
                                        .rounded(px(2.0))
                                        .flex()
                                        .items_center()
                                        .text_color(muted)
                                        .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                        .child("Clear All")
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                while !this.xh.notifications.is_empty() {
                                                    let _ = this.exthost_dismiss_notification(0, None);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                }))
                                .child(
                                    div()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(2.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                        .child(codicon(codicons::CLOSE, 14.0))
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.notifications_open = false;
                                                cx.notify();
                                            }),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("notifications-center-list")
                        .flex_1()
                        .max_h(px(300.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(if count == 0 {
                            vec![
                                div()
                                    .px(px(12.0))
                                    .py(px(14.0))
                                    .text_size(px(12.0))
                                    .text_color(muted)
                                    .child(if self.status_message.is_empty() {
                                        SharedString::from("No new notifications.")
                                    } else {
                                        SharedString::from(format!("Last status: {}", self.status_message))
                                    }),
                            ]
                        } else {
                            self.xh
                                .notifications
                                .iter()
                                .cloned()
                                .enumerate()
                                .rev()
                                .map(|(idx, n)| {
                                    let (icon, col) = match n.severity.as_str() {
                                        "error" => (codicons::ERROR, 0xF14C4C),
                                        "warning" => (codicons::WARNING, 0xCCA700),
                                        _ => (codicons::INFO, 0x3794FF),
                                    };
                                    div()
                                        .px(px(12.0))
                                        .py(px(8.0))
                                        .border_b_1()
                                        .border_color(border)
                                        .flex()
                                        .flex_row()
                                        .items_start()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_start()
                                                .gap(px(8.0))
                                                .flex_1()
                                                .child(div().text_color(tc(col)).child(codicon(icon, 14.0)))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(2.0))
                                                        .child(div().text_size(px(12.0)).text_color(fg).child(SharedString::from(n.message)))
                                                        .children((!n.source.is_empty()).then(|| {
                                                            div().text_size(px(11.0)).text_color(muted).child(SharedString::from(n.source))
                                                        })),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .w(px(18.0))
                                                .h(px(18.0))
                                                .rounded(px(2.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                                .child(codicon(codicons::CLOSE, 12.0))
                                                .on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, _, cx| {
                                                        let _ = this.exthost_dismiss_notification(idx, None);
                                                        cx.notify();
                                                    }),
                                                ),
                                        )
                                })
                                .collect()
                        }),
                ),
        )
    }

    pub(crate) fn open_terminal_profile_picker(&mut self) {
        let active_profile = self
            .terminal_service
            .active_session()
            .map(|s| s.profile)
            .unwrap_or_else(sabicode_terminal::ShellProfile::default_for_os);
        let items = sabicode_terminal::ShellProfile::available_profiles()
            .into_iter()
            .map(|p| PickerItem {
                id: p.id().to_string(),
                label: p.display_title().to_string(),
                description: p.detail(),
                active: p == active_profile,
            })
            .collect();
        self.open_picker(
            PickerKind::TerminalProfile,
            "Select Terminal Profile to Create",
            items,
            None,
        );
    }

    pub(crate) fn accept_terminal_profile_pick(&mut self, profile_id: &str) {
        let profile = sabicode_terminal::ShellProfile::from_id(profile_id)
            .unwrap_or_else(sabicode_terminal::ShellProfile::default_for_os);
        self.panel_visible = true;
        self.active_panel_tab = crate::PanelTab::Terminal;
        self.terminal_service
            .create_terminal(profile, self.workspace_root.clone());
        self.input_focus = InputFocus::Terminal;
        self.status_message = format!("Created {} terminal.", profile.display_title());
    }
}

fn encoding_id(enc: TextEncoding) -> &'static str {
    match enc {
        TextEncoding::Utf8 => "utf8",
        TextEncoding::Utf8Bom => "utf8bom",
        TextEncoding::Utf16Le => "utf16le",
        TextEncoding::Utf16Be => "utf16be",
        TextEncoding::Windows1252 => "windows1252",
    }
}

fn parse_encoding(id: &str) -> Option<TextEncoding> {
    match id {
        "utf8" => Some(TextEncoding::Utf8),
        "utf8bom" => Some(TextEncoding::Utf8Bom),
        "utf16le" => Some(TextEncoding::Utf16Le),
        "utf16be" => Some(TextEncoding::Utf16Be),
        "windows1252" => Some(TextEncoding::Windows1252),
        _ => None,
    }
}
