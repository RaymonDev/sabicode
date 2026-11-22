//! Parsed extension manifests (`package.json`, `package.nls.json`) shared by every contribution reader.
//!
//! Loading extensions reads the same ~80 built-in manifests (plus the installed ones) for grammars, themes,
//! snippets, keybindings, configuration defaults and problem matchers. Each reader goes through
//! [`read_json`], so a file is read and parsed once per pass instead of once per reader. Entries are
//! validated by size and modification time, and [`clear`] drops them once a pass is over so the parsed
//! JSON does not stay in memory.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::SystemTime;

use parking_lot::Mutex;
use serde_json::Value;

type Stamp = (Option<SystemTime>, u64);

static CACHE: LazyLock<Mutex<HashMap<PathBuf, (Stamp, Option<Arc<Value>>)>>> = LazyLock::new(Default::default);

/// The JSONC file at `path`, parsed (`None` if missing or invalid).
pub fn read_json(path: &Path) -> Option<Arc<Value>> {
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    if let Some((s, v)) = CACHE.lock().get(path)
        && *s == stamp
    {
        return v.clone();
    }
    let parsed = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| crate::parse_jsonc::<Value>(&t).ok())
        .map(Arc::new);
    CACHE.lock().insert(path.to_path_buf(), (stamp, parsed.clone()));
    parsed
}

/// `<dir>/package.json`.
pub fn read_manifest(dir: &Path) -> Option<Arc<Value>> {
    read_json(&dir.join("package.json"))
}

/// `<dir>/package.nls.json` (the English strings `%key%` placeholders resolve to).
pub fn read_nls(dir: &Path) -> Option<Arc<Value>> {
    read_json(&dir.join("package.nls.json"))
}

/// Drops every cached file (end of a loading pass).
pub fn clear() {
    CACHE.lock().clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caches_until_the_file_changes() {
        let dir = std::env::temp_dir().join(format!("sabicode_manifest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), "{ // c\n \"name\": \"a\", }").unwrap();
        let a = read_manifest(&dir).unwrap();
        assert_eq!(a["name"], "a");
        assert!(Arc::ptr_eq(&a, &read_manifest(&dir).unwrap()));
        std::fs::write(dir.join("package.json"), "{ \"name\": \"bb\" }").unwrap();
        assert_eq!(read_manifest(&dir).unwrap()["name"], "bb");
        assert!(read_nls(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
