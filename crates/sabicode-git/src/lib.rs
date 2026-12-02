//! Native Git & Source Control Service (`crates/sabicode-git`).
//!
//! Direct Rust port of:
//! - `reference/vscode/extensions/git/src/git.ts` (`GitStatusParser`, `exec(['status', '-z', '-uall'])`, `show`, `add`, `restore`, `commit`)
//! - `reference/vscode/extensions/git/src/repository.ts` (`Resource.getStatusLetter`, `Resource.getStatusText`, `Resource.getStatusColor`, `ResourceGroupType`)
//! - `reference/vscode/extensions/git/src/quickDiffProvider.ts` (Gutter Quick Diff markers comparing working buffer lines against `HEAD`)

use sabicode_theme::Rgba;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Port of `Status` enum from `reference/vscode/extensions/git/src/api/git.constants.ts`
/// and `Resource` methods from `reference/vscode/extensions/git/src/repository.ts` (lines 60–145).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitFileStatus {
    IndexModified,
    IndexAdded,
    IndexDeleted,
    IndexRenamed,
    Modified,
    Deleted,
    Untracked,
    Conflicted,
}

impl GitFileStatus {
    /// Port of `Resource.getStatusLetter(type: Status)` in `reference/vscode/extensions/git/src/repository.ts` (lines 62–95).
    pub const fn status_letter(self) -> &'static str {
        match self {
            Self::IndexModified | Self::Modified => "M",
            Self::IndexAdded => "A",
            Self::IndexDeleted | Self::Deleted => "D",
            Self::IndexRenamed => "R",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }

    /// Port of `Resource.getStatusText(type: Status)` in `reference/vscode/extensions/git/src/repository.ts` (lines 97–120).
    pub const fn status_text(self) -> &'static str {
        match self {
            Self::IndexModified => "Index Modified",
            Self::Modified => "Modified",
            Self::IndexAdded => "Index Added",
            Self::IndexDeleted => "Index Deleted",
            Self::Deleted => "Deleted",
            Self::IndexRenamed => "Index Renamed",
            Self::Untracked => "Untracked",
            Self::Conflicted => "Conflict",
        }
    }

    /// Port of `Resource.getStatusColor(type: Status)` in `reference/vscode/extensions/git/src/repository.ts` (lines 122–145)
    /// resolved to VS Code Dark Modern's `gitDecoration.*` colors.
    pub const fn color(self) -> Rgba {
        match self {
            // gitDecoration.modifiedResourceForeground / stageModifiedResourceForeground (#E2C08D)
            Self::IndexModified | Self::Modified => Rgba::new(0xE2, 0xC0, 0x8D, 0xFF),
            // gitDecoration.addedResourceForeground (#81B88B)
            Self::IndexAdded => Rgba::new(0x81, 0xB8, 0x8B, 0xFF),
            // gitDecoration.untrackedResourceForeground /renamedResourceForeground (#73C991)
            Self::Untracked | Self::IndexRenamed => Rgba::new(0x73, 0xC9, 0x91, 0xFF),
            // gitDecoration.deletedResourceForeground (#C74E39)
            Self::IndexDeleted | Self::Deleted => Rgba::new(0xC7, 0x4E, 0x39, 0xFF),
            // gitDecoration.conflictingResourceForeground (#E4676B)
            Self::Conflicted => Rgba::new(0xE4, 0x67, 0x6B, 0xFF),
        }
    }
}

/// Raw entry produced by `parse_git_status_z` (`GitStatusParser` in `reference/vscode/extensions/git/src/git.ts` lines 838–902).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawGitStatusEntry {
    pub x: char,
    pub y: char,
    pub path: String,
    pub rename: Option<String>,
}

