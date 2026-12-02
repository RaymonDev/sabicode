//! 2-Way Diff Editor Model (`reference/vscode/src/vs/editor/browser/widget/diffEditor/`):
//! - Line-level Myers diff with side-by-side aligned rows and inline unified rows
//! - Intra-line word-level change highlights on modified pairs
//! - Hunk list for Next / Previous Difference navigation (`Alt+F5` / `Shift+Alt+F5`)
//! - Undoable Revert Hunk edit generation & unified diff patch generation for Stage Hunk (`git apply --cached`)

use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;

use sabicode_buffer::{TextBuffer, TextEdit};
use similar::{Algorithm, ChangeTag, DiffOp, TextDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffRowKind {
    Unchanged,
    Modified,
    Added,
    Removed,
}

/// One aligned row in a side-by-side diff view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub orig_line: Option<usize>,
    pub mod_line: Option<usize>,
    pub kind: DiffRowKind,
    /// Char ranges inside `orig_line` that were removed/replaced.
    pub orig_inline: Vec<Range<usize>>,
    /// Char ranges inside `mod_line` that were inserted/replaced.
    pub mod_inline: Vec<Range<usize>>,
    pub hunk_index: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineRowKind {
    Context,
    Removed,
    Added,
}

/// One row in an inline (unified) diff view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineDiffRow {
    pub orig_line: Option<usize>,
    pub mod_line: Option<usize>,
    pub kind: InlineRowKind,
    pub text: String,
    pub inline_changes: Vec<Range<usize>>,
    pub hunk_index: Option<usize>,
}

/// A contiguous changed region between original and modified texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    pub index: usize,
    /// 0-based line range in the original document.
    pub orig_range: Range<usize>,
    /// 0-based line range in the modified document.
    pub mod_range: Range<usize>,
    /// First row index in `DiffModel::rows` (side-by-side).
    pub first_row: usize,
    /// First row index in `DiffModel::inline_rows` (inline).
    pub first_inline_row: usize,
}

/// Computed 2-way diff between `original` and `modified`.
#[derive(Debug, Clone, Default)]
pub struct DiffModel {
    pub orig_lines: Vec<String>,
    pub mod_lines: Vec<String>,
    pub rows: Vec<DiffRow>,
    pub inline_rows: Vec<InlineDiffRow>,
    pub hunks: Vec<DiffHunk>,
}

