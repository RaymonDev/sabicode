//! Headless Editor ViewModel & Controller (`src/vs/editor/browser` & `src/vs/editor/contrib`):
//! - Multi-cursor & selection (`Cursor`, `add_cursor_next_occurrence` / `Ctrl+D`)
//! - Virtualized viewport line rendering (O(visible_lines) highlight slicing, cached fold/diff state)
//! - In-file Find (`Ctrl+F`)
//! - Code folding (`toggle_fold_at_line`), auto-indent, and line comment toggle (`Ctrl+/`)

use sabicode_buffer::{Position, TextBuffer, TextEdit};
use sabicode_fs::{TextEncoding, read_text_file, write_text_file_atomic};
use sabicode_git::{GutterDiffKind, compute_gutter_diff_markers};
use sabicode_syntax::textmate::{CompiledGrammar, GrammarRegistry, LineState};
use sabicode_syntax::{
    HighlightSpan, LanguageInfo, StandardTokenType, SyntaxRegistry, compute_fold_regions, highlight_line,
    spans_from_tokens, standard_token_type_from_scope, token_types_from_tokens,
};
use sabicode_theme::{ResolvedTokenStyle, Rgba, VsCodeTheme};
mod bracket_pairs_tree;
mod brackets;
mod commands;
pub mod diff;
mod editing;
pub mod emmet;
mod find;
pub mod merge;
mod minimap;
pub mod snippet;
pub mod special;
mod wrap;

pub use brackets::StickyLine;
pub use diff::{DiffHunk, DiffModel, DiffRow, DiffRowKind, DiffViewState, InlineDiffRow, InlineRowKind};
pub use editing::CaseTransform;
pub use find::FindOptions;
pub use merge::{
    ConflictChoice, ConflictLineKind, MergeConflict, apply_merge_choices, conflict_line_kind,
    parse_merge_conflicts, resolve_conflict_edit, split_conflict_sides,
};
pub use minimap::{MinimapLayout, MinimapLine, MinimapLines, minimap_layout};
pub use snippet::{ParsedSnippet, SnippetGroup, parse_snippet};
pub use special::{ImageDiffState, ImageViewState, MediaPlayerState, MergeEditorState, SpecialTab};
pub use wrap::{LineBreaks, WrapConfig, WrappingIndent, compute_line_breaks};

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Active caret char index in the rope.
    pub head: usize,
    /// Selection anchor char index (`anchor == head` means no selection).
    pub anchor: usize,
}

impl Cursor {
    pub const fn new(char_idx: usize) -> Self {
        Self {
            head: char_idx,
            anchor: char_idx,
        }
    }

    pub fn selection_range(&self) -> Range<usize> {
        if self.head <= self.anchor {
            self.head..self.anchor
        } else {
            self.anchor..self.head
        }
    }

    pub fn is_empty(&self) -> bool {
        self.head == self.anchor
    }
}

#[derive(Debug, Clone)]
pub struct VisibleLine {
    /// 1-based line number for the gutter.
    pub line_number: usize,
    /// 0-based line index in the buffer.
    pub line_index: usize,
    pub is_active_line: bool,
    pub is_fold_start: bool,
    pub is_folded: bool,
    pub cursor_column: Option<usize>,
    pub gutter_diff: Option<GutterDiffKind>,
    pub spans: Vec<HighlightSpan>,
    /// `spans` split at caret / selection / squiggle boundaries, ready to draw.
    pub segments: Vec<LineSegment>,
    /// A caret sits after the last character of the line.
    pub caret_at_end: bool,
    /// The selection covers this line's line break (drawn as a small block after the text).
    pub eol_selected: bool,
    /// Which row of the line this is when it wraps (`editor.wordWrap`); 0 is the row with the line number.
    pub wrap_row: usize,
    /// Drawn column of the line this row starts at, and the indent (in columns) it is drawn with.
    pub row_start: usize,
    pub row_indent: usize,
    /// The row ends the line: the line break, a caret after the text and ghost text below go with it.
    pub last_row: bool,
    /// Vertical indentation guides `(visual_column, is_active)` drawn on this row (first row only).
    pub indent_guides: Vec<(usize, bool)>,
}

/// `editor.renderWhitespace` modes (ported from VS Code `RenderWhitespace`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RenderWhitespace {
    None,
    Boundary,
    #[default]
    Selection,
    Trailing,
    All,
}

impl RenderWhitespace {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "none" => Self::None,
            "boundary" => Self::Boundary,
            "trailing" => Self::Trailing,
            "all" => Self::All,
            _ => Self::Selection,
        }
    }
}

/// A run of one line with uniform styling and decorations.
#[derive(Debug, Clone, PartialEq)]
pub struct LineSegment {
    pub text: String,
    pub color: Rgba,
    pub italic: bool,
    pub bold: bool,
    pub selected: bool,
    /// Wavy underline color (`editorError.foreground`, ...), for diagnostics.
    pub squiggle: Option<Rgba>,
    /// A caret is drawn at the start of this segment.
    pub caret_before: bool,
    /// Background of a range decoration (document highlights) or of an inlay hint.
    pub background: Option<Rgba>,
    /// Virtual text (an inlay hint): not part of the document, not selectable.
    pub inlay: bool,
    /// Matching bracket pair highlight (`editorBracketMatch.background` / `.border`).
    pub bracket_match: bool,
    /// Find match highlight: `Some(true)` = current active match, `Some(false)` = other match.
    pub find_match: Option<bool>,
    /// Pre-edit IME composition text (drawn with a crisp 1px underline while composing).
    pub ime_marked: bool,
}

/// A background range decoration (document highlights), in LSP coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RangeHighlight {
    pub start: Position,
    pub end: Position,
    pub color: Rgba,
}

/// Virtual text drawn before the character at `position` (inlay hints, `InjectedText` in VS Code).
#[derive(Debug, Clone, PartialEq)]
pub struct InlayText {
    pub position: Position,
    pub text: String,
    pub color: Rgba,
    pub background: Rgba,
}

/// A semantic token style over a single-line range (LSP coordinates); `None` keeps the TextMate value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForegroundOverride {
    pub start: Position,
    pub end: Position,
    pub color: Option<Rgba>,
    pub italic: Option<bool>,
    pub bold: Option<bool>,
}

/// Decorations drawn by [`EditorTab::visible_lines_with`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Decorations<'a> {
    pub squiggles: &'a [Squiggle],
    pub highlights: &'a [RangeHighlight],
    pub inlays: &'a [InlayText],
    /// Semantic tokens (sorted by position).
    pub foregrounds: &'a [ForegroundOverride],
}

/// A diagnostic range to underline, in LSP coordinates (0-based lines, UTF-16 columns).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Squiggle {
    pub start: Position,
    pub end: Position,
    pub color: Rgba,
}

/// Visual column of char column `char_col` in `line` (tabs expand to the next multiple of `tab_size`).
pub fn visual_column(line: &str, char_col: usize, tab_size: usize) -> usize {
    let tab_size = tab_size.max(1);
    line.chars().take(char_col).fold(0, |v, c| if c == '\t' { v + tab_size - v % tab_size } else { v + 1 })
}

/// Like [`char_column_at_visual`] on a line showing inlay hints `(char column, width in cells)`:
/// cells of a hint map to the character it precedes.
pub fn char_column_at_visual_with_inlays(line: &str, vcol: f32, tab_size: usize, inlays: &[(usize, usize)]) -> usize {
    let mut shift = 0.0f32;
    for &(col, width) in inlays {
        let start = visual_column(line, col, tab_size) as f32 + shift;
        if vcol < start {
            break;
        }
        if vcol < start + width as f32 {
            return col;
        }
        shift += width as f32;
    }
    char_column_at_visual(line, vcol - shift, tab_size)
}

/// Char column whose cell contains visual column `vcol` (clicks land on the nearest char boundary).
pub fn char_column_at_visual(line: &str, vcol: f32, tab_size: usize) -> usize {
    let tab_size = tab_size.max(1);
    let mut v = 0usize;
    for (i, c) in line.chars().enumerate() {
        let w = if c == '\t' { tab_size - v % tab_size } else { 1 };
        if vcol < v as f32 + w as f32 / 2.0 {
            return i;
        }
        v += w;
    }
    line.chars().count()
}

/// Line-local char column of a UTF-16 column in `line`.
fn utf16_col_to_char(line: &str, col16: usize) -> usize {
    let mut units = 0;
    for (i, ch) in line.chars().enumerate() {
        if units >= col16 {
            return i;
        }
        units += ch.len_utf16();
    }
    line.chars().count()
}

/// `(buffer version, caret)` and the bracket pair found there.
type BracketMatchEntry = ((u64, usize), Option<(usize, usize)>);

/// A foreground override on a line: char range, color, italic, bold.
pub(crate) type ForegroundRun = (Range<usize>, Option<Rgba>, Option<bool>, Option<bool>);

/// Line-local decorations of one line (all in chars).
#[derive(Default)]
struct LineDecorations {
    carets: Vec<usize>,
    selections: Vec<Range<usize>>,
    squiggles: Vec<(Range<usize>, Rgba)>,
    backgrounds: Vec<(Range<usize>, Rgba)>,
    /// Sorted by column: `(col, text, color, background)`.
    inlays: Vec<(usize, String, Rgba, Rgba)>,
    /// Semantic token styles: `(range, color, italic, bold)`.
    foregrounds: Vec<(Range<usize>, Option<Rgba>, Option<bool>, Option<bool>)>,
    /// Line-local char columns of matching brackets on this line.
    bracket_matches: Vec<usize>,
    /// Line-local char ranges of find matches: `(range, is_current)`.
    find_matches: Vec<(Range<usize>, bool)>,
    /// Line-local char range of active IME pre-edit composition text.
    ime_marked: Option<Range<usize>>,
    /// Line-local char ranges of whitespace characters to visualize (`·` / `→`).
    whitespace_ranges: Vec<Range<usize>>,
    /// Color for visualized whitespace glyphs (`editorWhitespace.foreground`).
    whitespace_color: Option<Rgba>,
}

fn inlay_segment((_, text, color, bg): &(usize, String, Rgba, Rgba)) -> LineSegment {
    LineSegment {
        text: text.clone(),
        color: *color,
        italic: false,
        bold: false,
        selected: false,
        squiggle: None,
        caret_before: false,
        background: Some(*bg),
        inlay: true,
        bracket_match: false,
        find_match: None,
        ime_marked: false,
    }
}

