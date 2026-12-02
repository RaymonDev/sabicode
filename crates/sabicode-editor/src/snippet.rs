//! Interactive LSP / VS Code snippet session (`reference/vscode/src/vs/editor/contrib/snippet/`):
//! - Parses `$1`, `${1:default}`, `${1|a,b|}`, `$0`, nested placeholders, and mirrored tabstops
//! - Tracks every placeholder's char range through live buffer edits (including multi-cursor edits
//!   for mirrored placeholders like `for (${1:i} = 0; ${1:i} < n; ${1:i}++)`)
//! - Supports `Tab` (next tabstop), `Shift+Tab` (previous tabstop), and `Escape` (exit snippet).

use std::collections::BTreeMap;
use std::ops::Range;

use sabicode_buffer::TextEdit;

use crate::{Cursor, EditorTab, map_offset};

/// One tabstop group in a parsed snippet (e.g. `$1` and all its mirrored placeholders).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetGroup {
    pub index: u32,
    pub ranges: Vec<Range<usize>>,
}

/// Result of parsing a snippet template: expanded plain text + ordered tabstop groups (`1, 2, ..., 0`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSnippet {
    pub text: String,
    pub groups: Vec<SnippetGroup>,
}

/// Active interactive snippet session attached to an [`EditorTab`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SnippetSession {
    pub groups: Vec<SnippetGroup>,
    pub active: usize,
}

impl SnippetSession {
    /// Selects all placeholder ranges of the current active tabstop group as editor cursors.
    pub fn cursors_for_active(&self) -> Vec<Cursor> {
        let Some(group) = self.groups.get(self.active) else {
            return Vec::new();
        };
        group
            .ranges
            .iter()
            .map(|r| Cursor {
                anchor: r.start,
                head: r.end,
            })
            .collect()
    }

    /// Maps every tracked tabstop range through sorted, non-overlapping `edits`.
    /// When an edit occurs *inside* (or replaces) a range `[s..e]`, `s` maps before the edit
    /// and `e` maps after the edit so typing inside a placeholder grows/shrinks it live!
    pub fn map_edits(&mut self, edits: &[TextEdit]) {
        if edits.is_empty() {
            return;
        }
        for group in &mut self.groups {
            for r in &mut group.ranges {
                let new_start = map_start(r.start, edits);
                let new_end = map_offset(r.end, edits).max(new_start);
                *r = new_start..new_end;
            }
        }
    }

    /// Returns true if all current cursors still sit within (or touch) the active tabstop's ranges.
    pub fn cursors_inside_active(&self, cursors: &[Cursor]) -> bool {
        let Some(group) = self.groups.get(self.active) else {
            return false;
        };
        if cursors.is_empty() || group.ranges.is_empty() {
            return false;
        }
        cursors.iter().all(|c| {
            let sel = c.selection_range();
            group.ranges.iter().any(|r| sel.start >= r.start && sel.end <= r.end)
        })
    }

    /// All non-empty placeholder ranges in the active group (for subtle visual highlighting).
    pub fn active_ranges(&self) -> &[Range<usize>] {
        self.groups.get(self.active).map_or(&[], |g| g.ranges.as_slice())
    }
}

/// Like `map_offset`, except an insertion *at* `pos` stays after `pos` (start of range stays anchored
/// when typing at the beginning of a placeholder).
fn map_start(pos: usize, edits: &[TextEdit]) -> usize {
    let mut delta: isize = 0;
    for e in edits {
        let inserted = e.new_text.chars().count() as isize;
        let removed = (e.range.end - e.range.start) as isize;
        if e.range.end < pos || (e.range.end == pos && !e.range.is_empty()) {
            delta += inserted - removed;
        } else if e.range.start < pos {
            return (e.range.start as isize + delta).max(0) as usize;
        } else {
            break;
        }
    }
    (pos as isize + delta).max(0) as usize
}

