//! File and window lifecycle (VS Code's `fileActions.ts`, `workspaceActions.ts`, `windowActions.ts` and the
//! dirty-editor confirmation of `editorClose` / `lifecycleService`):
//! - New File, Open File..., Open Folder..., Open Recent, New Window, Save As..., Save All, Close Window,
//!   Exit, Reopen Closed Editor, Revert File and the Open Recent submenu (the menus are in `menubar.rs`).
//! - "Do you want to save the changes...?" before an editor or the window closes with unsaved changes.
//! - The workspace session (open editors, caret) saved as it changes and restored on the next start, and
//!   the recent folders / files list (`sabicode_core::session`).
//! - Auto Save (`files.autoSave`: `afterDelay`, `onFocusChange`, `onWindowChange`; File > Auto Save), ported
//!   from `textFileEditorModelManager.ts` / `filesConfigurationService.ts`.
//! - Single instance: files opened from outside while this window runs come here (`sabicode_core::instance`).
//!
//! Dialogs are the platform's (GPUI `prompt`, `prompt_for_paths`, `prompt_for_new_path`) and answer
//! asynchronously, so editors are identified by `EditorTab::id`, not by index. A folder opens in a fresh
//! SabiCode process (the current one exits when it replaces its own window), like VS Code reloading the
//! window: every subsystem starts clean for the new workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext, Context, MouseButton, PathPromptOptions, PromptLevel, SharedString, div, prelude::*, px};
use sabicode_core::session::{HotExitEntry, HotExitManifest, Recent, Session, SessionTab};
use sabicode_editor::{DiskConflict, EditorTab, read_disk_stamp};

use crate::palette::tc;
use crate::{InputFocus, QuickInputMode, SabiWorkbench};

/// Runs after the user answered a dialog (or right away when nothing needs asking).
type Then = Box<dyn FnOnce(&mut SabiWorkbench, &mut Context<SabiWorkbench>)>;
/// Like [`Then`], with whether every editor could be saved.
type ThenSaved = Box<dyn FnOnce(&mut SabiWorkbench, bool, &mut Context<SabiWorkbench>)>;

#[derive(Default)]
pub struct FilesState {
    /// The workbench window (for dialogs); set once the window exists.
    pub window: Option<AnyWindowHandle>,
    /// The window is closing for good (the dirty check passed or was answered).
    pub closing: bool,
    /// Editors closed in this session, the last one at the end (Reopen Closed Editor).
    closed: Vec<SessionTab>,
    /// Open Recent submenu, loaded when the File menu opens.
    menu_recent: Vec<RecentItem>,
    /// File > Open Recent entries while the picker is open.
    recent: Vec<RecentItem>,
    /// Entry picked in Open Recent, opened by `sabicode.files.openRecentPick`.
    pending_recent: Option<RecentItem>,
    /// Next `Untitled-N` number.
    pub(crate) untitled: usize,
    /// Fingerprint of the last saved session (open editors + active one + layout).
    session_sig: u64,
    /// Hot Exit backup fingerprint and debounce timestamp.
    hot_exit_sig: u64,
    hot_exit_dirty_since: Option<Instant>,
    /// This window's entry for later launches, and the requests they sent.
    pub instance: Option<sabicode_core::instance::Registration>,
    pub instance_rx: Option<Receiver<sabicode_core::instance::OpenRequest>>,
    /// The registration while a worker thread makes it (it lands in `instance`).
    pub instance_pending: Option<Receiver<Option<sabicode_core::instance::Registration>>>,
    /// Auto Save: per editor, the buffer version last seen and since when it has not changed.
    autosave_seen: HashMap<u64, (u64, Instant)>,
    /// Auto Save on focus change: the active editor and whether it had the focus, last tick.
    autosave_focus: Option<(u64, bool)>,
}

/// How many closed editors can be reopened, and entries per group of the Open Recent submenu
/// (`MenubarControl.MAX_MENU_RECENT_ENTRIES`).
const MAX_CLOSED: usize = 20;
const MAX_MENU_RECENT: usize = 10;

#[derive(Clone)]
struct RecentItem {
    path: PathBuf,
    folder: bool,
}

impl FilesState {
    /// Remembers an editor that is about to close.
    pub(crate) fn note_closed(&mut self, tab: &EditorTab) {
        let Some(path) = tab.file_path.clone().filter(|_| tab.webview.is_none() && tab.diff.is_none()) else { return };
        let position = tab.buffer.char_to_position(tab.primary_cursor().head.min(tab.buffer.len_chars()));
        self.closed.retain(|c| c.path != path);
        self.closed.push(SessionTab { path, line: position.line, column: position.character_utf16 });
        if self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
    }

    pub(crate) fn has_closed(&self) -> bool {
        !self.closed.is_empty()
    }

    pub(crate) fn has_menu_recent(&self) -> bool {
        !self.menu_recent.is_empty()
    }
}


impl SabiWorkbench {
    // ----------------------------------------------------------------------------------------------
    // Commands
    // ----------------------------------------------------------------------------------------------

