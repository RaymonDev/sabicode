//! TextMate grammar engine — a Rust port of the core of `vscode-textmate` (the tokenizer behind
//! `src/vs/workbench/services/textMate`).
//!
//! - Loads VS Code `.tmLanguage.json` grammars from the built-in extensions.
//! - Resolves `include`s: `#repo-rule` (with nested repositories), `$self`, `$base`, and cross-grammar
//!   `source.x` / `source.x#rule` (e.g. fenced code blocks in Markdown, CSS/JS inside HTML).
//! - Tokenizes line by line with a carried rule stack: `match`, `begin`/`end`, `begin`/`while`,
//!   `captures` / `beginCaptures` / `endCaptures` (including captures with nested `patterns`),
//!   `contentName`, `applyEndPatternLast`, back-referenced `end` patterns (`\1`), and `\A` / `\G` anchors.
//! - Regexes run on `fancy-regex` in Oniguruma mode (pure Rust; no C toolchain required).
//!
//! Not implemented: grammar injections (`injections` / `injectTo`).

use fancy_regex::{Regex, RegexBuilder};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub type RuleId = usize;
pub type ScopeList = Arc<Vec<Arc<str>>>;

/// Lines longer than this are not tokenized (VS Code's `editor.maxTokenizationLineLength`).
pub const MAX_TOKENIZATION_LINE_LENGTH: usize = 20_000;
const BACKTRACK_LIMIT: usize = 100_000;
const MAX_REGEX_SOURCE_LEN: usize = 8192;
/// A character that never occurs in source text; substituted for disabled `\A` / `\G` anchors, like vscode-textmate.
const NEVER_MATCH: &str = "\u{FFFF}";

/// Compiles a grammar regex with Oniguruma (Ruby syntax) semantics: `^`/`$` always match at line
/// boundaries (hence the `(?m)` prefix, which in fancy-regex's Oniguruma mode does *not* make `.` match `\n`).
fn compile_regex(src: &str) -> Option<Arc<Regex>> {
    // fancy-regex's analysis is super-linear on a few giant generated patterns (the 14 KB one in the
    // JSON-snippets grammar never finishes compiling); every real-language pattern is far below this.
    if src.len() > MAX_REGEX_SOURCE_LEN {
        return None;
    }
    RegexBuilder::new(&format!("(?m){}", normalize_oniguruma(src)))
        .oniguruma_mode(true)
        .backtrack_limit(BACKTRACK_LIMIT)
        .build()
        .ok()
        .map(Arc::new)
}

