//! Soft wrapping (`editor.wordWrap`): where a line breaks into rows.
//!
//! Ported from `reference/vscode/src/vs/editor/common/viewModel/monospaceLineBreaksComputer.ts`
//! (`createLineBreaks`, `canBreak`, `computeWrappedTextIndentLength`) with the default
//! `editor.wordWrapBreakBeforeCharacters` / `editor.wordWrapBreakAfterCharacters` and `editor.wordBreak: normal`.
//! The editor draws every character in one cell (tabs up to the next tab stop), so widths are columns.
//!
//! A line's "view text" is its characters with the inlay hints of the line injected where they are drawn
//! (`LineInjectedText.applyInjectedText`): rows break inside it, and its offsets map back to the line.

/// `editor.wrappingIndent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WrappingIndent {
    None,
    Same,
    Indent,
    DeepIndent,
}

impl WrappingIndent {
    pub fn from_setting(value: &str) -> Self {
        match value {
            "none" => Self::None,
            "indent" => Self::Indent,
            "deepIndent" => Self::DeepIndent,
            _ => Self::Same,
        }
    }
}

/// Wrapping in effect for an editor: the column rows break at and the indent of continuation rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrapConfig {
    pub column: usize,
    pub indent: WrappingIndent,
}

/// Rows of one wrapped line (`ModelLineProjectionData`). Row `k` covers view text
/// `offsets[k - 1]..offsets[k]` (from 0 for the first row) and visible columns `columns[k - 1]..columns[k]`;
/// rows after the first are drawn `indent` columns in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineBreaks {
    pub offsets: Vec<usize>,
    pub columns: Vec<usize>,
    pub indent: usize,
}

impl LineBreaks {
    pub fn row_count(&self) -> usize {
        self.offsets.len()
    }

    /// View text range of row `row`.
    pub fn row_range(&self, row: usize) -> std::ops::Range<usize> {
        let start = if row == 0 { 0 } else { self.offsets[row - 1] };
        start..self.offsets[row]
    }

    /// Visible columns where row `row` starts and ends.
    pub fn row_columns(&self, row: usize) -> (usize, usize) {
        let start = if row == 0 { 0 } else { self.columns[row - 1] };
        (start, self.columns[row])
    }

