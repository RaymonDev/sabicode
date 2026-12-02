//! Native Language Server Protocol client (VS Code's `vscode-languageclient` role).
//!
//! - Spawns language servers over stdio (`rust-analyzer`, `typescript-language-server --stdio`,
//!   `pyright-langserver --stdio`, `clangd`, `gopls`) lazily, the first time a document of their
//!   language is opened, and only if the executable is installed.
//! - JSON-RPC 2.0 with `Content-Length` framing; a reader thread routes responses, server requests
//!   (`workspace/configuration`, `client/registerCapability`, `window/workDoneProgress/create`, ...)
//!   and notifications (`textDocument/publishDiagnostics`, `$/progress`, `window/showMessage`).
//! - Document sync: `didOpen` / `didChange` (incremental when the server supports it, computed as a
//!   single minimal range edit) / `didSave` / `didClose`, with strictly increasing versions.
//! - Requests: completion, hover, definition, formatting, rename. Results arrive as [`LspEvent`]s that the
//!   UI drains every frame, so the UI thread never blocks on a server.

use crate::{CompletionItem, DiagnosticMarker, DiagnosticSeverity, HoverInfo, SymbolKind};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use sabicode_core::pipe::PipeWriter;
use sabicode_core::wake::WakingSender;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

/// How to launch a language server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub name: String,
    pub language_ids: Vec<String>,
    pub command: String,
    pub args: Vec<String>,
}

/// Built-in server table (the servers VS Code's most-installed language extensions launch).
pub fn default_server_configs() -> Vec<ServerConfig> {
    let cfg = |name: &str, langs: &[&str], cmd: &str, args: &[&str]| ServerConfig {
        name: name.into(),
        language_ids: langs.iter().map(|s| (*s).to_string()).collect(),
        command: cmd.into(),
        args: args.iter().map(|s| (*s).to_string()).collect(),
    };
    vec![
        cfg("rust-analyzer", &["rust"], "rust-analyzer", &[]),
        cfg(
            "typescript-language-server",
            &["typescript", "typescriptreact", "javascript", "javascriptreact"],
            "typescript-language-server",
            &["--stdio"],
        ),
        cfg("pyright", &["python"], "pyright-langserver", &["--stdio"]),
        cfg("clangd", &["c", "cpp", "objective-c", "objective-cpp"], "clangd", &[]),
        cfg("gopls", &["go"], "gopls", &[]),
    ]
}

/// Finds an executable on `PATH` (honouring `PATHEXT` on Windows) or in `~/.cargo/bin`.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let candidate_names: Vec<String> = if cfg!(windows) && Path::new(name).extension().is_none() {
        let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT".into());
        exts.split(';')
            .filter(|e| !e.is_empty())
            .map(|e| format!("{name}{}", e.to_ascii_lowercase()))
            .collect()
    } else {
        vec![name.to_string()]
    };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        dirs.push(PathBuf::from(home).join(".cargo").join("bin"));
    }
    for dir in dirs {
        for n in &candidate_names {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

pub fn path_to_uri(path: &Path) -> String {
    url::Url::from_file_path(path)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("file:///{}", path.display().to_string().replace('\\', "/")))
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    url::Url::parse(uri).ok()?.to_file_path().ok()
}

/// A text edit in LSP coordinates (0-based line, UTF-16 column).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspTextEdit {
    pub start: (usize, usize),
    pub end: (usize, usize),
    pub new_text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LspEvent {
    /// Diagnostics for one file (replaces previous diagnostics of that file).
    Diagnostics { path: PathBuf, items: Vec<DiagnosticMarker> },
    Completion { request: u64, items: Vec<CompletionItem>, is_incomplete: bool },
    Hover { request: u64, info: Option<HoverInfo> },
    /// Definition locations: `(path, line, utf16 column)`.
    Definition { request: u64, locations: Vec<(PathBuf, usize, usize)> },
    /// Edits for one document (formatting).
    Edits { request: u64, path: PathBuf, edits: Vec<LspTextEdit> },
    /// Workspace edit (rename): edits per file.
    WorkspaceEdit { request: u64, changes: Vec<(PathBuf, Vec<LspTextEdit>)> },
    /// Human-readable server status for the status bar (`rust-analyzer: Indexing 40%`).
    Status { server: String, message: String },
    /// A request failed (server error or unsupported).
    Error { request: u64, message: String },
    /// Result of a [`LanguageClient::request_raw`] feature request (parsed by `crate::features`);
    /// `result` is `null` and `error` set when the server failed.
    Raw { server: String, request: u64, method: String, result: Value, error: Option<String> },
    // Internal (consumed by `LspManager::poll`, never returned): raw per-server diagnostics.
    #[doc(hidden)]
    PushedDiagnostics { server: String, path: PathBuf, items: Vec<DiagnosticMarker> },
    /// `textDocument/diagnostic` result; `None` = `unchanged`.
    #[doc(hidden)]
    PulledDiagnostics { server: String, request: u64, path: PathBuf, items: Option<Vec<DiagnosticMarker>> },
    #[doc(hidden)]
    PullFailed { server: String, request: u64, path: PathBuf },
    /// `workspace/diagnostic/refresh`: re-pull every open document of this server.
    #[doc(hidden)]
    DiagnosticRefresh { server: String },
}

#[derive(Debug, Clone)]
enum Pending {
    Initialize,
    Completion,
    Hover(String),
    Definition,
    Formatting(PathBuf),
    Rename,
    Shutdown,
    /// Pull diagnostics (`textDocument/diagnostic`) for this document.
    Diagnostic(PathBuf),
    /// A feature request answered as [`LspEvent::Raw`].
    Raw(String),
}

struct OpenDocument {
    version: i64,
    text: String,
}

/// One running language server.
pub struct LanguageClient {
    pub config: ServerConfig,
    child: Child,
    writer: PipeWriter,
    next_id: Arc<AtomicU64>,
    pending: Arc<Mutex<HashMap<u64, Pending>>>,
    initialized: Arc<AtomicBool>,
    /// Messages produced before `initialize` completed; flushed by the reader thread.
    queued: Arc<Mutex<Vec<Value>>>,
    capabilities: Arc<Mutex<Value>>,
    exited: Arc<AtomicBool>,
    documents: HashMap<PathBuf, OpenDocument>,
}

/// `SABICODE_LSP_TRACE=1` logs every JSON-RPC message to stderr (like VS Code's `*.trace.server`).
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SABICODE_LSP_TRACE").is_some())
}

/// Queues `msg` on the server's stdin (written by the pipe's own thread, so a busy server never blocks
/// the caller).
fn write_message(writer: &PipeWriter, msg: &Value) -> std::io::Result<()> {
    if trace_enabled() {
        eprintln!("[lsp ->] {msg}");
    }
    writer.write(crate::encode_lsp_message(msg));
    Ok(())
}

/// Reads one `Content-Length` framed message.
fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line
            .to_ascii_lowercase()
            .strip_prefix("content-length:")
            .map(|v| v.trim().to_string())
        {
            content_length = v.parse().ok();
        }
    }
    let mut body = vec![0u8; content_length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Extracts plain text from `MarkupContent | MarkedString | MarkedString[]`.
pub(crate) fn markup_to_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(markup_to_text).collect::<Vec<_>>().join("\n\n"),
        Value::Object(o) => {
            let value = o.get("value").and_then(Value::as_str).unwrap_or("");
            match o.get("language").and_then(Value::as_str) {
                Some(lang) => format!("```{lang}\n{value}\n```"),
                None => value.to_string(),
            }
        }
        _ => String::new(),
    }
}

