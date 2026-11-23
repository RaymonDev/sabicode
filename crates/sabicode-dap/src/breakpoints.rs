//! Source breakpoints (`reference/vscode/src/vs/workbench/contrib/debug/common/debugModel.ts` `Breakpoint`),
//! persisted per workspace like VS Code's `debug.breakpoint` storage key.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Breakpoint {
    /// 1-based line.
    pub line: usize,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    /// Set by the adapter (`setBreakpoints` response); not persisted.
    #[serde(skip)]
    pub verified: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BreakpointStore {
    files: BTreeMap<PathBuf, Vec<Breakpoint>>,
}

impl BreakpointStore {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string_pretty(self).unwrap_or_default());
    }

    /// `F9` / gutter click: adds or removes the breakpoint on `line` (1-based). Returns true if added.
    pub fn toggle(&mut self, file: &Path, line: usize) -> bool {
        let list = self.files.entry(file.to_path_buf()).or_default();
        if let Some(i) = list.iter().position(|b| b.line == line) {
            list.remove(i);
            if list.is_empty() {
                self.files.remove(file);
            }
            false
        } else {
            list.push(Breakpoint { line, enabled: true, condition: None, log_message: None, verified: false });
            list.sort_by_key(|b| b.line);
            true
        }
    }

    pub fn set_enabled(&mut self, file: &Path, line: usize, enabled: bool) {
        if let Some(b) = self.files.get_mut(file).and_then(|l| l.iter_mut().find(|b| b.line == line)) {
            b.enabled = enabled;
        }
    }

    pub fn set_all_enabled(&mut self, enabled: bool) {
        self.files.values_mut().flatten().for_each(|b| b.enabled = enabled);
    }

    pub fn remove_all(&mut self) {
        self.files.clear();
    }

    pub fn for_file(&self, file: &Path) -> &[Breakpoint] {
        self.files.get(file).map_or(&[], Vec::as_slice)
    }

    pub fn files(&self) -> impl Iterator<Item = (&PathBuf, &Vec<Breakpoint>)> {
        self.files.iter()
    }

    pub fn set_verified(&mut self, file: &Path, verified: &[usize]) {
        if let Some(list) = self.files.get_mut(file) {
            for b in list {
                b.verified = verified.contains(&b.line);
            }
        }
    }

    /// Keeps breakpoints on their lines when lines are inserted (`delta` > 0) or removed above them.
    pub fn shift_lines(&mut self, file: &Path, from_line: usize, delta: isize) {
        if let Some(list) = self.files.get_mut(file) {
            for b in list.iter_mut().filter(|b| b.line > from_line) {
                b.line = (b.line as isize + delta).max(1) as usize;
            }
            list.dedup_by_key(|b| b.line);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_toggle_persist_shift() {
        let f = Path::new("/w/a.py");
        let mut s = BreakpointStore::default();
        assert!(s.toggle(f, 3));
        assert!(s.toggle(f, 1));
        assert_eq!(s.for_file(f).iter().map(|b| b.line).collect::<Vec<_>>(), [1, 3]);
        assert!(!s.toggle(f, 1));
        s.set_all_enabled(false);
        assert!(!s.for_file(f)[0].enabled);
        s.set_all_enabled(true);
        s.shift_lines(f, 2, 2);
        assert_eq!(s.for_file(f)[0].line, 5);
        let dir = std::env::temp_dir().join(format!("sabicode_bp_{}", std::process::id()));
        let file = dir.join("breakpoints.json");
        s.save(&file);
        assert_eq!(BreakpointStore::load(&file), s);
        let _ = std::fs::remove_dir_all(dir);
    }
}