/// Rewrites Oniguruma-only syntax that fancy-regex does not parse into an equivalent form: the
/// multi-code-point escape `\x{FEFF FFFE FFFF}` (used throughout the YAML grammar) becomes
/// `\x{FEFF}\x{FFFE}\x{FFFF}`.
fn normalize_oniguruma(src: &str) -> std::borrow::Cow<'_, str> {
    if !src.contains(r"\x{") {
        return std::borrow::Cow::Borrowed(src);
    }
    let mut out = String::with_capacity(src.len() + 16);
    let mut rest = src;
    while let Some(i) = rest.find('\\') {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        if let Some(body) = after.strip_prefix(r"\x{")
            && let Some(close) = body.find('}')
            && body[..close].contains(' ')
        {
            for cp in body[..close].split_whitespace() {
                out.push_str(r"\x{");
                out.push_str(cp);
                out.push('}');
            }
            rest = &body[close + 1..];
            continue;
        }
        // Copy the escape pair verbatim so an escaped backslash never starts a new escape.
        let mut chars = after.chars();
        out.extend(chars.next());
        out.extend(chars.next());
        rest = chars.as_str();
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

fn has_anchor(src: &str) -> bool {
    let b = src.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'\\' {
            if b[i + 1] == b'A' || b[i + 1] == b'G' {
                return true;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

/// Replaces `\A` (only valid on the first line at column 0) and `\G` (only valid at the anchor position)
/// with a never-matching character when they are not allowed at the current scan position.
fn apply_anchors(src: &str, allow_a: bool, allow_g: bool) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('A') if !allow_a => out.push_str(NEVER_MATCH),
            Some('G') if !allow_g => out.push_str(NEVER_MATCH),
            Some(n) => {
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn has_backrefs(src: &str) -> bool {
    let b = src.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'\\' {
            if b[i + 1].is_ascii_digit() {
                return true;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

/// Substitutes `\1`..`\9` in an `end`/`while` pattern with the (escaped) text captured by `begin`.
fn resolve_backrefs(src: &str, line: &str, caps: &[Option<(usize, usize)>]) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some(d) if d.is_ascii_digit() => {
                chars.next();
                let idx = d.to_digit(10).unwrap_or(0) as usize;
                let text = caps
                    .get(idx)
                    .copied()
                    .flatten()
                    .map(|(s, e)| &line[s..e])
                    .unwrap_or("");
                out.push_str(&fancy_regex::escape(text));
            }
            Some(n) => {
                chars.next();
                out.push('\\');
                out.push(n);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Expands `$1` / `${1}` / `${1:/downcase}` in a rule `name` using the current captures.
fn expand_name(name: &str, line: &str, caps: &[Option<(usize, usize)>]) -> String {
    if !name.contains('$') {
        return name.to_string();
    }
    static NAME_SUBST: OnceLock<Regex> = OnceLock::new();
    let re = NAME_SUBST
        .get_or_init(|| Regex::new(r"\$(\d+)|\$\{(\d+):/(downcase|upcase)\}").expect("static regex"));
    let mut out = String::new();
    let mut last = 0;
    for m in re.captures_iter(name).flatten() {
        let whole = m.get(0).expect("group 0");
        out.push_str(&name[last..whole.start()]);
        let idx: usize = m
            .get(1)
            .or_else(|| m.get(2))
            .and_then(|g| g.as_str().parse().ok())
            .unwrap_or(0);
        let mut text = caps
            .get(idx)
            .copied()
            .flatten()
            .map(|(s, e)| line[s..e].trim_start_matches('.').to_string())
            .unwrap_or_default();
        match m.get(3).map(|g| g.as_str()) {
            Some("downcase") => text = text.to_lowercase(),
            Some("upcase") => text = text.to_uppercase(),
            _ => {}
        }
        out.push_str(&text);
        last = whole.end();
    }
    out.push_str(&name[last..]);
    out
}

struct RegexSource {
    src: String,
    anchored: bool,
    variants: [OnceLock<Option<Arc<Regex>>>; 4],
}

impl RegexSource {
    fn new(src: &str) -> Self {
        Self {
            src: src.to_string(),
            anchored: has_anchor(src),
            variants: std::array::from_fn(|_| OnceLock::new()),
        }
    }

    fn get(&self, allow_a: bool, allow_g: bool) -> Option<Arc<Regex>> {
        let idx = if self.anchored {
            usize::from(allow_a) | (usize::from(allow_g) << 1)
        } else {
            0
        };
        self.variants[idx]
            .get_or_init(|| {
                if self.anchored {
                    compile_regex(&apply_anchors(&self.src, allow_a, allow_g))
                } else {
                    compile_regex(&self.src)
                }
            })
            .clone()
    }

    fn variant_key(&self, allow_a: bool, allow_g: bool) -> usize {
        if self.anchored {
            usize::from(allow_a) | (usize::from(allow_g) << 1)
        } else {
            0
        }
    }
}

#[derive(Clone)]
struct CaptureRule {
    name: Option<String>,
    /// Container rule used to re-tokenize the captured text.
    patterns: Option<RuleId>,
}

enum RuleKind {
    Match {
        re: RegexSource,
        captures: Vec<Option<CaptureRule>>,
    },
    BeginEnd {
        begin: RegexSource,
        begin_captures: Vec<Option<CaptureRule>>,
        end_src: String,
        end_static: Option<RegexSource>,
        end_captures: Vec<Option<CaptureRule>>,
        content_name: Option<String>,
        patterns: RuleId,
        apply_end_last: bool,
    },
    BeginWhile {
        begin: RegexSource,
        begin_captures: Vec<Option<CaptureRule>>,
        while_src: String,
        while_static: Option<RegexSource>,
        while_captures: Vec<Option<CaptureRule>>,
        content_name: Option<String>,
        patterns: RuleId,
    },
    Container {
        patterns: Vec<RuleId>,
        leaves: OnceLock<Arc<Vec<RuleId>>>,
    },
}

struct Rule {
    name: Option<String>,
    kind: RuleKind,
}

// ---------------------------------------------------------------------------------------------
// Scope selectors (port of vscode-textmate `matcher.ts`), used by injections
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Selector {
    /// Descendant path: each name must match a later scope than the previous one.
    Path(Vec<String>),
    Not(Option<Box<Selector>>),
    And(Vec<Selector>),
    Or(Vec<Selector>),
}

/// `scope` equals `name` or starts with `name` followed by a `.` (`string.quoted` matches `string`).
fn scope_matches(scope: &str, name: &str) -> bool {
    scope == name || (scope.starts_with(name) && scope.as_bytes().get(name.len()) == Some(&b'.'))
}

impl Selector {
    fn matches(&self, scopes: &[Arc<str>]) -> bool {
        match self {
            Selector::Path(names) => {
                if scopes.len() < names.len() {
                    return false;
                }
                let mut from = 0;
                names.iter().all(|n| match scopes[from..].iter().position(|s| scope_matches(s, n)) {
                    Some(i) => {
                        from += i + 1;
                        true
                    }
                    None => false,
                })
            }
            Selector::Not(inner) => inner.as_ref().is_some_and(|m| !m.matches(scopes)),
            Selector::And(v) => v.iter().all(|m| m.matches(scopes)),
            Selector::Or(v) => v.iter().any(|m| m.matches(scopes)),
        }
    }
}

/// Tokens of a selector, like vscode-textmate's `/([LR]:|[\w\.:][\w\.:\-]*|[\,\|\-\(\)])/g`
/// (other characters, e.g. `*`, are skipped).
fn selector_tokens(src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let is_start = |c: char| c.is_alphanumeric() || c == '_' || c == '.' || c == ':';
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if (c == 'L' || c == 'R') && chars.get(i + 1) == Some(&':') {
            out.push(format!("{c}:"));
            i += 2;
        } else if is_start(c) {
            let st = i;
            i += 1;
            while i < chars.len() && (is_start(chars[i]) || chars[i] == '-') {
                i += 1;
            }
            out.push(chars[st..i].iter().collect());
        } else {
            if matches!(c, ',' | '|' | '-' | '(' | ')') {
                out.push(c.to_string());
            }
            i += 1;
        }
    }
    out
}

struct SelectorParser {
    tokens: Vec<String>,
    pos: usize,
}

impl SelectorParser {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }

    fn is_identifier(t: Option<&str>) -> bool {
        t.is_some_and(|t| t.chars().any(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == ':'))
    }

    fn operand(&mut self) -> Option<Selector> {
        match self.peek() {
            Some("-") => {
                self.pos += 1;
                Some(Selector::Not(self.operand().map(Box::new)))
            }
            Some("(") => {
                self.pos += 1;
                let e = self.inner_expression();
                if self.peek() == Some(")") {
                    self.pos += 1;
                }
                Some(e)
            }
            t if Self::is_identifier(t) => {
                let mut names = Vec::new();
                while Self::is_identifier(self.peek()) {
                    names.push(self.tokens[self.pos].clone());
                    self.pos += 1;
                }
                Some(Selector::Path(names))
            }
            _ => None,
        }
    }

    fn conjunction(&mut self) -> Selector {
        let mut v = Vec::new();
        while let Some(m) = self.operand() {
            v.push(m);
        }
        Selector::And(v)
    }

    fn inner_expression(&mut self) -> Selector {
        let mut v = vec![self.conjunction()];
        while matches!(self.peek(), Some("|") | Some(",")) {
            while matches!(self.peek(), Some("|") | Some(",")) {
                self.pos += 1;
            }
            v.push(self.conjunction());
        }
        Selector::Or(v)
    }
}

/// Parses an injection selector into `(matcher, priority)` alternatives; `L:` = -1 (wins ties against the
/// grammar's own rules), `R:` = 1, none = 0.
fn parse_injection_selector(src: &str) -> Vec<(Selector, i8)> {
    let mut p = SelectorParser {
        tokens: selector_tokens(src),
        pos: 0,
    };
    let mut out = Vec::new();
    while p.peek().is_some() {
        let mut priority = 0;
        if let Some(t) = p.peek()
            && t.len() == 2
            && t.ends_with(':')
        {
            priority = if t == "L:" { -1 } else { 1 };
            p.pos += 1;
        }
        out.push((p.conjunction(), priority));
        if p.peek() != Some(",") {
            break;
        }
        p.pos += 1;
    }
    out
}

/// An injection: patterns spliced into every scan position whose scope stack matches `selector`.
struct Injection {
    selector: Selector,
    priority: i8,
    /// Container of the injected patterns.
    rule: RuleId,
}

/// A grammar compiled together with every grammar it (transitively) includes.
pub struct CompiledGrammar {
    pub scope_name: String,
    rules: Vec<Rule>,
    root: RuleId,
    /// The root grammar's own `injections` plus grammars that declare `injectTo` this scope.
    injections: Vec<Injection>,
    /// Cache of dynamic (back-referenced) `end`/`while` regexes.
    dynamic: Mutex<HashMap<(String, usize), Option<Arc<Regex>>>>,
}

/// One entry of the tokenizer's rule stack (the state carried from line to line).
#[derive(Clone)]
struct Frame {
    rule: RuleId,
    /// Resolved `end` (BeginEnd) or `while` (BeginWhile) source for this instance.
    end_src: Option<Arc<str>>,
    name_scopes: ScopeList,
    content_scopes: ScopeList,
    /// Position where this frame was pushed, only meaningful on the line it was pushed.
    enter_pos: Option<usize>,
    /// `\G` anchor position, only meaningful on the current line.
    anchor_pos: Option<usize>,
}

impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        self.rule == other.rule
            && self.end_src == other.end_src
            && self.content_scopes == other.content_scopes
            && self.name_scopes == other.name_scopes
    }
}

/// Tokenizer state at the start of a line.
#[derive(Clone, PartialEq)]
pub struct LineState {
    frames: Vec<Frame>,
}

impl LineState {
    /// Number of open rules (1 = only the grammar root).
    pub fn depth(&self) -> usize {
        self.frames.len()
    }

    /// Content scopes of the innermost open rule.
    pub fn scopes(&self) -> Vec<String> {
        self.frames
            .last()
            .map(|f| f.content_scopes.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    }
}

/// A token: byte range within the line and its scope stack (outermost first).
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub start: usize,
    pub end: usize,
    pub scopes: ScopeList,
}

fn push_scopes(base: &ScopeList, name: Option<&str>) -> ScopeList {
    match name {
        Some(n) if !n.trim().is_empty() => {
            let mut v: Vec<Arc<str>> = base.as_ref().clone();
            v.extend(n.split_whitespace().map(Arc::from));
            Arc::new(v)
        }
        _ => Arc::clone(base),
    }
}

fn emit(out: &mut Vec<Token>, start: usize, end: usize, scopes: &ScopeList) {
    if start >= end {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.end == start
        && (Arc::ptr_eq(&last.scopes, scopes) || last.scopes == *scopes)
    {
        last.end = end;
        return;
    }
    out.push(Token {
        start,
        end,
        scopes: Arc::clone(scopes),
    });
}

#[derive(Clone, Copy)]
enum Candidate {
    End,
    Rule(RuleId),
}

type Caps = Vec<Option<(usize, usize)>>;

fn captures_to_vec(c: &fancy_regex::Captures<'_, str>) -> Caps {
    (0..c.len()).map(|i| c.get(i).map(|m| (m.start(), m.end()))).collect()
}

// ---------------------------------------------------------------------------------------------
// Grammar compilation
// ---------------------------------------------------------------------------------------------

struct Builder<'a> {
    rules: Vec<Rule>,
    /// Memo keyed by the address of the rule's JSON node. Every node we take an address of is owned by an
    /// `Arc<Value>` in `loaded` or `keep_alive`, which live for the whole build, so addresses are never reused.
    memo: HashMap<usize, RuleId>,
    root_of: HashMap<String, RuleId>,
    loaded: HashMap<String, Arc<Value>>,
    keep_alive: Vec<Arc<Value>>,
    loader: &'a dyn Fn(&str) -> Option<Value>,
}

/// Re-borrows a JSON node owned by an `Arc<Value>` held in the builder for the whole build.
///
/// SAFETY: callers only pass pointers into values owned by `Builder::loaded` / `Builder::keep_alive`
/// (or by an `Arc` in the current `repos` stack, which is itself kept alive by those), which are never
/// mutated or dropped before the build finishes.
unsafe fn stable<'x>(p: *const Value) -> &'x Value {
    unsafe { &*p }
}

impl Builder<'_> {
    fn reserve(&mut self) -> RuleId {
        self.rules.push(Rule {
            name: None,
            kind: RuleKind::Container {
                patterns: Vec::new(),
                leaves: OnceLock::new(),
            },
        });
        self.rules.len() - 1
    }

    fn grammar(&mut self, scope: &str) -> Option<Arc<Value>> {
        if let Some(g) = self.loaded.get(scope) {
            return Some(Arc::clone(g));
        }
        let g = Arc::new((self.loader)(scope)?);
        self.loaded.insert(scope.to_string(), Arc::clone(&g));
        Some(g)
    }

    /// Compiles (once) the root rule of grammar `scope`.
    fn grammar_root(&mut self, scope: &str) -> Option<RuleId> {
        if let Some(&id) = self.root_of.get(scope) {
            return Some(id);
        }
        let g = self.grammar(scope)?;
        let id = self.reserve();
        self.root_of.insert(scope.to_string(), id);
        let repos = vec![Arc::clone(&g)];
        let patterns = self.compile_patterns(g.get("patterns"), &repos, scope);
        self.rules[id] = Rule {
            name: None,
            kind: RuleKind::Container {
                patterns,
                leaves: OnceLock::new(),
            },
        };
        Some(id)
    }

    fn compile_patterns(&mut self, v: Option<&Value>, repos: &[Arc<Value>], scope: &str) -> Vec<RuleId> {
        let Some(arr) = v.and_then(Value::as_array) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|p| self.compile_rule(p, repos, scope))
            .collect()
    }

    fn lookup_repo(repos: &[Arc<Value>], name: &str) -> Option<(usize, *const Value)> {
        repos.iter().enumerate().rev().find_map(|(i, r)| {
            r.get("repository")
                .and_then(|repo| repo.get(name))
                .map(|v| (i, v as *const Value))
        })
    }

    fn resolve_include(&mut self, inc: &str, repos: &[Arc<Value>], scope: &str) -> Option<RuleId> {
        if inc == "$self" || inc == "$base" {
            return self.grammar_root(scope);
        }
        if let Some(name) = inc.strip_prefix('#') {
            let (level, ptr) = Self::lookup_repo(repos, name)?;
            // SAFETY: `ptr` points into a repository owned by an `Arc` in `repos`, kept alive by the builder.
            let value = unsafe { stable(ptr) };
            let outer = repos[..=level].to_vec();
            return self.compile_rule(value, &outer, scope);
        }
        // Cross-grammar include: `source.js` or `source.js#rule`.
        let (other, rule) = match inc.split_once('#') {
            Some((s, r)) => (s, Some(r)),
            None => (inc, None),
        };
        match rule {
            None => self.grammar_root(other),
            Some(r) => {
                let g = self.grammar(other)?;
                let ptr = g.get("repository")?.get(r)? as *const Value;
                // SAFETY: `g` is owned by `self.loaded` for the whole build.
                let value = unsafe { stable(ptr) };
                self.compile_rule(value, &[g], other)
            }
        }
    }

    /// Compiles a rule node (memoised by node address, so recursive repository references terminate).
    /// `v` must be owned by a value the builder keeps alive.
    fn compile_rule(&mut self, v: &Value, repos: &[Arc<Value>], scope: &str) -> Option<RuleId> {
        if let Some(inc) = v.get("include").and_then(Value::as_str) {
            return self.resolve_include(inc, repos, scope);
        }
        let memo_key = v as *const Value as usize;
        if let Some(&id) = self.memo.get(&memo_key) {
            return Some(id);
        }
        let id = self.reserve();
        self.memo.insert(memo_key, id);

        // A rule may carry its own nested `repository`; keep a shared handle to it for `#name` lookups.
        let mut local_repos = repos.to_vec();
        if let Some(repo) = v.get("repository") {
            let holder = Arc::new(serde_json::json!({ "repository": repo.clone() }));
            self.keep_alive.push(Arc::clone(&holder));
            local_repos.push(holder);
        }
        let repos = &local_repos[..];

        let name = v.get("name").and_then(Value::as_str).map(str::to_string);
        let content_name = v.get("contentName").and_then(Value::as_str).map(str::to_string);
        let captures = |b: &mut Self, key: &str| -> Option<Vec<Option<CaptureRule>>> {
            let obj = v.get(key)?.as_object()?;
            let max = obj.keys().filter_map(|k| k.parse::<usize>().ok()).max()?;
            let mut out: Vec<Option<CaptureRule>> = vec![None; max + 1];
            for (k, cv) in obj {
                let Ok(i) = k.parse::<usize>() else { continue };
                let patterns = cv.get("patterns").map(|p| {
                    let ids = b.compile_patterns(Some(p), repos, scope);
                    b.rules.push(Rule {
                        name: None,
                        kind: RuleKind::Container {
                            patterns: ids,
                            leaves: OnceLock::new(),
                        },
                    });
                    b.rules.len() - 1
                });
                out[i] = Some(CaptureRule {
                    name: cv.get("name").and_then(Value::as_str).map(str::to_string),
                    patterns,
                });
            }
            Some(out)
        };

        let kind = if let Some(m) = v.get("match").and_then(Value::as_str) {
            RuleKind::Match {
                re: RegexSource::new(m),
                captures: captures(self, "captures").unwrap_or_default(),
            }
        } else if let Some(b) = v.get("begin").and_then(Value::as_str) {
            let shared = captures(self, "captures");
            let begin_captures = captures(self, "beginCaptures")
                .or_else(|| shared.clone())
                .unwrap_or_default();
            let patterns_ids = self.compile_patterns(v.get("patterns"), repos, scope);
            self.rules.push(Rule {
                name: None,
                kind: RuleKind::Container {
                    patterns: patterns_ids,
                    leaves: OnceLock::new(),
                },
            });
            let patterns = self.rules.len() - 1;
            if let Some(w) = v.get("while").and_then(Value::as_str) {
                RuleKind::BeginWhile {
                    begin: RegexSource::new(b),
                    begin_captures,
                    while_src: w.to_string(),
                    while_static: (!has_backrefs(w)).then(|| RegexSource::new(w)),
                    while_captures: captures(self, "whileCaptures").or(shared).unwrap_or_default(),
                    content_name,
                    patterns,
                }
            } else {
                // A begin rule without `end` never ends (vscode-textmate uses `\uFFFF`).
                let e = v.get("end").and_then(Value::as_str).unwrap_or(NEVER_MATCH);
                RuleKind::BeginEnd {
                    begin: RegexSource::new(b),
                    begin_captures,
                    end_src: e.to_string(),
                    end_static: (!has_backrefs(e)).then(|| RegexSource::new(e)),
                    end_captures: captures(self, "endCaptures").or(shared).unwrap_or_default(),
                    content_name,
                    patterns,
                    apply_end_last: v
                        .get("applyEndPatternLast")
                        .is_some_and(|x| x.as_bool() == Some(true) || x.as_i64() == Some(1)),
                }
            }
        } else {
            RuleKind::Container {
                patterns: self.compile_patterns(v.get("patterns"), repos, scope),
                leaves: OnceLock::new(),
            }
        };
        self.rules[id] = Rule { name, kind };
        Some(id)
    }
}

impl CompiledGrammar {
    /// Compiles grammar `scope_name`. `loader` returns the raw JSON of any grammar by scope name.
    pub fn build(scope_name: &str, loader: &dyn Fn(&str) -> Option<Value>) -> Option<Self> {
        Self::build_with_injections(scope_name, loader, &[])
    }

    /// Like [`Self::build`], also compiling the grammars `injectors` (scope names whose `injectTo` lists
    /// `scope_name`), each injected wherever its `injectionSelector` matches.
    pub fn build_with_injections(
        scope_name: &str,
        loader: &dyn Fn(&str) -> Option<Value>,
        injectors: &[String],
    ) -> Option<Self> {
        let mut b = Builder {
            rules: Vec::new(),
            memo: HashMap::new(),
            root_of: HashMap::new(),
            loaded: HashMap::new(),
            keep_alive: Vec::new(),
            loader,
        };
        let root = b.grammar_root(scope_name)?;

        // Like vscode-textmate's `_collectInjections`: only the root grammar's injections apply.
        let mut injections = Vec::new();
        if let Some(g) = b.grammar(scope_name)
            && let Some(map) = g.get("injections").and_then(Value::as_object)
        {
            let repos = vec![Arc::clone(&g)];
            for (selector, rule_json) in map {
                // SAFETY: `rule_json` lives inside `g`, which `b.loaded` keeps alive for the whole build.
                let rule_json = unsafe { stable(rule_json as *const Value) };
                if let Some(rule) = b.compile_rule(rule_json, &repos, scope_name) {
                    for (selector, priority) in parse_injection_selector(selector) {
                        injections.push(Injection { selector, priority, rule });
                    }
                }
            }
        }
        for inj_scope in injectors {
            let Some(g) = b.grammar(inj_scope) else { continue };
            let Some(sel) = g.get("injectionSelector").and_then(Value::as_str).map(str::to_string) else {
                continue;
            };
            if let Some(rule) = b.grammar_root(inj_scope) {
                for (selector, priority) in parse_injection_selector(&sel) {
                    injections.push(Injection { selector, priority, rule });
                }
            }
        }

        Some(Self {
            scope_name: scope_name.to_string(),
            rules: b.rules,
            root,
            injections,
            dynamic: Mutex::new(HashMap::new()),
        })
    }

    /// Diagnostic: `(total, failed)` count of `match`/`begin` regexes, compiling every one of them.
    /// Failures are Oniguruma constructs `fancy-regex` does not support; those rules are skipped.
    pub fn regex_compile_stats(&self) -> (usize, usize) {
        let mut total = 0;
        let mut failed = 0;
        for r in &self.rules {
            let src = match &r.kind {
                RuleKind::Match { re, .. } => re,
                RuleKind::BeginEnd { begin, .. } | RuleKind::BeginWhile { begin, .. } => begin,
                RuleKind::Container { .. } => continue,
            };
            total += 1;
            if src.get(true, true).is_none() {
                failed += 1;
            }
        }
        (total, failed)
    }

    pub fn initial_state(&self) -> LineState {
        let scopes: ScopeList = Arc::new(vec![Arc::from(self.scope_name.as_str())]);
        LineState {
            frames: vec![Frame {
                rule: self.root,
                end_src: None,
                name_scopes: Arc::clone(&scopes),
                content_scopes: scopes,
                enter_pos: None,
                anchor_pos: None,
            }],
        }
    }

    fn leaves(&self, container: RuleId) -> Arc<Vec<RuleId>> {
        let RuleKind::Container { patterns, leaves } = &self.rules[container].kind else {
            return Arc::new(vec![container]);
        };
        Arc::clone(leaves.get_or_init(|| {
            let mut out = Vec::new();
            let mut visited = vec![container];
            for &p in patterns {
                self.collect_leaves(p, &mut out, &mut visited);
            }
            Arc::new(out)
        }))
    }

    fn collect_leaves(&self, id: RuleId, out: &mut Vec<RuleId>, visited: &mut Vec<RuleId>) {
        match &self.rules[id].kind {
            RuleKind::Container { patterns, .. } => {
                if visited.contains(&id) {
                    return;
                }
                visited.push(id);
                for &p in patterns {
                    self.collect_leaves(p, out, visited);
                }
            }
            _ => out.push(id),
        }
    }

    fn dynamic_regex(&self, src: &str, allow_a: bool, allow_g: bool) -> Option<Arc<Regex>> {
        let variant = usize::from(allow_a) | (usize::from(allow_g) << 1);
        let key = (src.to_string(), variant);
        let mut cache = self.dynamic.lock().ok()?;
        if let Some(r) = cache.get(&key) {
            return r.clone();
        }
        let compiled = compile_regex(&apply_anchors(src, allow_a, allow_g));
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(key, compiled.clone());
        compiled
    }

    fn end_regex(&self, frame: &Frame, allow_a: bool, allow_g: bool) -> Option<Arc<Regex>> {
        match &self.rules[frame.rule].kind {
            RuleKind::BeginEnd { end_static: Some(s), .. } | RuleKind::BeginWhile { while_static: Some(s), .. } => {
                s.get(allow_a, allow_g)
            }
            _ => frame
                .end_src
                .as_deref()
                .and_then(|src| self.dynamic_regex(src, allow_a, allow_g)),
        }
    }

    /// Tokenizes one line (without its line terminator). Returns the tokens and the state for the next line.
    pub fn tokenize_line(&self, line: &str, state: &LineState, is_first_line: bool) -> (Vec<Token>, LineState) {
        let mut frames = state.frames.clone();
        for f in &mut frames {
            f.enter_pos = None;
            f.anchor_pos = None;
        }
        let mut tokens = Vec::new();
        if line.len() > MAX_TOKENIZATION_LINE_LENGTH {
            let scopes = Arc::clone(&frames.last().expect("root frame").content_scopes);
            emit(&mut tokens, 0, line.len(), &scopes);
            return (tokens, LineState { frames });
        }
        // vscode-textmate appends `\n` so patterns anchored on `$` / `\n` behave like in TextMate.
        let mut text = String::with_capacity(line.len() + 1);
        text.push_str(line);
        text.push('\n');

        let pos = self.check_while_rules(&text, &mut frames, is_first_line, &mut tokens);
        self.scan(&text, text.len(), pos, &mut frames, is_first_line, &mut tokens, 1);

        for t in &mut tokens {
            t.end = t.end.min(line.len());
        }
        tokens.retain(|t| t.start < t.end);
        for f in &mut frames {
            f.enter_pos = None;
            f.anchor_pos = None;
        }
        if frames.is_empty() {
            frames = self.initial_state().frames;
        }
        (tokens, LineState { frames })
    }

    /// `begin`/`while` rules stay open only while their `while` pattern matches at the start of each line.
    fn check_while_rules(&self, text: &str, frames: &mut Vec<Frame>, is_first_line: bool, out: &mut Vec<Token>) -> usize {
        let mut pos = 0;
        let mut i = 1;
        while i < frames.len() {
            if let RuleKind::BeginWhile { while_captures, .. } = &self.rules[frames[i].rule].kind {
                let allow_g = frames[i].anchor_pos.is_none_or(|a| a == pos);
                let matched = self
                    .end_regex(&frames[i], is_first_line && pos == 0, allow_g)
                    .and_then(|re| re.captures_from_pos(text, pos).ok().flatten())
                    .map(|c| captures_to_vec(&c))
                    .filter(|c| c[0].is_some_and(|(s, _)| s == pos));
                match matched {
                    Some(caps) => {
                        let (s, e) = caps[0].expect("group 0");
                        let scopes = Arc::clone(&frames[i].name_scopes);
                        self.emit_captures(text, &caps, while_captures, &scopes, s, e, out, is_first_line);
                        pos = e;
                        frames[i].anchor_pos = Some(e);
                    }
                    None => {
                        frames.truncate(i);
                        break;
                    }
                }
            }
            i += 1;
        }
        pos
    }

    #[allow(clippy::too_many_arguments)]
    fn scan(
        &self,
        full: &str,
        limit: usize,
        mut pos: usize,
        frames: &mut Vec<Frame>,
        is_first_line: bool,
        out: &mut Vec<Token>,
        min_depth: usize,
    ) {
        let text = &full[..limit];
        // Per-line memo of earlier searches: (rule, variant) -> (searched_from, result).
        let mut memo: HashMap<(RuleId, usize), (usize, Option<Caps>)> = HashMap::new();
        let mut guard = 0usize;
        let guard_limit = text.len() * 4 + 64;

        // Like vscode-textmate, keep scanning while rules still match *at* the end of the text: this is how
        // zero-width `begin` rules (e.g. Markdown's fenced-code content rule after "```rust") get pushed.
        while pos <= text.len() {
            guard += 1;
            let Some(top) = frames.last().cloned() else { break };
            if guard > guard_limit {
                emit(out, pos, text.len(), &top.content_scopes);
                break;
            }

            let allow_a = is_first_line && pos == 0;
            let allow_g = top.anchor_pos == Some(pos);

            let (patterns, has_end, end_last) = match &self.rules[top.rule].kind {
                RuleKind::BeginEnd { patterns, apply_end_last, .. } => (*patterns, true, *apply_end_last),
                RuleKind::BeginWhile { patterns, .. } => (*patterns, false, false),
                _ => (top.rule, false, false),
            };
            let can_end = has_end && frames.len() > min_depth;
            // The earliest match wins and ties go to the earlier candidate, so `L:` injections go first
            // (they beat even the `end` pattern on a tie) and other injections last, like vscode-textmate.
            let mut candidates: Vec<Candidate> = Vec::new();
            let active_injections: Vec<&Injection> = self
                .injections
                .iter()
                .filter(|inj| inj.selector.matches(&top.content_scopes))
                .collect();
            for inj in active_injections.iter().filter(|i| i.priority < 0) {
                candidates.extend(self.leaves(inj.rule).iter().map(|&r| Candidate::Rule(r)));
            }
            if can_end && !end_last {
                candidates.push(Candidate::End);
            }
            candidates.extend(self.leaves(patterns).iter().map(|&r| Candidate::Rule(r)));
            if can_end && end_last {
                candidates.push(Candidate::End);
            }
            for inj in active_injections.iter().filter(|i| i.priority >= 0) {
                candidates.extend(self.leaves(inj.rule).iter().map(|&r| Candidate::Rule(r)));
            }

            let mut best: Option<(Candidate, Caps)> = None;
            for cand in candidates {
                let caps = match cand {
                    Candidate::End => self
                        .end_regex(&top, allow_a, allow_g)
                        .and_then(|re| re.captures_from_pos(text, pos).ok().flatten())
                        .map(|c| captures_to_vec(&c)),
                    Candidate::Rule(id) => {
                        let src = match &self.rules[id].kind {
                            RuleKind::Match { re, .. } => re,
                            RuleKind::BeginEnd { begin, .. } | RuleKind::BeginWhile { begin, .. } => begin,
                            RuleKind::Container { .. } => continue,
                        };
                        let key = (id, src.variant_key(allow_a, allow_g));
                        let cached = memo.get(&key).and_then(|(from, res)| {
                            let reusable = !src.anchored
                                && *from <= pos
                                && res.as_ref().is_none_or(|c| c[0].is_some_and(|(s, _)| s >= pos));
                            reusable.then(|| res.clone())
                        });
                        match cached {
                            Some(r) => r,
                            None => {
                                let r = src
                                    .get(allow_a, allow_g)
                                    .and_then(|re| re.captures_from_pos(text, pos).ok().flatten())
                                    .map(|c| captures_to_vec(&c));
                                memo.insert(key, (pos, r.clone()));
                                r
                            }
                        }
                    }
                };
                let Some(caps) = caps else { continue };
                let Some((s, _)) = caps[0] else { continue };
                let better = best
                    .as_ref()
                    .is_none_or(|(_, b)| s < b[0].map_or(usize::MAX, |(bs, _)| bs));
                if better {
                    let at_pos = s == pos;
                    best = Some((cand, caps));
                    if at_pos {
                        break;
                    }
                }
            }

            let Some((cand, caps)) = best else {
                emit(out, pos, text.len(), &top.content_scopes);
                break;
            };
            let (ms, me) = caps[0].expect("group 0");
            emit(out, pos, ms, &top.content_scopes);

            match cand {
                Candidate::End => {
                    let end_captures = match &self.rules[top.rule].kind {
                        RuleKind::BeginEnd { end_captures, .. } => end_captures.as_slice(),
                        _ => &[],
                    };
                    let scopes = Arc::clone(&top.name_scopes);
                    self.emit_captures(full, &caps, end_captures, &scopes, ms, me, out, is_first_line);
                    frames.pop();
                    // vscode-textmate: `hasAdvanced = captureIndices[0].end > linePos`. Only a rule pushed and
                    // popped at this very position without consuming anything bails out of the line; a zero-width
                    // `end` (`$`) after the rule's content is a normal pop (comparing `me == ms` here duplicated
                    // the rest of the line for every `begin`/`end: "$"` comment rule).
                    if me <= pos && top.enter_pos == Some(pos) {
                        let rest = frames.last().map_or(top.content_scopes, |f| Arc::clone(&f.content_scopes));
                        emit(out, pos, text.len(), &rest);
                        break;
                    }
                    if let Some(f) = frames.last_mut() {
                        f.anchor_pos = Some(me);
                    }
                    pos = me;
                }
                Candidate::Rule(id) => {
                    let rule = &self.rules[id];
                    let name = rule.name.as_deref().map(|n| expand_name(n, full, &caps));
                    match &rule.kind {
                        RuleKind::Match { captures, .. } => {
                            let scopes = push_scopes(&top.content_scopes, name.as_deref());
                            self.emit_captures(full, &caps, captures, &scopes, ms, me, out, is_first_line);
                            if me == ms {
                                // Zero-width match: emit one character to guarantee progress.
                                let Some(c) = text[pos..].chars().next() else { break };
                                emit(out, pos, pos + c.len_utf8(), &top.content_scopes);
                                pos += c.len_utf8();
                            } else {
                                pos = me;
                            }
                        }
                        RuleKind::BeginEnd { begin_captures, end_src, content_name, .. }
                        | RuleKind::BeginWhile { begin_captures, while_src: end_src, content_name, .. } => {
                            if me == ms && top.rule == id && top.enter_pos == Some(pos) {
                                // Same rule re-entered at the same position without consuming: avoid an infinite push loop.
                                let Some(c) = text[pos..].chars().next() else { break };
                                emit(out, pos, pos + c.len_utf8(), &top.content_scopes);
                                pos += c.len_utf8();
                                continue;
                            }
                            let name_scopes = push_scopes(&top.content_scopes, name.as_deref());
                            self.emit_captures(full, &caps, begin_captures, &name_scopes, ms, me, out, is_first_line);
                            let cn = content_name.as_deref().map(|n| expand_name(n, full, &caps));
                            let content_scopes = push_scopes(&name_scopes, cn.as_deref());
                            let resolved: Arc<str> = if has_backrefs(end_src) {
                                Arc::from(resolve_backrefs(end_src, full, &caps))
                            } else {
                                Arc::from(end_src.as_str())
                            };
                            frames.push(Frame {
                                rule: id,
                                end_src: Some(resolved),
                                name_scopes,
                                content_scopes,
                                enter_pos: Some(me),
                                anchor_pos: Some(me),
                            });
                            pos = me;
                        }
                        RuleKind::Container { .. } => {
                            if pos >= text.len() {
                                break;
                            }
                            pos = me.max(pos + 1);
                        }
                    }
                }
            }
        }
    }

    /// Emits the tokens of a match, applying capture names (nested captures stack their scopes) and
    /// re-tokenizing captures that carry their own `patterns`.
    #[allow(clippy::too_many_arguments)]
    fn emit_captures(
        &self,
        text: &str,
        caps: &Caps,
        rules: &[Option<CaptureRule>],
        base: &ScopeList,
        ms: usize,
        me: usize,
        out: &mut Vec<Token>,
        is_first_line: bool,
    ) {
        if ms >= me {
            return;
        }
        // (start, end, index, rule) for captures that have a rule and matched non-empty text inside the match.
        let mut items: Vec<(usize, usize, usize, &CaptureRule)> = rules
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let r = r.as_ref()?;
                let (s, e) = caps.get(i).copied().flatten()?;
                (s < e && s >= ms && e <= me).then_some((s, e, i, r))
            })
            .collect();
        if items.is_empty() {
            emit(out, ms, me, base);
            return;
        }
        items.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));

        // Scopes of a segment: base + the names of every capture containing it, outermost first.
        let scopes_at = |a: usize, b: usize| -> ScopeList {
            let mut v: Vec<Arc<str>> = base.as_ref().clone();
            for (s, e, _, r) in &items {
                if *s <= a
                    && b <= *e
                    && let Some(n) = &r.name
                {
                    let n = expand_name(n, text, caps);
                    v.extend(n.split_whitespace().map(Arc::from));
                }
            }
            Arc::new(v)
        };

        // Outermost captures that must be re-tokenized with their own patterns.
        let mut regions: Vec<(usize, usize, RuleId)> = Vec::new();
        for (s, e, _, r) in &items {
            if let Some(p) = r.patterns
                && !regions.iter().any(|(rs, re, _)| rs <= s && e <= re)
            {
                regions.push((*s, *e, p));
            }
        }

        let mut points: Vec<usize> = vec![ms, me];
        for (s, e, _, _) in &items {
            points.push(*s);
            points.push(*e);
        }
        points.sort_unstable();
        points.dedup();

        let mut idx = 0;
        while idx + 1 < points.len() {
            let (a, b) = (points[idx], points[idx + 1]);
            if let Some(&(rs, re, pid)) = regions.iter().find(|(rs, re, _)| *rs <= a && b <= *re) {
                if a == rs {
                    let scopes = scopes_at(rs, re);
                    let mut sub = vec![Frame {
                        rule: pid,
                        end_src: None,
                        name_scopes: Arc::clone(&scopes),
                        content_scopes: scopes,
                        enter_pos: None,
                        anchor_pos: Some(rs),
                    }];
                    self.scan(text, re, rs, &mut sub, is_first_line, out, 1);
                }
                idx += 1;
                continue;
            }
            emit(out, a, b, &scopes_at(a, b));
            idx += 1;
        }
    }
}

