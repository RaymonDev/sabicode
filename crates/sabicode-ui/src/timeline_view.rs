//! Timeline view & Local History (`timelinePane.ts`, `localHistoryTimeline.ts`),
//! combining automatic on-save Local History snapshots with Git file commits in a unified
//! reverse-chronological timeline inside both the Explorer sidebar and the Secondary Side Bar.

use std::path::{Path, PathBuf};

use gpui::{Context, MouseButton, SharedString, div, prelude::*, px};
use sabicode_core::history::{
    LocalHistoryOptions, default_history_root, delete_entry, format_relative_time, list_entries,
    now_millis, read_entry_content, record_snapshot,
};
use sabicode_editor::{DiffViewState, EditorTab};
use sabicode_git::{git_file_history, git_show_commit_file};

use crate::palette::tca;
use crate::{SabiWorkbench, codicon, codicons};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineFilter {
    #[default]
    All,
    Local,
    Git,
}

#[derive(Debug, Clone)]
pub enum TimelineKind {
    LocalHistory { entry_id: String, source: String },
    GitCommit { sha: String, short_sha: String, author: String },
}

#[derive(Debug, Clone)]
pub struct TimelineItem {
    pub label: String,
    pub detail: String,
    pub relative_time: String,
    pub timestamp_ms: u64,
    pub kind: TimelineKind,
}

#[derive(Default)]
pub struct TimelineState {
    pub expanded: bool,
    pub filter: TimelineFilter,
    pub for_path: Option<PathBuf>,
    pub items: Vec<TimelineItem>,
    pub loading: bool,
    pub generation: u64,
}

impl SabiWorkbench {
    /// Reads `workbench.localHistory.*` configuration options.
    pub(crate) fn local_history_options(&self) -> LocalHistoryOptions {
        LocalHistoryOptions {
            enabled: self.config.get_bool("workbench.localHistory.enabled").unwrap_or(true),
            max_file_entries: self
                .config
                .get_u64("workbench.localHistory.maxFileEntries")
                .unwrap_or(50) as usize,
            max_file_size_kb: self
                .config
                .get_u64("workbench.localHistory.maxFileSize")
                .unwrap_or(256) as usize,
            merge_window_secs: self
                .config
                .get_u64("workbench.localHistory.mergeWindow")
                .unwrap_or(10),
        }
    }

    /// Records a Local History snapshot for `file_path` (called automatically on save & before restore).
    pub(crate) fn record_local_history(&mut self, file_path: &Path, content: &str, source: &str) {
        let opts = self.local_history_options();
        let Some(root) = default_history_root() else {
            return;
        };
        if let Ok(Some(_)) = record_snapshot(&root, file_path, content, source, opts)
            && self.timeline.for_path.as_deref() == Some(file_path)
        {
            // Force a quick reload next frame if Timeline is showing this file.
            self.timeline.for_path = None;
        }
    }

    /// Ensures the Timeline entries match the active editor file when Timeline is visible.
    pub(crate) fn sync_timeline_if_visible(&mut self, cx: &mut Context<Self>) {
        let visible = (self.sidebar_visible
            && self.active_activity == crate::ActivityView::Explorer
            && self.timeline.expanded)
            || (self.secondary_sidebar_visible
                && self.secondary_sidebar_view == crate::layout_aux::SecondaryView::Timeline);
        if !visible {
            return;
        }
        let active_path = self.active_tab().and_then(|t| t.file_path.clone());
        if active_path != self.timeline.for_path && !self.timeline.loading {
            self.refresh_timeline_for_active(cx);
        }
    }

