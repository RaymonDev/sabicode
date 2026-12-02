//! Incremental Bracket Pair AST — Rust port of VS Code's `bracketPairsTextModelPart/bracketPairsTree`
//! (`ast.ts`, `brackets.ts`, `beforeEditPositionMapper.ts`, `combineTextEditInfos.ts`, `concat23Trees.ts`,
//! `length.ts`, `nodeReader.ts`, `parser.ts`, `tokenizer.ts`, `bracketPairsTree.ts`).
//!
//! Parses balanced bracket pairs into a persistent (2,3)-tree driven by TextMate `StandardTokenType`
//! tokens (skipping comments, strings, and regexes while honoring `meta.embedded` resets). Edits and
//! incremental TextMate token updates reuse untouched subtrees in O(log N) time.

use sabicode_buffer::LineColEdit;
use sabicode_syntax::{LanguageInfo, StandardTokenType};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// Non-negative document span in `(lines, cols)` where `cols` are line-local char counts (`length.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) struct Length {
    pub lines: u32,
    pub cols: u32,
}

impl Length {
    pub const ZERO: Self = Self { lines: 0, cols: 0 };

    #[inline]
    pub const fn new(lines: u32, cols: u32) -> Self {
        Self { lines, cols }
    }

    #[inline]
    pub const fn from_usize(lines: usize, cols: usize) -> Self {
        Self {
            lines: lines as u32,
            cols: cols as u32,
        }
    }

    #[inline]
    pub const fn is_zero(self) -> bool {
        self.lines == 0 && self.cols == 0
    }

    /// `[10, 5] + [0, 3] = [10, 8]`; `[10, 5] + [20, 3] = [30, 3]`.
    #[inline]
    pub const fn add(self, other: Self) -> Self {
        if other.lines > 0 {
            Self {
                lines: self.lines + other.lines,
                cols: other.cols,
            }
        } else {
            Self {
                lines: self.lines,
                cols: self.cols + other.cols,
            }
        }
    }

    /// Distance from `(start_line, start_col)` to `(end_line, end_col)` where end >= start.
    #[inline]
    pub const fn diff(start_line: usize, start_col: usize, end_line: usize, end_col: usize) -> Self {
        if start_line != end_line {
            Self::from_usize(end_line - start_line, end_col)
        } else {
            Self::from_usize(0, end_col - start_col)
        }
    }

    /// Non-negative `r` such that `a.add(r) == b`, or `ZERO` if `b <= a`.
    #[inline]
    pub const fn diff_non_negative(a: Self, b: Self) -> Self {
        if b.lines < a.lines || (b.lines == a.lines && b.cols <= a.cols) {
            return Self::ZERO;
        }
        if a.lines == b.lines {
            Self::new(0, b.cols - a.cols)
        } else {
            Self::new(b.lines - a.lines, b.cols)
        }
    }
}

/// Bitset of opening bracket ids (`smallImmutableSet.ts`). Supports up to 64 distinct bracket kinds per language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SmallSet(u64);

impl SmallSet {
    pub const EMPTY: Self = Self(0);

    #[inline]
    pub const fn singleton(id: u8) -> Self {
        if id < 64 { Self(1u64 << id) } else { Self(0) }
    }

    #[inline]
    pub const fn add(self, id: u8) -> Self {
        if id < 64 { Self(self.0 | (1u64 << id)) } else { self }
    }