/// Grammar files by scope name, compiled lazily and shared between editors.
#[derive(Default)]
pub struct GrammarRegistry {
    paths: HashMap<String, PathBuf>,
    /// Target scope -> injection grammars (`injectTo` in `contributes.grammars`).
    injections: HashMap<String, Vec<String>>,
    /// One slot per scope: concurrent callers wait for the compile in progress instead of compiling the
    /// grammar a second time.
    compiled: Mutex<HashMap<String, Arc<OnceLock<Option<Arc<CompiledGrammar>>>>>>,
}

impl GrammarRegistry {
    pub fn register(&mut self, scope_name: impl Into<String>, path: PathBuf) {
        self.paths.entry(scope_name.into()).or_insert(path);
    }

    /// Registers `path` for `scope_name`, replacing an earlier registration (user extensions over built-ins).
    pub fn register_override(&mut self, scope_name: impl Into<String>, path: PathBuf) {
        let scope = scope_name.into();
        if let Ok(mut c) = self.compiled.lock() {
            c.clear();
        }
        self.paths.insert(scope, path);
    }

    /// Registers `injector` (an injection grammar) to be injected into each of `targets`.
    pub fn register_injection(&mut self, injector: &str, targets: &[String]) {
        for t in targets {
            let v = self.injections.entry(t.clone()).or_default();
            if !v.iter().any(|s| s == injector) {
                v.push(injector.to_string());
            }
        }
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// A registry with the same grammar paths and an empty compile cache.
    pub fn fresh_copy(&self) -> Self {
        Self {
            paths: self.paths.clone(),
            injections: self.injections.clone(),
            compiled: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn scope_names(&self) -> Vec<String> {
        let mut v: Vec<String> = self.paths.keys().cloned().collect();
        v.sort();
        v
    }

    fn load_raw(&self, scope: &str) -> Option<Value> {
        let raw = std::fs::read_to_string(self.paths.get(scope)?).ok()?;
        sabicode_core::parse_jsonc(&raw).ok()
    }

    /// Returns the compiled grammar for `scope_name`, compiling it (and its includes) on first use.
    pub fn grammar(&self, scope_name: &str) -> Option<Arc<CompiledGrammar>> {
        let slot = Arc::clone(self.compiled.lock().ok()?.entry(scope_name.to_string()).or_default());
        slot.get_or_init(|| {
            let injectors = self.injections.get(scope_name).cloned().unwrap_or_default();
            CompiledGrammar::build_with_injections(scope_name, &|s| self.load_raw(s), &injectors).map(Arc::new)
        })
        .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn grammar(v: Value) -> CompiledGrammar {
        CompiledGrammar::build("source.test", &move |s| (s == "source.test").then(|| v.clone())).unwrap()
    }

    fn scopes_of(tokens: &[Token], line: &str, needle: &str) -> Vec<String> {
        let at = line.find(needle).unwrap();
        tokens
            .iter()
            .find(|t| t.start <= at && at < t.end)
            .map(|t| t.scopes.iter().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn test_normalize_multi_codepoint_hex_escape() {
        assert_eq!(normalize_oniguruma(r"[\x{FEFF FFFE}a]"), r"[\x{FEFF}\x{FFFE}a]");
        assert_eq!(normalize_oniguruma(r"\\x{41 42}"), r"\\x{41 42}");
        assert!(compile_regex(r"[^ \p{Cntrl}\x{FEFF FFFE FFFF}]").is_some());
    }

    #[test]
    fn test_regex_anchor_semantics() {
        // `$` must match before the appended `\n`, `^` at line start.
        let re = compile_regex(r"foo$").unwrap();
        assert!(re.is_match("foo\n").unwrap());
        let re = compile_regex(r"^\s*//").unwrap();
        assert!(re.is_match("  // x\n").unwrap());
        // `\G` anchors at the search position.
        let re = compile_regex(r"\Gb").unwrap();
        assert!(re.captures_from_pos("ab", 1).unwrap().is_some());
        assert!(re.captures_from_pos("abb", 0).unwrap().is_none());
    }

    #[test]
    fn test_multiline_block_comment_and_backref_heredoc() {
        let g = grammar(json!({
            "scopeName": "source.test",
            "patterns": [
                { "include": "#comment" },
                { "begin": "<<(\\w+)", "end": "^\\1$", "name": "string.heredoc" },
                { "match": "\\b(fn)\\s+(\\w+)", "captures": { "1": { "name": "keyword" }, "2": { "name": "entity.name.function" } } }
            ],
            "repository": {
                "comment": { "begin": "/\\*", "end": "\\*/", "name": "comment.block" }
            }
        }));
        let s0 = g.initial_state();
        let (t, s1) = g.tokenize_line("fn main /* start", &s0, true);
        assert_eq!(scopes_of(&t, "fn main /* start", "main"), ["source.test", "entity.name.function"]);
        assert_eq!(scopes_of(&t, "fn main /* start", "start"), ["source.test", "comment.block"]);
        // The comment continues on the next line (state carried across lines).
        let (t, s2) = g.tokenize_line("still comment */ fn x", &s1, false);
        assert_eq!(scopes_of(&t, "still comment */ fn x", "still"), ["source.test", "comment.block"]);
        assert_eq!(scopes_of(&t, "still comment */ fn x", "x"), ["source.test", "entity.name.function"]);

        let (_, s3) = g.tokenize_line("<<EOT", &s2, false);
        let (t, s4) = g.tokenize_line("fn not_code", &s3, false);
        assert_eq!(scopes_of(&t, "fn not_code", "not_code"), ["source.test", "string.heredoc"]);
        let (_, s5) = g.tokenize_line("EOT", &s4, false);
        let (t, _) = g.tokenize_line("fn code", &s5, false);
        assert_eq!(scopes_of(&t, "fn code", "code"), ["source.test", "entity.name.function"]);
    }

    #[test]
    fn test_zero_width_end_does_not_duplicate_text() {
        // Zig's line comment: `{ "begin": "//", "end": "$" }`.
        let g = grammar(json!({
            "scopeName": "source.test",
            "patterns": [{ "name": "comment.line", "begin": "//", "end": "$" }, { "match": "\\bconst\\b", "name": "keyword" }]
        }));
        for line in ["// entry point", "const x; // trailing", "//"] {
            let (tokens, state) = g.tokenize_line(line, &g.initial_state(), true);
            let covered: usize = tokens.iter().map(|t| t.end - t.start).sum();
            assert_eq!(covered, line.len(), "tokens must tile {line:?} exactly once: {tokens:?}");
            assert!(tokens.windows(2).all(|w| w[0].end <= w[1].start), "{tokens:?}");
            assert_eq!(state.depth(), 1, "comment closed at end of line");
        }
    }

    #[test]
    fn test_begin_while_and_capture_patterns() {
        let g = grammar(json!({
            "scopeName": "source.test",
            "patterns": [
                { "begin": "^>", "while": "^>", "name": "markup.quote" },
                { "match": "(\\w+)=(\\d+)", "captures": {
                    "0": { "name": "meta.assign" },
                    "2": { "patterns": [ { "match": "\\d", "name": "constant.numeric" } ] }
                } }
            ]
        }));
        let s0 = g.initial_state();
        let (_, s1) = g.tokenize_line("> quoted", &s0, true);
        let (t, s2) = g.tokenize_line("> still", &s1, false);
        assert_eq!(scopes_of(&t, "> still", "still"), ["source.test", "markup.quote"]);
        let (t, _) = g.tokenize_line("a=42", &s2, false);
        assert_eq!(scopes_of(&t, "a=42", "4"), ["source.test", "meta.assign", "constant.numeric"]);
        assert_eq!(scopes_of(&t, "a=42", "a"), ["source.test", "meta.assign"]);
    }

    #[test]
    fn test_injection_selectors() {
        let sc = |v: &[&str]| v.iter().map(|s| Arc::<str>::from(*s)).collect::<Vec<_>>();
        let sel = parse_injection_selector("L:meta.paragraph.markdown - (comment, string, markup.math.inline.markdown)");
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].1, -1);
        assert!(sel[0].0.matches(&sc(&["text.html.markdown", "meta.paragraph.markdown"])));
        assert!(!sel[0].0.matches(&sc(&["text.html.markdown", "meta.paragraph.markdown", "string.quoted"])));
        assert!(!sel[0].0.matches(&sc(&["text.html.markdown"])));

        let sel = parse_injection_selector("source.ts, R:source.js comment.block");
        assert_eq!(sel.len(), 2);
        assert_eq!(sel[1].1, 1);
        assert!(sel[0].0.matches(&sc(&["source.ts"])));
        assert!(sel[1].0.matches(&sc(&["source.js", "meta.x", "comment.block.documentation.js"])));
        assert!(!sel[1].0.matches(&sc(&["comment.block", "source.js"])), "descendant order matters");
    }

    #[test]
    fn test_grammar_injections_and_inject_to() {
        let host = json!({
            "scopeName": "source.test",
            "patterns": [{ "match": "\\$\\w+", "name": "variable.host" }, { "begin": "\"", "end": "\"", "name": "string.quoted" }],
            "injections": {
                "L:source.test - string": { "patterns": [{ "match": "TODO", "name": "keyword.todo" }] }
            }
        });
        let injector = json!({
            "scopeName": "inject.math",
            "injectionSelector": "L:source.test",
            "patterns": [{ "match": "\\$\\w+\\$", "name": "markup.math" }]
        });
        let load = move |s: &str| match s {
            "source.test" => Some(host.clone()),
            "inject.math" => Some(injector.clone()),
            _ => None,
        };
        let g = CompiledGrammar::build_with_injections("source.test", &load, &["inject.math".into()]).unwrap();
        let line = "TODO $x$ \"TODO\" $y";
        let (tokens, _) = g.tokenize_line(line, &g.initial_state(), true);
        assert!(scopes_of(&tokens, line, "TODO").contains(&"keyword.todo".to_string()));
        // `L:` injection beats the host's `$\w+` rule at the same position.
        assert!(scopes_of(&tokens, line, "$x$").contains(&"markup.math".to_string()));
        // Excluded inside strings.
        let in_string = line.find("\"TODO").unwrap() + 1;
        let tok = tokens.iter().find(|t| t.start <= in_string && in_string < t.end).unwrap();
        assert!(!tok.scopes.iter().any(|s| &**s == "keyword.todo"));
        assert!(scopes_of(&tokens, line, "$y").contains(&"variable.host".to_string()));
    }
}
