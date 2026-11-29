//! The Explorer's file tree, ported from `reference/vscode/src/vs/workbench/contrib/files/browser`
//! (`views/explorerView.ts`, `fileActions.ts`, `fileCommands.ts`):
//! - A virtualized list of the expanded folders (`uniform_list`) with a selection and keyboard focus
//!   (Up / Down / Left / Right / Enter, F2, Delete, Shift+Delete).
//! - New File / New Folder / Rename through an input in the tree (`explorer.newFile`, `explorer.newFolder`,
//!   `renameFile`), with VS Code's name validation; `a/b.txt` creates the folders in between.
//! - Delete to the system trash (`moveFileToTrash`) or for good (`deleteFile`), after a confirmation.
//! - Reveal in File Explorer / Finder, Open in Integrated Terminal, Copy Path, Copy Relative Path,
//!   Collapse Folders, and the Explorer's context menu (`menubar.rs`).
//!
//! A single click on a file opens it and leaves the focus in the tree, like VS Code; a double click moves
//! it to the editor.

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseUpEvent, PromptButton, PromptLevel, ScrollStrategy, SharedString,
    UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use sabicode_terminal::ShellProfile;

use crate::menubar::ContextMenuKind;
use crate::palette::{tc, tca};
use crate::{InputFocus, PanelTab, SabiWorkbench, codicon, codicons, seti_glyph};

/// Row height of the tree (`ExplorerDelegate.ITEM_HEIGHT`).
const ROW_PX: f32 = 22.0;

#[derive(Default)]
pub struct ExplorerState {
    /// The selected (and, with the focus in the tree, focused) file or folder.
    pub selected: Option<PathBuf>,
    /// The input of New File / New Folder / Rename.
    pub edit: Option<ExplorerEdit>,
    /// The file or folder a context menu was opened on (Copy Path, Reveal...).
    pub context_resource: Option<PathBuf>,
    /// A mouse button went down while the input was open, and not on the input (yet).
    pub blur_pending: bool,
    pub scroll: UniformListScrollHandle,
}

pub struct ExplorerEdit {
    pub kind: EditKind,
    pub text: String,
    /// Selected text (byte range): typing replaces it. Rename selects the name without its extension.
    pub selection: Option<Range<usize>>,
    /// Validation message; the input stays open while there is one.
    pub error: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum EditKind {
    NewFile { parent: PathBuf },
    NewFolder { parent: PathBuf },
    Rename(PathBuf),
}

/// A row of the tree: a file or folder, or the input of a new one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Row {
    Tree(usize),
    New { depth: usize, folder: bool },
}

/// `validateFileName`: why `name` cannot be created in `parent` (as `new`, `replacing` the renamed item).
fn validate_name(parent: &Path, name: &str, replacing: Option<&Path>) -> Option<String> {
    if name.trim().is_empty() {
        return Some("A file or folder name must be provided.".into());
    }
    if name.starts_with(['/', '\\']) {
        return Some("A file or folder name cannot start with a slash.".into());
    }
    if name != name.trim() {
        return Some("Leading or trailing whitespace detected in file or folder name.".into());
    }
    for segment in name.split(['/', '\\']) {
        let bad_char = cfg!(windows) && segment.contains(['<', '>', ':', '"', '|', '?', '*']);
        if segment.is_empty() || segment == "." || segment == ".." || bad_char || segment.ends_with('.') && cfg!(windows) {
            return Some(format!("The name **{name}** is not valid as a file or folder name. Please choose a different name."));
        }
    }
    let target = parent.join(name);
    let same = |a: &Path, b: &Path| {
        if cfg!(windows) { a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()) } else { a == b }
    };
    if target.exists() && !replacing.is_some_and(|r| same(r, &target)) {
        return Some(format!("A file or folder **{name}** already exists at this location. Please choose a different name."));
    }
    None
}

