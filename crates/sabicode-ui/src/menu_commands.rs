//! Workbench commands behind the menu bar that live nowhere else: line / multi-cursor editing, find and replace
//! in the editor, go to line / symbol / change, layout, themes, terminal and Help. Ported from
//! `editorExtensions` actions, `gotoLineQuickAccess.ts`, `symbolsQuickAccess.ts`, `themes.contribution.ts`,
//! `editorCommands.ts`, `terminalActions.ts` and `helpActions.ts` under `reference/vscode/src/vs`.

use gpui::{Context, MouseButton, PromptButton, PromptLevel, SharedString, div, prelude::*, px};
use sabicode_core::{ConfigTarget, paths, score_item_fuzzy};
use sabicode_editor::EditorTab;
use sabicode_lsp::WorkspaceSymbol;
use sabicode_terminal::ShellProfile;
use sabicode_theme::ColorThemeContribution;

use crate::palette::{tc, tca};
use crate::{ActivityView, InputFocus, PanelTab, QuickInputMode, SabiWorkbench, codicon, codicons, vscode_layout, webview_view};

const REPOSITORY: &str = "https://github.com/RaymonDev/sabicode";

/// Height of the breadcrumbs bar, which grows to hold the find widget.
pub(crate) fn find_bar_height(tab: &EditorTab) -> f32 {
    match (tab.find_open, tab.replace_open) {
        (false, _) => vscode_layout::BREADCRUMBS_HEIGHT_PX,
        (true, false) => 34.0,
        (true, true) => 62.0,
    }
}