/// Parses a VS Code / LSP snippet template into expanded text and ordered tabstop groups (`1, 2, ..., 0`).
pub fn parse_snippet(snippet: &str) -> ParsedSnippet {
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = String::new();
    let mut stops: BTreeMap<u32, Vec<Range<usize>>> = BTreeMap::new();
    parse_snippet_inner(&chars, 0, chars.len(), &mut out, &mut stops);

    let mut groups: Vec<SnippetGroup> = Vec::new();
    let zero = stops.remove(&0);
    for (index, ranges) in stops {
        groups.push(SnippetGroup { index, ranges });
    }
    if let Some(ranges) = zero {
        groups.push(SnippetGroup { index: 0, ranges });
    }
    ParsedSnippet { text: out, groups }
}

fn parse_snippet_inner(
    chars: &[char],
    start: usize,
    end: usize,
    out: &mut String,
    stops: &mut BTreeMap<u32, Vec<Range<usize>>>,
) {
    let mut i = start;
    while i < end {
        let c = chars[i];
        if c == '\\' && i + 1 < end && matches!(chars[i + 1], '$' | '}' | '\\') {
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '$' && i + 1 < end {
            if chars[i + 1].is_ascii_digit() {
                let mut j = i + 1;
                while j < end && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let n: u32 = chars[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                let pos = out.chars().count();
                stops.entry(n).or_default().push(pos..pos);
                i = j;
                continue;
            }
            if chars[i + 1] == '{' {
                let mut j = i + 2;
                while j < end && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 2 {
                    let n: u32 = chars[i + 2..j].iter().collect::<String>().parse().unwrap_or(0);
                    let mut depth = 1usize;
                    let mut k = j;
                    while k < end && depth > 0 {
                        if chars[k] == '\\' && k + 1 < end {
                            k += 2;
                            continue;
                        }
                        match chars[k] {
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        if depth > 0 {
                            k += 1;
                        }
                    }
                    let begin_c = out.chars().count();
                    if j < k && chars[j] == ':' {
                        parse_snippet_inner(chars, j + 1, k, out, stops);
                    } else if j < k && chars[j] == '|' {
                        let inner: String = chars[j + 1..k].iter().collect();
                        let choice = inner.trim_end_matches('|').split(',').next().unwrap_or("");
                        out.push_str(choice);
                    }
                    let end_c = out.chars().count();
                    stops.entry(n).or_default().push(begin_c..end_c);
                    i = (k + 1).min(end);
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
}

impl EditorTab {
    /// Returns true if an interactive snippet tabstop session is active on this editor.
    pub fn has_active_snippet(&self) -> bool {
        self.snippet.is_some()
    }

    /// Returns the char ranges of the active snippet tabstop (for subtle highlight rendering).
    pub(crate) fn snippet_highlight_ranges(&self) -> &[Range<usize>] {
        self.snippet.as_ref().map_or(&[], SnippetSession::active_ranges)
    }

    /// Inserts a parsed snippet replacing `replace_start..caret` (plus optional `additional` LSP edits)
    /// and starts an interactive tabstop session if the snippet defines tabstops.
    pub fn insert_snippet(
        &mut self,
        replace_start: usize,
        raw_snippet: &str,
        additional: Vec<TextEdit>,
    ) {
        let parsed = parse_snippet(raw_snippet);
        let head = self.primary_cursor().head.min(self.buffer.len_chars());
        let start = replace_start.min(head);
        let extra: Vec<TextEdit> = additional
            .into_iter()
            .filter(|e| e.range.end <= start || e.range.start >= head)
            .collect();
        let shift_before: isize = extra
            .iter()
            .filter(|e| e.range.end <= start)
            .map(|e| e.new_text.chars().count() as isize - (e.range.end - e.range.start) as isize)
            .sum();
        let mut all = extra;
        all.push(TextEdit {
            range: start..head,
            new_text: parsed.text.clone(),
        });
        let base = (start as isize + shift_before).max(0) as usize;
        let max_after = self.buffer.len_chars() + parsed.text.chars().count();
        self.buffer.apply_edits(all);

        let groups: Vec<SnippetGroup> = parsed
            .groups
            .into_iter()
            .map(|g| SnippetGroup {
                index: g.index,
                ranges: g
                    .ranges
                    .into_iter()
                    .map(|r| (base + r.start).min(max_after)..(base + r.end).min(max_after))
                    .collect(),
            })
            .collect();

        if groups.is_empty() {
            let caret = (base + parsed.text.chars().count()).min(self.buffer.len_chars());
            self.cursors = vec![Cursor::new(caret)];
            self.snippet = None;
        } else if groups.len() == 1 && groups[0].index == 0 {
            // Only a `$0` final stop: place caret there without staying in snippet mode.
            let pos = groups[0].ranges.first().map_or(base, |r| r.start).min(self.buffer.len_chars());
            self.cursors = vec![Cursor::new(pos)];
            self.snippet = None;
        } else {
            let session = SnippetSession { groups, active: 0 };
            self.cursors = session.cursors_for_active();
            self.snippet = Some(session);
        }
        self.clear_desired_columns();
        self.ensure_primary_cursor_visible();
    }

    /// Advances to the next snippet tabstop (`Tab`). Exits snippet mode upon reaching `$0` or the end.
    pub fn snippet_next(&mut self) -> bool {
        let fallback = self.primary_cursor().head;
        let Some(session) = self.snippet.as_mut() else {
            return false;
        };
        if session.active + 1 >= session.groups.len() {
            // Leave caret at end of active placeholder and exit snippet mode.
            let end = session
                .groups
                .last()
                .and_then(|g| g.ranges.first())
                .map_or(fallback, |r| r.end)
                .min(self.buffer.len_chars());
            self.snippet = None;
            self.cursors = vec![Cursor::new(end)];
            self.ensure_primary_cursor_visible();
            return true;
        }
        session.active += 1;
        let cursors = session.cursors_for_active();
        let reached_final = session.groups[session.active].index == 0;
        if reached_final {
            self.snippet = None;
        }
        if !cursors.is_empty() {
            self.cursors = cursors;
        }
        self.break_undo_group();
        self.clear_desired_columns();
        self.ensure_primary_cursor_visible();
        true
    }

    /// Jumps back to the previous snippet tabstop (`Shift+Tab`).
    pub fn snippet_prev(&mut self) -> bool {
        let Some(session) = self.snippet.as_mut() else {
            return false;
        };
        if session.active == 0 {
            return true;
        }
        session.active -= 1;
        let cursors = session.cursors_for_active();
        if !cursors.is_empty() {
            self.cursors = cursors;
        }
        self.break_undo_group();
        self.clear_desired_columns();
        self.ensure_primary_cursor_visible();
        true
    }

    /// Exits snippet mode cleanly (`Escape`), collapsing selection to caret.
    pub fn cancel_snippet(&mut self) -> bool {
        if self.snippet.take().is_some() {
            let head = self.primary_cursor().head;
            self.cursors = vec![Cursor::new(head)];
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::rust_tab;

    #[test]
    fn snippet_tabstops_mirror_placeholders_and_advance_with_tab() {
        let mut tab = rust_tab("");
        tab.insert_snippet(0, "for (${1:i} = 0; ${1:i} < ${2:len}; ${1:i}++) {\n    $0\n}", Vec::new());
        assert_eq!(tab.buffer.text(), "for (i = 0; i < len; i++) {\n    \n}");
        assert!(tab.has_active_snippet());
        // Three mirrored cursors selecting all three `i` occurrences!
        assert_eq!(tab.cursors.len(), 3);

        // Typing "idx" replaces all three mirrored occurrences simultaneously!
        tab.insert_text("idx");
        assert_eq!(tab.buffer.text(), "for (idx = 0; idx < len; idx++) {\n    \n}");
        assert!(tab.has_active_snippet());

        // Tab jumps to $2 (`len`), selecting it!
        assert!(tab.snippet_next());
        assert_eq!(tab.cursors.len(), 1);
        tab.insert_text("items.len()");
        assert_eq!(tab.buffer.text(), "for (idx = 0; idx < items.len(); idx++) {\n    \n}");

        // Shift+Tab jumps back to $1 (`idx`)!
        assert!(tab.snippet_prev());
        assert_eq!(tab.cursors.len(), 3);

        // Tab -> $2 -> Tab -> $0 (exits snippet mode inside braces)
        assert!(tab.snippet_next());
        assert!(tab.snippet_next());
        assert!(!tab.has_active_snippet());
        assert_eq!(tab.cursors.len(), 1);
        tab.insert_text("body();");
        assert_eq!(tab.buffer.text(), "for (idx = 0; idx < items.len(); idx++) {\n    body();\n}");
    }
}
