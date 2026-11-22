//! Problem matchers, ported from `reference/vscode/src/vs/workbench/contrib/tasks/common/problemMatcher.ts`:
//! the built-in patterns (`ProblemPatternRegistryImpl.fillDefaults`) and matchers
//! (`ProblemMatcherRegistryImpl.fillDefaults`), `contributes.problemPatterns` / `problemMatchers` of
//! extensions (e.g. `$tsc` from typescript-language-features), custom matchers in `tasks.json`, and the
//! single / multi-line (`loop`) matching of `SingleLineMatcher` / `MultiLineMatcher`.

use fancy_regex::Regex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    /// `Severity.fromValue`.
    pub fn from_str(s: &str) -> Option<Self> {
        let s = s.trim().to_ascii_lowercase();
        if s.starts_with("error") || s == "e" || s.starts_with("fatal") {
            Some(Self::Error)
        } else if s.starts_with("warn") || s == "w" {
            Some(Self::Warning)
        } else if s.starts_with("info") || s == "i" || s == "hint" || s == "note" {
            Some(Self::Info)
        } else {
            None
        }
    }
}

/// A pattern's regex, compiled on first use: every built-in and contributed matcher is registered when
/// extensions load, but only the ones a task actually uses ever run. Clones share the compiled regex.
#[derive(Debug, Clone)]
pub struct LazyRegex {
    source: String,
    compiled: std::sync::Arc<std::sync::OnceLock<Option<Regex>>>,
}

impl LazyRegex {
    fn new(js_source: &str) -> Self {
        Self { source: js_to_rust_regex(js_source), compiled: Default::default() }
    }

    /// The compiled regex (`None` if the source is not a valid regex).
    pub fn get(&self) -> Option<&Regex> {
        self.compiled.get_or_init(|| Regex::new(&self.source).ok()).as_ref()
    }
}

/// One `IProblemPattern` (group indexes are 1-based capture groups; 0 = unused).
#[derive(Debug, Clone)]
pub struct ProblemPattern {
    pub regexp: LazyRegex,
    pub file: usize,
    pub location: usize,
    pub line: usize,
    pub character: usize,
    pub end_line: usize,
    pub end_character: usize,
    pub severity: usize,
    pub code: usize,
    pub message: usize,
    pub is_loop: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FileLocation {
    Absolute,
    /// Relative to the prefix (default `${workspaceFolder}`).
    Relative(String),
    /// Absolute if the path is absolute, else relative to the prefix.
    AutoDetect(String),
}

#[derive(Debug, Clone)]
pub struct ProblemMatcher {
    pub owner: String,
    pub source: Option<String>,
    pub severity: Option<Severity>,
    pub file_location: FileLocation,
    pub patterns: Vec<ProblemPattern>,
}

/// A problem found in task output.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub owner: String,
    pub source: String,
    pub file: PathBuf,
    /// 1-based.
    pub line: usize,
    pub column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub severity: Severity,
    pub code: Option<String>,
    pub message: String,
}

/// JS regex source → Rust syntax. Problem patterns are JavaScript regexes; the differences that matter:
/// `\/` is just `/`, and inside a class a `-` next to a shorthand escape (`[\s->=]`) is a literal in JS
/// but an invalid range in Rust, so it is escaped. (`(?<name>…)` groups work as-is in fancy-regex.)
fn js_to_rust_regex(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let shorthand = |c: char| matches!(c, 's' | 'S' | 'd' | 'D' | 'w' | 'W');
    let mut out = String::with_capacity(src.len() + 4);
    let mut in_class = false;
    let mut prev_was_shorthand = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            if n == '/' {
                out.push('/');
            } else {
                out.push('\\');
                out.push(n);
            }
            prev_was_shorthand = in_class && shorthand(n);
            i += 2;
            continue;
        }
        match c {
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '-' if in_class => {
                let next_is_shorthand = chars.get(i + 1) == Some(&'\\') && chars.get(i + 2).is_some_and(|n| shorthand(*n));
                if prev_was_shorthand || next_is_shorthand {
                    out.push_str("\\-");
                    prev_was_shorthand = false;
                    i += 1;
                    continue;
                }
            }
            _ => {}
        }
        prev_was_shorthand = false;
        out.push(c);
        i += 1;
    }
    out
}

fn idx(v: &Value, k: &str) -> usize {
    v.get(k).and_then(Value::as_u64).unwrap_or(0) as usize
}

