//! Native Language Server Protocol (LSP) Client & Code Intelligence Engine (`crates/sabicode-lsp`).
//!
//! Direct Rust port of:
//! - `reference/vscode/src/vs/editor/common/languages.ts` (`CompletionItemKind`, `CompletionItemKinds.toIcon`, `SymbolKind`, `Hover`, `Location`)
//! - `reference/vscode/src/vs/editor/contrib/symbolIcons/browser/symbolIcons.ts` (`SYMBOL_ICON_*_FOREGROUND` colors)
//! - `reference/vscode/src/vs/platform/markers/common/markers.ts` (`MarkerSeverity`, `IMarkerData`)
//!
//! Provides:
//! - LSP JSON-RPC 2.0 `Content-Length: <N>\r\n\r\n<JSON>` message framing (`encode_lsp_message`, `decode_lsp_messages`)
//! - Workspace & Document Symbol Indexing (`WorkspaceSymbol`, `extract_document_symbols`) for Outline & `@` Quick Open
//! - Autocomplete / Suggest Provider (`CompletionItem`, `compute_completions`) scored with `sabicode_core::score_fuzzy`
//! - Go-to-Definition (`F12`, `find_definition`) & Hover Documentation (`HoverInfo`, `compute_hover`)
//! - Diagnostics & Problems Engine (`DiagnosticMarker`, `DiagnosticSeverity`, `analyze_file_diagnostics`, `analyze_workspace_diagnostics`)

#![recursion_limit = "256"]

pub mod client;
pub mod features;

use sabicode_core::score_fuzzy;
use sabicode_search::WorkspaceFileEntry;
use sabicode_theme::{Rgba, codicons};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// Port of `CompletionItemKind` & `SymbolKind` from `reference/vscode/src/vs/editor/common/languages.ts` (lines 353–450)
/// and `symbolIcons.ts` (`reference/vscode/src/vs/editor/contrib/symbolIcons/browser/symbolIcons.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Enum,
    Interface,
    Field,
    #[default]
    Variable,
    Constant,
    Module,
    Keyword,
    Snippet,
}

impl SymbolKind {
    /// Port of `CompletionItemKinds.toIcon` in `reference/vscode/src/vs/editor/common/languages.ts` (lines 390–431).
    pub const fn codicon(self) -> &'static str {
        match self {
            Self::Function | Self::Method => codicons::SYMBOL_FUNCTION,
            Self::Struct => codicons::SYMBOL_STRUCT,
            Self::Enum => codicons::SYMBOL_ENUM,
            Self::Interface => codicons::SYMBOL_INTERFACE,
            Self::Field => codicons::SYMBOL_FIELD,
            Self::Variable => codicons::SYMBOL_VARIABLE,
            Self::Constant => codicons::SYMBOL_CONSTANT,
            Self::Module => codicons::SYMBOL_MODULE,
            Self::Keyword => codicons::SYMBOL_KEYWORD,
            Self::Snippet => codicons::SYMBOL_SNIPPET,
        }
    }

    /// Port of Dark Modern `symbolIcon.*Foreground` colors from `reference/vscode/src/vs/editor/contrib/symbolIcons/browser/symbolIcons.ts`.
    pub const fn icon_color(self) -> Rgba {
        match self {
            // symbolIcon.functionForeground / methodForeground (#B180D7)
            Self::Function | Self::Method => Rgba::new(0xB1, 0x80, 0xD7, 0xFF),
            // symbolIcon.classForeground / enumeratorForeground (#EE9D28)
            Self::Struct | Self::Enum => Rgba::new(0xEE, 0x9D, 0x28, 0xFF),
            // symbolIcon.interfaceForeground / fieldForeground / variableForeground (#75BEFF)
            Self::Interface | Self::Field | Self::Variable => Rgba::new(0x75, 0xBE, 0xFF, 0xFF),
            // foreground (#CCCCCC)
            Self::Constant | Self::Module | Self::Keyword | Self::Snippet => {
                Rgba::new(0xCC, 0xCC, 0xCC, 0xFF)
            }
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Function => "fn",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Interface => "trait",
            Self::Field => "field",
            Self::Variable => "let",
            Self::Constant => "const",
            Self::Module => "mod",
            Self::Keyword => "keyword",
            Self::Snippet => "snippet",
        }
    }
}

/// Port of `MarkerSeverity` from `reference/vscode/src/vs/platform/markers/common/markers.ts` (lines 62–67).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Hint = 1,
    Info = 2,
    Warning = 4,
    Error = 8,
}

