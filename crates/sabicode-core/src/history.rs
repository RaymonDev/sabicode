//! Local History service (`workingCopyHistoryService.ts` / `localHistoryTimeline.ts`),
//! storing automatic timestamped snapshots under `<user_data>/History/<hash>/entries.json`
//! on every save and before restore operations.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Configuration knobs matching VS Code's `workbench.localHistory.*` settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalHistoryOptions {
    pub enabled: bool,
    pub max_file_entries: usize,
    pub max_file_size_kb: usize,
    pub merge_window_secs: u64,
}

impl Default for LocalHistoryOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            max_file_entries: 50,
            max_file_size_kb: 256,
            merge_window_secs: 10,
        }
    }
}

/// One saved snapshot entry in `<history_dir>/entries.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHistoryEntry {
    pub id: String,
    pub timestamp_ms: u64,
    pub source: String,
    #[serde(default)]
    pub size_bytes: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HistoryManifest {
    version: u32,
    resource: String,
    entries: Vec<LocalHistoryEntry>,
}

/// Default root directory: `<user_data_dir>/History`.
pub fn default_history_root() -> Option<PathBuf> {
    crate::paths::user_data_dir().map(|d| d.join("History"))
}

/// Current wall-clock timestamp in Unix milliseconds.
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Stable FNV-1a 64-bit hash of the canonicalized/normalized path, used as the per-file directory name.
fn resource_folder_name(file_path: &Path) -> String {
    let norm = file_path.to_string_lossy().replace('\\', "/");
    let key = if cfg!(windows) {
        norm.to_ascii_lowercase()
    } else {
        norm
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn entry_dir(history_root: &Path, file_path: &Path) -> PathBuf {
    history_root.join(resource_folder_name(file_path))
}

fn load_manifest(dir: &Path) -> HistoryManifest {
    let path = dir.join("entries.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(HistoryManifest {
            version: 1,
            resource: String::new(),
            entries: Vec::new(),
        })
}

fn save_manifest(dir: &Path, manifest: &HistoryManifest) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let body = serde_json::to_string_pretty(manifest)
        .map_err(|e| io::Error::other(e.to_string()))?;
    fs::write(dir.join("entries.json"), body)
}

/// Records a snapshot of `content` for `file_path` if enabled, under the size limit, and distinct
/// from the most recent snapshot. Applies `merge_window_secs` and prunes beyond `max_file_entries`.
pub fn record_snapshot(
    history_root: &Path,
    file_path: &Path,
    content: &str,
    source: &str,
    opts: LocalHistoryOptions,
) -> io::Result<Option<LocalHistoryEntry>> {
    record_snapshot_at(history_root, file_path, content, source, opts, now_millis())
}

/// Testable variant accepting an explicit `timestamp_ms`.
pub fn record_snapshot_at(
    history_root: &Path,
    file_path: &Path,
    content: &str,
    source: &str,
    opts: LocalHistoryOptions,
    timestamp_ms: u64,
) -> io::Result<Option<LocalHistoryEntry>> {
    if !opts.enabled || opts.max_file_entries == 0 {
        return Ok(None);
    }
    if content.len() > opts.max_file_size_kb.saturating_mul(1024) {
        return Ok(None);
    }

    let dir = entry_dir(history_root, file_path);
    fs::create_dir_all(&dir)?;
    let mut manifest = load_manifest(&dir);
    manifest.version = 1;
    manifest.resource = file_path.to_string_lossy().into_owned();

    // Skip duplicate consecutive snapshots with identical bytes.
    if let Some(last) = manifest.entries.last()
        && let Ok(prev_content) = fs::read_to_string(dir.join(&last.id))
        && prev_content == content
    {
        return Ok(None);
    }

    // Merge consecutive saves from the same source within `merge_window_secs` (VS Code `mergeWindow`).
    let merge_window_ms = opts.merge_window_secs.saturating_mul(1000);
    if merge_window_ms > 0
        && let Some(last) = manifest.entries.last_mut()
        && last.source == source
        && timestamp_ms.saturating_sub(last.timestamp_ms) <= merge_window_ms
    {
        fs::write(dir.join(&last.id), content)?;
        last.timestamp_ms = timestamp_ms;
        last.size_bytes = content.len();
        let updated = last.clone();
        save_manifest(&dir, &manifest)?;
        return Ok(Some(updated));
    }

    let ext = file_path
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let seq = manifest.entries.len();
    let id = format!("{timestamp_ms:016x}-{seq:04x}{ext}");
    fs::write(dir.join(&id), content)?;

    let entry = LocalHistoryEntry {
        id,
        timestamp_ms,
        source: source.to_string(),
        size_bytes: content.len(),
    };
    manifest.entries.push(entry.clone());

    // Prune oldest entries beyond `max_file_entries`.
    while manifest.entries.len() > opts.max_file_entries {
        let removed = manifest.entries.remove(0);
        let _ = fs::remove_file(dir.join(&removed.id));
    }
    save_manifest(&dir, &manifest)?;
    Ok(Some(entry))
}

