//! Multi-Root Workspaces (`.code-workspace`), ported from
//! `reference/vscode/src/vs/platform/workspaces/common/workspaces.ts` and
//! `src/vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService.ts`.
//!
//! Manages multiple workspace root folders across Explorer, Search, Quick Open, Git, LSP, and
//! Workspace Settings (`Add Folder to Workspace...`, `Remove Folder from Workspace...`,
//! `Open Workspace from File...`, `Save Workspace As...`).

use std::path::{Path, PathBuf};

use gpui::{Context, PathPromptOptions};
use sabicode_core::ConfigTarget;
use sabicode_core::workspace::{
    WorkspaceFolder, is_code_workspace_file, load_code_workspace, save_code_workspace,
};
use sabicode_fs::build_multi_root_tree_rows;

use crate::status_pickers::{PickerItem, PickerKind};
use crate::SabiWorkbench;

impl SabiWorkbench {
    /// Returns `(path, display_name)` pairs for all workspace root folders (always >= 1).
    pub(crate) fn workspace_root_pairs(&self) -> Vec<(PathBuf, String)> {
        if self.workspace_folders.is_empty() {
            vec![(
                self.workspace_root.clone(),
                self.workspace_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Workspace")
                    .to_string(),
            )]
        } else {
            self.workspace_folders
                .iter()
                .map(|f| (f.path.clone(), f.name.clone()))
                .collect()
        }
    }

    /// Display title for the titlebar and Explorer root header (`name (Workspace)` when multi-root).
    pub(crate) fn workspace_display_name(&self) -> String {
        if let Some(ws_file) = &self.workspace_file
            && let Some(stem) = ws_file.file_stem().and_then(|s| s.to_str())
        {
            return format!("{stem} (Workspace)");
        }
        if self.workspace_folders.len() > 1 {
            let first = self
                .workspace_folders
                .first()
                .map(|f| f.name.as_str())
                .unwrap_or("Workspace");
            return format!("{first} (+{} folders)", self.workspace_folders.len() - 1);
        }
        self.workspace_root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("SabiCode")
            .to_owned()
    }

    /// Returns the workspace root folder that contains `path` (or `self.workspace_root`).
    pub(crate) fn workspace_root_for_path(&self, path: &Path) -> PathBuf {
        self.workspace_folders
            .iter()
            .filter(|f| path.starts_with(&f.path))
            .max_by_key(|f| f.path.components().count())
            .map(|f| f.path.clone())
            .unwrap_or_else(|| self.workspace_root.clone())
    }

    /// Rebuilds the Explorer tree rows across all workspace roots.
    pub(crate) fn rebuild_explorer_tree_rows(&mut self) {
        let roots = self.workspace_root_pairs();
        self.tree_rows = build_multi_root_tree_rows(&roots, &self.expanded_dirs);
    }

    /// Adds a folder to the current workspace (`workbench.action.addRootFolder`).
    pub(crate) fn add_folder_to_workspace(&mut self, dir: PathBuf) {
        if !dir.is_dir() {
            self.status_message = format!("Not a directory: {}", dir.display());
            return;
        }
        if self.workspace_folders.iter().any(|f| f.path == dir) {
            self.status_message = format!("Folder already in workspace: {}", dir.display());
            return;
        }
        let was_single = self.workspace_folders.len() <= 1;
        let folder = WorkspaceFolder::from_path(dir.clone());
        let added = vec![(folder.path.clone(), folder.name.clone())];
        self.workspace_folders.push(folder.clone());
        // Expand all roots automatically when transitioning into multi-root mode.
        if was_single {
            for f in &self.workspace_folders {
                self.expanded_dirs.insert(f.path.clone());
            }
        } else {
            self.expanded_dirs.insert(dir.clone());
        }
        self.lsp.did_change_workspace_folders(&added, &[]);
        self.rebuild_explorer_tree_rows();
        self.refresh_requested = true;
        self.persist_workspace_file_if_open();
        self.status_message = format!("Added '{}' to workspace.", folder.name);
    }

    /// Removes a root folder from a multi-root workspace (`workbench.action.removeRootFolder`).
    pub(crate) fn remove_folder_from_workspace(&mut self, dir: &Path) {
        if self.workspace_folders.len() <= 1 {
            self.status_message = "Cannot remove the only folder in the workspace.".into();
            return;
        }
        let Some(pos) = self.workspace_folders.iter().position(|f| f.path == dir) else {
            return;
        };
        let removed = self.workspace_folders.remove(pos);
        if self.workspace_root == removed.path
            && let Some(first) = self.workspace_folders.first()
        {
            self.workspace_root = first.path.clone();
        }
        self.lsp
            .did_change_workspace_folders(&[], &[(removed.path.clone(), removed.name.clone())]);
        self.rebuild_explorer_tree_rows();
        self.refresh_requested = true;
        self.persist_workspace_file_if_open();
        self.status_message = format!("Removed '{}' from workspace.", removed.name);
    }