impl SabiWorkbench {
    // ----------------------------------------------------------------------------------------------
    // Commands
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn explorer_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "explorer.newFile" => self.explorer_start_new(false),
            "explorer.newFolder" => self.explorer_start_new(true),
            "renameFile" => {
                if let Some(path) = self.explorer_target().filter(|p| *p != self.workspace_root) {
                    self.explorer_start_rename(path);
                }
            }
            "moveFileToTrash" => self.explorer_delete(true, cx),
            "deleteFile" => self.explorer_delete(false, cx),
            "workbench.files.action.collapseExplorerFolders" => {
                self.expanded_dirs.clear();
                self.refresh_tree();
            }
            "workbench.files.action.refreshFilesExplorer" => self.refresh_tree(),
            "workbench.files.action.showActiveFileInExplorer" => {
                if let Some(path) = self.active_tab().and_then(|t| t.file_path.clone()) {
                    self.explorer_reveal(&path);
                    self.input_focus = InputFocus::Explorer;
                }
            }
            "revealFileInOS" => {
                if let Some(path) = self.explorer_resource() {
                    reveal_in_os(&path);
                }
            }
            "openInTerminal" => {
                if let Some(path) = self.explorer_resource() {
                    let dir = if path.is_dir() { path } else { path.parent().map(Path::to_path_buf).unwrap_or(path) };
                    self.terminal_service.create_terminal(ShellProfile::default_for_os(), dir);
                    self.panel_visible = true;
                    self.active_panel_tab = PanelTab::Terminal;
                    self.input_focus = InputFocus::Terminal;
                }
            }
            "copyFilePath" | "copyRelativeFilePath" => {
                if let Some(path) = self.explorer_resource() {
                    let text = match id {
                        "copyFilePath" => path.display().to_string(),
                        _ => path.strip_prefix(&self.workspace_root).unwrap_or(&path).display().to_string(),
                    };
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
            }
            "list.focusDown" | "list.focusUp" => self.explorer_move(if id == "list.focusDown" { 1 } else { -1 }),
            "list.collapse" | "list.expand" => self.explorer_fold(id == "list.expand"),
            "list.select" => self.explorer_open_selected(true),
            "sabicode.explorer.acceptEdit" => self.explorer_commit(),
            "sabicode.explorer.cancelEdit" => {
                self.explorer.edit = None;
                self.input_focus = InputFocus::Explorer;
            }
            _ => return false,
        }
        true
    }

    /// The item an Explorer command acts on: the selection while the tree has the focus, else the folder.
    fn explorer_target(&self) -> Option<PathBuf> {
        self.explorer.context_resource.clone().or_else(|| self.explorer.selected.clone())
    }

    /// The file a resource command (Copy Path, Reveal...) acts on: the one its context menu was opened on,
    /// the Explorer's selection while it has the focus, else the active editor's file.
    fn explorer_resource(&mut self) -> Option<PathBuf> {
        self.explorer
            .context_resource
            .take()
            .or_else(|| self.explorer.selected.clone().filter(|_| self.input_focus == InputFocus::Explorer))
            .or_else(|| self.active_tab().and_then(|t| t.file_path.clone()))
    }

    /// Selects `path`, expanding the folders above it and scrolling it into view.
    pub(crate) fn explorer_reveal(&mut self, path: &Path) {
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| d.starts_with(&self.workspace_root) && *d != self.workspace_root) {
            self.expanded_dirs.insert(d.to_path_buf());
            dir = d.parent();
        }
        self.refresh_tree();
        self.explorer.selected = Some(path.to_path_buf());
        if let Some(i) = self.tree_rows.iter().position(|r| r.path == path) {
            self.explorer.scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
        self.active_activity = crate::ActivityView::Explorer;
        self.sidebar_visible = true;
    }

    fn explorer_move(&mut self, delta: isize) {
        let rows = &self.tree_rows;
        if rows.is_empty() {
            return;
        }
        let current = self.explorer.selected.as_ref().and_then(|s| rows.iter().position(|r| &r.path == s));
        let next = match current {
            Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.explorer.selected = Some(rows[next].path.clone());
        self.explorer.scroll.scroll_to_item(next, ScrollStrategy::Top);
        // Like VS Code's single-click mode: moving onto a file shows it, the focus stays in the tree.
        if !rows[next].is_dir {
            self.explorer_open_selected(false);
        }
    }

    /// Left / Right: collapses or expands the selected folder; Left on a file or collapsed folder goes to
    /// the parent folder.
    fn explorer_fold(&mut self, expand: bool) {
        let Some(selected) = self.explorer.selected.clone() else { return };
        let is_dir = selected.is_dir();
        let expanded = self.expanded_dirs.contains(&selected);
        match (expand, is_dir, expanded) {
            (true, true, false) | (false, true, true) => self.toggle_dir(&selected),
            (false, _, _) => {
                if let Some(parent) = selected.parent().filter(|p| *p != self.workspace_root && p.starts_with(&self.workspace_root)) {
                    self.explorer_reveal(&parent.to_path_buf());
                }
            }
            _ => {}
        }
    }

    /// Enter: opens the selected file (in the editor, which gets the focus) or toggles the folder.
    fn explorer_open_selected(&mut self, focus_editor: bool) {
        let Some(path) = self.explorer.selected.clone() else { return };
        if path.is_dir() {
            self.toggle_dir(&path);
            return;
        }
        self.open_or_focus_file(&path);
        self.input_focus = if focus_editor { InputFocus::Editor } else { InputFocus::Explorer };
    }

    // ----------------------------------------------------------------------------------------------
    // New, rename, delete
    // ----------------------------------------------------------------------------------------------

    /// New File / New Folder: in the selected folder, the selected file's folder, or the workspace.
    fn explorer_start_new(&mut self, folder: bool) {
        let target = self.explorer_target();
        self.explorer.context_resource = None;
        let parent = match target {
            Some(p) if p.is_dir() => p,
            Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| self.workspace_root.clone()),
            None => self.workspace_root.clone(),
        };
        if parent != self.workspace_root && !self.expanded_dirs.contains(&parent) {
            self.expanded_dirs.insert(parent.clone());
            self.refresh_tree();
        }
        self.active_activity = crate::ActivityView::Explorer;
        self.sidebar_visible = true;
        let kind = if folder { EditKind::NewFolder { parent } } else { EditKind::NewFile { parent } };
        self.explorer.edit = Some(ExplorerEdit { kind, text: String::new(), selection: None, error: None });
        self.input_focus = InputFocus::ExplorerInput;
    }

    fn explorer_start_rename(&mut self, path: PathBuf) {
        self.explorer.context_resource = None;
        let text = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.explorer.selected = Some(path.clone());
        // `getSelectionForFileName`: up to the last dot, unless the name starts with it (`.gitignore`).
        let stem = match text.rfind('.') {
            Some(i) if i > 0 && !path.is_dir() => i,
            _ => text.len(),
        };
        let selection = Some(0..stem);
        self.explorer.edit = Some(ExplorerEdit { kind: EditKind::Rename(path), text, selection, error: None });
        self.input_focus = InputFocus::ExplorerInput;
    }

    /// Enter in the input: creates or renames. An empty name gives up, a bad one keeps the input open.
    pub(crate) fn explorer_commit(&mut self) {
        let Some(edit) = self.explorer.edit.take() else { return };
        let name = edit.text.clone();
        let (parent, replacing) = match &edit.kind {
            EditKind::NewFile { parent } | EditKind::NewFolder { parent } => (parent.clone(), None),
            EditKind::Rename(path) => (path.parent().map(Path::to_path_buf).unwrap_or_default(), Some(path.clone())),
        };
        let unchanged = replacing.as_ref().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy() == name);
        if name.is_empty() || unchanged {
            self.input_focus = InputFocus::Explorer;
            return;
        }
        if let Some(error) = validate_name(&parent, &name, replacing.as_deref()) {
            self.status_message = error.replace("**", "'");
            self.explorer.edit = Some(ExplorerEdit { error: Some(error), ..edit });
            return;
        }
        let target = parent.join(&name);
        let result = match &edit.kind {
            EditKind::NewFile { .. } => target
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| std::fs::OpenOptions::new().write(true).create_new(true).open(&target).map(|_| ())),
            EditKind::NewFolder { .. } => std::fs::create_dir_all(&target),
            EditKind::Rename(from) => target.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::rename(from, &target)),
        };
        if let Err(e) = result {
            self.status_message = format!("Could not create or rename '{name}': {e}");
            self.explorer.edit = Some(ExplorerEdit { error: Some(e.to_string()), ..edit });
            return;
        }
        if let EditKind::Rename(from) = &edit.kind {
            self.explorer_renamed(from, &target);
        }
        self.explorer_reveal(&target);
        if matches!(edit.kind, EditKind::NewFile { .. }) {
            // A new file opens, ready for typing.
            self.open_or_focus_file(&target);
            self.input_focus = InputFocus::Editor;
        } else {
            self.input_focus = InputFocus::Explorer;
        }
        self.refresh_git_state();
    }

    /// Editors and expanded folders follow a rename.
    fn explorer_renamed(&mut self, from: &Path, to: &Path) {
        let moved = |p: &Path| p.strip_prefix(from).ok().map(|rest| if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) });
        let registry = std::sync::Arc::clone(&self.syntax_registry);
        let mut closed: Vec<(PathBuf, String)> = Vec::new();
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
            let Some(new_path) = tab.file_path.as_deref().and_then(moved) else { continue };
            if let Some(old) = tab.file_path.replace(new_path.clone()) {
                closed.push((old, tab.language.id.clone()));
            }
            tab.title = new_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let language = registry.detect_language(&new_path);
            if language.id != tab.language.id {
                tab.language = language;
                tab.attach_syntax(&registry);
            }
        }
        // The language servers forget the old paths; the new ones are opened on the next sync.
        for (old, lang) in closed {
            self.lsp.did_close(&old, &lang);
            self.lsp_synced.remove(&old);
        }
        let expanded: Vec<PathBuf> = self.expanded_dirs.iter().filter_map(|d| moved(d)).collect();
        self.expanded_dirs.retain(|d| !d.starts_with(from));
        self.expanded_dirs.extend(expanded);
    }

    /// Delete: asks first, then moves to the trash (or deletes for good); open editors of what was deleted
    /// close unless they have unsaved changes.
    fn explorer_delete(&mut self, to_trash: bool, cx: &mut Context<Self>) {
        let Some(path) = self.explorer_target().filter(|p| *p != self.workspace_root) else { return };
        self.explorer.context_resource = None;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = path.is_dir();
        let message = if folder {
            format!("Are you sure you want to {}delete '{name}' and its contents?", if to_trash { "" } else { "permanently " })
        } else {
            format!("Are you sure you want to {}delete '{name}'?", if to_trash { "" } else { "permanently " })
        };
        let (detail, action) = match (to_trash, cfg!(windows), cfg!(target_os = "macos")) {
            (false, ..) => ("This action is irreversible!", "Delete"),
            (true, true, _) => ("You can restore this file from the Recycle Bin.", "Move to Recycle Bin"),
            (true, _, true) => ("You can restore this file from the Trash.", "Move to Trash"),
            (true, ..) => ("You can restore this file from the Trash.", "Move to Trash"),
        };
        let Some(window) = self.files.window else { return };
        let (message, detail) = (message, detail.to_string());
        let buttons = [PromptButton::ok(action), PromptButton::cancel("Cancel")];
        cx.spawn(async move |this, cx| {
            let Ok(answer) = cx.update_window(window, |_, window, cx| window.prompt(PromptLevel::Warning, &message, Some(&detail), &buttons, cx))
            else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |wb, cx| {
                let result = if to_trash {
                    sabicode_fs::move_to_trash(&path)
                } else if folder {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                match result {
                    Ok(()) => wb.explorer_deleted(&path),
                    Err(e) => wb.status_message = format!("Could not delete '{name}': {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn explorer_deleted(&mut self, path: &Path) {
        let gone: Vec<u64> = self
            .tabs
            .iter()
            .chain(self.split_tabs.iter())
            .filter(|t| t.file_path.as_deref().is_some_and(|p| p.starts_with(path)) && !t.is_dirty())
            .map(|t| t.id)
            .collect();
        for id in gone {
            self.close_tab_by_id(id);
        }
        self.expanded_dirs.retain(|d| !d.starts_with(path));
        if self.explorer.selected.as_deref().is_some_and(|s| s.starts_with(path)) {
            self.explorer.selected = path.parent().filter(|p| *p != self.workspace_root).map(Path::to_path_buf);
        }
        self.refresh_tree();
        self.refresh_git_state();
    }

    // ----------------------------------------------------------------------------------------------
    // Rendering
    // ----------------------------------------------------------------------------------------------

    /// Tree rows with the New File / New Folder input placed as the first child of its folder.
    fn explorer_rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = (0..self.tree_rows.len()).map(Row::Tree).collect();
        if let Some(ExplorerEdit { kind: EditKind::NewFile { parent } | EditKind::NewFolder { parent }, .. }) = &self.explorer.edit {
            let folder = matches!(self.explorer.edit.as_ref().map(|e| &e.kind), Some(EditKind::NewFolder { .. }));
            let (at, depth) = match self.tree_rows.iter().position(|r| &r.path == parent) {
                Some(i) => (i + 1, self.tree_rows[i].depth + 1),
                None => (0, 0),
            };
            rows.insert(at, Row::New { depth, folder });
        }
        rows
    }

    /// The Explorer section header's actions: New File, New Folder, Refresh, Collapse Folders.
    pub(crate) fn render_explorer_actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let action = |icon: &'static str, command: &'static str, cx: &mut Context<Self>| {
            div()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                .child(codicon(icon, 15.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.explorer.context_resource = None;
                        this.execute_command(command, None, cx);
                        cx.notify();
                    }),
                )
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .child(action(codicons::NEW_FILE, "explorer.newFile", cx))
            .child(action(codicons::NEW_FOLDER, "explorer.newFolder", cx))
            .child(action(codicons::REFRESH, "workbench.files.action.refreshFilesExplorer", cx))
            .child(action(codicons::COLLAPSE_ALL, "workbench.files.action.collapseExplorerFolders", cx))
    }

    /// The tree. Right-click on empty space below the rows is a context menu for the workspace folder.
    pub(crate) fn render_explorer_tree(&self, cx: &mut Context<Self>) -> gpui::Div {
        let count = self.explorer_rows().len();
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.explorer.selected = None;
                    this.explorer.context_resource = Some(this.workspace_root.clone());
                    this.input_focus = InputFocus::Explorer;
                    this.open_context_menu(ContextMenuKind::Explorer, ev.position);
                    cx.notify();
                }),
            )
            .child(
                uniform_list("explorer-tree", count, cx.processor(|this, range: Range<usize>, _, cx| this.render_explorer_rows(range, cx)))
                    .track_scroll(self.explorer.scroll.clone())
                    .flex_1(),
            )
    }

    fn render_explorer_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = self.explorer_rows();
        let focused = self.input_focus == InputFocus::Explorer && !self.quick_input_open;
        let active_file = self.active_tab().and_then(|t| t.file_path.clone());
        let highlighted = if focused { self.explorer.selected.clone() } else { active_file.or_else(|| self.explorer.selected.clone()) };
        let side_bg = self.c("sideBar.background", 0x181818);
        let side_fg = self.c("sideBar.foreground", 0xCCCCCC);
        let focus_border = self.c("focusBorder", 0x0078D4);
        let selection_bg = if focused { tc(0x04395E) } else { tc(0x37373D) };
        rows[range.start.min(rows.len())..range.end.min(rows.len())]
            .iter()
            .map(|row| match *row {
                Row::New { depth, folder } => self.render_explorer_input(depth, folder, None, cx),
                Row::Tree(i) => {
                    let tree_row = &self.tree_rows[i];
                    let renaming = matches!(&self.explorer.edit, Some(ExplorerEdit { kind: EditKind::Rename(p), .. }) if *p == tree_row.path);
                    if renaming {
                        let icon = (!tree_row.is_dir).then(|| tree_row.name.clone());
                        return self.render_explorer_input(tree_row.depth, tree_row.is_dir, icon, cx);
                    }
                    let is_selected = highlighted.as_ref() == Some(&tree_row.path);
                    let path = tree_row.path.clone();
                    let path_for_menu = path.clone();
                    let is_dir = tree_row.is_dir;
                    let indent = 10.0 + tree_row.depth as f32 * 12.0;
                    let icon = if is_dir {
                        codicon(if tree_row.is_expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 16.0)
                    } else {
                        let seti = self.seti_icons.icon_for_file(&tree_row.name, None);
                        seti_glyph(seti.glyph, seti.color, 18.0)
                    };
                    div()
                        .id(("explorer-row", i))
                        .h(px(ROW_PX))
                        .w_full()
                        .pl(px(indent))
                        .pr(px(8.0))
                        .bg(if is_selected { selection_bg } else { side_bg })
                        .border_1()
                        .border_color(if is_selected && focused { focus_border } else { gpui::rgba(0x00000000) })
                        .text_color(if is_selected && focused { tc(0xFFFFFF) } else { side_fg })
                        .when(!is_selected, |d| d.hover(|s| s.bg(tc(0x2A2D2E))))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(13.0))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(icon)
                        .child(SharedString::from(tree_row.name.clone()))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                this.explorer.selected = Some(path.clone());
                                this.input_focus = InputFocus::Explorer;
                                if is_dir {
                                    this.toggle_dir(&path);
                                } else {
                                    this.open_or_focus_file(&path);
                                    // A double click (or a second click) moves the focus to the editor.
                                    if ev.click_count >= 2 {
                                        this.input_focus = InputFocus::Editor;
                                    }
                                }
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.explorer.selected = Some(path_for_menu.clone());
                                this.explorer.context_resource = Some(path_for_menu.clone());
                                this.input_focus = InputFocus::Explorer;
                                this.open_context_menu(ContextMenuKind::Explorer, ev.position);
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                }
            })
            .collect()
    }

    /// The name input of New File / New Folder / Rename (`file_name` gives a file's icon).
    fn render_explorer_input(&self, depth: usize, folder: bool, file_name: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.explorer.edit else { return div().into_any_element() };
        let focused = self.input_focus == InputFocus::ExplorerInput;
        let border = if edit.error.is_some() {
            self.c("inputValidation.errorBorder", 0xBE1100)
        } else if focused {
            self.c("focusBorder", 0x0078D4)
        } else {
            tc(0x3C3C3C)
        };
        let icon = if folder {
            codicon(codicons::CHEVRON_RIGHT, 16.0)
        } else {
            let name = file_name.unwrap_or_else(|| edit.text.clone());
            let seti = self.seti_icons.icon_for_file(&name, None);
            seti_glyph(seti.glyph, seti.color, 18.0)
        };
        div()
            .id("explorer-input")
            .h(px(ROW_PX))
            .w_full()
            .pl(px(10.0 + depth as f32 * 12.0))
            .pr(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .text_size(px(13.0))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(20.0))
                    .px(px(4.0))
                    .bg(self.c("input.background", 0x313131))
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(tc(0xCCCCCC))
                    .children(match edit.selection.clone().filter(|r| !r.is_empty()) {
                        Some(r) => vec![
                            div().child(SharedString::from(edit.text[..r.start].to_string())),
                            div().bg(self.c("editor.selectionBackground", 0x264F78)).child(SharedString::from(edit.text[r.clone()].to_string())),
                            div().child(SharedString::from(edit.text[r.end..].to_string())),
                        ],
                        None => vec![
                            div().child(SharedString::from(edit.text.clone())),
                            div().w(px(1.0)).h(px(14.0)).bg(self.c("editorCursor.foreground", 0xAEAFAD)),
                        ],
                    }),
            )
            // Not a click elsewhere: the input stays open (see `explorer_blur`).
            .capture_any_mouse_down(cx.listener(|this, _, _, _| this.explorer.blur_pending = false))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.input_focus = InputFocus::ExplorerInput;
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Any mouse down while the input is open: unless the input itself gets it, the input is accepted once
    /// the event has gone through (VS Code commits on blur).
    pub(crate) fn explorer_mouse_down_anywhere(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.explorer.edit.is_none() || self.input_focus != InputFocus::ExplorerInput {
            return;
        }
        self.explorer.blur_pending = true;
        cx.defer_in(window, |this, _, cx| {
            if std::mem::take(&mut this.explorer.blur_pending) {
                this.explorer_blur();
                cx.notify();
            }
        });
    }

    /// Accepts the input; a name that is not valid gives up instead.
    pub(crate) fn explorer_blur(&mut self) {
        if self.explorer.edit.is_some() && self.input_focus == InputFocus::ExplorerInput {
            self.explorer_commit();
            if self.explorer.edit.is_some() {
                // Invalid: give up rather than keep a dangling input.
                self.explorer.edit = None;
            }
        }
    }
}

