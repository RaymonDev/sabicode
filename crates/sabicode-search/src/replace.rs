//! Replace strings, shared by the editor's Find widget and the Search view:
//! - `ReplacePattern` ports `parseReplaceString` / `ReplacePattern.buildReplaceString`
//!   (`reference/vscode/src/vs/editor/contrib/find/browser/replacePattern.ts`).
//! - `build_replace_string_with_case_preserved` ports `buildReplaceStringWithCasePreserved`
//!   (`reference/vscode/src/vs/base/common/search.ts`).

use regex::Captures;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Static(String),
    /// A match index (`$&` / `$0` is 0) with the case operations (`\u \U \l \L`) written before it.
    Match { index: usize, case_ops: Vec<char> },
}

/// A parsed replace string. Static when it has no `$n` / `$&` references.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacePattern {
    pieces: Vec<Piece>,
}

impl ReplacePattern {
    /// The replace string taken literally (Find and Search without Regular Expression).
    pub fn from_static(value: &str) -> Self {
        Self { pieces: vec![Piece::Static(value.to_string())] }
    }

    /// `parseReplaceString`, for regular expressions:
    /// `\n` LF, `\t` tab, `\\` a backslash, `\u` / `\l` upper- or lower-case one character of the next
    /// match reference and `\U` / `\L` all of it, `$$` a dollar sign, `$&` and `$0` the whole match,
    /// `$n` / `$nn` (below 100) a group. Everything else stays as written.
    pub fn parse(replace: &str) -> Self {
        let chars: Vec<char> = replace.chars().collect();
        let len = chars.len();
        let mut b = Builder { source: &chars, last: 0, pieces: Vec::new(), current: String::new() };
        let mut case_ops: Vec<char> = Vec::new();
        let mut i = 0;
        while i < len {
            let ch = chars[i];
            if ch == '\\' {
                i += 1;
                if i >= len {
                    // The string ends with a `\`.
                    break;
                }
                match chars[i] {
                    '\\' => {
                        b.emit_unchanged(i - 1);
                        b.emit_static("\\", i + 1);
                    }
                    'n' => {
                        b.emit_unchanged(i - 1);
                        b.emit_static("\n", i + 1);
                    }
                    't' => {
                        b.emit_unchanged(i - 1);
                        b.emit_static("\t", i + 1);
                    }
                    op @ ('u' | 'U' | 'l' | 'L') => {
                        b.emit_unchanged(i - 1);
                        b.emit_static("", i + 1);
                        case_ops.push(op);
                    }
                    _ => {}
                }
                i += 1;
                continue;
            }
            if ch == '$' {
                i += 1;
                if i >= len {
                    // The string ends with a `$`.
                    break;
                }
                let next = chars[i];
                if next == '$' {
                    b.emit_unchanged(i - 1);
                    b.emit_static("$", i + 1);
                    i += 1;
                    continue;
                }
                if next == '0' || next == '&' {
                    b.emit_unchanged(i - 1);
                    b.emit_match(0, i + 1, &case_ops);
                    case_ops.clear();
                    i += 1;
                    continue;
                }
                if let Some(d) = next.to_digit(10).filter(|&d| d >= 1) {
                    let mut index = d as usize;
                    if let Some(d2) = chars.get(i + 1).and_then(|c| c.to_digit(10)) {
                        // `$nn`
                        i += 1;
                        index = index * 10 + d2 as usize;
                        b.emit_unchanged(i - 2);
                        b.emit_match(index, i + 1, &case_ops);
                    } else {
                        b.emit_unchanged(i - 1);
                        b.emit_match(index, i + 1, &case_ops);
                    }
                    case_ops.clear();
                    i += 1;
                    continue;
                }
            }
            i += 1;
        }
        b.finalize()
    }

    fn static_value(&self) -> Option<&str> {
        match self.pieces.as_slice() {
            [] => Some(""),
            [Piece::Static(s)] => Some(s),
            _ => None,
        }
    }

    /// `buildReplaceString`: `matches[0]` is the whole match and `matches[n]` group `n` (empty when the
    /// group did not take part). Preserve Case applies to a static replace string only, as in VS Code.
    pub fn build(&self, matches: &[&str], preserve_case: bool) -> String {
        if let Some(value) = self.static_value() {
            return if preserve_case {
                build_replace_string_with_case_preserved(matches, value)
            } else {
                value.to_string()
            };
        }
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Static(s) => out.push_str(s),
                Piece::Match { index, case_ops } => {
                    let m = substitute(*index, matches);
                    if case_ops.is_empty() {
                        out.push_str(&m);
                    } else {
                        out.push_str(&apply_case_ops(&m, case_ops));
                    }
                }
            }
        }
        out
    }

    /// [`Self::build`] for a regex match.
    pub fn build_from_captures(&self, caps: &Captures<'_>, preserve_case: bool) -> String {
        let matches: Vec<&str> = caps.iter().map(|m| m.map_or("", |m| m.as_str())).collect();
        self.build(&matches, preserve_case)
    }
}

struct Builder<'a> {
    source: &'a [char],
    last: usize,
    pieces: Vec<Piece>,
    current: String,
}