/// Direct Rust port of `GitStatusParser` from `reference/vscode/extensions/git/src/git.ts` (lines 838–902).
/// Parses the NUL-delimited output of `git status -z -uall`.
pub fn parse_git_status_z(raw: &str) -> Vec<RawGitStatusEntry> {
    let mut results = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i + 4 <= bytes.len() {
        let x = bytes[i] as char;
        let y = bytes[i + 1] as char;
        // Skip status XY + space
        i += 3;

        let mut rename = None;
        if x == 'R' || y == 'R' || x == 'C' {
            let Some(nul_offset) = bytes[i..].iter().position(|&b| b == 0) else {
                break;
            };
            rename = Some(String::from_utf8_lossy(&bytes[i..i + nul_offset]).into_owned());
            i += nul_offset + 1;
        }

        let Some(nul_offset) = bytes[i..].iter().position(|&b| b == 0) else {
            break;
        };
        let path = String::from_utf8_lossy(&bytes[i..i + nul_offset]).into_owned();
        i += nul_offset + 1;

        // Ignore nested git repositories ending with `/`
        if !path.ends_with('/') {
            results.push(RawGitStatusEntry { x, y, path, rename });
        }
    }

    results
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitResourceItem {
    pub path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub dir_display: String,
    pub status: GitFileStatus,
    pub is_staged: bool,
}

#[derive(Debug, Clone, Default)]
pub struct GitRepositoryState {
    pub is_git_repo: bool,
    pub branch_name: String,
    pub head_short_sha: String,
    pub ahead: usize,
    pub behind: usize,
    pub has_upstream: bool,
    pub staged_changes: Vec<GitResourceItem>,
    pub working_tree_changes: Vec<GitResourceItem>,
    pub staged_expanded: bool,
    pub changes_expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBranch {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub upstream: String,
    pub commit_short: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStashEntry {
    pub reference: String,
    pub message: String,
}

/// Blame annotation for one 0-based line of a file (`git blame --line-porcelain`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBlameLine {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub timestamp: i64,
    pub summary: String,
}

/// One commit in a file's history (`git log`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitLog {
    pub sha: String,
    pub short_sha: String,
    pub author: String,
    pub relative_date: String,
    pub timestamp_ms: u64,
    pub summary: String,
}

impl GitRepositoryState {
    pub fn total_changes_count(&self) -> usize {
        self.staged_changes.len() + self.working_tree_changes.len()
    }
}

/// Editor gutter quick-diff decoration type (`editorGutter.addedBackground`, `editorGutter.modifiedBackground`, `editorGutter.deletedBackground`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterDiffKind {
    Added,
    Modified,
    DeletedBelow,
}

impl GutterDiffKind {
    pub const fn color(self) -> Rgba {
        match self {
            // editorGutter.addedBackground (#2EA043)
            Self::Added => Rgba::new(0x2E, 0xA0, 0x43, 0xFF),
            // editorGutter.modifiedBackground (#0078D4)
            Self::Modified => Rgba::new(0x00, 0x78, 0xD4, 0xFF),
            // editorGutter.deletedBackground (#F85149)
            Self::DeletedBelow => Rgba::new(0xF8, 0x51, 0x49, 0xFF),
        }
    }
}