    /// File commands; returns whether `cmd` was one of them.
    pub(crate) fn files_command(&mut self, cmd: &str, cx: &mut Context<Self>) -> bool {
        match cmd {
            "workbench.action.files.newUntitledFile" => self.files_new_untitled(),
            "workbench.action.files.openFile" => self.files_open_file(cx),
            "workbench.action.files.openFolder" => self.files_pick_folder(false, cx),
            "workbench.action.newWindow" => self.files_pick_folder(true, cx),
            "workbench.action.openRecent" => self.files_open_recent(),
            "sabicode.files.openRecentPick" => {
                if let Some(item) = self.files.pending_recent.take() {
                    self.open_recent_item(item, cx);
                }
            }
            "workbench.action.reopenClosedEditor" => {
                while let Some(c) = self.files.closed.pop() {
                    if c.path.is_file() {
                        self.open_file_at_location(&c.path, c.line, c.column);
                        break;
                    }
                }
            }
            "workbench.action.clearRecentFiles" => {
                Recent::default().save();
                self.files.menu_recent.clear();
                self.status_message = "Recently opened cleared.".into();
            }
            "workbench.action.files.revert" => self.files_revert(),
            "workbench.action.files.save" => self.files_save_active(cx),
            "workbench.action.files.saveAs" => {
                if let Some(id) = self
                    .active_tab()
                    .filter(|t| !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
                    .map(|t| t.id)
                {
                    self.files_save_as(id, cx, None);
                }
            }
            "workbench.action.files.saveAll" => {
                let ids = self.dirty_tab_ids();
                self.files_save_tabs(ids, cx, Box::new(|_, _, _| {}));
            }
            "workbench.action.closeActiveEditor" => {
                if let Some(id) = self.active_tab().map(|t| t.id) {
                    self.files_request_close_tab(id, cx);
                }
            }
            "workbench.action.closeWindow" | "workbench.action.quit" => self.files_close_window(cx),
            "workbench.action.toggleAutoSave" => {
                let mode = if self.auto_save_mode() == "off" { "afterDelay" } else { "off" };
                self.write_user_setting("files.autoSave", serde_json::json!(mode));
            }
            "workbench.action.closeOtherEditors"
            | "workbench.action.closeEditorsToTheRight"
            | "workbench.action.closeUnmodifiedEditors"
            | "workbench.action.closeAllEditors" => {
                let (group, active) = (self.group_tabs(self.focused_group), self.group_active_idx(self.focused_group));
                let ids: Vec<u64> = group
                    .iter()
                    .enumerate()
                    .filter(|(i, t)| {
                        !t.pinned
                            && match cmd {
                                "workbench.action.closeOtherEditors" => *i != active,
                                "workbench.action.closeEditorsToTheRight" => *i > active,
                                "workbench.action.closeUnmodifiedEditors" => !t.is_dirty(),
                                _ => true,
                            }
                    })
                    .map(|(_, t)| t.id)
                    .collect();
                self.files_close_tabs(ids, cx);
            }
            _ => return false,
        }
        true
    }

    /// Ctrl+S: saves the active editor, asking for a name when untitled, or warning if the file
    /// changed externally on disk while dirty.
    pub(crate) fn files_save_active(&mut self, cx: &mut Context<Self>) {
        if self.active_tab().is_some_and(|t| t.diff.as_ref().is_some_and(|d| d.modified_readonly)) {
            self.status_message = "Staged index diff is read-only.".into();
            return;
        }
        if self.active_tab().is_some_and(|t| {
            t.is_non_text_special()
                || matches!(t.special, Some(sabicode_editor::SpecialTab::MarkdownPreview { .. }))
        }) {
            return;
        }
        if let Some(tab_id) = self
            .active_tab()
            .filter(|t| matches!(t.special, Some(sabicode_editor::SpecialTab::MergeEditor(_))))
            .map(|t| t.id)
        {
            self.complete_merge_editor(tab_id, cx);
            return;
        }
        let Some((id, untitled, conflict, title)) = self.active_tab().map(|t| {
            let c = t.disk_conflict.or_else(|| t.check_disk_conflict());
            (t.id, t.file_path.is_none() && t.webview.is_none(), c, t.title.clone())
        }) else {
            return;
        };
        if untitled {
            self.files_save_as(id, cx, None);
            return;
        }
        if let Some(conflict) = conflict {
            if let Some(path) = self.tab_by_id(id).and_then(|t| t.file_path.clone()) {
                self.set_disk_conflict_for_path(&path, Some(conflict));
            }
            let Some(window) = self.files.window else {
                self.save_active_tab();
                return;
            };
            let (msg, detail, buttons) = match conflict {
                DiskConflict::Modified => (
                    format!("The content of {title} is newer on disk."),
                    "Choose Overwrite to save your changes over the file on disk, or Revert to load the version from disk.".to_string(),
                    ["Overwrite", "Revert", "Cancel"],
                ),
                DiskConflict::Deleted => (
                    format!("{title} was deleted from disk."),
                    "Choose Save to recreate the file with your current edits.".to_string(),
                    ["Save", "Cancel", ""],
                ),
            };
            cx.spawn(async move |this, cx| {
                let Ok(rx) = cx.update_window(window, |_, window, cx| {
                    if conflict == DiskConflict::Deleted {
                        window.prompt(PromptLevel::Warning, &msg, Some(&detail), &["Save", "Cancel"], cx)
                    } else {
                        window.prompt(PromptLevel::Warning, &msg, Some(&detail), &buttons, cx)
                    }
                }) else {
                    return;
                };
                let Ok(answer) = rx.await else { return };
                let _ = this.update(cx, |wb, cx| {
                    match (conflict, answer) {
                        (_, 0) => wb.force_save_tab(id),
                        (DiskConflict::Modified, 1) => {
                            wb.activate_tab_by_id(id);
                            wb.files_revert();
                        }
                        _ => {}
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        self.save_active_tab();
    }

    /// Saves tab `id` unconditionally (after user confirms Overwrite / Save to Recreate).
    pub(crate) fn force_save_tab(&mut self, id: u64) {
        if let Some(path) = self.tab_by_id(id).and_then(|t| t.file_path.clone()) {
            self.set_disk_conflict_for_path(&path, None);
        }
        let saved_active = (self.focused_group, self.active_tab_idx, self.active_split_tab_idx);
        if self.activate_tab_by_id(id) {
            self.save_active_tab();
            (self.focused_group, self.active_tab_idx, self.active_split_tab_idx) = saved_active;
        }
    }

    pub(crate) fn set_disk_conflict_for_path(&mut self, path: &Path, conflict: Option<DiskConflict>) {
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            if tab.file_path.as_deref() == Some(path) {
                tab.disk_conflict = conflict;
            }
        }
    }

    pub(crate) fn sync_disk_stamp_for_path(&mut self, path: &Path) {
        let stamp = read_disk_stamp(path);
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            if tab.file_path.as_deref() == Some(path) {
                tab.disk_stamp = stamp;
                tab.disk_conflict = None;
            }
        }
    }

    /// Revert File: drops the unsaved changes and loads the file from disk again across all split panes.
    pub(crate) fn files_revert(&mut self) {
        let registry = std::sync::Arc::clone(&self.syntax_registry);
        let Some((path, position)) = self
            .active_tab()
            .filter(|t| t.webview.is_none() && !t.diff.as_ref().is_some_and(|d| d.modified_readonly))
            .and_then(|t| {
            let p = t.file_path.clone()?;
            let pos = t.buffer.char_to_position(t.primary_cursor().head.min(t.buffer.len_chars()));
            Some((p, pos))
        }) else {
            return;
        };
        match sabicode_fs::read_text_file(&path) {
            Ok(decoded) => {
                let stamp = read_disk_stamp(&path);
                if let Some(tab) = self.active_tab_mut() {
                    // Replace in-place so all split views sharing this buffer update together.
                    tab.buffer.replace_all_text(&decoded.text);
                    tab.encoding = decoded.encoding;
                    tab.break_undo_group();
                    tab.attach_syntax(&registry);
                    tab.reveal_line_column(position.line, position.character_utf16);
                }
                for t in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                    if t.file_path.as_deref() == Some(path.as_path()) {
                        t.encoding = decoded.encoding;
                        t.disk_stamp = stamp;
                        t.disk_conflict = None;
                        t.clamp_cursors();
                    }
                }
                self.status_message = format!("Reverted {}", display_name(&path));
                self.lsp_sync_all();
                self.refresh_git_state();
            }
            Err(e) => self.status_message = format!("Could not revert {}: {e}", path.display()),
        }
    }

    fn files_new_untitled(&mut self) {
        self.files.untitled += 1;
        let language = self.syntax_registry.detect_language("untitled.txt");
        let tab = EditorTab::new_untitled(format!("Untitled-{}", self.files.untitled), "", language);
        self.push_tab_in_focused_group(tab);
        self.leave_custom_editors();
        self.input_focus = InputFocus::Editor;
    }

    fn files_open_file(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Open".into()) };
        self.pick_paths(options, cx, |wb, paths, _| wb.files_open_paths(paths));
    }

    fn files_open_paths(&mut self, paths: Vec<PathBuf>) {
        for path in &paths {
            self.open_or_focus_file(path);
        }
        self.input_focus = InputFocus::Editor;
        remember_files(paths);
    }

    fn files_pick_folder(&mut self, new_window: bool, cx: &mut Context<Self>) {
        let prompt = if new_window { "Open in New Window" } else { "Open Folder" };
        let options = PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(prompt.into()) };
        self.pick_paths(options, cx, move |wb, paths, cx| {
            if let Some(folder) = paths.into_iter().next() {
                wb.files_open_folder(folder, new_window, cx);
            }
        });
    }

    /// Opens `folder` in a new window, or in place of this one (after the unsaved-changes check).
    fn files_open_folder(&mut self, folder: PathBuf, new_window: bool, cx: &mut Context<Self>) {
        if new_window {
            match spawn_window(&folder) {
                Ok(()) => self.status_message = format!("Opening {} in a new window.", display_name(&folder)),
                Err(e) => self.status_message = format!("Could not open a new window: {e}"),
            }
            return;
        }
        if same_path(&folder, &self.workspace_root) {
            self.status_message = format!("{} is already open.", display_name(&folder));
            return;
        }
        if self.hot_exit_mode() == "onExitAndWindowClose" {
            self.files_save_session();
            self.files_flush_hot_exit();
            match spawn_window(&folder) {
                Ok(()) => {
                    self.files.closing = true;
                    cx.quit();
                }
                Err(e) => self.status_message = format!("Could not open {}: {e}", folder.display()),
            }
            return;
        }
        let dirty = self.dirty_tab_ids();
        self.confirm_unsaved(
            dirty,
            cx,
            Box::new(move |wb, cx| {
                wb.files_save_session();
                HotExitManifest::clear_workspace(&wb.workspace_root);
                match spawn_window(&folder) {
                    Ok(()) => {
                        wb.files.closing = true;
                        cx.quit();
                    }
                    Err(e) => wb.status_message = format!("Could not open {}: {e}", folder.display()),
                }
            }),
        );
    }

    // ----------------------------------------------------------------------------------------------
    // Open Recent
    // ----------------------------------------------------------------------------------------------

    /// Recently opened folders (except this one), then files, that still exist.
    fn recent_items(&self) -> Vec<RecentItem> {
        let recent = Recent::load();
        let folders = recent
            .folders
            .into_iter()
            .filter(|p| p.is_dir() && !same_path(p, &self.workspace_root))
            .map(|path| RecentItem { path, folder: true });
        let files = recent.files.into_iter().filter(|p| p.is_file()).map(|path| RecentItem { path, folder: false });
        folders.chain(files).collect()
    }

    pub(crate) fn load_recent_for_menu(&mut self) {
        self.files.menu_recent = self.recent_items();
    }

    /// Folders (or files) of the Open Recent submenu: index for [`Self::open_recent_from_menu`] and path.
    pub(crate) fn recent_for_menu(&self, folders: bool) -> Vec<(usize, String)> {
        let items = self.files.menu_recent.iter().enumerate().filter(|(_, r)| r.folder == folders);
        items.take(MAX_MENU_RECENT).map(|(i, r)| (i, r.path.display().to_string())).collect()
    }

    pub(crate) fn open_recent_from_menu(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.files.menu_recent.get(index).cloned() {
            self.open_recent_item(item, cx);
        }
    }

    fn open_recent_item(&mut self, item: RecentItem, cx: &mut Context<Self>) {
        if item.folder {
            self.files_open_folder(item.path, false, cx);
        } else {
            self.files_open_paths(vec![item.path]);
        }
    }

    fn files_open_recent(&mut self) {
        self.files.recent = self.recent_items();
        if self.files.recent.is_empty() {
            self.status_message = "No recently opened folders or files.".into();
            return;
        }
        self.quick_input_mode = QuickInputMode::Recent;
        self.quick_input_query.clear();
        self.quick_input_selected_idx = 0;
        self.quick_input_open = true;
        self.input_focus = InputFocus::QuickInput;
    }

    fn recent_filtered(&self) -> Vec<&RecentItem> {
        let q = self.quick_input_query.trim().to_lowercase();
        self.files
            .recent
            .iter()
            .filter(|r| q.is_empty() || r.path.to_string_lossy().to_lowercase().contains(&q))
            .collect()
    }

    pub(crate) fn recent_count(&self) -> usize {
        self.recent_filtered().len()
    }

    /// Enter in Open Recent: the pick opens once the picker has closed.
    pub(crate) fn recent_accept(&mut self) {
        let picked = self.recent_filtered().get(self.quick_input_selected_idx).map(|r| (*r).clone());
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query.clear();
        self.input_focus = InputFocus::Editor;
        if picked.is_some() {
            self.files.pending_recent = picked;
            self.deferred_command = Some("sabicode.files.openRecentPick".into());
        }
    }

    pub(crate) fn render_recent_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let selected = self.quick_input_selected_idx;
        let quick_bg = self.c("quickInput.background", 0x222222);
        let first = (selected + 1).saturating_sub(14);
        self.recent_filtered()
            .into_iter()
            .enumerate()
            .skip(first)
            .take(14)
            .map(|(idx, item)| {
                let is_sel = idx == selected;
                let name = display_name(&item.path);
                let parent = item.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                div()
                    .h(px(24.0))
                    .w_full()
                    .px(px(10.0))
                    .rounded(px(2.0))
                    .bg(if is_sel { tc(0x04395E) } else { quick_bg })
                    .text_color(if is_sel { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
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
                            this.recent_accept();
                            this.run_deferred_command(cx);
                            cx.notify();
                        }),
                    )
                    .child(crate::codicon(if item.folder { crate::codicons::FOLDER } else { crate::codicons::FILE }, 14.0))
                    .child(SharedString::from(name))
                    .child(div().text_size(px(11.0)).text_color(tc(0x9D9D9D)).overflow_hidden().text_ellipsis().child(SharedString::from(parent)))
            })
            .collect()
    }

    // ----------------------------------------------------------------------------------------------
    // Saving
    // ----------------------------------------------------------------------------------------------

    /// Save As: asks for a path, then writes the editor there (it becomes that file's editor).
    pub(crate) fn files_save_as(&mut self, id: u64, cx: &mut Context<Self>, then: Option<ThenSaved>) {
        let Some(tab) = self.tab_by_id(id) else { return };
        let dir = tab
            .file_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.workspace_root.clone());
        let name = tab.title.clone();
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let chosen = rx.await.ok().and_then(Result::ok).flatten();
            let _ = this.update(cx, |wb, cx| {
                let saved = chosen.is_some_and(|path| wb.save_tab_to(id, path));
                if let Some(then) = then {
                    then(wb, saved, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_tab_to(&mut self, id: u64, path: PathBuf) -> bool {
        let registry = std::sync::Arc::clone(&self.syntax_registry);
        let Some(tab) = self.tab_by_id_mut(id) else { return false };
        let previous = tab.file_path.replace(path.clone());
        let previous_title = std::mem::replace(&mut tab.title, display_name(&path));
        match tab.save() {
            Ok(true) => {
                tab.language = registry.detect_language(&path);
                tab.attach_syntax(&registry);
            }
            Ok(false) => return false,
            Err(e) => {
                tab.file_path = previous;
                tab.title = previous_title;
                self.status_message = format!("Could not save {}: {e}", path.display());
                return false;
            }
        }
        self.status_message = format!("Saved {}", display_name(&path));
        self.lsp_sync_all();
        self.refresh_tree();
        self.refresh_git_state();
        remember_files(vec![path]);
        true
    }

    /// Saves editors `ids` in order, asking for a name for untitled ones; `then` learns whether all were
    /// saved (a cancelled name dialog or a write error stops there).
    fn files_save_tabs(&mut self, mut ids: Vec<u64>, cx: &mut Context<Self>, then: ThenSaved) {
        while !ids.is_empty() {
            let id = ids.remove(0);
            let Some(tab) = self.tab_by_id(id) else { continue };
            if tab.file_path.is_none() && tab.webview.is_none() {
                self.files_save_as(
                    id,
                    cx,
                    Some(Box::new(move |wb, saved, cx| {
                        if saved {
                            wb.files_save_tabs(ids, cx, then);
                        } else {
                            then(wb, false, cx);
                        }
                    })),
                );
                return;
            }
            if !self.save_tab_in_place(id) {
                then(self, false, cx);
                return;
            }
        }
        then(self, true, cx);
    }

    /// Saves an editor that has a file (or is a custom editor) through the regular save path.
    fn save_tab_in_place(&mut self, id: u64) -> bool {
        let saved_active = (self.focused_group, self.active_tab_idx, self.active_split_tab_idx);
        if !self.activate_tab_by_id(id) {
            return true;
        }
        self.save_active_tab();
        (self.focused_group, self.active_tab_idx, self.active_split_tab_idx) = saved_active;
        !self.tab_by_id(id).is_some_and(EditorTab::is_dirty)
    }

    // ----------------------------------------------------------------------------------------------
    // Closing editors and the window
    // ----------------------------------------------------------------------------------------------

    /// Returns true if another open tab (not in `closing`) shares the same `TextBuffer` as `tab`.
    fn buffer_open_elsewhere(&self, tab: &EditorTab, closing: &[u64]) -> bool {
        self.tabs
            .iter()
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
            .any(|other| !closing.contains(&other.id) && other.id != tab.id && other.buffer.ptr_eq(&tab.buffer))
    }

    /// Closes an editor the user asked to close, offering to save unsaved changes only when this is
    /// the last view of a dirty buffer.
    pub(crate) fn files_request_close_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        let dirty: Vec<u64> = self
            .tab_by_id(id)
            .filter(|t| t.is_dirty() && !self.buffer_open_elsewhere(t, &[id]))
            .map(|t| t.id)
            .into_iter()
            .collect();
        self.confirm_unsaved(dirty, cx, Box::new(move |wb, _| wb.close_tab_by_id(id)));
    }

    /// Closes editors `ids`, asking once about the ones whose buffers have no remaining open view.
    fn files_close_tabs(&mut self, ids: Vec<u64>, cx: &mut Context<Self>) {
        let mut dirty: Vec<u64> = Vec::new();
        for &id in &ids {
            if let Some(tab) = self.tab_by_id(id)
                && tab.is_dirty()
                && !self.buffer_open_elsewhere(tab, &ids)
                && !dirty
                    .iter()
                    .any(|&d| self.tab_by_id(d).is_some_and(|dt| dt.buffer.ptr_eq(&tab.buffer)))
            {
                dirty.push(id);
            }
        }
        self.confirm_unsaved(
            dirty,
            cx,
            Box::new(move |wb, _| {
                for id in ids {
                    wb.close_tab_by_id(id);
                }
            }),
        );
    }

    /// `files.hotExit`: `"off"`, `"onExit"` (default), or `"onExitAndWindowClose"`.
    pub(crate) fn hot_exit_mode(&self) -> String {
        self.config.get_str("files.hotExit").unwrap_or_else(|| "onExit".into())
    }

    /// Collects all dirty file-backed buffers (deduplicated across split panes) and untitled tabs.
    fn hot_exit_items(&self) -> Vec<(HotExitEntry, String)> {
        let mut out: Vec<(HotExitEntry, String)> = Vec::new();
        let mut seen_buffers: Vec<sabicode_buffer::TextBuffer> = Vec::new();
        let mut idx = 0usize;
        for group in 0..self.group_count().max(2) {
            let list = self.group_tabs(group);
            for tab in list {
                if tab.webview.is_some()
                    || tab.diff.as_ref().is_some_and(|d| d.modified_readonly)
                    || tab.is_non_text_special()
                    || matches!(
                        tab.special,
                        Some(
                            sabicode_editor::SpecialTab::MarkdownPreview { .. }
                                | sabicode_editor::SpecialTab::MergeEditor(_)
                        )
                    )
                {
                    continue;
                }
                let is_untitled_with_content = tab.file_path.is_none() && (!tab.buffer.text().is_empty() || tab.is_dirty());
                if !tab.is_dirty() && !is_untitled_with_content {
                    continue;
                }
                if seen_buffers.iter().any(|b| b.ptr_eq(&tab.buffer)) {
                    continue;
                }
                seen_buffers.push(tab.buffer.share());
                let pos = tab.buffer.char_to_position(tab.primary_cursor().head.min(tab.buffer.len_chars()));
                let entry = HotExitEntry {
                    backup_id: format!("backup-{idx}"),
                    title: tab.title.clone(),
                    file_path: tab.file_path.clone(),
                    group,
                    language_id: tab.language.id.clone(),
                    line: pos.line,
                    column: pos.character_utf16,
                };
                out.push((entry, tab.buffer.text()));
                idx += 1;
            }
        }
        out
    }

    fn hot_exit_signature(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for group in 0..self.group_count().max(2) {
            let list = self.group_tabs(group);
            for tab in list {
                if tab.webview.is_some()
                    || tab.diff.as_ref().is_some_and(|d| d.modified_readonly)
                    || tab.is_non_text_special()
                    || matches!(
                        tab.special,
                        Some(
                            sabicode_editor::SpecialTab::MarkdownPreview { .. }
                                | sabicode_editor::SpecialTab::MergeEditor(_)
                        )
                    )
                {
                    continue;
                }
                if tab.is_dirty() || tab.file_path.is_none() {
                    group.hash(&mut h);
                    tab.file_path.hash(&mut h);
                    tab.title.hash(&mut h);
                    tab.buffer.version().hash(&mut h);
                    tab.is_dirty().hash(&mut h);
                }
            }
        }
        h.finish()
    }

    /// Synchronously writes (or clears) Hot Exit backups for this workspace.
    pub(crate) fn files_flush_hot_exit(&mut self) {
        self.files.hot_exit_dirty_since = None;
        self.files.hot_exit_sig = self.hot_exit_signature();
        if self.hot_exit_mode() == "off" {
            HotExitManifest::clear_workspace(&self.workspace_root);
            return;
        }
        let items = self.hot_exit_items();
        HotExitManifest::save_workspace(&self.workspace_root, &items, HotExitManifest::ticket());
    }

    /// Called by the pump: debounces Hot Exit backup writes (~1s after edits) so sudden crashes recover too.
    pub(crate) fn files_hot_exit_tick(&mut self) {
        if self.hot_exit_mode() == "off" {
            return;
        }
        let sig = self.hot_exit_signature();
        if sig != self.files.hot_exit_sig {
            self.files.hot_exit_sig = sig;
            self.files.hot_exit_dirty_since = Some(Instant::now());
        } else if self
            .files
            .hot_exit_dirty_since
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(1000))
        {
            self.files.hot_exit_dirty_since = None;
            let items = self.hot_exit_items();
            let root = self.workspace_root.clone();
            let ticket = HotExitManifest::ticket();
            std::thread::spawn(move || HotExitManifest::save_workspace(&root, &items, ticket));
        }
    }

    /// The window's close button, Close Window and Exit.
    pub(crate) fn files_close_window(&mut self, cx: &mut Context<Self>) {
        if self.files_should_close(cx) {
            self.files.closing = true;
            cx.quit();
        }
    }

    /// Whether the window may close now. When `files.hotExit` is enabled (`onExit` / `onExitAndWindowClose`),
    /// dirty and untitled buffers are flushed to disk backups and the window closes immediately without prompting.
    pub(crate) fn files_should_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.files.closing {
            return true;
        }
        self.files_save_session();
        if self.hot_exit_mode() != "off" {
            self.files_flush_hot_exit();
            return true;
        }
        HotExitManifest::clear_workspace(&self.workspace_root);
        let dirty = self.dirty_tab_ids();
        if dirty.is_empty() {
            return true;
        }
        self.confirm_unsaved(
            dirty,
            cx,
            Box::new(|wb, cx| {
                wb.files.closing = true;
                cx.quit();
            }),
        );
        false
    }

    /// Runs `proceed` when `dirty` is empty; otherwise asks Save / Don't Save / Cancel first.
    fn confirm_unsaved(&mut self, dirty: Vec<u64>, cx: &mut Context<Self>, proceed: Then) {
        if dirty.is_empty() {
            proceed(self, cx);
            return;
        }
        let titles: Vec<String> = dirty.iter().filter_map(|id| self.tab_by_id(*id)).map(|t| t.title.clone()).collect();
        let (message, detail, answers) = if titles.len() == 1 {
            (
                format!("Do you want to save the changes you made to {}?", titles[0]),
                "Your changes will be lost if you don't save them.".to_string(),
                ["Save", "Don't Save", "Cancel"],
            )
        } else {
            (
                format!("Do you want to save the changes to the following {} files?", titles.len()),
                format!("{}\n\nYour changes will be lost if you don't save them.", titles.join("\n")),
                ["Save All", "Don't Save", "Cancel"],
            )
        };
        let Some(window) = self.files.window else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Ok(rx) = cx.update_window(window, |_, window, cx| {
                window.prompt(PromptLevel::Warning, &message, Some(&detail), &answers, cx)
            }) else {
                return;
            };
            let Ok(answer) = rx.await else { return };
            let _ = this.update(cx, |wb, cx| {
                match answer {
                    0 => wb.files_save_tabs(
                        dirty,
                        cx,
                        Box::new(move |wb, saved, cx| {
                            if saved {
                                proceed(wb, cx);
                            }
                        }),
                    ),
                    1 => proceed(wb, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------------------------------------
    // Session
    // ----------------------------------------------------------------------------------------------

    /// The editors and layout geometry to remember for this workspace (file-backed text editors, both groups).
    fn session_snapshot(&self) -> Session {
        let collect_group = |list: &[EditorTab], active_idx: usize| -> (Vec<SessionTab>, usize) {
            let mut out = Vec::new();
            let mut active = 0usize;
            for (idx, tab) in list.iter().enumerate() {
                let Some(path) = tab.file_path.clone() else { continue };
                if tab.webview.is_some() || tab.diff.is_some() || out.iter().any(|t: &SessionTab| t.path == path) {
                    continue;
                }
                if idx == active_idx {
                    active = out.len();
                }
                let rope = tab.buffer.rope();
                let head = tab.primary_cursor().head.min(rope.len_chars());
                let line = rope.char_to_line(head);
                out.push(SessionTab { path, line, column: head - rope.line_to_char(line) });
            }
            (out, active)
        };
        let (tabs, active) = collect_group(&self.tabs, self.active_tab_idx);
        let (split_tabs, active_split) = if self.split_editor_active {
            collect_group(&self.split_tabs, self.active_split_tab_idx)
        } else {
            (Vec::new(), 0)
        };
        let split_open = self.split_editor_active && self.group_count() > 1;
        let extra_groups = if split_open {
            self.extra_groups
                .iter()
                .map(|g| {
                    let (tabs, active) = collect_group(&g.tabs, g.active_idx);
                    sabicode_core::session::SessionGroup { tabs, active }
                })
                .collect()
        } else {
            Vec::new()
        };
        Session {
            tabs,
            active,
            split_tabs,
            active_split,
            split_open,
            focused_group: self.focused_group,
            sidebar_width: Some(self.sidebar_width.round().max(170.0) as u32),
            panel_height: Some(self.panel_height.round().max(100.0) as u32),
            split_ratio_pct: Some((self.split_ratio * 1000.0).round().clamp(150.0, 850.0) as u16),
            extra_groups,
            grid: split_open.then(|| self.editor_grid.to_session()),
        }
    }

    pub(crate) fn files_save_session(&mut self) {
        let session = self.session_snapshot();
        self.files.session_sig = session_signature(&session);
        session.save(&self.workspace_root);
    }

    /// Called by the background pump: writes the session when the set of editors or the active one changed.
    pub(crate) fn files_session_tick(&mut self) {
        let session = self.session_snapshot();
        let sig = session_signature(&session);
        if sig != self.files.session_sig {
            self.files.session_sig = sig;
            let root = self.workspace_root.clone();
            std::thread::spawn(move || session.save(&root));
        }
    }

    // ----------------------------------------------------------------------------------------------
    // Auto Save
    // ----------------------------------------------------------------------------------------------

    /// `files.autoSave`: `off`, `afterDelay`, `onFocusChange` or `onWindowChange`.
    pub(crate) fn auto_save_mode(&self) -> String {
        self.config.get_str("files.autoSave").unwrap_or_else(|| "off".into())
    }

    /// Called by the pump: saves editors that stayed unchanged for `files.autoSaveDelay` (`afterDelay`), or
    /// the editor that lost the focus (`onFocusChange`).
    pub(crate) fn files_autosave_tick(&mut self) {
        let mode = self.auto_save_mode();
        let active = self.active_tab().map(|t| (t.id, self.input_focus == InputFocus::Editor));
        if mode == "onFocusChange"
            && let Some((id, had_focus)) = self.files.autosave_focus
            && had_focus
            && active != Some((id, true))
        {
            self.files_save_quietly(id);
        }
        self.files.autosave_focus = active;
        if mode != "afterDelay" {
            self.files.autosave_seen.clear();
            return;
        }
        let delay = Duration::from_millis(self.config.get_u64("files.autoSaveDelay").unwrap_or(1000));
        let now = Instant::now();
        let mut due = Vec::new();
        let mut dirty = Vec::new();
        for tab in self.tabs.iter().chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter())) {
            if !tab.buffer.is_dirty()
                || tab.file_path.is_none()
                || tab.webview.is_some()
                || tab.diff.as_ref().is_some_and(|d| d.modified_readonly)
            {
                continue;
            }
            dirty.push(tab.id);
            let version = tab.buffer.version();
            let seen = self.files.autosave_seen.entry(tab.id).or_insert((version, now));
            if seen.0 != version {
                *seen = (version, now);
            } else if now.duration_since(seen.1) >= delay {
                due.push(tab.id);
            }
        }
        self.files.autosave_seen.retain(|id, _| dirty.contains(id));
        for id in due {
            self.files_save_quietly(id);
            self.files.autosave_seen.remove(&id);
        }
    }

    /// The window was activated (later files come here) or deactivated (`onFocusChange` / `onWindowChange`
    /// save every editor with changes).
    pub(crate) fn files_window_activation(&mut self, active: bool) {
        if active {
            if let Some(r) = &mut self.files.instance {
                r.mark_active();
            }
            return;
        }
        if matches!(self.auto_save_mode().as_str(), "onFocusChange" | "onWindowChange") {
            for id in self.dirty_tab_ids() {
                self.files_save_quietly(id);
            }
        }
    }

    /// Saves a file editor without dialogs or messages (Auto Save). Skips files with external disk conflicts.
    fn files_save_quietly(&mut self, id: u64) {
        let cfg = std::sync::Arc::clone(&self.config);
        let Some(tab) = self.tab_by_id_mut(id).filter(|t| {
            t.file_path.is_some()
                && t.webview.is_none()
                && !t.diff.as_ref().is_some_and(|d| d.modified_readonly)
                && t.is_dirty()
                && t.disk_conflict.is_none()
                && t.check_disk_conflict().is_none()
        }) else {
            return;
        };
        Self::apply_save_participants_to_tab(&cfg, tab, true);
        let title = tab.title.clone();
        match tab.save() {
            Ok(true) => {
                let (path, lang, text) = (tab.file_path.clone().unwrap_or_default(), tab.language.id.clone(), tab.buffer.text());
                self.sync_disk_stamp_for_path(&path);
                self.lsp_sync_all();
                self.lsp.did_save(&path, &lang, &text);
                self.reload_settings_if_needed(&path, &text);
                self.refresh_git_state();
            }
            Ok(false) => {}
            Err(e) => self.status_message = format!("Could not save {title}: {e}"),
        }
    }

    // ----------------------------------------------------------------------------------------------
    // Single instance
    // ----------------------------------------------------------------------------------------------

    /// Called by the pump: files a later launch handed to this window open here, and the window comes
    /// to the front.
    pub(crate) fn files_instance_tick(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = &self.files.instance_pending
            && let Ok(registration) = pending.try_recv()
        {
            self.files.instance = registration;
            self.files.instance_pending = None;
        }
        let Some(rx) = &self.files.instance_rx else { return };
        let requests: Vec<sabicode_core::instance::OpenRequest> = rx.try_iter().collect();
        if requests.is_empty() {
            return;
        }
        for request in requests {
            if !request.files.is_empty() {
                self.files_open_paths(request.files);
            }
        }
        if let Some(window) = self.files.window {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| {
                    window.activate_window();
                    bring_to_front(window);
                });
            });
        }
        cx.notify();
    }

    // ----------------------------------------------------------------------------------------------
    // Editors by id
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn dirty_tab_ids(&self) -> Vec<u64> {
        // Deduplicate by shared TextBuffer so split panes of one dirty file only appear once.
        let mut out = Vec::new();
        let mut seen: Vec<sabicode_buffer::TextBuffer> = Vec::new();
        for t in self.tabs.iter().chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter())) {
            if t.is_dirty()
                && !t.diff.as_ref().is_some_and(|d| d.modified_readonly)
                && !seen.iter().any(|b| b.ptr_eq(&t.buffer))
            {
                seen.push(t.buffer.share());
                out.push(t.id);
            }
        }
        out
    }