/// Splits hover markdown into `(signature, documentation, container)`, like VS Code's hover widget.
/// Servers put code blocks first (rust-analyzer: the module path, then the declaration), then `---`
/// and markdown docs: the last leading code block is the signature, earlier ones are the container.
pub fn split_hover_markdown(md: &str) -> (String, String, String) {
    let mut blocks: Vec<String> = Vec::new();
    let mut docs: Vec<&str> = Vec::new();
    let mut current: Option<String> = None;
    let mut header_done = false;
    for line in md.lines() {
        if line.trim_start().starts_with("```") {
            match current.take() {
                Some(block) => {
                    if header_done {
                        docs.push("");
                    } else {
                        blocks.push(block.trim().to_string());
                    }
                }
                None => current = Some(String::new()),
            }
            continue;
        }
        if let Some(block) = current.as_mut() {
            if header_done {
                docs.push(line);
            } else {
                block.push_str(line);
                block.push('\n');
            }
            continue;
        }
        if line.trim() == "---" {
            header_done = true;
            continue;
        }
        if !line.trim().is_empty() {
            header_done = true;
        }
        if header_done {
            docs.push(line);
        }
    }
    let signature = blocks.pop().unwrap_or_default();
    (signature, docs.join("\n").trim().to_string(), blocks.join("\n"))
}