fn split_lines_stripped(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

/// Computes intra-line char highlight ranges `(orig_ranges, mod_ranges)` for a pair of modified lines.
fn compute_inline_word_diff(old_line: &str, new_line: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let diff = TextDiff::from_words(old_line, new_line);
    let mut orig_ranges = Vec::new();
    let mut mod_ranges = Vec::new();
    let mut orig_col = 0usize;
    let mut mod_col = 0usize;
    for change in diff.iter_all_changes() {
        let len = change.value().chars().count();
        match change.tag() {
            ChangeTag::Equal => {
                orig_col += len;
                mod_col += len;
            }
            ChangeTag::Delete => {
                if len > 0 {
                    orig_ranges.push(orig_col..orig_col + len);
                }
                orig_col += len;
            }
            ChangeTag::Insert => {
                if len > 0 {
                    mod_ranges.push(mod_col..mod_col + len);
                }
                mod_col += len;
            }
        }
    }
    (orig_ranges, mod_ranges)
}

impl DiffModel {
    pub fn compute(original: &str, modified: &str) -> Self {
        let orig_lines = split_lines_stripped(original);
        let mod_lines = split_lines_stripped(modified);
        let orig_refs: Vec<&str> = orig_lines.iter().map(String::as_str).collect();
        let mod_refs: Vec<&str> = mod_lines.iter().map(String::as_str).collect();

        let ops = similar::capture_diff_slices(Algorithm::Myers, &orig_refs, &mod_refs);
        let mut rows = Vec::new();
        let mut inline_rows = Vec::new();
        let mut hunks = Vec::new();

        for op in ops {
            match op {
                DiffOp::Equal { old_index, new_index, len } => {
                    for i in 0..len {
                        let o = old_index + i;
                        let m = new_index + i;
                        rows.push(DiffRow {
                            orig_line: Some(o),
                            mod_line: Some(m),
                            kind: DiffRowKind::Unchanged,
                            orig_inline: Vec::new(),
                            mod_inline: Vec::new(),
                            hunk_index: None,
                        });
                        inline_rows.push(InlineDiffRow {
                            orig_line: Some(o),
                            mod_line: Some(m),
                            kind: InlineRowKind::Context,
                            text: mod_lines[m].clone(),
                            inline_changes: Vec::new(),
                            hunk_index: None,
                        });
                    }
                }
                DiffOp::Delete { old_index, old_len, new_index } => {
                    let h_idx = hunks.len();
                    hunks.push(DiffHunk {
                        index: h_idx,
                        orig_range: old_index..old_index + old_len,
                        mod_range: new_index..new_index,
                        first_row: rows.len(),
                        first_inline_row: inline_rows.len(),
                    });
                    for i in 0..old_len {
                        let o = old_index + i;
                        rows.push(DiffRow {
                            orig_line: Some(o),
                            mod_line: None,
                            kind: DiffRowKind::Removed,
                            orig_inline: Vec::new(),
                            mod_inline: Vec::new(),
                            hunk_index: Some(h_idx),
                        });
                        inline_rows.push(InlineDiffRow {
                            orig_line: Some(o),
                            mod_line: None,
                            kind: InlineRowKind::Removed,
                            text: orig_lines[o].clone(),
                            inline_changes: Vec::new(),
                            hunk_index: Some(h_idx),
                        });
                    }
                }
                DiffOp::Insert { old_index, new_index, new_len } => {
                    let h_idx = hunks.len();
                    hunks.push(DiffHunk {
                        index: h_idx,
                        orig_range: old_index..old_index,
                        mod_range: new_index..new_index + new_len,
                        first_row: rows.len(),
                        first_inline_row: inline_rows.len(),
                    });
                    for i in 0..new_len {
                        let m = new_index + i;
                        rows.push(DiffRow {
                            orig_line: None,
                            mod_line: Some(m),
                            kind: DiffRowKind::Added,
                            orig_inline: Vec::new(),
                            mod_inline: Vec::new(),
                            hunk_index: Some(h_idx),
                        });
                        inline_rows.push(InlineDiffRow {
                            orig_line: None,
                            mod_line: Some(m),
                            kind: InlineRowKind::Added,
                            text: mod_lines[m].clone(),
                            inline_changes: Vec::new(),
                            hunk_index: Some(h_idx),
                        });
                    }
                }
                DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                    let h_idx = hunks.len();
                    hunks.push(DiffHunk {
                        index: h_idx,
                        orig_range: old_index..old_index + old_len,
                        mod_range: new_index..new_index + new_len,
                        first_row: rows.len(),
                        first_inline_row: inline_rows.len(),
                    });
                    let paired = old_len.min(new_len);
                    let mut orig_inlines: Vec<Vec<Range<usize>>> = Vec::with_capacity(old_len);
                    let mut mod_inlines: Vec<Vec<Range<usize>>> = Vec::with_capacity(new_len);
                    for i in 0..paired {
                        let (oi, mi) = compute_inline_word_diff(&orig_lines[old_index + i], &mod_lines[new_index + i]);
                        orig_inlines.push(oi);
                        mod_inlines.push(mi);
                    }
                    orig_inlines.resize(old_len, Vec::new());
                    mod_inlines.resize(new_len, Vec::new());

                    let max_len = old_len.max(new_len);
                    for i in 0..max_len {
                        let o = (i < old_len).then_some(old_index + i);
                        let m = (i < new_len).then_some(new_index + i);
                        let kind = match (o, m) {
                            (Some(_), Some(_)) => DiffRowKind::Modified,
                            (Some(_), None) => DiffRowKind::Removed,
                            (None, Some(_)) => DiffRowKind::Added,
                            (None, None) => DiffRowKind::Unchanged,
                        };
                        rows.push(DiffRow {
                            orig_line: o,
                            mod_line: m,
                            kind,
                            orig_inline: if i < old_len { orig_inlines[i].clone() } else { Vec::new() },
                            mod_inline: if i < new_len { mod_inlines[i].clone() } else { Vec::new() },
                            hunk_index: Some(h_idx),
                        });
                    }
                    for (i, changes) in orig_inlines.iter().enumerate().take(old_len) {
                        let o = old_index + i;
                        inline_rows.push(InlineDiffRow {
                            orig_line: Some(o),
                            mod_line: None,
                            kind: InlineRowKind::Removed,
                            text: orig_lines[o].clone(),
                            inline_changes: changes.clone(),
                            hunk_index: Some(h_idx),
                        });
                    }
                    for (i, changes) in mod_inlines.iter().enumerate().take(new_len) {
                        let m = new_index + i;
                        inline_rows.push(InlineDiffRow {
                            orig_line: None,
                            mod_line: Some(m),
                            kind: InlineRowKind::Added,
                            text: mod_lines[m].clone(),
                            inline_changes: changes.clone(),
                            hunk_index: Some(h_idx),
                        });
                    }
                }
            }
        }

        Self {
            orig_lines,
            mod_lines,
            rows,
            inline_rows,
            hunks,
        }
    }

    /// Computes an undoable `TextEdit` on `modified_buf` that reverts `hunk_idx` back to the original lines.
    pub fn revert_hunk_edit(&self, modified_buf: &TextBuffer, hunk_idx: usize) -> Option<TextEdit> {
        let hunk = self.hunks.get(hunk_idx)?;
        let rope = modified_buf.rope();
        let eol = modified_buf.line_ending().as_str();
        let total_lines = rope.len_lines();

        // Start char offset in modified buffer
        let start_char = if hunk.mod_range.start < total_lines {
            rope.line_to_char(hunk.mod_range.start)
        } else {
            rope.len_chars()
        };
        // End char offset in modified buffer (covering all lines in mod_range including their line breaks)
        let end_char = if hunk.mod_range.end < total_lines {
            rope.line_to_char(hunk.mod_range.end)
        } else {
            rope.len_chars()
        };

        let mut replacement = String::new();
        for (i, line) in self.orig_lines[hunk.orig_range.clone()].iter().enumerate() {
            if i > 0 {
                replacement.push_str(eol);
            }
            replacement.push_str(line);
        }
        // Keep trailing line break when replacing lines strictly before EOF (or inserting into non-empty file).
        if !hunk.orig_range.is_empty() && (end_char < rope.len_chars() || (!hunk.mod_range.is_empty() && rope.slice(start_char..end_char).to_string().ends_with('\n'))) {
            replacement.push_str(eol);
        }
        // Special case: inserting at EOF when modified buffer didn't end with a newline.
        if hunk.mod_range.is_empty() && start_char == rope.len_chars() && start_char > 0 && rope.char(start_char - 1) != '\n' && !replacement.is_empty() {
            replacement.insert_str(0, eol);
        }

        Some(TextEdit {
            range: start_char..end_char,
            new_text: replacement,
        })
    }

    /// Generates a minimal unified diff patch (`git apply --cached --unidiff-zero`) for `hunk_idx`.
    pub fn hunk_unified_patch(&self, repo_rel_path: &str, hunk_idx: usize) -> Option<String> {
        let hunk = self.hunks.get(hunk_idx)?;
        let old_len = hunk.orig_range.len();
        let new_len = hunk.mod_range.len();
        let old_start = if old_len == 0 { hunk.orig_range.start } else { hunk.orig_range.start + 1 };
        let new_start = if new_len == 0 { hunk.mod_range.start } else { hunk.mod_range.start + 1 };

        let mut patch = String::new();
        patch.push_str(&format!("--- a/{repo_rel_path}\n"));
        patch.push_str(&format!("+++ b/{repo_rel_path}\n"));
        patch.push_str(&format!("@@ -{old_start},{old_len} +{new_start},{new_len} @@\n"));
        for l in &self.orig_lines[hunk.orig_range.clone()] {
            patch.push('-');
            patch.push_str(l);
            patch.push('\n');
        }
        for l in &self.mod_lines[hunk.mod_range.clone()] {
            patch.push('+');
            patch.push_str(l);
            patch.push('\n');
        }
        Some(patch)
    }
}

