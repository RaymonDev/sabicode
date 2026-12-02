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

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseUpEvent, PromptButton, PromptLevel, ScrollStrategy, SharedString,
    UniformListScrollHandle, div, prelude::*, px, uniform_list,
};
use sabicode_terminal::ShellProfile;

use crate::menubar::ContextMenuKind;
use crate::palette::{tc, tca};
use crate::{InputFocus, PanelTab, SabiWorkbench, codicon, codicons};

/// Row height of the tree (`ExplorerDelegate.ITEM_HEIGHT`).
const ROW_PX: f32 = 22.0;

/// Explorer internal clipboard entry (`Ctrl+C` / `Ctrl+X` -> `Ctrl+V` in Explorer).
#[derive(Clone, Debug)]
pub struct ExplorerClipboard {
    pub path: PathBuf,
    pub cut: bool,
}

/// Cached per-file and ancestor-folder Git and Problems decorations for the Explorer tree.
/// Rebuilt lazily only when `git_state` or `lsp_engine.diagnostics` changes, avoiding per-frame
/// HashMap rebuilds when a workspace has thousands of Git changes or diagnostics.
#[derive(Debug)]
pub struct ExplorerDecorationsCache {
    git_file_status: HashMap<PathBuf, sabicode_git::GitFileStatus>,
    git_dir_status: HashMap<PathBuf, sabicode_git::GitFileStatus>,
    diag_files: HashMap<PathBuf, (usize, usize)>,
    diag_dirs: HashMap<PathBuf, (usize, usize)>,
    git_dirty: bool,
    diag_dirty: bool,
    #[cfg(test)]
    git_rebuilds: usize,
    #[cfg(test)]
    diag_rebuilds: usize,
}

impl Default for ExplorerDecorationsCache {
    fn default() -> Self {
        Self {
            git_file_status: HashMap::new(),
            git_dir_status: HashMap::new(),
            diag_files: HashMap::new(),
            diag_dirs: HashMap::new(),
            git_dirty: true,
            diag_dirty: true,
            #[cfg(test)]
            git_rebuilds: 0,
            #[cfg(test)]
            diag_rebuilds: 0,
        }
    }
}

impl ExplorerDecorationsCache {
    pub fn invalidate_git(&mut self) {
        self.git_dirty = true;
    }

    pub fn invalidate_diagnostics(&mut self) {
        self.diag_dirty = true;
    }

    pub fn sync_git(&mut self, git: &sabicode_git::GitRepositoryState, workspace_root: &Path) {
        if !self.git_dirty {
            return;
        }
        self.git_dirty = false;
        #[cfg(test)]
        {
            self.git_rebuilds += 1;
        }
        self.git_file_status.clear();
        self.git_dir_status.clear();
        for item in git.staged_changes.iter().chain(git.working_tree_changes.iter()) {
            self.git_file_status.insert(item.path.clone(), item.status);
            let mut cur = item.path.parent();
            while let Some(dir) = cur {
                if self.git_dir_status.contains_key(dir) {
                    break;
                }
                self.git_dir_status.insert(dir.to_path_buf(), item.status);
                if dir == workspace_root {
                    break;
                }
                cur = dir.parent();
            }
        }
    }

    pub fn sync_diagnostics(&mut self, diagnostics: &[sabicode_lsp::DiagnosticMarker], workspace_root: &Path) {
        if !self.diag_dirty {
            return;
        }
        self.diag_dirty = false;
        #[cfg(test)]
        {
            self.diag_rebuilds += 1;
        }
        self.diag_files.clear();
        self.diag_dirs.clear();
        for d in diagnostics {
            let is_err = d.severity == sabicode_lsp::DiagnosticSeverity::Error;
            let is_warn = d.severity == sabicode_lsp::DiagnosticSeverity::Warning;
            if !is_err && !is_warn {
                continue;
            }
            if let Some(counts) = self.diag_files.get_mut(&d.file_path) {
                if is_err { counts.0 += 1; } else { counts.1 += 1; }
            } else {
                self.diag_files
                    .insert(d.file_path.clone(), if is_err { (1, 0) } else { (0, 1) });
            }
        }
        for (file_path, &(errs, warns)) in &self.diag_files {
            let mut cur = file_path.parent();
            while let Some(dir) = cur {
                if let Some(de) = self.diag_dirs.get_mut(dir) {
                    de.0 += errs;
                    de.1 += warns;
                } else {
                    self.diag_dirs.insert(dir.to_path_buf(), (errs, warns));
                }
                if dir == workspace_root {
                    break;
                }
                cur = dir.parent();
            }
        }
    }

