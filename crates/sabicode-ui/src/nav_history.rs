//! Go Back / Go Forward / Last Edit Location, ported from `EditorNavigationStack` in
//! `reference/vscode/src/vs/workbench/services/history/browser/historyService.ts`: a jump to another file, or
//! ten or more lines away, adds a location; smaller moves update the current one.

use std::path::{Path, PathBuf};

use crate::{InputFocus, SabiWorkbench};

/// `TextEditorPaneSelection.TEXT_EDITOR_SELECTION_THRESHOLD`.
const THRESHOLD_LINES: usize = 10;
/// `EditorNavigationStack.MAX_STACK_SIZE`.
const MAX_STACK_SIZE: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
}

#[derive(Default)]
pub struct NavHistory {
    stack: Vec<Location>,
    index: usize,
    last_edit: Option<Location>,
    /// Editor and buffer version last seen, to notice edits.
    seen: Option<(u64, u64)>,
}

impl NavHistory {
    fn is_current(&self, path: &Path, line: usize, column: usize) -> bool {
        self.stack.get(self.index).is_some_and(|l| l.line == line && l.column == column && l.path == path)
    }

    fn record(&mut self, location: Location) {
        if let Some(current) = self.stack.get_mut(self.index)
            && current.path == location.path
            && current.line.abs_diff(location.line) < THRESHOLD_LINES
        {
            *current = location;
            return;
        }
        self.stack.truncate(self.index + 1);
        self.stack.push(location);
        if self.stack.len() > MAX_STACK_SIZE {
            self.stack.remove(0);
        }
        self.index = self.stack.len() - 1;
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.stack.len()
    }

    pub fn has_last_edit(&self) -> bool {
        self.last_edit.is_some()
    }

    /// Moves to the previous / next location, dropping the ones `exists` rejects (deleted files).
    fn go(&mut self, forward: bool, exists: impl Fn(&Path) -> bool) -> Option<Location> {
        loop {
            let next = if forward { self.index + 1 } else { self.index.checked_sub(1)? };
            let location = self.stack.get(next)?.clone();
            if exists(&location.path) {
                self.index = next;
                return Some(location);
            }
            self.stack.remove(next);
            if !forward {
                self.index -= 1;
            }
        }
    }
}

impl SabiWorkbench {
    /// Called every frame: records where the active editor's caret is.
    pub(crate) fn nav_tick(&mut self) {
        let Some(tab) = self.active_tab().filter(|t| t.webview.is_none()) else { return };
        let Some(path) = tab.file_path.as_deref() else { return };
        let position = tab.buffer.char_to_position(tab.primary_cursor().head.min(tab.buffer.len_chars()));
        let (line, column) = (position.line, position.character_utf16);
        let seen = (tab.id, tab.buffer.version());
        let edited = self.nav.seen.is_some_and(|(id, version)| id == seen.0 && version != seen.1);
        if !edited && self.nav.is_current(path, line, column) {
            self.nav.seen = Some(seen);
            return;
        }
        let location = Location { path: path.to_path_buf(), line, column };
        self.nav.seen = Some(seen);
        if edited {
            self.nav.last_edit = Some(location.clone());
        }
        self.nav.record(location);
    }

    pub(crate) fn nav_go(&mut self, forward: bool) {
        if let Some(l) = self.nav.go(forward, Path::is_file) {
            self.open_file_at_location(&l.path, l.line, l.column);
        }
    }

    pub(crate) fn nav_last_edit(&mut self) {
        if let Some(l) = self.nav.last_edit.clone().filter(|l| l.path.is_file()) {
            self.open_file_at_location(&l.path, l.line, l.column);
            self.input_focus = InputFocus::Editor;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &str, line: usize) -> Location {
        Location { path: path.into(), line, column: 0 }
    }

    #[test]
    fn back_and_forward() {
        let mut h = NavHistory::default();
        assert!(!h.can_go_back() && !h.can_go_forward());
        h.record(at("a", 0));
        h.record(at("a", 5)); // close: updates
        h.record(at("a", 100));
        h.record(at("b", 3));
        assert_eq!(h.stack, vec![at("a", 5), at("a", 100), at("b", 3)]);
        let exists = |_: &Path| true;
        assert_eq!(h.go(false, exists), Some(at("a", 100)));
        // Arriving there does not add anything.
        h.record(at("a", 100));
        assert!(h.can_go_back() && h.can_go_forward());
        assert_eq!(h.go(true, exists), Some(at("b", 3)));
        assert_eq!(h.go(true, exists), None);
        h.go(false, exists);
        h.go(false, exists);
        // A new jump drops what was ahead.
        h.record(at("c", 0));
        assert_eq!(h.stack, vec![at("a", 5), at("c", 0)]);
        assert!(!h.can_go_forward());
    }

    #[test]
    fn deleted_files_are_dropped() {
        let mut h = NavHistory::default();
        for p in ["a", "gone", "b"] {
            h.record(at(p, 0));
        }
        let exists = |p: &Path| p != Path::new("gone");
        assert_eq!(h.go(false, exists), Some(at("a", 0)));
        assert_eq!(h.stack, vec![at("a", 0), at("b", 0)]);
        assert_eq!(h.go(true, exists), Some(at("b", 0)));
    }

    #[test]
    fn the_stack_is_capped() {
        let mut h = NavHistory::default();
        for i in 0..80 {
            h.record(at("a", i * 20));
        }
        assert_eq!(h.stack.len(), MAX_STACK_SIZE);
        assert_eq!(h.index, MAX_STACK_SIZE - 1);
        assert_eq!(h.stack[h.index], at("a", 79 * 20));
    }
}