/// Splits highlight spans into drawable segments at every decoration boundary (all in line-local chars).
fn build_segments(spans: &[HighlightSpan], deco: &LineDecorations, tab_size: usize) -> Vec<LineSegment> {
    let LineDecorations {
        carets,
        selections,
        squiggles,
        backgrounds,
        inlays,
        foregrounds,
        bracket_matches,
        find_matches,
        ime_marked,
        whitespace_ranges,
        whitespace_color,
    } = deco;
    let tab_size = tab_size.max(1);
    // Visual column, for expanding tabs to the next tab stop.
    let mut vcol = 0usize;
    let mut cuts: Vec<usize> = carets.to_vec();
    for r in selections {
        cuts.extend([r.start, r.end]);
    }
    for (r, _) in squiggles.iter().chain(backgrounds) {
        cuts.extend([r.start, r.end]);
    }
    cuts.extend(inlays.iter().map(|i| i.0));
    for (r, ..) in foregrounds {
        cuts.extend([r.start, r.end]);
    }
    for &b in bracket_matches {
        cuts.extend([b, b + 1]);
    }
    for (r, _) in find_matches {
        cuts.extend([r.start, r.end]);
    }
    if let Some(r) = ime_marked {
        cuts.extend([r.start, r.end]);
    }
    for r in whitespace_ranges {
        cuts.extend([r.start, r.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut next_inlay = 0;

    let mut out = Vec::with_capacity(spans.len());
    let mut col = 0usize;
    for span in spans {
        let chars: Vec<char> = span.text.chars().collect();
        let (start, end) = (col, col + chars.len());
        let mut piece_start = start;
        let inner = cuts.iter().copied().filter(|&c| c > start && c < end);
        for piece_end in inner.chain(std::iter::once(end)) {
            if piece_end > piece_start {
                let a = piece_start;
                // The caret sits before virtual text at its position (ghost text, inlay hints).
                let mut caret_shown = false;
                while let Some(i) = inlays.get(next_inlay).filter(|i| i.0 <= a) {
                    let mut seg = inlay_segment(i);
                    if i.0 == a && !caret_shown && carets.contains(&a) {
                        seg.caret_before = true;
                        caret_shown = true;
                    }
                    out.push(seg);
                    next_inlay += 1;
                }
                let is_ws = whitespace_ranges.iter().any(|r| r.start <= a && a < r.end);
                let mut text = String::with_capacity(piece_end - a);
                for &ch in &chars[a - start..piece_end - start] {
                    if ch == '\t' {
                        let n = tab_size - vcol % tab_size;
                        if is_ws {
                            text.push('→');
                            text.extend(std::iter::repeat_n(' ', n.saturating_sub(1)));
                        } else {
                            text.extend(std::iter::repeat_n(' ', n));
                        }
                        vcol += n;
                    } else if is_ws && ch == ' ' {
                        text.push('·');
                        vcol += 1;
                    } else {
                        text.push(ch);
                        vcol += 1;
                    }
                }
                let semantic = foregrounds.iter().find(|(r, ..)| r.start <= a && a < r.end);
                out.push(LineSegment {
                    text,
                    color: if is_ws {
                        whitespace_color.unwrap_or(Rgba::new(0x86, 0x86, 0x86, 0x70))
                    } else {
                        semantic.and_then(|s| s.1).unwrap_or(span.color)
                    },
                    italic: semantic.and_then(|s| s.2).unwrap_or(span.italic),
                    bold: semantic.and_then(|s| s.3).unwrap_or(span.bold),
                    selected: selections.iter().any(|r| r.start <= a && a < r.end),
                    squiggle: squiggles.iter().find(|(r, _)| r.start <= a && a < r.end).map(|(_, c)| *c),
                    caret_before: carets.contains(&a) && !caret_shown,
                    background: backgrounds.iter().find(|(r, _)| r.start <= a && a < r.end).map(|(_, c)| *c),
                    inlay: false,
                    bracket_match: bracket_matches.contains(&a),
                    find_match: find_matches.iter().find(|(r, _)| r.start <= a && a < r.end).map(|(_, cur)| *cur),
                    ime_marked: ime_marked.as_ref().is_some_and(|r| r.start <= a && a < r.end),
                });
            }
            piece_start = piece_end;
        }
        col = end;
    }
    let line_end = col;
    for (n, i) in inlays[next_inlay.min(inlays.len())..].iter().enumerate() {
        let mut seg = inlay_segment(i);
        seg.caret_before = n == 0 && i.0 >= line_end && carets.contains(&line_end);
        out.push(seg);
    }
    out
}

/// Computes contiguous char ranges on `raw_line` whose whitespace should be rendered as `·` / `→`.
fn compute_whitespace_ranges(raw_line: &str, mode: RenderWhitespace, selections: &[Range<usize>]) -> Vec<Range<usize>> {
    if mode == RenderWhitespace::None || raw_line.is_empty() || (mode == RenderWhitespace::Selection && selections.is_empty()) {
        return Vec::new();
    }
    let chars: Vec<char> = raw_line.chars().collect();
    let len = chars.len();
    let leading_end = chars.iter().take_while(|c| **c == ' ' || **c == '\t').count();
    let trailing_start = len - chars.iter().rev().take_while(|c| **c == ' ' || **c == '\t').count();

    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut i = 0usize;
    while i < len {
        let ch = chars[i];
        if ch != ' ' && ch != '\t' {
            i += 1;
            continue;
        }
        let show = match mode {
            RenderWhitespace::None => false,
            RenderWhitespace::All => true,
            RenderWhitespace::Trailing => i >= trailing_start,
            RenderWhitespace::Selection => selections.iter().any(|r| r.start <= i && i < r.end),
            RenderWhitespace::Boundary => {
                ch == '\t'
                    || i < leading_end
                    || i >= trailing_start
                    || (i > 0 && (chars[i - 1] == ' ' || chars[i - 1] == '\t'))
                    || (i + 1 < len && (chars[i + 1] == ' ' || chars[i + 1] == '\t'))
            }
        };
        if show {
            if let Some(last) = ranges.last_mut().filter(|r| r.end == i) {
                last.end = i + 1;
            } else {
                ranges.push(i..i + 1);
            }
        }
        i += 1;
    }
    ranges
}

/// Whole-document derived state that is expensive to compute (O(file)), cached per buffer version
/// so rendering a frame only costs O(visible lines).
#[derive(Debug, Clone)]
struct DocumentViewCache {
    buffer_version: u64,
    folds_generation: u64,
    head_key: Option<(usize, usize)>,
    /// fold start line -> fold end line (outermost region starting on that line).
    folds: HashMap<usize, usize>,
    diff_markers: HashMap<usize, GutterDiffKind>,
}

#[derive(Clone)]
struct TokenChangeEntry {
    revision: u64,
    buffer_version: u64,
    lines: Range<usize>,
}

/// `StandardTokenType` runs of one line, as byte ranges.
type TokenTypeRuns = Vec<(Range<usize>, StandardTokenType)>;

/// Incremental TextMate tokenization state for one document (like VS Code's `TextMateTokenizationSupport`
/// and `TokenizationStateStore`): the tokenizer state at the start of every line reached so far, the
/// colored spans, and the `StandardTokenType` runs of every tokenized line. Edits invalidate from the
/// first changed line downwards only.
#[derive(Clone)]
struct TokenizationCache {
    grammar: Arc<CompiledGrammar>,
    buffer_version: u64,
    theme_name: String,
    /// `states[i]` = tokenizer state at the start of line `i`.
    states: Vec<LineState>,
    /// `spans[i]` = colored spans of line `i`, once tokenized.
    spans: Vec<Option<Vec<HighlightSpan>>>,
    /// `token_types[i]` = TextMate `StandardTokenType` byte-range runs for line `i` (before theme merging).
    token_types: Vec<Option<TokenTypeRuns>>,
    /// Monotonic revision bumped whenever a tokenized line gets different `token_types`.
    tokens_revision: u64,
    /// Recent line ranges whose `token_types` changed (for incremental `BracketPairsTree` reparsing).
    token_changes: VecDeque<TokenChangeEntry>,
    style_cache: HashMap<Vec<Arc<str>>, ResolvedTokenStyle>,
    /// Line count of the text at `buffer_version`.
    line_count: usize,
    /// Tokenized lines below the last edit, kept until the tokenizer reaches them again.
    stale: Option<StaleTail>,
}

/// Lines below an edit with the states and tokens they had before it (VS Code's `TokenizationStateStore`
/// keeps them as well): when re-tokenizing reaches line `start + k` with the start state `states[k]`, the
/// rest of the tail is valid again and is taken over in one step, so an edit costs a line, not the rest
/// of the file.
#[derive(Clone)]
struct StaleTail {
    /// First line of the tail in the current text.
    start: usize,
    /// Start state of every tail line, plus the end state of the last one.
    states: Vec<LineState>,
    spans: Vec<Option<Vec<HighlightSpan>>>,
    token_types: Vec<Option<TokenTypeRuns>>,
}

/// Whether the text contains `<<<<<<<` (a conflict start marker), searched chunk by chunk without copying the
/// text: a substring search per chunk, plus the run of `<` that can straddle two chunks.
fn rope_contains_conflict_start(rope: &ropey::Rope) -> bool {
    const MARKER: &str = "<<<<<<<";
    let mut run = 0usize;
    for chunk in rope.chunks() {
        if chunk.contains(MARKER) {
            return true;
        }
        let lead = chunk.bytes().take_while(|&b| b == b'<').count();
        if run + lead >= MARKER.len() {
            return true;
        }
        run = if lead == chunk.len() { run + lead } else { chunk.bytes().rev().take_while(|&b| b == b'<').count() };
    }
    false
}

/// Number of lines at the end of the document that `edits` (applied in order to a text of `old_total` lines)
/// left untouched, or `None` when the edits do not add up to `new_total` lines.
fn unchanged_suffix_lines(old_total: usize, new_total: usize, edits: &[sabicode_buffer::LineColEdit]) -> Option<usize> {
    let mut lines = old_total;
    let mut suffix = old_total;
    for e in edits {
        if e.end_line >= lines || e.start_line > e.end_line {
            return None;
        }
        suffix = suffix.min(lines - 1 - e.end_line);
        lines = lines - (e.end_line - e.start_line) + e.new_lines;
    }
    (lines == new_total).then_some(suffix)
}

impl TokenizationCache {
    const TOKEN_CHANGE_LOG_CAPACITY: usize = 512;

    /// Moves the tokenized lines from `old_start` on out of the cache as the stale tail that starts at
    /// `new_start` in the edited text. When the tokenizer had not reached `old_start`, the previous tail is
    /// shifted instead.
    fn take_tail(&mut self, old_start: usize, new_start: usize) -> Option<StaleTail> {
        let previous = self.stale.take();
        let frontier = self.states.len() - 1;
        if old_start < frontier {
            let states = self.states.split_off(old_start);
            let mut spans = self.spans.split_off(old_start.min(self.spans.len()));
            let mut token_types = self.token_types.split_off(old_start.min(self.token_types.len()));
            let n = states.len() - 1;
            spans.resize(n, None);
            token_types.resize(n, None);
            return Some(StaleTail { start: new_start, states, spans, token_types });
        }
        let mut tail = previous?;
        let skip = old_start.checked_sub(tail.start)?;
        if skip >= tail.spans.len() {
            return None;
        }
        tail.states.drain(..skip);
        tail.spans.drain(..skip);
        tail.token_types.drain(..skip);
        tail.start = new_start;
        Some(tail)
    }

    /// Called once line `next_line - 1` has been tokenized and `states[next_line]` is known: takes the stale
    /// tail over when that state is the one it was tokenized with.
    fn try_converge(&mut self, next_line: usize) {
        let Some(tail) = self.stale.as_ref() else {
            return;
        };
        if next_line < tail.start {
            return;
        }
        let k = next_line - tail.start;
        if k >= tail.spans.len() {
            self.stale = None;
            return;
        }
        if tail.states[k] != self.states[next_line] {
            return;
        }
        let tail = self.stale.take().expect("checked above");
        self.states.truncate(next_line + 1);
        self.states.extend(tail.states.into_iter().skip(k + 1));
        self.spans.resize(next_line, None);
        self.spans.extend(tail.spans.into_iter().skip(k));
        self.token_types.resize(next_line, None);
        self.token_types.extend(tail.token_types.into_iter().skip(k));
    }

    fn record_token_change(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        self.tokens_revision += 1;
        if let Some(back) = self.token_changes.back_mut()
            && back.buffer_version == self.buffer_version
            && back.lines.start <= range.end
            && range.start <= back.lines.end
            && back.lines.end.saturating_sub(back.lines.start) < 256
        {
            back.revision = self.tokens_revision;
            back.lines.start = back.lines.start.min(range.start);
            back.lines.end = back.lines.end.max(range.end);
            return;
        }
        self.token_changes.push_back(TokenChangeEntry {
            revision: self.tokens_revision,
            buffer_version: self.buffer_version,
            lines: range,
        });
        if self.token_changes.len() > Self::TOKEN_CHANGE_LOG_CAPACITY {
            self.token_changes.pop_front();
        }
    }

    /// Returns all line ranges whose TextMate `token_types` changed since `since_rev` if every recorded
    /// change occurred at `expected_buffer_version` and `since_rev` is still in the retained log.
    /// Returns `Some(Vec::new())` when nothing changed, or `None` when a full reparse is required.
    fn token_changes_since(&self, since_rev: u64, expected_buffer_version: u64) -> Option<Vec<Range<usize>>> {
        if since_rev >= self.tokens_revision {
            return Some(Vec::new());
        }
        let oldest = self.token_changes.front()?;
        if oldest.revision > since_rev + 1 {
            return None;
        }
        let mut out = Vec::new();
        for entry in self.token_changes.iter().filter(|e| e.revision > since_rev) {
            if entry.buffer_version != expected_buffer_version {
                return None;
            }
            out.push(entry.lines.clone());
        }
        Some(out)
    }
}

/// Time spent per frame catching up on tokenization; the rest is done on following frames.
const TOKENIZATION_BUDGET: Duration = Duration::from_millis(12);

fn line_without_eol(rope: &ropey::Rope, line: usize) -> String {
    let mut s = rope.line(line).to_string();
    while s.ends_with('\n') || s.ends_with('\r') {
        s.pop();
    }
    s
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `EditOperationType` of `reference/vscode/src/vs/editor/common/cursor/cursorTypeEditOperations.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditKind {
    TypingOther,
    TypingFirstSpace,
    TypingConsecutiveSpace,
    DeletingLeft,
    DeletingRight,
}

impl EditKind {
    fn is_typing(self) -> bool {
        matches!(self, Self::TypingOther | Self::TypingFirstSpace | Self::TypingConsecutiveSpace)
    }

    /// `normalizeOperationType`: both space kinds count as "space".
    fn normalized(self) -> u8 {
        match self {
            Self::TypingFirstSpace | Self::TypingConsecutiveSpace => 0,
            Self::TypingOther => 1,
            Self::DeletingLeft => 2,
            Self::DeletingRight => 3,
        }
    }
}

/// `shouldPushStackElementBetween`: whether an undo stop separates two consecutive operations.
fn should_push_stack_element_between(prev: EditKind, cur: EditKind) -> bool {
    if prev.is_typing() && !cur.is_typing() {
        return true;
    }
    if prev == EditKind::TypingFirstSpace {
        return false;
    }
    prev.normalized() != cur.normalized()
}

/// Maps a char offset in the pre-edit document to the post-edit document.
/// `edits` must be sorted by start, non-overlapping, and expressed against the pre-edit document.
/// An insertion exactly at `p` pushes `p` after the inserted text.
fn map_offset(p: usize, edits: &[TextEdit]) -> usize {
    let mut shift: isize = 0;
    for e in edits {
        if e.range.start > p {
            break;
        }
        let len = (e.range.end - e.range.start) as isize;
        let new_len = e.new_text.chars().count() as isize;
        if e.range.end <= p {
            shift += new_len - len;
        } else {
            // `p` was strictly inside a replaced range: collapse to the start of the replacement.
            return (e.range.start as isize + shift) as usize;
        }
    }
    (p as isize + shift).max(0) as usize
}

/// On-disk metadata stamp captured at open, save, or reload to detect external edits before saving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskStamp {
    pub modified: Option<std::time::SystemTime>,
    pub len: u64,
}

/// Conflict state when a dirty editor's backing file changed or was removed on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskConflict {
    Modified,
    Deleted,
}

/// Reads the current on-disk `(mtime, byte_len)` stamp for `path`, if it exists.
pub fn read_disk_stamp(path: &Path) -> Option<DiskStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(DiskStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

#[derive(Clone)]
pub struct EditorTab {
    /// Stable identity while the tab lives (indexes shift when tabs close; dialogs answer later).
    pub id: u64,
    pub title: String,
    pub file_path: Option<PathBuf>,
    pub encoding: TextEncoding,
    pub language: LanguageInfo,
    pub buffer: TextBuffer,
    pub cursors: Vec<Cursor>,
    pub scroll_top_line: usize,
    pub visible_line_count: usize,
    pub folded_start_lines: HashSet<usize>,
    pub find_query: String,
    pub replace_text: String,
    pub find_open: bool,
    /// The find widget shows its replace row.
    pub replace_open: bool,
    /// Options for the in-editor Find & Replace widget (`Aa`, `ab`, `.*`, Find in Selection, Preserve Case).
    pub find_options: FindOptions,
    /// Captured char range when `find_options.find_in_selection` is active.
    pub find_selection_scope: Option<Range<usize>>,
    find_cache: RefCell<Option<find::FindCache>>,
    pub git_head_text: Option<String>,
    view_cache: RefCell<Option<DocumentViewCache>>,
    /// TextMate grammar registry + root scope for this document's language, if it has a grammar.
    syntax: Option<(Arc<GrammarRegistry>, String)>,
    token_cache: RefCell<Option<TokenizationCache>>,
    tokenization_pending: Cell<bool>,
    /// Kind of the edit about to be applied (set by typing / deleting, consumed by `apply_cursor_edits`).
    next_edit_kind: Option<EditKind>,
    /// Kind, buffer version and cursors right after the last typing edit: the next edit of a compatible
    /// kind joins its undo transaction if nothing changed in between (no cursor move, no other edit).
    last_edit: Option<(EditKind, u64, Vec<Cursor>)>,
    /// `editor.tabSize`: tabs render up to the next multiple of it.
    pub tab_size: usize,
    /// `editor.insertSpaces`: insert spaces instead of `\t` when indenting.
    pub insert_spaces: bool,
    /// Per-file indentation overrides (from `editor.detectIndentation` or the Status Bar picker).
    pub tab_size_override: Option<usize>,
    pub insert_spaces_override: Option<bool>,
    /// `editor.renderWhitespace` mode.
    pub render_whitespace: RenderWhitespace,
    /// `editor.bracketPairColorization.enabled`.
    pub bracket_pair_colorization: bool,
    bracket_cache: RefCell<Option<brackets::BracketColorCache>>,
    /// Last `matching_brackets` result, keyed by `(buffer version, caret)`; it is asked for on every render.
    bracket_match_cache: Cell<Option<BracketMatchEntry>>,
    /// Sticky UTF-16 columns preserved across consecutive Up/Down/Page moves (`leftoverVisibleColumns`).
    desired_columns: Vec<Option<usize>>,
    /// The cursors `desired_columns` belong to: any other cursor change (a click, Find, Go to Line)
    /// drops the sticky columns.
    desired_columns_for: Vec<Cursor>,
    /// Interior ranges `(open + 1)..close` of auto-closed bracket/quote pairs, valid while the buffer
    /// is at `auto_closed_version`. Typing inside the pair or moving Left/Right inside it preserves them.
    auto_closed_ranges: Vec<Range<usize>>,
    auto_closed_version: u64,
    /// Active interactive snippet tabstop session (`Tab` / `Shift+Tab` / `Esc`).
    pub(crate) snippet: Option<snippet::SnippetSession>,
    /// Set for webview panels (`vscode.WebviewPanel`): the tab shows that webview instead of text.
    pub webview: Option<u64>,
    /// Folding ranges from a language server / extension: `(buffer version, line count, ranges)`.
    /// Used instead of indentation-based folding while the document only changed within lines.
    provider_folds: Option<(u64, usize, Vec<(usize, usize)>)>,
    folds_generation: u64,
    /// A custom editor document with unsaved changes (`onDidChangeCustomDocument`).
    pub custom_dirty: bool,
    /// Horizontal scroll of the text, in the UI's pixels (`scrollLeft`).
    pub scroll_left: Cell<f32>,
    /// The primary caret moved: the UI scrolls sideways to show it (`revealPosition`, horizontally).
    reveal_caret_horizontally: Cell<bool>,
    /// The minimap's last lines and what they were computed for.
    minimap_cache: RefCell<Option<(minimap::MinimapKey, Arc<minimap::MinimapLines>)>>,
    /// Soft wrapping in effect for this editor (`editor.wordWrap` at its current width); `None` when off.
    pub wrap: Option<WrapConfig>,
    /// `editor.action.toggleWordWrap` (Alt+Z): overrides `editor.wordWrap` for this document
    /// (`wordWrapOverride2`, kept in memory only).
    pub word_wrap_override: Option<bool>,
    /// First row of `scroll_top_line` on screen when that line wraps.
    pub scroll_top_row: usize,
    /// Inlay hints drawn on each visible line in the last frame `(char column, text)`: wrapping counts them.
    wrap_inlays: RefCell<HashMap<usize, Vec<(usize, String)>>>,
    /// On-disk metadata captured at open/save/reload (detects external changes while dirty).
    pub disk_stamp: Option<DiskStamp>,
    /// Set when the backing file changed or disappeared on disk while this editor has unsaved edits.
    pub disk_conflict: Option<DiskConflict>,
    /// When `Some`, this tab renders as a 2-way Diff Editor (original read-only vs live shared modified buffer).
    pub diff: Option<DiffViewState>,
    /// When `Some`, this tab renders a specialized view (Image, Media, Binary Guard, Markdown Preview, 3-Way Merge Editor).
    pub special: Option<SpecialTab>,
    /// True when the opened text file exceeded [`sabicode_fs::LARGE_FILE_BYTES`] (Large File Mode).
    pub large_file: bool,
    /// User dismissed the Large File Mode info banner for this tab.
    pub large_file_banner_dismissed: bool,
    /// Cached Git merge conflicts parsed from `self.buffer`, keyed by buffer version.
    merge_conflicts_cache: RefCell<Option<(u64, Arc<Vec<MergeConflict>>)>>,
    /// Active IME pre-edit composition char range in `self.buffer` (underlined while composing).
    pub ime_marked_range: Option<Range<usize>>,
    /// Pinned tab (`workbench.action.pinEditor`): kept at the start of the tab strip and skipped by bulk closes.
    pub pinned: bool,
    /// Preview tab (`workbench.editor.enablePreview`): italic title, reused by single-click until edited or kept.
    pub preview: bool,
}

/// One line laid out in rows: where each char column is drawn (tabs expanded, inlay hints injected) and
/// its breaks (`None` when it fits on one row).
struct RowLayout {
    map: Vec<usize>,
    breaks: Option<LineBreaks>,
}

impl RowLayout {
    fn rows(&self) -> usize {
        self.breaks.as_ref().map_or(1, LineBreaks::row_count)
    }

    /// Row showing char column `col` and the caret's screen column there (indent included).
    fn row_and_x(&self, col: usize) -> (usize, usize) {
        let off = self.map[col.min(self.map.len() - 1)];
        match &self.breaks {
            None => (0, off),
            Some(b) => {
                let row = b.row_of_offset(off);
                if row == 0 { (0, off) } else { (row, b.indent + off - b.row_range(row).start) }
            }
        }
    }

    /// Char column on `row` closest to screen column `x` (a row other than the last one ends before its
    /// break, so the caret stays on that row).
    fn col_at(&self, row: usize, x: f32) -> usize {
        let last = self.map.len() - 1;
        let (start, end, target) = match &self.breaks {
            None => (0, usize::MAX, x),
            Some(b) => {
                let row = row.min(b.row_count() - 1);
                let r = b.row_range(row);
                let indent = if row == 0 { 0.0 } else { b.indent as f32 };
                let end = if row + 1 >= b.row_count() { usize::MAX } else { r.end };
                (r.start, end, r.start as f32 + (x - indent).max(0.0))
            }
        };
        let lo = self.map.partition_point(|&o| o < start);
        let hi = if end == usize::MAX { last + 1 } else { self.map.partition_point(|&o| o < end) };
        if lo >= hi {
            return lo.min(last);
        }
        (lo..hi)
            .min_by(|&a, &b| (self.map[a] as f32 - target).abs().total_cmp(&(self.map[b] as f32 - target).abs()))
            .unwrap_or(lo)
    }
}

impl EditorTab {
    fn with_buffer(
        title: String,
        file_path: Option<PathBuf>,
        encoding: TextEncoding,
        language: LanguageInfo,
        buffer: TextBuffer,
    ) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            title,
            file_path,
            encoding,
            language,
            buffer,
            cursors: vec![Cursor::new(0)],
            scroll_top_line: 0,
            visible_line_count: 36,
            folded_start_lines: HashSet::new(),
            find_query: String::new(),
            replace_text: String::new(),
            find_open: false,
            replace_open: false,
            find_options: FindOptions::default(),
            find_selection_scope: None,
            find_cache: RefCell::new(None),
            git_head_text: None,
            view_cache: RefCell::new(None),
            syntax: None,
            token_cache: RefCell::new(None),
            tokenization_pending: Cell::new(false),
            next_edit_kind: None,
            last_edit: None,
            tab_size: 4,
            insert_spaces: true,
            tab_size_override: None,
            insert_spaces_override: None,
            render_whitespace: RenderWhitespace::Selection,
            bracket_pair_colorization: true,
            bracket_cache: RefCell::new(None),
            bracket_match_cache: Cell::new(None),
            desired_columns: Vec::new(),
            desired_columns_for: Vec::new(),
            auto_closed_ranges: Vec::new(),
            auto_closed_version: 0,
            snippet: None,
            webview: None,
            provider_folds: None,
            folds_generation: 0,
            custom_dirty: false,
            minimap_cache: RefCell::new(None),
            scroll_left: Cell::new(0.0),
            reveal_caret_horizontally: Cell::new(false),
            wrap: None,
            word_wrap_override: None,
            scroll_top_row: 0,
            wrap_inlays: RefCell::new(HashMap::new()),
            disk_stamp: None,
            disk_conflict: None,
            diff: None,
            special: None,
            large_file: false,
            large_file_banner_dismissed: false,
            merge_conflicts_cache: RefCell::new(None),
            ime_marked_range: None,
            pinned: false,
            preview: false,
        }
    }

    /// Creates a new editor view (with a fresh `id` and independent cursors/scroll/find caches)
    /// sharing the exact same underlying `TextBuffer` (plain text editor view without diff state).
    pub fn share_view(&self) -> Self {
        let mut tab = Self::with_buffer(
            self.title.clone(),
            self.file_path.clone(),
            self.encoding,
            self.language.clone(),
            self.buffer.share(),
        );
        tab.cursors = self.cursors.clone();
        tab.scroll_top_line = self.scroll_top_line;
        tab.visible_line_count = self.visible_line_count;
        tab.folded_start_lines = self.folded_start_lines.clone();
        tab.git_head_text = self.git_head_text.clone();
        tab.syntax = self.syntax.clone();
        tab.tab_size = self.tab_size;
        tab.insert_spaces = self.insert_spaces;
        tab.tab_size_override = self.tab_size_override;
        tab.insert_spaces_override = self.insert_spaces_override;
        tab.render_whitespace = self.render_whitespace;
        tab.bracket_pair_colorization = self.bracket_pair_colorization;
        tab.wrap = self.wrap;
        tab.word_wrap_override = self.word_wrap_override;
        tab.scroll_top_row = self.scroll_top_row;
        tab.disk_stamp = self.disk_stamp;
        tab.disk_conflict = self.disk_conflict;
        tab.large_file = self.large_file;
        tab
    }

    /// Creates a split-pane view of this tab (`Split Editor`), preserving any attached 2-way Diff
    /// state (both read-only staged diffs and live editable working-tree diffs) or specialized
    /// non-webview view while sharing the underlying `TextBuffer`.
    pub fn share_split_view(&self) -> Self {
        let mut tab = self.share_view();
        tab.diff = self.diff.as_ref().map(DiffViewState::clone_view);
        if matches!(
            self.special,
            Some(SpecialTab::Image(_) | SpecialTab::ImageDiff(_) | SpecialTab::Binary { .. } | SpecialTab::MarkdownPreview { .. } | SpecialTab::MergeEditor(_))
        ) {
            tab.special = self.special.clone();
        }
        tab
    }

    /// True when this tab shows a non-text viewer (Image, ImageDiff, Video/Audio Media, or Binary Guard).
    pub fn is_non_text_special(&self) -> bool {
        matches!(
            self.special,
            Some(SpecialTab::Image(_) | SpecialTab::ImageDiff(_) | SpecialTab::Media(_) | SpecialTab::Binary { .. })
        )
    }

    /// True when this tab is a standard editable text editor (not webview, diff, or specialized view).
    pub fn is_plain_text_editor(&self) -> bool {
        self.webview.is_none() && self.diff.is_none() && self.special.is_none()
    }

    /// Clamps cursors and scroll offsets to the current shared buffer bounds (e.g. after a split pane shrank it).
    pub fn clamp_cursors(&mut self) {
        let max_c = self.buffer.len_chars();
        for c in &mut self.cursors {
            c.head = c.head.min(max_c);
            c.anchor = c.anchor.min(max_c);
        }
        if self.cursors.is_empty() {
            self.cursors.push(Cursor::new(0));
        }
        let max_line = self.buffer.len_lines().saturating_sub(1);
        if self.scroll_top_line > max_line {
            self.scroll_top_line = max_line;
            self.scroll_top_row = 0;
        }
    }

    /// Checks whether the backing file changed or disappeared on disk since `self.disk_stamp`.
    pub fn check_disk_conflict(&self) -> Option<DiskConflict> {
        let path = self.file_path.as_deref()?;
        let prev = self.disk_stamp?;
        match read_disk_stamp(path) {
            None => Some(DiskConflict::Deleted),
            Some(now) if now != prev => Some(DiskConflict::Modified),
            Some(_) => None,
        }
    }

    /// Enables real TextMate highlighting using the language's grammar from `syntax_reg`.
    pub fn attach_syntax(&mut self, syntax_reg: &SyntaxRegistry) {
        self.syntax = self
            .language
            .scope_name
            .clone()
            .map(|scope| (syntax_reg.grammars(), scope));
        *self.token_cache.borrow_mut() = None;
    }

    /// Switches this tab's language mode (`Change Language Mode`) and re-attaches its grammar.
    pub fn set_language(&mut self, lang: LanguageInfo, syntax_reg: &SyntaxRegistry) {
        self.language = lang;
        self.attach_syntax(syntax_reg);
        *self.minimap_cache.borrow_mut() = None;
        self.bracket_match_cache.set(None);
    }

    /// True while some visible lines are still shown with fallback colors because the TextMate
    /// tokenizer has not reached them yet; the UI should schedule another frame.
    pub fn tokenization_pending(&self) -> bool {
        self.tokenization_pending.get()
    }

    pub fn new_untitled(title: impl Into<String>, text: &str, language: LanguageInfo) -> Self {
        Self::with_buffer(
            title.into(),
            None,
            TextEncoding::Utf8,
            language,
            TextBuffer::from_text(text),
        )
    }

    pub fn open_file(path: impl AsRef<Path>, syntax_reg: &SyntaxRegistry) -> Result<Self, sabicode_fs::FsError> {
        let path = path.as_ref();
        let decoded = read_text_file(path)?;
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let language = syntax_reg.detect_language(path);
        let mut tab = Self::with_buffer(
            title,
            Some(path.to_path_buf()),
            decoded.encoding,
            language,
            TextBuffer::from_text(&decoded.text),
        );
        tab.attach_syntax(syntax_reg);
        tab.disk_stamp = read_disk_stamp(path);
        Ok(tab)
    }

    /// Probes `path` before reading so images, video/audio, binary files, and large (>20 MB) files
    /// open in their dedicated viewer or Large File Mode without loading gigabytes of binary data
    /// into the rope buffer.
    pub fn open_file_smart(
        path: impl AsRef<Path>,
        syntax_reg: &SyntaxRegistry,
        auto_play: bool,
        loop_video: bool,
    ) -> Result<Self, sabicode_fs::FsError> {
        let path = path.as_ref();
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let kind = sabicode_fs::probe_file(path).map_err(|source| sabicode_fs::FsError::Io {
            path: path.display().to_string(),
            source,
        })?;
        match kind {
            sabicode_fs::FileOpenKind::Image(meta) => {
                let lang = syntax_reg.detect_language(path);
                let mut tab = Self::with_buffer(title, Some(path.to_path_buf()), TextEncoding::Utf8, lang, TextBuffer::from_text(""));
                tab.special = Some(SpecialTab::Image(ImageViewState::new(meta)));
                tab.disk_stamp = read_disk_stamp(path);
                Ok(tab)
            }
            sabicode_fs::FileOpenKind::Video(meta) | sabicode_fs::FileOpenKind::Audio(meta) => {
                let lang = syntax_reg.detect_language(path);
                let mut tab = Self::with_buffer(title, Some(path.to_path_buf()), TextEncoding::Utf8, lang, TextBuffer::from_text(""));
                tab.special = Some(SpecialTab::Media(MediaPlayerState::new(
                    path.to_path_buf(),
                    meta,
                    auto_play,
                    loop_video,
                )));
                tab.disk_stamp = read_disk_stamp(path);
                Ok(tab)
            }
            sabicode_fs::FileOpenKind::Binary { byte_len } => {
                let lang = syntax_reg.detect_language(path);
                let mut tab = Self::with_buffer(title, Some(path.to_path_buf()), TextEncoding::Utf8, lang, TextBuffer::from_text(""));
                tab.special = Some(SpecialTab::Binary { byte_len });
                tab.disk_stamp = read_disk_stamp(path);
                Ok(tab)
            }
            sabicode_fs::FileOpenKind::Text { large, .. } => {
                let decoded = read_text_file(path)?;
                let language = syntax_reg.detect_language(path);
                let mut tab = Self::with_buffer(
                    title,
                    Some(path.to_path_buf()),
                    decoded.encoding,
                    language,
                    TextBuffer::from_text(&decoded.text),
                );
                if large {
                    tab.large_file = true;
                    tab.bracket_pair_colorization = false;
                } else {
                    tab.attach_syntax(syntax_reg);
                }
                tab.disk_stamp = read_disk_stamp(path);
                Ok(tab)
            }
        }
    }

    /// Creates a side-by-side Git Image Diff tab comparing two image versions.
    pub fn new_image_diff(title: String, file_path: Option<PathBuf>, state: ImageDiffState, language: LanguageInfo) -> Self {
        let mut tab = Self::with_buffer(title, file_path, TextEncoding::Utf8, language, TextBuffer::from_text(""));
        tab.special = Some(SpecialTab::ImageDiff(state));
        tab
    }

    /// Creates a live Markdown Preview tab backed by the same shared [`TextBuffer`] as `source`.
    pub fn new_markdown_preview(source: &Self) -> Self {
        let mut tab = Self::with_buffer(
            format!("Preview {}", source.title),
            source.file_path.clone(),
            source.encoding,
            source.language.clone(),
            source.buffer.share(),
        );
        tab.special = Some(SpecialTab::MarkdownPreview {
            source_path: source.file_path.clone(),
            sync_line: source.scroll_top_line,
        });
        tab
    }

    /// Creates a 3-Way Git Merge Editor tab backed by the same shared [`TextBuffer`] as `source`.
    pub fn new_merge_editor(source: &Self) -> Self {
        let count = source.merge_conflicts().len();
        let mut tab = Self::with_buffer(
            format!("{} (Merge)", source.title),
            source.file_path.clone(),
            source.encoding,
            source.language.clone(),
            source.buffer.share(),
        );
        tab.special = Some(SpecialTab::MergeEditor(MergeEditorState {
            choices: vec![None; count],
            active_conflict: 0,
            scroll_line: 0,
            result_scroll_line: 0,
        }));
        tab
    }

    /// Cached Git merge conflicts parsed from `self.buffer` (recomputed only when buffer version changes).
    pub fn merge_conflicts(&self) -> Arc<Vec<MergeConflict>> {
        if self.large_file || self.is_non_text_special() {
            return Arc::new(Vec::new());
        }
        let version = self.buffer.version();
        if let Some((v, ref list)) = *self.merge_conflicts_cache.borrow()
            && v == version
        {
            return Arc::clone(list);
        }
        let list = if rope_contains_conflict_start(&self.buffer.rope()) {
            parse_merge_conflicts(&self.buffer.text())
        } else {
            Vec::new()
        };
        let arc = Arc::new(list);
        *self.merge_conflicts_cache.borrow_mut() = Some((version, Arc::clone(&arc)));
        arc
    }

    /// Resolves conflict `conflict_idx` with an undoable edit. Returns `true` if applied.
    pub fn resolve_merge_conflict(&mut self, conflict_idx: usize, choice: ConflictChoice) -> bool {
        let conflicts = self.merge_conflicts();
        let Some(conflict) = conflicts.get(conflict_idx) else {
            return false;
        };
        let rope = self.buffer.rope();
        let edit = resolve_conflict_edit(&rope, conflict, choice);
        let caret = edit.range.start;
        self.buffer.apply_edits(vec![edit]);
        self.cursors = vec![Cursor::new(caret.min(self.buffer.len_chars()))];
        self.clamp_cursors();
        true
    }

    /// Resolves every merge conflict in the document in a single undoable transaction.
    pub fn resolve_all_merge_conflicts(&mut self, choice: ConflictChoice) -> usize {
        let conflicts = self.merge_conflicts();
        if conflicts.is_empty() {
            return 0;
        }
        let count = conflicts.len();
        let choices = vec![Some(choice); count];
        let resolved = apply_merge_choices(&self.buffer.text(), &conflicts, &choices);
        let len = self.buffer.len_chars();
        self.buffer.apply_edits(vec![TextEdit {
            range: 0..len,
            new_text: resolved,
        }]);
        self.clamp_cursors();
        count
    }

    /// Jumps the primary cursor to the next (or previous) merge conflict in this document.
    pub fn navigate_merge_conflict(&mut self, backwards: bool) -> bool {
        let conflicts = self.merge_conflicts();
        if conflicts.is_empty() {
            return false;
        }
        let cur_line = self.buffer.char_to_position(self.primary_cursor().head).line;
        let target = if backwards {
            conflicts
                .iter()
                .rev()
                .find(|c| c.start_line < cur_line)
                .or_else(|| conflicts.last())
        } else {
            conflicts
                .iter()
                .find(|c| c.start_line > cur_line)
                .or_else(|| conflicts.first())
        };
        if let Some(c) = target {
            self.reveal_line_column(c.start_line, 0);
            true
        } else {
            false
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty() || self.custom_dirty
    }

    /// Folding ranges from a provider (`FoldingRangeProvider`), computed for buffer `version`.
    pub fn set_provider_folds(&mut self, version: u64, ranges: Vec<(usize, usize)>) {
        self.provider_folds = Some((version, self.buffer.rope().len_lines(), ranges));
        self.folds_generation += 1;
    }

    pub fn save(&mut self) -> Result<bool, sabicode_fs::FsError> {
        let Some(path) = &self.file_path else {
            return Ok(false);
        };
        write_text_file_atomic(path, &self.buffer.text(), self.encoding)?;
        self.buffer.mark_saved();
        self.disk_stamp = read_disk_stamp(path);
        self.disk_conflict = None;
        Ok(true)
    }

    pub fn primary_cursor(&self) -> Cursor {
        self.cursors.first().copied().unwrap_or(Cursor::new(0))
    }

    pub fn primary_position_1based(&self) -> (usize, usize) {
        let pos: Position = self.buffer.char_to_position(self.primary_cursor().head);
        (pos.line + 1, pos.character_utf16 + 1)
    }

    /// Moves the primary cursor to `(line_0based, col_0based)` and scrolls the viewport to reveal it.
    pub fn reveal_line_column(&mut self, line_0based: usize, col_0based: usize) {
        let char_idx = self.buffer.position_to_char(Position {
            line: line_0based,
            character_utf16: col_0based,
        });
        self.cursors = vec![Cursor::new(char_idx)];
        self.ensure_primary_cursor_visible();
    }

    fn word_bounds_at(&self, pos: usize) -> Range<usize> {
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        let pos = pos.min(total);
        let mut start = pos;
        while start > 0 && is_word_char(rope.char(start - 1)) {
            start -= 1;
        }
        let mut end = pos;
        while end < total && is_word_char(rope.char(end)) {
            end += 1;
        }
        start..end
    }

    /// Returns the identifier prefix immediately preceding the primary cursor head and its char range.
    pub fn prefix_at_primary_cursor(&self) -> (String, Range<usize>) {
        let head = self.primary_cursor().head.min(self.buffer.len_chars());
        let start = self.word_bounds_at(head).start;
        (self.buffer.rope().slice(start..head).to_string(), start..head)
    }

    /// Returns the full identifier word at or adjacent to the primary cursor head.
    pub fn word_at_primary_cursor(&self) -> Option<(String, Range<usize>)> {
        let r = self.word_bounds_at(self.primary_cursor().head);
        (r.start < r.end).then(|| (self.buffer.rope().slice(r.clone()).to_string(), r))
    }

    /// Removes cursors that duplicate or overlap an earlier cursor (the earlier one wins, so the primary is kept).
    fn dedup_cursors(&mut self) {
        let mut kept: Vec<Cursor> = Vec::with_capacity(self.cursors.len());
        for c in self.cursors.drain(..) {
            let r = c.selection_range();
            let clashes = kept.iter().any(|k| {
                let kr = k.selection_range();
                kr == r || (r.start < kr.end && kr.start < r.end)
            });
            if !clashes {
                kept.push(c);
            }
        }
        if kept.is_empty() {
            kept.push(Cursor::new(0));
        }
        self.cursors = kept;
    }

    pub(crate) fn clear_desired_columns(&mut self) {
        self.desired_columns.clear();
    }

    pub(crate) fn update_last_undo_cursors_after(&mut self) {
        let after: Vec<(usize, usize)> = self.cursors.iter().map(|c| (c.anchor, c.head)).collect();
        self.buffer.set_last_undo_cursors_after(after);
    }

    /// Applies one edit per cursor as a single undoable transaction and maps every cursor through it.
    /// When `collapse` is set, each cursor ends up as a caret after its own edit.
    fn apply_cursor_edits(&mut self, edits: Vec<TextEdit>, collapse: bool) {
        self.preview = false;
        self.clear_desired_columns();
        let kind = self.next_edit_kind.take();
        let merge = match (kind, &self.last_edit) {
            (Some(k), Some((pk, version, cursors))) => {
                *version == self.buffer.version() && *cursors == self.cursors && !should_push_stack_element_between(*pk, k)
            }
            _ => false,
        };
        let cursors_before: Vec<(usize, usize)> = self.cursors.iter().map(|c| (c.anchor, c.head)).collect();
        let mut sorted = edits;
        sorted.sort_by_key(|e| e.range.start);
        // Drop overlapping edits (can only happen with overlapping cursors, which dedup prevents).
        let mut non_overlapping: Vec<TextEdit> = Vec::with_capacity(sorted.len());
        for e in sorted {
            if non_overlapping.last().is_none_or(|last| last.range.end <= e.range.start) {
                non_overlapping.push(e);
            }
        }
        let auto_closed = self.auto_closed_after(&non_overlapping);
        if let Some(snip) = self.snippet.as_mut() {
            snip.map_edits(&non_overlapping);
        }
        for c in &mut self.cursors {
            let head = map_offset(c.head, &non_overlapping);
            let anchor = map_offset(c.anchor, &non_overlapping);
            *c = if collapse {
                Cursor::new(head.max(anchor))
            } else {
                Cursor { head, anchor }
            };
        }
        self.buffer
            .apply_edits_with_cursors_and_undo(non_overlapping, merge, cursors_before, Vec::new());
        self.set_auto_closed(auto_closed);
        let max = self.buffer.len_chars();
        for c in &mut self.cursors {
            c.head = c.head.min(max);
            c.anchor = c.anchor.min(max);
        }
        self.dedup_cursors();
        if self.snippet.as_ref().is_some_and(|s| !s.cursors_inside_active(&self.cursors)) {
            self.snippet = None;
        }
        self.update_last_undo_cursors_after();
        self.ensure_primary_cursor_visible();
        self.last_edit = kind.map(|k| (k, self.buffer.version(), self.cursors.clone()));
    }

    /// Maps tracked auto-closed interior ranges `(open + 1)..close` through sorted, non-overlapping `edits`.
    pub(crate) fn auto_closed_after(&self, edits: &[TextEdit]) -> Vec<Range<usize>> {
        self.auto_closed()
            .iter()
            .filter(|r| !edits.iter().any(|e| e.range.start <= r.end && r.end < e.range.end))
            .map(|r| {
                // Keep `start` anchored when inserting at `r.start`, shift `end` after insertions before/at `r.end`.
                let mut start_delta: isize = 0;
                for e in edits {
                    let ins = e.new_text.chars().count() as isize;
                    let rem = (e.range.end - e.range.start) as isize;
                    if e.range.end < r.start || (e.range.end == r.start && !e.range.is_empty()) {
                        start_delta += ins - rem;
                    } else if e.range.start < r.start {
                        start_delta = (e.range.start as isize + start_delta) - r.start as isize;
                        break;
                    } else {
                        break;
                    }
                }
                let new_start = (r.start as isize + start_delta).max(0) as usize;
                let new_end = map_offset(r.end, edits).max(new_start);
                new_start..new_end
            })
            .collect()
    }

    pub(crate) fn set_auto_closed(&mut self, ranges: Vec<Range<usize>>) {
        self.auto_closed_ranges = ranges;
        self.auto_closed_version = self.buffer.version();
    }

    /// Auto-closed interior ranges `(open + 1)..close`, if no untracked edit intervened.
    pub(crate) fn auto_closed(&self) -> &[Range<usize>] {
        if self.auto_closed_version == self.buffer.version() { &self.auto_closed_ranges } else { &[] }
    }

    /// Retains auto-closed pairs whose interior still contains at least one caret (VS Code overtype across arrows).
    pub(crate) fn prune_auto_closed_outside_cursors(&mut self) {
        if self.auto_closed_version != self.buffer.version() {
            self.auto_closed_ranges.clear();
            return;
        }
        let cursors = &self.cursors;
        self.auto_closed_ranges
            .retain(|r| cursors.iter().any(|c| c.head >= r.start && c.head <= r.end));
    }

    /// Returns the TextMate (or fallback heuristic) scope at `(line_idx, col_chars)` for scope-aware
    /// bracket matching and `autoClosingPairs.not_in`.
    /// Theme used only to drive the fallback highlighter when a line has no TextMate tokens yet.
    fn fallback_theme() -> &'static VsCodeTheme {
        static THEME: OnceLock<VsCodeTheme> = OnceLock::new();
        THEME.get_or_init(VsCodeTheme::dark_modern_default)
    }

    pub(crate) fn scope_at_line_col(&self, line_idx: usize, col_chars: usize) -> String {
        let rope = self.buffer.rope();
        if line_idx >= rope.len_lines() {
            return String::new();
        }
        let raw = line_without_eol(&rope, line_idx);
        // Check cached TextMate spans first (O(1) lookup on already-tokenized lines).
        if let Some(cache) = self.token_cache.borrow().as_ref()
            && let Some(Some(spans)) = cache.spans.get(line_idx)
        {
            let mut c = 0usize;
            for sp in spans {
                let len = sp.text.chars().count();
                if col_chars >= c && col_chars < c + len {
                    return sp.scope.clone();
                }
                c += len;
            }
            if let Some(last) = spans.last() {
                return last.scope.clone();
            }
        }
        let spans = highlight_line(&raw, &self.language.id, Self::fallback_theme());
        let mut c = 0usize;
        for sp in &spans {
            let len = sp.text.chars().count();
            if col_chars >= c && col_chars < c + len {
                return sp.scope.clone();
            }
            c += len;
        }
        String::new()
    }

    /// Per-char mask on `line_idx`: `true` when that character lies inside a string, comment, or regex scope.
    pub(crate) fn line_non_code_mask(&self, line_idx: usize) -> Vec<bool> {
        let rope = self.buffer.rope();
        if line_idx >= rope.len_lines() {
            return Vec::new();
        }
        let raw = line_without_eol(&rope, line_idx);
        if let Some(cache) = self.token_cache.borrow().as_ref()
            && let Some(Some(runs)) = cache.token_types.get(line_idx)
        {
            let mut mask = Vec::with_capacity(raw.len());
            let mut byte_pos = 0usize;
            for (r, ty) in runs {
                let s = r.start.min(raw.len());
                let e = r.end.min(raw.len());
                if s >= e || !raw.is_char_boundary(s) || !raw.is_char_boundary(e) {
                    continue;
                }
                if s > byte_pos && raw.is_char_boundary(byte_pos) {
                    mask.extend(std::iter::repeat_n(false, raw[byte_pos..s].chars().count()));
                }
                let non_code = *ty != StandardTokenType::Other;
                mask.extend(std::iter::repeat_n(non_code, raw[s..e].chars().count()));
                byte_pos = e;
            }
            if byte_pos < raw.len() && raw.is_char_boundary(byte_pos) {
                mask.extend(std::iter::repeat_n(false, raw[byte_pos..].chars().count()));
            }
            return mask;
        }
        let mut mask = Vec::new();
        for sp in highlight_line(&raw, &self.language.id, Self::fallback_theme()) {
            let non_code = standard_token_type_from_scope(&sp.scope) != StandardTokenType::Other;
            mask.extend(std::iter::repeat_n(non_code, sp.text.chars().count()));
        }
        mask
    }

    /// Converts an LSP position (`line`, UTF-16 column) to a char index.
    pub fn lsp_position_to_char(&self, (line, col): (usize, usize)) -> usize {
        self.buffer.position_to_char(Position::new(line, col))
    }

    /// Primary caret as an LSP position (`line`, UTF-16 column).
    pub fn primary_lsp_position(&self) -> (usize, usize) {
        let p = self.buffer.char_to_position(self.primary_cursor().head);
        (p.line, p.character_utf16)
    }

    /// Accepts a language-server completion: replaces `start..caret` with `text` and applies `additional`
    /// edits (e.g. auto-imports) in one undo step. The caret lands at `caret_in_text` (first snippet tab
    /// stop) or after the inserted text. Additional edits overlapping the main range are dropped.
    pub fn apply_completion(
        &mut self,
        start: usize,
        text: &str,
        caret_in_text: Option<usize>,
        additional: Vec<TextEdit>,
    ) {
        let head = self.primary_cursor().head.min(self.buffer.len_chars());
        let start = start.min(head);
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
            new_text: text.to_string(),
        });
        self.buffer.apply_edits(all);
        let caret = (start as isize + shift_before).max(0) as usize
            + caret_in_text.unwrap_or_else(|| text.chars().count());
        self.cursors = vec![Cursor::new(caret.min(self.buffer.len_chars()))];
        self.ensure_primary_cursor_visible();
    }

    /// Applies language-server text edits (`((line, col16), (line, col16), new_text)`, all relative to the
    /// current document, as LSP specifies) as one undo step, mapping cursors through them.
    pub fn apply_position_edits(&mut self, edits: Vec<((usize, usize), (usize, usize), String)>) {
        let edits: Vec<TextEdit> = edits
            .into_iter()
            .map(|(s, e, t)| TextEdit {
                range: self.lsp_position_to_char(s)..self.lsp_position_to_char(e).max(self.lsp_position_to_char(s)),
                new_text: t,
            })
            .collect();
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, false);
        }
    }

    /// Text of all selections (VS Code copies the whole line when the selection is empty).
    pub fn selection_text_for_clipboard(&self) -> String {
        let rope = self.buffer.rope();
        let mut parts = Vec::new();
        for c in &self.cursors {
            if c.is_empty() {
                let line = rope.char_to_line(c.head.min(rope.len_chars()));
                parts.push(rope.line(line).to_string());
            } else {
                parts.push(rope.slice(c.selection_range()).to_string());
            }
        }
        parts.join("")
    }

    /// Cut: deletes the selections (or the whole caret lines when nothing is selected).
    pub fn cut_selection(&mut self) {
        let rope = self.buffer.rope();
        let edits: Vec<TextEdit> = self
            .cursors
            .iter()
            .map(|c| {
                let range = if c.is_empty() {
                    let line = rope.char_to_line(c.head.min(rope.len_chars()));
                    let start = rope.line_to_char(line);
                    start..start + rope.line(line).len_chars()
                } else {
                    c.selection_range()
                };
                TextEdit {
                    range,
                    new_text: String::new(),
                }
            })
            .collect();
        self.apply_cursor_edits(edits, true);
    }

    /// Replaces the identifier prefix before the primary cursor with `insert_text` (accepting a completion item).
    pub fn accept_completion(&mut self, insert_text: &str) {
        let (_, range) = self.prefix_at_primary_cursor();
        self.cursors = vec![Cursor { anchor: range.start, head: range.end }];
        self.insert_text(insert_text);
    }

    /// Inserts text at all active cursors (replacing selections) as a single undoable transaction.
    pub fn insert_text(&mut self, text: &str) {
        self.dedup_cursors();
        // `getTypingOperation`: single typed characters group into one undo step.
        let all_empty = self.cursors.iter().all(Cursor::is_empty);
        let prev = self.last_edit.as_ref().map(|(k, ..)| *k);
        self.next_edit_kind = match text {
            " " if all_empty => Some(match prev {
                Some(EditKind::TypingFirstSpace | EditKind::TypingConsecutiveSpace) => EditKind::TypingConsecutiveSpace,
                _ => EditKind::TypingFirstSpace,
            }),
            t if all_empty && t.chars().count() == 1 && !t.contains(['\n', '\r']) => Some(EditKind::TypingOther),
            _ => None,
        };
        let edits = self
            .cursors
            .iter()
            .map(|c| TextEdit {
                range: c.selection_range(),
                new_text: text.to_owned(),
            })
            .collect();
        self.apply_cursor_edits(edits, true);
    }

    /// Char index of the grapheme-ish boundary before `pos`, treating `\r\n` as a single unit.
    fn prev_boundary(&self, pos: usize) -> usize {
        let rope = self.buffer.rope();
        if pos >= 2 && rope.char(pos - 1) == '\n' && rope.char(pos - 2) == '\r' {
            pos - 2
        } else {
            pos.saturating_sub(1)
        }
    }

    /// Char index of the boundary after `pos`, treating `\r\n` as a single unit.
    fn next_boundary(&self, pos: usize) -> usize {
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        if pos + 1 < total && rope.char(pos) == '\r' && rope.char(pos + 1) == '\n' {
            pos + 2
        } else {
            (pos + 1).min(total)
        }
    }

    pub fn backspace(&mut self) {
        self.dedup_cursors();
        self.next_edit_kind = self.cursors.iter().all(Cursor::is_empty).then_some(EditKind::DeletingLeft);
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        // Auto-closing pair delete (`AutoClosingDelete`): if every cursor is a caret sitting right
        // between an empty auto-closing pair (`(|)`, `""`, `{|}`), delete both characters together.
        let delete_pair = self.cursors.iter().all(|c| {
            c.is_empty()
                && c.head > 0
                && c.head < total
                && self.is_auto_closing_pair(rope.char(c.head - 1), rope.char(c.head))
        });
        let edits = self
            .cursors
            .iter()
            .map(|c| {
                let range = if !c.is_empty() {
                    c.selection_range()
                } else if delete_pair {
                    self.prev_boundary(c.head)..self.next_boundary(c.head)
                } else {
                    self.prev_boundary(c.head)..c.head
                };
                TextEdit {
                    range,
                    new_text: String::new(),
                }
            })
            .collect();
        self.apply_cursor_edits(edits, true);
    }

    /// Inserts a newline at every cursor, preserving indentation, respecting `tab_size` / `insert_spaces`,
    /// and splitting matching bracket pairs (`{|}`) across three lines with an indented middle line.
    pub fn insert_newline_auto_indent(&mut self) {
        self.dedup_cursors();
        self.auto_closed_ranges.clear();
        let eol = self.buffer.line_ending().as_str().to_string();
        let unit = self.indent_unit();
        let rope = self.buffer.rope();
        let total = rope.len_chars();

        // Check if any cursor sits directly between a bracket pair (`{|}`, `(|)`, `[|]`).
        let mut edits = Vec::with_capacity(self.cursors.len());
        let mut middle_carets: Vec<Option<usize>> = Vec::with_capacity(self.cursors.len());
        for c in &self.cursors {
            let range = c.selection_range();
            let line_idx = rope.char_to_line(range.start.min(total));
            let line_start = rope.line_to_char(line_idx);
            let line_str = rope.line(line_idx).to_string();
            let leading_ws: String = line_str
                .chars()
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .collect();
            let before_cursor = rope.slice(line_start..range.start).to_string();
            let between_brackets = range.is_empty()
                && range.start > 0
                && range.end < total
                && self.is_bracket_pair(rope.char(range.start - 1), rope.char(range.end));
            if between_brackets {
                let middle = format!("{eol}{leading_ws}{unit}");
                let middle_len = middle.chars().count();
                edits.push(TextEdit {
                    range,
                    new_text: format!("{middle}{eol}{leading_ws}"),
                });
                middle_carets.push(Some(middle_len));
            } else {
                let extra = if before_cursor.trim_end().ends_with(['{', '[', '('])
                    || (matches!(self.language.id.as_str(), "python" | "yaml")
                        && before_cursor.trim_end().ends_with(':'))
                {
                    unit.as_str()
                } else {
                    ""
                };
                edits.push(TextEdit {
                    range,
                    new_text: format!("{eol}{leading_ws}{extra}"),
                });
                middle_carets.push(None);
            }
        }
        if middle_carets.iter().any(Option::is_some) {
            let starts = editing::starts_after_edits(&edits);
            let cursors: Vec<Cursor> = edits
                .iter()
                .zip(&middle_carets)
                .zip(starts)
                .map(|((e, mid), base)| Cursor::new(base + mid.unwrap_or_else(|| e.new_text.chars().count())))
                .collect();
            self.apply_edits_with_cursors(edits, cursors);
        } else {
            self.apply_cursor_edits(edits, true);
        }
    }

    /// Toggles line comments on every line touched by a cursor or selection (`Ctrl+/`).
    /// Like VS Code: if every non-blank line is commented, uncomment; otherwise comment at the minimum indentation.
    pub fn toggle_line_comment(&mut self) {
        let token = self.language.line_comment.trim().to_string();
        if token.is_empty() {
            return;
        }
        let rope = self.buffer.rope();
        let total = rope.len_chars();
        let mut lines: Vec<usize> = Vec::new();
        for c in &self.cursors {
            let r = c.selection_range();
            let start_line = rope.char_to_line(r.start.min(total));
            let mut end_line = rope.char_to_line(r.end.min(total));
            // A selection ending at column 0 does not include that last line.
            if end_line > start_line && rope.line_to_char(end_line) == r.end {
                end_line -= 1;
            }
            lines.extend(start_line..=end_line);
        }
        lines.sort_unstable();
        lines.dedup();

        struct LineInfo {
            start: usize,
            indent: usize,
            text: String,
        }
        let infos: Vec<LineInfo> = lines
            .iter()
            .map(|&l| {
                let start = rope.line_to_char(l);
                let text: String = rope.line(l).to_string();
                let indent = text.chars().take_while(|c| *c == ' ' || *c == '\t').count();
                LineInfo { start, indent, text }
            })
            .filter(|i| !i.text.trim().is_empty())
            .collect();
        if infos.is_empty() {
            return;
        }

        let all_commented = infos
            .iter()
            .all(|i| i.text.chars().skip(i.indent).collect::<String>().starts_with(&token));
        let token_len = token.chars().count();
        let edits: Vec<TextEdit> = if all_commented {
            infos
                .iter()
                .map(|i| {
                    let after: String = i.text.chars().skip(i.indent + token_len).take(1).collect();
                    let remove = token_len + usize::from(after == " ");
                    let at = i.start + i.indent;
                    TextEdit {
                        range: at..at + remove,
                        new_text: String::new(),
                    }
                })
                .collect()
        } else {
            let min_indent = infos.iter().map(|i| i.indent).min().unwrap_or(0);
            infos
                .iter()
                .map(|i| {
                    let at = i.start + min_indent;
                    TextEdit {
                        range: at..at,
                        new_text: format!("{token} "),
                    }
                })
                .collect()
        };
        self.apply_cursor_edits(edits, false);
    }

    /// Cursor moves end the current typing undo group (VS Code pushes an undo stop on cursor change).
    pub fn break_undo_group(&mut self) {
        self.last_edit = None;
    }

    /// Undo (`Ctrl+Z`), restoring all cursors and selections from before the transaction.
    pub fn undo(&mut self) -> bool {
        self.clear_desired_columns();
        self.auto_closed_ranges.clear();
        match self.buffer.undo_with_cursors() {
            Some(cs) => {
                self.cursors = cs.into_iter().map(|(anchor, head)| Cursor { anchor, head }).collect();
                if self.cursors.is_empty() {
                    self.cursors.push(Cursor::new(0));
                }
                self.ensure_primary_cursor_visible();
                self.last_edit = None;
                true
            }
            None => false,
        }
    }

    /// Redo (`Ctrl+Y` / `Ctrl+Shift+Z`), restoring all cursors and selections from after the transaction.
    pub fn redo(&mut self) -> bool {
        self.clear_desired_columns();
        self.auto_closed_ranges.clear();
        match self.buffer.redo_with_cursors() {
            Some(cs) => {
                self.cursors = cs.into_iter().map(|(anchor, head)| Cursor { anchor, head }).collect();
                if self.cursors.is_empty() {
                    self.cursors.push(Cursor::new(0));
                }
                self.ensure_primary_cursor_visible();
                self.last_edit = None;
                true
            }
            None => false,
        }
    }

    /// Multi-cursor `Ctrl+D`: selects the current word, or adds a cursor at the next occurrence (wrapping around).
    pub fn add_cursor_next_occurrence(&mut self) {
        let last = *self.cursors.last().unwrap_or(&Cursor::new(0));
        if last.is_empty() {
            let r = self.word_bounds_at(last.head);
            if r.end > r.start
                && let Some(c) = self.cursors.last_mut()
            {
                c.anchor = r.start;
                c.head = r.end;
            }
            return;
        }

        let rope = self.buffer.rope();
        let needle = rope.slice(last.selection_range()).to_string();
        if needle.is_empty() {
            return;
        }
        let needle_chars = needle.chars().count();
        let text = rope.to_string();
        let from_char = last.selection_range().end;
        let from_byte = rope.char_to_byte(from_char);
        let found_byte = text[from_byte..]
            .find(&needle)
            .map(|off| from_byte + off)
            .or_else(|| text.find(&needle));
        let Some(b) = found_byte else {
            return;
        };
        let match_start = rope.byte_to_char(b);
        let candidate = match_start..match_start + needle_chars;
        if self.cursors.iter().any(|c| c.selection_range() == candidate) {
            return;
        }
        self.cursors.push(Cursor {
            anchor: candidate.start,
            head: candidate.end,
        });
    }

    pub fn move_left(&mut self) {
        self.break_undo_group();
        self.clear_desired_columns();
        let moved: Vec<Cursor> = self
            .cursors
            .iter()
            .map(|c| {
                if c.is_empty() {
                    Cursor::new(self.prev_boundary(c.head))
                } else {
                    Cursor::new(c.selection_range().start)
                }
            })
            .collect();
        self.cursors = moved;
        self.dedup_cursors();
        self.prune_auto_closed_outside_cursors();
        if self.snippet.as_ref().is_some_and(|s| !s.cursors_inside_active(&self.cursors)) {
            self.snippet = None;
        }
        self.ensure_primary_cursor_visible();
    }

    pub fn move_right(&mut self) {
        self.break_undo_group();
        self.clear_desired_columns();
        let moved: Vec<Cursor> = self
            .cursors
            .iter()
            .map(|c| {
                if c.is_empty() {
                    Cursor::new(self.next_boundary(c.head))
                } else {
                    Cursor::new(c.selection_range().end)
                }
            })
            .collect();
        self.cursors = moved;
        self.dedup_cursors();
        self.prune_auto_closed_outside_cursors();
        if self.snippet.as_ref().is_some_and(|s| !s.cursors_inside_active(&self.cursors)) {
            self.snippet = None;
        }
        self.ensure_primary_cursor_visible();
    }

    fn move_vertical_impl(&mut self, down: bool, extend: bool) {
        self.break_undo_group();
        self.auto_closed_ranges.clear();
        if self.wrap.is_some() {
            let moved: Vec<Cursor> = self
                .cursors
                .iter()
                .map(|c| {
                    let head = self.row_target(c.head, down);
                    if extend { Cursor { anchor: c.anchor, head } } else { Cursor::new(head) }
                })
                .collect();
            self.cursors = moved;
            self.dedup_cursors();
            self.ensure_primary_cursor_visible();
            return;
        }
        // Sticky column (`leftoverVisibleColumns`): remember each cursor's original column across short/blank lines.
        if self.desired_columns.len() != self.cursors.len() || self.desired_columns_for != self.cursors {
            self.desired_columns = self
                .cursors
                .iter()
                .map(|c| Some(self.buffer.char_to_position(c.head).character_utf16))
                .collect();
        }
        let last_line = self.buffer.len_lines().saturating_sub(1);
        let moved: Vec<Cursor> = self
            .cursors
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let pos = self.buffer.char_to_position(c.head);
                let target_col = self.desired_columns.get(i).copied().flatten().unwrap_or(pos.character_utf16);
                let target_line = if down {
                    (pos.line + 1).min(last_line)
                } else {
                    pos.line.saturating_sub(1)
                };
                let head = if target_line == pos.line {
                    // VS Code moves to line start/end when already on the first/last line.
                    let line_start = self.buffer.rope().line_to_char(pos.line);
                    if down {
                        line_start + self.buffer.line_content_len_chars(pos.line)
                    } else {
                        line_start
                    }
                } else {
                    self.buffer
                        .position_to_char(Position::new(target_line, target_col))
                };
                if extend { Cursor { anchor: c.anchor, head } } else { Cursor::new(head) }
            })
            .collect();
        let prev_len = self.cursors.len();
        self.cursors = moved;
        self.dedup_cursors();
        if self.cursors.len() != prev_len {
            // Cursors merged: the columns no longer line up with them.
            self.desired_columns.clear();
        }
        self.desired_columns_for = self.cursors.clone();
        self.ensure_primary_cursor_visible();
    }

    fn move_vertical(&mut self, down: bool) {
        self.move_vertical_impl(down, false);
    }

    pub fn move_up(&mut self) {
        self.move_vertical(false);
    }

    pub fn move_down(&mut self) {
        self.move_vertical(true);
    }

    /// Moves every cursor with `target(head) -> new head`. With `extend` (Shift held) the anchor stays put,
    /// growing the selection; otherwise the selection collapses.
    fn move_cursors_with(&mut self, extend: bool, target: impl Fn(&Self, &Cursor) -> usize) {
        self.break_undo_group();
        self.auto_closed_ranges.clear();
        let moved: Vec<Cursor> = self
            .cursors
            .iter()
            .map(|c| {
                let head = target(self, c);
                if extend {
                    Cursor { anchor: c.anchor, head }
                } else {
                    Cursor::new(head)
                }
            })
            .collect();
        self.cursors = moved;
        self.dedup_cursors();
        self.ensure_primary_cursor_visible();
    }

    /// `cursorHome`: VS Code's "smart home" — first non-whitespace character, or column 0 when already there.
    pub fn move_home(&mut self, extend: bool) {
        self.clear_desired_columns();
        self.move_cursors_with(extend, |this, c| {
            let rope = this.buffer.rope();
            let head = c.head.min(rope.len_chars());
            let line = rope.char_to_line(head);
            let line_start = rope.line_to_char(line);
            let content_len = this.buffer.line_content_len_chars(line);
            let first_non_ws = rope
                .line(line)
                .chars()
                .take(content_len)
                .take_while(|ch| *ch == ' ' || *ch == '\t')
                .count();
            let smart = line_start + first_non_ws;
            if this.wrap.is_some() {
                let layout = this.row_layout(line);
                if let Some(b) = &layout.breaks {
                    let (row, _) = layout.row_and_x(head - line_start);
                    if row > 0 {
                        let row_start_view = b.row_range(row).start;
                        let row_start_col = layout.map.partition_point(|&o| o < row_start_view).min(content_len);
                        let visual_home = line_start + row_start_col;
                        if head != visual_home {
                            return visual_home;
                        }
                    }
                }
            }
            if head == smart { line_start } else { smart }
        });
    }

    /// `cursorEnd`: when word-wrapped, stops at the end of the current visual row first and moves to the
    /// logical line end on a second press (matching VS Code's `cursorEnd`).
    pub fn move_end(&mut self, extend: bool) {
        self.clear_desired_columns();
        self.move_cursors_with(extend, |this, c| {
            let rope = this.buffer.rope();
            let head = c.head.min(rope.len_chars());
            let line = rope.char_to_line(head);
            let line_start = rope.line_to_char(line);
            let content_len = this.buffer.line_content_len_chars(line);
            let logical_end = line_start + content_len;
            if this.wrap.is_some() {
                let layout = this.row_layout(line);
                if let Some(b) = &layout.breaks {
                    let (row, _) = layout.row_and_x(head - line_start);
                    if row + 1 < b.row_count() {
                        let row_end_view = b.row_range(row).end;
                        let hi = layout.map.partition_point(|&o| o < row_end_view);
                        let row_end_col = hi.saturating_sub(1).min(content_len);
                        let visual_end = line_start + row_end_col;
                        if head != visual_end {
                            return visual_end;
                        }
                    }
                }
            }
            logical_end
        });
    }

    /// `cursorTop` / `cursorBottom` (Ctrl+Home / Ctrl+End).
    pub fn move_document_edge(&mut self, end: bool, extend: bool) {
        self.clear_desired_columns();
        self.move_cursors_with(extend, |this, _| if end { this.buffer.len_chars() } else { 0 });
        if !extend {
            self.cursors.truncate(1);
        }
    }

    /// `cursorLeft`/`cursorRight`/`cursorUp`/`cursorDown` with Shift: extend the selection by one unit.
    pub fn extend_selection(&mut self, key: &str) {
        if key == "up" || key == "down" {
            self.move_vertical_impl(key == "down", true);
            return;
        }
        self.clear_desired_columns();
        self.move_cursors_with(true, |this, c| match key {
            "left" => this.prev_boundary(c.head),
            "right" => this.next_boundary(c.head),
            _ => c.head,
        });
    }

    /// `cursorPageUp` / `cursorPageDown`: move by one viewport height and scroll with it.
    pub fn move_page(&mut self, down: bool, extend: bool) {
        let page = self.visible_line_count.saturating_sub(1).max(1);
        self.move_cursors_with(extend, |this, c| {
            let pos = this.buffer.char_to_position(c.head);
            let last_line = this.buffer.len_lines().saturating_sub(1);
            let target_line = if down {
                (pos.line + page).min(last_line)
            } else {
                pos.line.saturating_sub(page)
            };
            this.buffer
                .position_to_char(Position::new(target_line, pos.character_utf16))
        });
        self.scroll_lines(if down { page as isize } else { -(page as isize) });
        self.ensure_primary_cursor_visible();
    }

    /// `deleteRight` (Delete key): deletes the selection, or the character after each caret (`\r\n` as one).
    pub fn delete_forward(&mut self) {
        self.dedup_cursors();
        self.next_edit_kind = self.cursors.iter().all(Cursor::is_empty).then_some(EditKind::DeletingRight);
        let edits = self
            .cursors
            .iter()
            .map(|c| {
                let range = if !c.is_empty() {
                    c.selection_range()
                } else {
                    c.head..self.next_boundary(c.head)
                };
                TextEdit {
                    range,
                    new_text: String::new(),
                }
            })
            .filter(|e| !e.range.is_empty())
            .collect::<Vec<_>>();
        if !edits.is_empty() {
            self.apply_cursor_edits(edits, true);
        }
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        if self.wrap.is_some() {
            self.scroll_rows(delta);
            return;
        }
        self.scroll_top_row = 0;
        let max_top = self.buffer.len_lines().saturating_sub(5);
        if delta < 0 {
            self.scroll_top_line = self.scroll_top_line.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll_top_line = (self.scroll_top_line + delta as usize).min(max_top);
        }
    }

    /// Whether the caret moved since the last call (the UI then reveals it horizontally).
    pub fn take_horizontal_reveal(&self) -> bool {
        self.reveal_caret_horizontally.replace(false)
    }

    pub fn ensure_primary_cursor_visible(&mut self) {
        self.reveal_caret_horizontally.set(true);
        self.reveal_char(self.primary_cursor().head);
    }

    /// Scrolls so the row showing `pos` is visible (the primary cursor may be elsewhere).
    pub(crate) fn reveal_char(&mut self, pos: usize) {
        let rope = self.buffer.rope();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        if self.wrap.is_none() {
            self.scroll_top_row = 0;
            if line < self.scroll_top_line {
                self.scroll_top_line = line;
            } else if line >= self.scroll_top_line + self.visible_line_count {
                self.scroll_top_line = line.saturating_sub(self.visible_line_count.saturating_sub(1));
            }
            return;
        }
        let col = pos - rope.line_to_char(line);
        let target = (line, self.row_layout(line).row_and_x(col).0);
        let top = (self.scroll_top_line, self.scroll_top_row);
        if target < top {
            (self.scroll_top_line, self.scroll_top_row) = target;
            return;
        }
        // Walk up from the target row: when the top row is not within a screen of it, the row a screen
        // above becomes the top.
        let mut row = target;
        for _ in 1..self.visible_line_count.max(1) {
            if row == top {
                return;
            }
            match self.prev_row(row) {
                Some(r) => row = r,
                None => break,
            }
        }
        if row != top {
            (self.scroll_top_line, self.scroll_top_row) = row;
        }
    }

    /// Lays out `line` in rows under the current wrapping (one row when wrapping is off).
    fn row_layout(&self, line: usize) -> RowLayout {
        let rope = self.buffer.rope();
        let raw: Vec<char> = line_without_eol(&rope, line).chars().collect();
        let inlays = self.wrap_inlays.borrow();
        let hints = inlays.get(&line).map(Vec::as_slice).unwrap_or(&[]);
        let (text, map) = wrap::drawn_text(&raw, hints, self.tab_size);
        let breaks = self.wrap.and_then(|config| wrap::compute_line_breaks(&text, self.tab_size, config));
        RowLayout { map, breaks }
    }

    /// Rows `line` takes on screen.
    pub fn line_rows(&self, line: usize) -> usize {
        if self.wrap.is_none() {
            return 1;
        }
        self.row_layout(line).rows()
    }

    /// Line and row showing `pos`, and its screen column there (from where the text starts, indent included).
    pub fn row_of_char(&self, pos: usize) -> (usize, usize, usize) {
        let rope = self.buffer.rope();
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let (row, x) = self.row_layout(line).row_and_x(pos - rope.line_to_char(line));
        (line, row, x)
    }

    /// Computes `(viewport_row, visual_column)` for `char_pos` accounting for both soft word-wrap rows
    /// and collapsed fold regions (used to place the OS IME candidate popup accurately at the caret).
    pub fn visible_row_offset_of(&self, char_pos: usize) -> Option<(usize, usize)> {
        self.ensure_view_cache();
        let rope = self.buffer.rope();
        let total = rope.len_lines();
        if total == 0 {
            return Some((0, 0));
        }
        let (target_line, target_row, vcol) = self.row_of_char(char_pos);
        let top_line = self.scroll_top_line.min(total - 1);
        if target_line < top_line || (target_line == top_line && target_row < self.scroll_top_row) {
            return None;
        }
        let cache = self.view_cache.borrow();
        let mut line = top_line;
        let mut skip = self.scroll_top_row;
        let mut screen_row = 0usize;
        let limit = self.visible_line_count.max(1) + 4;
        while line < total && screen_row < limit {
            let fold_end = cache
                .as_ref()
                .and_then(|c| c.folds.get(&line).copied())
                .filter(|_| self.folded_start_lines.contains(&line));
            let row_count = if fold_end.is_some() { 1 } else { self.row_layout(line).rows() };
            if line == target_line {
                let row_in_line = target_row.min(row_count.saturating_sub(1));
                if row_in_line < skip {
                    return None;
                }
                return Some((screen_row + (row_in_line - skip), vcol));
            }
            // If the target line is inside a folded block, anchor to the folded header row.
            if let Some(fe) = fold_end {
                if target_line <= fe {
                    return Some((screen_row, vcol));
                }
                screen_row += 1usize.saturating_sub(skip);
                skip = 0;
                line = fe + 1;
            } else {
                screen_row += row_count.saturating_sub(skip);
                skip = 0;
                line += 1;
            }
        }
        None
    }

    /// Char index on row `row` of `line` closest to `x` columns from where the text starts (clicks).
    pub fn char_at_row_x(&self, line: usize, row: usize, x: f32) -> usize {
        let rope = self.buffer.rope();
        let line = line.min(rope.len_lines().saturating_sub(1));
        rope.line_to_char(line) + self.row_layout(line).col_at(row, x)
    }

    /// Where the caret at `head` goes one row up or down, keeping its screen column (`cursorUp`/`cursorDown`
    /// on view lines). On the first / last row it goes to the start / end of the line.
    fn row_target(&self, head: usize, down: bool) -> usize {
        let rope = self.buffer.rope();
        let head = head.min(rope.len_chars());
        let line = rope.char_to_line(head);
        let line_start = rope.line_to_char(line);
        let layout = self.row_layout(line);
        let (row, x) = layout.row_and_x(head - line_start);
        let next = if down { self.next_row((line, row), layout.rows()) } else { self.prev_row((line, row)) };
        match next {
            Some((l, r)) if l == line => line_start + layout.col_at(r, x as f32),
            Some((l, r)) => rope.line_to_char(l) + self.row_layout(l).col_at(r, x as f32),
            None if down => line_start + self.buffer.line_content_len_chars(line),
            None => line_start,
        }
    }

    /// Folded regions `(start, end)`: the lines after `start` up to `end` are hidden.
    fn folded_regions(&self) -> Vec<(usize, usize)> {
        if self.folded_start_lines.is_empty() {
            return Vec::new();
        }
        self.ensure_view_cache();
        let cache = self.view_cache.borrow();
        let Some(cache) = cache.as_ref() else { return Vec::new() };
        self.folded_start_lines.iter().filter_map(|s| cache.folds.get(s).map(|e| (*s, *e))).collect()
    }

    /// The row after `(line, row)` on screen, `rows` being the rows of `line`.
    fn next_row(&self, (line, row): (usize, usize), rows: usize) -> Option<(usize, usize)> {
        if row + 1 < rows {
            return Some((line, row + 1));
        }
        let mut next = line + 1;
        for (s, e) in self.folded_regions() {
            if s == line {
                next = next.max(e + 1);
            }
        }
        (next < self.buffer.len_lines()).then_some((next, 0))
    }

    /// The row before `(line, row)` on screen (skipping folded lines).
    fn prev_row(&self, (line, row): (usize, usize)) -> Option<(usize, usize)> {
        if row > 0 {
            return Some((line, row - 1));
        }
        if line == 0 {
            return None;
        }
        let mut prev = line - 1;
        for (s, e) in self.folded_regions() {
            if s < prev && prev <= e {
                prev = s;
            }
        }
        Some((prev, self.line_rows(prev) - 1))
    }

    /// Scrolls by `delta` rows when lines wrap; stops with five rows left on screen, like the line scroll.
    fn scroll_rows(&mut self, delta: isize) {
        let total = self.buffer.len_lines();
        for _ in 0..delta.unsigned_abs() {
            let here = (self.scroll_top_line, self.scroll_top_row);
            let next = if delta > 0 {
                let candidate = self.next_row(here, self.line_rows(here.0));
                // Rows left below are only counted near the end of the document.
                let near_end = here.0 + 5 >= total;
                candidate.filter(|c| !near_end || self.rows_from(*c) > 5)
            } else {
                self.prev_row(here)
            };
            match next {
                Some(r) => (self.scroll_top_line, self.scroll_top_row) = r,
                None => break,
            }
        }
    }

    /// Rows from `(line, row)` to the end of the document, counting up to six.
    fn rows_from(&self, start: (usize, usize)) -> usize {
        let mut count = 0;
        let mut pos = Some(start);
        while let Some(p) = pos {
            count += 1;
            if count > 5 {
                break;
            }
            pos = self.next_row(p, self.line_rows(p.0));
        }
        count
    }

    /// Toggles code folding at `line_index`.
    pub fn toggle_fold_at_line(&mut self, line_index: usize) {
        if !self.folded_start_lines.remove(&line_index) {
            self.folded_start_lines.insert(line_index);
        }
    }

    /// Folds the innermost unfolded region containing (or starting at) the primary cursor (`Ctrl+Shift+[`).
    pub fn fold_at_cursor(&mut self) {
        self.ensure_view_cache();
        let cur_line = self.buffer.char_to_position(self.primary_cursor().head).line;
        let target = self.view_cache.borrow().as_ref().and_then(|c| {
            c.folds
                .iter()
                .filter(|&(&s, &e)| s <= cur_line && cur_line <= e && !self.folded_start_lines.contains(&s))
                .max_by_key(|&(&s, _)| s)
                .map(|(&s, _)| s)
        });
        if let Some(start_line) = target {
            self.folded_start_lines.insert(start_line);
            if cur_line > start_line {
                let col = self.buffer.rope().line_to_char(start_line);
                self.cursors = vec![Cursor::new(col)];
            }
        }
    }

    /// Unfolds the folded region at or immediately enclosing the primary cursor (`Ctrl+Shift+]`).
    pub fn unfold_at_cursor(&mut self) {
        self.ensure_view_cache();
        let cur_line = self.buffer.char_to_position(self.primary_cursor().head).line;
        if self.folded_start_lines.remove(&cur_line) {
            return;
        }
        let target = self.view_cache.borrow().as_ref().and_then(|c| {
            c.folds
                .iter()
                .filter(|&(&s, &e)| s <= cur_line && cur_line <= e && self.folded_start_lines.contains(&s))
                .max_by_key(|&(&s, _)| s)
                .map(|(&s, _)| s)
        });
        if let Some(start_line) = target {
            self.folded_start_lines.remove(&start_line);
        }
    }

    /// Folds all foldable regions (`Ctrl+K Ctrl+0`).
    pub fn fold_all(&mut self) {
        self.ensure_view_cache();
        let starts: Vec<usize> = self
            .view_cache
            .borrow()
            .as_ref()
            .map(|c| c.folds.keys().copied().collect())
            .unwrap_or_default();
        self.folded_start_lines.extend(starts);
    }

    /// Unfolds every folded region in the document (`Ctrl+K Ctrl+J`).
    pub fn unfold_all(&mut self) {
        self.folded_start_lines.clear();
    }

    /// Recomputes fold regions and quick-diff markers only when the buffer or HEAD text changed.
    fn ensure_view_cache(&self) {
        let head_key = self
            .git_head_text
            .as_deref()
            .map(|s| (s.as_ptr() as usize, s.len()));
        let version = self.buffer.version();
        {
            let cache = self.view_cache.borrow();
            if let Some(c) = cache.as_ref()
                && c.buffer_version == version
                && c.head_key == head_key
                && c.folds_generation == self.folds_generation
            {
                return;
            }
        }
        let rope = self.buffer.rope();
        if self.large_file {
            *self.view_cache.borrow_mut() = Some(DocumentViewCache {
                buffer_version: version,
                folds_generation: self.folds_generation,
                head_key,
                folds: HashMap::new(),
                diff_markers: HashMap::new(),
            });
            return;
        }
        let mut folds: HashMap<usize, usize> = HashMap::new();
        let provided = self
            .provider_folds
            .as_ref()
            .filter(|(v, lines, _)| *v == version || *lines == rope.len_lines())
            .map(|(_, _, r)| r.clone());
        match provided {
            Some(ranges) => {
                for (start, end) in ranges {
                    let e = folds.entry(start).or_insert(end);
                    *e = (*e).max(end);
                }
            }
            None => {
                let regions = compute_fold_regions(
                    rope.len_lines(),
                    |i| rope.line(i).into(),
                    self.tab_size,
                    self.language.folding_off_side,
                    self.language.folding_markers.as_ref(),
                );
                for r in regions {
                    let e = folds.entry(r.start_line).or_insert(r.end_line);
                    *e = (*e).max(r.end_line);
                }
            }
        }
        let diff_markers = self
            .git_head_text
            .as_deref()
            .map(|head| compute_gutter_diff_markers(head, &self.buffer.text()))
            .unwrap_or_default();
        *self.view_cache.borrow_mut() = Some(DocumentViewCache {
            buffer_version: version,
            folds_generation: self.folds_generation,
            head_key,
            folds,
            diff_markers,
        });
    }

    /// Brings the TextMate cache up to date with the buffer and theme. Returns false without a grammar.
    fn sync_token_cache(&self, theme: &VsCodeTheme) -> bool {
        if self.large_file {
            return false;
        }
        let Some((registry, scope)) = &self.syntax else {
            return false;
        };
        let mut slot = self.token_cache.borrow_mut();
        if slot.is_none() {
            let Some(grammar) = registry.grammar(scope) else {
                return false;
            };
            let initial = grammar.initial_state();
            *slot = Some(TokenizationCache {
                grammar,
                buffer_version: self.buffer.version(),
                theme_name: theme.name.clone(),
                states: vec![initial],
                spans: Vec::new(),
                token_types: Vec::new(),
                tokens_revision: 0,
                token_changes: VecDeque::new(),
                style_cache: HashMap::new(),
                line_count: self.buffer.rope().len_lines(),
                stale: None,
            });
        }
        let cache = slot.as_mut().expect("just initialised");
        let cur_version = self.buffer.version();
        if let Some(first) = self.buffer.first_changed_line_since(cache.buffer_version) {
            // The start state of `first` is still valid; the lines below the edit become a stale tail that is
            // taken over again once re-tokenizing reaches it with the same state (`try_converge`).
            // Dropping tokens is not recorded as a token change: the bracket pair tree keeps what it parsed
            // (VS Code keeps stale tokens too), the text edits reparse the edited lines, and each line
            // records a change when it is tokenized again with different types.
            let new_total = self.buffer.rope().len_lines();
            let stale = self
                .buffer
                .edits_since(cache.buffer_version)
                .and_then(|edits| unchanged_suffix_lines(cache.line_count, new_total, &edits))
                .filter(|&suffix| suffix > 0 && new_total - suffix > first)
                .and_then(|suffix| cache.take_tail(cache.line_count - suffix, new_total - suffix));
            cache.states.truncate(first + 1);
            cache.spans.truncate(first);
            cache.token_types.truncate(first);
            cache.stale = stale;
            cache.line_count = new_total;
            cache.buffer_version = cur_version;
        } else {
            cache.buffer_version = cur_version;
        }
        if cache.theme_name != theme.name {
            cache.theme_name = theme.name.clone();
            cache.spans.clear();
            cache.style_cache.clear();
            cache.stale = None;
        }
        true
    }

    /// Tokenizes `line` (whose start state must be known), storing its spans, `StandardTokenType` runs,
    /// and the next line's state.
    fn tokenize_cached_line(&self, cache: &mut TokenizationCache, line: usize, theme: &VsCodeTheme) {
        let rope = self.buffer.rope();
        let text = line_without_eol(&rope, line);
        let (tokens, next) = cache.grammar.tokenize_line(&text, &cache.states[line], line == 0);
        let spans = spans_from_tokens(&text, &tokens, theme, &mut cache.style_cache);
        let types = token_types_from_tokens(text.len(), &tokens);
        if cache.spans.len() <= line {
            cache.spans.resize(line + 1, None);
        }
        cache.spans[line] = Some(spans);
        if cache.token_types.len() <= line {
            cache.token_types.resize(line + 1, None);
        }
        let types_changed = cache.token_types[line].as_ref() != Some(&types);
        cache.token_types[line] = Some(types);
        if types_changed {
            cache.record_token_change(line..line + 1);
        }
        if cache.states.len() == line + 1 {
            cache.states.push(next);
            cache.try_converge(line + 1);
        } else if cache.states[line + 1] != next {
            // The end state changed (e.g. a `/*` was typed): every following line must be re-tokenized.
            // As above, the following lines record their own changes when they are tokenized again.
            cache.states.truncate(line + 1);
            cache.states.push(next);
            cache.spans.truncate(line + 1);
            cache.token_types.truncate(line + 1);
        }
    }

    /// Advances TextMate tokenization up to `target_line` (inclusive) until `deadline`.
    /// Returns `true` if `target_line` was reached, `false` if the time budget expired first.
    pub(crate) fn advance_tokenization_to(&self, target_line: usize, theme: &VsCodeTheme, deadline: Instant) -> bool {
        let total = self.buffer.rope().len_lines();
        if total == 0 {
            return true;
        }
        let target = target_line.min(total - 1);
        let mut slot = self.token_cache.borrow_mut();
        let Some(cache) = slot.as_mut() else {
            return true;
        };
        while cache.states.len() <= target {
            if Instant::now() > deadline {
                return false;
            }
            let next_line = cache.states.len() - 1;
            self.tokenize_cached_line(cache, next_line, theme);
        }
        if !matches!(cache.spans.get(target), Some(Some(_))) || !matches!(cache.token_types.get(target), Some(Some(_))) {
            if Instant::now() > deadline {
                return false;
            }
            self.tokenize_cached_line(cache, target, theme);
        }
        true
    }

    /// TextMate spans for `line`, advancing the tokenizer until `deadline`.
    /// `None` = the tokenizer has not reached the line yet (the caller uses fallback colors).
    fn textmate_spans(&self, line: usize, theme: &VsCodeTheme, deadline: Instant) -> Option<Vec<HighlightSpan>> {
        let mut slot = self.token_cache.borrow_mut();
        let cache = slot.as_mut()?;
        if let Some(Some(spans)) = cache.spans.get(line) {
            return Some(spans.clone());
        }
        while cache.states.len() <= line {
            if Instant::now() > deadline {
                return None;
            }
            let next_line = cache.states.len() - 1;
            self.tokenize_cached_line(cache, next_line, theme);
        }
        self.tokenize_cached_line(cache, line, theme);
        cache.spans.get(line).cloned().flatten()
    }

    /// Computes only the visible highlighted lines for the current viewport (skipping folded interiors).
    pub fn visible_highlighted_lines(&self, theme: &VsCodeTheme) -> Vec<VisibleLine> {
        self.visible_decorated_lines(theme, &[])
    }

    /// Visible lines with carets, selections and diagnostic squiggles split into `segments`.
    pub fn visible_decorated_lines(&self, theme: &VsCodeTheme, squiggles: &[Squiggle]) -> Vec<VisibleLine> {
        self.visible_lines_with(theme, Decorations { squiggles, ..Default::default() })
    }

    /// Visible lines with carets, selections, squiggles, highlight backgrounds and inlay hints.
    pub fn visible_lines_with(&self, theme: &VsCodeTheme, decorations: Decorations<'_>) -> Vec<VisibleLine> {
        let squiggles = decorations.squiggles;
        self.ensure_view_cache();
        let has_textmate = self.sync_token_cache(theme);
        let deadline = Instant::now() + TOKENIZATION_BUDGET;
        let mut pending = false;

        let cache_ref = self.view_cache.borrow();
        let Some(cache) = cache_ref.as_ref() else {
            return Vec::new();
        };
        let rope = self.buffer.rope();
        let total_lines = rope.len_lines();

        let primary_pos = self.buffer.char_to_position(self.primary_cursor().head);
        let primary_sel = self.primary_cursor().selection_range();
        let bracket_pair = self.matching_brackets();
        let active_find_matches = if self.find_open && !self.find_query.is_empty() {
            Some(self.find_matches().0)
        } else {
            None
        };
        let find_scope = if self.find_open && self.find_options.find_in_selection {
            self.find_selection_scope.clone()
        } else {
            None
        };
        let find_scope_bg = theme.color_or("editor.findRangeHighlightBackground", Rgba::new(0x3A, 0x3D, 0x41, 0x66));
        let snippet_bg = theme.color_or("editor.snippetTabstopHighlightBackground", Rgba::new(0x7C, 0x7C, 0x7C, 0x4D));
        let whitespace_color = theme.color_or("editorWhitespace.foreground", Rgba::new(0x86, 0x86, 0x86, 0x70));
        let mut out = Vec::with_capacity(self.visible_line_count);
        let mut line_idx = self.scroll_top_line.min(total_lines.saturating_sub(1));
        let mut skip_rows = self.scroll_top_row;
        let mut wrap_inlays = self.wrap_inlays.borrow_mut();
        wrap_inlays.clear();

        // Pre-tokenize the viewport (and spend a small background slice below it when bracket pair
        // colorization is active) BEFORE the render loop so `BracketPairsTree` syncs at most once per frame.
        if has_textmate && total_lines > 0 {
            let mut probe = line_idx;
            let mut vis_count = 0usize;
            let mut last_visible = line_idx;
            while probe < total_lines && vis_count < self.visible_line_count {
                last_visible = probe;
                vis_count += 1;
                let fold_end = cache.folds.get(&probe).copied();
                if self.folded_start_lines.contains(&probe)
                    && let Some(end) = fold_end
                {
                    probe = end + 1;
                } else {
                    probe += 1;
                }
            }
            // Only up to the last visible line: the nesting of a visible bracket depends on the lines above it,
            // which are tokenized first, so tokenizing the rest of the document would only cost frames.
            if !self.advance_tokenization_to(last_visible, theme, deadline) {
                pending = true;
            }
        }

        while line_idx < total_lines && out.len() < self.visible_line_count {
            let fold_end = cache.folds.get(&line_idx).copied();
            let is_folded = self.folded_start_lines.contains(&line_idx) && fold_end.is_some();

            let raw_line = line_without_eol(&rope, line_idx);
            let mut spans = if self.large_file {
                vec![HighlightSpan {
                    byte_range: 0..raw_line.len(),
                    text: raw_line.clone(),
                    scope: "source".to_string(),
                    color: theme.color_or("editor.foreground", sabicode_theme::Rgba::new(0xCC, 0xCC, 0xCC, 0xFF)),
                    italic: false,
                    bold: false,
                }]
            } else {
                match has_textmate.then(|| self.textmate_spans(line_idx, theme, deadline)) {
                    Some(Some(s)) => s,
                    Some(None) => {
                        pending = true;
                        highlight_line(&raw_line, &self.language.id, theme)
                    }
                    None => highlight_line(&raw_line, &self.language.id, theme),
                }
            };
            if is_folded {
                let start = raw_line.len();
                spans.push(HighlightSpan {
                    byte_range: start..start + 6,
                    text: " ... }".to_string(),
                    scope: "meta.folded".to_string(),
                    color: theme.color_or("editor.foreground", sabicode_theme::Rgba::new(0xCC, 0xCC, 0xCC, 0xFF)),
                    italic: false,
                    bold: false,
                });
            }

            let is_active = primary_pos.line == line_idx;
            let cursor_col = is_active.then_some(primary_pos.character_utf16);

            // Decorations, in line-local chars.
            let line_start = rope.line_to_char(line_idx);
            let line_len = raw_line.chars().count();
            let line_end = line_start + line_len;
            let mut carets = Vec::new();
            let mut selections = Vec::new();
            let mut eol_selected = false;
            let total_chars = rope.len_chars();
            for c in &self.cursors {
                let head = c.head.min(total_chars);
                let anchor = c.anchor.min(total_chars);
                if (line_start..=line_end).contains(&head) {
                    carets.push(head - line_start);
                }
                let r = if head <= anchor { head..anchor } else { anchor..head };
                if !r.is_empty() && r.start <= line_end && r.end > line_start {
                    let s = r.start.max(line_start) - line_start;
                    let e = r.end.min(line_end) - line_start;
                    if e > s {
                        selections.push(s..e);
                    }
                    if r.end > line_end && line_idx + 1 < total_lines {
                        eol_selected = true;
                    }
                }
            }
            let line_squiggles: Vec<(Range<usize>, Rgba)> = squiggles
                .iter()
                .filter(|q| q.start.line <= line_idx && line_idx <= q.end.line)
                .filter_map(|q| {
                    let mut s = if q.start.line == line_idx {
                        utf16_col_to_char(&raw_line, q.start.character_utf16)
                    } else {
                        0
                    };
                    let mut e = if q.end.line == line_idx {
                        utf16_col_to_char(&raw_line, q.end.character_utf16)
                    } else {
                        line_len
                    };
                    // Empty ranges still get a visible squiggle (one char; the last one at end of line).
                    if e <= s {
                        if line_len == 0 {
                            return None;
                        }
                        s = s.min(line_len - 1);
                        e = s + 1;
                    }
                    Some((s..e, q.color))
                })
                .collect();
            let to_chars = |start: &Position, end: &Position| -> Range<usize> {
                let s = if start.line == line_idx { utf16_col_to_char(&raw_line, start.character_utf16) } else { 0 };
                let e = if end.line == line_idx { utf16_col_to_char(&raw_line, end.character_utf16) } else { line_len };
                s..e
            };
            let mut backgrounds: Vec<(Range<usize>, Rgba)> = decorations
                .highlights
                .iter()
                .filter(|h| h.start.line <= line_idx && line_idx <= h.end.line)
                .map(|h| (to_chars(&h.start, &h.end), h.color))
                .filter(|(r, _)| r.end > r.start)
                .collect();
            if let Some(scope) = &find_scope
                && scope.start < line_end
                && scope.end > line_start
            {
                let s = scope.start.max(line_start) - line_start;
                let e = scope.end.min(line_end) - line_start;
                if e > s {
                    backgrounds.push((s..e, find_scope_bg));
                }
            }
            for r in self.snippet_highlight_ranges() {
                if r.start < line_end && r.end > line_start {
                    let s = r.start.max(line_start) - line_start;
                    let e = r.end.min(line_end) - line_start;
                    if e > s {
                        backgrounds.push((s..e, snippet_bg));
                    }
                }
            }
            let mut line_find_matches: Vec<(Range<usize>, bool)> = Vec::new();
            if let Some(matches) = &active_find_matches {
                // Binary search to first match whose end > line_start
                let first = matches.partition_point(|r| r.end <= line_start);
                for r in &matches[first..] {
                    if r.start >= line_end {
                        break;
                    }
                    let s = r.start.max(line_start) - line_start;
                    let e = r.end.min(line_end) - line_start;
                    if e > s {
                        line_find_matches.push((s..e, *r == primary_sel));
                    }
                }
            }
            let mut inlays: Vec<(usize, String, Rgba, Rgba)> = decorations
                .inlays
                .iter()
                .filter(|i| i.position.line == line_idx)
                .map(|i| (utf16_col_to_char(&raw_line, i.position.character_utf16).min(line_len), i.text.clone(), i.color, i.background))
                .collect();
            inlays.sort_by_key(|i| i.0);
            if self.wrap.is_some() && !inlays.is_empty() {
                wrap_inlays.insert(line_idx, inlays.iter().map(|i| (i.0, i.1.clone())).collect());
            }
            let mut foregrounds: Vec<ForegroundRun> = decorations
                .foregrounds
                .iter()
                .filter(|f| f.start.line == line_idx)
                .map(|f| (to_chars(&f.start, &f.end), f.color, f.italic, f.bold))
                .filter(|(r, ..)| r.end > r.start)
                .collect();
            foregrounds.extend(self.bracket_color_overrides_with_deadline(line_idx, theme, false));
            let mut bracket_matches = Vec::new();
            if let Some((b1, b2)) = bracket_pair {
                for b in [b1, b2] {
                    if b >= line_start && b < line_end {
                        bracket_matches.push(b - line_start);
                    }
                }
            }
            let line_ime = self
                .ime_marked_range
                .as_ref()
                .filter(|r| r.start < line_end && r.end > line_start)
                .map(|r| (r.start.max(line_start) - line_start)..(r.end.min(line_end) - line_start))
                .filter(|r| !r.is_empty());
            let whitespace_ranges = compute_whitespace_ranges(&raw_line, self.render_whitespace, &selections);
            let deco = LineDecorations {
                carets: carets.clone(),
                selections,
                squiggles: line_squiggles,
                backgrounds,
                inlays,
                foregrounds,
                bracket_matches,
                find_matches: line_find_matches,
                ime_marked: line_ime,
                whitespace_ranges,
                whitespace_color: Some(whitespace_color),
            };
            let segments = build_segments(&spans, &deco, self.tab_size);
            // A caret at the end of the line is drawn before trailing virtual text instead.
            let caret_at_end = carets.contains(&line_len) && !segments.iter().any(|s| s.inlay && s.caret_before);

            let line = VisibleLine {
                line_number: line_idx + 1,
                line_index: line_idx,
                is_active_line: is_active,
                is_fold_start: fold_end.is_some(),
                is_folded,
                cursor_column: cursor_col,
                gutter_diff: cache.diff_markers.get(&line_idx).copied(),
                spans,
                segments,
                caret_at_end,
                eol_selected,
                wrap_row: 0,
                row_start: 0,
                row_indent: 0,
                last_row: true,
                indent_guides: Vec::new(),
            };
            let breaks = self.wrap.and_then(|config| {
                let drawn: Vec<char> = line.segments.iter().flat_map(|s| s.text.chars()).collect();
                wrap::compute_line_breaks(&drawn, self.tab_size, config)
            });
            match breaks {
                None => {
                    skip_rows = 0;
                    out.push(line);
                }
                Some(breaks) => {
                    let rows = breaks.row_count();
                    for row in skip_rows.min(rows - 1)..rows {
                        if out.len() >= self.visible_line_count {
                            break;
                        }
                        let range = breaks.row_range(row);
                        let last = row + 1 == rows;
                        out.push(VisibleLine {
                            line_number: line.line_number,
                            line_index: line.line_index,
                            is_active_line: line.is_active_line,
                            is_fold_start: line.is_fold_start,
                            is_folded: line.is_folded,
                            cursor_column: line.cursor_column,
                            gutter_diff: line.gutter_diff,
                            segments: slice_segments(&line.segments, range.clone()),
                            spans: if row == 0 { line.spans.clone() } else { Vec::new() },
                            caret_at_end: last && line.caret_at_end,
                            eol_selected: last && line.eol_selected,
                            wrap_row: row,
                            row_start: range.start,
                            row_indent: if row == 0 { 0 } else { breaks.indent },
                            last_row: last,
                            indent_guides: Vec::new(),
                        });
                    }
                    skip_rows = 0;
                }
            }

            match fold_end {
                Some(end) if is_folded => line_idx = end + 1,
                _ => line_idx += 1,
            }
        }
        let vis_indices: Vec<usize> = out.iter().filter(|l| l.wrap_row == 0).map(|l| l.line_index).collect();
        let guides = editing::compute_indent_guides(&rope, &vis_indices, primary_pos.line, self.tab_size);
        for vline in &mut out {
            if vline.wrap_row == 0
                && let Some(g) = guides.get(&vline.line_index)
            {
                vline.indent_guides = g.clone();
            }
        }
        self.tokenization_pending.set(pending);
        out
    }
}

/// Cuts drawn segments to `range` (drawn columns), keeping a caret only where a segment starts.
fn slice_segments(segments: &[LineSegment], range: Range<usize>) -> Vec<LineSegment> {
    let mut out = Vec::new();
    let mut pos = 0;
    for seg in segments {
        let len = seg.text.chars().count();
        let (s, e) = (pos, pos + len);
        pos = e;
        if e <= range.start || s >= range.end {
            continue;
        }
        let a = range.start.max(s) - s;
        let b = range.end.min(e) - s;
        let mut piece = seg.clone();
        if a > 0 || b < len {
            piece.text = seg.text.chars().skip(a).take(b - a).collect();
        }
        if a > 0 {
            piece.caret_before = false;
        }
        out.push(piece);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn rust_tab(text: &str) -> EditorTab {
        let reg = SyntaxRegistry::new();
        EditorTab::new_untitled("lib.rs", text, reg.detect_language("lib.rs"))
    }

    #[test]
    fn conflict_start_marker_is_found_across_rope_chunks() {
        // Every offset around the first chunk boundaries, so some markers straddle two chunks.
        let tail = "x".repeat(4000);
        for pad in 900..1100 {
            let head = "x".repeat(pad);
            assert!(rope_contains_conflict_start(&ropey::Rope::from_str(&format!("{head}<<<<<<< HEAD
{tail}"))));
            assert!(!rope_contains_conflict_start(&ropey::Rope::from_str(&format!("{head}<<<<<< x <<
{tail}"))));
        }
    }

    #[test]
    fn tokenization_converges_after_an_edit_and_matches_a_fresh_run() {
        let mut reg = SyntaxRegistry::new();
        reg.scan_vscode_extensions_dir(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions"));
        let theme = VsCodeTheme::dark_modern_default();
        let src: String = (0..400).map(|i| format!("fn f{i}() {{ let s = \"x\"; }}\n")).collect();
        let lang = reg.language_by_id("rust");
        let mut tab = EditorTab::new_untitled("a.rs", &src, lang.clone());
        tab.attach_syntax(&reg);
        let far = Instant::now() + Duration::from_secs(30);
        let spans_of = |t: &EditorTab| {
            let last = t.buffer.rope().len_lines() - 1;
            assert!(t.advance_tokenization_to(last, &theme, Instant::now() + Duration::from_secs(30)));
            let c = t.token_cache.borrow();
            let c = c.as_ref().unwrap();
            (c.spans.iter().map(|s| s.as_ref().map(|v| v.iter().map(|x| (x.text.clone(), x.scope.clone())).collect::<Vec<_>>())).collect::<Vec<_>>(), c.token_types.clone())
        };
        tab.sync_token_cache(&theme);
        assert!(tab.advance_tokenization_to(399, &theme, far));
        // Typing on line 100: the tail is taken over right after the edited line.
        let at = tab.buffer.rope().line_to_char(100);
        tab.buffer.apply_edits(vec![TextEdit { range: at..at, new_text: "let x = 1;\n".into() }]);
        tab.sync_token_cache(&theme);
        assert!(tab.advance_tokenization_to(102, &theme, far));
        assert!(tab.token_cache.borrow().as_ref().unwrap().states.len() > 400, "the stale tail was not reused");
        let fresh = |t: &EditorTab| {
            let mut f = EditorTab::new_untitled("a.rs", &t.buffer.text(), lang.clone());
            f.attach_syntax(&reg);
            f.sync_token_cache(&theme);
            spans_of(&f)
        };
        assert!(spans_of(&tab) == fresh(&tab));
        // Opening a block comment changes every following line; closing it converges again.
        let at = tab.buffer.rope().line_to_char(50);
        tab.buffer.apply_edits(vec![TextEdit { range: at..at, new_text: "/*".into() }]);
        tab.sync_token_cache(&theme);
        assert!(spans_of(&tab) == fresh(&tab));
        tab.buffer.apply_edits(vec![TextEdit { range: at..at + 2, new_text: String::new() }]);
        tab.sync_token_cache(&theme);
        assert!(spans_of(&tab) == fresh(&tab));
    }

    #[test]
    fn test_multi_cursor_find_and_viewport_folding() {
        let theme = VsCodeTheme::dark_modern_default();
        let mut tab = rust_tab("fn demo() {\n    let value = 1;\n    let value = 2;\n}\n");

        // Find "value"
        tab.find_query = "value".into();
        assert!(tab.find_next());
        assert_eq!(tab.cursors.len(), 1);

        // Ctrl+D adds second cursor on the next "value"
        tab.add_cursor_next_occurrence();
        assert_eq!(tab.cursors.len(), 2);

        // Typing replaces both occurrences simultaneously!
        tab.insert_text("count");
        assert!(tab.buffer.text().contains("let count = 1;\n    let count = 2;"));

        // Fold line 0 (`fn demo() { ... }`)
        tab.toggle_fold_at_line(0);
        let vis = tab.visible_highlighted_lines(&theme);
        // Indentation folding (VS Code's `indentRangeProvider`) hides lines 1..=2; the closing `}` stays visible.
        assert_eq!(vis.len(), 3);
        assert!(vis[0].is_folded);
    }

    #[test]
    fn test_multi_cursor_edits_with_length_change_keep_cursors_aligned() {
        let mut tab = rust_tab("a = x;\nb = x;\nc = x;\n");
        tab.find_query = "x".into();
        tab.find_next();
        tab.add_cursor_next_occurrence();
        tab.add_cursor_next_occurrence();
        assert_eq!(tab.cursors.len(), 3);

        tab.insert_text("long_name");
        assert_eq!(tab.buffer.text(), "a = long_name;\nb = long_name;\nc = long_name;\n");
        // Every caret sits right after its own replacement.
        tab.insert_text("!");
        assert_eq!(tab.buffer.text(), "a = long_name!;\nb = long_name!;\nc = long_name!;\n");
        tab.backspace();
        tab.backspace();
        assert_eq!(tab.buffer.text(), "a = long_nam;\nb = long_nam;\nc = long_nam;\n");
    }

    #[test]
    fn test_textmate_highlighting_tracks_multiline_state_across_edits() {
        let mut reg = SyntaxRegistry::new();
        reg.scan_vscode_extensions_dir(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions"),
        );
        let theme = VsCodeTheme::load_from_file(
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../reference/vscode/extensions/theme-defaults/themes/dark_modern.json"),
        )
        .unwrap();
        let path = std::env::temp_dir().join(format!("sabicode_tm_{}.rs", std::process::id()));
        std::fs::write(&path, "fn a() {}\nlet x = 1;\nlet y = 2;\n").unwrap();
        let mut tab = EditorTab::open_file(&path, &reg).unwrap();
        let _ = std::fs::remove_file(&path);

        let comment_color = |tab: &EditorTab, line: usize| {
            let lines = tab.visible_highlighted_lines(&theme);
            let l = &lines[line];
            l.spans.iter().find(|s| s.text.contains('x') || s.text.contains('y')).map(|s| s.scope.clone())
        };
        assert!(!comment_color(&tab, 1).unwrap_or_default().contains("comment"));

        // Typing `/*` on line 0 turns the following lines into a block comment (multi-line state).
        tab.cursors = vec![Cursor::new(9)];
        tab.insert_text(" /*");
        assert!(comment_color(&tab, 1).unwrap().contains("comment.block"));
        assert!(comment_color(&tab, 2).unwrap().contains("comment.block"));
        assert!(!tab.tokenization_pending());

        // Undo restores normal highlighting below.
        tab.undo();
        assert!(!comment_color(&tab, 2).unwrap_or_default().contains("comment"));
    }

    #[test]
    fn test_crlf_is_a_single_caret_stop() {
        let mut tab = rust_tab("ab\r\ncd");
        tab.cursors = vec![Cursor::new(4)]; // start of "cd"
        tab.backspace();
        assert_eq!(tab.buffer.text(), "abcd");

        let mut tab = rust_tab("ab\r\ncd");
        tab.cursors = vec![Cursor::new(2)];
        tab.move_right();
        assert_eq!(tab.primary_cursor().head, 4);
        tab.move_left();
        assert_eq!(tab.primary_cursor().head, 2);
    }

    #[test]
    fn test_toggle_comment_block_and_undo_cursor() {
        let mut tab = rust_tab("fn a() {\n    one();\n    two();\n}\n");
        // Select lines 1..=2
        tab.cursors = vec![Cursor { anchor: 9, head: 30 }];
        tab.toggle_line_comment();
        assert_eq!(tab.buffer.text(), "fn a() {\n    // one();\n    // two();\n}\n");
        tab.toggle_line_comment();
        assert_eq!(tab.buffer.text(), "fn a() {\n    one();\n    two();\n}\n");

        // `//x` without a space is still recognised as commented.
        let mut tab = rust_tab("//x\n");
        tab.toggle_line_comment();
        assert_eq!(tab.buffer.text(), "x\n");

        let mut tab = rust_tab("hello");
        tab.cursors = vec![Cursor::new(5)];
        tab.insert_text(" world");
        assert!(tab.undo());
        assert_eq!(tab.buffer.text(), "hello");
        assert!(tab.primary_cursor().head <= tab.buffer.len_chars());
    }

    #[test]
    fn test_home_end_delete() {
        let mut tab = rust_tab("    let x = 1;\r\nab");
        tab.cursors = vec![Cursor::new(8)];
        tab.move_home(false);
        assert_eq!(tab.primary_cursor().head, 4, "smart home -> first non-whitespace");
        tab.move_home(false);
        assert_eq!(tab.primary_cursor().head, 0, "second Home -> column 0");
        tab.move_end(false);
        assert_eq!(tab.primary_cursor().head, 14, "End stops before CRLF");
        tab.move_home(true);
        assert_eq!(tab.primary_cursor().selection_range(), 4..14, "Shift+Home selects");

        // Delete at end of line joins the next line (CRLF removed as one unit).
        tab.cursors = vec![Cursor::new(14)];
        tab.delete_forward();
        assert_eq!(tab.buffer.text(), "    let x = 1;ab");
        tab.delete_forward();
        assert_eq!(tab.buffer.text(), "    let x = 1;b");
        // Delete at end of document is a no-op.
        tab.move_document_edge(true, false);
        tab.delete_forward();
        assert_eq!(tab.buffer.text(), "    let x = 1;b");
        tab.move_document_edge(false, true);
        assert_eq!(tab.primary_cursor().selection_range(), 0..15);
        tab.delete_forward();
        assert_eq!(tab.buffer.text(), "");
    }

    #[test]
    fn test_segments_split_at_caret_selection_and_squiggle() {
        let theme = VsCodeTheme::dark_modern_default();
        let mut tab = rust_tab("let abc = 1;\nx\n");
        tab.visible_line_count = 10;
        // Select "abc" (4..7), caret at 7.
        tab.cursors = vec![Cursor { anchor: 4, head: 7 }];
        let red = Rgba::new(0xF1, 0x4C, 0x4C, 0xFF);
        let squiggles = [Squiggle {
            start: Position::new(0, 10),
            end: Position::new(0, 11),
            color: red,
        }];
        let lines = tab.visible_decorated_lines(&theme, &squiggles);
        let l0 = &lines[0];
        let joined: String = l0.segments.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(joined, "let abc = 1;");
        let sel: String = l0.segments.iter().filter(|s| s.selected).map(|s| s.text.as_str()).collect();
        assert_eq!(sel, "abc");
        let sq: String = l0.segments.iter().filter(|s| s.squiggle.is_some()).map(|s| s.text.as_str()).collect();
        assert_eq!(sq, "1");
        let caret_seg = l0.segments.iter().find(|s| s.caret_before).unwrap();
        assert!(caret_seg.text.starts_with(' '));
        assert!(!l0.caret_at_end && !l0.eol_selected);

        // Selection across the line break.
        tab.cursors = vec![Cursor { anchor: 8, head: 14 }];
        let lines = tab.visible_decorated_lines(&theme, &[]);
        assert!(lines[0].eol_selected);
        assert!(lines[1].caret_at_end);
        assert!(lines[1].segments.iter().all(|s| s.selected));
    }

    #[test]
    fn test_word_wrap_rows_movement_and_reveal() {
        let theme = VsCodeTheme::dark_modern_default();
        let mut tab = rust_tab("alpha beta gamma delta\nx\n");
        tab.visible_line_count = 10;
        tab.wrap = Some(WrapConfig { column: 12, indent: WrappingIndent::Same });
        let lines = tab.visible_highlighted_lines(&theme);
        let rows: Vec<String> = lines.iter().map(|l| l.segments.iter().map(|s| s.text.as_str()).collect()).collect();
        assert_eq!(rows, vec!["alpha beta ", "gamma delta", "x", ""]);
        assert_eq!((lines[1].line_index, lines[1].wrap_row, lines[1].row_start), (0, 1, 11));
        assert!(!lines[0].last_row && lines[1].last_row);

        // Down and up move by rows, keeping the column.
        tab.cursors = vec![Cursor::new(2)];
        tab.move_down();
        assert_eq!(tab.primary_cursor().head, 13);
        tab.move_down();
        assert_eq!(tab.primary_cursor().head, 24, "end of the short line below");
        tab.move_up();
        assert_eq!(tab.primary_cursor().head, 12);
        assert_eq!(tab.char_at_row_x(0, 1, 3.2), 14);

        // Revealing a row below the screen scrolls by rows.
        tab.visible_line_count = 2;
        tab.cursors = vec![Cursor::new(23)];
        tab.ensure_primary_cursor_visible();
        assert_eq!((tab.scroll_top_line, tab.scroll_top_row), (0, 1));
        let lines = tab.visible_highlighted_lines(&theme);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].segments.iter().map(|s| s.text.as_str()).collect::<String>(), "gamma delta");
    }

    #[test]
    fn test_typing_is_undone_as_a_unit_like_vscode() {
        let mut tab = rust_tab("");
        for ch in "hello world".chars() {
            tab.insert_text(&ch.to_string());
        }
        assert_eq!(tab.buffer.text(), "hello world");
        // Word-sized steps: a stop before the first space (`hello| world`), the space joins the next word.
        tab.undo();
        assert_eq!(tab.buffer.text(), "hello");
        assert_eq!(tab.primary_cursor().head, 5);
        tab.undo();
        assert_eq!(tab.buffer.text(), "");
        assert_eq!(tab.primary_cursor().head, 0);

        // A cursor move starts a new undo step.
        let mut tab = rust_tab("");
        for ch in "abc".chars() {
            tab.insert_text(&ch.to_string());
        }
        tab.move_left();
        tab.move_right();
        tab.insert_text("d");
        tab.undo();
        assert_eq!(tab.buffer.text(), "abc");

        // Typing then deleting are separate steps; consecutive backspaces group.
        let mut tab = rust_tab("");
        for ch in "abcd".chars() {
            tab.insert_text(&ch.to_string());
        }
        tab.backspace();
        tab.backspace();
        assert_eq!(tab.buffer.text(), "ab");
        tab.undo();
        assert_eq!(tab.buffer.text(), "abcd");
        assert_eq!(tab.primary_cursor().head, 4);
        tab.undo();
        assert_eq!(tab.buffer.text(), "");
        tab.redo();
        assert_eq!(tab.buffer.text(), "abcd");
    }

    #[test]
    fn test_share_view_syncs_buffer_and_detects_disk_conflict() {
        let reg = SyntaxRegistry::new();
        let path = std::env::temp_dir().join(format!("sabicode_conflict_{}.rs", std::process::id()));
        std::fs::write(&path, "let a = 1;\n").unwrap();
        let left = EditorTab::open_file(&path, &reg).unwrap();
        let mut right = left.share_view();
        assert_ne!(left.id, right.id, "split view gets a fresh tab id");
        assert!(left.buffer.ptr_eq(&right.buffer));

        // Typing in right updates left immediately and marks both dirty.
        right.cursors = vec![Cursor::new(10)];
        right.insert_text(" // edit");
        assert_eq!(left.buffer.text(), "let a = 1; // edit\n");
        assert!(left.is_dirty() && right.is_dirty());
        assert_eq!(left.check_disk_conflict(), None);

        // External write changes length -> DiskConflict::Modified detected!
        std::fs::write(&path, "let a = 999999;\n").unwrap();
        assert_eq!(left.check_disk_conflict(), Some(DiskConflict::Modified));

        // External delete -> DiskConflict::Deleted detected!
        let _ = std::fs::remove_file(&path);
        assert_eq!(left.check_disk_conflict(), Some(DiskConflict::Deleted));
    }

    #[test]
    fn test_share_split_view_preserves_staged_and_working_tree_diffs() {
        // 1. Staged (read-only) diff stays read-only when split.
        let mut staged = rust_tab("fn staged() {}\n");
        staged.title = "lib.rs (Index)".into();
        staged.diff = Some(DiffViewState::new("HEAD", "Index (Staged)", "fn old() {}\n".into(), None, true));
        let staged_split = staged.share_split_view();
        assert_ne!(staged.id, staged_split.id);
        assert!(staged.buffer.ptr_eq(&staged_split.buffer));
        assert_eq!(staged_split.title, "lib.rs (Index)");
        assert!(staged_split.diff.as_ref().is_some_and(|d| d.modified_readonly));

        // 2. Working-tree diff stays a live 2-way diff when split, with shared buffer & independent scroll/inline state.
        let mut wt = rust_tab("fn v1() {}\n");
        wt.title = "lib.rs (Working Tree)".into();
        wt.diff = Some(DiffViewState::new("HEAD / Index", "Working Tree", "fn base() {}\n".into(), Some("src/lib.rs".into()), false));
        let mut wt_split = wt.share_split_view();
        assert!(wt_split.diff.as_ref().is_some_and(|d| !d.modified_readonly));
        wt_split.diff.as_mut().unwrap().inline_mode = true;
        assert!(!wt.diff.as_ref().unwrap().inline_mode, "split diff has independent view mode");

        // Editing the modified buffer in one split pane updates the diff model of both panes.
        wt_split.cursors = vec![Cursor::new(11)];
        wt_split.insert_text("fn v2() {}\n");
        let m_left = wt.diff.as_ref().unwrap().model(&wt.buffer);
        let m_right = wt_split.diff.as_ref().unwrap().model(&wt_split.buffer);
        assert_eq!(m_left.mod_lines, m_right.mod_lines);
        assert!(m_left.mod_lines.iter().any(|l| l == "fn v2() {}"));
    }
}

#[cfg(test)]
mod decoration_tests {
    use super::*;

    #[test]
    fn test_inlays_and_highlights_split_segments() {
        let theme = VsCodeTheme::dark_modern_default();
        let mut tab = tests::rust_tab("let x = add(1, 2);\n");
        tab.visible_line_count = 10;
        let c = Rgba::new(1, 2, 3, 255);
        let inlays = [InlayText { position: Position::new(0, 12), text: "a: ".into(), color: c, background: c }];
        let highlights = [RangeHighlight { start: Position::new(0, 4), end: Position::new(0, 5), color: c }];
        let lines = tab.visible_lines_with(&theme, Decorations { inlays: &inlays, highlights: &highlights, ..Default::default() });
        let segs = &lines[0].segments;
        let text: String = segs.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(text, "let x = add(a: 1, 2);");
        let hint = segs.iter().find(|s| s.inlay).unwrap();
        assert_eq!(hint.text, "a: ");
        let x = segs.iter().find(|s| s.text == "x").unwrap();
        assert_eq!(x.background, Some(c));
        // Clicking on the hint lands on the char it precedes; after it, columns shift back by its width.
        let line = "let x = add(1, 2);";
        assert_eq!(char_column_at_visual_with_inlays(line, 13.0, 4, &[(12, 3)]), 12);
        assert_eq!(char_column_at_visual_with_inlays(line, 16.2, 4, &[(12, 3)]), 13);
        assert_eq!(char_column_at_visual_with_inlays(line, 4.2, 4, &[(12, 3)]), 4);
    }

    #[test]
    fn word_wrap_home_end_and_visible_row_offset_with_folding() {
        // 1. Visual-row Home/End on a wrapped line
        let mut tab = tests::rust_tab("    alpha beta gamma delta\n");
        tab.wrap = Some(WrapConfig { column: 13, indent: WrappingIndent::Same });
        // Place caret in middle of row 1 ("beta ")
        let beta_pos = "    alpha be".len();
        tab.cursors = vec![Cursor::new(beta_pos)];
        tab.move_home(false);
        // First Home stops at start of row 1 ("beta"), not column 0.
        assert_eq!(tab.primary_cursor().head, "    alpha ".len());
        tab.move_home(false);
        // Second Home jumps to smart first non-whitespace of the logical line.
        assert_eq!(tab.primary_cursor().head, 4);

        // From row 0 ("    alpha "), first End stops at end of row 0, second End jumps to logical line end.
        tab.move_end(false);
        let row0_end = tab.primary_cursor().head;
        assert!(row0_end < "    alpha beta gamma delta".len(), "first End should stay on row 0: {row0_end}");
        tab.move_end(false);
        assert_eq!(tab.primary_cursor().head, "    alpha beta gamma delta".len());

        // 2. visible_row_offset_of skips folded lines and counts wrapped rows
        let src = "fn folded() {\n    line1();\n    line2();\n}\n    alpha beta gamma delta\nfinal_line\n";
        let mut tab2 = tests::rust_tab(src);
        tab2.visible_line_count = 30;
        tab2.wrap = Some(WrapConfig { column: 13, indent: WrappingIndent::Same });
        tab2.toggle_fold_at_line(0); // hides lines 1..=2; the closing `}` stays on row 1
        // Line 4 ("    alpha beta gamma delta") starts at viewport row 2 and wraps into 4 rows.
        let line4_start = tab2.buffer.rope().line_to_char(4);
        assert_eq!(tab2.visible_row_offset_of(line4_start).map(|(r, _)| r), Some(2));
        let line4_row1 = line4_start + "    alpha ".len();
        assert_eq!(tab2.visible_row_offset_of(line4_row1).map(|(r, _)| r), Some(3));
        // Line 5 ("final_line") sits right below the 4 wrapped rows of line 4 ("    alpha ", "beta ", "gamma ", "delta") -> viewport row 6.
        let line5_start = tab2.buffer.rope().line_to_char(5);
        assert_eq!(tab2.visible_row_offset_of(line5_start).map(|(r, _)| r), Some(6));
    }
}
