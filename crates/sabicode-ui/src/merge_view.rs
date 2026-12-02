//! Git Merge Conflicts inline decorations, CodeLens actions, and 3-Way Merge Editor,
//! ported from `reference/vscode/extensions/merge-conflict/` and
//! `reference/vscode/src/vs/workbench/contrib/mergeEditor/`.

use gpui::{Context, FontWeight, MouseButton, ScrollDelta, ScrollWheelEvent, SharedString, div, prelude::*, px, rgba};
use sabicode_editor::{
    ConflictChoice, ConflictLineKind, DiffViewState, EditorTab, MergeConflict, SpecialTab,
    apply_merge_choices, split_conflict_sides,
};
use sabicode_syntax::highlight_line;

use crate::palette::{tca, tk};
use crate::{InputFocus, MONO_FONT, SabiWorkbench, codicon, codicons};

impl SabiWorkbench {
    /// Returns the background tint for a document line inside a Git merge conflict (if any).
    pub(crate) fn merge_conflict_line_bg(&self, kind: ConflictLineKind) -> gpui::Rgba {
        match kind {
            ConflictLineKind::CurrentHeader => self.theme_rgba(&["merge.currentHeaderBackground"], 0x40C8AE80),
            ConflictLineKind::CurrentContent => self.theme_rgba(&["merge.currentContentBackground"], 0x40C8AE33),
            ConflictLineKind::BaseHeader => self.theme_rgba(&["merge.commonHeaderBackground"], 0x60606066),
            ConflictLineKind::BaseContent => self.theme_rgba(&["merge.commonContentBackground"], 0x60606029),
            ConflictLineKind::Splitter => tca(0xFFFFFF10),
            ConflictLineKind::IncomingContent => self.theme_rgba(&["merge.incomingContentBackground"], 0x40A6FF33),
            ConflictLineKind::IncomingHeader => self.theme_rgba(&["merge.incomingHeaderBackground"], 0x40A6FF80),
        }
    }