    pub(crate) fn tab_by_id(&self, id: u64) -> Option<&EditorTab> {
        self.all_tabs().find(|t| t.id == id)
    }

    pub(crate) fn tab_by_id_mut(&mut self, id: u64) -> Option<&mut EditorTab> {
        self.all_tabs_mut().find(|t| t.id == id)
    }

    pub(crate) fn activate_tab_by_id(&mut self, id: u64) -> bool {
        for g in 0..self.group_count() {
            if let Some(i) = self.group_tabs(g).iter().position(|t| t.id == id) {
                self.focused_group = g;
                self.set_group_active_idx(g, i);
                return true;
            }
        }
        false
    }

    pub(crate) fn close_tab_by_id(&mut self, id: u64) {
        for g in 0..self.group_count() {
            if let Some(i) = self.group_tabs(g).iter().position(|t| t.id == id) {
                self.close_tab_in_group(g, i);
                return;
            }
        }
    }

    /// Platform file / folder picker; `then` runs with the chosen paths (not when cancelled).
    fn pick_paths(
        &mut self,
        options: PathPromptOptions,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Vec<PathBuf>, &mut Context<Self>) + 'static,
    ) {
        let rx = cx.prompt_for_paths(options);
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let _ = this.update(cx, |wb, cx| {
                    then(wb, paths, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

/// Brings the window in front of the others. Windows only lets a background process do that when the
/// process that had the focus allowed it, which the launch that sent the files did.
fn bring_to_front(window: &gpui::Window) {
    #[cfg(windows)]
    {
        use sabicode_webview::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(handle) = HasWindowHandle::window_handle(window)
            && let RawWindowHandle::Win32(w) = handle.as_raw()
        {
            // SAFETY: a valid top-level window handle of this process.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(w.hwnd.get() as _) };
        }
    }
    #[cfg(not(windows))]
    let _ = window;
}

/// Starts another SabiCode process on `folder`, always in a new window (`-n`: not handed to a running
/// one). On Windows it leaves this process's job object, which would otherwise end it together with this
/// window.
fn spawn_window(folder: &Path) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("-n").arg(folder);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        cmd.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
    }
    cmd.spawn().map(|_| ())
}

fn remember_files(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let mut recent = Recent::load();
        for p in paths.iter().rev() {
            recent.add_file(p);
        }
        recent.save();
    });
}

/// Records `folder` as the most recent workspace (off the UI thread).
pub(crate) fn remember_folder(folder: PathBuf) {
    std::thread::spawn(move || {
        let mut recent = Recent::load();
        recent.add_folder(&folder);
        recent.save();
    });
}

fn session_signature(session: &Session) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for t in &session.tabs {
        t.path.hash(&mut h);
    }
    session.active.hash(&mut h);
    for t in &session.split_tabs {
        t.path.hash(&mut h);
    }
    session.active_split.hash(&mut h);
    session.split_open.hash(&mut h);
    session.focused_group.hash(&mut h);
    session.sidebar_width.hash(&mut h);
    session.panel_height.hash(&mut h);
    session.split_ratio_pct.hash(&mut h);
    h.finish()
}

fn display_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches(['\\', '/']))
    } else {
        a == b
    }
}
