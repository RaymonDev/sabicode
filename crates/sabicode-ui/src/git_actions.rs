//! Git workflow UI actions & caches (`crates/sabicode-ui`):
//! - Branch Switcher & Create Branch (`git.checkout` / `git.branch` / Status Bar branch pill)
//! - Async Pull / Push / Fetch / Sync (`git.pull` / `git.push` / `git.fetch` / `git.sync` / Status Bar sync pill)
//! - Commit Amend (`git.commitAmend`)
//! - Stash Push & Pop picker (`git.stash` / `git.stashPop`)
//! - Git File History picker (`git.viewFileHistory`) opening any historical commit in the 2-way Diff Editor
//! - Cached per-file `git blame --line-porcelain` for the active line's Status Bar blame summary.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::Context;
use sabicode_editor::{DiffViewState, EditorTab};
use sabicode_git::{
    GitBlameLine, format_relative_time, git_blame_file, git_checkout_branch, git_commit_amend,
    git_create_branch, git_fetch, git_file_history, git_list_branches, git_pull, git_push,
    git_show_commit_file, git_stash_list, git_stash_pop, git_stash_push, git_sync, repo_toplevel,
};

use crate::status_pickers::{PickerItem, PickerKind};
use crate::{InputFocus, SabiWorkbench};

#[derive(Default)]
pub(crate) struct GitUiState {
    /// True while a background `pull` / `push` / `fetch` / `sync` / `checkout` is running.
    pub syncing: bool,
    /// Cached `git blame` lines per `(file_path, head_sha)` for fast active-line lookup.
    pub blame_cache: HashMap<(PathBuf, String), Vec<GitBlameLine>>,
    /// Paths currently being blamed on the background executor (prevents duplicate spawns).
    pub blame_in_flight: std::collections::HashSet<(PathBuf, String)>,
}

