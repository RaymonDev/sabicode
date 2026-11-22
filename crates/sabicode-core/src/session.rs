//! What SabiCode remembers between runs, in the user data folder (VS Code's `IWorkspacesHistory` and
//! the editor part of `IStorageService` workspace state):
//! - `recent.json`: recently opened folders and files (File > Open Recent; the folder SabiCode reopens
//!   when started without arguments).
//! - `sessions/<workspace hash>.json`: the editors that were open in a workspace, with their caret.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_RECENT: usize = 20;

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

/// The editors of one workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub tabs: Vec<SessionTab>,
    /// Index of the active tab in `tabs`.
    #[serde(default)]
    pub active: usize,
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
        let key = workspace.to_string_lossy();
        let key = if cfg!(windows) { key.to_lowercase() } else { key.into_owned() };
        // FNV-1a: stable across Rust versions (unlike `DefaultHasher`), so sessions survive updates.
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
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

/// Writes `value` through a temporary file and a rename, so a crash never leaves half a file.
fn write_json(path: &Path, value: &impl Serialize) {
    let Ok(text) = serde_json::to_string_pretty(value) else { return };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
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
        let s = Session { tabs: vec![SessionTab { path: "a.rs".into(), line: 3, column: 7 }], active: 0 };
        let back: Session = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