impl DiagnosticSeverity {
    pub const fn codicon(self) -> &'static str {
        match self {
            Self::Error => codicons::ERROR,
            Self::Warning => codicons::WARNING,
            Self::Info | Self::Hint => codicons::INFO,
        }
    }

    pub const fn color(self) -> Rgba {
        match self {
            // problemsErrorIcon.foreground (#F14C4C)
            Self::Error => Rgba::new(0xF1, 0x4C, 0x4C, 0xFF),
            // problemsWarningIcon.foreground (#CCA700)
            Self::Warning => Rgba::new(0xCC, 0xA7, 0x00, 0xFF),
            // problemsInfoIcon.foreground (#3794FF)
            Self::Info | Self::Hint => Rgba::new(0x37, 0x94, 0xFF, 0xFF),
        }
    }
}

/// Port of `IMarkerData` from `reference/vscode/src/vs/platform/markers/common/markers.ts` (lines 115–130).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticMarker {
    pub file_path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub source: String,
    pub code: Option<String>,
    /// 0-based line number.
    pub line: usize,
    /// 0-based column number (UTF-16).
    pub column: usize,
    /// End of the range (for squiggles).
    pub end_line: usize,
    pub end_column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub signature: String,
    pub doc_comment: String,
    pub file_path: PathBuf,
    pub relative_path: String,
    pub file_name: String,
    /// 0-based line index of the definition.
    pub line: usize,
    /// 0-based column index of the symbol identifier.
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CompletionItem {
    pub label: String,
    pub kind: SymbolKind,
    pub detail: String,
    pub documentation: String,
    /// Plain text to insert (snippets already expanded).
    pub insert_text: String,
    pub score: i32,
    /// LSP `filterText` / `sortText`.
    pub filter_text: Option<String>,
    pub sort_text: Option<String>,
    /// Exact range to replace (LSP `textEdit`); `None` = replace the word prefix at the cursor.
    pub text_edit: Option<client::LspTextEdit>,
    /// Extra edits applied on accept (e.g. auto-imports).
    pub additional_edits: Vec<client::LspTextEdit>,
    /// Caret position within `insert_text` after accepting (first snippet tab stop).
    pub caret_offset: Option<usize>,
    /// Raw LSP/VS Code snippet template (e.g. `foo(${1:arg}, ${2:val})$0`) for interactive tabstop navigation.
    pub snippet_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverInfo {
    pub symbol_name: String,
    pub kind: SymbolKind,
    pub signature: String,
    pub doc_comment: String,
    pub defined_in: String,
    pub target_path: Option<PathBuf>,
    pub target_line: usize,
    pub target_col: usize,
}

/// Encodes a JSON-RPC 2.0 message with standard LSP `Content-Length: <N>\r\n\r\n` framing.
pub fn encode_lsp_message(payload: &Value) -> Vec<u8> {
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut bytes = Vec::with_capacity(header.len() + body.len());
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Decodes all complete `Content-Length` framed JSON-RPC messages from `buffer`, draining consumed bytes.
pub fn decode_lsp_messages(buffer: &mut Vec<u8>) -> Vec<Value> {
    let mut messages = Vec::new();
    loop {
        let Some(header_end) = find_subslice(buffer, b"\r\n\r\n") else {
            break;
        };
        let header_str = String::from_utf8_lossy(&buffer[..header_end]);
        let mut content_len = None;
        for line in header_str.lines() {
            if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                if let Ok(n) = rest.trim().parse::<usize>() {
                    content_len = Some(n);
                }
            }
        }
        let Some(body_len) = content_len else {
            buffer.drain(..header_end + 4);
            continue;
        };
        let total_frame_len = header_end + 4 + body_len;
        if buffer.len() < total_frame_len {
            break;
        }
        let body_bytes = &buffer[header_end + 4..total_frame_len];
        if let Ok(val) = serde_json::from_slice::<Value>(body_bytes) {
            messages.push(val);
        }
        buffer.drain(..total_frame_len);
    }
    messages
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Builds an LSP `initialize` JSON-RPC 2.0 request packet.
pub fn build_lsp_initialize_request(request_id: u64, root_uri: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "rootUri": root_uri,
            "capabilities": {
                "textDocument": {
                    "completion": { "completionItem": { "snippetSupport": true } },
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "definition": { "linkSupport": true },
                    "publishDiagnostics": { "relatedInformation": true }
                }
            }
        }
    })
}