impl SabiWorkbench {
    /// Handles Git commands; returns `true` when `id` was handled.
    pub(crate) fn git_command(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "git.checkout" | "git.branch" => self.open_git_branch_picker(),
            "git.pull" => self.run_git_remote_op("Pulling...", git_pull, cx),
            "git.push" => self.run_git_remote_op("Pushing...", git_push, cx),
            "git.fetch" => self.run_git_remote_op("Fetching...", git_fetch, cx),
            "git.sync" => self.run_git_remote_op("Synchronizing...", git_sync, cx),
            "git.commitAmend" => self.commit_amend_git_changes(),
            "git.stash" => self.git_stash_changes(cx),
            "git.stashPop" => self.open_git_stash_picker(),
            "git.viewFileHistory" => self.open_git_file_history_picker(),
            "git.blame.toggleEditorDecoration" => {
                let cur = self.config.get_bool("git.blame.editorDecoration.enabled").unwrap_or(false);
                self.write_user_setting("git.blame.editorDecoration.enabled", serde_json::json!(!cur));
            }
            "git.blame.toggleStatusBarItem" => {
                let cur = self.config.get_bool("git.blame.statusBarItem.enabled").unwrap_or(true);
                self.write_user_setting("git.blame.statusBarItem.enabled", serde_json::json!(!cur));
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn open_git_branch_picker(&mut self) {
        if !self.git_state.is_git_repo {
            self.status_message = "Current workspace is not a Git repository.".into();
            return;
        }
        let branches = git_list_branches(&self.workspace_root);
        let items: Vec<PickerItem> = branches
            .into_iter()
            .map(|b| {
                let id = if b.is_remote {
                    format!("remote:{}", b.name)
                } else {
                    format!("local:{}", b.name)
                };
                let desc = if !b.upstream.is_empty() {
                    format!("{} · {}", b.commit_short, b.upstream)
                } else if b.is_remote {
                    format!("{} · remote", b.commit_short)
                } else {
                    b.commit_short
                };
                PickerItem {
                    id,
                    label: b.name,
                    description: desc,
                    active: b.is_current,
                }
            })
            .collect();
        self.open_picker(
            PickerKind::GitBranch,
            "Select a branch to checkout or type a name to create a new branch",
            items,
            Some("Create new branch".into()),
        );
    }

    pub(crate) fn accept_git_branch_pick(&mut self, id: &str, cx: &mut Context<Self>) {
        let root = self.workspace_root.clone();
        let (is_create, is_remote, branch) = if let Some(name) = id.strip_prefix("__create__:") {
            (true, false, name.trim().to_string())
        } else if let Some(name) = id.strip_prefix("remote:") {
            (false, true, name.to_string())
        } else if let Some(name) = id.strip_prefix("local:") {
            (false, false, name.to_string())
        } else {
            (false, false, id.to_string())
        };
        if branch.is_empty() {
            return;
        }
        self.git_ui.syncing = true;
        self.status_message = if is_create {
            format!("Creating branch '{branch}'...")
        } else {
            format!("Switching to '{branch}'...")
        };
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if is_create {
                        git_create_branch(&root, &branch)
                    } else {
                        git_checkout_branch(&root, &branch, is_remote)
                    }
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                wb.git_ui.syncing = false;
                match res {
                    Ok(msg) => {
                        wb.status_message = msg;
                        wb.git_ui.blame_cache.clear();
                        let open_paths: Vec<PathBuf> = wb
                            .tabs
                            .iter()
                            .chain(wb.split_tabs.iter()).chain(wb.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                            .filter_map(|t| t.file_path.clone())
                            .collect();
                        wb.reload_clean_tabs(&open_paths);
                        wb.refresh_tree();
                        wb.refresh_git_state();
                    }
                    Err(err) => wb.status_message = format!("Git checkout error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn run_git_remote_op(
        &mut self,
        label: &'static str,
        op: fn(&std::path::Path) -> Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.git_state.is_git_repo {
            self.status_message = "Current workspace is not a Git repository.".into();
            return;
        }
        if self.git_ui.syncing {
            return;
        }
        self.git_ui.syncing = true;
        self.status_message = label.into();
        let root = self.workspace_root.clone();
        cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { op(&root) }).await;
            let _ = this.update(cx, |wb, cx| {
                wb.git_ui.syncing = false;
                match res {
                    Ok(msg) => {
                        wb.status_message = msg;
                        wb.git_ui.blame_cache.clear();
                        let open_paths: Vec<PathBuf> = wb
                            .tabs
                            .iter()
                            .chain(wb.split_tabs.iter()).chain(wb.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                            .filter_map(|t| t.file_path.clone())
                            .collect();
                        wb.reload_clean_tabs(&open_paths);
                        wb.refresh_tree();
                        wb.refresh_git_state();
                    }
                    Err(err) => wb.status_message = format!("Git error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn commit_amend_git_changes(&mut self) {
        if !self.git_state.is_git_repo {
            return;
        }
        let msg = self.git_commit_message.trim().to_string();
        let opt = (!msg.is_empty()).then_some(msg.as_str());
        match git_commit_amend(&self.workspace_root, opt) {
            Ok(summary) => {
                self.git_commit_message.clear();
                self.git_ui.blame_cache.clear();
                self.status_message = summary;
                self.refresh_git_state();
            }
            Err(err) => self.status_message = format!("Git amend error: {err}"),
        }
    }

    pub(crate) fn git_stash_changes(&mut self, cx: &mut Context<Self>) {
        if !self.git_state.is_git_repo {
            return;
        }
        let msg = self.git_commit_message.trim().to_string();
        let root = self.workspace_root.clone();
        self.status_message = "Stashing changes...".into();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { git_stash_push(&root, (!msg.is_empty()).then_some(msg.as_str())) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                match res {
                    Ok(summary) => {
                        wb.status_message = summary;
                        let open_paths: Vec<PathBuf> = wb
                            .tabs
                            .iter()
                            .chain(wb.split_tabs.iter()).chain(wb.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                            .filter_map(|t| t.file_path.clone())
                            .collect();
                        wb.reload_clean_tabs(&open_paths);
                        wb.refresh_tree();
                        wb.refresh_git_state();
                    }
                    Err(err) => wb.status_message = format!("Git stash error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_git_stash_picker(&mut self) {
        if !self.git_state.is_git_repo {
            return;
        }
        let stashes = git_stash_list(&self.workspace_root);
        if stashes.is_empty() {
            self.status_message = "No stashes in this repository.".into();
            return;
        }
        let items = stashes
            .into_iter()
            .map(|s| PickerItem {
                id: s.reference.clone(),
                label: s.message,
                description: s.reference,
                active: false,
            })
            .collect();
        self.open_picker(PickerKind::GitStash, "Select a stash to pop", items, None);
    }

    pub(crate) fn accept_git_stash_pick(&mut self, stash_ref: &str, cx: &mut Context<Self>) {
        let root = self.workspace_root.clone();
        let target = stash_ref.to_string();
        self.status_message = format!("Popping {target}...");
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { git_stash_pop(&root, Some(&target)) })
                .await;
            let _ = this.update(cx, |wb, cx| {
                match res {
                    Ok(summary) => {
                        wb.status_message = summary;
                        let open_paths: Vec<PathBuf> = wb
                            .tabs
                            .iter()
                            .chain(wb.split_tabs.iter()).chain(wb.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                            .filter_map(|t| t.file_path.clone())
                            .collect();
                        wb.reload_clean_tabs(&open_paths);
                        wb.refresh_tree();
                        wb.refresh_git_state();
                    }
                    Err(err) => wb.status_message = format!("Git stash pop error: {err}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------------------------------------
    // Git File History & Cached Blame (also used in Status Bar inline blame)
    // ----------------------------------------------------------------------------------------------

    pub(crate) fn open_git_file_history_picker(&mut self) {
        if !self.git_state.is_git_repo {
            self.status_message = "Current workspace is not a Git repository.".into();
            return;
        }
        let Some(path) = self
            .active_tab()
            .filter(|t| t.webview.is_none())
            .and_then(|t| t.file_path.clone())
        else {
            self.status_message = "Open a file to view its Git history.".into();
            return;
        };
        let Some(top) = repo_toplevel(&self.workspace_root) else {
            return;
        };
        let Ok(rel) = path.strip_prefix(&top) else {
            self.status_message = "File is outside the Git repository.".into();
            return;
        };
        let rel_path = rel.to_string_lossy().replace('\\', "/");
        let commits = git_file_history(&self.workspace_root, &path, 40);
        if commits.is_empty() {
            self.status_message = "No commit history found for this file.".into();
            return;
        }
        let items = commits
            .into_iter()
            .map(|c| PickerItem {
                id: format!("{}|{}|{}", c.sha, c.short_sha, c.summary),
                label: c.summary,
                description: format!("{} · {} · {}", c.short_sha, c.author, c.relative_date),
                active: false,
            })
            .collect();
        self.open_picker(
            PickerKind::GitFileHistory { rel_path },
            "Select a commit to compare with the current working file",
            items,
            None,
        );
    }

    pub(crate) fn accept_git_history_pick(&mut self, rel_path: &str, id: &str) {
        let mut parts = id.splitn(3, '|');
        let sha = parts.next().unwrap_or("");
        let short = parts.next().unwrap_or(sha);
        if sha.is_empty() {
            return;
        }
        let Some(orig_text) = git_show_commit_file(&self.workspace_root, rel_path, sha) else {
            self.status_message = format!("Could not load {rel_path} at {short}.");
            return;
        };
        let Some(top) = repo_toplevel(&self.workspace_root) else {
            return;
        };
        let full_path = top.join(rel_path);
        let file_name = full_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("File")
            .to_string();
        let mut tab = if let Some(existing) = self
            .tabs
            .iter()
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
            .find(|t| t.diff.is_none() && t.file_path.as_deref() == Some(full_path.as_path()))
        {
            existing.share_view()
        } else if let Ok(opened) = EditorTab::open_file(&full_path, &self.syntax_registry) {
            opened
        } else {
            let lang = self.syntax_registry.detect_language(&full_path);
            let mut empty = EditorTab::new_untitled(file_name.clone(), "", lang);
            empty.file_path = Some(full_path);
            empty
        };
        tab.title = format!("{file_name} ({short} ↔ Working Tree)");
        let mut diff_state = DiffViewState::new(format!("Commit {short}"), "Working Tree", orig_text, None, false);
        let model = diff_state.model(&tab.buffer);
        if let Some(h) = model.hunks.first() {
            diff_state.scroll_row = h.first_row.saturating_sub(3);
        }
        tab.diff = Some(diff_state);
        self.push_tab_in_focused_group(tab);
        self.input_focus = InputFocus::Editor;
    }

    /// Requests background `git blame` for the active file if not cached yet, and returns a compact
    /// Status Bar annotation for the active 0-based line (`git.blame.statusBarItem.enabled`), formatted with
    /// VS Code's default `git.blame.statusBarItem.template` (`${authorName} (${authorDateAgo})`).
    /// Hidden while the file has unsaved edits, because blame lines are those of the saved file.
    pub(crate) fn ensure_active_blame_and_label(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let status_item = self.config.get_bool("git.blame.statusBarItem.enabled").unwrap_or(true);
        let decoration = self.config.get_bool("git.blame.editorDecoration.enabled").unwrap_or(false);
        if !self.git_state.is_git_repo || !(status_item || decoration) || self.git_state.head_short_sha.is_empty() {
            return None;
        }
        let (path, line_idx) = self
            .active_tab()
            .filter(|t| t.webview.is_none() && t.diff.is_none() && !t.is_dirty())
            .and_then(|t| Some((t.file_path.clone()?, t.primary_lsp_position().0)))?;
        let key = (path.clone(), self.git_state.head_short_sha.clone());
        if let Some(lines) = self.git_ui.blame_cache.get(&key) {
            if !status_item {
                return None;
            }
            let info = lines.get(line_idx)?;
            if info.sha.chars().all(|c| c == '0') {
                return Some("Not Committed Yet".into());
            }
            return Some(format!("{} ({})", info.author, format_relative_time(info.timestamp)));
        }
        if self.git_ui.blame_in_flight.insert(key.clone()) {
            let root = self.workspace_root.clone();
            cx.spawn(async move |this, cx| {
                let blame = cx
                    .background_executor()
                    .spawn(async move { git_blame_file(&root, &path) })
                    .await;
                let _ = this.update(cx, |wb, cx| {
                    wb.git_ui.blame_in_flight.remove(&key);
                    wb.git_ui.blame_cache.insert(key, blame);
                    cx.notify();
                });
            })
            .detach();
        }
        None
    }

    /// Cached Git blame annotation for `(path, line_idx)`, shown at the end of the active line when
    /// `git.blame.editorDecoration.enabled` is on, in VS Code's default
    /// `git.blame.editorDecoration.template` (`${subject}, ${authorName} (${authorDateAgo})`).
    pub(crate) fn cached_inline_blame(&self, path: Option<&Path>, line_idx: usize) -> Option<String> {
        if !self.git_state.is_git_repo
            || !self.config.get_bool("git.blame.editorDecoration.enabled").unwrap_or(false)
            || self.git_state.head_short_sha.is_empty()
        {
            return None;
        }
        let path = path?;
        let key = (path.to_path_buf(), self.git_state.head_short_sha.clone());
        let lines = self.git_ui.blame_cache.get(&key)?;
        let info = lines.get(line_idx)?;
        if info.sha.chars().all(|c| c == '0') {
            return Some("You, Uncommitted changes".into());
        }
        Some(format!("{}, {} ({})", info.summary, info.author, format_relative_time(info.timestamp)))
    }

    /// Invalidates cached blame lines for `path` (e.g. after saving edits to disk).
    pub(crate) fn invalidate_blame_for(&mut self, path: &Path) {
        self.git_ui.blame_cache.retain(|(p, _), _| p != path);
        self.git_ui.blame_in_flight.retain(|(p, _)| p != path);
    }
}
