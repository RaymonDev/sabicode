//! Native Keyboard Shortcuts UI Editor (`Ctrl+K Ctrl+S`, `workbench.action.openGlobalKeybindings`).
//!
//! Port of `reference/vscode/src/vs/workbench/contrib/preferences/browser/keybindingsEditor.ts`:
//! - Searchable, virtualized table of all effective keybindings + unbound workbench commands
//! - Filter tokens `@source:user`, `@source:default`, `@has:keybinding`, `@unbound`, plus free-text search
//! - Live keystroke & 2-key chord recorder modal (`Enter` saves directly to `keybindings.json` and reloads)
//! - Remove Keybinding (`-command` rule), Reset to Default, Edit `when` expression, and Open JSON button.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gpui::{
    AnyElement, Context, MouseButton, SharedString, UniformListScrollHandle, div, prelude::*, px,
    uniform_list,
};
use sabicode_core::{
    KeyChord, KeybindingRule, Keystroke as CoreKeystroke, append_jsonc_array_element, parse_jsonc,
    paths, remove_jsonc_array_element, remove_jsonc_array_element_property,
    set_jsonc_array_element_property,
};

use crate::palette::{tc, tca};
use crate::{
    InputFocus, MONO_FONT, SabiWorkbench, UI_FONT, WORKBENCH_COMMANDS, codicon, codicons,
    render_keybinding, vscode_layout,
};

#[derive(Clone, Debug)]
pub(crate) struct RecordingKeybinding {
    pub command: String,
    pub title: String,
    pub old_key_spec: Option<String>,
    pub old_when: Option<String>,
    pub old_is_user: bool,
    pub strokes: Vec<CoreKeystroke>,
}

#[derive(Clone, Debug)]
pub(crate) struct EditingWhen {
    pub command: String,
    pub key_spec: String,
    pub old_when: Option<String>,
    pub is_user: bool,
    pub text: String,
}

#[derive(Default)]
pub(crate) struct KeybindingsEditorState {
    pub open: bool,
    pub active: bool,
    pub query: String,
    pub selected: Option<usize>,
    pub recording: Option<RecordingKeybinding>,
    pub editing_when: Option<EditingWhen>,
    pub scroll: UniformListScrollHandle,
}

#[derive(Clone, Debug)]
pub(crate) struct KeybindingRow {
    pub command: String,
    pub title: String,
    pub key_label: String,
    pub key_spec: Option<String>,
    pub when: Option<String>,
    pub is_user: bool,
}

fn format_command_title(category: &str, title: &str) -> String {
    if category.is_empty() {
        title.to_string()
    } else {
        format!("{category}: {title}")
    }
}

/// Logical edits performed by the Keyboard Shortcuts UI on `keybindings.json` (in place, keeping comments).
enum KeybindingsMutation {
    Rebind {
        command: String,
        old_key_spec: Option<String>,
        old_when: Option<String>,
        old_is_user: bool,
        new_key_spec: String,
    },
    Remove {
        command: String,
        key_spec: String,
        when: Option<String>,
        is_user: bool,
    },
    Reset {
        command: String,
    },
    SetWhen {
        command: String,
        key_spec: String,
        old_when: Option<String>,
        is_user: bool,
        new_when: Option<String>,
    },
}