/// Reveal in File Explorer / Finder / Open Containing Folder (`revealFileInOS`).
fn reveal_in_os(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_validated_like_vs_code() {
        let dir = std::env::temp_dir().join(format!("sabicode_explorer_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("taken.txt"), "").unwrap();
        assert!(validate_name(&dir, "new.txt", None).is_none());
        assert!(validate_name(&dir, "src/new.rs", None).is_none(), "folders in between are created");
        assert!(validate_name(&dir, "", None).unwrap().contains("must be provided"));
        assert!(validate_name(&dir, " a.txt", None).unwrap().contains("whitespace"));
        assert!(validate_name(&dir, "/a.txt", None).unwrap().contains("slash"));
        assert!(validate_name(&dir, "a//b", None).unwrap().contains("not valid"));
        assert!(validate_name(&dir, "..", None).unwrap().contains("not valid"));
        assert!(validate_name(&dir, "taken.txt", None).unwrap().contains("already exists"));
        // Renaming a file to itself (or only changing its case) is not a clash.
        assert!(validate_name(&dir, "taken.txt", Some(&dir.join("taken.txt"))).is_none());
        if cfg!(windows) {
            assert!(validate_name(&dir, "a?.txt", None).unwrap().contains("not valid"));
            assert!(validate_name(&dir, "TAKEN.txt", Some(&dir.join("taken.txt"))).is_none());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