    /// Opens a `.code-workspace` file, replacing the current workspace roots & workspace settings.
    pub(crate) fn open_code_workspace_file(&mut self, ws_path: &Path) {
        let loaded = match load_code_workspace(ws_path) {
            Ok(ws) => ws,
            Err(e) => {
                self.status_message = format!("Could not open workspace: {e}");
                return;
            }
        };
        if loaded.folders.is_empty() {
            self.status_message = "Workspace file defines no folders.".into();
            return;
        }
        let old_pairs: Vec<(PathBuf, String)> = self
            .workspace_folders
            .iter()
            .map(|f| (f.path.clone(), f.name.clone()))
            .collect();
        let new_pairs: Vec<(PathBuf, String)> = loaded
            .folders
            .iter()
            .map(|f| (f.path.clone(), f.name.clone()))
            .collect();

        self.workspace_file = Some(loaded.file_path);
        self.workspace_root = loaded.folders[0].path.clone();
        self.workspace_folders = loaded.folders;
        self.expanded_dirs.clear();
        for f in &self.workspace_folders {
            self.expanded_dirs.insert(f.path.clone());
        }
        if let Ok(settings_json) = serde_json::to_string(&loaded.settings) {
            let _ = self.config.load_jsonc(ConfigTarget::Workspace, &settings_json);
            self.apply_color_theme_setting();
            self.apply_icon_theme_setting();
        }
        self.lsp.did_change_workspace_folders(&new_pairs, &old_pairs);
        self.fs_watcher = sabicode_fs::WorkspaceWatcher::new(&self.workspace_root);
        self.rebuild_explorer_tree_rows();
        self.refresh_requested = true;
        self.status_message = format!(
            "Opened workspace ({} folder{}).",
            self.workspace_folders.len(),
            if self.workspace_folders.len() == 1 { "" } else { "s" }
        );
    }

    fn persist_workspace_file_if_open(&mut self) {
        if let Some(ws_file) = self.workspace_file.clone()
            && let Err(e) = save_code_workspace(&ws_file, &self.workspace_folders, Some(&ws_file))
        {
            self.status_message = format!("Could not update {}: {e}", ws_file.display());
        }
    }

    /// Opens the OS folder picker to add another root folder (`workbench.action.addRootFolder`).
    pub(crate) fn prompt_add_folder_to_workspace(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Add Folder to Workspace".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |wb, cx| {
                    for p in paths {
                        wb.add_folder_to_workspace(p);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Opens a Quick Pick to remove one root folder from a multi-root workspace.
    pub(crate) fn prompt_remove_folder_from_workspace(&mut self) {
        if self.workspace_folders.len() <= 1 {
            self.status_message = "Workspace has only one folder.".into();
            return;
        }
        let items: Vec<PickerItem> = self
            .workspace_folders
            .iter()
            .map(|f| PickerItem {
                id: f.path.to_string_lossy().into_owned(),
                label: f.name.clone(),
                description: f.path.to_string_lossy().into_owned(),
                active: f.path == self.workspace_root,
            })
            .collect();
        self.open_picker(
            PickerKind::RemoveWorkspaceFolder,
            "Select folder to remove from workspace",
            items,
            None,
        );
    }

    /// Opens the OS file picker to load a `.code-workspace` file (`workbench.action.openWorkspace`).
    pub(crate) fn prompt_open_workspace_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open Workspace (.code-workspace)".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(p) = paths.into_iter().next()
            {
                let _ = this.update(cx, |wb, cx| {
                    if is_code_workspace_file(&p) {
                        wb.open_code_workspace_file(&p);
                    } else {
                        wb.status_message = format!("Not a .code-workspace file: {}", p.display());
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Opens the OS Save dialog to save the current folders as a `.code-workspace` file (`workbench.action.saveWorkspaceAs`).
    pub(crate) fn prompt_save_workspace_as(&mut self, cx: &mut Context<Self>) {
        let default_dir = self
            .workspace_file
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .or_else(|| self.workspace_root.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| self.workspace_root.clone());
        let suggested = self
            .workspace_file
            .as_ref()
            .and_then(|p| p.file_name().and_then(|n| n.to_str()))
            .map(String::from)
            .unwrap_or_else(|| format!("{}.code-workspace", self.workspace_display_name().replace(' ', "-")));
        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(mut path))) = rx.await {
                if !is_code_workspace_file(&path) {
                    path.set_extension("code-workspace");
                }
                let _ = this.update(cx, |wb, cx| {
                    let template = wb.workspace_file.clone();
                    match save_code_workspace(&path, &wb.workspace_folders, template.as_deref()) {
                        Ok(()) => {
                            wb.workspace_file = Some(path.clone());
                            wb.status_message = format!("Saved workspace: {}", path.display());
                        }
                        Err(e) => wb.status_message = format!("Save workspace failed: {e}"),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}