impl Builder<'_> {
    fn emit_unchanged(&mut self, to: usize) {
        if to > self.last {
            self.current.extend(&self.source[self.last..to]);
        }
        self.last = to;
    }

    fn emit_static(&mut self, value: &str, to: usize) {
        self.current.push_str(value);
        self.last = to;
    }

    fn emit_match(&mut self, index: usize, to: usize, case_ops: &[char]) {
        if !self.current.is_empty() {
            self.pieces.push(Piece::Static(std::mem::take(&mut self.current)));
        }
        self.pieces.push(Piece::Match { index, case_ops: case_ops.to_vec() });
        self.last = to;
    }

    fn finalize(mut self) -> ReplacePattern {
        self.emit_unchanged(self.source.len());
        if !self.current.is_empty() {
            self.pieces.push(Piece::Static(std::mem::take(&mut self.current)));
        }
        ReplacePattern { pieces: self.pieces }
    }
}

/// `ReplacePattern._substitute`: `$12` with fewer than 12 groups is group 1 followed by `2`.
fn substitute(index: usize, matches: &[&str]) -> String {
    let Some(whole) = matches.first() else { return String::new() };
    if index == 0 {
        return whole.to_string();
    }
    let mut remainder = String::new();
    let mut index = index;
    while index > 0 {
        if index < matches.len() {
            return format!("{}{remainder}", matches[index]);
        }
        remainder.insert_str(0, &(index % 10).to_string());
        index /= 10;
    }
    format!("${remainder}")
}

fn apply_case_ops(m: &str, ops: &[char]) -> String {
    let chars: Vec<char> = m.chars().collect();
    let mut out = String::with_capacity(m.len());
    let mut op = 0;
    for (idx, &c) in chars.iter().enumerate() {
        let Some(&kind) = ops.get(op) else {
            out.extend(&chars[idx..]);
            break;
        };
        match kind {
            'U' => out.extend(c.to_uppercase()),
            'u' => {
                out.extend(c.to_uppercase());
                op += 1;
            }
            'L' => out.extend(c.to_lowercase()),
            'l' => {
                out.extend(c.to_lowercase());
                op += 1;
            }
            _ => out.push(c),
        }
    }
    out
}

/// `buildReplaceStringWithCasePreserved`: gives `pattern` the case of `matches[0]` (all upper, all lower,
/// capitalized), part by part when both are split the same way by `-` or `_`.
pub fn build_replace_string_with_case_preserved(matches: &[&str], pattern: &str) -> String {
    let Some(&m) = matches.first().filter(|m| !m.is_empty()) else {
        return pattern.to_string();
    };
    let hyphens = same_parts(m, pattern, '-');
    let underscores = same_parts(m, pattern, '_');
    if hyphens && !underscores {
        return build_for_separator(m, pattern, '-');
    } else if !hyphens && underscores {
        return build_for_separator(m, pattern, '_');
    }
    let first = m.chars().next().unwrap_or_default();
    let mut rest = pattern.chars();
    if m.to_uppercase() == m {
        pattern.to_uppercase()
    } else if m.to_lowercase() == m {
        pattern.to_lowercase()
    } else if first.to_lowercase().ne(std::iter::once(first)) && let Some(p0) = rest.next() {
        p0.to_uppercase().chain(rest).collect()
    } else if first.to_uppercase().ne(std::iter::once(first)) && let Some(p0) = rest.next() {
        p0.to_lowercase().chain(rest).collect()
    } else {
        pattern.to_string()
    }
}

fn same_parts(m: &str, pattern: &str, separator: char) -> bool {
    m.contains(separator) && pattern.contains(separator) && m.split(separator).count() == pattern.split(separator).count()
}

fn build_for_separator(m: &str, pattern: &str, separator: char) -> String {
    let parts: Vec<&str> = m.split(separator).collect();
    pattern
        .split(separator)
        .enumerate()
        .map(|(i, p)| build_replace_string_with_case_preserved(&[parts[i]], p))
        .collect::<Vec<_>>()
        .join(&separator.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(replace: &str, matches: &[&str]) -> String {
        ReplacePattern::parse(replace).build(matches, false)
    }

    #[test]
    fn parses_like_vscode() {
        let m = ["foo_12", "12", "foo"];
        assert_eq!(build("$1_v2", &m), "12_v2");
        assert_eq!(build("[$&]", &m), "[foo_12]");
        assert_eq!(build("$0", &m), "foo_12");
        assert_eq!(build("$$1", &m), "$1");
        assert_eq!(build("$2$1", &m), "foo12");
        // `$12` with two groups: group 1, then `2`; `$9` with no group 9 stays as written.
        assert_eq!(build("$12", &m), "122");
        assert_eq!(build("$9", &m), "$9");
        assert_eq!(build("a\\nb\\tc\\\\d", &m), "a\nb\tc\\d");
        assert_eq!(build("\\u$2 \\U$2 \\L$0", &m), "Foo FOO foo_12");
        assert_eq!(build("x\\q$", &m), "x\\q$");
        assert_eq!(build("", &m), "");
    }

    #[test]
    fn preserves_case_like_vscode() {
        let p = |m: &str, r: &str| build_replace_string_with_case_preserved(&[m], r);
        assert_eq!(p("FOO", "bar"), "BAR");
        assert_eq!(p("foo", "Bar"), "bar");
        assert_eq!(p("Foo", "bar"), "Bar");
        assert_eq!(p("fOO", "Bar"), "bar");
        assert_eq!(p("foo_Bar", "baz_qux"), "baz_Qux");
        assert_eq!(p("foo-bar", "baz-qux-x"), "baz-qux-x");
        assert_eq!(p("123", "bar"), "BAR");
        assert_eq!(ReplacePattern::parse("bar").build(&["FOO"], true), "BAR");
        // A pattern with references ignores Preserve Case.
        assert_eq!(ReplacePattern::parse("$0x").build(&["FOO"], true), "FOOx");
    }
}