    /// Row showing view offset `offset` (a break offset starts the next row; the line end is on the last row).
    pub fn row_of_offset(&self, offset: usize) -> usize {
        let last = self.offsets.len() - 1;
        self.offsets[..last].iter().take_while(|&&o| o <= offset).count()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CharClass {
    None,
    BreakBefore,
    BreakAfter,
    BreakIdeographic,
}

/// `editor.wordWrapBreakBeforeCharacters` default.
const BREAK_BEFORE: &str = "([{‘“〈《「『【〔（［｛｢£¥＄￡￥+＋";
/// `editor.wordWrapBreakAfterCharacters` default.
const BREAK_AFTER: &str = " \t})]?|/&.,;¢°′″‰℃、。｡､￠，．：；？！％・･ゝゞヽヾーァィゥェォッャュョヮヵヶぁぃぅぇぉっゃゅょゎゕゖㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ々〻ｧｨｩｪｫｬｭｮｯｰ”〉》」』】〕）］｝｣";

/// `WrappingCharacterClassifier.get`.
fn classify(ch: char) -> CharClass {
    let code = ch as u32;
    if code >= 256 && ((0x3040..=0x30FF).contains(&code) || (0x3400..=0x4DBF).contains(&code) || (0x4E00..=0x9FFF).contains(&code)) {
        return CharClass::BreakIdeographic;
    }
    if BREAK_AFTER.contains(ch) {
        CharClass::BreakAfter
    } else if BREAK_BEFORE.contains(ch) {
        CharClass::BreakBefore
    } else {
        CharClass::None
    }
}

/// `canBreak` (Kinsoku Shori: no break after an opening bracket or before a closing one), `wordBreak: normal`.
fn can_break(prev_class: CharClass, ch: char, class: CharClass) -> bool {
    ch != ' '
        && ((prev_class == CharClass::BreakAfter && class != CharClass::BreakAfter)
            || (prev_class != CharClass::BreakBefore && class == CharClass::BreakBefore)
            || (prev_class == CharClass::BreakIdeographic && class != CharClass::BreakAfter)
            || (class == CharClass::BreakIdeographic && prev_class != CharClass::BreakBefore))
}

fn char_width(ch: char, visible_column: usize, tab_size: usize) -> usize {
    if ch == '\t' { tab_size - visible_column % tab_size } else { 1 }
}

/// Columns a full-width character takes (`columnsForFullWidthChar`), for the indent check only.
const FULL_WIDTH_COLUMNS: usize = 2;

/// `computeWrappedTextIndentLength`.
fn wrapped_text_indent_length(text: &[char], tab_size: usize, first_line_break_column: usize, indent: WrappingIndent) -> usize {
    if indent == WrappingIndent::None {
        return 0;
    }
    let Some(first_non_ws) = text.iter().position(|c| *c != ' ' && *c != '\t') else {
        return 0;
    };
    let mut len = 0;
    for &c in &text[..first_non_ws] {
        len += char_width(c, len, tab_size);
    }
    let extra_tabs = match indent {
        WrappingIndent::DeepIndent => 2,
        WrappingIndent::Indent => 1,
        _ => 0,
    };
    for _ in 0..extra_tabs {
        len += tab_size - len % tab_size;
    }
    if len + FULL_WIDTH_COLUMNS > first_line_break_column { 0 } else { len }
}

/// `createLineBreaks`: the rows of a line's view text, or `None` when it fits in `config.column`.
pub fn compute_line_breaks(text: &[char], tab_size: usize, config: WrapConfig) -> Option<LineBreaks> {
    let tab_size = tab_size.max(1);
    let len = text.len();
    let first_line_break_column = config.column.max(1);
    if len <= 1 {
        return None;
    }
    let indent = wrapped_text_indent_length(text, tab_size, first_line_break_column, config.indent);
    let wrapped_line_break_column = first_line_break_column - indent;

    let mut offsets = Vec::new();
    let mut columns = Vec::new();
    let mut break_offset = 0;
    let mut break_offset_column = 0;
    let mut breaking_column = first_line_break_column;

    let mut prev_class = classify(text[0]);
    let mut visible_column = char_width(text[0], 0, tab_size);
    for (i, &ch) in text.iter().enumerate().skip(1) {
        let class = classify(ch);
        let width = char_width(ch, visible_column, tab_size);
        if can_break(prev_class, ch, class) {
            break_offset = i;
            break_offset_column = visible_column;
        }
        visible_column += width;
        // Adding the character at `i` goes over the breaking column: break at least before it.
        if visible_column > breaking_column {
            if break_offset == 0 || visible_column - break_offset_column > wrapped_line_break_column {
                // Cannot break at `break_offset`, must break at `i`.
                break_offset = i;
                break_offset_column = visible_column - width;
            }
            let row_start = offsets.last().copied().unwrap_or(0);
            if break_offset > row_start {
                offsets.push(break_offset);
                columns.push(break_offset_column);
                breaking_column = break_offset_column + wrapped_line_break_column;
                break_offset = 0;
            }
        }
        prev_class = class;
    }
    if offsets.is_empty() {
        return None;
    }
    offsets.push(len);
    columns.push(visible_column);
    Some(LineBreaks { offsets, columns, indent })
}

/// A line as the editor draws it (`build_segments`): tabs expanded to spaces up to the next tab stop of the
/// line's own characters, inlay hints `(char column, text)` (sorted) injected before the character they
/// precede. Returns it with the drawn column of every char column (`line.len() + 1` entries).
pub fn drawn_text(line: &[char], inlays: &[(usize, String)], tab_size: usize) -> (Vec<char>, Vec<usize>) {
    let tab_size = tab_size.max(1);
    let mut text = Vec::with_capacity(line.len() + 16);
    let mut map = Vec::with_capacity(line.len() + 1);
    let mut next = 0;
    let mut vcol = 0;
    for col in 0..=line.len() {
        while let Some((_, hint)) = inlays.get(next).filter(|(at, _)| *at <= col) {
            text.extend(hint.chars());
            next += 1;
        }
        map.push(text.len());
        match line.get(col) {
            Some('\t') => {
                let n = tab_size - vcol % tab_size;
                text.extend(std::iter::repeat_n(' ', n));
                vcol += n;
            }
            Some(&c) => {
                text.push(c);
                vcol += 1;
            }
            None => {}
        }
    }
    (text, map)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &str, column: usize, indent: WrappingIndent) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        match compute_line_breaks(&chars, 4, WrapConfig { column, indent }) {
            None => vec![text.to_string()],
            Some(b) => (0..b.row_count()).map(|r| chars[b.row_range(r)].iter().collect()).collect(),
        }
    }

    #[test]
    fn breaks_after_spaces_and_before_brackets() {
        assert_eq!(rows("hello world foo", 20, WrappingIndent::None), vec!["hello world foo"]);
        assert_eq!(rows("hello world foo", 8, WrappingIndent::None), vec!["hello ", "world ", "foo"]);
        assert_eq!(rows("call(argument)", 8, WrappingIndent::None), vec!["call", "(argumen", "t)"]);
        // No break opportunity: break anywhere.
        assert_eq!(rows("abcdefghij", 4, WrappingIndent::None), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn continuation_rows_keep_the_indent() {
        let chars: Vec<char> = "    alpha beta gamma".chars().collect();
        let b = compute_line_breaks(&chars, 4, WrapConfig { column: 13, indent: WrappingIndent::Same }).unwrap();
        assert_eq!(b.indent, 4);
        let r: Vec<String> = (0..b.row_count()).map(|r| chars[b.row_range(r)].iter().collect()).collect();
        assert_eq!(r, vec!["    alpha ", "beta ", "gamma"]);
        assert_eq!(b.row_of_offset(0), 0);
        assert_eq!(b.row_of_offset(10), 1);
        assert_eq!(b.row_of_offset(chars.len()), 2);
    }

    #[test]
    fn drawn_text_expands_tabs_and_injects_hints() {
        let line: Vec<char> = "f(1)".chars().collect();
        let (text, map) = drawn_text(&line, &[(2, "x: ".into())], 4);
        assert_eq!(text.iter().collect::<String>(), "f(x: 1)");
        assert_eq!(map, vec![0, 1, 5, 6, 7]);
        let line: Vec<char> = "a\tb".chars().collect();
        let (text, map) = drawn_text(&line, &[], 4);
        assert_eq!(text.iter().collect::<String>(), "a   b");
        assert_eq!(map, vec![0, 1, 4, 5]);
    }
}
