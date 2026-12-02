//! Git merge conflict parser and resolver, ported from
//! `reference/vscode/extensions/merge-conflict/src/documentTracker.ts` and
//! `reference/vscode/src/vs/workbench/contrib/mergeEditor/`.

use sabicode_buffer::TextEdit;

/// Resolution choice for a single Git merge conflict block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Current,
    Incoming,
    BothCurrentFirst,
    BothIncomingFirst,
}

/// Classification of a document line inside a Git merge conflict (used for inline tinting and overview ticks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictLineKind {
    CurrentHeader,
    CurrentContent,
    BaseHeader,
    BaseContent,
    Splitter,
    IncomingContent,
    IncomingHeader,
}

/// One parsed `<<<<<<< ... [||||||| ...] ======= ... >>>>>>>` conflict block (0-based line indices).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeConflict {
    pub start_line: usize,
    pub base_line: Option<usize>,
    pub splitter_line: usize,
    pub end_line: usize,
    pub current_label: String,
    pub incoming_label: String,
}

impl MergeConflict {
    /// Line range (0-based, exclusive end) containing the Current (HEAD) content lines.
    pub fn current_content_lines(&self) -> std::ops::Range<usize> {
        let end = self.base_line.unwrap_or(self.splitter_line);
        (self.start_line + 1)..end
    }

    /// Optional diff3 Base content lines (`||||||| ... =======`).
    pub fn base_content_lines(&self) -> Option<std::ops::Range<usize>> {
        self.base_line.map(|b| (b + 1)..self.splitter_line)
    }

    /// Line range (0-based, exclusive end) containing the Incoming content lines.
    pub fn incoming_content_lines(&self) -> std::ops::Range<usize> {
        (self.splitter_line + 1)..self.end_line
    }

    pub fn line_kind(&self, line: usize) -> Option<ConflictLineKind> {
        if line < self.start_line || line > self.end_line {
            return None;
        }
        if line == self.start_line {
            return Some(ConflictLineKind::CurrentHeader);
        }
        if line == self.end_line {
            return Some(ConflictLineKind::IncomingHeader);
        }
        if line == self.splitter_line {
            return Some(ConflictLineKind::Splitter);
        }
        if let Some(base) = self.base_line {
            if line == base {
                return Some(ConflictLineKind::BaseHeader);
            }
            if line > base && line < self.splitter_line {
                return Some(ConflictLineKind::BaseContent);
            }
        }
        if line < self.splitter_line {
            Some(ConflictLineKind::CurrentContent)
        } else {
            Some(ConflictLineKind::IncomingContent)
        }
    }
}

/// Scans `text` for Git merge conflict markers (`<<<<<<<`, optional `|||||||`, `=======`, `>>>>>>>`).
pub fn parse_merge_conflicts(text: &str) -> Vec<MergeConflict> {
    let mut conflicts = Vec::new();
    let mut cur_start: Option<(usize, String)> = None;
    let mut cur_base: Option<usize> = None;
    let mut cur_split: Option<usize> = None;

    for (idx, raw) in text.lines().enumerate() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(rest) = line.strip_prefix("<<<<<<<") {
            // Start (or restart) a conflict block.
            cur_start = Some((idx, rest.trim().to_string()));
            cur_base = None;
            cur_split = None;
        } else if cur_start.is_some() && cur_split.is_none() && cur_base.is_none() && line.starts_with("|||||||") {
            cur_base = Some(idx);
        } else if cur_start.is_some() && cur_split.is_none() && line == "=======" {
            cur_split = Some(idx);
        } else if let (Some((start_line, current_label)), Some(splitter_line)) = (cur_start.as_ref(), cur_split)
            && let Some(rest) = line.strip_prefix(">>>>>>>")
        {
            conflicts.push(MergeConflict {
                start_line: *start_line,
                base_line: cur_base,
                splitter_line,
                end_line: idx,
                current_label: current_label.clone(),
                incoming_label: rest.trim().to_string(),
            });
            cur_start = None;
            cur_base = None;
            cur_split = None;
        }
    }
    conflicts
}

/// Returns the conflict line classification for `line_idx`, if it lies inside any conflict.
pub fn conflict_line_kind(conflicts: &[MergeConflict], line_idx: usize) -> Option<ConflictLineKind> {
    let idx = conflicts.partition_point(|c| c.end_line < line_idx);
    conflicts.get(idx).and_then(|c| c.line_kind(line_idx))
}

/// Extracts exact raw line slices (preserving original line endings) for `line_range`.
fn rope_lines_slice(rope: &ropey::Rope, range: std::ops::Range<usize>) -> String {
    if range.start >= range.end || range.start >= rope.len_lines() {
        return String::new();
    }
    let start_char = rope.line_to_char(range.start);
    let end_char = if range.end >= rope.len_lines() {
        rope.len_chars()
    } else {
        rope.line_to_char(range.end)
    };
    rope.slice(start_char..end_char).to_string()
}