/// Extracts top-level and impl symbols (`fn`, `struct`, `enum`, `trait`, `const`, `mod`, `class`, `interface`, `function`)
/// from a source file for Document Outline (`OUTLINE`), `@` Quick Open, Go-to-Definition (`F12`), and Hover.
pub fn extract_document_symbols(
    file_path: &Path,
    relative_path: &str,
    text: &str,
) -> Vec<WorkspaceSymbol> {
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let mut symbols = Vec::new();
    let mut pending_docs: Vec<String> = Vec::new();

    for (line_idx, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim();
        if let Some(doc) = trimmed
            .strip_prefix("///")
            .or_else(|| trimmed.strip_prefix("//!"))
        {
            pending_docs.push(doc.trim().to_string());
            continue;
        }
        if trimmed.starts_with("#[") || trimmed.starts_with("//") {
            continue;
        }

        if let Some((kind, name, col)) = parse_symbol_declaration(raw_line, trimmed) {
            let signature = trimmed
                .trim_end_matches('{')
                .trim_end_matches(';')
                .trim()
                .to_string();
            let doc_comment = if pending_docs.is_empty() {
                format!("Defined in `{relative_path}` at line {}", line_idx + 1)
            } else {
                pending_docs.join("\n")
            };
            pending_docs.clear();

            symbols.push(WorkspaceSymbol {
                name,
                kind,
                signature,
                doc_comment,
                file_path: file_path.to_path_buf(),
                relative_path: relative_path.to_string(),
                file_name: file_name.clone(),
                line: line_idx,
                column: col,
            });
        } else if !trimmed.is_empty() {
            pending_docs.clear();
        }
    }

    symbols
}

fn parse_symbol_declaration(raw_line: &str, trimmed: &str) -> Option<(SymbolKind, String, usize)> {
    // Strip Rust / TS visibility prefixes
    let rest = trimmed
        .strip_prefix("pub(crate) ")
        .or_else(|| trimmed.strip_prefix("pub(super) "))
        .or_else(|| trimmed.strip_prefix("pub "))
        .or_else(|| trimmed.strip_prefix("export default "))
        .or_else(|| trimmed.strip_prefix("export "))
        .unwrap_or(trimmed);

    let rest = rest
        .strip_prefix("async ")
        .or_else(|| rest.strip_prefix("const fn "))
        .map(|r| {
            if rest.starts_with("const fn ") {
                format!("fn {r}")
            } else {
                r.to_string()
            }
        })
        .unwrap_or_else(|| rest.to_string());

    let (kind, after_kw) = if let Some(r) = rest.strip_prefix("fn ") {
        let is_method = raw_line.starts_with("    ") || raw_line.starts_with('\t');
        (
            if is_method {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            },
            r,
        )
    } else if let Some(r) = rest.strip_prefix("function ") {
        (SymbolKind::Function, r)
    } else if let Some(r) = rest.strip_prefix("struct ") {
        (SymbolKind::Struct, r)
    } else if let Some(r) = rest.strip_prefix("class ") {
        (SymbolKind::Struct, r)
    } else if let Some(r) = rest.strip_prefix("enum ") {
        (SymbolKind::Enum, r)
    } else if let Some(r) = rest.strip_prefix("trait ") {
        (SymbolKind::Interface, r)
    } else if let Some(r) = rest.strip_prefix("interface ") {
        (SymbolKind::Interface, r)
    } else if let Some(r) = rest.strip_prefix("const ") {
        (SymbolKind::Constant, r)
    } else if let Some(r) = rest.strip_prefix("static ") {
        (SymbolKind::Constant, r)
    } else if let Some(r) = rest.strip_prefix("mod ") {
        (SymbolKind::Module, r)
    } else {
        return None;
    };

    let ident: String = after_kw
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if ident.len() < 2 {
        return None;
    }

    let col = raw_line.find(&ident).unwrap_or(0);
    Some((kind, ident, col))
}

const RUST_KEYWORDS: &[(&str, &str)] = &[
    ("fn", "fn name() { ... }"),
    ("pub", "pub visibility modifier"),
    ("struct", "struct Name { ... }"),
    ("enum", "enum Name { ... }"),
    ("impl", "impl Type { ... }"),
    ("trait", "trait Name { ... }"),
    ("match", "match expr { ... }"),
    ("let", "let binding = expr;"),
    ("mut", "mutable binding"),
    ("const", "const NAME: Type = val;"),
    ("use", "use crate::module;"),
    ("mod", "mod module_name;"),
    ("return", "return expr;"),
    ("Some", "Option::Some(v)"),
    ("None", "Option::None"),
    ("Ok", "Result::Ok(v)"),
    ("Err", "Result::Err(e)"),
    ("String", "std::string::String"),
    ("Vec", "std::vec::Vec<T>"),
    ("PathBuf", "std::path::PathBuf"),
    ("Path", "std::path::Path"),
    ("Option", "std::option::Option<T>"),
    ("Result", "std::result::Result<T, E>"),
];