/// View state attached to an `EditorTab` when it is rendered as a 2-way Diff Editor.
#[derive(Clone)]
pub struct DiffViewState {
    pub original_label: String,
    pub modified_label: String,
    pub original_text: String,
    /// Repo-relative path for git Stage Hunk (`None` for Compare with Saved / non-git diffs).
    pub repo_relative_path: Option<String>,
    /// True when viewing staged changes (`HEAD` vs Index), false when editing Working Tree / Saved diff.
    pub modified_readonly: bool,
    /// False = side-by-side 2-pane view; True = unified inline view.
    pub inline_mode: bool,
    pub scroll_row: usize,
    pub active_hunk: usize,
    cache: RefCell<Option<(u64, usize, Arc<DiffModel>)>>,
}

impl DiffViewState {
    pub fn new(
        original_label: impl Into<String>,
        modified_label: impl Into<String>,
        original_text: String,
        repo_relative_path: Option<String>,
        modified_readonly: bool,
    ) -> Self {
        Self {
            original_label: original_label.into(),
            modified_label: modified_label.into(),
            original_text,
            repo_relative_path,
            modified_readonly,
            inline_mode: false,
            scroll_row: 0,
            active_hunk: 0,
            cache: RefCell::new(None),
        }
    }

    /// Cached diff model against `modified_buf` (recomputed only when `modified_buf.version()` or `original_text` changes).
    pub fn model(&self, modified_buf: &TextBuffer) -> Arc<DiffModel> {
        let ver = modified_buf.version();
        let orig_len = self.original_text.len();
        if let Some((v, l, m)) = self.cache.borrow().as_ref()
            && *v == ver
            && *l == orig_len
        {
            return Arc::clone(m);
        }
        let m = Arc::new(DiffModel::compute(&self.original_text, &modified_buf.text()));
        *self.cache.borrow_mut() = Some((ver, orig_len, Arc::clone(&m)));
        m
    }