/// Lists all saved Local History snapshots for `file_path`, newest first.
pub fn list_entries(history_root: &Path, file_path: &Path) -> Vec<LocalHistoryEntry> {
    let dir = entry_dir(history_root, file_path);
    if !dir.exists() {
        return Vec::new();
    }
    let mut entries = load_manifest(&dir).entries;
    entries.retain(|e| dir.join(&e.id).is_file());
    entries.sort_by_key(|e| std::cmp::Reverse(e.timestamp_ms));
    entries
}

/// Reads the text contents of a specific Local History snapshot.
pub fn read_entry_content(
    history_root: &Path,
    file_path: &Path,
    entry_id: &str,
) -> io::Result<String> {
    let dir = entry_dir(history_root, file_path);
    fs::read_to_string(dir.join(entry_id))
}

/// Deletes a single Local History snapshot and updates `entries.json`.
pub fn delete_entry(
    history_root: &Path,
    file_path: &Path,
    entry_id: &str,
) -> io::Result<bool> {
    let dir = entry_dir(history_root, file_path);
    let mut manifest = load_manifest(&dir);
    let before = manifest.entries.len();
    manifest.entries.retain(|e| e.id != entry_id);
    let _ = fs::remove_file(dir.join(entry_id));
    if manifest.entries.len() != before {
        save_manifest(&dir, &manifest)?;
        Ok(true)
    } else {
        Ok(false)
    }
}

/// Formats a compact human-readable relative time string (`Just now`, `3m ago`, `2h ago`, `Yesterday`, `5d ago`).
pub fn format_relative_time(timestamp_ms: u64, now_ms: u64) -> String {
    let diff_secs = now_ms.saturating_sub(timestamp_ms) / 1000;
    if diff_secs < 45 {
        "Just now".into()
    } else if diff_secs < 3600 {
        let m = (diff_secs / 60).max(1);
        format!("{m}m ago")
    } else if diff_secs < 86_400 {
        let h = diff_secs / 3600;
        format!("{h}h ago")
    } else if diff_secs < 172_800 {
        "Yesterday".into()
    } else if diff_secs < 2_592_000 {
        format!("{}d ago", diff_secs / 86_400)
    } else if diff_secs < 31_536_000 {
        format!("{}mo ago", diff_secs / 2_592_000)
    } else {
        format!("{}y ago", diff_secs / 31_536_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_dedup_merge_window_prune_and_delete() {
        let root = std::env::temp_dir().join(format!("sabicode_history_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let file = root.join("src/main.rs");
        let opts = LocalHistoryOptions {
            enabled: true,
            max_file_entries: 3,
            max_file_size_kb: 64,
            merge_window_secs: 10,
        };

        // 1. Initial save
        let e1 = record_snapshot_at(&root, &file, "fn main() {}", "File Saved", opts, 1_000_000)
            .unwrap()
            .unwrap();
        // 2. Identical content is deduplicated
        assert!(
            record_snapshot_at(&root, &file, "fn main() {}", "File Saved", opts, 1_020_000)
                .unwrap()
                .is_none()
        );
        // 3. Edit within 10s merge window updates previous snapshot in-place
        let e1_merged = record_snapshot_at(&root, &file, "fn main() { 1 }", "File Saved", opts, 1_005_000)
            .unwrap()
            .unwrap();
        assert_eq!(e1_merged.id, e1.id);
        assert_eq!(read_entry_content(&root, &file, &e1.id).unwrap(), "fn main() { 1 }");

        // 4. Subsequent edits outside merge window create new entries and prune oldest beyond max=3
        let e2 = record_snapshot_at(&root, &file, "v2", "File Saved", opts, 1_030_000).unwrap().unwrap();
        let e3 = record_snapshot_at(&root, &file, "v3", "File Saved", opts, 1_060_000).unwrap().unwrap();
        let e4 = record_snapshot_at(&root, &file, "v4", "File Saved", opts, 1_090_000).unwrap().unwrap();

        let listed = list_entries(&root, &file);
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].id, e4.id);
        assert_eq!(listed[1].id, e3.id);
        assert_eq!(listed[2].id, e2.id);

        assert!(delete_entry(&root, &file, &e3.id).unwrap());
        assert_eq!(list_entries(&root, &file).len(), 2);

        assert_eq!(format_relative_time(1_000_000, 1_010_000), "Just now");
        assert_eq!(format_relative_time(1_000_000, 1_180_000), "3m ago");
        assert_eq!(format_relative_time(1_000_000, 1_000_000 + 90_000_000), "Yesterday");

        let _ = fs::remove_dir_all(&root);
    }
}