pub struct LspIntelligenceEngine {
    pub workspace_symbols: Vec<WorkspaceSymbol>,
    pub diagnostics: Vec<DiagnosticMarker>,
}

impl LspIntelligenceEngine {
    pub fn new(workspace_root: &Path, indexed_files: &[WorkspaceFileEntry]) -> Self {
        let mut engine = Self {
            workspace_symbols: Vec::new(),
            diagnostics: Vec::new(),
        };
        engine.reindex_workspace(workspace_root, indexed_files);
        engine
    }

    pub fn reindex_workspace(&mut self, _workspace_root: &Path, indexed_files: &[WorkspaceFileEntry]) {
        let mut all_symbols = Vec::new();

        for entry in indexed_files {
            let Ok(text) = fs::read_to_string(&entry.path) else {
                continue;
            };
            let syms = extract_document_symbols(&entry.path, &entry.relative_path, &text);
            all_symbols.extend(syms);
        }

        self.workspace_symbols = all_symbols;
    }

    pub fn error_and_warning_counts(&self) -> (usize, usize) {
        let mut errors = 0;
        let mut warnings = 0;
        for d in &self.diagnostics {
            match d.severity {
                DiagnosticSeverity::Error => errors += 1,
                DiagnosticSeverity::Warning => warnings += 1,
                _ => {}
            }
        }
        (errors, warnings)
    }

    /// Computes ranked autocomplete items (`CompletionItem`) for `prefix` at the active cursor.
    pub fn compute_completions(
        &self,
        prefix: &str,
        current_file_text: &str,
        limit: usize,
    ) -> Vec<CompletionItem> {
        let q = prefix.trim();
        let mut items: Vec<CompletionItem> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        // 1. Workspace symbols (functions, methods, structs, enums, traits, constants)
        for sym in &self.workspace_symbols {
            if !seen.insert(sym.name.clone()) {
                continue;
            }
            let sc = if q.is_empty() {
                10
            } else {
                score_fuzzy(&sym.name, q, true).score
            };
            if sc > 0 {
                let prefix_boost = if !q.is_empty()
                    && sym
                        .name
                        .to_ascii_lowercase()
                        .starts_with(&q.to_ascii_lowercase())
                {
                    200
                } else {
                    0
                };
                items.push(CompletionItem {
                    label: sym.name.clone(),
                    kind: sym.kind,
                    detail: sym.signature.clone(),
                    documentation: sym.doc_comment.clone(),
                    insert_text: sym.name.clone(),
                    score: sc + prefix_boost,
                    ..Default::default()
                });
            }
        }

        // 2. Local identifiers in `current_file_text`
        for token in current_file_text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|t| {
                t.len() >= 3 && *t != q && !t.starts_with(|c: char| c.is_ascii_digit())
            })
        {
            if !seen.insert(token.to_string()) {
                continue;
            }
            let sc = if q.is_empty() {
                5
            } else {
                score_fuzzy(token, q, true).score
            };
            if sc > 0 {
                let prefix_boost = if !q.is_empty()
                    && token
                        .to_ascii_lowercase()
                        .starts_with(&q.to_ascii_lowercase())
                {
                    150
                } else {
                    0
                };
                items.push(CompletionItem {
                    label: token.to_string(),
                    kind: SymbolKind::Variable,
                    detail: "local identifier".to_string(),
                    documentation: String::new(),
                    insert_text: token.to_string(),
                    score: sc + prefix_boost,
                    ..Default::default()
                });
            }
        }

        // 3. Built-in Rust keywords & standard types
        for &(kw, detail) in RUST_KEYWORDS {
            if !seen.insert(kw.to_string()) {
                continue;
            }
            let sc = if q.is_empty() {
                2
            } else {
                score_fuzzy(kw, q, true).score
            };
            if sc > 0 {
                items.push(CompletionItem {
                    label: kw.to_string(),
                    kind: SymbolKind::Keyword,
                    detail: detail.to_string(),
                    documentation: String::new(),
                    insert_text: kw.to_string(),
                    score: sc,
                    ..Default::default()
                });
            }
        }