fn parse_pattern(v: &Value) -> Option<ProblemPattern> {
    let regexp = LazyRegex::new(v.get("regexp")?.as_str()?);
    let has_location = v.get("location").is_some();
    let kind_file = v.get("kind").and_then(Value::as_str) == Some("file");
    Some(ProblemPattern {
        regexp,
        file: idx(v, "file"),
        // VS Code default: `location: 2` only when neither location nor line is given and kind isn't `file`.
        location: if has_location { idx(v, "location") } else { 0 },
        line: idx(v, "line"),
        character: idx(v, "column").max(idx(v, "character")),
        end_line: idx(v, "endLine"),
        end_character: idx(v, "endColumn").max(idx(v, "endCharacter")),
        severity: idx(v, "severity"),
        code: idx(v, "code"),
        message: if v.get("message").is_some() { idx(v, "message") } else if kind_file { 0 } else { 0 },
        is_loop: v.get("loop").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_patterns(v: &Value) -> Vec<ProblemPattern> {
    match v {
        Value::Array(a) => a.iter().filter_map(parse_pattern).collect(),
        Value::Object(_) => parse_pattern(v).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Patterns and matchers known by name (`$msCompile`, `$tsc`, ...).
#[derive(Debug, Clone, Default)]
pub struct MatcherRegistry {
    patterns: HashMap<String, Vec<ProblemPattern>>,
    matchers: HashMap<String, ProblemMatcher>,
}

impl MatcherRegistry {
    /// Built-in patterns and matchers of VS Code (`fillDefaults`).
    pub fn with_defaults() -> Self {
        let mut r = Self::default();
        let defaults = json!({
            "msCompile": { "regexp": r"^\s*(?:\s*\d+>)?(\S.*?)(?:\((\d+|\d+,\d+|\d+,\d+,\d+,\d+)\))?\s*:\s+(?:(\S+)\s+)?((?:fatal +)?error|warning|info)\s+(\w+\d+)?\s*:\s*(.*)$", "file": 1, "location": 2, "severity": 4, "code": 5, "message": 6 },
            "gulp-tsc": { "regexp": r"^([^\s].*)\((\d+|\d+,\d+|\d+,\d+,\d+,\d+)\):\s+(\d+)\s+(.*)$", "file": 1, "location": 2, "code": 3, "message": 4 },
            "cpp": { "regexp": r"^(\S.*)\((\d+|\d+,\d+|\d+,\d+,\d+,\d+)\):\s+(error|warning|info)\s+(C\d+)\s*:\s*(.*)$", "file": 1, "location": 2, "severity": 3, "code": 4, "message": 5 },
            "csc": { "regexp": r"^(\S.*)\((\d+|\d+,\d+|\d+,\d+,\d+,\d+)\):\s+(error|warning|info)\s+(CS\d+)\s*:\s*(.*)$", "file": 1, "location": 2, "severity": 3, "code": 4, "message": 5 },
            "vb": { "regexp": r"^(\S.*)\((\d+|\d+,\d+|\d+,\d+,\d+,\d+)\):\s+(error|warning|info)\s+(BC\d+)\s*:\s*(.*)$", "file": 1, "location": 2, "severity": 3, "code": 4, "message": 5 },
            "lessCompile": { "regexp": r"^\s*(.*) in file (.*) line no. (\d+)$", "message": 1, "file": 2, "line": 3 },
            "jshint": { "regexp": r"^(.*):\s+line\s+(\d+),\s+col\s+(\d+),\s(.+?)(?:\s+\((\w)(\d+)\))?$", "file": 1, "line": 2, "character": 3, "message": 4, "severity": 5, "code": 6 },
            "jshint-stylish": [
                { "regexp": r"^(.+)$", "kind": "location", "file": 1 },
                { "regexp": r"^\s+line\s+(\d+)\s+col\s+(\d+)\s+(.+?)(?:\s+\((\w)(\d+)\))?$", "line": 1, "character": 2, "message": 3, "severity": 4, "code": 5, "loop": true }
            ],
            "eslint-compact": { "regexp": r"^(.+):\sline\s(\d+),\scol\s(\d+),\s(Error|Warning|Info)\s-\s(.+)\s\((.+)\)$", "file": 1, "line": 2, "character": 3, "severity": 4, "message": 5, "code": 6 },
            "eslint-stylish": [
                { "regexp": r"^((?:[a-zA-Z]:)*[./\\]+.*?)$", "kind": "location", "file": 1 },
                { "regexp": r"^\s+(\d+):(\d+)\s+(error|warning|info)\s+(.+?)(?:\s\s+(.*))?$", "line": 1, "character": 2, "severity": 3, "message": 4, "code": 5, "loop": true }
            ],
            "go": { "regexp": r"^([^:]*: )?((.:)?[^:]*):(\d+)(:(\d+))?: (.*)$", "file": 2, "line": 4, "character": 6, "message": 7 },
            // rust-analyzer's `$rustc` (`contributes.problemPatterns`), built in so cargo tasks work without it.
            "rustc": [
                { "regexp": r"^(warning|warn|error)(?:\[(.*?)\])?: (.*)$", "severity": 1, "code": 2, "message": 3 },
                { "regexp": r"^[\s->=]*(.*?):([1-9]\d*):([1-9]\d*)\s*$", "file": 1, "line": 2, "column": 3 }
            ]
        });
        for (name, p) in defaults.as_object().into_iter().flatten() {
            r.patterns.insert(name.clone(), parse_patterns(p));
        }
        let matchers = [
            ("msCompile", "msCompile", "cpp", FileLocation::Absolute, "msCompile"),
            ("lessCompile", "lessCompile", "less", FileLocation::Absolute, "lessCompile"),
            ("gulp-tsc", "typescript", "ts", FileLocation::Relative("${workspaceFolder}".into()), "gulp-tsc"),
            ("jshint", "jshint", "jshint", FileLocation::Absolute, "jshint"),
            ("jshint-stylish", "jshint", "jshint", FileLocation::Absolute, "jshint-stylish"),
            ("eslint-compact", "eslint", "eslint", FileLocation::Absolute, "eslint-compact"),
            ("eslint-stylish", "eslint", "eslint", FileLocation::Absolute, "eslint-stylish"),
            ("go", "go", "go", FileLocation::Relative("${workspaceFolder}".into()), "go"),
            ("rustc", "rustc", "rustc", FileLocation::AutoDetect("${workspaceFolder}".into()), "rustc"),
        ];
        for (name, owner, source, loc, pattern) in matchers {
            let patterns = r.patterns.get(pattern).cloned().unwrap_or_default();
            r.matchers.insert(
                name.into(),
                ProblemMatcher { owner: owner.into(), source: Some(source.into()), severity: None, file_location: loc, patterns },
            );
        }
        r
    }

    /// Adds `contributes.problemPatterns` / `contributes.problemMatchers` of an extension manifest.
    pub fn add_contributions(&mut self, manifest: &Value) {
        for p in manifest.pointer("/contributes/problemPatterns").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
            let pats = match p.get("patterns") {
                Some(ps) => parse_patterns(ps),
                None => parse_patterns(p),
            };
            if !pats.is_empty() {
                self.patterns.insert(name.into(), pats);
            }
        }
        for m in manifest.pointer("/contributes/problemMatchers").and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = m.get("name").and_then(Value::as_str) else { continue };
            if let Some(pm) = self.parse_matcher(m) {
                self.matchers.insert(name.into(), pm);
            }
        }
    }

    /// Resolves a `problemMatcher` value of a task: `"$name"`, an object (optionally with `base`), or an array.
    pub fn resolve(&self, v: &Value) -> Vec<ProblemMatcher> {
        match v {
            Value::String(s) => s.strip_prefix('$').and_then(|n| self.matchers.get(n)).cloned().into_iter().collect(),
            Value::Array(a) => a.iter().flat_map(|x| self.resolve(x)).collect(),
            Value::Object(_) => self.parse_matcher(v).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    fn parse_matcher(&self, v: &Value) -> Option<ProblemMatcher> {
        let base = v.get("base").and_then(Value::as_str).and_then(|b| b.strip_prefix('$')).and_then(|b| self.matchers.get(b)).cloned();
        let patterns = match v.get("pattern") {
            Some(Value::String(s)) => s.strip_prefix('$').and_then(|n| self.patterns.get(n)).cloned().unwrap_or_default(),
            Some(p) => parse_patterns(p),
            None => base.as_ref().map(|b| b.patterns.clone()).unwrap_or_default(),
        };
        if patterns.is_empty() {
            return None;
        }
        let file_location = match v.get("fileLocation") {
            Some(Value::String(s)) => match s.as_str() {
                "absolute" => FileLocation::Absolute,
                "autoDetect" => FileLocation::AutoDetect("${workspaceFolder}".into()),
                _ => FileLocation::Relative("${workspaceFolder}".into()),
            },
            Some(Value::Array(a)) => {
                let prefix = a.get(1).and_then(Value::as_str).unwrap_or("${workspaceFolder}").to_string();
                match a.first().and_then(Value::as_str) {
                    Some("absolute") => FileLocation::Absolute,
                    Some("autoDetect") => FileLocation::AutoDetect(prefix),
                    _ => FileLocation::Relative(prefix),
                }
            }
            _ => base.as_ref().map(|b| b.file_location.clone()).unwrap_or(FileLocation::Relative("${workspaceFolder}".into())),
        };
        Some(ProblemMatcher {
            owner: v.get("owner").and_then(Value::as_str).map(str::to_string).or_else(|| base.as_ref().map(|b| b.owner.clone())).unwrap_or_else(|| "external".into()),
            source: v.get("source").and_then(Value::as_str).map(str::to_string).or_else(|| base.as_ref().and_then(|b| b.source.clone())),
            severity: v.get("severity").and_then(Value::as_str).and_then(Severity::from_str).or(base.as_ref().and_then(|b| b.severity)),
            file_location,
            patterns,
        })
    }
}

#[derive(Default, Clone)]
struct Data {
    file: Option<String>,
    location: Option<String>,
    line: Option<String>,
    character: Option<String>,
    end_line: Option<String>,
    end_character: Option<String>,
    severity: Option<String>,
    code: Option<String>,
    message: Option<String>,
}

fn fill(data: &mut Data, p: &ProblemPattern, caps: &fancy_regex::Captures<'_, &str>) {
    let g = |i: usize| (i > 0).then(|| caps.get(i).map(|m| m.as_str().to_string())).flatten();
    let set = |slot: &mut Option<String>, v: Option<String>| {
        if v.is_some() {
            *slot = v;
        }
    };
    set(&mut data.file, g(p.file));
    set(&mut data.location, g(p.location));
    set(&mut data.line, g(p.line));
    set(&mut data.character, g(p.character));
    set(&mut data.end_line, g(p.end_line));
    set(&mut data.end_character, g(p.end_character));
    set(&mut data.severity, g(p.severity));
    set(&mut data.code, g(p.code));
    set(&mut data.message, g(p.message));
}

impl ProblemMatcher {
    fn resolve_file(&self, file: &str, workspace: &Path) -> PathBuf {
        let expand = |prefix: &str| PathBuf::from(prefix.replace("${workspaceFolder}", &workspace.to_string_lossy()));
        let f = file.trim();
        match &self.file_location {
            FileLocation::Absolute => PathBuf::from(f),
            FileLocation::Relative(p) => expand(p).join(f),
            FileLocation::AutoDetect(p) => {
                let abs = PathBuf::from(f);
                if abs.is_absolute() { abs } else { expand(p).join(f) }
            }
        }
    }

    fn problem(&self, d: &Data, workspace: &Path) -> Option<Problem> {
        let file = d.file.as_deref()?;
        let num = |s: &Option<String>| s.as_deref().and_then(|v| v.trim().parse::<usize>().ok());
        let (mut line, mut col, mut end_line, mut end_col) = (num(&d.line), num(&d.character), num(&d.end_line), num(&d.end_character));
        if let Some(loc) = &d.location {
            // `(l)`, `(l,c)` or `(l,c,el,ec)`.
            let parts: Vec<usize> = loc.split(',').filter_map(|p| p.trim().parse().ok()).collect();
            match parts.as_slice() {
                [l] => line = Some(*l),
                [l, c] => (line, col) = (Some(*l), Some(*c)),
                [l, c, el, ec] => (line, col, end_line, end_col) = (Some(*l), Some(*c), Some(*el), Some(*ec)),
                _ => {}
            }
        }
        let line = line.unwrap_or(1).max(1);
        let col = col.unwrap_or(1).max(1);
        let severity = d.severity.as_deref().and_then(Severity::from_str).or(self.severity).unwrap_or(Severity::Error);
        Some(Problem {
            owner: self.owner.clone(),
            source: self.source.clone().unwrap_or_else(|| self.owner.clone()),
            file: self.resolve_file(file, workspace),
            line,
            column: col,
            end_line: end_line.unwrap_or(line),
            end_column: end_col.unwrap_or(col),
            severity,
            code: d.code.clone().filter(|c| !c.is_empty()),
            message: d.message.clone().unwrap_or_default(),
        })
    }

    /// Matches complete output (`ProblemCollector` over all lines).
    pub fn match_output(&self, output: &str, workspace: &Path) -> Vec<Problem> {
        let lines: Vec<&str> = output.lines().map(|l| l.trim_end_matches('\r')).collect();
        let mut out = Vec::new();
        let n = self.patterns.len();
        let looping = self.patterns.last().is_some_and(|p| p.is_loop) && n > 1;
        let fixed = if looping { n - 1 } else { n };
        let mut i = 0;
        while i < lines.len() {
            // Match the fixed (non-loop) patterns on consecutive lines.
            let mut data = Data::default();
            let mut ok = true;
            for k in 0..fixed {
                match lines.get(i + k).and_then(|l| self.patterns[k].regexp.get().and_then(|r| r.captures(l).ok().flatten())) {
                    Some(c) => fill(&mut data, &self.patterns[k], &c),
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                i += 1;
                continue;
            }
            if !looping {
                out.extend(self.problem(&data, workspace));
                i += fixed.max(1);
                continue;
            }
            // `loop`: every following line matching the last pattern is one problem.
            let mut j = i + fixed;
            let last = &self.patterns[n - 1];
            while let Some(c) = lines.get(j).and_then(|l| last.regexp.get().and_then(|r| r.captures(l).ok().flatten())) {
                let mut d = data.clone();
                fill(&mut d, last, &c);
                out.extend(self.problem(&d, workspace));
                j += 1;
            }
            i = j.max(i + 1);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_builtin_and_multiline_matchers() {
        let ws = Path::new("/ws");
        let reg = MatcherRegistry::with_defaults();

        let ms = &reg.resolve(&json!("$msCompile"))[0];
        let p = ms.match_output(r"C:\src\a.cpp(12,5): error C2065: 'x': undeclared identifier", ws);
        assert_eq!((p[0].line, p[0].column, p[0].severity, p[0].code.as_deref()), (12, 5, Severity::Error, Some("C2065")));

        let rustc = &reg.resolve(&json!("$rustc"))[0];
        let out = "   Compiling demo v0.1.0\nerror[E0425]: cannot find value `missing` in this scope\n --> src/main.rs:3:25\n  |\nwarning: unused variable: `x`\n --> src/lib.rs:7:9\n";
        let p = rustc.match_output(out, ws);
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!(p[0].file, Path::new("/ws").join("src/main.rs"));
        assert_eq!((p[0].line, p[0].column, p[0].code.as_deref()), (3, 25, Some("E0425")));
        assert_eq!(p[1].severity, Severity::Warning);

        let eslint = &reg.resolve(&json!("$eslint-stylish"))[0];
        assert_eq!(eslint.patterns.len(), 2, "both eslint-stylish patterns compile");
        assert_eq!(rustc.patterns.len(), 2, "JS class `[\\s->=]` translated");
        let out = "/ws/a.js\n  1:10  error  'x' is not defined  no-undef\n  2:1   warning  Unexpected console  no-console\n\n";
        let p = eslint.match_output(out, ws);
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!((p[1].line, p[1].severity, p[1].code.as_deref()), (2, Severity::Warning, Some("no-console")));

        // Custom matcher from tasks.json, with `base`.
        let custom = reg.resolve(&json!({ "owner": "mine", "fileLocation": ["relative", "${workspaceFolder}/sub"],
            "pattern": { "regexp": "^(.*):(\\d+): (.*)$", "file": 1, "line": 2, "message": 3 } }));
        let p = custom[0].match_output("x.c:4: oops", ws);
        assert_eq!(p[0].file, Path::new("/ws/sub").join("x.c"));
        assert_eq!(p[0].owner, "mine");
    }

    #[test]
    fn test_contributed_tsc_matcher() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions/typescript-language-features/package.json");
        let Ok(text) = std::fs::read_to_string(manifest_path) else { return };
        let manifest: Value = sabicode_core::parse_jsonc(&text).unwrap();
        let mut reg = MatcherRegistry::with_defaults();
        reg.add_contributions(&manifest);
        let tsc = &reg.resolve(&json!("$tsc"))[0];
        let p = tsc.match_output("src/a.ts(3,7): error TS2322: Type 'string' is not assignable to type 'number'.", Path::new("/ws"));
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].line, p[0].column, p[0].code.as_deref()), (3, 7, Some("2322")));
    }
}