/// Resolves snippet variables (`$TM_FILENAME`, `${TM_SELECTED_TEXT:default}`, ...) like VS Code's
/// `SnippetParser` + `snippetVariables.ts`: `resolve(name)` returns `Some(value)` for a known variable
/// (an empty value falls back to the `:default`), `None` for an unknown one, which (as in VS Code) is
/// inserted as its name. Values are escaped so tab stops in them are not re-interpreted.
pub fn resolve_snippet_variables(snippet: &str, resolve: &dyn Fn(&str) -> Option<String>) -> String {
    let chars: Vec<char> = snippet.chars().collect();
    let escape = |v: &str| v.replace('\\', "\\\\").replace('$', "\\$").replace('}', "\\}");
    let is_start = |c: char| c.is_ascii_alphabetic() || c == '_';
    let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(snippet.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            out.push(c);
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if c == '$' && chars.get(i + 1).is_some_and(|&n| is_start(n)) {
            let mut j = i + 1;
            while j < chars.len() && is_name(chars[j]) {
                j += 1;
            }
            let name: String = chars[i + 1..j].iter().collect();
            out.push_str(&match resolve(&name) {
                Some(v) => escape(&v),
                None => name,
            });
            i = j;
            continue;
        }
        if c == '$' && chars.get(i + 1) == Some(&'{') && chars.get(i + 2).is_some_and(|&n| is_start(n)) {
            let mut j = i + 2;
            while j < chars.len() && is_name(chars[j]) {
                j += 1;
            }
            let name: String = chars[i + 2..j].iter().collect();
            // Matching `}` (defaults may contain nested placeholders).
            let mut depth = 1;
            let mut k = j;
            while k < chars.len() {
                match chars[k] {
                    '\\' => k += 1,
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            let inner: String = chars[j..k.min(chars.len())].iter().collect();
            // `${NAME:default}`; `${NAME/regex/format/}` transforms keep the plain value.
            let default = inner.strip_prefix(':').map(|d| resolve_snippet_variables(d, resolve));
            out.push_str(&match resolve(&name) {
                Some(v) if !v.is_empty() => escape(&v),
                Some(_) => default.unwrap_or_default(),
                None => default.unwrap_or(name),
            });
            i = k + 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// `SnippetSession.adjustWhitespace`: every line after the first gets the current line's leading
/// whitespace, and leading tabs are normalized to the editor's indentation unit.
pub fn adjust_snippet_whitespace(snippet: &str, line_leading_ws: &str, indent_unit: &str) -> String {
    let normalize = |line: &str| -> String {
        let tabs = line.chars().take_while(|c| *c == '\t').count();
        format!("{}{}", indent_unit.repeat(tabs), &line[tabs..])
    };
    snippet
        .split('\n')
        .enumerate()
        .map(|(i, l)| if i == 0 { normalize(l) } else { format!("{line_leading_ws}{}", normalize(l)) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Converts snippet syntax (`foo(${1:arg})$0`) to plain text and the caret offset (chars) of the first
/// tab stop, so accepting a completion leaves the caret where VS Code would.
pub fn snippet_to_text(snippet: &str) -> (String, Option<usize>) {
    let chars: Vec<char> = snippet.chars().collect();
    let mut out = String::new();
    let mut out_len = 0usize;
    let mut first_stop: Option<(u32, usize)> = None;
    let record = |n: u32, at: usize, first: &mut Option<(u32, usize)>| {
        // `$0` is the final position: only used if there is no other tab stop.
        let rank = if n == 0 { u32::MAX } else { n };
        if first.is_none_or(|(r, _)| rank < r) {
            *first = Some((rank, at));
        }
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], '$' | '}' | '\\') {
            out.push(chars[i + 1]);
            out_len += 1;
            i += 2;
            continue;
        }
        if c == '$' && i + 1 < chars.len() {
            if chars[i + 1].is_ascii_digit() {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let n: u32 = chars[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                record(n, out_len, &mut first_stop);
                i = j;
                continue;
            }
            if chars[i + 1] == '{' {
                // ${N:placeholder} / ${N|a,b|} / ${N}
                let mut j = i + 2;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                let n: u32 = chars[i + 2..j].iter().collect::<String>().parse().unwrap_or(0);
                record(n, out_len, &mut first_stop);
                // Find the matching close brace (placeholders may nest).
                let mut depth = 1;
                let mut k = j;
                while k < chars.len() && depth > 0 {
                    match chars[k] {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        _ => {}
                    }
                    if depth > 0 {
                        k += 1;
                    }
                }
                let inner: String = chars[j..k.min(chars.len())].iter().collect();
                let placeholder = if let Some(rest) = inner.strip_prefix(':') {
                    snippet_to_text(rest).0
                } else if let Some(rest) = inner.strip_prefix('|') {
                    rest.trim_end_matches('|').split(',').next().unwrap_or("").to_string()
                } else {
                    String::new()
                };
                out_len += placeholder.chars().count();
                out.push_str(&placeholder);
                i = k + 1;
                continue;
            }
        }
        out.push(c);
        out_len += 1;
        i += 1;
    }
    (out, first_stop.map(|(_, at)| at))
}

fn lsp_kind_to_symbol(kind: u64) -> SymbolKind {
    match kind {
        2 => SymbolKind::Method,
        3 | 4 => SymbolKind::Function,
        5 | 10 => SymbolKind::Field,
        7 | 22 => SymbolKind::Struct,
        8 | 25 => SymbolKind::Interface,
        9 => SymbolKind::Module,
        13 | 20 => SymbolKind::Enum,
        14 => SymbolKind::Keyword,
        15 => SymbolKind::Snippet,
        21 => SymbolKind::Constant,
        _ => SymbolKind::Variable,
    }
}

pub(crate) fn parse_range(v: &Value) -> Option<((usize, usize), (usize, usize))> {
    let p = |x: &Value| -> Option<(usize, usize)> {
        Some((x.get("line")?.as_u64()? as usize, x.get("character")?.as_u64()? as usize))
    };
    Some((p(v.get("start")?)?, p(v.get("end")?)?))
}

fn parse_text_edit(v: &Value) -> Option<LspTextEdit> {
    // TextEdit { range, newText } or InsertReplaceEdit { insert, replace, newText }.
    let range = v.get("range").or_else(|| v.get("replace")).or_else(|| v.get("insert"))?;
    let (start, end) = parse_range(range)?;
    Some(LspTextEdit {
        start,
        end,
        new_text: v.get("newText")?.as_str()?.to_string(),
    })
}

fn parse_completion(result: &Value) -> (Vec<CompletionItem>, bool) {
    let (items, incomplete) = match result {
        Value::Array(a) => (a.clone(), false),
        Value::Object(o) => (
            o.get("items").and_then(Value::as_array).cloned().unwrap_or_default(),
            o.get("isIncomplete").and_then(Value::as_bool).unwrap_or(false),
        ),
        _ => (Vec::new(), false),
    };
    let items = items
        .iter()
        .filter_map(|it| {
            let label = it.get("label")?.as_str()?.to_string();
            let is_snippet = it.get("insertTextFormat").and_then(Value::as_u64) == Some(2);
            let mut text_edit = it.get("textEdit").and_then(parse_text_edit);
            let raw_insert = text_edit
                .as_ref()
                .map(|e| e.new_text.clone())
                .or_else(|| it.get("insertText").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| label.clone());
            let snippet_source = is_snippet.then_some(raw_insert.clone());
            let (insert_text, caret) = if is_snippet {
                snippet_to_text(&raw_insert)
            } else {
                (raw_insert, None)
            };
            if let Some(e) = text_edit.as_mut() {
                e.new_text = insert_text.clone();
            }
            let label_detail = it
                .get("labelDetails")
                .and_then(|d| d.get("detail").or_else(|| d.get("description")))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(CompletionItem {
                label: label.clone(),
                kind: lsp_kind_to_symbol(it.get("kind").and_then(Value::as_u64).unwrap_or(1)),
                detail: it
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| label_detail.trim().to_string()),
                documentation: it.get("documentation").map(markup_to_text).unwrap_or_default(),
                insert_text,
                score: 0,
                filter_text: it.get("filterText").and_then(Value::as_str).map(str::to_string),
                sort_text: it.get("sortText").and_then(Value::as_str).map(str::to_string),
                text_edit,
                additional_edits: it
                    .get("additionalTextEdits")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(parse_text_edit).collect())
                    .unwrap_or_default(),
                caret_offset: caret,
                snippet_source,
            })
        })
        .collect();
    (items, incomplete)
}

fn parse_locations(result: &Value) -> Vec<(PathBuf, usize, usize)> {
    let one = |v: &Value| -> Option<(PathBuf, usize, usize)> {
        // Location { uri, range } or LocationLink { targetUri, targetSelectionRange }
        let uri = v.get("uri").or_else(|| v.get("targetUri"))?.as_str()?;
        let range = v
            .get("range")
            .or_else(|| v.get("targetSelectionRange"))
            .or_else(|| v.get("targetRange"))?;
        let ((line, col), _) = parse_range(range)?;
        Some((uri_to_path(uri)?, line, col))
    };
    match result {
        Value::Array(a) => a.iter().filter_map(one).collect(),
        Value::Object(_) => one(result).into_iter().collect(),
        _ => Vec::new(),
    }
}

pub fn parse_workspace_edit(result: &Value) -> Vec<(PathBuf, Vec<LspTextEdit>)> {
    let mut out = Vec::new();
    if let Some(changes) = result.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            if let (Some(p), Some(arr)) = (uri_to_path(uri), edits.as_array()) {
                out.push((p, arr.iter().filter_map(parse_text_edit).collect()));
            }
        }
    }
    if let Some(doc_changes) = result.get("documentChanges").and_then(Value::as_array) {
        for dc in doc_changes {
            let uri = dc.get("textDocument").and_then(|t| t.get("uri")).and_then(Value::as_str);
            if let (Some(p), Some(arr)) = (uri.and_then(uri_to_path), dc.get("edits").and_then(Value::as_array)) {
                out.push((p, arr.iter().filter_map(parse_text_edit).collect()));
            }
        }
    }
    out
}

fn parse_diagnostics(params: &Value, workspace_root: &Path) -> Option<(PathBuf, Vec<DiagnosticMarker>)> {
    let path = uri_to_path(params.get("uri")?.as_str()?)?;
    let relative = path
        .strip_prefix(workspace_root)
        .unwrap_or(&path)
        .to_string_lossy()
        .replace('\\', "/");
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let items = params
        .get("diagnostics")?
        .as_array()?
        .iter()
        .filter_map(|d| {
            let ((line, column), (end_line, end_column)) = parse_range(d.get("range")?)?;
            let severity = match d.get("severity").and_then(Value::as_u64).unwrap_or(1) {
                1 => DiagnosticSeverity::Error,
                2 => DiagnosticSeverity::Warning,
                3 => DiagnosticSeverity::Info,
                _ => DiagnosticSeverity::Hint,
            };
            let code = d.get("code").map(|c| match c {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            Some(DiagnosticMarker {
                file_path: path.clone(),
                relative_path: relative.clone(),
                file_name: file_name.clone(),
                severity,
                message: d.get("message")?.as_str()?.to_string(),
                source: d.get("source").and_then(Value::as_str).unwrap_or("").to_string(),
                code,
                line,
                column,
                end_line,
                end_column,
            })
        })
        .collect();
    Some((path, items))
}

/// Line/UTF-16-column of byte offset `byte` in `text`.
fn position_of(text: &str, byte: usize) -> (usize, usize) {
    let before = &text[..byte];
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let col: usize = before[line_start..].chars().map(char::len_utf16).sum();
    (line, col)
}

/// The minimal single-range change turning `old` into `new` (common prefix/suffix trimmed),
/// in LSP coordinates. Used for incremental `didChange`.
pub fn minimal_change(old: &str, new: &str) -> (LspTextEdit, usize) {
    let mut prefix = old
        .as_bytes()
        .iter()
        .zip(new.as_bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old
        .as_bytes()
        .iter()
        .rev()
        .zip(new.as_bytes().iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    (
        LspTextEdit {
            start: position_of(old, prefix),
            end: position_of(old, old_end),
            new_text: new[prefix..new_end].to_string(),
        },
        old_end - prefix,
    )
}

impl LanguageClient {
    /// Starts the server process and sends `initialize`. Events are delivered on `events`.
    pub fn start(config: ServerConfig, workspace_root: &Path, events: Sender<LspEvent>) -> Result<Self, String> {
        let exe = find_executable(&config.command)
            .ok_or_else(|| format!("{} is not installed (not found on PATH)", config.command))?;
        let mut cmd = Command::new(exe);
        cmd.args(&config.args)
            .current_dir(workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| format!("failed to start {}: {e}", config.command))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;

        // Servers log heavily to stderr; it must be drained or the pipe fills up and the server blocks.
        thread::spawn(move || {
            let mut r = BufReader::new(stderr);
            let mut sink = Vec::new();
            while let Ok(n) = r.read_until(b'\n', &mut sink) {
                if n == 0 {
                    break;
                }
                if trace_enabled() {
                    eprint!("[lsp stderr] {}", String::from_utf8_lossy(&sink));
                }
                sink.clear();
            }
        });

        let client = Self {
            config,
            child,
            writer: PipeWriter::new(stdin, "lsp"),
            next_id: Arc::new(AtomicU64::new(1)),
            pending: Arc::new(Mutex::new(HashMap::new())),
            initialized: Arc::new(AtomicBool::new(false)),
            queued: Arc::new(Mutex::new(Vec::new())),
            capabilities: Arc::new(Mutex::new(Value::Null)),
            exited: Arc::new(AtomicBool::new(false)),
            documents: HashMap::new(),
        };
        client.spawn_reader(stdout, workspace_root.to_path_buf(), events);

        let root_uri = path_to_uri(workspace_root);
        let folder_name = workspace_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let id = client.next_id.fetch_add(1, Ordering::Relaxed);
        client.pending.lock().insert(id, Pending::Initialize);
        let init = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "SabiCode", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": folder_name }],
                "capabilities": {
                    "general": { "positionEncodings": ["utf-16"] },
                    // Client-side commands the workbench implements (rust-analyzer only offers its
                    // run / references lenses when the client declares them).
                    "experimental": {
                        "commands": {
                            "commands": ["rust-analyzer.runSingle", "rust-analyzer.showReferences", "rust-analyzer.triggerParameterHints"]
                        }
                    },
                    "window": { "workDoneProgress": true, "showMessage": {} },
                    "workspace": {
                        "configuration": true,
                        "workspaceFolders": true,
                        "workspaceEdit": { "documentChanges": true },
                        "executeCommand": { "dynamicRegistration": false },
                        "inlayHint": { "refreshSupport": false },
                        "codeLens": { "refreshSupport": false }
                    },
                    "textDocument": {
                        "synchronization": { "didSave": true, "dynamicRegistration": false },
                        "completion": {
                            "completionItem": {
                                "snippetSupport": true,
                                "insertReplaceSupport": false,
                                "labelDetailsSupport": true,
                                "documentationFormat": ["markdown", "plaintext"]
                            },
                            "contextSupport": true
                        },
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                        "definition": { "linkSupport": true },
                        "formatting": {},
                        "rename": { "prepareSupport": false },
                        "signatureHelp": {
                            "signatureInformation": {
                                "documentationFormat": ["markdown", "plaintext"],
                                "parameterInformation": { "labelOffsetSupport": true },
                                "activeParameterSupport": true
                            },
                            "contextSupport": true
                        },
                        // No `resolveSupport`: servers then send code actions with their edits computed.
                        "codeAction": {
                            "codeActionLiteralSupport": {
                                "codeActionKind": { "valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports"] }
                            },
                            "isPreferredSupport": true,
                            "disabledSupport": true
                        },
                        "references": {},
                        "documentHighlight": {},
                        "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                        "typeDefinition": { "linkSupport": true },
                        "implementation": { "linkSupport": true },
                        "declaration": { "linkSupport": true },
                        "inlayHint": { "resolveSupport": { "properties": [] } },
                        "codeLens": {},
                        "semanticTokens": {
                            "requests": { "full": true, "range": false },
                            "tokenTypes": ["namespace", "type", "class", "enum", "interface", "struct", "typeParameter", "parameter", "variable", "property", "enumMember", "event", "function", "method", "macro", "keyword", "modifier", "comment", "string", "number", "regexp", "operator", "decorator"],
                            "tokenModifiers": ["declaration", "definition", "readonly", "static", "deprecated", "abstract", "async", "modification", "documentation", "defaultLibrary"],
                            "formats": ["relative"],
                            "overlappingTokenSupport": false,
                            "multilineTokenSupport": false
                        },
                        "foldingRange": { "lineFoldingOnly": true },
                        "selectionRange": {},
                        "linkedEditingRange": {},
                        "callHierarchy": {},
                        "typeHierarchy": {},
                        "inlineCompletion": {},
                        "publishDiagnostics": { "relatedInformation": false, "versionSupport": true },
                        // Pull diagnostics (LSP 3.17). rust-analyzer's push path stops recomputing semantic
                        // diagnostics while its proc-macro loading is stuck; its pull handler has no such gate.
                        "diagnostic": { "dynamicRegistration": false, "relatedDocumentSupport": false }
                    }
                }
            }
        });
        write_message(&client.writer, &init).map_err(|e| e.to_string())?;
        Ok(client)
    }

    fn spawn_reader(&self, stdout: std::process::ChildStdout, root: PathBuf, events: Sender<LspEvent>) {
        let writer = self.writer.clone();
        let events = WakingSender(events);
        let pending = Arc::clone(&self.pending);
        let initialized = Arc::clone(&self.initialized);
        let queued = Arc::clone(&self.queued);
        let capabilities = Arc::clone(&self.capabilities);
        let exited = Arc::clone(&self.exited);
        let name = self.config.name.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            while let Some(msg) = read_message(&mut reader) {
                if trace_enabled() {
                    eprintln!("[lsp <-] {msg}");
                }
                let id = msg.get("id").cloned();
                let method = msg.get("method").and_then(Value::as_str).map(str::to_string);
                match (id, method) {
                    // Response to one of our requests.
                    (Some(id), None) => {
                        let Some(id) = id.as_u64() else { continue };
                        let Some(kind) = pending.lock().remove(&id) else { continue };
                        if let Some(err) = msg.get("error") {
                            let message = err.get("message").and_then(Value::as_str).unwrap_or("error").to_string();
                            let _ = events.send(match kind {
                                Pending::Diagnostic(path) => LspEvent::PullFailed { server: name.clone(), request: id, path },
                                Pending::Raw(method) => LspEvent::Raw {
                                    server: name.clone(),
                                    request: id,
                                    method,
                                    result: Value::Null,
                                    error: Some(message),
                                },
                                _ => LspEvent::Error { request: id, message },
                            });
                            continue;
                        }
                        let result = msg.get("result").cloned().unwrap_or(Value::Null);
                        let event = match kind {
                            Pending::Initialize => {
                                *capabilities.lock() = result.get("capabilities").cloned().unwrap_or(Value::Null);
                                let _ = write_message(
                                    &writer,
                                    &json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                                );
                                initialized.store(true, Ordering::Release);
                                for m in std::mem::take(&mut *queued.lock()) {
                                    let _ = write_message(&writer, &m);
                                }
                                Some(LspEvent::Status { server: name.clone(), message: "ready".into() })
                            }
                            Pending::Completion => {
                                let (items, is_incomplete) = parse_completion(&result);
                                Some(LspEvent::Completion { request: id, items, is_incomplete })
                            }
                            Pending::Hover(word) => {
                                let info = result.get("contents").map(markup_to_text).filter(|s| !s.trim().is_empty()).map(|md| {
                                    let (signature, doc, container) = split_hover_markdown(&md);
                                    HoverInfo {
                                        symbol_name: word.clone(),
                                        kind: SymbolKind::Variable,
                                        signature,
                                        doc_comment: doc,
                                        defined_in: if container.is_empty() { name.clone() } else { container },
                                        target_path: None,
                                        target_line: 0,
                                        target_col: 0,
                                    }
                                });
                                Some(LspEvent::Hover { request: id, info })
                            }
                            Pending::Definition => {
                                Some(LspEvent::Definition { request: id, locations: parse_locations(&result) })
                            }
                            Pending::Formatting(path) => {
                                let edits = result
                                    .as_array()
                                    .map(|a| a.iter().filter_map(parse_text_edit).collect())
                                    .unwrap_or_default();
                                Some(LspEvent::Edits { request: id, path, edits })
                            }
                            Pending::Rename => Some(LspEvent::WorkspaceEdit {
                                request: id,
                                changes: parse_workspace_edit(&result),
                            }),
                            Pending::Shutdown => {
                                let _ = write_message(&writer, &json!({ "jsonrpc": "2.0", "method": "exit" }));
                                None
                            }
                            Pending::Raw(method) => Some(LspEvent::Raw { server: name.clone(), request: id, method, result, error: None }),
                            Pending::Diagnostic(path) => {
                                let items = if result.get("kind").and_then(Value::as_str) == Some("unchanged") {
                                    None
                                } else {
                                    let params = json!({
                                        "uri": path_to_uri(&path),
                                        "diagnostics": result.get("items").cloned().unwrap_or(json!([])),
                                    });
                                    Some(parse_diagnostics(&params, &root).map(|(_, items)| items).unwrap_or_default())
                                };
                                Some(LspEvent::PulledDiagnostics { server: name.clone(), request: id, path, items })
                            }
                        };
                        if let Some(e) = event
                            && events.send(e).is_err()
                        {
                            break;
                        }
                    }
                    // Request from the server: must always be answered or some servers stall.
                    (Some(id), Some(method)) => {
                        let result = match method.as_str() {
                            "workspace/configuration" => {
                                let n = msg
                                    .get("params")
                                    .and_then(|p| p.get("items"))
                                    .and_then(Value::as_array)
                                    .map_or(1, Vec::len);
                                Some(Value::Array(vec![Value::Null; n]))
                            }
                            "workspace/workspaceFolders" => {
                                let uri = path_to_uri(&root);
                                Some(json!([{ "uri": uri, "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }]))
                            }
                            "client/registerCapability"
                            | "client/unregisterCapability"
                            | "window/workDoneProgress/create"
                            | "window/showMessageRequest"
                            | "workspace/semanticTokens/refresh"
                            | "workspace/inlayHint/refresh"
                            | "workspace/codeLens/refresh" => Some(Value::Null),
                            "workspace/diagnostic/refresh" => {
                                let _ = events.send(LspEvent::DiagnosticRefresh { server: name.clone() });
                                Some(Value::Null)
                            }
                            _ => None,
                        };
                        let reply = match result {
                            Some(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
                            None => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32601, "message": format!("SabiCode does not support {method}") }
                            }),
                        };
                        let _ = write_message(&writer, &reply);
                    }
                    // Notification.
                    (None, Some(method)) => {
                        let params = msg.get("params").cloned().unwrap_or(Value::Null);
                        let event = match method.as_str() {
                            "textDocument/publishDiagnostics" => parse_diagnostics(&params, &root)
                                .map(|(path, items)| LspEvent::PushedDiagnostics { server: name.clone(), path, items }),
                            "$/progress" => {
                                let v = params.get("value").cloned().unwrap_or(Value::Null);
                                let title = v.get("title").and_then(Value::as_str).unwrap_or("");
                                let message = v.get("message").and_then(Value::as_str).unwrap_or("");
                                let pct = v.get("percentage").and_then(Value::as_u64);
                                let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
                                let text = if kind == "end" {
                                    "ready".to_string()
                                } else {
                                    let mut t = [title, message].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ");
                                    if let Some(p) = pct {
                                        t.push_str(&format!(" {p}%"));
                                    }
                                    t
                                };
                                Some(LspEvent::Status { server: name.clone(), message: text })
                            }
                            "window/showMessage" => params
                                .get("message")
                                .and_then(Value::as_str)
                                .map(|m| LspEvent::Status { server: name.clone(), message: m.to_string() }),
                            _ => None,
                        };
                        if let Some(e) = event
                            && events.send(e).is_err()
                        {
                            break;
                        }
                    }
                    _ => {}
                }
            }
            exited.store(true, Ordering::Release);
            let _ = events.send(LspEvent::Status { server: name, message: "stopped".into() });
        });
    }

    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::Acquire)
    }

    fn send(&self, msg: Value) {
        if self.initialized.load(Ordering::Acquire) {
            let _ = write_message(&self.writer, &msg);
        } else {
            self.queued.lock().push(msg);
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn request(&self, method: &str, params: Value, kind: Pending) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.pending.lock().insert(id, kind);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// `textDocumentSync.change`: 1 = full, 2 = incremental (from the server's capabilities).
    fn sync_kind(&self) -> u64 {
        let caps = self.capabilities.lock();
        let sync = caps.get("textDocumentSync");
        match sync {
            Some(Value::Number(n)) => n.as_u64().unwrap_or(1),
            Some(Value::Object(o)) => o.get("change").and_then(Value::as_u64).unwrap_or(1),
            _ => 1,
        }
    }

    /// Opens or updates a document. `version` must increase with every content change.
    pub fn sync_document(&mut self, path: &Path, language_id: &str, version: i64, text: &str) {
        let uri = path_to_uri(path);
        match self.documents.get(path) {
            None => {
                self.notify(
                    "textDocument/didOpen",
                    json!({ "textDocument": { "uri": uri, "languageId": language_id, "version": version, "text": text } }),
                );
            }
            Some(doc) if doc.version == version || doc.text == text => return,
            Some(doc) => {
                let change = if self.initialized.load(Ordering::Acquire) && self.sync_kind() == 2 {
                    let (edit, _) = minimal_change(&doc.text, text);
                    json!({
                        "range": {
                            "start": { "line": edit.start.0, "character": edit.start.1 },
                            "end": { "line": edit.end.0, "character": edit.end.1 }
                        },
                        "text": edit.new_text
                    })
                } else {
                    json!({ "text": text })
                };
                self.notify(
                    "textDocument/didChange",
                    json!({ "textDocument": { "uri": uri, "version": version }, "contentChanges": [change] }),
                );
            }
        }
        self.documents.insert(
            path.to_path_buf(),
            OpenDocument {
                version,
                text: text.to_string(),
            },
        );
    }

    pub fn did_save(&self, path: &Path, text: &str) {
        if self.documents.contains_key(path) {
            self.notify(
                "textDocument/didSave",
                json!({ "textDocument": { "uri": path_to_uri(path) }, "text": text }),
            );
        }
    }

    pub fn did_close(&mut self, path: &Path) {
        if self.documents.remove(path).is_some() {
            self.notify("textDocument/didClose", json!({ "textDocument": { "uri": path_to_uri(path) } }));
        }
    }

    /// Sends `workspace/didChangeWatchedFiles` (`1 = Created`, `2 = Changed`, `3 = Deleted`).
    pub fn did_change_watched_files(&self, changes: &[(PathBuf, u8)]) {
        if changes.is_empty() || !self.is_ready() {
            return;
        }
        let items: Vec<Value> = changes
            .iter()
            .map(|(p, kind)| json!({ "uri": path_to_uri(p), "type": kind }))
            .collect();
        self.notify("workspace/didChangeWatchedFiles", json!({ "changes": items }));
    }

    /// Sends `workspace/didChangeWorkspaceFolders` when multi-root workspace folders are added or removed.
    pub fn did_change_workspace_folders(&self, added: &[(PathBuf, String)], removed: &[(PathBuf, String)]) {
        if (added.is_empty() && removed.is_empty()) || !self.is_ready() {
            return;
        }
        let map_folder = |(p, name): &(PathBuf, String)| json!({ "uri": path_to_uri(p), "name": name });
        let added_json: Vec<Value> = added.iter().map(map_folder).collect();
        let removed_json: Vec<Value> = removed.iter().map(map_folder).collect();
        self.notify(
            "workspace/didChangeWorkspaceFolders",
            json!({ "event": { "added": added_json, "removed": removed_json } }),
        );
    }

    fn position_params(path: &Path, line: usize, character: usize) -> Value {
        json!({
            "textDocument": { "uri": path_to_uri(path) },
            "position": { "line": line, "character": character }
        })
    }

    pub fn completion(&self, path: &Path, line: usize, character: usize, trigger: Option<char>) -> u64 {
        let mut params = Self::position_params(path, line, character);
        params["context"] = match trigger {
            Some(c) => json!({ "triggerKind": 2, "triggerCharacter": c.to_string() }),
            None => json!({ "triggerKind": 1 }),
        };
        self.request("textDocument/completion", params, Pending::Completion)
    }

    pub fn hover(&self, path: &Path, line: usize, character: usize, word: &str) -> u64 {
        self.request(
            "textDocument/hover",
            Self::position_params(path, line, character),
            Pending::Hover(word.to_string()),
        )
    }

    pub fn definition(&self, path: &Path, line: usize, character: usize) -> u64 {
        self.request("textDocument/definition", Self::position_params(path, line, character), Pending::Definition)
    }

    pub fn formatting(&self, path: &Path, tab_size: u32, insert_spaces: bool) -> u64 {
        self.request(
            "textDocument/formatting",
            json!({
                "textDocument": { "uri": path_to_uri(path) },
                "options": { "tabSize": tab_size, "insertSpaces": insert_spaces }
            }),
            Pending::Formatting(path.to_path_buf()),
        )
    }

    pub fn rename(&self, path: &Path, line: usize, character: usize, new_name: &str) -> u64 {
        let mut params = Self::position_params(path, line, character);
        params["newName"] = json!(new_name);
        self.request("textDocument/rename", params, Pending::Rename)
    }

    /// Sends a feature request whose answer arrives as [`LspEvent::Raw`] (see `crate::features`).
    pub fn request_raw(&self, method: &str, params: Value) -> u64 {
        self.request(method, params, Pending::Raw(method.to_string()))
    }

    /// The server advertises `capability` (e.g. `"codeActionProvider"`) as something other than `false`.
    pub fn has_provider(&self, capability: &str) -> bool {
        self.capabilities.lock().get(capability).is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
    }

    /// `semanticTokensProvider.legend`, when the server provides full-document semantic tokens.
    pub fn semantic_legend(&self) -> Option<crate::features::SemanticLegend> {
        let caps = self.capabilities.lock();
        let p = caps.get("semanticTokensProvider")?;
        p.get("full").filter(|f| !matches!(f, Value::Bool(false) | Value::Null))?;
        Some(crate::features::parse_legend(p.get("legend")?))
    }

    /// `signatureHelpProvider.{triggerCharacters, retriggerCharacters}`.
    pub fn signature_trigger_characters(&self) -> (Vec<char>, Vec<char>) {
        let caps = self.capabilities.lock();
        let list = |k: &str| -> Vec<char> {
            caps.get("signatureHelpProvider")
                .and_then(|c| c.get(k))
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).filter_map(|s| s.chars().next()).collect())
                .unwrap_or_default()
        };
        (list("triggerCharacters"), list("retriggerCharacters"))
    }

    /// `workspace/executeCommand` (commands of code actions / code lenses that the server implements).
    pub fn execute_command(&self, command: &str, arguments: Value) -> u64 {
        let mut params = json!({ "command": command });
        if !arguments.is_null() {
            params["arguments"] = arguments;
        }
        self.request_raw("workspace/executeCommand", params)
    }

    /// `executeCommandProvider.commands`: commands the server runs via `workspace/executeCommand`.
    pub fn server_commands(&self) -> Vec<String> {
        self.capabilities
            .lock()
            .pointer("/executeCommandProvider/commands")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Server name (`rust-analyzer`, ...), the key of [`LspEvent::Raw::server`].
    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// The server answers `textDocument/diagnostic` (pull diagnostics, LSP 3.17).
    pub fn supports_pull_diagnostics(&self) -> bool {
        self.capabilities.lock().get("diagnosticProvider").is_some_and(|v| !v.is_null())
    }

    /// Requests the diagnostics of one open document.
    pub fn pull_diagnostics(&self, path: &Path) -> u64 {
        self.request(
            "textDocument/diagnostic",
            json!({ "textDocument": { "uri": path_to_uri(path) } }),
            Pending::Diagnostic(path.to_path_buf()),
        )
    }

    pub fn open_documents(&self) -> Vec<PathBuf> {
        self.documents.keys().cloned().collect()
    }

    /// Completion trigger characters advertised by the server (e.g. `.` and `:` for rust-analyzer).
    pub fn trigger_characters(&self) -> Vec<char> {
        self.capabilities
            .lock()
            .get("completionProvider")
            .and_then(|c| c.get("triggerCharacters"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).filter_map(|s| s.chars().next()).collect())
            .unwrap_or_default()
    }

    pub fn is_ready(&self) -> bool {
        self.initialized.load(Ordering::Acquire) && !self.has_exited()
    }

    /// Graceful `shutdown` + `exit`, then kill as a fallback.
    pub fn shutdown(&mut self) {
        if self.is_ready() {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            self.pending.lock().insert(id, Pending::Shutdown);
            let _ = write_message(&self.writer, &json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" }));
            for _ in 0..20 {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        let _ = self.child.kill();
    }
}

impl Drop for LanguageClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Owns the running language servers and routes documents/requests to the right one by language id.
pub struct LspManager {
    workspace_root: PathBuf,
    configs: Vec<ServerConfig>,
    clients: HashMap<String, LanguageClient>,
    /// Servers that could not be started (not installed / crashed): not retried every keystroke.
    unavailable: HashMap<String, String>,
    events_tx: Sender<LspEvent>,
    events_rx: Receiver<LspEvent>,
    /// Latest status message per server, for the status bar.
    pub status: HashMap<String, String>,
    reported: HashSet<String>,
    /// Cached `find_executable` results per server command (PATH is scanned once, not per keystroke).
    installed: HashMap<String, bool>,
    /// Diagnostics per (server, file), from `publishDiagnostics` and from pulls; merged per file for the UI.
    pushed: HashMap<(String, PathBuf), Vec<DiagnosticMarker>>,
    pulled: HashMap<(String, PathBuf), Vec<DiagnosticMarker>>,
    /// Latest pull request per (server, file): older responses are stale and dropped.
    latest_pull: HashMap<(String, PathBuf), u64>,
    /// Failed pulls (server busy / content modified) retried later: (server, file) -> (when, attempts).
    pull_retry: HashMap<(String, PathBuf), (std::time::Instant, u32)>,
}

impl LspManager {
    pub fn new(workspace_root: &Path) -> Self {
        Self::with_configs(workspace_root, default_server_configs())
    }

    pub fn with_configs(workspace_root: &Path, configs: Vec<ServerConfig>) -> Self {
        let (events_tx, events_rx) = channel();
        Self {
            workspace_root: workspace_root.to_path_buf(),
            configs,
            clients: HashMap::new(),
            unavailable: HashMap::new(),
            events_tx,
            events_rx,
            status: HashMap::new(),
            reported: HashSet::new(),
            installed: HashMap::new(),
            pushed: HashMap::new(),
            pulled: HashMap::new(),
            latest_pull: HashMap::new(),
            pull_retry: HashMap::new(),
        }
    }

    /// Sends a pull request for `path` to `server` if it supports pull diagnostics.
    fn request_pull(&mut self, server: &str, path: &Path) {
        if let Some(c) = self.clients.get(server)
            && c.is_ready()
            && c.supports_pull_diagnostics()
        {
            let id = c.pull_diagnostics(path);
            self.latest_pull.insert((server.to_string(), path.to_path_buf()), id);
        }
    }

    fn request_pull_all(&mut self, server: &str) {
        let docs = self.clients.get(server).map(LanguageClient::open_documents).unwrap_or_default();
        for d in docs {
            self.request_pull(server, &d);
        }
    }

    /// All servers' pushed + pulled diagnostics of one file.
    fn merged_diagnostics(&self, path: &Path) -> LspEvent {
        let items = self
            .pushed
            .iter()
            .chain(self.pulled.iter())
            .filter(|((_, p), _)| p == path)
            .flat_map(|(_, v)| v.iter().cloned())
            .collect();
        LspEvent::Diagnostics { path: path.to_path_buf(), items }
    }

    fn config_for(&self, language_id: &str) -> Option<&ServerConfig> {
        self.configs
            .iter()
            .find(|c| c.language_ids.iter().any(|l| l == language_id))
    }

    /// True if a server for this language is configured and installed (it may still be starting).
    pub fn supports(&mut self, language_id: &str) -> bool {
        let Some(c) = self.config_for(language_id).cloned() else {
            return false;
        };
        if self.unavailable.contains_key(&c.name) {
            return false;
        }
        *self
            .installed
            .entry(c.command.clone())
            .or_insert_with(|| find_executable(&c.command).is_some())
    }

    /// Returns the (lazily started) client for `language_id`.
    pub fn client_for(&mut self, language_id: &str) -> Option<&mut LanguageClient> {
        let config = self.config_for(language_id)?.clone();
        if self.unavailable.contains_key(&config.name) {
            return None;
        }
        if self.clients.get(&config.name).is_some_and(LanguageClient::has_exited) {
            self.clients.remove(&config.name);
            self.unavailable
                .insert(config.name.clone(), "server exited unexpectedly".into());
            return None;
        }
        if !self.clients.contains_key(&config.name) {
            match LanguageClient::start(config.clone(), &self.workspace_root, self.events_tx.clone()) {
                Ok(c) => {
                    self.status.insert(config.name.clone(), "starting".into());
                    self.clients.insert(config.name.clone(), c);
                }
                Err(e) => {
                    self.unavailable.insert(config.name.clone(), e);
                    return None;
                }
            }
        }
        self.clients.get_mut(&config.name)
    }

    /// Why the server for this language is unavailable (once per server, for the status bar).
    /// The running server named `name` (the `server` of [`LspEvent::Raw`]).
    pub fn client_by_name(&mut self, name: &str) -> Option<&mut LanguageClient> {
        self.clients.get_mut(name)
    }

    pub fn take_unavailable_reason(&mut self, language_id: &str) -> Option<String> {
        let name = self.config_for(language_id)?.name.clone();
        let reason = self.unavailable.get(&name)?.clone();
        self.reported.insert(name).then_some(reason)
    }

    pub fn sync_document(&mut self, path: &Path, language_id: &str, version: i64, text: &str) {
        if let Some(c) = self.client_for(language_id) {
            c.sync_document(path, language_id, version, text);
            let server = c.config.name.clone();
            self.request_pull(&server, path);
        }
    }

    pub fn did_save(&mut self, path: &Path, language_id: &str, text: &str) {
        if let Some(c) = self.client_for(language_id) {
            c.did_save(path, text);
        }
    }

    pub fn did_close(&mut self, path: &Path, language_id: &str) {
        if let Some(c) = self.client_for(language_id) {
            c.did_close(path);
            let key = (c.config.name.clone(), path.to_path_buf());
            self.latest_pull.remove(&key);
            self.pull_retry.remove(&key);
            self.pulled.remove(&key);
        }
    }

    /// Broadcasts file-system changes (`1 = Created`, `2 = Changed`, `3 = Deleted`) to all running LSP servers.
    pub fn did_change_watched_files(&mut self, changes: &[(PathBuf, u8)]) {
        if changes.is_empty() {
            return;
        }
        for client in self.clients.values() {
            client.did_change_watched_files(changes);
        }
    }

    /// Broadcasts `workspace/didChangeWorkspaceFolders` to all running LSP servers.
    pub fn did_change_workspace_folders(&mut self, added: &[(PathBuf, String)], removed: &[(PathBuf, String)]) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        for client in self.clients.values() {
            client.did_change_workspace_folders(added, removed);
        }
    }

    /// Drains all events produced by the servers since the last call (non-blocking).
    pub fn poll(&mut self) -> Vec<LspEvent> {
        let raw: Vec<LspEvent> = self.events_rx.try_iter().collect();
        let mut out = Vec::with_capacity(raw.len());
        for e in raw {
            match e {
                LspEvent::Status { server, message } => {
                    // Initialized, or finished indexing: (re-)pull every open document.
                    if message == "ready" {
                        self.request_pull_all(&server);
                    }
                    self.status.insert(server.clone(), message.clone());
                    out.push(LspEvent::Status { server, message });
                }
                LspEvent::PushedDiagnostics { server, path, items } => {
                    self.pushed.insert((server, path.clone()), items);
                    out.push(self.merged_diagnostics(&path));
                }
                LspEvent::PulledDiagnostics { server, request, path, items } => {
                    let key = (server, path.clone());
                    if self.latest_pull.get(&key) != Some(&request) {
                        continue; // superseded by a newer pull
                    }
                    self.pull_retry.remove(&key);
                    if let Some(items) = items {
                        self.pulled.insert(key, items);
                        out.push(self.merged_diagnostics(&path));
                    }
                }
                LspEvent::PullFailed { server, request, path } => {
                    let key = (server, path);
                    if self.latest_pull.get(&key) == Some(&request) {
                        let attempts = self.pull_retry.get(&key).map_or(0, |r| r.1) + 1;
                        if attempts <= 20 {
                            let when = std::time::Instant::now() + std::time::Duration::from_millis(500);
                            self.pull_retry.insert(key, (when, attempts));
                        }
                    }
                }
                LspEvent::DiagnosticRefresh { server } => self.request_pull_all(&server),
                other => out.push(other),
            }
        }
        let now = std::time::Instant::now();
        let due: Vec<(String, PathBuf)> = self
            .pull_retry
            .iter()
            .filter(|(_, (when, _))| *when <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for (server, path) in due {
            if let Some(r) = self.pull_retry.get_mut(&(server.clone(), path.clone())) {
                r.0 = now + std::time::Duration::from_secs(3600); // re-armed only by another failure
            }
            self.request_pull(&server, &path);
        }
        out
    }

    /// Status-bar summary, e.g. `rust-analyzer: Indexing 40%`.
    pub fn status_summary(&self) -> Option<String> {
        let mut names: Vec<&String> = self.status.keys().collect();
        names.sort();
        let parts: Vec<String> = names
            .into_iter()
            .map(|n| format!("{n}: {}", self.status[n]))
            .collect();
        (!parts.is_empty()).then(|| parts.join("  "))
    }

    pub fn shutdown_all(&mut self) {
        for (_, mut c) in self.clients.drain() {
            c.shutdown();
        }
    }
}

impl Drop for LspManager {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn test_snippet_variables_and_whitespace() {
        let resolve = |n: &str| -> Option<String> {
            match n {
                "TM_FILENAME" => Some("a$b.ts".into()),
                "TM_SELECTED_TEXT" => Some(String::new()),
                _ => None,
            }
        };
        assert_eq!(resolve_snippet_variables("// $TM_FILENAME", &resolve), "// a\\$b.ts");
        assert_eq!(resolve_snippet_variables("x${TM_SELECTED_TEXT:${1:def}}y", &resolve), "x${1:def}y");
        assert_eq!(resolve_snippet_variables("${UNKNOWN_VAR} \\$HOME $1", &resolve), "UNKNOWN_VAR \\$HOME $1");
        let body = resolve_snippet_variables("for (x) {\n\t$TM_SELECTED_TEXT$0\n}", &resolve);
        let adjusted = adjust_snippet_whitespace(&body, "    ", "    ");
        assert_eq!(adjusted, "for (x) {\n        $0\n    }");
        let (text, caret) = snippet_to_text(&adjusted);
        assert_eq!(text, "for (x) {\n        \n    }");
        assert_eq!(caret, Some("for (x) {\n        ".chars().count()));
    }

    #[test]
    fn test_snippet_conversion_places_caret_at_first_tabstop() {
        assert_eq!(snippet_to_text("println!(\"$1\")$0"), ("println!(\"\")".into(), Some(10)));
        assert_eq!(snippet_to_text("foo(${1:a}, ${2:b})"), ("foo(a, b)".into(), Some(4)));
        assert_eq!(snippet_to_text("x${1|one,two|}"), ("xone".into(), Some(1)));
        assert_eq!(snippet_to_text("plain"), ("plain".into(), None));
        assert_eq!(snippet_to_text(r"cost \$5"), ("cost $5".into(), None));
    }

    #[test]
    fn test_minimal_change_is_a_single_utf16_range() {
        let (e, removed) = minimal_change("let x = 1;\nlet y = 2;\n", "let x = 1;\nlet yy = 2;\n");
        assert_eq!(e.start, (1, 5));
        assert_eq!(e.end, (1, 5));
        assert_eq!(e.new_text, "y");
        assert_eq!(removed, 0);
        // UTF-16 columns: the crab is 2 code units.
        let (e, _) = minimal_change("\"🦀a\"", "\"🦀b\"");
        assert_eq!(e.start, (0, 3));
        assert_eq!(e.new_text, "b");
    }

    #[test]
    fn test_hover_markdown_split() {
        let (sig, doc, container) = split_hover_markdown("```rust\nfn main()\n```\n\n---\n\nEntry point.");
        assert_eq!(sig, "fn main()");
        assert_eq!(doc, "Entry point.");
        assert_eq!(container, "");
        // rust-analyzer: module path block, then the declaration.
        let (sig, doc, container) =
            split_hover_markdown("```rust\nlspit\n```\n\n```rust\nfn add_one(x: i32) -> i32\n```\n\n---\n\nAdds one.");
        assert_eq!(sig, "fn add_one(x: i32) -> i32");
        assert_eq!(container, "lspit");
        assert_eq!(doc, "Adds one.");
    }

    /// End-to-end against a real rust-analyzer (skipped when it is not installed).
    #[test]
    fn test_rust_analyzer_end_to_end() {
        if find_executable("rust-analyzer").is_none() {
            eprintln!("rust-analyzer not installed; skipping");
            return;
        }
        let dir = std::env::temp_dir().join(format!("sabicode_lsp_it_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"lspit\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        )
        .unwrap();
        let main_rs = dir.join("src/main.rs");
        let text = "/// Adds one.\nfn add_one(x: i32) -> i32 { x + 1 }\nfn main() {\n    let v = add_one(1);\n    let s = String::new();\n    s.\n    let bad: i32 = \"no\";\n}\n";
        std::fs::write(&main_rs, text).unwrap();

        let mut mgr = LspManager::new(&dir);
        mgr.sync_document(&main_rs, "rust", 1, text);

        let wait = |mgr: &mut LspManager, secs: u64, pred: &mut dyn FnMut(&LspEvent) -> bool| -> bool {
            let deadline = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < deadline {
                for e in mgr.poll() {
                    if pred(&e) {
                        return true;
                    }
                }
                thread::sleep(Duration::from_millis(50));
            }
            false
        };
        // Hover on `add_one` usage (line 3, col 13) — retried until the server has loaded the workspace.
        let mut got_hover = false;
        let deadline = Instant::now() + Duration::from_secs(120);
        while !got_hover && Instant::now() < deadline {
            let id = mgr.client_for("rust").unwrap().hover(&main_rs, 3, 13, "add_one");
            got_hover = wait(&mut mgr, 5, &mut |e| {
                matches!(e, LspEvent::Hover { request, info: Some(h) } if *request == id && h.signature.contains("fn add_one"))
            });
        }
        assert!(got_hover, "hover never returned add_one's signature");

        // Completion after `s.` (line 5, col 6) lists String methods.
        // (Retried: until the sysroot is loaded rust-analyzer only offers postfix snippets.)
        let mut got_methods = false;
        let deadline = Instant::now() + Duration::from_secs(120);
        while !got_methods && Instant::now() < deadline {
            let id = mgr.client_for("rust").unwrap().completion(&main_rs, 5, 6, Some('.'));
            got_methods = wait(&mut mgr, 5, &mut |e| {
                matches!(e, LspEvent::Completion { request, items, .. } if *request == id && items.iter().any(|i| i.label.starts_with("push_str")))
            });
        }
        assert!(got_methods, "completion never listed String methods");

        // Go to definition of `add_one` -> line 1.
        let id = mgr.client_for("rust").unwrap().definition(&main_rs, 3, 13);
        assert!(wait(&mut mgr, 30, &mut |e| matches!(e, LspEvent::Definition { request, locations } if *request == id && locations.first().is_some_and(|l| l.1 == 1))));

        // Incremental edit, then diagnostics for the type error (mismatched types).
        let fixed = text.replace("    s.\n", "    let _ = s.len();\n");
        mgr.sync_document(&main_rs, "rust", 2, &fixed);
        assert!(wait(&mut mgr, 60, &mut |e| matches!(e, LspEvent::Diagnostics { items, .. } if items.iter().any(|d| d.severity == DiagnosticSeverity::Error))));

        // Fix the type error keystroke by keystroke (like typing in the editor): the server's own
        // diagnostics must be republished without it.
        let mut cur = fixed.clone();
        let mut version = 3;
        for _ in 0.."\"no\"".len() {
            let at = cur.find(";\n}").unwrap();
            cur.remove(at - 1);
            mgr.sync_document(&main_rs, "rust", version, &cur);
            version += 1;
        }
        cur.insert(cur.find(";\n}").unwrap(), '5');
        mgr.sync_document(&main_rs, "rust", version, &cur);
        assert!(cur.contains("let bad: i32 = 5;"), "{cur}");
        let mut last: Vec<String> = Vec::new();
        let cleared = wait(&mut mgr, 30, &mut |e| match e {
            LspEvent::Diagnostics { items, .. } => {
                last = items.iter().map(|d| format!("{} [{}]", d.message, d.source)).collect();
                !items.iter().any(|d| d.message.contains("expected i32"))
            }
            _ => false,
        });
        assert!(cleared, "type-mismatch diagnostic never cleared; last published: {last:?}");

        mgr.shutdown_all();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