    #[inline]
    pub const fn merge(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[inline]
    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// One bracket delimiter recognized by the tokenizer (`brackets.ts` / `languageBracketsConfiguration.ts`).
#[derive(Debug, Clone)]
struct BracketEntry {
    /// Lowercased bracket text.
    text: String,
    byte_len: usize,
    char_len: u32,
    is_ascii: bool,
    starts_with_word: bool,
    ends_with_word: bool,
    kind: BracketEntryKind,
    ast_node: Arc<AstNode>,
}

#[derive(Debug, Clone, Copy)]
enum BracketEntryKind {
    Opening {
        id: u8,
        bracket_ids: SmallSet,
    },
    Closing {
        first_open_id: u8,
        opening_ids: SmallSet,
        colorized_opening_ids: SmallSet,
    },
}

fn is_bracket_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Per-language bracket pair table matching VS Code's `LanguageBracketsConfiguration` + `BracketTokens`.
#[derive(Debug, Clone)]
pub(crate) struct BracketConfig {
    entries: Vec<BracketEntry>,
    first_byte_mask: [u64; 4],
    has_non_ascii: bool,
}

impl BracketConfig {
    pub fn from_language(lang: &LanguageInfo) -> Self {
        let valid = |pairs: &[(String, String)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .filter(|(o, c)| !o.is_empty() && !c.is_empty() && o != c)
                .map(|(o, c)| (o.to_lowercase(), c.to_lowercase()))
                .collect()
        };

        let bracket_pairs = valid(&lang.brackets);
        // Matches `languageBracketsConfiguration.ts:51-57`: when `colorizedBracketPairs` is not configured,
        // take all `brackets` except `<` ... `>` (which collides with comparison operators).
        let colorized_pairs: Vec<(String, String)> = match &lang.colorized_bracket_pairs {
            Some(explicit) => valid(explicit),
            None => bracket_pairs
                .iter()
                .filter(|(o, c)| !(o == "<" && c == ">"))
                .cloned()
                .collect(),
        };

        let mut open_ids: HashMap<String, u8> = HashMap::new();
        let mut open_colorized: HashMap<String, bool> = HashMap::new();
        let mut close_info: HashMap<String, (u8, SmallSet, SmallSet)> = HashMap::new();

        let mut alloc_open = |open: &str| -> Option<u8> {
            if let Some(&id) = open_ids.get(open) {
                return Some(id);
            }
            if open_ids.len() >= 64 {
                return None;
            }
            let id = open_ids.len() as u8;
            open_ids.insert(open.to_string(), id);
            Some(id)
        };

        for (open, close) in &bracket_pairs {
            let Some(oid) = alloc_open(open) else {
                continue;
            };
            open_colorized.entry(open.clone()).or_insert(false);
            let entry = close_info
                .entry(close.clone())
                .or_insert((oid, SmallSet::EMPTY, SmallSet::EMPTY));
            entry.1 = entry.1.add(oid);
        }

        for (open, close) in &colorized_pairs {
            let Some(oid) = alloc_open(open) else {
                continue;
            };
            open_colorized.insert(open.clone(), true);
            let entry = close_info
                .entry(close.clone())
                .or_insert((oid, SmallSet::EMPTY, SmallSet::EMPTY));
            entry.1 = entry.1.add(oid);
            entry.2 = entry.2.add(oid);
        }

        let mut entries = Vec::with_capacity(open_ids.len() + close_info.len());
        let mut first_byte_mask = [0u64; 4];
        let mut has_non_ascii = false;

        let mut mark_first_byte = |text: &str| {
            let Some(first) = text.chars().next() else {
                return;
            };
            if first.is_ascii() {
                let lo = first.to_ascii_lowercase() as u8;
                let hi = first.to_ascii_uppercase() as u8;
                first_byte_mask[(lo >> 6) as usize] |= 1u64 << (lo & 63);
                first_byte_mask[(hi >> 6) as usize] |= 1u64 << (hi & 63);
            } else {
                has_non_ascii = true;
            }
        };

        for (text, id) in &open_ids {
            let char_len = text.chars().count() as u32;
            let len = Length::new(0, char_len);
            let bracket_ids = SmallSet::singleton(*id);
            let colorized_ids = if open_colorized.get(text).copied().unwrap_or(false) {
                bracket_ids
            } else {
                SmallSet::EMPTY
            };
            let ast_node = Arc::new(AstNode::Bracket {
                length: len,
                open_id: *id,
                colorized_ids,
            });
            mark_first_byte(text);
            entries.push(BracketEntry {
                byte_len: text.len(),
                char_len,
                is_ascii: text.is_ascii(),
                starts_with_word: text.chars().next().is_some_and(is_bracket_word_char),
                ends_with_word: text.chars().next_back().is_some_and(is_bracket_word_char),
                text: text.clone(),
                kind: BracketEntryKind::Opening { id: *id, bracket_ids },
                ast_node,
            });
        }

        for (text, (first_open_id, opening_ids, colorized_opening_ids)) in close_info {
            // Opening wins if a language declares the same text as both (`languageBracketsConfiguration.ts:94`).
            if open_ids.contains_key(&text) {
                continue;
            }
            let char_len = text.chars().count() as u32;
            let len = Length::new(0, char_len);
            let ast_node = Arc::new(AstNode::Bracket {
                length: len,
                open_id: first_open_id,
                colorized_ids: colorized_opening_ids,
            });
            mark_first_byte(&text);
            entries.push(BracketEntry {
                byte_len: text.len(),
                char_len,
                is_ascii: text.is_ascii(),
                starts_with_word: text.chars().next().is_some_and(is_bracket_word_char),
                ends_with_word: text.chars().next_back().is_some_and(is_bracket_word_char),
                text,
                kind: BracketEntryKind::Closing {
                    first_open_id,
                    opening_ids,
                    colorized_opening_ids,
                },
                ast_node,
            });
        }

        // Longest delimiters first so `{{` matches before `{`, `<!--` before `<`, etc.
        entries.sort_by(|a, b| b.byte_len.cmp(&a.byte_len).then_with(|| a.text.cmp(&b.text)));

        Self {
            entries,
            first_byte_mask,
            has_non_ascii,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Scans `line[byte_start..byte_end]` for the earliest configured bracket delimiter.
    /// Returns `(match_byte_pos, &BracketEntry)`.
    fn find_next(&self, line: &str, byte_start: usize, byte_end: usize) -> Option<(usize, &BracketEntry)> {
        if self.entries.is_empty() || byte_start >= byte_end {
            return None;
        }
        let bytes = line.as_bytes();
        let mut pos = byte_start;
        while pos < byte_end {
            let b = bytes[pos];
            let candidate = if b < 0x80 {
                (self.first_byte_mask[(b >> 6) as usize] & (1u64 << (b & 63))) != 0
            } else {
                self.has_non_ascii
            };
            if candidate {
                for entry in &self.entries {
                    let end = pos + entry.byte_len;
                    if end > byte_end || !line.is_char_boundary(end) {
                        continue;
                    }
                    let matched = if entry.is_ascii {
                        bytes[pos..end].eq_ignore_ascii_case(entry.text.as_bytes())
                    } else {
                        line[pos..end].to_lowercase() == entry.text
                    };
                    if !matched {
                        continue;
                    }
                    if entry.starts_with_word
                        && line[..pos].chars().next_back().is_some_and(is_bracket_word_char)
                    {
                        continue;
                    }
                    if entry.ends_with_word
                        && line[end..].chars().next().is_some_and(is_bracket_word_char)
                    {
                        continue;
                    }
                    return Some((pos, entry));
                }
            }
            if b < 0x80 {
                pos += 1;
            } else {
                pos += line[pos..].chars().next().map_or(1, char::len_utf8);
            }
        }
        None
    }
}

/// AST node for the balanced bracket-pair (2,3)-tree (`ast.ts`).
#[derive(Debug, Clone)]
pub(crate) enum AstNode {
    Text {
        length: Length,
    },
    Bracket {
        length: Length,
        open_id: u8,
        colorized_ids: SmallSet,
    },
    Pair {
        length: Length,
        opening: Arc<AstNode>,
        child: Option<Arc<AstNode>>,
        closing: Option<Arc<AstNode>>,
        missing_opening_ids: SmallSet,
    },
    UnexpectedClosingBracket {
        length: Length,
        missing_opening_ids: SmallSet,
        is_colorized: bool,
    },
    List {
        length: Length,
        height: u16,
        children: [Option<Arc<AstNode>>; 3],
        children_len: u8,
        missing_opening_ids: SmallSet,
    },
}

impl AstNode {
    pub fn empty_list() -> Arc<Self> {
        Arc::new(Self::List {
            length: Length::ZERO,
            height: 0,
            children: [None, None, None],
            children_len: 0,
            missing_opening_ids: SmallSet::EMPTY,
        })
    }

    pub fn text(length: Length) -> Arc<Self> {
        Arc::new(Self::Text { length })
    }

    pub fn pair(opening: Arc<Self>, child: Option<Arc<Self>>, closing: Option<Arc<Self>>) -> Arc<Self> {
        let mut length = opening.length();
        let mut missing_opening_ids = SmallSet::EMPTY;
        if let Some(c) = &child {
            length = length.add(c.length());
            missing_opening_ids = c.missing_opening_ids();
        }
        if let Some(cl) = &closing {
            length = length.add(cl.length());
        }
        Arc::new(Self::Pair {
            length,
            opening,
            child,
            closing,
            missing_opening_ids,
        })
    }

    pub fn unexpected_closing(length: Length, missing_opening_ids: SmallSet, is_colorized: bool) -> Arc<Self> {
        Arc::new(Self::UnexpectedClosingBracket {
            length,
            missing_opening_ids,
            is_colorized,
        })
    }

    pub fn list23(item1: Arc<Self>, item2: Arc<Self>, item3: Option<Arc<Self>>) -> Arc<Self> {
        debug_assert_eq!(item1.list_height(), item2.list_height());
        let mut length = item1.length().add(item2.length());
        let mut missing = item1.missing_opening_ids().merge(item2.missing_opening_ids());
        let height = item1.list_height() + 1;
        let children_len = if let Some(ref i3) = item3 {
            debug_assert_eq!(item1.list_height(), i3.list_height());
            length = length.add(i3.length());
            missing = missing.merge(i3.missing_opening_ids());
            3
        } else {
            2
        };
        Arc::new(Self::List {
            length,
            height,
            children: [Some(item1), Some(item2), item3],
            children_len,
            missing_opening_ids: missing,
        })
    }

    #[inline]
    pub fn length(&self) -> Length {
        match self {
            Self::Text { length }
            | Self::Bracket { length, .. }
            | Self::Pair { length, .. }
            | Self::UnexpectedClosingBracket { length, .. }
            | Self::List { length, .. } => *length,
        }
    }

    #[inline]
    pub fn list_height(&self) -> u16 {
        match self {
            Self::List { height, .. } => *height,
            _ => 0,
        }
    }

    #[inline]
    pub fn missing_opening_ids(&self) -> SmallSet {
        match self {
            Self::Text { .. } | Self::Bracket { .. } => SmallSet::EMPTY,
            Self::Pair { missing_opening_ids, .. }
            | Self::UnexpectedClosingBracket { missing_opening_ids, .. }
            | Self::List { missing_opening_ids, .. } => *missing_opening_ids,
        }
    }

    #[inline]
    pub fn is_empty_list(&self) -> bool {
        matches!(self, Self::List { children_len: 0, .. })
    }

    #[inline]
    fn children_slots(&self) -> usize {
        match self {
            Self::Pair { .. } => 3,
            Self::List { children_len, .. } => *children_len as usize,
            _ => 0,
        }
    }

    #[inline]
    fn get_child(&self, idx: usize) -> Option<&Arc<Self>> {
        match self {
            Self::Pair { opening, child, closing, .. } => match idx {
                0 => Some(opening),
                1 => child.as_ref(),
                2 => closing.as_ref(),
                _ => None,
            },
            Self::List { children, children_len, .. } => {
                if idx < *children_len as usize {
                    children[idx].as_ref()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Matches `BaseAstNode.canBeReused` in `ast.ts`.
    pub fn can_be_reused(&self, open_bracket_ids: SmallSet) -> bool {
        match self {
            Self::Text { .. } => true,
            Self::Bracket { .. } => false,
            Self::UnexpectedClosingBracket { missing_opening_ids, .. } => {
                !open_bracket_ids.intersects(*missing_opening_ids)
            }
            Self::Pair { closing, missing_opening_ids, .. } => {
                closing.is_some() && !open_bracket_ids.intersects(*missing_opening_ids)
            }
            Self::List { children_len, missing_opening_ids, .. } => {
                if *children_len == 0 || open_bracket_ids.intersects(*missing_opening_ids) {
                    return false;
                }
                let mut cur = self;
                while let Self::List { children, children_len, .. } = cur {
                    if *children_len == 0 {
                        return false;
                    }
                    cur = children[*children_len as usize - 1]
                        .as_deref()
                        .expect("non-empty list has last child");
                }
                cur.can_be_reused(open_bracket_ids)
            }
        }
    }

    fn recompute_list_meta(&mut self) {
        if let Self::List {
            length,
            children,
            children_len,
            missing_opening_ids,
            ..
        } = self
        {
            let count = *children_len as usize;
            let first = children[0].as_ref().expect("list child 0");
            let mut len = first.length();
            let mut missing = first.missing_opening_ids();
            for slot in &children[1..count] {
                let child = slot.as_ref().expect("list child");
                len = len.add(child.length());
                missing = missing.merge(child.missing_opening_ids());
            }
            *length = len;
            *missing_opening_ids = missing;
        }
    }
}

/// Concatenates a slice of (2,3)-tree nodes of mixed heights into one balanced (2,3)-tree (`concat23Trees.ts`).
fn concat_23_trees(mut items: Vec<Arc<AstNode>>) -> Option<Arc<AstNode>> {
    if items.is_empty() {
        return None;
    }
    if items.len() == 1 {
        return items.pop();
    }

    let mut runs: Vec<Arc<AstNode>> = Vec::new();
    let mut i = 0;
    while i < items.len() {
        let start = i;
        let height = items[start].list_height();
        i += 1;
        while i < items.len() && items[i].list_height() == height {
            i += 1;
        }
        if start == 0 && i == items.len() {
            return concat_23_trees_of_same_height(items);
        }
        if i - start >= 2 {
            let chunk: Vec<Arc<AstNode>> = items[start..i].to_vec();
            if let Some(merged) = concat_23_trees_of_same_height(chunk) {
                runs.push(merged);
            }
        } else {
            runs.push(Arc::clone(&items[start]));
        }
    }

    let mut iter = runs.into_iter();
    let mut first = iter.next()?;
    let Some(mut second) = iter.next() else {
        return Some(first);
    };
    for item in iter {
        if height_diff(&first, &second) <= height_diff(&second, &item) {
            first = concat_pair(first, second);
            second = item;
        } else {
            second = concat_pair(second, item);
        }
    }
    Some(concat_pair(first, second))
}

/// Concatenates nodes that all share the same `list_height` in O(N) time (`concat23TreesOfSameHeight`).
fn concat_23_trees_of_same_height(mut items: Vec<Arc<AstNode>>) -> Option<Arc<AstNode>> {
    if items.is_empty() {
        return None;
    }
    if items.len() == 1 {
        return items.pop();
    }
    while items.len() > 3 {
        let len = items.len();
        let new_len = len >> 1;
        let mut next = Vec::with_capacity(new_len);
        let mut iter = items.into_iter();
        for i in 0..new_len {
            let a = iter.next().unwrap();
            let b = iter.next().unwrap();
            let c = if (i << 1) + 3 == len { iter.next() } else { None };
            next.push(AstNode::list23(a, b, c));
        }
        items = next;
    }
    let mut iter = items.into_iter();
    let a = iter.next().unwrap();
    let b = iter.next().unwrap();
    let c = iter.next();
    Some(AstNode::list23(a, b, c))
}

#[inline]
fn height_diff(a: &AstNode, b: &AstNode) -> u16 {
    a.list_height().abs_diff(b.list_height())
}

fn concat_pair(node1: Arc<AstNode>, node2: Arc<AstNode>) -> Arc<AstNode> {
    let h1 = node1.list_height();
    let h2 = node2.list_height();
    if h1 == h2 {
        AstNode::list23(node1, node2, None)
    } else if h1 > h2 {
        let (root, carry) = append_rec(node1, node2);
        match carry {
            Some(extra) => AstNode::list23(root, extra, None),
            None => root,
        }
    } else {
        let (root, carry) = prepend_rec(node2, node1);
        match carry {
            Some(extra) => AstNode::list23(extra, root, None),
            None => root,
        }
    }
}

/// Inserts `item` at the right edge of `list` (where `item.list_height() < list.list_height()`).
/// Returns `(updated_list, optional_right_split_of_same_height)`.
fn append_rec(mut list: Arc<AstNode>, item: Arc<AstNode>) -> (Arc<AstNode>, Option<Arc<AstNode>>) {
    let target_h = item.list_height();
    let list_h = list.list_height();
    debug_assert!(target_h < list_h);

    let extra = {
        let node = Arc::make_mut(&mut list);
        let AstNode::List {
            children,
            children_len,
            ..
        } = node
        else {
            unreachable!("node with list_height > 0 must be List");
        };
        let to_insert = if list_h == target_h + 1 {
            Some(item)
        } else {
            let last_idx = *children_len as usize - 1;
            let last = children[last_idx].take().expect("last child");
            let (updated_last, carry) = append_rec(last, item);
            children[last_idx] = Some(updated_last);
            carry
        };
        let carry_out = if let Some(ins) = to_insert {
            if *children_len < 3 {
                children[*children_len as usize] = Some(ins);
                *children_len += 1;
                None
            } else {
                let third = children[2].take().expect("third child");
                *children_len = 2;
                Some(AstNode::list23(third, ins, None))
            }
        } else {
            None
        };
        node.recompute_list_meta();
        carry_out
    };
    (list, extra)
}

/// Inserts `item` at the left edge of `list` (where `item.list_height() < list.list_height()`).
/// Returns `(updated_list, optional_left_split_of_same_height)`.
fn prepend_rec(mut list: Arc<AstNode>, item: Arc<AstNode>) -> (Arc<AstNode>, Option<Arc<AstNode>>) {
    let target_h = item.list_height();
    let list_h = list.list_height();
    debug_assert!(target_h < list_h);

    let extra = {
        let node = Arc::make_mut(&mut list);
        let AstNode::List {
            children,
            children_len,
            ..
        } = node
        else {
            unreachable!("node with list_height > 0 must be List");
        };
        let to_insert = if list_h == target_h + 1 {
            Some(item)
        } else {
            let first = children[0].take().expect("first child");
            let (updated_first, carry) = prepend_rec(first, item);
            children[0] = Some(updated_first);
            carry
        };
        let carry_out = if let Some(ins) = to_insert {
            if *children_len < 3 {
                // Shift [0, 1] -> [1, 2]
                children[2] = children[1].take();
                children[1] = children[0].take();
                children[0] = Some(ins);
                *children_len += 1;
                None
            } else {
                // Split [ins, old_0] off the front; keep [old_1, old_2].
                let old_0 = children[0].take().expect("child 0");
                children[0] = children[1].take();
                children[1] = children[2].take();
                *children_len = 2;
                Some(AstNode::list23(ins, old_0, None))
            }
        } else {
            None
        };
        node.recompute_list_meta();
        carry_out
    };
    (list, extra)
}

/// An edit replacing `[start_offset..end_offset)` with `new_length` (`beforeEditPositionMapper.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextEditInfo {
    pub start_offset: Length,
    pub end_offset: Length,
    pub new_length: Length,
}

impl TextEditInfo {
    pub fn from_line_col_edit(e: LineColEdit) -> Self {
        Self {
            start_offset: Length::from_usize(e.start_line, e.start_col),
            end_offset: Length::from_usize(e.end_line, e.end_col),
            new_length: Length::from_usize(e.new_lines, e.new_cols),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TextEditInfoCache {
    end_offset_before: Length,
    end_offset_after: Length,
    offset: Length,
}

impl TextEditInfoCache {
    fn from_edit(edit: TextEditInfo) -> Self {
        Self {
            end_offset_before: edit.end_offset,
            end_offset_after: edit.start_offset.add(edit.new_length),
            offset: edit.start_offset,
        }
    }
}

/// Maps post-edit offsets back to pre-edit offsets and reports distance to the next change (`beforeEditPositionMapper.ts`).
struct BeforeEditPositionMapper {
    next_edit_idx: usize,
    delta_old_to_new_lines: i64,
    delta_old_to_new_cols: i64,
    delta_line_idx_in_old: i64,
    edits: Vec<TextEditInfoCache>,
}

impl BeforeEditPositionMapper {
    /// `edits` must be sorted in ascending non-overlapping order.
    fn new(edits: &[TextEditInfo]) -> Self {
        Self {
            next_edit_idx: 0,
            delta_old_to_new_lines: 0,
            delta_old_to_new_cols: 0,
            delta_line_idx_in_old: -1,
            edits: edits.iter().copied().map(TextEditInfoCache::from_edit).collect(),
        }
    }

    fn get_offset_before_change(&mut self, offset: Length) -> Length {
        self.adjust_next_edit(offset);
        self.translate_cur_to_old(offset)
    }

    fn get_distance_to_next_change(&mut self, offset: Length) -> Option<Length> {
        self.adjust_next_edit(offset);
        let next_edit = self.edits.get(self.next_edit_idx)?;
        let next_change_offset = self.translate_old_to_cur(next_edit.offset);
        Some(Length::diff_non_negative(offset, next_change_offset))
    }

    fn translate_old_to_cur(&self, old: Length) -> Length {
        let line = (old.lines as i64 + self.delta_old_to_new_lines).max(0) as u32;
        if old.lines as i64 == self.delta_line_idx_in_old {
            let col = (old.cols as i64 + self.delta_old_to_new_cols).max(0) as u32;
            Length::new(line, col)
        } else {
            Length::new(line, old.cols)
        }
    }

    fn translate_cur_to_old(&self, cur: Length) -> Length {
        let old_line = cur.lines as i64 - self.delta_old_to_new_lines;
        if old_line == self.delta_line_idx_in_old {
            let old_col = (cur.cols as i64 - self.delta_old_to_new_cols).max(0) as u32;
            Length::new(old_line.max(0) as u32, old_col)
        } else {
            Length::new(old_line.max(0) as u32, cur.cols)
        }
    }

    fn adjust_next_edit(&mut self, offset: Length) {
        while self.next_edit_idx < self.edits.len() {
            let next_edit = self.edits[self.next_edit_idx];
            let next_edit_end_in_cur = self.translate_old_to_cur(next_edit.end_offset_after);
            if next_edit_end_in_cur <= offset {
                self.next_edit_idx += 1;
                let next_edit_end_before_in_cur = self.translate_old_to_cur(next_edit.end_offset_before);
                let line_delta = next_edit_end_in_cur.lines as i64 - next_edit_end_before_in_cur.lines as i64;
                self.delta_old_to_new_lines += line_delta;

                let prev_col_delta = if self.delta_line_idx_in_old == next_edit.end_offset_before.lines as i64 {
                    self.delta_old_to_new_cols
                } else {
                    0
                };
                let col_delta = next_edit_end_in_cur.cols as i64 - next_edit_end_before_in_cur.cols as i64;
                self.delta_old_to_new_cols = prev_col_delta + col_delta;
                self.delta_line_idx_in_old = next_edit.end_offset_before.lines as i64;
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LengthMapping {
    modified: bool,
    length_before: Length,
    length_after: Length,
}

impl LengthMapping {
    fn split_at(self, length_after: Length) -> (Self, Option<Self>) {
        let remaining = Length::diff_non_negative(length_after, self.length_after);
        if remaining.is_zero() {
            (self, None)
        } else if self.modified {
            (
                Self {
                    modified: true,
                    length_before: self.length_before,
                    length_after,
                },
                Some(Self {
                    modified: true,
                    length_before: Length::ZERO,
                    length_after: remaining,
                }),
            )
        } else {
            (
                Self {
                    modified: false,
                    length_before: length_after,
                    length_after,
                },
                Some(Self {
                    modified: false,
                    length_before: remaining,
                    length_after: remaining,
                }),
            )
        }
    }
}

fn to_length_mapping(edits: &[TextEditInfo]) -> Vec<LengthMapping> {
    let mut result = Vec::with_capacity(edits.len() * 2);
    let mut last_offset = Length::ZERO;
    for edit in edits {
        let space = Length::diff_non_negative(last_offset, edit.start_offset);
        if !space.is_zero() {
            result.push(LengthMapping {
                modified: false,
                length_before: space,
                length_after: space,
            });
        }
        let len_before = Length::diff_non_negative(edit.start_offset, edit.end_offset);
        result.push(LengthMapping {
            modified: true,
            length_before: len_before,
            length_after: edit.new_length,
        });
        last_offset = edit.end_offset;
    }
    result
}

/// Composes two sequential ascending edit batches `s0 -> s1` and `s1 -> s2` into one ascending batch `s0 -> s2`
/// (`combineTextEditInfos.ts`).
pub(crate) fn combine_text_edit_infos(first: Vec<TextEditInfo>, second: Vec<TextEditInfo>) -> Vec<TextEditInfo> {
    if first.is_empty() {
        return second;
    }
    if second.is_empty() {
        return first;
    }

    let mut s0_to_s1: VecDeque<LengthMapping> = to_length_mapping(&first).into();
    let s1_to_s2_base = to_length_mapping(&second);
    let mut s1_to_s2: Vec<Option<LengthMapping>> = s1_to_s2_base.into_iter().map(Some).collect();
    s1_to_s2.push(None); // Trailing unmodified remainder (infinity)

    let mut cur_item: Option<LengthMapping> = s0_to_s1.pop_front();

    let take_s1_length = |s1_len: Option<Length>,
                          cur_item: &mut Option<LengthMapping>,
                          queue: &mut VecDeque<LengthMapping>|
     -> Vec<LengthMapping> {
        let Some(mut rem_len) = s1_len else {
            let mut arr = Vec::with_capacity(queue.len() + 1);
            if let Some(c) = cur_item.take() {
                arr.push(c);
            }
            arr.extend(queue.drain(..));
            return arr;
        };
        let mut out = Vec::new();
        while let Some(c) = *cur_item {
            if rem_len.is_zero() {
                break;
            }
            let (item, remaining) = c.split_at(rem_len);
            out.push(item);
            rem_len = Length::diff_non_negative(item.length_after, rem_len);
            *cur_item = remaining.or_else(|| queue.pop_front());
        }
        if !rem_len.is_zero() {
            out.push(LengthMapping {
                modified: false,
                length_before: rem_len,
                length_after: rem_len,
            });
        }
        out
    };

    let mut result: Vec<TextEditInfo> = Vec::new();
    let push_edit = |result: &mut Vec<TextEditInfo>, start: Length, end: Length, new_length: Length| {
        if let Some(last) = result.last_mut()
            && last.end_offset == start
        {
            last.end_offset = end;
            last.new_length = last.new_length.add(new_length);
        } else {
            result.push(TextEditInfo {
                start_offset: start,
                end_offset: end,
                new_length,
            });
        }
    };

    let mut s0_offset = Length::ZERO;
    for step in s1_to_s2 {
        match step {
            Some(m) if m.modified => {
                let s0_chunk = take_s1_length(Some(m.length_before), &mut cur_item, &mut s0_to_s1);
                let s0_len = s0_chunk
                    .iter()
                    .fold(Length::ZERO, |acc, s| acc.add(s.length_before));
                let s0_end = s0_offset.add(s0_len);
                push_edit(&mut result, s0_offset, s0_end, m.length_after);
                s0_offset = s0_end;
            }
            step => {
                let len_before = step.map(|m| m.length_before);
                let s0_chunk = take_s1_length(len_before, &mut cur_item, &mut s0_to_s1);
                for s1 in s0_chunk {
                    let s0_start = s0_offset;
                    s0_offset = s0_offset.add(s1.length_before);
                    if s1.modified {
                        push_edit(&mut result, s0_start, s0_offset, s1.length_after);
                    }
                }
            }
        }
    }

    result
}

/// Monotonic reader for finding the longest reusable AST subtree at a pre-edit offset (`nodeReader.ts`).
struct NodeReader {
    next_nodes: Vec<Arc<AstNode>>,
    offsets: Vec<Length>,
    idxs: Vec<usize>,
    last_offset: Length,
}

impl NodeReader {
    fn new(root: Arc<AstNode>) -> Self {
        Self {
            next_nodes: vec![root],
            offsets: vec![Length::ZERO],
            idxs: Vec::new(),
            last_offset: Length::ZERO,
        }
    }

    fn read_longest_node_at<F>(&mut self, offset: Length, mut predicate: F) -> Option<Arc<AstNode>>
    where
        F: FnMut(&AstNode) -> bool,
    {
        debug_assert!(offset >= self.last_offset, "NodeReader offset must be monotonic");
        self.last_offset = offset;

        loop {
            let cur_node = self.next_nodes.last()?.clone();
            let cur_offset = *self.offsets.last()?;

            if offset < cur_offset {
                return None;
            }

            if cur_offset < offset {
                if cur_offset.add(cur_node.length()) <= offset {
                    self.next_node_after_current();
                } else if let Some(child_idx) = next_child_idx(&cur_node, None) {
                    let child = cur_node.get_child(child_idx).expect("child exists").clone();
                    self.next_nodes.push(child);
                    self.offsets.push(cur_offset);
                    self.idxs.push(child_idx);
                } else {
                    self.next_node_after_current();
                }
            } else if predicate(&cur_node) {
                self.next_node_after_current();
                return Some(cur_node);
            } else if let Some(child_idx) = next_child_idx(&cur_node, None) {
                let child = cur_node.get_child(child_idx).expect("child exists").clone();
                self.next_nodes.push(child);
                self.offsets.push(cur_offset);
                self.idxs.push(child_idx);
            } else {
                self.next_node_after_current();
                return None;
            }
        }
    }

    fn next_node_after_current(&mut self) {
        while let Some(current_offset) = self.offsets.pop() {
            let Some(current_node) = self.next_nodes.pop() else {
                break;
            };
            if self.idxs.is_empty() {
                break;
            }
            let parent = self.next_nodes.last().expect("parent exists");
            let prev_idx = *self.idxs.last().expect("idx exists");
            if let Some(child_idx) = next_child_idx(parent, Some(prev_idx)) {
                let child = parent.get_child(child_idx).expect("child exists").clone();
                let next_offset = current_offset.add(current_node.length());
                self.next_nodes.push(child);
                self.offsets.push(next_offset);
                *self.idxs.last_mut().expect("idx exists") = child_idx;
                break;
            } else {
                self.idxs.pop();
            }
        }
    }
}

fn next_child_idx(node: &AstNode, cur_idx: Option<usize>) -> Option<usize> {
    let slots = node.children_slots();
    let mut idx = cur_idx.map_or(0, |i| i + 1);
    while idx < slots {
        if node.get_child(idx).is_some() {
            return Some(idx);
        }
        idx += 1;
    }
    None
}

/// Source of lines and TextMate token classifications for [`TextBufferTokenizer`].
pub(crate) trait LineTokenSource {
    fn line_count(&self) -> usize;
    fn line_text(&self, line_idx: usize) -> String;
    /// Coalesced `(byte_range, StandardTokenType)` runs for `line_idx`.
    fn line_token_types(&self, line_idx: usize, line_text: &str) -> Vec<(Range<usize>, StandardTokenType)>;
}

#[derive(Debug, Clone)]
enum Token {
    Text {
        length: Length,
    },
    OpeningBracket {
        length: Length,
        bracket_id: u8,
        bracket_ids: SmallSet,
        ast_node: Arc<AstNode>,
    },
    ClosingBracket {
        length: Length,
        bracket_id: u8,
        bracket_ids: SmallSet,
        is_colorized: bool,
        ast_node: Arc<AstNode>,
    },
}

impl Token {
    #[inline]
    fn length(&self) -> Length {
        match self {
            Self::Text { length }
            | Self::OpeningBracket { length, .. }
            | Self::ClosingBracket { length, .. } => *length,
        }
    }

    fn from_entry(entry: &BracketEntry) -> Self {
        let length = Length::new(0, entry.char_len);
        match entry.kind {
            BracketEntryKind::Opening { id, bracket_ids } => Self::OpeningBracket {
                length,
                bracket_id: id,
                bracket_ids,
                ast_node: Arc::clone(&entry.ast_node),
            },
            BracketEntryKind::Closing {
                first_open_id,
                opening_ids,
                colorized_opening_ids,
            } => Self::ClosingBracket {
                length,
                bracket_id: first_open_id,
                bracket_ids: opening_ids,
                is_colorized: !colorized_opening_ids.is_empty(),
                ast_node: Arc::clone(&entry.ast_node),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct CodeSlice {
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
}

/// Tokenizes a document into `OpeningBracket`, `ClosingBracket`, and `Text` tokens using TextMate
/// `StandardTokenType` runs (`tokenizer.ts`).
struct TextBufferTokenizer<'a, S: LineTokenSource> {
    reader: NonPeekableTokenizer<'a, S>,
    offset: Length,
    did_peek: bool,
    peeked: Option<Token>,
}

impl<'a, S: LineTokenSource> TextBufferTokenizer<'a, S> {
    fn new(source: &'a S, config: &'a BracketConfig) -> Self {
        Self {
            reader: NonPeekableTokenizer::new(source, config),
            offset: Length::ZERO,
            did_peek: false,
            peeked: None,
        }
    }

    fn offset(&self) -> Length {
        self.offset
    }

    fn skip(&mut self, length: Length) {
        self.did_peek = false;
        self.peeked = None;
        self.offset = self.offset.add(length);
        self.reader.set_position(self.offset.lines as usize, self.offset.cols as usize);
    }

    fn read(&mut self) -> Option<Token> {
        let token = if self.did_peek {
            self.did_peek = false;
            self.peeked.take()
        } else {
            self.reader.read()
        };
        if let Some(ref t) = token {
            self.offset = self.offset.add(t.length());
        }
        token
    }

    fn peek(&mut self) -> Option<&Token> {
        if !self.did_peek {
            self.peeked = self.reader.read();
            self.did_peek = true;
        }
        self.peeked.as_ref()
    }
}

struct NonPeekableTokenizer<'a, S: LineTokenSource> {
    source: &'a S,
    config: &'a BracketConfig,
    line_count: usize,
    last_line_char_len: usize,

    line_idx: usize,
    line_char_offset: usize,
    line_loaded: bool,
    line_text: String,
    line_is_ascii: bool,
    line_char_len: usize,
    code_slices: Vec<CodeSlice>,
    slice_idx: usize,
    peeked_token: Option<Token>,
}

impl<'a, S: LineTokenSource> NonPeekableTokenizer<'a, S> {
    fn new(source: &'a S, config: &'a BracketConfig) -> Self {
        let line_count = source.line_count();
        let last_line_char_len = if line_count == 0 {
            0
        } else {
            source.line_text(line_count - 1).chars().count()
        };
        Self {
            source,
            config,
            line_count,
            last_line_char_len,
            line_idx: 0,
            line_char_offset: 0,
            line_loaded: false,
            line_text: String::new(),
            line_is_ascii: true,
            line_char_len: 0,
            code_slices: Vec::new(),
            slice_idx: 0,
            peeked_token: None,
        }
    }

    fn set_position(&mut self, line_idx: usize, col: usize) {
        if line_idx == self.line_idx && self.line_loaded {
            self.line_char_offset = col;
            self.slice_idx = self.code_slices.partition_point(|s| s.char_end <= col);
        } else {
            self.line_idx = line_idx;
            self.line_char_offset = col;
            self.line_loaded = false;
        }
        self.peeked_token = None;
    }

    fn load_current_line(&mut self) {
        self.line_text = self.source.line_text(self.line_idx);
        self.line_is_ascii = self.line_text.is_ascii();
        self.code_slices.clear();

        let runs = self.source.line_token_types(self.line_idx, &self.line_text);
        if self.line_is_ascii {
            self.line_char_len = self.line_text.len();
            for (r, ty) in runs {
                if ty != StandardTokenType::Other || r.start >= r.end {
                    continue;
                }
                let s = r.start.min(self.line_char_len);
                let e = r.end.min(self.line_char_len);
                if s >= e {
                    continue;
                }
                if let Some(last) = self.code_slices.last_mut()
                    && last.byte_end == s
                {
                    last.byte_end = e;
                    last.char_end = e;
                } else {
                    self.code_slices.push(CodeSlice {
                        byte_start: s,
                        byte_end: e,
                        char_start: s,
                        char_end: e,
                    });
                }
            }
        } else {
            let mut cur_byte = 0usize;
            let mut cur_char = 0usize;
            let len = self.line_text.len();
            for (r, ty) in runs {
                let s = r.start.min(len);
                let e = r.end.min(len);
                if s >= e || !self.line_text.is_char_boundary(s) || !self.line_text.is_char_boundary(e) {
                    continue;
                }
                if s > cur_byte {
                    cur_char += self.line_text[cur_byte..s].chars().count();
                }
                let run_chars = self.line_text[s..e].chars().count();
                let char_start = cur_char;
                cur_char += run_chars;
                cur_byte = e;
                if ty != StandardTokenType::Other {
                    continue;
                }
                if let Some(last) = self.code_slices.last_mut()
                    && last.byte_end == s
                {
                    last.byte_end = e;
                    last.char_end = cur_char;
                } else {
                    self.code_slices.push(CodeSlice {
                        byte_start: s,
                        byte_end: e,
                        char_start,
                        char_end: cur_char,
                    });
                }
            }
            if cur_byte < len {
                cur_char += self.line_text[cur_byte..].chars().count();
            }
            self.line_char_len = cur_char;
        }

        self.slice_idx = self.code_slices.partition_point(|s| s.char_end <= self.line_char_offset);
        self.line_loaded = true;
    }

    fn byte_offset_for_char_in_slice(&self, slice: CodeSlice, target_char: usize) -> usize {
        let rel = target_char.saturating_sub(slice.char_start);
        if self.line_is_ascii {
            (slice.byte_start + rel).min(slice.byte_end)
        } else {
            let mut b = slice.byte_start;
            for (i, ch) in self.line_text[slice.byte_start..slice.byte_end].chars().enumerate() {
                if i == rel {
                    return b;
                }
                b += ch.len_utf8();
            }
            slice.byte_end
        }
    }

    fn read(&mut self) -> Option<Token> {
        if let Some(token) = self.peeked_token.take() {
            self.line_char_offset += token.length().cols as usize;
            if self.slice_idx < self.code_slices.len()
                && self.line_char_offset >= self.code_slices[self.slice_idx].char_end
            {
                self.slice_idx += 1;
            }
            return Some(token);
        }

        if self.line_count == 0
            || self.line_idx >= self.line_count
            || (self.line_idx + 1 == self.line_count && self.line_char_offset >= self.last_line_char_len)
        {
            return None;
        }

        if !self.line_loaded {
            self.load_current_line();
        }

        let start_line_idx = self.line_idx;
        let start_char_offset = self.line_char_offset;
        let mut length_heuristic = 0usize;

        loop {
            if self.slice_idx < self.code_slices.len() {
                let slice = self.code_slices[self.slice_idx];
                if self.line_char_offset < slice.char_start {
                    length_heuristic += slice.char_start - self.line_char_offset;
                    self.line_char_offset = slice.char_start;
                }
                let scan_byte_start = self.byte_offset_for_char_in_slice(slice, self.line_char_offset);
                if let Some((match_byte, entry)) =
                    self.config.find_next(&self.line_text, scan_byte_start, slice.byte_end)
                {
                    let match_char_col = if self.line_is_ascii {
                        match_byte
                    } else {
                        self.line_char_offset + self.line_text[scan_byte_start..match_byte].chars().count()
                    };
                    let token = Token::from_entry(entry);
                    if start_line_idx != self.line_idx || start_char_offset != match_char_col {
                        self.line_char_offset = match_char_col;
                        self.peeked_token = Some(token);
                        break;
                    } else {
                        self.line_char_offset += token.length().cols as usize;
                        if self.line_char_offset >= slice.char_end {
                            self.slice_idx += 1;
                        }
                        return Some(token);
                    }
                } else {
                    length_heuristic += slice.char_end.saturating_sub(self.line_char_offset);
                    self.line_char_offset = slice.char_end;
                    self.slice_idx += 1;
                }
            } else {
                length_heuristic += self.line_char_len.saturating_sub(self.line_char_offset);
                self.line_char_offset = self.line_char_len;
                if self.line_idx + 1 >= self.line_count {
                    break;
                }
                self.line_idx += 1;
                self.line_char_offset = 0;
                self.load_current_line();
                length_heuristic += 33;
                if length_heuristic > 1000 {
                    break;
                }
            }

            if length_heuristic > 1500 {
                break;
            }
        }

        let length = Length::diff(start_line_idx, start_char_offset, self.line_idx, self.line_char_offset);
        if length.is_zero() {
            return None;
        }
        Some(Token::Text { length })
    }
}

/// Statistics from a single `parse_document` pass (used for incremental reuse verification in tests).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ParseStats {
    #[allow(dead_code)]
    pub nodes_constructed: usize,
    #[allow(dead_code)]
    pub nodes_reused: usize,
}

/// Parses (or incrementally updates) the bracket-pair (2,3)-tree AST (`parser.ts`).
pub(crate) fn parse_document<S: LineTokenSource>(
    source: &S,
    config: &BracketConfig,
    edits: &[TextEditInfo],
    old_node: Option<Arc<AstNode>>,
) -> (Arc<AstNode>, ParseStats) {
    let mut parser = Parser {
        tokenizer: TextBufferTokenizer::new(source, config),
        old_node_reader: old_node.map(NodeReader::new),
        position_mapper: BeforeEditPositionMapper::new(edits),
        stats: ParseStats::default(),
    };
    let root = parser.parse_document();
    (root, parser.stats)
}

struct Parser<'a, S: LineTokenSource> {
    tokenizer: TextBufferTokenizer<'a, S>,
    old_node_reader: Option<NodeReader>,
    position_mapper: BeforeEditPositionMapper,
    stats: ParseStats,
}

impl<S: LineTokenSource> Parser<'_, S> {
    fn parse_document(&mut self) -> Arc<AstNode> {
        self.parse_list(SmallSet::EMPTY, 0)
            .unwrap_or_else(AstNode::empty_list)
    }

    fn parse_list(&mut self, opened_bracket_ids: SmallSet, level: usize) -> Option<Arc<AstNode>> {
        let mut items: Vec<Arc<AstNode>> = Vec::new();
        loop {
            let child = if let Some(cached) = self.try_read_child_from_cache(opened_bracket_ids) {
                cached
            } else {
                match self.tokenizer.peek() {
                    None => break,
                    Some(Token::ClosingBracket { bracket_ids, .. })
                        if bracket_ids.intersects(opened_bracket_ids) =>
                    {
                        break;
                    }
                    Some(_) => self.parse_child(opened_bracket_ids, level + 1),
                }
            };
            if child.is_empty_list() {
                continue;
            }
            items.push(child);
        }

        if self.old_node_reader.is_some() {
            concat_23_trees(items)
        } else {
            concat_23_trees_of_same_height(items)
        }
    }

    fn try_read_child_from_cache(&mut self, opened_bracket_ids: SmallSet) -> Option<Arc<AstNode>> {
        let reader = self.old_node_reader.as_mut()?;
        let cur_offset = self.tokenizer.offset();
        let max_cacheable = self.position_mapper.get_distance_to_next_change(cur_offset);
        if max_cacheable.is_some_and(Length::is_zero) {
            return None;
        }
        let offset_before = self.position_mapper.get_offset_before_change(cur_offset);
        let cached = reader.read_longest_node_at(offset_before, |cur_node| {
            // Cannot reuse nodes that contain or touch an edited offset (`parser.ts:112-116`).
            if let Some(max_len) = max_cacheable
                && !(cur_node.length() < max_len)
            {
                return false;
            }
            cur_node.can_be_reused(opened_bracket_ids)
        })?;
        self.stats.nodes_reused += 1;
        self.tokenizer.skip(cached.length());
        Some(cached)
    }

    fn parse_child(&mut self, opened_bracket_ids: SmallSet, level: usize) -> Arc<AstNode> {
        self.stats.nodes_constructed += 1;
        let token = self.tokenizer.read().expect("peeked token");
        match token {
            Token::ClosingBracket {
                length,
                bracket_ids,
                is_colorized,
                ..
            } => AstNode::unexpected_closing(length, bracket_ids, is_colorized),
            Token::Text { length } => AstNode::text(length),
            Token::OpeningBracket {
                length,
                bracket_id,
                bracket_ids,
                ast_node,
            } => {
                if level > 300 {
                    return AstNode::text(length);
                }
                let child = self.parse_list(opened_bracket_ids.merge(bracket_ids), level + 1);
                let closes_this = matches!(
                    self.tokenizer.peek(),
                    Some(Token::ClosingBracket {
                        bracket_id: close_first,
                        bracket_ids: close_ids,
                        ..
                    }) if *close_first == bracket_id || close_ids.intersects(bracket_ids)
                );
                if closes_this {
                    let Some(Token::ClosingBracket { ast_node: close_node, .. }) = self.tokenizer.read() else {
                        unreachable!();
                    };
                    AstNode::pair(ast_node, child, Some(close_node))
                } else {
                    AstNode::pair(ast_node, child, None)
                }
            }
        }
    }
}

/// One colorizable bracket token collected from the AST for a single line (`BracketInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CollectedBracket {
    pub col_start: usize,
    pub col_end: usize,
    pub nesting_level: usize,
    pub is_invalid: bool,
}

/// Queries all brackets on `line_idx` in O(log N + brackets_on_line) time (`collectBrackets` in `bracketPairsTree.ts`).
pub(crate) fn collect_brackets_on_line(
    root: &AstNode,
    line_idx: usize,
    line_char_len: usize,
    only_colorized_brackets: bool,
) -> Vec<CollectedBracket> {
    let mut out = Vec::new();
    if line_char_len == 0 {
        return out;
    }
    let start_offset = Length::from_usize(line_idx, 0);
    let end_offset = Length::from_usize(line_idx, line_char_len);
    collect_brackets_rec(
        root,
        Length::ZERO,
        root.length(),
        start_offset,
        end_offset,
        line_idx as u32,
        0,
        only_colorized_brackets,
        false,
        &mut out,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_brackets_rec(
    mut node: &AstNode,
    mut node_start: Length,
    mut node_end: Length,
    start_offset: Length,
    end_offset: Length,
    target_line: u32,
    mut level: usize,
    only_colorized_brackets: bool,
    mut parent_pair_is_incomplete: bool,
    out: &mut Vec<CollectedBracket>,
) {
    loop {
        if level > 200 {
            return;
        }
        match node {
            AstNode::List { children, children_len, .. } => {
                let mut tail_called = false;
                for slot in &children[..*children_len as usize] {
                    let Some(child) = slot.as_deref() else {
                        continue;
                    };
                    node_end = node_start.add(child.length());
                    if node_start <= end_offset && node_end >= start_offset {
                        if node_end >= end_offset {
                            node = child;
                            parent_pair_is_incomplete = false;
                            tail_called = true;
                            break;
                        }
                        collect_brackets_rec(
                            child,
                            node_start,
                            node_end,
                            start_offset,
                            end_offset,
                            target_line,
                            level,
                            only_colorized_brackets,
                            false,
                            out,
                        );
                    }
                    node_start = node_end;
                }
                if tail_called {
                    continue;
                }
                return;
            }
            AstNode::Pair { opening, child, closing, .. } => {
                let colorize = !only_colorized_brackets
                    || match (opening.as_ref(), closing.as_deref()) {
                        (
                            AstNode::Bracket { open_id, .. },
                            Some(AstNode::Bracket { colorized_ids, .. }),
                        ) => colorized_ids.intersects(SmallSet::singleton(*open_id)),
                        (AstNode::Bracket { colorized_ids, .. }, None) => !colorized_ids.is_empty(),
                        _ => false,
                    };
                let is_incomplete = closing.is_none();
                let next_level = if colorize { level + 1 } else { level };
                let slots: [Option<&AstNode>; 3] = [
                    Some(opening.as_ref()),
                    child.as_deref(),
                    closing.as_deref(),
                ];
                let mut tail_called = false;
                for slot in slots.into_iter().flatten() {
                    node_end = node_start.add(slot.length());
                    if node_start <= end_offset && node_end >= start_offset {
                        let is_bracket = matches!(slot, AstNode::Bracket { .. });
                        if node_end >= end_offset && !is_bracket {
                            node = slot;
                            level = next_level;
                            parent_pair_is_incomplete = is_incomplete;
                            tail_called = true;
                            break;
                        }
                        if colorize || !is_bracket {
                            collect_brackets_rec(
                                slot,
                                node_start,
                                node_end,
                                start_offset,
                                end_offset,
                                target_line,
                                next_level,
                                only_colorized_brackets,
                                is_incomplete,
                                out,
                            );
                        }
                    }
                    node_start = node_end;
                }
                if tail_called {
                    continue;
                }
                return;
            }
            AstNode::UnexpectedClosingBracket { is_colorized, .. } => {
                if (!only_colorized_brackets || *is_colorized)
                    && node_start.lines == target_line
                    && node_end.lines == target_line
                    && node_end.cols > node_start.cols
                {
                    out.push(CollectedBracket {
                        col_start: node_start.cols as usize,
                        col_end: node_end.cols as usize,
                        nesting_level: level.saturating_sub(1),
                        is_invalid: true,
                    });
                }
                return;
            }
            AstNode::Bracket { .. } => {
                if node_start.lines == target_line
                    && node_end.lines == target_line
                    && node_end.cols > node_start.cols
                {
                    out.push(CollectedBracket {
                        col_start: node_start.cols as usize,
                        col_end: node_end.cols as usize,
                        nesting_level: level.saturating_sub(1),
                        is_invalid: parent_pair_is_incomplete,
                    });
                }
                return;
            }
            AstNode::Text { .. } => return,
        }
    }
}