/// Builds an undoable [`TextEdit`] that resolves `conflict` in `rope` according to `choice`.
pub fn resolve_conflict_edit(
    rope: &ropey::Rope,
    conflict: &MergeConflict,
    choice: ConflictChoice,
) -> TextEdit {
    let start_char = rope.line_to_char(conflict.start_line.min(rope.len_lines().saturating_sub(1)));
    let end_char = if conflict.end_line + 1 < rope.len_lines() {
        rope.line_to_char(conflict.end_line + 1)
    } else {
        rope.len_chars()
    };

    let current = rope_lines_slice(rope, conflict.current_content_lines());
    let incoming = rope_lines_slice(rope, conflict.incoming_content_lines());
    let mut replacement = match choice {
        ConflictChoice::Current => current,
        ConflictChoice::Incoming => incoming,
        ConflictChoice::BothCurrentFirst => format!("{current}{incoming}"),
        ConflictChoice::BothIncomingFirst => format!("{incoming}{current}"),
    };

    // If the conflict reached EOF without a trailing newline on the `>>>>>>>` line, avoid adding an extra newline.
    let had_trailing_eol = end_char > start_char
        && matches!(rope.char(end_char - 1), '\n' | '\r');
    if !had_trailing_eol {
        if replacement.ends_with("\r\n") {
            replacement.truncate(replacement.len() - 2);
        } else if replacement.ends_with('\n') {
            replacement.pop();
        }
    }

    TextEdit {
        range: start_char..end_char,
        new_text: replacement,
    }
}

/// Resolves every conflict in `text` using the per-conflict `choices` slice (`None` keeps original markers).
pub fn apply_merge_choices(
    text: &str,
    conflicts: &[MergeConflict],
    choices: &[Option<ConflictChoice>],
) -> String {
    if conflicts.is_empty() {
        return text.to_string();
    }
    let rope = ropey::Rope::from_str(text);
    let mut out = String::with_capacity(text.len());
    let mut cursor_char = 0usize;

    for (i, c) in conflicts.iter().enumerate() {
        let Some(choice) = choices.get(i).copied().flatten() else {
            continue;
        };
        let edit = resolve_conflict_edit(&rope, c, choice);
        if edit.range.start >= cursor_char {
            out.push_str(&rope.slice(cursor_char..edit.range.start).to_string());
            out.push_str(&edit.new_text);
            cursor_char = edit.range.end;
        }
    }
    if cursor_char < rope.len_chars() {
        out.push_str(&rope.slice(cursor_char..rope.len_chars()).to_string());
    }
    out
}

/// Extracts the Current-only view and Incoming-only view of `text` for 3-way comparison.
pub fn split_conflict_sides(text: &str, conflicts: &[MergeConflict]) -> (String, String) {
    let cur_choices = vec![Some(ConflictChoice::Current); conflicts.len()];
    let inc_choices = vec![Some(ConflictChoice::Incoming); conflicts.len()];
    (
        apply_merge_choices(text, conflicts, &cur_choices),
        apply_merge_choices(text, conflicts, &inc_choices),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_diff3_conflicts_and_resolves_cleanly() {
        let src = "\
top
<<<<<<< HEAD
let a = 1;
=======
let a = 2;
>>>>>>> feature
mid
<<<<<<< HEAD
let b = \"old\";
||||||| base
let b = \"base\";
=======
let b = \"new\";
>>>>>>> feature
bot
";
        let conflicts = parse_merge_conflicts(src);
        assert_eq!(conflicts.len(), 2);
        assert_eq!(conflicts[0].start_line, 1);
        assert_eq!(conflicts[0].splitter_line, 3);
        assert_eq!(conflicts[0].end_line, 5);
        assert_eq!(conflicts[0].current_label, "HEAD");
        assert_eq!(conflicts[0].incoming_label, "feature");
        assert_eq!(conflicts[0].base_line, None);

        assert_eq!(conflicts[1].start_line, 7);
        assert_eq!(conflicts[1].base_line, Some(9));
        assert_eq!(conflicts[1].splitter_line, 11);
        assert_eq!(conflicts[1].end_line, 13);

        assert_eq!(conflict_line_kind(&conflicts, 1), Some(ConflictLineKind::CurrentHeader));
        assert_eq!(conflict_line_kind(&conflicts, 2), Some(ConflictLineKind::CurrentContent));
        assert_eq!(conflict_line_kind(&conflicts, 3), Some(ConflictLineKind::Splitter));
        assert_eq!(conflict_line_kind(&conflicts, 4), Some(ConflictLineKind::IncomingContent));
        assert_eq!(conflict_line_kind(&conflicts, 5), Some(ConflictLineKind::IncomingHeader));
        assert_eq!(conflict_line_kind(&conflicts, 6), None);
        assert_eq!(conflict_line_kind(&conflicts, 10), Some(ConflictLineKind::BaseContent));

        let resolved = apply_merge_choices(
            src,
            &conflicts,
            &[Some(ConflictChoice::Incoming), Some(ConflictChoice::BothCurrentFirst)],
        );
        assert_eq!(
            resolved,
            "top\nlet a = 2;\nmid\nlet b = \"old\";\nlet b = \"new\";\nbot\n"
        );
    }

    #[test]
    fn resolve_conflict_edit_preserves_crlf_and_eof_without_newline() {
        let src = "a\r\n<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b";
        let conflicts = parse_merge_conflicts(src);
        assert_eq!(conflicts.len(), 1);
        let rope = ropey::Rope::from_str(src);
        let edit = resolve_conflict_edit(&rope, &conflicts[0], ConflictChoice::Current);
        let mut buf = sabicode_buffer::TextBuffer::from_text(src);
        buf.apply_edits(vec![edit]);
        assert_eq!(buf.text(), "a\r\nx");
    }
}
