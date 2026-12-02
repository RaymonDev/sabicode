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

/// Height of the breadcrumbs bar (the find widget floats over the top-right of the editor canvas).
pub(crate) fn find_bar_height(_tab: &EditorTab) -> f32 {
    vscode_layout::BREADCRUMBS_HEIGHT_PX
}

impl SabiWorkbench {
    /// Runs `id` if it is one of these commands.
    pub(crate) fn menu_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            // Lines and cursors
            "cursorWordLeft" => self.with_text_editor(|t| t.move_word_left(false)),
            "cursorWordRight" => self.with_text_editor(|t| t.move_word_right(false)),
            "cursorWordLeftSelect" => self.with_text_editor(|t| t.move_word_left(true)),
            "cursorWordRightSelect" => self.with_text_editor(|t| t.move_word_right(true)),
            "deleteWordLeft" => self.with_text_editor(EditorTab::delete_word_left),
            "deleteWordRight" => self.with_text_editor(EditorTab::delete_word_right),
            "editor.action.indentLines" => self.with_text_editor(EditorTab::indent_lines),
            "editor.action.outdentLines" | "outdent" => self.with_text_editor(EditorTab::outdent_lines),
            "editor.action.deleteLines" => self.with_text_editor(EditorTab::delete_lines),
            "editor.action.insertLineAfter" => self.with_text_editor(EditorTab::insert_line_below),
            "editor.action.insertLineBefore" => self.with_text_editor(EditorTab::insert_line_above),
            "expandLineSelection" => self.with_text_editor(EditorTab::select_line),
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
            "editor.action.indentationToSpaces" => self.command_convert_indentation(true),
            "editor.action.indentationToTabs" => self.command_convert_indentation(false),
            "editor.action.detectIndentation" => self.command_detect_indentation(),
            "editor.action.changeIndentation" => self.open_indentation_picker(),
            "workbench.action.editor.changeEOL" => self.open_eol_picker(),
            "workbench.action.editor.changeEncoding" => self.open_encoding_picker(),
            "workbench.action.editor.changeLanguageMode" => self.open_language_picker(),
            "editor.action.trimTrailingWhitespace" => {
                let mut trimmed = 0usize;
                self.with_text_editor(|t| trimmed = t.trim_trailing_whitespace());
                self.status_message = match trimmed {
                    0 => "No trailing whitespace found.".into(),
                    1 => "Trimmed trailing whitespace on 1 line.".into(),
                    n => format!("Trimmed trailing whitespace on {n} lines."),
                };
            }
            "editor.action.sortLinesAscending" => self.with_text_editor(|t| t.sort_lines(true)),
            "editor.action.sortLinesDescending" => self.with_text_editor(|t| t.sort_lines(false)),
            "editor.action.joinLines" => self.with_text_editor(EditorTab::join_lines),
            "editor.action.transformToUppercase" => {
                self.with_text_editor(|t| t.transform_case(sabicode_editor::CaseTransform::Uppercase));
            }
            "editor.action.transformToLowercase" => {
                self.with_text_editor(|t| t.transform_case(sabicode_editor::CaseTransform::Lowercase));
            }
            "editor.action.transformToTitlecase" => {
                self.with_text_editor(|t| t.transform_case(sabicode_editor::CaseTransform::TitleCase));
            }
            "jumpToNextSnippetPlaceholder" => self.with_text_editor(|t| { t.snippet_next(); }),
            "jumpToPrevSnippetPlaceholder" => self.with_text_editor(|t| { t.snippet_prev(); }),
            "leaveSnippet" => self.with_text_editor(|t| { t.cancel_snippet(); }),
            "notifications.showList" => {
                self.notifications_open = !self.notifications_open;
            }
            // Find and replace
            "editor.action.startFindReplaceAction" => {
                let mut focus = None;
                let mut find_q = String::new();
                let mut rep_q = String::new();
                self.with_text_editor(|t| {
                    t.seed_find_from_selection();
                    t.find_open = true;
                    t.replace_open = true;
                    find_q = t.find_query.clone();
                    rep_q = t.replace_text.clone();
                    focus = Some(if t.find_query.is_empty() { InputFocus::EditorFind } else { InputFocus::EditorReplace });
                });
                if let Some(focus) = focus {
                    self.input_focus = focus;
                    if focus == InputFocus::EditorFind {
                        self.input_cursors.select_all(InputFocus::EditorFind, &find_q);
                    } else {
                        self.input_cursors.select_all(InputFocus::EditorReplace, &rep_q);
                    }
                }
            }
            "toggleFindCaseSensitive" => {
                self.with_text_editor(|t| {
                    t.find_options.match_case = !t.find_options.match_case;
                    t.find_select_nearest();
                });
            }
            "toggleFindWholeWord" => {
                self.with_text_editor(|t| {
                    t.find_options.whole_word = !t.find_options.whole_word;
                    t.find_select_nearest();
                });
            }
            "toggleFindRegex" => {
                self.with_text_editor(|t| {
                    t.find_options.is_regex = !t.find_options.is_regex;
                    t.find_select_nearest();
                });
            }
            "toggleFindInSelection" => {
                self.with_text_editor(|t| {
                    t.toggle_find_in_selection();
                    t.find_select_nearest();
                });
            }
            "togglePreserveCase" => {
                self.with_text_editor(|t| {
                    t.find_options.preserve_case = !t.find_options.preserve_case;
                });
            }
            "toggleSearchCaseSensitive" => {
                self.search_pattern.is_case_sensitive = !self.search_pattern.is_case_sensitive;
                self.run_workspace_search(cx);
            }
            "toggleSearchWholeWord" => {
                self.search_pattern.is_word_match = !self.search_pattern.is_word_match;
                self.run_workspace_search(cx);
            }
            "toggleSearchRegex" => {
                self.search_pattern.is_reg_exp = !self.search_pattern.is_reg_exp;
                self.run_workspace_search(cx);
            }
            "toggleSearchPreserveCase" => {
                self.search_pattern.preserve_case = !self.search_pattern.preserve_case;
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
            "workbench.action.files.compareActiveFileWithSaved" => self.compare_active_file_with_saved(),
            "workbench.action.editor.nextChange" | "workbench.action.editor.previousChange" => {
                let forward = id == "workbench.action.editor.nextChange";
                if !self.diff_navigate(forward) {
                    let mut found = false;
                    self.with_text_editor(|t| found = t.go_to_change(forward));
                    if !found {
                        self.status_message = "No changes in this file.".into();
                    }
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

    /// Runs `f` on the active editable text editor (not on a webview or read-only staged diff).
    fn with_text_editor(&mut self, f: impl FnOnce(&mut EditorTab)) {
        if let Some(tab) = self
            .active_tab_mut()
            .filter(|t| t.webview.is_none() && t.special.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
        {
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
                tab.buffer.replace_all_text(&updated);
                tab.disk_stamp = sabicode_editor::read_disk_stamp(&path);
                tab.clamp_cursors();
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

    /// Moves the second group's editors into the first. A file open in both keeps one editor: the first
    /// group's when both views share a buffer or the moved one has no unsaved changes, else the one with
    /// unsaved changes (both, if both have them). A diff and a plain editor of the same file are different
    /// editors.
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
            let same = self.tabs.iter_mut().find(|t| {
                let same_source = t.buffer.ptr_eq(&tab.buffer)
                    || (tab.file_path.is_some() && t.file_path == tab.file_path);
                same_source && t.diff.is_some() == tab.diff.is_some() && t.title == tab.title
            });
            match same {
                Some(t) if t.buffer.ptr_eq(&tab.buffer) || !tab.is_dirty() => t.cursors = tab.cursors,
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

    pub(crate) fn open_quick_input_with(&mut self, query: &str) {
        self.open_quick_input(false);
        self.quick_input_query = query.to_string();
        self.input_cursors.set_end(InputFocus::QuickInput, &self.quick_input_query);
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
    // Focused text field (Copy, Cut, Paste, Select All)
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn active_text_input_focus(&self) -> Option<InputFocus> {
        if self.quick_input_open {
            return Some(InputFocus::QuickInput);
        }
        match self.input_focus {
            InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer => None,
            other => Some(other),
        }
    }

    fn focused_input_ref(&self, focus: InputFocus) -> Option<&str> {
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
            InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer => None,
        }
    }

    fn focused_input_mut(&mut self, focus: InputFocus) -> Option<&mut String> {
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
            InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer => None,
        }
    }

    fn after_focused_input_changed(&mut self, focus: InputFocus, cx: &mut Context<Self>) {
        match focus {
            InputFocus::QuickInput => {
                self.quick_input_selected_idx = 0;
            }
            InputFocus::SearchQuery | InputFocus::SearchInclude | InputFocus::SearchExclude => {
                self.run_workspace_search(cx);
            }
            InputFocus::EditorFind => self.with_text_editor(|t| {
                t.find_select_nearest();
            }),
            InputFocus::ExtensionsSearch => self.ext_search(false, cx),
            InputFocus::ExplorerInput => {
                if let Some(e) = self.explorer.edit.as_mut() {
                    e.selection = None;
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

    pub(crate) fn select_all_in_focused_input(&mut self) -> bool {
        let Some(focus) = self.active_text_input_focus() else { return false };
        let Some(text) = self.focused_input_ref(focus).map(str::to_owned) else { return false };
        self.input_cursors.select_all(focus, &text);
        if focus == InputFocus::ExplorerInput
            && let Some(e) = self.explorer.edit.as_mut()
        {
            e.selection = None;
        }
        true
    }

    pub(crate) fn copy_from_focused_input(&self) -> Option<String> {
        let focus = self.active_text_input_focus()?;
        let text = self.focused_input_ref(focus)?;
        let cur = self.input_cursors.get(focus, text);
        crate::text_input::copy_selection(text, cur)
    }

    pub(crate) fn cut_from_focused_input(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let focus = self.active_text_input_focus()?;
        let text_len_snap = self.focused_input_ref(focus)?.to_owned();
        let mut cur = self.input_cursors.get(focus, &text_len_snap);
        let input = self.focused_input_mut(focus)?;
        let removed = crate::text_input::cut_selection(input, &mut cur)?;
        self.input_cursors.set(focus, cur);
        self.after_focused_input_changed(focus, cx);
        Some(removed)
    }

    /// Pastes into the terminal or the text field with the focus; false = the editor has it.
    pub(crate) fn paste_into_focused_input(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.input_focus == InputFocus::Terminal && !self.quick_input_open {
            if let Some(s) = self.terminal_service.active_session_mut() {
                s.paste(text);
            }
            return true;
        }
        let Some(focus) = self.active_text_input_focus() else { return false };
        let snap = match self.focused_input_ref(focus) {
            Some(s) => s.to_owned(),
            None => return false,
        };
        let mut cur = if std::mem::take(&mut self.quick_input_select_all) && focus == InputFocus::QuickInput {
            crate::text_input::TextCursor::select_all(&snap)
        } else {
            self.input_cursors.get(focus, &snap)
        };
        let multiline = focus == InputFocus::ScmCommitMessage;
        let Some(input) = self.focused_input_mut(focus) else { return false };
        crate::text_input::insert_paste(input, &mut cur, text, multiline);
        self.input_cursors.set(focus, cur);
        self.after_focused_input_changed(focus, cx);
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
    // Floating In-Editor Find & Replace widget (`findWidget.css`)
    // ----------------------------------------------------------------------------------------------

    /// Floating top-right in-editor find widget with Match Case, Whole Word, Regex, Find in Selection,
    /// Preserve Case, live match counter (`"3 of 14"` / `"No results"`), and regex error validation.
    pub(crate) fn render_find_widget(&self, group_idx: usize, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let focused_group = self.focused_group == group_idx;
        let opts = tab.find_options;
        let (cur_match, total_matches, regex_err) = tab.find_status();
        let has_error = regex_err.is_some();
        let widget_bg = self.c("editorWidget.background", 0x202020);
        let widget_border = self.c("editorWidget.border", 0x454545);
        let widget_fg = self.c("editorWidget.foreground", 0xCCCCCC);
        let input_bg = self.c("input.background", 0x313131);
        let input_border = self.c("input.border", 0x3C3C3C);
        let focus_border = self.c("focusBorder", 0x0078D4);
        let error_border = self.c("inputValidation.errorBorder", 0xBE1100);
        let error_bg = self.c("inputValidation.errorBackground", 0x5A1D1D);
        let error_fg = self.c("inputValidation.errorForeground", 0xF48771);
        let opt_active_bg = self.c("inputOption.activeBackground", 0x2489DB);
        let opt_active_border = self.c("inputOption.activeBorder", 0x2488DB);
        let opt_active_fg = self.c("inputOption.activeForeground", 0xFFFFFF);
        let muted_fg = self.c("descriptionForeground", 0x9D9D9D);

        let toggle_btn = |icon: &'static str, active: bool, cmd: &'static str, cx: &mut Context<Self>| {
            div()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(if active { opt_active_border } else { tca(0x00000000) })
                .bg(if active { opt_active_bg } else { tca(0x00000000) })
                .text_color(if active { opt_active_fg } else { widget_fg })
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(if active { opt_active_bg } else { tca(0xFFFFFF18) }).cursor_pointer())
                .child(codicon(icon, 14.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.focused_group = group_idx;
                        this.execute_command(cmd, None, cx);
                        cx.notify();
                    }),
                )
        };

        let action_btn = |icon: &'static str, cmd: &'static str, cx: &mut Context<Self>| {
            div()
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                .child(codicon(icon, 14.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.focused_group = group_idx;
                        this.execute_command(cmd, None, cx);
                        cx.notify();
                    }),
                )
        };

        let find_focused = focused_group && self.input_focus == InputFocus::EditorFind;
        let replace_focused = focused_group && self.input_focus == InputFocus::EditorReplace;
        let match_label = if tab.find_query.is_empty() {
            String::new()
        } else if has_error {
            "Error".to_string()
        } else if total_matches == 0 {
            "No results".to_string()
        } else if let Some(cur) = cur_match {
            format!("{cur} of {total_matches}")
        } else {
            format!("? of {total_matches}")
        };
        let no_results = !tab.find_query.is_empty() && (total_matches == 0 || has_error);
        let expanded = tab.replace_open;

        let find_box = div()
            .w(px(230.0))
            .h(px(24.0))
            .px(px(6.0))
            .bg(input_bg)
            .border_1()
            .border_color(if has_error {
                error_border
            } else if find_focused {
                focus_border
            } else {
                input_border
            })
            .rounded(px(2.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .cursor_text()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.focused_group = group_idx;
                    this.input_focus = InputFocus::EditorFind;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_size(px(13.0))
                    .child(self.render_text_input(InputFocus::EditorFind, &tab.find_query, "Find", find_focused)),
            )
            .child(toggle_btn(codicons::CASE_SENSITIVE, opts.match_case, "toggleFindCaseSensitive", cx))
            .child(toggle_btn(codicons::WHOLE_WORD, opts.whole_word, "toggleFindWholeWord", cx))
            .child(toggle_btn(codicons::REGEX, opts.is_regex, "toggleFindRegex", cx));

        let replace_box = div()
            .w(px(230.0))
            .h(px(24.0))
            .px(px(6.0))
            .bg(input_bg)
            .border_1()
            .border_color(if replace_focused { focus_border } else { input_border })
            .rounded(px(2.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .cursor_text()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.focused_group = group_idx;
                    this.input_focus = InputFocus::EditorReplace;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_size(px(13.0))
                    .child(self.render_text_input(InputFocus::EditorReplace, &tab.replace_text, "Replace", replace_focused)),
            )
            .child(toggle_btn(codicons::PRESERVE_CASE, opts.preserve_case, "togglePreserveCase", cx));

        div()
            .absolute()
            .top(px(0.0))
            .right(px(24.0))
            .px(px(6.0))
            .py(px(4.0))
            .bg(widget_bg)
            .border_1()
            .border_color(widget_border)
            .rounded(px(4.0))
            .font_family(crate::UI_FONT)
            .text_color(widget_fg)
            .text_size(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(24.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(18.0))
                            .h(px(22.0))
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                            .child(codicon(if expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 14.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.focused_group = group_idx;
                                    this.with_text_editor(|t| t.replace_open = !expanded);
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(find_box)
                    .child(
                        div()
                            .min_w(px(64.0))
                            .px(px(4.0))
                            .text_size(px(11.0))
                            .text_color(if no_results { error_fg } else { muted_fg })
                            .whitespace_nowrap()
                            .child(SharedString::from(match_label)),
                    )
                    .child(action_btn(codicons::ARROW_UP, "editor.action.previousMatchFindAction", cx))
                    .child(action_btn(codicons::ARROW_DOWN, "editor.action.nextMatchFindAction", cx))
                    .child(toggle_btn(codicons::LIST_SELECTION, opts.find_in_selection, "toggleFindInSelection", cx))
                    .child(action_btn(codicons::CLOSE, "closeFindWidget", cx)),
            )
            .children(expanded.then(|| {
                div()
                    .h(px(24.0))
                    .pl(px(22.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(replace_box)
                    .child(action_btn(codicons::REPLACE, "editor.action.replaceOne", cx))
                    .child(action_btn(codicons::REPLACE_ALL, "editor.action.replaceAll", cx))
            }))
            .children(regex_err.map(|err| {
                let first_line = err.lines().next().unwrap_or("Invalid regular expression").to_string();
                div()
                    .ml(px(22.0))
                    .max_w(px(340.0))
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded(px(2.0))
                    .bg(error_bg)
                    .border_1()
                    .border_color(error_border)
                    .text_color(error_fg)
                    .text_size(px(11.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(SharedString::from(first_line))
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