        items.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.label.len().cmp(&b.label.len()))
                .then_with(|| a.label.cmp(&b.label))
        });
        items.truncate(limit);
        items
    }

    /// Resolves `F12` Go-to-Definition for `symbol_name`.
    pub fn find_definition(&self, symbol_name: &str) -> Option<&WorkspaceSymbol> {
        let target = symbol_name.trim();
        if target.is_empty() {
            return None;
        }
        self.workspace_symbols
            .iter()
            .find(|s| s.name == target)
            .or_else(|| {
                self.workspace_symbols
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(target))
            })
    }

    /// Computes Hover Documentation (`HoverInfo`) for `symbol_name` under the cursor.
    pub fn compute_hover(&self, symbol_name: &str) -> Option<HoverInfo> {
        let target = symbol_name.trim();
        if target.is_empty() {
            return None;
        }
        if let Some(sym) = self.find_definition(target) {
            return Some(HoverInfo {
                symbol_name: sym.name.clone(),
                kind: sym.kind,
                signature: sym.signature.clone(),
                doc_comment: sym.doc_comment.clone(),
                defined_in: format!("{}:{}", sym.relative_path, sym.line + 1),
                target_path: Some(sym.file_path.clone()),
                target_line: sym.line,
                target_col: sym.column,
            });
        }
        for &(kw, detail) in RUST_KEYWORDS {
            if kw == target {
                return Some(HoverInfo {
                    symbol_name: kw.to_string(),
                    kind: SymbolKind::Keyword,
                    signature: detail.to_string(),
                    doc_comment: "Rust language keyword / standard library primitive.".to_string(),
                    defined_in: "Rust Core / Std".to_string(),
                    target_path: None,
                    target_line: 0,
                    target_col: 0,
                });
            }
        }
        None
    }
}

/// Finds `TODO:` / `FIXME:` markers in a file (informational; not reported as Problems — real
/// diagnostics come from language servers via [`client::LspManager`]).
pub fn analyze_file_diagnostics(
    file_path: &Path,
    relative_path: &str,
    text: &str,
) -> Vec<DiagnosticMarker> {
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Untitled")
        .to_string();
    let mut markers = Vec::new();

    for (line_idx, line) in text.lines().enumerate() {
        if let Some(col) = line.find("TODO:").or_else(|| line.find("FIXME:")) {
            let msg = line[col..].trim().to_string();
            markers.push(DiagnosticMarker {
                file_path: file_path.to_path_buf(),
                relative_path: relative_path.to_string(),
                file_name: file_name.clone(),
                severity: DiagnosticSeverity::Info,
                message: msg,
                source: "sabicode-lsp".to_string(),
                code: Some("todo".to_string()),
                line: line_idx,
                column: col,
                end_line: line_idx,
                end_column: line.len(),
            });
        }
    }

    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lsp_jsonrpc_content_length_framing() {
        let req = build_lsp_initialize_request(1, "file:///workspace");
        let mut wire = encode_lsp_message(&req);
        let decoded = decode_lsp_messages(&mut wire);
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0]["method"], "initialize");
        assert_eq!(decoded[0]["id"], 1);
        assert!(wire.is_empty());
    }

    #[test]
    fn test_extract_symbols_completions_definition_and_hover() {
        let sample = "/// Core workbench view.\npub struct SabiWorkbench {\n    pub active_tab_idx: usize,\n}\n\nimpl SabiWorkbench {\n    /// Opens a file in the active editor group.\n    pub fn open_or_focus_file(&mut self) {}\n}\n";
        let path = Path::new("crates/sabicode-ui/src/lib.rs");
        let syms = extract_document_symbols(path, "crates/sabicode-ui/src/lib.rs", sample);
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].name, "SabiWorkbench");
        assert_eq!(syms[0].kind, SymbolKind::Struct);
        assert_eq!(syms[0].doc_comment, "Core workbench view.");
        assert_eq!(syms[1].name, "open_or_focus_file");
        assert_eq!(syms[1].kind, SymbolKind::Method);

        let engine = LspIntelligenceEngine {
            workspace_symbols: syms,
            diagnostics: Vec::new(),
        };
        let completions = engine.compute_completions("open_or", sample, 5);
        assert!(!completions.is_empty());
        assert_eq!(completions[0].label, "open_or_focus_file");

        let def = engine.find_definition("SabiWorkbench").unwrap();
        assert_eq!(def.line, 1);

        let hover = engine.compute_hover("open_or_focus_file").unwrap();
        assert!(hover.doc_comment.contains("Opens a file"));
    }
}