    /// Renders the inline merge-conflict CodeLens bar directly above a `<<<<<<<` header line:
    /// `Accept Current Change | Accept Incoming Change | Accept Both Changes | Compare Changes`.
    pub(crate) fn render_merge_conflict_actions_row(
        &self,
        group_idx: usize,
        tab_id: u64,
        conflict_idx: usize,
        conflict: &MergeConflict,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let gutter = self.metrics.gutter_width;
        let fg = self.c("editorCodeLens.foreground", 0x999999);
        let hover_fg = self.c("textLink.foreground", 0x3794FF);
        let bg = self.c("editor.background", 0x1F1F1F);

        let cur_label = if conflict.current_label.is_empty() {
            "Accept Current Change".to_string()
        } else {
            format!("Accept Current ({})", conflict.current_label)
        };
        let inc_label = if conflict.incoming_label.is_empty() {
            "Accept Incoming Change".to_string()
        } else {
            format!("Accept Incoming ({})", conflict.incoming_label)
        };

        let make_btn = |label: String, choice: Option<ConflictChoice>, is_compare: bool, cx: &mut Context<Self>| {
            div()
                .text_size(px(11.5))
                .text_color(fg)
                .hover(move |s| s.text_color(hover_fg).underline().cursor_pointer())
                .child(SharedString::from(label))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.focused_group = group_idx;
                        if is_compare {
                            this.compare_merge_conflict_sides(tab_id);
                        } else if let Some(ch) = choice
                            && let Some(t) = this.tab_by_id_mut(tab_id)
                        {
                            t.resolve_merge_conflict(conflict_idx, ch);
                        }
                        cx.notify();
                    }),
                )
        };

        let sep = || div().text_size(px(11.0)).text_color(tca(0xFFFFFF35)).child("|");

        div()
            .h(px(20.0))
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .pl(px(gutter))
            .bg(bg)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(make_btn(cur_label, Some(ConflictChoice::Current), false, cx))
            .child(sep())
            .child(make_btn(inc_label, Some(ConflictChoice::Incoming), false, cx))
            .child(sep())
            .child(make_btn("Accept Both Changes".into(), Some(ConflictChoice::BothCurrentFirst), false, cx))
            .child(sep())
            .child(make_btn("Compare Changes".into(), None, true, cx))
    }

    /// Opens a side-by-side Diff tab comparing Current vs Incoming versions of the conflicted file.
    pub(crate) fn compare_merge_conflict_sides(&mut self, tab_id: u64) {
        let Some((title, path, lang, text, conflicts)) = self.tab_by_id(tab_id).map(|t| {
            (
                t.title.clone(),
                t.file_path.clone(),
                t.language.clone(),
                t.buffer.text(),
                t.merge_conflicts(),
            )
        }) else {
            return;
        };
        if conflicts.is_empty() {
            return;
        }
        let (current_text, incoming_text) = split_conflict_sides(&text, &conflicts);
        let mut diff_tab = EditorTab::new_untitled(format!("{title} (Current ↔ Incoming)"), &incoming_text, lang);
        diff_tab.file_path = path;
        diff_tab.attach_syntax(&self.syntax_registry);
        diff_tab.diff = Some(DiffViewState::new(
            "Current (HEAD)",
            "Incoming",
            current_text,
            None,
            true,
        ));
        if self.focused_group == 1 && self.split_editor_active {
            self.split_tabs.push(diff_tab);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            self.tabs.push(diff_tab);
            self.active_tab_idx = self.tabs.len() - 1;
        }
    }

    /// Opens the 3-Way Merge Editor (`Incoming | Current` top split + live `Result` bottom pane)
    /// for the active conflicted file (`merge-conflict.openMergeEditor`).
    pub(crate) fn open_merge_editor(&mut self) {
        self.leave_custom_editors();
        let Some(source) = self
            .active_tab()
            .filter(|t| t.special.is_none() && !t.merge_conflicts().is_empty())
            .cloned()
        else {
            self.status_message = "No merge conflicts found in the active file.".into();
            return;
        };
        let merge_tab = EditorTab::new_merge_editor(&source);
        if self.focused_group == 1 && self.split_editor_active {
            self.split_tabs.push(merge_tab);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            self.tabs.push(merge_tab);
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.input_focus = InputFocus::Editor;
    }

    /// Completes the merge in the 3-Way Merge Editor: writes resolved text into the shared buffer,
    /// saves the file to disk, stages it in Git, and switches back to the plain editor.
    pub(crate) fn complete_merge_editor(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((path, resolved, unresolved)) = self.tab_by_id(tab_id).and_then(|t| {
            let SpecialTab::MergeEditor(st) = t.special.as_ref()? else { return None };
            let text = t.buffer.text();
            let conflicts = sabicode_editor::parse_merge_conflicts(&text);
            let unresolved = (0..conflicts.len()).filter(|&i| st.choices.get(i).copied().flatten().is_none()).count();
            let resolved = apply_merge_choices(&text, &conflicts, &st.choices);
            Some((t.file_path.clone(), resolved, unresolved))
        }) else {
            return;
        };
        if unresolved > 0 {
            self.status_message = if unresolved == 1 {
                "1 conflict is still unresolved.".into()
            } else {
                format!("{unresolved} conflicts are still unresolved.")
            };
            return;
        }

        if let Some(t) = self.tab_by_id_mut(tab_id) {
            let len = t.buffer.len_chars();
            t.buffer.apply_edits(vec![sabicode_buffer::TextEdit {
                range: 0..len,
                new_text: resolved,
            }]);
            if let Err(e) = t.save() {
                self.status_message = format!("Merge applied, but save failed: {e}");
                return;
            }
        }
        self.close_tab_by_id(tab_id);
        // Back to the file, as VS Code does when the merge editor closes.
        if let Some(id) = path.as_deref().and_then(|p| {
            self.tabs
                .iter()
                .chain(self.split_tabs.iter())
                .find(|t| t.special.is_none() && t.diff.is_none() && t.file_path.as_deref() == Some(p))
                .map(|t| t.id)
        }) {
            self.activate_tab_by_id(id);
        }

        if let Some(p) = path
            && let Ok(rel) = p.strip_prefix(&self.workspace_root)
        {
            let rel_s = rel.to_string_lossy().replace('\\', "/");
            let _ = sabicode_git::git_stage_file(&self.workspace_root, &rel_s);
            self.spawn_git_refresh(cx);
        }
        self.status_message = "Merge completed and file staged.".into();
    }

    /// Handles `merge-conflict.*` commands from the Command Palette or keybindings.
    pub(crate) fn merge_conflict_command(&mut self, cmd: &str) -> bool {
        match cmd {
            "merge-conflict.next" => {
                if let Some(t) = self.active_tab_mut()
                    && !t.navigate_merge_conflict(false)
                {
                    self.status_message = "No merge conflicts in this file.".into();
                }
            }
            "merge-conflict.previous" => {
                if let Some(t) = self.active_tab_mut()
                    && !t.navigate_merge_conflict(true)
                {
                    self.status_message = "No merge conflicts in this file.".into();
                }
            }
            "merge-conflict.accept.current"
            | "merge-conflict.accept.incoming"
            | "merge-conflict.accept.both" => {
                let choice = match cmd {
                    "merge-conflict.accept.current" => ConflictChoice::Current,
                    "merge-conflict.accept.incoming" => ConflictChoice::Incoming,
                    _ => ConflictChoice::BothCurrentFirst,
                };
                if let Some(t) = self.active_tab_mut() {
                    let cur_line = t.primary_lsp_position().0;
                    let conflicts = t.merge_conflicts();
                    if let Some(idx) = conflicts
                        .iter()
                        .position(|c| cur_line >= c.start_line && cur_line <= c.end_line)
                        .or_else(|| (!conflicts.is_empty()).then_some(0))
                    {
                        t.resolve_merge_conflict(idx, choice);
                    }
                }
            }
            "merge-conflict.accept.all-current" => {
                if let Some(t) = self.active_tab_mut() {
                    let n = t.resolve_all_merge_conflicts(ConflictChoice::Current);
                    self.status_message = format!("Accepted Current for {n} conflict(s).");
                }
            }
            "merge-conflict.accept.all-incoming" => {
                if let Some(t) = self.active_tab_mut() {
                    let n = t.resolve_all_merge_conflicts(ConflictChoice::Incoming);
                    self.status_message = format!("Accepted Incoming for {n} conflict(s).");
                }
            }
            "merge-conflict.accept.all-both" => {
                if let Some(t) = self.active_tab_mut() {
                    let n = t.resolve_all_merge_conflicts(ConflictChoice::BothCurrentFirst);
                    self.status_message = format!("Accepted Both for {n} conflict(s).");
                }
            }
            "merge.openOnConflict" => self.open_merge_editor(),
            _ => return false,
        }
        true
    }

    /// Renders the 3-Way Git Merge Editor (`Incoming | Current` top split + live `Result` bottom pane).
    pub(crate) fn render_merge_editor(
        &self,
        group_idx: usize,
        tab: &EditorTab,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(SpecialTab::MergeEditor(state)) = tab.special.as_ref() else {
            return div().flex_1();
        };
        let tab_id = tab.id;
        let text = tab.buffer.text();
        let conflicts = sabicode_editor::parse_merge_conflicts(&text);
        let mut choices = state.choices.clone();
        choices.resize(conflicts.len(), None);
        let remaining = choices.iter().filter(|c| c.is_none()).count();
        let resolved_text = apply_merge_choices(&text, &conflicts, &choices);
        let lines_all: Vec<&str> = text.lines().collect();

        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let bar_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let border_col = self.c("panel.border", 0x2B2B2B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let primary_bg = tk("button.background", 0x0078D4);
        let primary_fg = tk("button.foreground", 0xFFFFFF);
        let inc_hdr_bg = self.theme_rgba(&["merge.incomingHeaderBackground"], 0x40A6FF55);
        let cur_hdr_bg = self.theme_rgba(&["merge.currentHeaderBackground"], 0x40C8AE55);
        let inc_body_bg = self.theme_rgba(&["merge.incomingContentBackground"], 0x40A6FF22);
        let cur_body_bg = self.theme_rgba(&["merge.currentContentBackground"], 0x40C8AE22);
        let accent = self.c("focusBorder", 0x0078D4);
        let lang_id = tab.language.id.clone();

        let render_code_slice = |range: std::ops::Range<usize>, tint: gpui::Rgba| -> Vec<gpui::Div> {
            let mut rows = Vec::new();
            for li in range {
                let raw = lines_all.get(li).copied().unwrap_or("");
                let spans = highlight_line(raw, &lang_id, &self.theme);
                rows.push(
                    div()
                        .min_h(px(19.0))
                        .w_full()
                        .px(px(8.0))
                        .bg(tint)
                        .flex()
                        .flex_row()
                        .whitespace_nowrap()
                        .font_family(MONO_FONT)
                        .text_size(px(12.5))
                        .child(
                            div()
                                .w(px(36.0))
                                .flex_shrink_0()
                                .text_color(muted)
                                .child(SharedString::from(format!("{:>3}", li + 1))),
                        )
                        .children(spans.into_iter().map(|sp| {
                            div()
                                .text_color(rgba(sp.color.to_u32()))
                                .child(SharedString::from(sp.text))
                        })),
                );
            }
            if rows.is_empty() {
                rows.push(
                    div()
                        .min_h(px(19.0))
                        .px(px(8.0))
                        .bg(tint)
                        .text_size(px(11.5))
                        .italic()
                        .text_color(muted)
                        .child("(empty)"),
                );
            }
            rows
        };

        let mut conflict_cards = Vec::new();
        for (idx, c) in conflicts.iter().enumerate() {
            let choice = choices[idx];
            let chip = |label: &'static str, target: ConflictChoice, cx: &mut Context<Self>| {
                let active = choice == Some(target);
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(if active { accent } else { border_col })
                    .bg(if active { tca(0x0078D433) } else { tca(0x00000000) })
                    .text_size(px(11.0))
                    .text_color(if active { fg } else { muted })
                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                    .child(label)
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(t) = this.tab_by_id_mut(tab_id)
                                && let Some(SpecialTab::MergeEditor(st)) = t.special.as_mut()
                            {
                                if st.choices.len() <= idx {
                                    st.choices.resize(idx + 1, None);
                                }
                                st.choices[idx] = if st.choices[idx] == Some(target) {
                                    None
                                } else {
                                    Some(target)
                                };
                            }
                            cx.notify();
                        }),
                    )
            };

            let status_badge = match choice {
                Some(ConflictChoice::Current) => "Resolved: Current",
                Some(ConflictChoice::Incoming) => "Resolved: Incoming",
                Some(ConflictChoice::BothCurrentFirst) => "Resolved: Both (Current + Incoming)",
                Some(ConflictChoice::BothIncomingFirst) => "Resolved: Both (Incoming + Current)",
                None => "Unresolved",
            };

            conflict_cards.push(
                div()
                    .w_full()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(border_col)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(28.0))
                            .px(px(10.0))
                            .bg(bar_bg)
                            .border_b_1()
                            .border_color(border_col)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(SharedString::from(format!(
                                        "Conflict #{} (lines {}–{}) · {}",
                                        idx + 1,
                                        c.start_line + 1,
                                        c.end_line + 1,
                                        status_badge
                                    ))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(chip("Accept Incoming", ConflictChoice::Incoming, cx))
                                    .child(chip("Accept Current", ConflictChoice::Current, cx))
                                    .child(chip("Accept Both", ConflictChoice::BothCurrentFirst, cx)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .bg(inc_hdr_bg)
                                            .text_size(px(11.0))
                                            .text_color(fg)
                                            .child(SharedString::from(format!(
                                                "Incoming ({})",
                                                if c.incoming_label.is_empty() { "branch" } else { &c.incoming_label }
                                            ))),
                                    )
                                    .children(render_code_slice(c.incoming_content_lines(), inc_body_bg)),
                            )
                            .child(div().w(px(1.0)).bg(border_col))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .bg(cur_hdr_bg)
                                            .text_size(px(11.0))
                                            .text_color(fg)
                                            .child(SharedString::from(format!(
                                                "Current ({})",
                                                if c.current_label.is_empty() { "HEAD" } else { &c.current_label }
                                            ))),
                                    )
                                    .children(render_code_slice(c.current_content_lines(), cur_body_bg)),
                            ),
                    ),
            );
        }

        // Result pane (bottom half): virtualized slice of `resolved_text`
        let res_lines: Vec<&str> = resolved_text.lines().collect();
        let res_scroll = state.result_scroll_line.min(res_lines.len().saturating_sub(1));
        let res_rows: Vec<gpui::Div> = res_lines
            .iter()
            .enumerate()
            .skip(res_scroll)
            .take(40)
            .map(|(li, raw)| {
                let is_marker = raw.starts_with("<<<<<<<") || *raw == "=======" || raw.starts_with(">>>>>>>");
                let spans = highlight_line(raw, &lang_id, &self.theme);
                div()
                    .min_h(px(19.0))
                    .w_full()
                    .px(px(8.0))
                    .when(is_marker, |d| d.bg(tca(0xF14C4C33)))
                    .flex()
                    .flex_row()
                    .whitespace_nowrap()
                    .font_family(MONO_FONT)
                    .text_size(px(12.5))
                    .child(
                        div()
                            .w(px(40.0))
                            .flex_shrink_0()
                            .text_color(muted)
                            .child(SharedString::from(format!("{:>3}", li + 1))),
                    )
                    .children(spans.into_iter().map(|sp| {
                        div()
                            .text_color(rgba(sp.color.to_u32()))
                            .child(SharedString::from(sp.text))
                    }))
            })
            .collect();

        let header_bar = div()
            .h(px(34.0))
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .bg(bar_bg)
            .border_b_1()
            .border_color(border_col)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .text_size(px(12.0))
                    .child(codicon(codicons::DIFF, 15.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(SharedString::from(if remaining == 0 {
                                "3-Way Merge Editor · All conflicts resolved".to_string()
                            } else {
                                format!("3-Way Merge Editor · {remaining} conflict(s) remaining")
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(border_col)
                            .text_size(px(11.0))
                            .text_color(fg)
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child("All Incoming")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(t) = this.tab_by_id_mut(tab_id) {
                                        let n = sabicode_editor::parse_merge_conflicts(&t.buffer.text()).len();
                                        if let Some(SpecialTab::MergeEditor(st)) = t.special.as_mut() {
                                            st.choices = vec![Some(ConflictChoice::Incoming); n];
                                        }
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(border_col)
                            .text_size(px(11.0))
                            .text_color(fg)
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child("All Current")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(t) = this.tab_by_id_mut(tab_id) {
                                        let n = sabicode_editor::parse_merge_conflicts(&t.buffer.text()).len();
                                        if let Some(SpecialTab::MergeEditor(st)) = t.special.as_mut() {
                                            st.choices = vec![Some(ConflictChoice::Current); n];
                                        }
                                    }
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(3.0))
                            .bg(primary_bg)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(primary_fg)
                            .hover(|s| s.opacity(0.9).cursor_pointer())
                            .child("Complete Merge")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.complete_merge_editor(tab_id, cx);
                                    cx.notify();
                                }),
                            ),
                    ),
            );

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .overflow_hidden()
            .child(header_bar)
            // Top half: side-by-side Incoming | Current conflict cards
            .child(
                div()
                    .id(("merge-top", ((group_idx as u64) << 48) | tab_id))
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .children(conflict_cards),
            )
            // Divider + Result pane header
            .child(
                div()
                    .h(px(24.0))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(10.0))
                    .bg(bar_bg)
                    .border_t_1()
                    .border_b_1()
                    .border_color(border_col)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(fg).child("Result"))
                    .child(
                        div()
                            .text_color(muted)
                            .child(SharedString::from(format!("{} lines", res_lines.len()))),
                    ),
            )
            // Bottom half: live Result preview
            .child(
                div()
                    .id(("merge-result", ((group_idx as u64) << 48) | tab_id))
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                        let dy = match ev.delta {
                            ScrollDelta::Lines(p) => p.y,
                            ScrollDelta::Pixels(p) => f32::from(p.y) / 19.0,
                        };
                        let step = (-dy * 3.0).round() as isize;
                        if let Some(t) = this.tab_by_id_mut(tab_id)
                            && let Some(SpecialTab::MergeEditor(st)) = t.special.as_mut()
                        {
                            st.result_scroll_line = (st.result_scroll_line as isize + step).max(0) as usize;
                        }
                        cx.notify();
                    }))
                    .children(res_rows),
            )
    }
}
