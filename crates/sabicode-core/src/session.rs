//! What SabiCode remembers between runs, in the user data folder (VS Code's `IWorkspacesHistory`,
//! `WorkingCopyBackupService` / `files.hotExit`, and the editor part of `IStorageService`):
//! - `recent.json`: recently opened folders and files (File > Open Recent; the folder SabiCode reopens
//!   when started without arguments).
//! - `sessions/<workspace hash>.json`: open editors in both groups, carets, and layout geometry.
//! - `backups/<workspace hash>/`: Hot Exit dirty & untitled buffer backups (`manifest.json` + `<id>.txt`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

const MAX_RECENT: usize = 20;

/// Hot Exit backups are written from the UI thread (on close) and from short-lived threads (the
/// debounced backup). Every write takes a ticket when its items are collected; writes run one at a
/// time and one older than the last write is dropped, so a late thread never overwrites newer backups.
static HOT_EXIT_TICKETS: AtomicU64 = AtomicU64::new(1);
static HOT_EXIT_LAST_WRITE: Mutex<u64> = Mutex::new(0);

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recent {
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub files: Vec<PathBuf>,
}

impl Recent {
    fn path() -> Option<PathBuf> {
        crate::paths::user_data_dir().map(|d| d.join("recent.json"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(p) = Self::path() {
            write_json(&p, self);
        }
    }

    /// Moves `folder` to the top of the recent folders.
    pub fn add_folder(&mut self, folder: &Path) {
        push_front(&mut self.folders, folder);
    }

    /// Moves `file` to the top of the recent files.
    pub fn add_file(&mut self, file: &Path) {
        push_front(&mut self.files, file);
    }

    /// The most recent folder that still exists.
    pub fn last_folder(&self) -> Option<&Path> {
        self.folders.iter().map(PathBuf::as_path).find(|p| p.is_dir())
    }
}

fn push_front(list: &mut Vec<PathBuf>, path: &Path) {
    list.retain(|p| !same_path(p, path));
    list.insert(0, path.to_path_buf());
    list.truncate(MAX_RECENT);
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

fn workspace_hash(workspace: &Path) -> u64 {
    let key = workspace.to_string_lossy();
    let key = if cfg!(windows) { key.to_lowercase() } else { key.into_owned() };
    // FNV-1a: stable across Rust versions (unlike `DefaultHasher`), so sessions survive updates.
    key.bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// The editors and layout geometry of one workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub tabs: Vec<SessionTab>,
    /// Index of the active tab in `tabs`.
    #[serde(default)]
    pub active: usize,
    /// Tabs open in the split (second) editor group.
    #[serde(default)]
    pub split_tabs: Vec<SessionTab>,
    #[serde(default)]
    pub active_split: usize,
    #[serde(default)]
    pub split_open: bool,
    #[serde(default)]
    pub focused_group: usize,
    /// Saved layout geometry (pixels / permille).
    #[serde(default)]
    pub sidebar_width: Option<u32>,
    #[serde(default)]
    pub panel_height: Option<u32>,
    #[serde(default)]
    pub split_ratio_pct: Option<u16>,
    /// Editor groups after the second one (group 2, 3, ...), with more than two groups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_groups: Vec<SessionGroup>,
    /// The editor grid (`editorGroupsService` serialized grid) with more than two groups or a non-default
    /// two-group layout; without it two groups sit side by side at `split_ratio_pct`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<SessionGridNode>,
}

/// The editors of one editor group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGroup {
    #[serde(default)]
    pub tabs: Vec<SessionTab>,
    #[serde(default)]
    pub active: usize,
}

/// A node of the saved editor grid: a group, or a row (`vertical: false`) / column of nodes with sizes in
/// permille.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionGridNode {
    Group(usize),
    Branch { vertical: bool, children: Vec<(SessionGridNode, u16)> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTab {
    pub path: PathBuf,
    /// Caret position (0-based).
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub column: usize,
}

impl Session {
    fn path(workspace: &Path) -> Option<PathBuf> {
        let hash = workspace_hash(workspace);
        crate::paths::user_data_dir().map(|d| d.join("sessions").join(format!("{hash:016x}.json")))
    }

    pub fn load(workspace: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(Self::path(workspace)?).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, workspace: &Path) {
        if let Some(p) = Self::path(workspace) {
            write_json(&p, self);
        }
    }
}

/// Metadata for a single Hot Exit dirty or untitled editor backup (`files.hotExit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotExitEntry {
    pub backup_id: String,
    pub title: String,
    #[serde(default)]
    pub file_path: Option<PathBuf>,
    #[serde(default)]
    pub group: usize,
    #[serde(default)]
    pub language_id: String,
    #[serde(default)]
    pub line: usize,
    #[serde(default)]
    pub column: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotExitManifest {
    #[serde(default)]
    pub entries: Vec<HotExitEntry>,
}

impl HotExitManifest {
    fn workspace_dir(workspace: &Path) -> Option<PathBuf> {
        let hash = workspace_hash(workspace);
        crate::paths::user_data_dir().map(|d| d.join("backups").join(format!("{hash:016x}")))
    }

    /// The ticket for a write whose items are being collected now (see `HOT_EXIT_TICKETS`).
    pub fn ticket() -> u64 {
        HOT_EXIT_TICKETS.fetch_add(1, Ordering::SeqCst)
    }

    /// Saves all dirty / untitled buffers for `workspace` atomically, pruning stale backups. Does nothing
    /// when a write with a later `ticket` already ran.
    pub fn save_workspace(workspace: &Path, items: &[(HotExitEntry, String)], ticket: u64) {
        let mut last = HOT_EXIT_LAST_WRITE.lock().unwrap_or_else(|e| e.into_inner());
        if ticket <= *last {
            return;
        }
        *last = ticket;
        if let Some(dir) = Self::workspace_dir(workspace) {
            Self::save_to_dir(&dir, items);
        }
    }

    /// Loads any saved Hot Exit backups for `workspace`.
    pub fn load_workspace(workspace: &Path) -> Vec<(HotExitEntry, String)> {
        Self::workspace_dir(workspace)
            .map(|dir| Self::load_from_dir(&dir))
            .unwrap_or_default()
    }

    /// Removes all Hot Exit backup files for `workspace`.
    pub fn clear_workspace(workspace: &Path) {
        Self::save_workspace(workspace, &[], Self::ticket());
    }

    pub fn save_to_dir(dir: &Path, items: &[(HotExitEntry, String)]) {
        if items.is_empty() {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let mut keep_files: HashSet<String> = HashSet::new();
        keep_files.insert("manifest.json".to_string());
        let mut entries = Vec::with_capacity(items.len());
        for (entry, content) in items {
            let filename = format!("{}.txt", entry.backup_id);
            let target = dir.join(&filename);
            write_text_atomic(&target, content);
            keep_files.insert(filename);
            entries.push(entry.clone());
        }
        write_json(&dir.join("manifest.json"), &HotExitManifest { entries });

        // Remove stale `.txt` backups from tabs that were saved or closed.
        if let Ok(rd) = std::fs::read_dir(dir) {
            for entry in rd.flatten() {
                if let Some(name) = entry.file_name().to_str()
                    && !keep_files.contains(name)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    pub fn load_from_dir(dir: &Path) -> Vec<(HotExitEntry, String)> {
        let Ok(raw) = std::fs::read_to_string(dir.join("manifest.json")) else {
            return Vec::new();
        };
        let Ok(manifest) = serde_json::from_str::<HotExitManifest>(&raw) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(manifest.entries.len());
        for entry in manifest.entries {
            let path = dir.join(format!("{}.txt", entry.backup_id));
            if let Ok(text) = std::fs::read_to_string(&path) {
                out.push((entry, text));
            }
        }
        out
    }
}

/// Writes `value` through a temporary file and a rename, so a crash never leaves half a file.
fn write_json(path: &Path, value: &impl Serialize) {
    let Ok(text) = serde_json::to_string_pretty(value) else { return };
    write_text_atomic(path, &text);
}

fn write_text_atomic(path: &Path, text: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_moves_entries_to_the_top_and_caps_the_list() {
        let mut r = Recent::default();
        for i in 0..25 {
            r.add_folder(Path::new(&format!("/p{i}")));
        }
        r.add_folder(Path::new("/p10"));
        assert_eq!(r.folders.len(), MAX_RECENT);
        assert_eq!(r.folders[0], PathBuf::from("/p10"));
        assert_eq!(r.folders.iter().filter(|p| *p == Path::new("/p10")).count(), 1);
    }

    #[test]
    fn session_round_trips_through_json() {
        let s = Session {
            tabs: vec![SessionTab { path: "a.rs".into(), line: 3, column: 7 }],
            active: 0,
            split_tabs: vec![SessionTab { path: "b.rs".into(), line: 10, column: 2 }],
            active_split: 0,
            split_open: true,
            focused_group: 1,
            sidebar_width: Some(300),
            panel_height: Some(220),
            split_ratio_pct: Some(600),
            extra_groups: vec![SessionGroup { tabs: vec![SessionTab { path: "c.rs".into(), line: 0, column: 0 }], active: 0 }],
            grid: Some(SessionGridNode::Branch {
                vertical: false,
                children: vec![
                    (SessionGridNode::Group(0), 500),
                    (
                        SessionGridNode::Branch {
                            vertical: true,
                            children: vec![(SessionGridNode::Group(1), 500), (SessionGridNode::Group(2), 500)],
                        },
                        500,
                    ),
                ],
            }),
        };
        let back: Session = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        // Sessions saved before editor grids still load.
        let old: Session = serde_json::from_str(r#"{"tabs":[],"split_open":true}"#).unwrap();
        assert!(old.extra_groups.is_empty() && old.grid.is_none());
    }

    #[test]
    fn hot_exit_backups_round_trip_and_prune_stale_entries() {
        let dir = std::env::temp_dir().join(format!("sabicode_hot_exit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let items = vec![
            (
                HotExitEntry {
                    backup_id: "b0".into(),
                    title: "main.rs".into(),
                    file_path: Some(PathBuf::from("src/main.rs")),
                    group: 0,
                    language_id: "rust".into(),
                    line: 12,
                    column: 4,
                },
                "fn main() { /* dirty */ }\n".to_string(),
            ),
            (
                HotExitEntry {
                    backup_id: "b1".into(),
                    title: "Untitled-1".into(),
                    file_path: None,
                    group: 1,
                    language_id: "plaintext".into(),
                    line: 0,
                    column: 5,
                },
                "scratch notes".to_string(),
            ),
        ];
        HotExitManifest::save_to_dir(&dir, &items);
        let loaded = HotExitManifest::load_from_dir(&dir);
        assert_eq!(loaded, items);

        // Saving only the first entry prunes b1.txt.
        HotExitManifest::save_to_dir(&dir, &items[..1]);
        assert!(!dir.join("b1.txt").exists());
        assert_eq!(HotExitManifest::load_from_dir(&dir).len(), 1);

        // Saving empty clears the directory completely.
        HotExitManifest::save_to_dir(&dir, &[]);
        assert!(!dir.exists());
    }
}