    pub fn invalidate(&self) {
        *self.cache.borrow_mut() = None;
    }

    /// Creates an independent diff pane view sharing the same base text and flags (for Split Editor).
    pub fn clone_view(&self) -> Self {
        Self {
            original_label: self.original_label.clone(),
            modified_label: self.modified_label.clone(),
            original_text: self.original_text.clone(),
            repo_relative_path: self.repo_relative_path.clone(),
            modified_readonly: self.modified_readonly,
            inline_mode: self.inline_mode,
            scroll_row: self.scroll_row,
            active_hunk: self.active_hunk,
            cache: RefCell::new(self.cache.borrow().clone()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_inline_and_word_diff_align_correctly() {
        let orig = "fn main() {\n    let count = 1;\n    old_call();\n}\n";
        let modi = "fn main() {\n    let total = 1;\n    new_call();\n    extra();\n}\n";
        let model = DiffModel::compute(orig, modi);

        assert_eq!(model.hunks.len(), 1);
        assert_eq!(model.hunks[0].orig_range, 1..3);
        assert_eq!(model.hunks[0].mod_range, 1..4);

        // Row 1 is modified `let count = 1;` -> `let total = 1;` with intra-line word diff on "count"/"total"
        assert_eq!(model.rows[1].kind, DiffRowKind::Modified);
        assert_eq!(model.rows[1].orig_inline, vec![8..13]);
        assert_eq!(model.rows[1].mod_inline, vec![8..13]);

        // Row 3 is added `extra();` with None on the left side
        assert_eq!(model.rows[3].kind, DiffRowKind::Added);
        assert_eq!(model.rows[3].orig_line, None);
        assert_eq!(model.rows[3].mod_line, Some(3));

        // Inline rows show 2 removed followed by 3 added inside the hunk
        let removed = model.inline_rows.iter().filter(|r| r.kind == InlineRowKind::Removed).count();
        let added = model.inline_rows.iter().filter(|r| r.kind == InlineRowKind::Added).count();
        assert_eq!((removed, added), (2, 3));
    }

    #[test]
    fn revert_hunk_restores_original_text_and_patch_formats_cleanly() {
        let orig = "a\nb\nc\nd\n";
        let modi = "a\nB_CHANGED\nc\nd\n";
        let mut buf = TextBuffer::from_text(modi);
        let model = DiffModel::compute(orig, modi);
        assert_eq!(model.hunks.len(), 1);

        let patch = model.hunk_unified_patch("src/demo.rs", 0).unwrap();
        assert!(patch.contains("@@ -2,1 +2,1 @@"));
        assert!(patch.contains("-b\n+B_CHANGED\n"));

        let edit = model.revert_hunk_edit(&buf, 0).unwrap();
        buf.apply_edits(vec![edit]);
        assert_eq!(buf.text(), orig);

        // And because it's a normal TextEdit, undo restores the modified state!
        buf.undo();
        assert_eq!(buf.text(), modi);
    }
}