    /// Loads Local History snapshots + Git file commits asynchronously for the active file.
    pub(crate) fn refresh_timeline_for_active(&mut self, cx: &mut Context<Self>) {
        let path = self.active_tab().and_then(|t| t.file_path.clone());
        self.timeline.for_path = path.clone();
        self.timeline.generation = self.timeline.generation.wrapping_add(1);
        let ticket = self.timeline.generation;
        let Some(file_path) = path else {
            self.timeline.items.clear();
            self.timeline.loading = false;
            return;
        };
        let ws = self.repo_root_for_path(&file_path);
        let hist_root = default_history_root();
        self.timeline.loading = true;
        cx.spawn(async move |this, cx| {
            let items = cx
                .background_executor()
                .spawn(async move {
                    let now = now_millis();
                    let mut out: Vec<TimelineItem> = Vec::new();
                    if let Some(root) = hist_root {
                        for e in list_entries(&root, &file_path) {
                            out.push(TimelineItem {
                                label: e.source.clone(),
                                detail: format!(
                                    "Local History · {}",
                                    sabicode_fs::format_byte_size(e.size_bytes as u64)
                                ),
                                relative_time: format_relative_time(e.timestamp_ms, now),
                                timestamp_ms: e.timestamp_ms,
                                kind: TimelineKind::LocalHistory {
                                    entry_id: e.id,
                                    source: e.source,
                                },
                            });
                        }
                    }
                    for c in git_file_history(&ws, &file_path, 40) {
                        out.push(TimelineItem {
                            label: c.summary,
                            detail: format!("{} · {}", c.short_sha, c.author),
                            relative_time: c.relative_date,
                            timestamp_ms: c.timestamp_ms,
                            kind: TimelineKind::GitCommit {
                                sha: c.sha,
                                short_sha: c.short_sha,
                                author: c.author,
                            },
                        });
                    }
                    out.sort_by_key(|i| std::cmp::Reverse(i.timestamp_ms));
                    out
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.timeline.generation == ticket {
                    wb.timeline.items = items;
                    wb.timeline.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens a 2-way diff comparing the chosen Timeline snapshot or Git commit against the current file.
    pub(crate) fn open_timeline_diff(&mut self, idx: usize) {
        let Some(file_path) = self.timeline.for_path.clone() else {
            return;
        };
        let Some(item) = self.timeline.items.get(idx).cloned() else {
            return;
        };
        let (old_text, label_suffix) = match &item.kind {
            TimelineKind::LocalHistory { entry_id, .. } => {
                let Some(root) = default_history_root() else {
                    return;
                };
                match read_entry_content(&root, &file_path, entry_id) {
                    Ok(txt) => (txt, format!("Local History · {}", item.relative_time)),
                    Err(e) => {
                        self.status_message = format!("Could not read snapshot: {e}");
                        return;
                    }
                }
            }
            TimelineKind::GitCommit { sha, short_sha, .. } => {
                let ws = self.repo_root_for_path(&file_path);
                let rel = file_path
                    .strip_prefix(&ws)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                match git_show_commit_file(&ws, &rel, sha) {
                    Some(txt) => (txt, short_sha.clone()),
                    None => {
                        self.status_message = format!("Could not load commit {short_sha}.");
                        return;
                    }
                }
            }
        };

        let cur_text = self
            .tabs
            .iter()
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
            .find(|t| t.file_path.as_deref() == Some(file_path.as_path()) && t.is_plain_text_editor())
            .map(|t| t.buffer.text())
            .or_else(|| std::fs::read_to_string(&file_path).ok())
            .unwrap_or_default();

        let file_name = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let lang = self.syntax_registry.detect_language(&file_path);
        let mut diff_tab = EditorTab::new_untitled(
            format!("{file_name} ({label_suffix} ↔ Current)"),
            &cur_text,
            lang,
        );
        diff_tab.file_path = Some(file_path.clone());
        diff_tab.attach_syntax(&self.syntax_registry);
        diff_tab.diff = Some(DiffViewState::new(
            format!("{file_name} ({label_suffix})"),
            format!("{file_name} (Working Tree)"),
            old_text,
            None,
            false,
        ));
        self.push_editor_tab_in_focused_group(diff_tab);
    }

    /// Restores the contents of a Timeline snapshot or Git commit into the file, saving a
    /// `"Before Restore"` Local History snapshot first so the operation is always reversible.
    pub(crate) fn restore_timeline_entry(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(file_path) = self.timeline.for_path.clone() else {
            return;
        };
        let Some(item) = self.timeline.items.get(idx).cloned() else {
            return;
        };
        let restored = match &item.kind {
            TimelineKind::LocalHistory { entry_id, .. } => {
                let Some(root) = default_history_root() else {
                    return;
                };
                match read_entry_content(&root, &file_path, entry_id) {
                    Ok(txt) => txt,
                    Err(e) => {
                        self.status_message = format!("Could not read snapshot: {e}");
                        return;
                    }
                }
            }
            TimelineKind::GitCommit { sha, short_sha, .. } => {
                let ws = self.repo_root_for_path(&file_path);
                let rel = file_path
                    .strip_prefix(&ws)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                match git_show_commit_file(&ws, &rel, sha) {
                    Some(txt) => txt,
                    None => {
                        self.status_message = format!("Could not read commit {short_sha}.");
                        return;
                    }
                }
            }
        };

        // Snapshot current contents before replacing so restore is never destructive: the editor's text when
        // it has unsaved changes (they would be replaced too), else the file on disk.
        let unsaved = self
            .all_tabs()
            .find(|t| t.file_path.as_deref() == Some(file_path.as_path()) && t.is_plain_text_editor() && t.is_dirty())
            .map(|t| t.buffer.text());
        if let Some(existing) = unsaved.or_else(|| std::fs::read_to_string(&file_path).ok()) {
            self.record_local_history(&file_path, &existing, "Before Restore");
        }
        if let Err(e) = std::fs::write(&file_path, &restored) {
            self.status_message = format!("Restore failed: {e}");
            return;
        }
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            if tab.file_path.as_deref() == Some(file_path.as_path()) && tab.is_plain_text_editor() {
                tab.buffer.replace_all_text(&restored);
                tab.disk_stamp = sabicode_editor::read_disk_stamp(&file_path);
                tab.clamp_cursors();
            }
        }
        self.lsp_sync_all();
        self.refresh_git_state();
        self.refresh_timeline_for_active(cx);
        self.status_message = format!("Restored '{}' ({}).", item.label, item.relative_time);
    }

    /// Deletes one Local History snapshot entry.
    pub(crate) fn delete_timeline_entry(&mut self, idx: usize, cx: &mut Context<Self>) {
        let Some(file_path) = self.timeline.for_path.clone() else {
            return;
        };
        let Some(TimelineKind::LocalHistory { entry_id, .. }) =
            self.timeline.items.get(idx).map(|i| i.kind.clone())
        else {
            return;
        };
        if let Some(root) = default_history_root()
            && let Ok(true) = delete_entry(&root, &file_path, &entry_id)
        {
            self.refresh_timeline_for_active(cx);
            self.status_message = "Deleted local history snapshot.".into();
        }
    }

    /// Renders the scrollable Timeline list (used in both Explorer's TIMELINE drawer and the Secondary Side Bar).
    pub(crate) fn render_timeline_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let fg = self.c("sideBar.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let hover_bg = self.c("list.hoverBackground", 0x2A2D2E);
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let filter = self.timeline.filter;

        let filtered: Vec<(usize, &TimelineItem)> = self
            .timeline
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                matches!(
                    (filter, &it.kind),
                    (TimelineFilter::All, _)
                        | (TimelineFilter::Local, TimelineKind::LocalHistory { .. })
                        | (TimelineFilter::Git, TimelineKind::GitCommit { .. })
                )
            })
            .collect();

        let filter_pill = |f: TimelineFilter, text: &'static str, cx: &mut Context<Self>| {
            let active = f == filter;
            div()
                .px(px(6.0))
                .h(px(18.0))
                .rounded(px(2.0))
                .bg(if active { act_border } else { tca(0xFFFFFF10) })
                .text_size(px(10.5))
                .text_color(if active { self.c("button.foreground", 0xFFFFFF) } else { muted })
                .flex()
                .items_center()
                .hover(|s| s.cursor_pointer())
                .child(text)
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.timeline.filter = f;
                        cx.notify();
                    }),
                )
        };

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            // Compact Filter + Refresh Strip
            .child(
                div()
                    .h(px(24.0))
                    .w_full()
                    .flex_shrink_0()
                    .px(px(10.0))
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
                            .gap(px(4.0))
                            .child(filter_pill(TimelineFilter::All, "All", cx))
                            .child(filter_pill(TimelineFilter::Local, "Local", cx))
                            .child(filter_pill(TimelineFilter::Git, "Git", cx)),
                    )
                    .child(
                        div()
                            .w(px(18.0))
                            .h(px(18.0))
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(muted)
                            .hover(move |s| s.bg(hover_bg).text_color(fg).cursor_pointer())
                            .child(codicon(codicons::REFRESH, 13.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.refresh_timeline_for_active(cx);
                                    cx.notify();
                                }),
                            ),
                    ),
            )
            // Timeline Entries Scroll List
            .child(
                div()
                    .id("timeline-entries-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .py(px(2.0))
                    .children((self.timeline.loading && filtered.is_empty()).then(|| {
                        div()
                            .px(px(12.0))
                            .py(px(6.0))
                            .text_size(px(11.5))
                            .text_color(muted)
                            .child("Loading timeline…")
                    }))
                    .children((!self.timeline.loading && filtered.is_empty()).then(|| {
                        let msg = if self.timeline.for_path.is_none() {
                            "Open a saved file to view its timeline."
                        } else {
                            "No timeline entries yet. Save the file to create a Local History snapshot."
                        };
                        div()
                            .px(px(12.0))
                            .py(px(8.0))
                            .text_size(px(11.5))
                            .text_color(muted)
                            .child(msg)
                    }))
                    .children(filtered.into_iter().map(|(orig_idx, item)| {
                        let is_local = matches!(item.kind, TimelineKind::LocalHistory { .. });
                        let icon = if is_local {
                            codicons::HISTORY
                        } else {
                            codicons::GIT_COMMIT
                        };
                        let icon_col = if is_local {
                            self.c("charts.blue", 0x3794FF)
                        } else {
                            self.c("gitDecoration.modifiedResourceForeground", 0xE2C08D)
                        };
                        let label = item.label.clone();
                        let rel = item.relative_time.clone();
                        let detail = item.detail.clone();

                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .hover(move |s| s.bg(hover_bg).cursor_pointer())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_timeline_diff(orig_idx);
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(icon_col)
                                            .child(codicon(icon, 14.0)),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .flex()
                                            .flex_col()
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(fg)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(SharedString::from(label)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(muted)
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .child(SharedString::from(format!("{detail} · {rel}"))),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(2.0))
                                    // Restore Contents button
                                    .child(
                                        div()
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .rounded(px(2.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(muted)
                                            .hover(move |s| s.bg(tca(0xFFFFFF18)).text_color(fg).cursor_pointer())
                                            .child(codicon(codicons::DISCARD, 13.0))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.restore_timeline_entry(orig_idx, cx);
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                                    // Delete Local History entry button
                                    .children(is_local.then(|| {
                                        div()
                                            .w(px(18.0))
                                            .h(px(18.0))
                                            .rounded(px(2.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(muted)
                                            .hover(move |s| s.bg(tca(0xFFFFFF18)).text_color(fg).cursor_pointer())
                                            .child(codicon(codicons::TRASH, 12.5))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.delete_timeline_entry(orig_idx, cx);
                                                    cx.notify();
                                                }),
                                            )
                                    })),
                            )
                    })),
            )
    }
}