fn make_resource_item(
    workspace_root: &Path,
    rel_raw: &str,
    status: GitFileStatus,
    is_staged: bool,
) -> GitResourceItem {
    let rel = rel_raw.replace('\\', "/");
    let full = workspace_root.join(&rel);
    let file_name = Path::new(&rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&rel)
        .to_string();
    let dir_display = Path::new(&rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("")
        .to_string();
    GitResourceItem {
        path: full,
        relative_path: rel,
        file_name,
        dir_display,
        status,
        is_staged,
    }
}

/// `git`, without a console window on Windows (SabiCode has no console; each call would open one).
fn git_command() -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

fn git_output(workspace_root: &Path, args: &[&str]) -> Option<String> {
    git_command()
        .args(args)
        .current_dir(workspace_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
}

fn run_git(workspace_root: &Path, args: &[&str]) -> Result<(), String> {
    let out = git_command()
        .args(args)
        .current_dir(workspace_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Repository root (`git rev-parse --show-toplevel`). The workspace may be a subfolder of it.
pub fn repo_toplevel(workspace_root: &Path) -> Option<PathBuf> {
    git_output(workspace_root, &["rev-parse", "--show-toplevel"])
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| !p.as_os_str().is_empty())
}

/// `git status -z` paths are relative to the repository root, so pathspecs passed back to git use
/// the `:(top,literal)` magic: root-relative regardless of cwd, and no glob expansion of file names.
fn top_pathspec(repo_relative_path: &str) -> String {
    format!(":(top,literal){repo_relative_path}")
}

/// Port of the `switch (raw.x + raw.y)` merge-conflict detection in `Repository.updateModelState`.
fn is_merge_conflict(x: char, y: char) -> bool {
    matches!(
        (x, y),
        ('D', 'D') | ('A', 'U') | ('U', 'D') | ('U', 'A') | ('D', 'U') | ('A', 'A') | ('U', 'U')
    )
}

/// Reads the current Git branch, HEAD short SHA, Staged Changes (`Index`), and Working Tree Changes (`WorkingTree`)
/// following `Repository.updateModelState` in `reference/vscode/extensions/git/src/repository.ts`.
pub fn query_repository_state(workspace_root: &Path) -> GitRepositoryState {
    let Some(toplevel) = repo_toplevel(workspace_root) else {
        return GitRepositoryState::default();
    };

    let sha_short = git_output(workspace_root, &["rev-parse", "--short", "HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    // `symbolic-ref` also works on an unborn branch (fresh `git init`) where `rev-parse HEAD` fails.
    let branch_name = git_output(workspace_root, &["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sha_short.clone());

    // `.gitignore`d trees (e.g. `reference/`) are already excluded by git itself.
    let status_raw = git_output(workspace_root, &["status", "-z", "-uall"]).unwrap_or_default();

    let entries = parse_git_status_z(&status_raw);
    let mut staged_changes = Vec::new();
    let mut working_tree_changes = Vec::new();

    for entry in entries {
        // For renames/copies git -z emits `XY new\0old\0`; the parser stores `new` in `rename`.
        let shown_path = entry.rename.as_deref().unwrap_or(&entry.path);

        if entry.x == '?' && entry.y == '?' {
            working_tree_changes.push(make_resource_item(
                &toplevel,
                shown_path,
                GitFileStatus::Untracked,
                false,
            ));
            continue;
        }
        if entry.x == '!' && entry.y == '!' {
            continue;
        }
        if is_merge_conflict(entry.x, entry.y) {
            working_tree_changes.push(make_resource_item(
                &toplevel,
                shown_path,
                GitFileStatus::Conflicted,
                false,
            ));
            continue;
        }

        // Index (Staged) status in `entry.x`
        let index_status = match entry.x {
            'M' | 'T' => Some(GitFileStatus::IndexModified),
            'A' => Some(GitFileStatus::IndexAdded),
            'D' => Some(GitFileStatus::IndexDeleted),
            'R' | 'C' => Some(GitFileStatus::IndexRenamed),
            _ => None,
        };
        if let Some(st) = index_status {
            staged_changes.push(make_resource_item(&toplevel, shown_path, st, true));
        }

        // Working tree status in `entry.y`
        let wt_status = match entry.y {
            'M' | 'T' => Some(GitFileStatus::Modified),
            'D' => Some(GitFileStatus::Deleted),
            // `git add -N` (intent to add)
            'A' => Some(GitFileStatus::Modified),
            _ => None,
        };
        if let Some(st) = wt_status {
            working_tree_changes.push(make_resource_item(&toplevel, shown_path, st, false));
        }
    }

    let (behind, ahead, has_upstream) = git_output(workspace_root, &["rev-list", "--left-right", "--count", "@{u}...HEAD"])
        .and_then(|raw| {
            let mut parts = raw.split_whitespace();
            let b = parts.next()?.parse::<usize>().ok()?;
            let a = parts.next()?.parse::<usize>().ok()?;
            Some((b, a, true))
        })
        .unwrap_or((0, 0, false));

    GitRepositoryState {
        is_git_repo: true,
        branch_name,
        head_short_sha: sha_short,
        ahead,
        behind,
        has_upstream,
        staged_changes,
        working_tree_changes,
        staged_expanded: true,
        changes_expanded: true,
    }
}

/// Stages `repo_relative_path` (as reported in `GitResourceItem::relative_path`).
pub fn git_stage_file(workspace_root: &Path, repo_relative_path: &str) -> Result<(), String> {
    run_git(workspace_root, &["add", "-A", "--", &top_pathspec(repo_relative_path)])
}

pub fn git_stage_all(workspace_root: &Path) -> Result<(), String> {
    run_git(workspace_root, &["add", "-A", "--", ":/"])
}

pub fn git_unstage_file(workspace_root: &Path, repo_relative_path: &str) -> Result<(), String> {
    // `git reset -q -- <path>` (what VS Code's `git.unstage` falls back to) also works before the first commit,
    // unlike `git restore --staged`, which needs HEAD.
    run_git(workspace_root, &["reset", "-q", "--", &top_pathspec(repo_relative_path)])
}

pub fn git_unstage_all(workspace_root: &Path) -> Result<(), String> {
    run_git(workspace_root, &["reset", "-q", "--", ":/"])
}

/// Discards working-tree changes. **Untracked files are deleted from disk**, so callers must confirm first.
pub fn git_discard_file(
    workspace_root: &Path,
    repo_relative_path: &str,
    status: GitFileStatus,
) -> Result<(), String> {
    if status == GitFileStatus::Untracked {
        let top = repo_toplevel(workspace_root).ok_or("Not a git repository")?;
        let full = top.join(repo_relative_path);
        return fs::remove_file(full).map_err(|e| e.to_string());
    }
    run_git(workspace_root, &["checkout", "--", &top_pathspec(repo_relative_path)])
}

pub fn git_commit(workspace_root: &Path, message: &str) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("Commit message cannot be empty".to_string());
    }
    let out = git_command()
        .args(["commit", "-m", msg])
        .current_dir(workspace_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("Committed")
            .to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Retrieves the `HEAD` version of `file_path` (`git show HEAD:./<rel>`), used by Quick Diff & Diff Editor.
pub fn git_show_head_file(workspace_root: &Path, file_path: &Path) -> Option<String> {
    git_show_ref_file(workspace_root, file_path, "HEAD")
}

/// Retrieves raw bytes of the `HEAD` version of `file_path` (used by Git Image Diff).
pub fn git_show_head_bytes(workspace_root: &Path, file_path: &Path) -> Option<Vec<u8>> {
    git_show_ref_bytes(workspace_root, file_path, "HEAD")
}

/// Retrieves the staged/index version of `file_path` (`git show :./<rel>`), used by the Diff Editor.
pub fn git_show_index_file(workspace_root: &Path, file_path: &Path) -> Option<String> {
    git_show_ref_file(workspace_root, file_path, "")
}

/// Retrieves raw bytes of the staged/index version of `file_path` (used by Git Image Diff).
pub fn git_show_index_bytes(workspace_root: &Path, file_path: &Path) -> Option<Vec<u8>> {
    git_show_ref_bytes(workspace_root, file_path, "")
}

/// Retrieves a file's contents at an arbitrary commit SHA or ref (`git show <git_ref>:<repo_rel>`).
pub fn git_show_commit_file(workspace_root: &Path, repo_relative_path: &str, git_ref: &str) -> Option<String> {
    let top = repo_toplevel(workspace_root).unwrap_or_else(|| workspace_root.to_path_buf());
    let spec = format!("{git_ref}:{repo_relative_path}");
    git_output(&top, &["show", &spec])
}

/// Lists all local and remote-tracking branches (`git branch -a`).
pub fn git_list_branches(workspace_root: &Path) -> Vec<GitBranch> {
    let Some(raw) = git_output(
        workspace_root,
        &[
            "branch",
            "-a",
            "--format=%(HEAD)\t%(refname)\t%(refname:short)\t%(upstream:short)\t%(objectname:short)",
        ],
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut parts = line.split('\t');
        let head = parts.next().unwrap_or("");
        let full_ref = parts.next().unwrap_or("");
        let name = parts.next().unwrap_or("").trim();
        let upstream = parts.next().unwrap_or("").trim().to_string();
        let commit_short = parts.next().unwrap_or("").trim().to_string();
        if name.is_empty() || name.ends_with("/HEAD") || full_ref.ends_with("/HEAD") {
            continue;
        }
        out.push(GitBranch {
            name: name.to_string(),
            is_current: head.trim() == "*",
            is_remote: full_ref.starts_with("refs/remotes/"),
            upstream,
            commit_short,
        });
    }
    out.sort_by(|a, b| b.is_current.cmp(&a.is_current).then_with(|| a.is_remote.cmp(&b.is_remote)).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Switches to `branch` (tracking a remote branch when `is_remote` is true).
pub fn git_checkout_branch(workspace_root: &Path, branch: &str, is_remote: bool) -> Result<String, String> {
    let args: Vec<&str> = if is_remote {
        vec!["checkout", "--track", branch]
    } else {
        vec!["checkout", branch]
    };
    run_git(workspace_root, &args)?;
    Ok(format!("Switched to branch '{branch}'"))
}

/// Creates and switches to a new branch (`git checkout -b <branch>`).
pub fn git_create_branch(workspace_root: &Path, branch: &str) -> Result<String, String> {
    let name = branch.trim();
    if name.is_empty() {
        return Err("Branch name cannot be empty".into());
    }
    run_git(workspace_root, &["checkout", "-b", name])?;
    Ok(format!("Created and switched to branch '{name}'"))
}

pub fn git_fetch(workspace_root: &Path) -> Result<String, String> {
    run_git(workspace_root, &["fetch", "--prune"])?;
    Ok("Fetched from remote".into())
}

pub fn git_pull(workspace_root: &Path) -> Result<String, String> {
    let out = git_command()
        .args(["pull"])
        .current_dir(workspace_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        let summary = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("Pulled changes").trim().to_string();
        Ok(if summary.is_empty() { "Pulled changes".into() } else { summary })
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn git_push(workspace_root: &Path) -> Result<String, String> {
    let out = git_command()
        .args(["push"])
        .current_dir(workspace_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok("Pushed commits to remote".into())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn git_sync(workspace_root: &Path) -> Result<String, String> {
    git_pull(workspace_root)?;
    git_push(workspace_root)?;
    Ok("Synchronized with remote".into())
}

/// Amends the previous commit (reusing its message when `message` is empty or `None`).
pub fn git_commit_amend(workspace_root: &Path, message: Option<&str>) -> Result<String, String> {
    let msg = message.map(str::trim).filter(|m| !m.is_empty());
    let mut cmd = git_command();
    cmd.current_dir(workspace_root).args(["commit", "--amend"]);
    if let Some(m) = msg {
        cmd.args(["-m", m]);
    } else {
        cmd.arg("--no-edit");
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("Amended commit")
            .to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn git_stash_list(workspace_root: &Path) -> Vec<GitStashEntry> {
    let Some(raw) = git_output(workspace_root, &["stash", "list", "--format=%gd\t%s"]) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let (reference, message) = line.split_once('\t')?;
            Some(GitStashEntry {
                reference: reference.trim().to_string(),
                message: message.trim().to_string(),
            })
        })
        .collect()
}

pub fn git_stash_push(workspace_root: &Path, message: Option<&str>) -> Result<String, String> {
    let mut args = vec!["stash", "push", "-u"];
    if let Some(m) = message.map(str::trim).filter(|m| !m.is_empty()) {
        args.push("-m");
        args.push(m);
    }
    let out = git_command()
        .args(&args)
        .current_dir(workspace_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        let s = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("Stashed changes").trim().to_string();
        Ok(if s.is_empty() { "Stashed changes".into() } else { s })
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn git_stash_pop(workspace_root: &Path, stash_ref: Option<&str>) -> Result<String, String> {
    let mut args = vec!["stash", "pop"];
    if let Some(r) = stash_ref.filter(|r| !r.is_empty()) {
        args.push(r);
    }
    run_git(workspace_root, &args)?;
    Ok(match stash_ref {
        Some(r) => format!("Applied and dropped {r}"),
        None => "Popped latest stash".into(),
    })
}

/// Runs `git blame --line-porcelain` on `file_path` and returns a `Vec<GitBlameLine>` indexed by 0-based line.
pub fn git_blame_file(workspace_root: &Path, file_path: &Path) -> Vec<GitBlameLine> {
    let Some(top) = repo_toplevel(workspace_root) else {
        return Vec::new();
    };
    let Ok(rel) = file_path.strip_prefix(&top) else {
        return Vec::new();
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let Some(raw) = git_output(&top, &["blame", "--line-porcelain", "--", &rel_str]) else {
        return Vec::new();
    };
    parse_blame_porcelain(&raw)
}

/// Parses `git blame --line-porcelain` output into one [`GitBlameLine`] per line.
pub fn parse_blame_porcelain(raw: &str) -> Vec<GitBlameLine> {
    let mut out = Vec::new();
    let mut sha = String::new();
    let mut author = String::new();
    let mut timestamp = 0i64;
    let mut summary = String::new();
    for line in raw.lines() {
        if line.starts_with('\t') {
            if !sha.is_empty() {
                let short_sha = sha.chars().take(7).collect();
                out.push(GitBlameLine {
                    sha: std::mem::take(&mut sha),
                    short_sha,
                    author: std::mem::take(&mut author),
                    timestamp,
                    summary: std::mem::take(&mut summary),
                });
                timestamp = 0;
            }
            continue;
        }
        if sha.is_empty() {
            if let Some(hash) = line.split_whitespace().next()
                && hash.len() >= 40
                && hash.chars().all(|c| c.is_ascii_hexdigit())
            {
                sha = hash.to_string();
            }
        } else if let Some(rest) = line.strip_prefix("author ") {
            author = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("author-time ") {
            timestamp = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("summary ") {
            summary = rest.to_string();
        }
    }
    out
}

/// Formats a Unix epoch timestamp into a concise human-readable relative time (e.g. `"3 days ago"`).
pub fn format_relative_time(unix_secs: i64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    if unix_secs <= 0 {
        return "Uncommitted".into();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(unix_secs);
    let diff = (now - unix_secs).max(0);
    if diff < 60 {
        "just now".into()
    } else if diff < 3_600 {
        let m = diff / 60;
        if m == 1 { "1 minute ago".into() } else { format!("{m} minutes ago") }
    } else if diff < 86_400 {
        let h = diff / 3_600;
        if h == 1 { "1 hour ago".into() } else { format!("{h} hours ago") }
    } else if diff < 30 * 86_400 {
        let d = diff / 86_400;
        if d == 1 { "yesterday".into() } else { format!("{d} days ago") }
    } else if diff < 365 * 86_400 {
        let mo = diff / (30 * 86_400);
        if mo == 1 { "1 month ago".into() } else { format!("{mo} months ago") }
    } else {
        let y = diff / (365 * 86_400);
        if y == 1 { "1 year ago".into() } else { format!("{y} years ago") }
    }
}

/// Lists recent commits touching `file_path` (`git log -n <limit> --follow`).
pub fn git_file_history(workspace_root: &Path, file_path: &Path, limit: usize) -> Vec<GitCommitLog> {
    let Some(top) = repo_toplevel(workspace_root) else {
        return Vec::new();
    };
    let Ok(rel) = file_path.strip_prefix(&top) else {
        return Vec::new();
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let limit_arg = format!("-n{}", limit.max(1));
    let Some(raw) = git_output(
        &top,
        &["log", &limit_arg, "--format=%H\t%h\t%an\t%ar\t%at\t%s", "--", &rel_str],
    ) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(6, '\t');
            Some(GitCommitLog {
                sha: parts.next()?.to_string(),
                short_sha: parts.next()?.to_string(),
                author: parts.next()?.to_string(),
                relative_date: parts.next()?.to_string(),
                timestamp_ms: parts.next()?.parse::<u64>().unwrap_or(0).saturating_mul(1000),
                summary: parts.next()?.to_string(),
            })
        })
        .collect()
}

fn git_show_ref_bytes(workspace_root: &Path, file_path: &Path, git_ref: &str) -> Option<Vec<u8>> {
    let rel = file_path
        .strip_prefix(workspace_root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    // `<ref>:./path` is resolved relative to cwd, so it also works when the workspace is a repo subfolder.
    let spec = format!("{git_ref}:./{rel}");
    let out = git_command()
        .args(["show", &spec])
        .current_dir(workspace_root)
        .output()
        .ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

fn git_show_ref_file(workspace_root: &Path, file_path: &Path, git_ref: &str) -> Option<String> {
    git_show_ref_bytes(workspace_root, file_path, git_ref)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// Stages a unified diff patch into the git index (`git apply --cached --unidiff-zero -`).
pub fn git_apply_patch_cached(workspace_root: &Path, patch: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::Stdio;
    let top = repo_toplevel(workspace_root).unwrap_or_else(|| workspace_root.to_path_buf());
    let mut child = git_command()
        .args(["apply", "--cached", "--unidiff-zero", "-"])
        .current_dir(&top)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(patch.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Computes per-line Quick Diff gutter markers (`Added`, `Modified`, `DeletedBelow`) by diffing
/// `head_text` against `current_text` (port of `DirtyDiffModel` / `getChangeType` in
/// `reference/vscode/src/vs/workbench/contrib/scm/browser/dirtydiffDecorator.ts`).
///
/// Uses a real Myers line diff (`similar`), so moved/duplicated lines and large hunks are classified
/// correctly: a change with only new lines is `Added`, only old lines is `DeletedBelow`, both is `Modified`.
pub fn compute_gutter_diff_markers(
    head_text: &str,
    current_text: &str,
) -> HashMap<usize, GutterDiffKind> {
    let old_lines: Vec<&str> = head_text.lines().collect();
    let new_lines: Vec<&str> = current_text.lines().collect();
    let mut markers = HashMap::new();

    if old_lines == new_lines {
        return markers;
    }

    let ops = similar::capture_diff_slices(similar::Algorithm::Myers, &old_lines, &new_lines);
    for op in ops {
        match op {
            similar::DiffOp::Equal { .. } => {}
            similar::DiffOp::Insert { new_index, new_len, .. } => {
                for line in new_index..new_index + new_len {
                    markers.insert(line, GutterDiffKind::Added);
                }
            }
            similar::DiffOp::Delete { new_index, .. } => {
                // VS Code draws the deletion triangle on the line above the removed block.
                markers
                    .entry(new_index.saturating_sub(1))
                    .or_insert(GutterDiffKind::DeletedBelow);
            }
            similar::DiffOp::Replace { new_index, new_len, .. } => {
                for line in new_index..new_index + new_len {
                    markers.insert(line, GutterDiffKind::Modified);
                }
            }
        }
    }

    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_git_status_z_matches_vscode_git_status_parser() {
        let raw = "M  crates/sabicode/src/main.rs\0 M README.md\0?? map.md\0R  new_name.rs\0old_name.rs\0";
        let parsed = parse_git_status_z(raw);
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].x, 'M');
        assert_eq!(parsed[0].y, ' ');
        assert_eq!(parsed[0].path, "crates/sabicode/src/main.rs");

        assert_eq!(parsed[1].x, ' ');
        assert_eq!(parsed[1].y, 'M');
        assert_eq!(parsed[1].path, "README.md");

        assert_eq!(parsed[2].x, '?');
        assert_eq!(parsed[2].y, '?');
        assert_eq!(parsed[2].path, "map.md");

        assert_eq!(parsed[3].x, 'R');
        assert_eq!(parsed[3].rename.as_deref(), Some("new_name.rs"));
        assert_eq!(parsed[3].path, "old_name.rs");
    }

    #[test]
    fn test_compute_gutter_diff_markers() {
        let head = "line 1\nline 2\nline 3\n";
        let current = "line 1\nline 2 modified\nline 2.5 added\nline 3\n";
        let markers = compute_gutter_diff_markers(head, current);
        assert_eq!(markers.get(&0), None);
        assert_eq!(markers.get(&1), Some(&GutterDiffKind::Modified));
        assert!(matches!(
            markers.get(&2),
            Some(&GutterDiffKind::Added) | Some(&GutterDiffKind::Modified)
        ));
        assert_eq!(markers.get(&3), None);

        // A pure insertion far from any anchor (> the old 24-line window) is still `Added`, not `Modified`.
        let head: String = (0..100).map(|i| format!("l{i}\n")).collect();
        let mut current = String::new();
        for i in 0..100 {
            current.push_str(&format!("l{i}\n"));
            if i == 10 {
                for k in 0..40 {
                    current.push_str(&format!("new{k}\n"));
                }
            }
        }
        let markers = compute_gutter_diff_markers(&head, &current);
        assert_eq!(markers.len(), 40);
        assert!(markers.values().all(|k| *k == GutterDiffKind::Added));

        // Pure deletion -> marker on the line above.
        let markers = compute_gutter_diff_markers("a\nb\nc\n", "a\nc\n");
        assert_eq!(markers.get(&0), Some(&GutterDiffKind::DeletedBelow));
        assert_eq!(markers.len(), 1);
    }

    #[test]
    fn test_subfolder_workspace_stage_unstage_and_rename() {
        let repo = std::env::temp_dir().join(format!("sabicode_git_it_{}", std::process::id()));
        let _ = fs::remove_dir_all(&repo);
        fs::create_dir_all(repo.join("sub")).unwrap();
        let git = |args: &[&str]| run_git(&repo, args).unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        git(&["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("root.txt"), "r\n").unwrap();
        fs::write(repo.join("sub/old.txt"), "o\n").unwrap();

        // Workspace opened at the subfolder; nothing committed yet (unborn branch).
        let ws = repo.join("sub");
        let st = query_repository_state(&ws);
        assert!(st.is_git_repo, "unborn branch must still be detected as a repo");
        assert_eq!(st.working_tree_changes.len(), 2);
        let root_item = st
            .working_tree_changes
            .iter()
            .find(|i| i.file_name == "root.txt")
            .unwrap();
        assert_eq!(root_item.relative_path, "root.txt");
        assert!(root_item.path.exists(), "paths are resolved against the repo root");

        git_stage_file(&ws, "root.txt").unwrap();
        git_stage_file(&ws, "sub/old.txt").unwrap();
        assert_eq!(query_repository_state(&ws).staged_changes.len(), 2);
        git_unstage_file(&ws, "root.txt").unwrap();
        assert_eq!(query_repository_state(&ws).staged_changes.len(), 1);
        git_stage_all(&ws).unwrap();
        git_commit(&ws, "init").unwrap();

        git(&["mv", "sub/old.txt", "sub/new.txt"]);
        let st = query_repository_state(&ws);
        let renamed = &st.staged_changes[0];
        assert_eq!(renamed.status, GitFileStatus::IndexRenamed);
        assert_eq!(renamed.relative_path, "sub/new.txt", "renames show the new path");

        let _ = fs::remove_dir_all(&repo);
    }

    #[test]
    fn test_merge_conflicts_are_not_duplicated_in_staged() {
        assert!(is_merge_conflict('U', 'U'));
        assert!(is_merge_conflict('A', 'A'));
        assert!(!is_merge_conflict('M', 'M'));
        assert_eq!(top_pathspec("a b/[x].rs"), ":(top,literal)a b/[x].rs");
    }

    #[test]
    fn test_branches_stash_amend_blame_and_history() {
        let repo = std::env::temp_dir().join(format!("sabicode_git_workflow_{}", std::process::id()));
        let _ = fs::remove_dir_all(&repo);
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| run_git(&repo, args).unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.email", "dev@example.com"]);
        git(&["config", "user.name", "SabiDev"]);
        git(&["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("a.rs"), "fn main() {}\n").unwrap();
        git_stage_all(&repo).unwrap();
        git_commit(&repo, "initial").unwrap();

        // Amend commit message
        git_commit_amend(&repo, Some("initial amended")).unwrap();
        let hist = git_file_history(&repo, &repo.join("a.rs"), 10);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].summary, "initial amended");

        // Blame line 0
        let blame = git_blame_file(&repo, &repo.join("a.rs"));
        assert_eq!(blame.len(), 1);
        assert_eq!(blame[0].author, "SabiDev");
        assert_eq!(blame[0].summary, "initial amended");

        // Create and switch branch
        git_create_branch(&repo, "feature/test").unwrap();
        let branches = git_list_branches(&repo);
        assert!(branches.iter().any(|b| b.name == "feature/test" && b.is_current));

        // Stash push & pop
        fs::write(repo.join("a.rs"), "fn main() { println!(\"hi\"); }\n").unwrap();
        git_stash_push(&repo, Some("wip")).unwrap();
        assert_eq!(git_stash_list(&repo).len(), 1);
        assert_eq!(fs::read_to_string(repo.join("a.rs")).unwrap().trim(), "fn main() {}");
        git_stash_pop(&repo, Some("stash@{0}")).unwrap();
        assert!(fs::read_to_string(repo.join("a.rs")).unwrap().contains("println!"));

        let _ = fs::remove_dir_all(&repo);
    }
}