    pub fn git_for_file(&self, path: &Path) -> Option<sabicode_git::GitFileStatus> {
        self.git_file_status.get(path).copied()
    }

    pub fn git_for_dir(&self, path: &Path) -> Option<sabicode_git::GitFileStatus> {
        self.git_dir_status.get(path).copied()
    }

    pub fn diags_for_file(&self, path: &Path) -> (usize, usize) {
        self.diag_files.get(path).copied().unwrap_or((0, 0))
    }

    pub fn diags_for_dir(&self, path: &Path) -> (usize, usize) {
        self.diag_dirs.get(path).copied().unwrap_or((0, 0))
    }
}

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
    /// Pending Copy / Cut file or folder in the Explorer.
    pub clipboard: Option<ExplorerClipboard>,
    /// Drag-and-drop source path when dragging an Explorer row onto another folder.
    pub drag_source: Option<PathBuf>,
    /// Folder currently hovered as a valid drop target during an Explorer drag.
    pub drag_over: Option<PathBuf>,
    /// True once the pointer moved after mouse-down, distinguishing drag from click.
    pub drag_moved: bool,
    /// Cached Git and Problems badges for files and ancestor directories.
    pub decorations: ExplorerDecorationsCache,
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

/// Picks a non-colliding copy target path in `dest_dir` (`foo.rs` -> `foo copy.rs` -> `foo copy 2.rs`).
pub(crate) fn unique_copy_path(dest_dir: &Path, name: &str) -> PathBuf {
    let first = dest_dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let candidate = dest_dir.join(format!("{stem} copy{ext}"));
    if !candidate.exists() {
        return candidate;
    }
    for n in 2..10_000 {
        let candidate = dest_dir.join(format!("{stem} copy {n}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dest_dir.join(format!("{stem} copy{ext}"))
}

/// Validates moving `src` into `dest_dir`: disallows moving into itself, its current parent, or a descendant.
pub(crate) fn is_valid_move_target(src: &Path, dest_dir: &Path) -> bool {
    if src == dest_dir || dest_dir.starts_with(src) {
        return false;
    }
    if src.parent() == Some(dest_dir) {
        return false;
    }
    true
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            if entry.file_type()?.is_symlink() && child_src.is_dir() {
                continue;
            }
            let child_dst = dst.join(entry.file_name());
            copy_recursive(&child_src, &child_dst)?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst).map(|_| ())
    }
}

impl SabiWorkbench {
    // ----------------------------------------------------------------------------------------------
    // Commands
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn explorer_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "explorer.newFile" => self.explorer_start_new(false),
            "explorer.newFolder" => self.explorer_start_new(true),
            "filesExplorer.copy" => self.explorer_copy_or_cut(false),
            "filesExplorer.cut" => self.explorer_copy_or_cut(true),
            "filesExplorer.paste" => self.explorer_paste(),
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

    /// Auto-reveals `path` in the Explorer when `explorer.autoReveal` is enabled and the Explorer is visible,
    /// without stealing keyboard focus from the editor.
    pub(crate) fn maybe_auto_reveal_active_file(&mut self, path: &Path) {
        if !self.config.get_bool("explorer.autoReveal").unwrap_or(true) {
            return;
        }
        if !self.sidebar_visible || self.active_activity != crate::ActivityView::Explorer {
            return;
        }
        if !path.starts_with(&self.workspace_root) {
            return;
        }
        let mut dir = path.parent();
        let mut expanded_any = false;
        while let Some(d) = dir.filter(|d| d.starts_with(&self.workspace_root) && *d != self.workspace_root) {
            expanded_any |= self.expanded_dirs.insert(d.to_path_buf());
            dir = d.parent();
        }
        if expanded_any {
            self.refresh_tree();
        }
        self.explorer.selected = Some(path.to_path_buf());
        if let Some(i) = self.tree_rows.iter().position(|r| r.path == path) {
            self.explorer.scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn explorer_copy_or_cut(&mut self, cut: bool) {
        let Some(path) = self.explorer_target().filter(|p| *p != self.workspace_root) else {
            return;
        };
        self.explorer.context_resource = None;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.explorer.clipboard = Some(ExplorerClipboard { path, cut });
        self.status_message = if cut {
            format!("Cut '{name}'.")
        } else {
            format!("Copied '{name}'.")
        };
    }

    fn explorer_paste(&mut self) {
        let Some(clip) = self.explorer.clipboard.clone() else {
            return;
        };
        if !clip.path.exists() {
            self.explorer.clipboard = None;
            self.status_message = "Source file or folder no longer exists.".into();
            return;
        }
        let dest_dir = match self.explorer_target() {
            Some(p) if p.is_dir() => p,
            Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_else(|| self.workspace_root.clone()),
            None => self.workspace_root.clone(),
        };
        self.explorer.context_resource = None;
        if clip.cut {
            if self.explorer_move_path(&clip.path, &dest_dir) {
                self.explorer.clipboard = None;
            }
            return;
        }
        let Some(name) = clip.path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return;
        };
        if clip.path.is_dir() && dest_dir.starts_with(&clip.path) {
            self.status_message = "Cannot copy a folder into itself.".into();
            return;
        }
        let target = unique_copy_path(&dest_dir, &name);
        match copy_recursive(&clip.path, &target) {
            Ok(()) => {
                self.lsp.did_change_watched_files(&[(target.clone(), 1)]);
                self.explorer_reveal(&target);
                self.refresh_git_state();
                self.status_message = format!(
                    "Copied to '{}'.",
                    target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name)
                );
            }
            Err(e) => {
                self.status_message = format!("Could not paste '{name}': {e}");
            }
        }
    }

    /// Drag-and-drop move, confirmed first unless `explorer.confirmDragAndDrop` is off
    /// (`FileDragAndDrop` in `explorerViewer.ts`).
    fn explorer_drop_move(&mut self, src: PathBuf, dest_dir: PathBuf, cx: &mut Context<Self>) {
        if !is_valid_move_target(&src, &dest_dir) {
            return;
        }
        let window = self.files.window;
        if !self.config.get_bool("explorer.confirmDragAndDrop").unwrap_or(true) || window.is_none() {
            self.explorer_move_path(&src, &dest_dir);
            return;
        }
        let Some(window) = window else { return };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let message = format!("Are you sure you want to move '{}' into '{}'?", name(&src), name(&dest_dir));
        let buttons = [PromptButton::ok("Move"), PromptButton::cancel("Cancel")];
        cx.spawn(async move |this, cx| {
            let Ok(answer) = cx.update_window(window, |_, window, cx| window.prompt(PromptLevel::Info, &message, None, &buttons, cx))
            else {
                return;
            };
            if answer.await != Ok(0) {
                return;
            }
            let _ = this.update(cx, |wb, cx| {
                wb.explorer_move_path(&src, &dest_dir);
                cx.notify();
            });
        })
        .detach();
    }

    /// Moves `src` into `dest_dir` (used by Explorer Cut+Paste and Drag-and-Drop).
    pub(crate) fn explorer_move_path(&mut self, src: &Path, dest_dir: &Path) -> bool {
        if !is_valid_move_target(src, dest_dir) {
            return false;
        }
        let Some(name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            return false;
        };
        let target = dest_dir.join(&name);
        if target.exists() {
            self.status_message = format!("A file or folder '{name}' already exists in the destination.");
            return false;
        }
        if let Err(e) = std::fs::rename(src, &target) {
            self.status_message = format!("Could not move '{name}': {e}");
            return false;
        }
        self.explorer_renamed(src, &target);
        self.lsp.did_change_watched_files(&[(src.to_path_buf(), 3), (target.clone(), 1)]);
        self.explorer_reveal(&target);
        self.refresh_git_state();
        self.status_message = format!("Moved '{name}'.");
        true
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
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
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
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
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

    /// Copies files/folders dragged from the OS file manager (`ExternalPaths`) into `target_dir`.
    pub(crate) fn drop_external_paths_into_explorer(&mut self, paths: &[PathBuf], target_dir: &Path) {
        if paths.is_empty() || !target_dir.is_dir() {
            return;
        }
        let mut copied = 0usize;
        let mut first_copied: Option<PathBuf> = None;
        for src in paths {
            if !src.exists() {
                continue;
            }
            if src.is_dir() && (target_dir == src || target_dir.starts_with(src)) {
                continue;
            }
            let Some(name) = src.file_name().and_then(|n| n.to_str()) else { continue };
            let dest = unique_copy_path(target_dir, name);
            if copy_recursive(src, &dest).is_ok() {
                if first_copied.is_none() {
                    first_copied = Some(dest.clone());
                }
                self.lsp.did_change_watched_files(&[(dest, 1)]);
                copied += 1;
            }
        }
        if copied > 0 {
            self.expanded_dirs.insert(target_dir.to_path_buf());
            self.refresh_tree();
            if let Some(p) = first_copied {
                self.explorer.selected = Some(p);
            }
            let dir_label = target_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("workspace");
            self.status_message = if copied == 1 {
                format!("Copied 1 item into {dir_label}.")
            } else {
                format!("Copied {copied} items into {dir_label}.")
            };
        }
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
    /// Dropping external files/folders from the OS file manager copies them into the workspace root.
    pub(crate) fn render_explorer_tree(&self, cx: &mut Context<Self>) -> gpui::Div {
        let count = self.explorer_rows().len();
        let focus_border = self.c("focusBorder", 0x0078D4);
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| {
                s.bg(tca(0x0078D418)).border_1().border_color(focus_border)
            })
            .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                let root = this.workspace_root.clone();
                this.drop_external_paths_into_explorer(paths.paths(), &root);
                cx.notify();
            }))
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
        let err_fg = self.c("list.errorForeground", 0xF14C4C);
        let warn_fg = self.c("list.warningForeground", 0xCCA700);
        let selection_bg = if focused { tc(0x04395E) } else { tc(0x37373D) };

        // Sync cached per-path Git status & LSP diagnostics (no-op unless invalidated).
        self.explorer
            .decorations
            .sync_git(&self.git_state, &self.workspace_root);
        self.explorer
            .decorations
            .sync_diagnostics(&self.lsp_engine.diagnostics, &self.workspace_root);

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
                    let is_cut = self
                        .explorer
                        .clipboard
                        .as_ref()
                        .is_some_and(|c| c.cut && c.path == tree_row.path);
                    let is_drop_target = self.explorer.drag_moved
                        && self.explorer.drag_over.as_ref() == Some(&tree_row.path);
                    let path = tree_row.path.clone();
                    let path_for_down = path.clone();
                    let path_for_move = path.clone();
                    let path_for_menu = path.clone();
                    let drop_target_dir = if tree_row.is_dir {
                        path.clone()
                    } else {
                        path.parent().map(Path::to_path_buf).unwrap_or_else(|| self.workspace_root.clone())
                    };
                    let is_dir = tree_row.is_dir;
                    let indent = 10.0 + tree_row.depth as f32 * 12.0;
                    let icon: AnyElement = if is_dir {
                        let chevron = (!self.file_icon_theme.hides_explorer_arrows).then(|| {
                            codicon(
                                if tree_row.is_expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT },
                                16.0,
                            )
                        });
                        if let Some(folder_img) = self.render_folder_icon(&tree_row.name, tree_row.is_expanded, false, 16.0) {
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .children(chevron)
                                .child(folder_img)
                                .into_any_element()
                        } else {
                            chevron.unwrap_or_else(|| div().w(px(14.0))).into_any_element()
                        }
                    } else {
                        self.render_file_icon(&tree_row.name, None, 18.0)
                    };
                    let file_git = if is_dir {
                        None
                    } else {
                        self.explorer.decorations.git_for_file(&path)
                    };
                    let dir_git = if is_dir {
                        self.explorer.decorations.git_for_dir(&path)
                    } else {
                        None
                    };
                    let (errs, warns) = if is_dir {
                        self.explorer.decorations.diags_for_dir(&path)
                    } else {
                        self.explorer.decorations.diags_for_file(&path)
                    };
                    let label_color = if is_cut {
                        tc(0x6E6E6E)
                    } else if is_selected && focused {
                        tc(0xFFFFFF)
                    } else if errs > 0 {
                        err_fg
                    } else if warns > 0 {
                        warn_fg
                    } else if let Some(st) = file_git.or(dir_git) {
                        gpui::rgba(st.color().to_u32())
                    } else {
                        side_fg
                    };
                    let row_h = self.metrics.ui(ROW_PX);
                    let row_font = self.metrics.ui(13.0);
                    div()
                        .id(("explorer-row", i))
                        .h(px(row_h))
                        .w_full()
                        .pl(px(indent))
                        .pr(px(8.0))
                        .bg(if is_drop_target {
                            tca(0x0078D433)
                        } else if is_selected {
                            selection_bg
                        } else {
                            side_bg
                        })
                        .border_1()
                        .border_color(if is_drop_target || (is_selected && focused) {
                            focus_border
                        } else {
                            gpui::rgba(0x00000000)
                        })
                        .text_color(label_color)
                        .when(!is_selected && !is_drop_target, |d| d.hover(|s| s.bg(tc(0x2A2D2E))))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .text_size(px(row_font))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .overflow_hidden()
                                .child(icon)
                                .child(SharedString::from(tree_row.name.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.0))
                                .flex_shrink_0()
                                .children((errs > 0 || warns > 0).then(|| {
                                    let col = if errs > 0 { err_fg } else { warn_fg };
                                    let badge = if is_dir {
                                        "●".to_string()
                                    } else {
                                        format!("{}", if errs > 0 { errs } else { warns })
                                    };
                                    div().text_size(px(10.0)).text_color(col).child(SharedString::from(badge))
                                }))
                                .children(file_git.map(|st| {
                                    div()
                                        .w(px(12.0))
                                        .flex()
                                        .justify_center()
                                        .text_size(px(11.0))
                                        .text_color(gpui::rgba(st.color().to_u32()))
                                        .child(st.status_letter())
                                }))
                                .children((is_dir && dir_git.is_some() && errs == 0 && warns == 0).then(|| {
                                    let st = dir_git.unwrap();
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded(px(3.0))
                                        .bg(gpui::rgba(st.color().to_u32()))
                                })),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, _| {
                                this.explorer.drag_source = Some(path_for_down.clone());
                                this.explorer.drag_over = None;
                                this.explorer.drag_moved = false;
                            }),
                        )
                        .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                            if ev.pressed_button != Some(MouseButton::Left) {
                                return;
                            }
                            let Some(src) = this.explorer.drag_source.clone() else {
                                return;
                            };
                            if src == path_for_move {
                                return;
                            }
                            this.explorer.drag_moved = true;
                            let dest_dir = if is_dir {
                                path_for_move.clone()
                            } else {
                                path_for_move
                                    .parent()
                                    .map(Path::to_path_buf)
                                    .unwrap_or_else(|| this.workspace_root.clone())
                            };
                            let next = is_valid_move_target(&src, &dest_dir).then_some(dest_dir);
                            if this.explorer.drag_over != next {
                                this.explorer.drag_over = next;
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseUpEvent, _, cx| {
                                let was_drag = std::mem::take(&mut this.explorer.drag_moved);
                                let drag_src = this.explorer.drag_source.take();
                                let drag_dest = this.explorer.drag_over.take();
                                if was_drag
                                    && let (Some(src), Some(dest_dir)) = (drag_src, drag_dest)
                                {
                                    this.explorer_drop_move(src, dest_dir, cx);
                                    cx.notify();
                                    return;
                                }
                                this.explorer.selected = Some(path.clone());
                                this.input_focus = InputFocus::Explorer;
                                if is_dir {
                                    this.toggle_dir(&path);
                                } else {
                                    let preview = ev.click_count < 2
                                        && this.config.get_bool("workbench.editor.enablePreview").unwrap_or(true);
                                    this.open_or_focus_file_with_preview(&path, preview);
                                    // A double click promotes the preview tab and moves focus to the editor.
                                    if ev.click_count >= 2 {
                                        this.input_focus = InputFocus::Editor;
                                    }
                                }
                                cx.notify();
                            }),
                        )
                        .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| {
                            s.bg(tca(0x0078D433)).border_color(focus_border)
                        })
                        .on_drop(cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                            this.drop_external_paths_into_explorer(paths.paths(), &drop_target_dir);
                            cx.notify();
                        }))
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
        let icon: AnyElement = if folder {
            codicon(codicons::CHEVRON_RIGHT, 16.0).into_any_element()
        } else {
            let name = file_name.unwrap_or_else(|| edit.text.clone());
            self.render_file_icon(&name, None, 18.0)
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
                        None => vec![self.render_text_input(InputFocus::ExplorerInput, &edit.text, "", focused)],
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

    #[test]
    fn unique_copy_path_and_move_target_guards() {
        let dir = std::env::temp_dir().join(format!("sabicode_explorer_copy_{}", std::process::id()));
        let sub = dir.join("sub");
        let nested = sub.join("nested");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(dir.join("main.rs"), "").unwrap();
        let c1 = unique_copy_path(&dir, "main.rs");
        assert_eq!(c1.file_name().unwrap().to_str().unwrap(), "main copy.rs");
        std::fs::write(&c1, "").unwrap();
        let c2 = unique_copy_path(&dir, "main.rs");
        assert_eq!(c2.file_name().unwrap().to_str().unwrap(), "main copy 2.rs");

        // Move validation: cannot move into self, descendant, or existing parent.
        assert!(!is_valid_move_target(&sub, &sub));
        assert!(!is_valid_move_target(&sub, &nested));
        assert!(!is_valid_move_target(&sub, &dir));
        assert!(is_valid_move_target(&dir.join("main.rs"), &sub));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explorer_decorations_cache_propagates_and_reuses_until_invalidated() {
        let root = PathBuf::from("/workspace");
        let src_dir = root.join("src");
        let nested_dir = src_dir.join("nested");
        let file_a = nested_dir.join("a.rs");
        let file_b = src_dir.join("b.rs");

        let mut git = sabicode_git::GitRepositoryState::default();
        git.working_tree_changes.push(sabicode_git::GitResourceItem {
            path: file_a.clone(),
            relative_path: "src/nested/a.rs".into(),
            file_name: "a.rs".into(),
            dir_display: "src/nested".into(),
            status: sabicode_git::GitFileStatus::Modified,
            is_staged: false,
        });
        let diags = vec![
            sabicode_lsp::DiagnosticMarker {
                file_path: file_a.clone(),
                relative_path: "src/nested/a.rs".into(),
                file_name: "a.rs".into(),
                line: 1,
                column: 1,
                end_line: 1,
                end_column: 5,
                severity: sabicode_lsp::DiagnosticSeverity::Error,
                message: "err".into(),
                source: "rustc".into(),
                code: None,
            },
            sabicode_lsp::DiagnosticMarker {
                file_path: file_b.clone(),
                relative_path: "src/b.rs".into(),
                file_name: "b.rs".into(),
                line: 2,
                column: 1,
                end_line: 2,
                end_column: 5,
                severity: sabicode_lsp::DiagnosticSeverity::Warning,
                message: "warn".into(),
                source: "rustc".into(),
                code: None,
            },
        ];

        let mut cache = ExplorerDecorationsCache::default();
        cache.sync_git(&git, &root);
        cache.sync_diagnostics(&diags, &root);
        assert_eq!(cache.git_rebuilds, 1);
        assert_eq!(cache.diag_rebuilds, 1);

        assert_eq!(cache.git_for_file(&file_a), Some(sabicode_git::GitFileStatus::Modified));
        assert_eq!(cache.git_for_dir(&nested_dir), Some(sabicode_git::GitFileStatus::Modified));
        assert_eq!(cache.git_for_dir(&src_dir), Some(sabicode_git::GitFileStatus::Modified));
        assert_eq!(cache.diags_for_file(&file_a), (1, 0));
        assert_eq!(cache.diags_for_dir(&nested_dir), (1, 0));
        assert_eq!(cache.diags_for_dir(&src_dir), (1, 1));

        // Repeated frames without invalidation must not rebuild either map.
        for _ in 0..10 {
            cache.sync_git(&git, &root);
            cache.sync_diagnostics(&diags, &root);
        }
        assert_eq!(cache.git_rebuilds, 1);
        assert_eq!(cache.diag_rebuilds, 1);

        // Invalidating only diagnostics rebuilds diagnostics without touching the Git cache.
        cache.invalidate_diagnostics();
        cache.sync_git(&git, &root);
        cache.sync_diagnostics(&[], &root);
        assert_eq!(cache.git_rebuilds, 1);
        assert_eq!(cache.diag_rebuilds, 2);
        assert_eq!(cache.diags_for_dir(&src_dir), (0, 0));
    }

    #[test]
    fn copy_path_recursive_copies_nested_folders_cleanly() {
        let root = std::env::temp_dir().join(format!("sabicode_ext_drop_{}", std::process::id()));
        let src = root.join("src_pack");
        let dst_parent = root.join("workspace");
        std::fs::create_dir_all(src.join("assets/img")).unwrap();
        std::fs::create_dir_all(&dst_parent).unwrap();
        std::fs::write(src.join("readme.md"), "# Hello").unwrap();
        std::fs::write(src.join("assets/img/a.txt"), "data").unwrap();

        let dest = unique_copy_path(&dst_parent, "src_pack");
        copy_recursive(&src, &dest).unwrap();
        assert_eq!(std::fs::read_to_string(dest.join("readme.md")).unwrap(), "# Hello");
        assert_eq!(std::fs::read_to_string(dest.join("assets/img/a.txt")).unwrap(), "data");

        // Second drop of same folder name generates collision-safe copy name.
        let dest2 = unique_copy_path(&dst_parent, "src_pack");
        assert_eq!(dest2.file_name().unwrap().to_str().unwrap(), "src_pack copy");
        let _ = std::fs::remove_dir_all(&root);
    }
}