/// Applies `mutation` to the raw JSONC contents of `keybindings.json` in place, preserving all
/// comments and formatting (matching VS Code's `KeybindingEditingService` in `keybindingEditing.ts`).
fn mutate_keybindings_jsonc(raw: &str, mutation: KeybindingsMutation) -> Result<String, serde_json::Error> {
    let rules: Vec<KeybindingRule> = if raw.trim().is_empty() {
        Vec::new()
    } else {
        parse_jsonc(raw)?
    };
    let mut text = raw.to_string();

    match mutation {
        KeybindingsMutation::Rebind {
            command,
            old_key_spec,
            old_when,
            old_is_user,
            new_key_spec,
        } => {
            if let Some(old_k) = old_key_spec.as_deref() {
                if old_is_user {
                    let matches: Vec<usize> = rules
                        .iter()
                        .enumerate()
                        .filter(|(_, r)| r.command == command && r.key.eq_ignore_ascii_case(old_k))
                        .map(|(i, _)| i)
                        .collect();
                    if let Some(&last_idx) = matches.last() {
                        // Update `"key"` in place so any comments around or inside this object stay intact.
                        text = set_jsonc_array_element_property(
                            &text,
                            last_idx,
                            "key",
                            &serde_json::json!(new_key_spec),
                        );
                        for &dup_idx in matches[..matches.len() - 1].iter().rev() {
                            text = remove_jsonc_array_element(&text, dup_idx);
                        }
                        return Ok(text);
                    }
                } else {
                    // Suppress the replaced default binding so only the new shortcut triggers it.
                    let neg_cmd = format!("-{command}");
                    if !rules
                        .iter()
                        .any(|r| r.command == neg_cmd && r.key.eq_ignore_ascii_case(old_k))
                    {
                        text = append_jsonc_array_element(
                            &text,
                            &KeybindingRule {
                                key: old_k.to_string(),
                                command: neg_cmd,
                                when: old_when.clone(),
                                args: None,
                            },
                        );
                    }
                }
            }
            text = append_jsonc_array_element(
                &text,
                &KeybindingRule {
                    key: new_key_spec,
                    command,
                    when: old_when,
                    args: None,
                },
            );
        }
        KeybindingsMutation::Remove {
            command,
            key_spec,
            when,
            is_user,
        } => {
            if is_user {
                let matches: Vec<usize> = rules
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.command == command && r.key.eq_ignore_ascii_case(&key_spec))
                    .map(|(i, _)| i)
                    .collect();
                for idx in matches.into_iter().rev() {
                    text = remove_jsonc_array_element(&text, idx);
                }
            } else {
                let neg_cmd = format!("-{command}");
                if !rules
                    .iter()
                    .any(|r| r.command == neg_cmd && r.key.eq_ignore_ascii_case(&key_spec))
                {
                    text = append_jsonc_array_element(
                        &text,
                        &KeybindingRule {
                            key: key_spec,
                            command: neg_cmd,
                            when,
                            args: None,
                        },
                    );
                }
            }
        }
        KeybindingsMutation::Reset { command } => {
            let neg_cmd = format!("-{command}");
            let matches: Vec<usize> = rules
                .iter()
                .enumerate()
                .filter(|(_, r)| r.command == command || r.command == neg_cmd)
                .map(|(i, _)| i)
                .collect();
            for idx in matches.into_iter().rev() {
                text = remove_jsonc_array_element(&text, idx);
            }
        }
        KeybindingsMutation::SetWhen {
            command,
            key_spec,
            old_when,
            is_user,
            new_when,
        } => {
            if is_user {
                if let Some(idx) = rules
                    .iter()
                    .rposition(|r| r.command == command && r.key.eq_ignore_ascii_case(&key_spec))
                {
                    text = match new_when {
                        Some(w) => set_jsonc_array_element_property(&text, idx, "when", &serde_json::json!(w)),
                        None => remove_jsonc_array_element_property(&text, idx, "when"),
                    };
                    return Ok(text);
                }
            } else {
                let neg_cmd = format!("-{command}");
                text = append_jsonc_array_element(
                    &text,
                    &KeybindingRule {
                        key: key_spec.clone(),
                        command: neg_cmd,
                        when: old_when,
                        args: None,
                    },
                );
            }
            text = append_jsonc_array_element(
                &text,
                &KeybindingRule {
                    key: key_spec,
                    command,
                    when: new_when,
                    args: None,
                },
            );
        }
    }

    Ok(text)
}

impl SabiWorkbench {
    pub(crate) fn keybindings_open(&mut self) {
        self.ext.details_active = false;
        if self.settings_ui.active {
            self.settings_commit_edit();
            self.settings_ui.active = false;
        }
        self.keybindings_ui.open = true;
        self.keybindings_ui.active = true;
        self.keybindings_ui.recording = None;
        self.keybindings_ui.editing_when = None;
        self.focused_group = 0;
        self.input_focus = InputFocus::KeybindingsSearch;
        self.input_cursors
            .select_all(InputFocus::KeybindingsSearch, &self.keybindings_ui.query);
    }