impl SabiWorkbench {
    /// Runs `id` if it is one of these commands.
    pub(crate) fn menu_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            // Lines and cursors
            "editor.action.copyLinesUpAction" => self.with_text_editor(|t| t.copy_lines(false)),
            "editor.action.copyLinesDownAction" => self.with_text_editor(|t| t.copy_lines(true)),
            "editor.action.moveLinesUpAction" => self.with_text_editor(|t| t.move_lines(false)),
            "editor.action.moveLinesDownAction" => self.with_text_editor(|t| t.move_lines(true)),
            "editor.action.duplicateSelection" => self.with_text_editor(EditorTab::duplicate_selection),
            "editor.action.insertCursorAbove" => self.with_text_editor(|t| t.add_cursor_vertical(false)),
            "editor.action.insertCursorBelow" => self.with_text_editor(|t| t.add_cursor_vertical(true)),
            "editor.action.insertCursorAtEndOfEachLineSelected" => self.with_text_editor(EditorTab::add_cursors_to_line_ends),
            "editor.action.addSelectionToPreviousFindMatch" => self.with_text_editor(EditorTab::add_cursor_previous_occurrence),
            "editor.action.selectHighlights" | "editor.action.changeAll" => self.with_text_editor(EditorTab::select_all_occurrences),
            "editor.action.blockComment" => self.with_text_editor(EditorTab::toggle_block_comment),
            "editor.action.jumpToBracket" => self.with_text_editor(EditorTab::jump_to_bracket),
            // Find and replace
            "editor.action.startFindReplaceAction" => {
                let mut focus = None;
                self.with_text_editor(|t| {
                    t.seed_find_from_selection();
                    t.find_open = true;
                    t.replace_open = true;
                    focus = Some(if t.find_query.is_empty() { InputFocus::EditorFind } else { InputFocus::EditorReplace });
                });
                if let Some(focus) = focus {
                    self.input_focus = focus;
                }
            }
            "editor.action.previousMatchFindAction" => {
                self.with_text_editor(|t| {
                    t.find_previous();
                });
            }
            "editor.action.replaceOne" => {
                self.with_text_editor(|t| {
                    t.replace_one();
                });
            }
            "editor.action.replaceAll" => {
                let mut count = 0;
                self.with_text_editor(|t| count = t.replace_all());
                self.status_message = match count {
                    0 => "No results.".into(),
                    1 => "Replaced 1 occurrence.".into(),
                    n => format!("Replaced {n} occurrences."),
                };
            }
            // Navigation
            "workbench.action.navigateBack" => self.nav_go(false),
            "workbench.action.navigateForward" => self.nav_go(true),
            "workbench.action.navigateToLastEditLocation" => self.nav_last_edit(),
            "workbench.action.gotoLine" => self.open_quick_input_with(":"),
            "workbench.action.showAllSymbols" => self.open_quick_input_with("#"),
            "editor.action.marker.prevInFiles" => self.goto_problem(false),
            "workbench.action.editor.nextChange" | "workbench.action.editor.previousChange" => {
                let forward = id == "workbench.action.editor.nextChange";
                let mut found = false;
                self.with_text_editor(|t| found = t.go_to_change(forward));
                if !found {
                    self.status_message = "No changes in this file.".into();
                }
            }
            // Views
            "workbench.view.search" => {
                self.show_view(ActivityView::Search);
                self.input_focus = InputFocus::SearchQuery;
            }
            "workbench.view.debug" => self.show_view(ActivityView::RunAndDebug),
            "workbench.action.output.toggleOutput" => self.toggle_panel_tab(PanelTab::Output, InputFocus::Editor),
            "workbench.debug.action.toggleRepl" => self.toggle_panel_tab(PanelTab::DebugConsole, InputFocus::DebugConsole),
            "workbench.action.toggleFullScreen" => {
                if let Some(window) = self.files.window {
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, _| window.toggle_fullscreen());
                    });
                }
            }
            "workbench.action.toggleStatusbarVisibility" => {
                let visible = self.status_bar_visible();
                self.write_user_setting("workbench.statusBar.visible", serde_json::json!(!visible));
            }
            // Editor groups
            "workbench.action.editorLayoutSingle" => self.join_editor_groups(),
            "workbench.action.editorLayoutTwoColumns" => {
                if !self.split_editor_active {
                    self.split_editor_right();
                }
            }
            "workbench.action.focusFirstEditorGroup" => self.focus_group(0),
            "workbench.action.focusSecondEditorGroup" => {
                if self.split_editor_active {
                    self.focus_group(1);
                } else {
                    self.split_editor_right();
                }
            }
            "workbench.action.focusNextGroup" | "workbench.action.focusPreviousGroup" => {
                self.focus_group(1 - self.focused_group.min(1));
            }
            // Run
            "workbench.action.debug.configure" => self.open_launch_json(),
            "workbench.action.debug.continue" => {
                if self.debug_state_label() == "stopped" {
                    self.debug_start(false);
                }
            }
            "workbench.debug.viewlet.action.enableAllBreakpoints" => self.change_all_breakpoints(Some(true)),
            "workbench.debug.viewlet.action.disableAllBreakpoints" => self.change_all_breakpoints(Some(false)),
            "workbench.debug.viewlet.action.removeAllBreakpoints" => self.change_all_breakpoints(None),
            "debug.installAdditionalDebuggers" => {
                self.show_view(ActivityView::Extensions);
                self.input_focus = InputFocus::ExtensionsSearch;
                self.ext.query = "debugger".into();
                self.ext_search(false, cx);
            }
            // Terminal
            "workbench.action.terminal.runActiveFile" => match self.active_tab().and_then(|t| t.file_path.clone()) {
                Some(path) => {
                    self.show_terminal();
                    let profile = self.terminal_service.active_session().map(|s| s.profile);
                    let text = shell_path(&path.to_string_lossy(), profile.unwrap_or(ShellProfile::default_for_os()));
                    self.run_in_terminal(&text);
                }
                None => self.status_message = "Only files on disk can be run in the terminal.".into(),
            },
            "workbench.action.terminal.runSelectedText" => {
                if let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) {
                    let text = match tab.primary_cursor().is_empty() {
                        true => tab.selection_text_for_clipboard().trim().to_string(),
                        false => tab.selection_text_for_clipboard().replace("\r\n", "\n"),
                    };
                    self.show_terminal();
                    self.run_in_terminal(&text);
                }
            }
            // Preferences
            "workbench.action.selectTheme" => self.open_theme_picker(),
            // Help
            "workbench.action.openDocumentationUrl" => webview_view::open_external(&format!("{REPOSITORY}#readme")),
            "update.showCurrentReleaseNotes" => webview_view::open_external(&format!("{REPOSITORY}/releases/latest")),
            "workbench.action.openIssueReporter" => webview_view::open_external(&format!("{REPOSITORY}/issues/new")),
            "workbench.action.openLicenseUrl" => webview_view::open_external(&format!("{REPOSITORY}/blob/main/LICENSE")),
            "workbench.action.showAboutDialog" => self.show_about(cx),
            _ => return false,
        }
        true
    }

    /// Runs `f` on the active text editor (not on a webview).
    fn with_text_editor(&mut self, f: impl FnOnce(&mut EditorTab)) {
        if let Some(tab) = self.active_tab_mut().filter(|t| t.webview.is_none()) {
            f(tab);
        }
    }

    fn show_view(&mut self, view: ActivityView) {
        self.active_activity = view;
        self.sidebar_visible = true;
    }

    fn toggle_panel_tab(&mut self, tab: PanelTab, focus: InputFocus) {
        if self.panel_visible && self.active_panel_tab == tab {
            self.panel_visible = false;
            self.input_focus = InputFocus::Editor;
        } else {
            self.panel_visible = true;
            self.active_panel_tab = tab;
            self.input_focus = focus;
        }
    }

    pub(crate) fn status_bar_visible(&self) -> bool {
        self.config.get_bool("workbench.statusBar.visible").unwrap_or(true)
    }

    /// Writes a user setting to `settings.json`, keeping its comments, and applies it.
    pub(crate) fn write_user_setting(&mut self, key: &str, value: serde_json::Value) -> bool {
        let Some(path) = paths::user_settings_path() else { return false };
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        let updated = sabicode_core::set_jsonc_property(&current, key, &value);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, &updated) {
            self.status_message = format!("Could not write settings.json: {e}");
            return false;
        }
        // Keep an open settings.json editor in sync.
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
            if tab.file_path.as_deref() == Some(path.as_path()) && !tab.buffer.is_dirty() {
                tab.buffer = sabicode_buffer::TextBuffer::from_text(&updated);
            }
        }
        let _ = self.config.load_jsonc(ConfigTarget::User, &updated);
        true
    }

    // ----------------------------------------------------------------------------------------------
    // Editor groups
    // ----------------------------------------------------------------------------------------------

    fn focus_group(&mut self, group: usize) {
        if group == 0 || self.split_editor_active {
            self.focused_group = group;
            self.input_focus = InputFocus::Editor;
        }
    }

    /// Moves the second group's editors into the first. A file open in both keeps the editor with unsaved
    /// changes (both, if both have them).
    fn join_editor_groups(&mut self) {
        if !self.split_editor_active {
            return;
        }
        let active = self.active_tab().map(|t| t.id);
        let mut active_path = None;
        for tab in std::mem::take(&mut self.split_tabs) {
            if Some(tab.id) == active {
                active_path = Some((tab.id, tab.file_path.clone()));
            }
            let same = self.tabs.iter_mut().find(|t| tab.file_path.is_some() && t.file_path == tab.file_path);
            match same {
                Some(t) if !tab.is_dirty() => t.cursors = tab.cursors,
                Some(t) if !t.is_dirty() => *t = tab,
                _ => self.tabs.push(tab),
            }
        }
        self.split_editor_active = false;
        self.active_split_tab_idx = 0;
        self.focused_group = 0;
        if let Some((id, path)) = active_path {
            let by_id = self.tabs.iter().position(|t| t.id == id);
            let by_path = || self.tabs.iter().position(|t| path.is_some() && t.file_path == path);
            if let Some(i) = by_id.or_else(by_path) {
                self.active_tab_idx = i;
            }
        }
        self.input_focus = InputFocus::Editor;
    }

    // ----------------------------------------------------------------------------------------------
    // Quick input: `:` line, `#` workspace symbol, color theme
    // ----------------------------------------------------------------------------------------------

    fn open_quick_input_with(&mut self, query: &str) {
        self.open_quick_input(false);
        self.quick_input_query = query.to_string();
    }

    /// `:line[:column]` (`parsePosition`): 0-based line and column, negative lines count from the end.
    fn goto_line_target(&self) -> Option<(usize, usize)> {
        let tab = self.active_tab().filter(|t| t.webview.is_none())?;
        parse_position(self.quick_input_query.trim().strip_prefix(':')?, tab.buffer.len_lines())
    }

    pub(crate) fn goto_line_label(&self) -> String {
        let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) else {
            return "Open a text editor first to go to a line.".into();
        };
        match self.goto_line_target() {
            Some((line, 0)) => format!("Press 'Enter' to go to line {}.", line + 1),
            Some((line, column)) => format!("Press 'Enter' to go to line {} at column {}.", line + 1, column + 1),
            None => format!("Type a line number to go to (from 1 to {}).", tab.buffer.len_lines()),
        }
    }

    pub(crate) fn accept_goto_line(&mut self) {
        let target = self.goto_line_target();
        self.close_quick_input();
        if let Some((line, column)) = target
            && let Some(tab) = self.active_tab_mut()
        {
            tab.break_undo_group();
            tab.reveal_line_column(line, column);
        }
    }

    pub(crate) fn filtered_workspace_symbols(&self) -> Vec<&WorkspaceSymbol> {
        let q = self.quick_input_query.trim_start().strip_prefix('#').unwrap_or("").trim();
        let symbols = &self.lsp_engine.workspace_symbols;
        if q.is_empty() {
            return symbols.iter().take(100).collect();
        }
        let mut ranked: Vec<(i32, &WorkspaceSymbol)> = symbols
            .iter()
            .filter_map(|s| {
                let score = score_item_fuzzy(&s.name, Some(&s.relative_path), None, q, true).score;
                (score > 0).then_some((score, s))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0));
        ranked.into_iter().take(100).map(|(_, s)| s).collect()
    }

    pub(crate) fn accept_workspace_symbol(&mut self) {
        let target = self
            .filtered_workspace_symbols()
            .get(self.quick_input_selected_idx)
            .map(|s| (s.file_path.clone(), s.line, s.column));
        self.close_quick_input();
        if let Some((path, line, column)) = target {
            self.open_file_at_location(&path, line, column);
        }
    }

    fn open_theme_picker(&mut self) {
        let mut themes = if self.ext.roots.is_empty() {
            sabicode_theme::list_color_themes_in(&sabicode_theme::builtin_extension_roots())
        } else {
            self.available_color_themes()
        };
        themes.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
        themes.dedup_by(|a, b| a.label == b.label);
        let current = themes.iter().position(|t| t.id == self.color_theme_setting || t.label == self.color_theme_setting);
        self.theme_pick = themes;
        self.open_quick_input(false);
        self.quick_input_mode = QuickInputMode::Theme;
        self.quick_input_selected_idx = current.unwrap_or(0);
    }

    pub(crate) fn themes_filtered(&self) -> Vec<&ColorThemeContribution> {
        let q = self.quick_input_query.trim().to_lowercase();
        self.theme_pick.iter().filter(|t| q.is_empty() || t.label.to_lowercase().contains(&q)).collect()
    }

    pub(crate) fn accept_theme(&mut self) {
        let picked = self.themes_filtered().get(self.quick_input_selected_idx).map(|t| t.id.clone());
        self.close_quick_input();
        if let Some(id) = picked {
            self.set_color_theme(&id);
        }
    }

    fn close_quick_input(&mut self) {
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query.clear();
        self.input_focus = InputFocus::Editor;
    }

    /// Rows of the `:`, `#` and theme pickers. `None` when another picker is open.
    pub(crate) fn render_menu_pick_rows(&self, cx: &mut Context<Self>) -> Option<Vec<gpui::Div>> {
        type Row = (Option<&'static str>, String, String);
        let query = self.quick_input_query.trim_start();
        let (rows, accept): (Vec<Row>, fn(&mut Self)) = match self.quick_input_mode {
            QuickInputMode::Theme => {
                let rows = self.themes_filtered().into_iter().map(|t| {
                    let kind = match t.ui_theme.as_str() {
                        "vs" => "light",
                        "hc-black" | "hc-light" => "high contrast",
                        _ => "dark",
                    };
                    (None, t.label.clone(), kind.to_string())
                });
                (rows.collect(), Self::accept_theme)
            }
            QuickInputMode::Default if query.starts_with(':') => {
                (vec![(None, self.goto_line_label(), String::new())], Self::accept_goto_line)
            }
            QuickInputMode::Default if query.starts_with('#') => {
                let rows = self.filtered_workspace_symbols().into_iter();
                let rows = rows.map(|s| (Some(s.kind.codicon()), s.name.clone(), s.relative_path.clone()));
                (rows.collect(), Self::accept_workspace_symbol)
            }
            _ => return None,
        };
        let selected = self.quick_input_selected_idx;
        // The list shows 14 rows, scrolled to keep the selected one visible.
        let first = (selected + 1).saturating_sub(14);
        let background = self.c("quickInput.background", 0x222222);
        if rows.is_empty() {
            return Some(vec![
                div()
                    .h(px(22.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .text_size(px(13.0))
                    .text_color(tc(0x9D9D9D))
                    .child("No matching results"),
            ]);
        }
        let rows = rows.into_iter().enumerate().skip(first).take(14).map(|(idx, (icon, label, detail))| {
            let is_selected = idx == selected;
            div()
                .h(px(22.0))
                .w_full()
                .px(px(10.0))
                .rounded(px(2.0))
                .bg(if is_selected { tc(0x04395E) } else { background })
                .text_color(if is_selected { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
                .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .text_size(px(13.0))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.quick_input_selected_idx = idx;
                        accept(this);
                        cx.notify();
                    }),
                )
                .children(icon.map(|i| codicon(i, 16.0)))
                .child(SharedString::from(label))
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(px(11.0))
                        .text_color(tc(0x9D9D9D))
                        .child(SharedString::from(detail)),
                )
        });
        Some(rows.collect())
    }

    // ----------------------------------------------------------------------------------------------
    // Focused text field (Edit > Paste, Ctrl+V)
    // ----------------------------------------------------------------------------------------------

    fn focused_input_mut(&mut self) -> Option<&mut String> {
        if self.quick_input_open {
            return Some(&mut self.quick_input_query);
        }
        match self.input_focus {
            InputFocus::SearchQuery => Some(&mut self.search_pattern.pattern),
            InputFocus::SearchReplace => Some(&mut self.search_replace_text),
            InputFocus::EditorFind => self.active_tab_mut().map(|t| &mut t.find_query),
            InputFocus::EditorReplace => self.active_tab_mut().map(|t| &mut t.replace_text),
            InputFocus::ScmCommitMessage => Some(&mut self.git_commit_message),
            InputFocus::ExtensionsSearch => Some(&mut self.ext.query),
            InputFocus::DebugConsole => Some(&mut self.dbg.console_input),
            InputFocus::DebugWatch => Some(&mut self.dbg.watch_input),
            InputFocus::ExplorerInput => self.explorer.edit.as_mut().map(|e| &mut e.text),
            InputFocus::SettingsSearch => Some(&mut self.settings_ui.query),
            InputFocus::SettingsValue => self.settings_ui.editing.as_mut().map(|(_, t)| t),
            InputFocus::Editor | InputFocus::QuickInput | InputFocus::Terminal | InputFocus::Explorer => None,
        }
    }

    /// Pastes into the terminal or the text field with the focus; false = the editor has it.
    pub(crate) fn paste_into_focused_input(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.input_focus == InputFocus::Terminal && !self.quick_input_open {
            if let Some(s) = self.terminal_service.active_session_mut() {
                s.paste(text);
            }
            return true;
        }
        let replace_selected = std::mem::take(&mut self.quick_input_select_all);
        let Some(input) = self.focused_input_mut() else { return false };
        if replace_selected {
            input.clear();
        }
        // The fields are single-line.
        input.push_str(&text.lines().collect::<Vec<_>>().join(" "));
        if self.quick_input_open {
            self.quick_input_selected_idx = 0;
            return true;
        }
        match self.input_focus {
            InputFocus::SearchQuery => self.run_workspace_search(),
            InputFocus::EditorFind => self.with_text_editor(|t| {
                t.find_next();
            }),
            InputFocus::ExtensionsSearch => self.ext_search(false, cx),
            _ => {}
        }
        true
    }

    // ----------------------------------------------------------------------------------------------
    // Terminal and Help
    // ----------------------------------------------------------------------------------------------

    fn run_in_terminal(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(s) = self.terminal_service.active_session_mut() {
            s.paste(text);
            s.write(b"\r");
        }
    }

    /// Help > About: product, version and system, which Copy puts on the clipboard.
    fn show_about(&mut self, cx: &mut Context<Self>) {
        let Some(window) = self.files.window else { return };
        let mut detail = format!("Version: {}", env!("CARGO_PKG_VERSION"));
        if let Some(commit) = option_env!("GITHUB_SHA") {
            detail.push_str(&format!("\nCommit: {commit}"));
        }
        detail.push_str(&format!("\nOS: {} {}", std::env::consts::OS, std::env::consts::ARCH));
        detail.push_str("\n\nForged in Rust. A port of Visual Studio Code.");
        // A cancel button lets Escape close the dialog.
        let buttons = [PromptButton::cancel("OK"), PromptButton::new("Copy")];
        cx.spawn(async move |_, cx| {
            let Ok(answer) = cx.update_window(window, |_, window, cx| {
                window.prompt(PromptLevel::Info, "SabiCode", Some(&detail), &buttons, cx)
            }) else {
                return;
            };
            if answer.await == Ok(1) {
                let _ = cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(format!("SabiCode\n{detail}"))));
            }
        })
        .detach();
    }

    // ----------------------------------------------------------------------------------------------
    // Find widget
    // ----------------------------------------------------------------------------------------------

    /// In-editor find widget (`findWidget.css`), with the replace row when it is expanded.
    pub(crate) fn render_find_widget(&self, group_idx: usize, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let focused_group = self.focused_group == group_idx;
        let input = |text: &str, placeholder: &'static str, focus: InputFocus, cx: &mut Context<Self>| {
            let focused = focused_group && self.input_focus == focus;
            div()
                .w(px(180.0))
                .h(px(22.0))
                .px(px(6.0))
                .bg(tc(0x313131))
                .border_1()
                .border_color(if focused { self.c("focusBorder", 0x0078D4) } else { tc(0x3C3C3C) })
                .rounded(px(2.0))
                .flex()
                .items_center()
                .overflow_hidden()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focused_group = group_idx;
                        this.input_focus = focus;
                        cx.notify();
                    }),
                )
                .child(if text.is_empty() {
                    div().text_color(tc(0x868686)).child(placeholder)
                } else {
                    div().child(SharedString::from(text.to_string()))
                })
        };
        let button = |icon: &'static str, id: &'static str, cx: &mut Context<Self>| {
            div()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                .child(codicon(icon, 14.0))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focused_group = group_idx;
                        this.execute_command(id, None, cx);
                        cx.notify();
                    }),
                )
        };
        let row = || div().h(px(26.0)).flex().flex_row().items_center().gap(px(4.0));
        let expanded = tab.replace_open;
        div()
            .mt(px(3.0))
            .px(px(6.0))
            .bg(tc(0x202020))
            .border_1()
            .border_color(tc(0x454545))
            .rounded(px(4.0))
            .text_color(tc(0xCCCCCC))
            .flex()
            .flex_col()
            .child(
                row()
                    .child(
                        div()
                            .w(px(18.0))
                            .h(px(20.0))
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                            .child(codicon(if expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 14.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.focused_group = group_idx;
                                    this.with_text_editor(|t| t.replace_open = !expanded);
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(input(&tab.find_query, "Find", InputFocus::EditorFind, cx))
                    .child(button(codicons::ARROW_LEFT, "editor.action.previousMatchFindAction", cx))
                    .child(button(codicons::ARROW_RIGHT, "editor.action.nextMatchFindAction", cx))
                    .child(button(codicons::CLOSE, "closeFindWidget", cx)),
            )
            .children(expanded.then(|| {
                row()
                    .pl(px(22.0))
                    .child(input(&tab.replace_text, "Replace", InputFocus::EditorReplace, cx))
                    .child(button(codicons::REPLACE, "editor.action.replaceOne", cx))
                    .child(button(codicons::REPLACE_ALL, "editor.action.replaceAll", cx))
            }))
    }
}

/// `parsePosition` of `gotoLineQuickAccess.ts`: `12`, `12:5`, `12,5`, `-1` (last line); 0-based.
fn parse_position(value: &str, line_count: usize) -> Option<(usize, usize)> {
    let mut numbers = value.split([',', ':', '#']).map_while(|p| p.trim().parse::<i64>().ok());
    let line = numbers.next().filter(|n| *n != 0)?;
    let line = if line > 0 { line } else { line_count as i64 + 1 + line };
    let line = line.clamp(1, line_count.max(1) as i64) as usize - 1;
    let column = numbers.next().filter(|c| *c > 0).unwrap_or(1) as usize - 1;
    Some((line, column))
}

/// A file path ready to run in a shell (`preparePathForShell`).
fn shell_path(path: &str, profile: ShellProfile) -> String {
    if profile == ShellProfile::PowerShell {
        return match path.contains([' ', '\'', '(', ')', '&', ';', ',', '$', '`', '@', '{', '}']) {
            true => format!("& '{}'", path.replace('\'', "''")),
            false => path.to_string(),
        };
    }
    if cfg!(windows) {
        return if path.contains([' ', '&', '(', ')', '^']) { format!("\"{path}\"") } else { path.to_string() };
    }
    let plain = |c: char| c.is_alphanumeric() || "/._-+:@%=".contains(c);
    if path.chars().all(plain) { path.to_string() } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_column() {
        assert_eq!(parse_position("12", 100), Some((11, 0)));
        assert_eq!(parse_position("12:5", 100), Some((11, 4)));
        assert_eq!(parse_position("12,5", 100), Some((11, 4)));
        assert_eq!(parse_position("-1", 100), Some((99, 0)));
        assert_eq!(parse_position("500", 100), Some((99, 0)));
        assert_eq!(parse_position("12:", 100), Some((11, 0)));
        assert_eq!(parse_position("", 100), None);
        assert_eq!(parse_position("0", 100), None);
        assert_eq!(parse_position("abc", 100), None);
    }

    #[test]
    fn paths_are_quoted_for_the_shell() {
        assert_eq!(shell_path(r"C:\a\b.ps1", ShellProfile::PowerShell), r"C:\a\b.ps1");
        assert_eq!(shell_path(r"C:\a b\it's.ps1", ShellProfile::PowerShell), r"& 'C:\a b\it''s.ps1'");
        if !cfg!(windows) {
            assert_eq!(shell_path("/a/b.sh", ShellProfile::PosixSh), "/a/b.sh");
            assert_eq!(shell_path("/a b/it's.sh", ShellProfile::PosixSh), r"'/a b/it'\''s.sh'");
        }
    }
}