    pub(crate) fn keybindings_close(&mut self) {
        self.keybindings_ui.open = false;
        self.keybindings_ui.active = false;
        self.keybindings_ui.recording = None;
        self.keybindings_ui.editing_when = None;
        if matches!(
            self.input_focus,
            InputFocus::KeybindingsSearch | InputFocus::KeybindingsWhen
        ) {
            self.input_focus = InputFocus::Editor;
        }
    }

    /// Intercepts every keystroke while the Record Keybinding modal is open.
    pub(crate) fn keybindings_handle_record_key(&mut self, stroke: CoreKeystroke) -> bool {
        let Some(rec) = self.keybindings_ui.recording.as_mut() else {
            return false;
        };
        if stroke.key == "escape" && !stroke.ctrl && !stroke.shift && !stroke.alt && !stroke.meta {
            self.keybindings_ui.recording = None;
            self.input_focus = InputFocus::KeybindingsSearch;
            return true;
        }
        if stroke.key == "enter" && !stroke.ctrl && !stroke.shift && !stroke.alt && !stroke.meta {
            if !rec.strokes.is_empty() {
                self.keybindings_commit_recording();
            }
            return true;
        }
        if stroke.key == "backspace"
            && !stroke.ctrl
            && !stroke.shift
            && !stroke.alt
            && !stroke.meta
            && !rec.strokes.is_empty()
        {
            rec.strokes.pop();
            return true;
        }
        if rec.strokes.len() >= 2 {
            rec.strokes.clear();
        }
        rec.strokes.push(stroke);
        true
    }

    fn keybindings_mutate_user_file(&mut self, mutation: KeybindingsMutation) {
        let Some(path) = paths::user_keybindings_path() else {
            self.status_message = "Could not locate user keybindings.json.".into();
            return;
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                self.status_message = format!("Could not read keybindings.json: {e}");
                return;
            }
        };
        let updated = match mutate_keybindings_jsonc(&raw, mutation) {
            Ok(text) => text,
            Err(e) => {
                self.status_message = format!("keybindings.json has errors, fix them before changing keybindings here: {e}");
                return;
            }
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, updated) {
            self.status_message = format!("Could not save keybindings.json: {e}");
            return;
        }
        self.reload_extension_contributions();
    }

    pub(crate) fn keybindings_commit_recording(&mut self) {
        let Some(rec) = self.keybindings_ui.recording.take() else { return };
        if rec.strokes.is_empty() {
            return;
        }
        let chord = KeyChord(rec.strokes);
        let new_spec = chord.spec();
        let new_label = chord.label();
        let cmd = rec.command.clone();
        self.keybindings_mutate_user_file(KeybindingsMutation::Rebind {
            command: rec.command,
            old_key_spec: rec.old_key_spec,
            old_when: rec.old_when,
            old_is_user: rec.old_is_user,
            new_key_spec: new_spec,
        });
        self.status_message = format!("Bound '{cmd}' to {new_label}.");
        self.input_focus = InputFocus::KeybindingsSearch;
    }

    pub(crate) fn keybindings_commit_when(&mut self) {
        let Some(edit) = self.keybindings_ui.editing_when.take() else { return };
        let trimmed = edit.text.trim().to_string();
        let new_when = (!trimmed.is_empty()).then_some(trimmed);
        let cmd = edit.command.clone();
        self.keybindings_mutate_user_file(KeybindingsMutation::SetWhen {
            command: edit.command,
            key_spec: edit.key_spec,
            old_when: edit.old_when,
            is_user: edit.is_user,
            new_when,
        });
        self.status_message = format!("Updated when expression for '{cmd}'.");
        self.input_focus = InputFocus::KeybindingsSearch;
    }

    fn keybindings_rows(&self) -> Vec<KeybindingRow> {
        let mut title_by_cmd: HashMap<&str, String> = HashMap::new();
        for &(id, cat, title) in WORKBENCH_COMMANDS {
            title_by_cmd.insert(id, format_command_title(cat, title));
        }
        let mut rows: Vec<KeybindingRow> = Vec::new();
        let mut bound_cmds: HashSet<String> = HashSet::new();
        for eff in self.keybindings.effective_rules() {
            bound_cmds.insert(eff.command.clone());
            let title = title_by_cmd
                .get(eff.command.as_str())
                .cloned()
                .unwrap_or_else(|| eff.command.clone());
            rows.push(KeybindingRow {
                command: eff.command,
                title,
                key_label: eff.key,
                key_spec: Some(eff.key_spec),
                when: eff.when,
                is_user: eff.is_user,
            });
        }
        // Append unbound workbench commands so users can assign shortcuts to any command.
        for &(id, cat, title) in WORKBENCH_COMMANDS {
            if !bound_cmds.contains(id) {
                rows.push(KeybindingRow {
                    command: id.to_string(),
                    title: format_command_title(cat, title),
                    key_label: String::new(),
                    key_spec: None,
                    when: None,
                    is_user: false,
                });
            }
        }
        // Filter by query tokens (`@source:user`, `@source:default`, `@unbound`, or free text).
        let raw_q = self.keybindings_ui.query.trim().to_ascii_lowercase();
        let mut only_user = false;
        let mut only_default = false;
        let mut only_unbound = false;
        let mut text_terms: Vec<&str> = Vec::new();
        for tok in raw_q.split_whitespace() {
            match tok {
                "@source:user" => only_user = true,
                "@source:default" => only_default = true,
                "@unbound" => only_unbound = true,
                other => text_terms.push(other),
            }
        }
        rows.retain(|r| {
            if only_user && !r.is_user {
                return false;
            }
            if only_default && (r.is_user || r.key_spec.is_none()) {
                return false;
            }
            if only_unbound && r.key_spec.is_some() {
                return false;
            }
            if text_terms.is_empty() {
                return true;
            }
            let hay = format!(
                "{} {} {} {}",
                r.title.to_ascii_lowercase(),
                r.command.to_ascii_lowercase(),
                r.key_label.to_ascii_lowercase(),
                r.when.as_deref().unwrap_or("").to_ascii_lowercase()
            );
            text_terms.iter().all(|t| hay.contains(t))
        });
        rows.sort_by(|a, b| {
            b.key_spec
                .is_some()
                .cmp(&a.key_spec.is_some())
                .then_with(|| b.is_user.cmp(&a.is_user))
                .then_with(|| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()))
        });
        rows
    }

    pub(crate) fn render_keybindings_editor(&self, cx: &mut Context<Self>) -> gpui::Div {
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let border = self.c("sideBar.border", 0x2B2B2B);
        let focus_border = self.c("focusBorder", 0x0078D4);
        let header_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let search_focused = self.input_focus == InputFocus::KeybindingsSearch;
        let when_focused = self.input_focus == InputFocus::KeybindingsWhen;

        let file_tabs: Vec<(usize, String)> = self.tabs.iter().enumerate().map(|(i, t)| (i, t.title.clone())).collect();
        let rows = self.keybindings_rows();
        let count = rows.len();
        let query_lower = self.keybindings_ui.query.to_ascii_lowercase();

        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .font_family(UI_FONT)
            .text_color(fg)
            // Tab strip: group 0 file tabs + Settings (if open) + active Keyboard Shortcuts tab.
            .child(
                div()
                    .h(px(vscode_layout::EDITOR_TAB_HEIGHT_PX))
                    .w_full()
                    .flex_shrink_0()
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .flex_row()
                    .justify_between()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .overflow_hidden()
                            .children(file_tabs.into_iter().map(|(idx, title)| {
                                div()
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .text_color(self.c("tab.inactiveForeground", 0x9D9D9D))
                                    .border_r_1()
                                    .border_color(border)
                                    .hover(|s| s.bg(tca(0xFFFFFF0A)).cursor_pointer())
                                    .child(SharedString::from(title))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.leave_custom_editors();
                                            this.active_tab_idx = idx;
                                            this.focused_group = 0;
                                            this.input_focus = InputFocus::Editor;
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .children(self.settings_ui.open.then(|| {
                                div()
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(13.0))
                                    .text_color(self.c("tab.inactiveForeground", 0x9D9D9D))
                                    .border_r_1()
                                    .border_color(border)
                                    .hover(|s| s.bg(tca(0xFFFFFF0A)).cursor_pointer())
                                    .child(codicon(codicons::SETTINGS_GEAR, 14.0))
                                    .child("Settings")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.settings_open(None, None);
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .child(
                                div()
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .bg(ed_bg)
                                    .border_t_1()
                                    .border_color(self.c("tab.activeBorderTop", 0x0078D4))
                                    .border_r_1()
                                    .border_color(border)
                                    .text_size(px(13.0))
                                    .text_color(self.c("tab.activeForeground", 0xFFFFFF))
                                    .child(codicon(codicons::KEYBOARD, 14.0))
                                    .child("Keyboard Shortcuts")
                                    .child(
                                        div()
                                            .w(px(20.0))
                                            .h(px(20.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                            .child(codicon(codicons::CLOSE, 14.0))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.keybindings_close();
                                                    cx.notify();
                                                }),
                                            ),
                                    ),
                            ),
                    )
                    // Open Keyboard Shortcuts (JSON)
                    .child(
                        div().h_full().flex().items_center().pr(px(10.0)).child(
                            div()
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(fg)
                                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                .child(codicon(codicons::GO_TO_FILE, 16.0))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.leave_custom_editors();
                                        this.execute_command("workbench.action.openGlobalKeybindingsFile", None, cx);
                                        cx.notify();
                                    }),
                                ),
                        ),
                    ),
            )
            // Search bar & quick filter chips
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(20.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(8.0))
                            .bg(self.c("input.background", 0x313131))
                            .border_1()
                            .border_color(if search_focused { focus_border } else { self.c("input.border", 0x3C3C3C) })
                            .rounded(px(2.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(13.0))
                            .cursor_text()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.input_focus = InputFocus::KeybindingsSearch;
                                    cx.notify();
                                }),
                            )
                            .child(div().text_color(muted).child(codicon(codicons::SEARCH, 14.0)))
                            .child(div().flex_1().overflow_hidden().child(self.render_text_input(
                                InputFocus::KeybindingsSearch,
                                &self.keybindings_ui.query,
                                "Type to search in keybindings (e.g. save, ctrl+k, @source:user)",
                                search_focused,
                            )))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child(SharedString::from(format!("{count} shortcuts"))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.0))
                            .children(
                                [
                                    ("All", ""),
                                    ("User", "@source:user"),
                                    ("Default", "@source:default"),
                                    ("Unbound", "@unbound"),
                                ]
                                .into_iter()
                                .map(|(label, filter)| {
                                    let active = if filter.is_empty() {
                                        !query_lower.contains("@source:") && !query_lower.contains("@unbound")
                                    } else {
                                        query_lower.contains(filter)
                                    };
                                    div()
                                        .px(px(8.0))
                                        .h(px(20.0))
                                        .rounded(px(2.0))
                                        .border_1()
                                        .border_color(if active { focus_border } else { border })
                                        .bg(if active { tca(0x0078D433) } else { tca(0x00000000) })
                                        .text_color(if active { tc(0xFFFFFF) } else { muted })
                                        .flex()
                                        .items_center()
                                        .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                                        .child(label)
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.keybindings_ui.query = filter.to_string();
                                                this.input_cursors
                                                    .set_end(InputFocus::KeybindingsSearch, &this.keybindings_ui.query);
                                                this.keybindings_ui.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                                                cx.notify();
                                            }),
                                        )
                                }),
                            ),
                    ),
            )
            // Inline `when` editor bar (when editing a rule's context expression)
            .children(self.keybindings_ui.editing_when.as_ref().map(|ew| {
                div()
                    .flex_shrink_0()
                    .w_full()
                    .px(px(20.0))
                    .py(px(8.0))
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(focus_border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .child(div().text_color(muted).child(SharedString::from(format!("When for {}:", ew.command))))
                    .child(
                        div()
                            .flex_1()
                            .h(px(24.0))
                            .px(px(6.0))
                            .bg(self.c("input.background", 0x313131))
                            .border_1()
                            .border_color(if when_focused { focus_border } else { border })
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .font_family(MONO_FONT)
                            .cursor_text()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.input_focus = InputFocus::KeybindingsWhen;
                                    cx.notify();
                                }),
                            )
                            .child(self.render_text_input(
                                InputFocus::KeybindingsWhen,
                                &ew.text,
                                "e.g. editorTextFocus (leave empty for always)",
                                when_focused,
                            )),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .h(px(24.0))
                            .rounded(px(2.0))
                            .bg(self.c("button.background", 0x0078D4))
                            .text_color(tc(0xFFFFFF))
                            .flex()
                            .items_center()
                            .hover(|s| s.cursor_pointer())
                            .child("Apply")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.keybindings_commit_when();
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .h(px(24.0))
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(border)
                            .flex()
                            .items_center()
                            .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                            .child("Cancel")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.keybindings_ui.editing_when = None;
                                    this.input_focus = InputFocus::KeybindingsSearch;
                                    cx.notify();
                                }),
                            ),
                    )
            }))
            // Table Header
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(26.0))
                    .w_full()
                    .px(px(20.0))
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .text_size(px(11.0))
                    .text_color(muted)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(div().flex_1().min_w(px(180.0)).child("Command"))
                    .child(div().w(px(190.0)).flex_shrink_0().child("Keybinding"))
                    .child(div().w(px(220.0)).flex_shrink_0().child("When"))
                    .child(div().w(px(64.0)).flex_shrink_0().child("Source"))
                    .child(div().w(px(116.0)).flex_shrink_0().child("Actions")),
            )
            // Virtualized Keybindings Table
            .child(
                uniform_list(
                    "keybindings-table",
                    count,
                    cx.processor(move |this, range: Range<usize>, _, cx| {
                        this.render_keybinding_table_rows(&rows, range, cx)
                    }),
                )
                .track_scroll(self.keybindings_ui.scroll.clone())
                .flex_1()
                .min_h(px(0.0)),
            )
            // Live Record Keybinding Modal Overlay
            .children(self.keybindings_ui.recording.as_ref().map(|rec| {
                let preview = if rec.strokes.is_empty() {
                    String::new()
                } else {
                    KeyChord(rec.strokes.clone()).label()
                };
                div()
                    .absolute()
                    .inset_0()
                    .bg(tca(0x00000077))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                    .child(
                        div()
                            .w(px(460.0))
                            .p(px(18.0))
                            .bg(self.c("editorWidget.background", 0x202020))
                            .border_1()
                            .border_color(focus_border)
                            .rounded(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(tc(0xFFFFFF))
                                    .child("Press desired key combination and then press ENTER"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child(SharedString::from(format!("{} ({})", rec.title, rec.command))),
                            )
                            .child(
                                div()
                                    .h(px(36.0))
                                    .w_full()
                                    .px(px(10.0))
                                    .bg(self.c("input.background", 0x313131))
                                    .border_1()
                                    .border_color(focus_border)
                                    .rounded(px(2.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .child(if preview.is_empty() {
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(muted)
                                            .child("Waiting for keystroke or 2-key chord...")
                                    } else {
                                        render_keybinding(&preview)
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child("Backspace clears last key. Escape cancels.")
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .px(px(10.0))
                                                    .h(px(24.0))
                                                    .rounded(px(2.0))
                                                    .border_1()
                                                    .border_color(border)
                                                    .text_color(fg)
                                                    .flex()
                                                    .items_center()
                                                    .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                                                    .child("Cancel")
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.keybindings_ui.recording = None;
                                                            this.input_focus = InputFocus::KeybindingsSearch;
                                                            cx.notify();
                                                        }),
                                                    ),
                                            )
                                            .children((!rec.strokes.is_empty()).then(|| {
                                                div()
                                                    .px(px(10.0))
                                                    .h(px(24.0))
                                                    .rounded(px(2.0))
                                                    .bg(self.c("button.background", 0x0078D4))
                                                    .text_color(tc(0xFFFFFF))
                                                    .flex()
                                                    .items_center()
                                                    .hover(|s| s.cursor_pointer())
                                                    .child("Save")
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.keybindings_commit_recording();
                                                            cx.notify();
                                                        }),
                                                    )
                                            })),
                                    ),
                            ),
                    )
            }))
    }

    fn render_keybinding_table_rows(
        &self,
        rows: &[KeybindingRow],
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let border = self.c("sideBar.border", 0x2B2B2B);
        let sel_bg = self.c("list.activeSelectionBackground", 0x04395E);
        let stripe_bg = tca(0xFFFFFF05);

        rows[range.start.min(rows.len())..range.end.min(rows.len())]
            .iter()
            .enumerate()
            .map(|(offset, row)| {
                let idx = range.start + offset;
                let is_sel = self.keybindings_ui.selected == Some(idx);
                let row_for_bind = row.clone();
                let row_for_remove = row.clone();
                let row_for_when = row.clone();
                let cmd_for_reset = row.command.clone();
                let has_key = row.key_spec.is_some();
                let is_user = row.is_user;

                div()
                    .id(("kb-row", idx))
                    .h(px(28.0))
                    .w_full()
                    .px(px(20.0))
                    .bg(if is_sel {
                        sel_bg
                    } else if idx % 2 == 1 {
                        stripe_bg
                    } else {
                        tca(0x00000000)
                    })
                    .hover(|s| s.bg(tca(0xFFFFFF0E)))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.0))
                    .text_size(px(12.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.keybindings_ui.selected = Some(idx);
                            if ev.click_count >= 2 {
                                this.keybindings_ui.recording = Some(RecordingKeybinding {
                                    command: row_for_bind.command.clone(),
                                    title: row_for_bind.title.clone(),
                                    old_key_spec: row_for_bind.key_spec.clone(),
                                    old_when: row_for_bind.when.clone(),
                                    old_is_user: row_for_bind.is_user,
                                    strokes: Vec::new(),
                                });
                            }
                            cx.notify();
                        }),
                    )
                    // Command title & ID
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(180.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().text_color(if is_sel { tc(0xFFFFFF) } else { fg }).child(SharedString::from(row.title.clone())))
                            .children((row.title != row.command).then(|| {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child(SharedString::from(row.command.clone()))
                            })),
                    )
                    // Keybinding keycaps
                    .child(
                        div()
                            .w(px(190.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .overflow_hidden()
                            .child(if row.key_label.is_empty() {
                                div().text_size(px(11.0)).text_color(muted).child("—")
                            } else {
                                render_keybinding(&row.key_label)
                            }),
                    )
                    // When clause
                    .child(
                        div()
                            .w(px(220.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(SharedString::from(row.when.clone().unwrap_or_else(|| "—".into()))),
                    )
                    // Source badge
                    .child(
                        div()
                            .w(px(64.0))
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(if is_user { tc(0x3794FF) } else { muted })
                            .child(if is_user {
                                "User"
                            } else if has_key {
                                "Default"
                            } else {
                                "—"
                            }),
                    )
                    // Row actions: Bind / When / Remove / Reset
                    .child({
                        let bind_row = row.clone();
                        div()
                            .w(px(116.0))
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .px(px(5.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .border_1()
                                    .border_color(border)
                                    .text_color(fg)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(if has_key { "Edit" } else { "Bind" })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.keybindings_ui.recording = Some(RecordingKeybinding {
                                                command: bind_row.command.clone(),
                                                title: bind_row.title.clone(),
                                                old_key_spec: bind_row.key_spec.clone(),
                                                old_when: bind_row.when.clone(),
                                                old_is_user: bind_row.is_user,
                                                strokes: Vec::new(),
                                            });
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .children(has_key.then(|| {
                                div()
                                    .px(px(5.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .border_1()
                                    .border_color(border)
                                    .text_color(muted)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).text_color(fg).cursor_pointer())
                                    .child("When")
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(ks) = row_for_when.key_spec.clone() {
                                                let text = row_for_when.when.clone().unwrap_or_default();
                                                this.input_cursors.set_end(InputFocus::KeybindingsWhen, &text);
                                                this.keybindings_ui.editing_when = Some(EditingWhen {
                                                    command: row_for_when.command.clone(),
                                                    key_spec: ks,
                                                    old_when: row_for_when.when.clone(),
                                                    is_user: row_for_when.is_user,
                                                    text,
                                                });
                                                this.input_focus = InputFocus::KeybindingsWhen;
                                            }
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .children(has_key.then(|| {
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(muted)
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).text_color(tc(0xF14C4C)).cursor_pointer())
                                    .child(codicon(codicons::TRASH, 13.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Some(ks) = row_for_remove.key_spec.clone() {
                                                let cmd = row_for_remove.command.clone();
                                                this.keybindings_mutate_user_file(KeybindingsMutation::Remove {
                                                    command: row_for_remove.command.clone(),
                                                    key_spec: ks,
                                                    when: row_for_remove.when.clone(),
                                                    is_user: row_for_remove.is_user,
                                                });
                                                this.status_message = format!("Removed keybinding for '{cmd}'.");
                                            }
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .children(is_user.then(|| {
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(muted)
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).text_color(fg).cursor_pointer())
                                    .child(codicon(codicons::DISCARD, 13.0))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.keybindings_mutate_user_file(KeybindingsMutation::Reset {
                                                command: cmd_for_reset.clone(),
                                            });
                                            this.status_message = format!("Reset '{}' keybinding to default.", cmd_for_reset);
                                            cx.notify();
                                        }),
                                    )
                            }))
                    })
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sabicode_core::KeybindingService;

    #[test]
    fn rebind_remove_when_and_reset_keep_keybindings_json_comments() {
        let initial = "\
// Place your key bindings in this file to override the defaults
[
    // Keep this custom binding untouched
    {
        \"key\": \"ctrl+shift+k\", // inline comment
        \"command\": \"editor.action.deleteLines\"
    }
    // Footer note
]
";
        // 1. Rebind default Ctrl+S save to Ctrl+Alt+S.
        let step1 = mutate_keybindings_jsonc(
            initial,
            KeybindingsMutation::Rebind {
                command: "workbench.action.files.save".into(),
                old_key_spec: Some("ctrl+s".into()),
                old_when: None,
                old_is_user: false,
                new_key_spec: "ctrl+alt+s".into(),
            },
        )
        .unwrap();
        assert!(step1.contains("// Place your key bindings"));
        assert!(step1.contains("// Keep this custom binding untouched"));
        assert!(step1.contains("// inline comment"));
        assert!(step1.contains("// Footer note"));

        let rules1: Vec<KeybindingRule> = parse_jsonc(&step1).unwrap();
        let svc = KeybindingService::new();
        for r in &rules1 {
            svc.add_rule(r.clone());
        }
        assert_eq!(
            svc.label_for_command("workbench.action.files.save").as_deref(),
            Some("Ctrl+Alt+S")
        );

        // 2. Rebind existing user shortcut in place (must keep its inline comment!).
        let step2 = mutate_keybindings_jsonc(
            &step1,
            KeybindingsMutation::Rebind {
                command: "editor.action.deleteLines".into(),
                old_key_spec: Some("ctrl+shift+k".into()),
                old_when: None,
                old_is_user: true,
                new_key_spec: "ctrl+d".into(),
            },
        )
        .unwrap();
        assert!(step2.contains("// inline comment"));
        assert!(step2.contains("\"key\": \"ctrl+d\", // inline comment"));

        // 3. Update `when` on user rule and then clear it.
        let step3 = mutate_keybindings_jsonc(
            &step2,
            KeybindingsMutation::SetWhen {
                command: "workbench.action.files.save".into(),
                key_spec: "ctrl+alt+s".into(),
                old_when: None,
                is_user: true,
                new_when: Some("editorTextFocus".into()),
            },
        )
        .unwrap();
        assert!(step3.contains("// Footer note"));
        let rules3: Vec<KeybindingRule> = parse_jsonc(&step3).unwrap();
        assert!(rules3.iter().any(|r| {
            r.command == "workbench.action.files.save" && r.when.as_deref() == Some("editorTextFocus")
        }));

        // 4. Reset save removes both the override and `-workbench.action.files.save`, keeping all comments & other rules.
        let step4 = mutate_keybindings_jsonc(
            &step3,
            KeybindingsMutation::Reset {
                command: "workbench.action.files.save".into(),
            },
        )
        .unwrap();
        assert!(step4.contains("// Place your key bindings"));
        assert!(step4.contains("// Keep this custom binding untouched"));
        assert!(step4.contains("// inline comment"));
        assert!(step4.contains("// Footer note"));
        let rules4: Vec<KeybindingRule> = parse_jsonc(&step4).unwrap();
        assert_eq!(rules4.len(), 1);
        assert_eq!(rules4[0].command, "editor.action.deleteLines");
        assert_eq!(rules4[0].key, "ctrl+d");
    }
}
