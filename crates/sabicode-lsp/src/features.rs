//! Language feature results in LSP shape, shared by language servers and extension providers (the
//! extension host serializes `vscode.*` results to the same JSON), ported from
//! `reference/vscode/src/vs/editor/common/languages.ts` and the editor contributions that consume them:
//! - `parameterHints/browser/parameterHintsWidget.ts` (`getParameterLabelOffsets`)
//! - `codeAction/browser/codeActionMenu.ts` (`codeActionGroups`, menu ordering)
//! - `gotoSymbol/browser/*` (locations), `wordHighlighter/browser/*` (document highlights)
//! - `inlayHints/browser/inlayHintsController.ts`, `codelens/browser/codelensController.ts`

use crate::client::{LspTextEdit, markup_to_text, parse_range, parse_workspace_edit, uri_to_path};
use crate::{SymbolKind, WorkspaceSymbol};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub type LspRange = ((usize, usize), (usize, usize));

/// A command attached to a code action / code lens (`languages.Command`).
#[derive(Debug, Clone, PartialEq)]
pub struct CommandRef {
    pub title: String,
    pub command: String,
    pub arguments: Value,
}

fn parse_command(v: &Value) -> Option<CommandRef> {
    Some(CommandRef {
        title: v.get("title").and_then(Value::as_str).unwrap_or("").to_string(),
        command: v.get("command")?.as_str()?.to_string(),
        arguments: v.get("arguments").cloned().unwrap_or(Value::Null),
    })
}

// ---------------------------------------------------------------------------------------------
// Signature help
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ParameterInfo {
    /// Char offsets of the parameter inside the signature label.
    pub label: (usize, usize),
    pub documentation: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignatureInfo {
    pub label: String,
    pub documentation: String,
    pub parameters: Vec<ParameterInfo>,
    pub active_parameter: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SignatureHelp {
    pub signatures: Vec<SignatureInfo>,
    pub active_signature: usize,
    pub active_parameter: usize,
}

impl SignatureHelp {
    /// Active parameter of signature `idx` (`signature.activeParameter ?? hints.activeParameter`).
    pub fn active_parameter_of(&self, idx: usize) -> usize {
        self.signatures.get(idx).and_then(|s| s.active_parameter).unwrap_or(self.active_parameter)
    }
}

/// `getParameterLabelOffsets`: `[start, end]` offsets as given, or the first whole-word match of a
/// string label (`(\W|^)label(?=\W|$)`).
fn parameter_offsets(sig_label: &str, label: &Value) -> (usize, usize) {
    if let Some(a) = label.as_array() {
        // LSP offsets are UTF-16; convert to chars.
        let to_char = |u: usize| {
            let mut units = 0;
            for (i, c) in sig_label.chars().enumerate() {
                if units >= u {
                    return i;
                }
                units += c.len_utf16();
            }
            sig_label.chars().count()
        };
        let n = |i: usize| a.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
        return (to_char(n(0)), to_char(n(1)));
    }
    let Some(p) = label.as_str().filter(|p| !p.is_empty()) else { return (0, 0) };
    let chars: Vec<char> = sig_label.chars().collect();
    let pc: Vec<char> = p.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    for start in 0..chars.len().saturating_sub(pc.len() - 1) {
        if chars[start..].starts_with(&pc)
            && (start == 0 || !word(chars[start - 1]))
            && chars.get(start + pc.len()).is_none_or(|c| !word(*c))
        {
            return (start, start + pc.len());
        }
    }
    (0, 0)
}

pub fn parse_signature_help(v: &Value) -> Option<SignatureHelp> {
    let sigs = v.get("signatures")?.as_array()?;
    if sigs.is_empty() {
        return None;
    }
    let signatures = sigs
        .iter()
        .filter_map(|s| {
            let label = s.get("label")?.as_str()?.to_string();
            let parameters = s
                .get("parameters")
                .and_then(Value::as_array)
                .map(|ps| {
                    ps.iter()
                        .map(|p| ParameterInfo {
                            label: parameter_offsets(&label, p.get("label").unwrap_or(&Value::Null)),
                            documentation: p.get("documentation").map(markup_to_text).unwrap_or_default(),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(SignatureInfo {
                documentation: s.get("documentation").map(markup_to_text).unwrap_or_default(),
                active_parameter: s.get("activeParameter").and_then(Value::as_u64).map(|n| n as usize),
                parameters,
                label,
            })
        })
        .collect::<Vec<_>>();
    let n = signatures.len();
    Some(SignatureHelp {
        signatures,
        active_signature: (v.get("activeSignature").and_then(Value::as_u64).unwrap_or(0) as usize).min(n.saturating_sub(1)),
        active_parameter: v.get("activeParameter").and_then(Value::as_u64).unwrap_or(0) as usize,
    })
}

// ---------------------------------------------------------------------------------------------
// Code actions
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct CodeAction {
    pub title: String,
    pub kind: String,
    pub is_preferred: bool,
    /// `disabled.reason`: shown greyed out, cannot be applied.
    pub disabled: Option<String>,
    pub edit: Vec<(PathBuf, Vec<LspTextEdit>)>,
    pub command: Option<CommandRef>,
}

/// `CodeAction[] | Command[]` (both may be mixed).
pub fn parse_code_actions(v: &Value) -> Vec<CodeAction> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let title = a.get("title")?.as_str()?.to_string();
            // A bare `Command` has a string `command` member.
            if a.get("command").is_some_and(Value::is_string) {
                return Some(CodeAction {
                    title,
                    kind: String::new(),
                    is_preferred: false,
                    disabled: None,
                    edit: Vec::new(),
                    command: parse_command(a),
                });
            }
            Some(CodeAction {
                title,
                kind: a.get("kind").and_then(Value::as_str).unwrap_or("").to_string(),
                is_preferred: a.get("isPreferred").and_then(Value::as_bool).unwrap_or(false),
                disabled: a.get("disabled").and_then(|d| d.get("reason")).and_then(Value::as_str).map(str::to_string),
                edit: a.get("edit").map(parse_workspace_edit).unwrap_or_default(),
                command: a.get("command").and_then(parse_command),
            })
        })
        .collect()
}

/// `HierarchicalKind.contains`: `quickfix` contains `quickfix` and `quickfix.foo`.
fn kind_contains(parent: &str, kind: &str) -> bool {
    kind == parent || kind.starts_with(&format!("{parent}."))
}

/// Menu groups of `codeActionMenu.ts` (`codeActionGroups`, then "More Actions..."): `(title, codicon name)`.
pub const CODE_ACTION_GROUPS: &[(&str, &str, &str)] = &[
    ("quickfix", "Quick Fix", "lightbulb"),
    ("refactor.extract", "Extract", "wrench"),
    ("refactor.inline", "Inline", "wrench"),
    ("refactor.rewrite", "Rewrite", "wrench"),
    ("refactor.move", "Move", "wrench"),
    ("surround", "Surround With", "surround-with"),
    ("source", "Source Action", "symbol-file"),
];

/// Index into [`CODE_ACTION_GROUPS`], or `CODE_ACTION_GROUPS.len()` for "More Actions...".
pub fn code_action_group(kind: &str) -> usize {
    CODE_ACTION_GROUPS.iter().position(|(k, _, _)| kind_contains(k, kind)).unwrap_or(CODE_ACTION_GROUPS.len())
}

/// Orders actions like the menu: grouped by [`CODE_ACTION_GROUPS`], preferred first within a group.
pub fn sort_code_actions(actions: &mut [CodeAction]) {
    actions.sort_by_key(|a| (code_action_group(&a.kind), !a.is_preferred, a.disabled.is_some()));
}

// ---------------------------------------------------------------------------------------------
// Locations, highlights, symbols
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub path: PathBuf,
    pub range: LspRange,
}

fn location_path(v: &Value, key: &str) -> Option<PathBuf> {
    v.get(key).and_then(Value::as_str).and_then(uri_to_path).or_else(|| v.get("fsPath").and_then(Value::as_str).map(PathBuf::from))
}

/// `Location | Location[] | LocationLink[]`.
pub fn parse_locations_full(v: &Value) -> Vec<Location> {
    let one = |l: &Value| -> Option<Location> {
        let path = location_path(l, "uri").or_else(|| location_path(l, "targetUri"))?;
        let range = l.get("range").or_else(|| l.get("targetSelectionRange")).or_else(|| l.get("targetRange")).and_then(parse_range)?;
        Some(Location { path, range })
    };
    match v {
        Value::Array(a) => a.iter().filter_map(one).collect(),
        Value::Object(_) => one(v).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// `DocumentHighlight[]`: `(range, is_write)` (`DocumentHighlightKind.Write` = 3).
pub fn parse_document_highlights(v: &Value) -> Vec<(LspRange, bool)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| Some((parse_range(h.get("range")?)?, h.get("kind").and_then(Value::as_u64) == Some(3))))
        .collect()
}

/// LSP `SymbolKind` (1-based) to our symbol kinds.
fn symbol_kind(k: u64) -> SymbolKind {
    match k {
        2..=4 => SymbolKind::Module,
        5 | 23 => SymbolKind::Struct,
        6 | 9 => SymbolKind::Method,
        7 | 8 => SymbolKind::Field,
        10 | 22 => SymbolKind::Enum,
        11 => SymbolKind::Interface,
        12 => SymbolKind::Function,
        14 => SymbolKind::Constant,
        _ => SymbolKind::Variable,
    }
}

/// `DocumentSymbol[]` (flattened depth-first, `detail` as signature) or `SymbolInformation[]`.
pub fn parse_document_symbols(v: &Value, path: &Path, workspace_root: &Path) -> Vec<WorkspaceSymbol> {
    let rel = path.strip_prefix(workspace_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = Vec::new();
    fn walk(items: &[Value], container: &str, path: &Path, rel: &str, file_name: &str, out: &mut Vec<WorkspaceSymbol>) {
        for s in items {
            let Some(name) = s.get("name").and_then(Value::as_str) else { continue };
            let range = s
                .get("selectionRange")
                .or_else(|| s.get("range"))
                .or_else(|| s.get("location").and_then(|l| l.get("range")))
                .and_then(parse_range)
                .unwrap_or(((0, 0), (0, 0)));
            let detail = s.get("detail").and_then(Value::as_str).unwrap_or("");
            out.push(WorkspaceSymbol {
                name: name.to_string(),
                kind: symbol_kind(s.get("kind").and_then(Value::as_u64).unwrap_or(13)),
                signature: if detail.is_empty() { container.to_string() } else { detail.to_string() },
                doc_comment: String::new(),
                file_path: path.to_path_buf(),
                relative_path: rel.to_string(),
                file_name: file_name.to_string(),
                line: range.0.0,
                column: range.0.1,
            });
            if let Some(children) = s.get("children").and_then(Value::as_array) {
                walk(children, name, path, rel, file_name, out);
            }
        }
    }
    if let Some(a) = v.as_array() {
        walk(a, "", path, &rel, &file_name, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Inlay hints, code lens
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct InlayHint {
    pub position: (usize, usize),
    pub label: String,
    pub padding_left: bool,
    pub padding_right: bool,
}

impl InlayHint {
    /// Text drawn in the editor, padding included.
    pub fn display(&self) -> String {
        format!("{}{}{}", if self.padding_left { " " } else { "" }, self.label, if self.padding_right { " " } else { "" })
    }
}

pub fn parse_inlay_hints(v: &Value) -> Vec<InlayHint> {
    let mut hints: Vec<InlayHint> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|h| {
            let p = h.get("position")?;
            let label = match h.get("label")? {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts.iter().filter_map(|p| p.get("value").and_then(Value::as_str)).collect(),
                _ => return None,
            };
            Some(InlayHint {
                position: (p.get("line")?.as_u64()? as usize, p.get("character")?.as_u64()? as usize),
                label: label.replace(['\n', '\r'], " "),
                padding_left: h.get("paddingLeft").and_then(Value::as_bool).unwrap_or(false),
                padding_right: h.get("paddingRight").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    hints.sort_by_key(|h| h.position);
    hints
}

#[derive(Debug, Clone, PartialEq)]
pub struct CodeLens {
    pub range: LspRange,
    pub command: Option<CommandRef>,
    /// Kept for `codeLens/resolve`.
    pub raw: Value,
}

pub fn parse_code_lenses(v: &Value) -> Vec<CodeLens> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| Some(CodeLens { range: parse_range(l.get("range")?)?, command: l.get("command").and_then(parse_command), raw: l.clone() }))
        .collect()
}

pub fn parse_code_lens(v: &Value) -> Option<CodeLens> {
    parse_code_lenses(&Value::Array(vec![v.clone()])).into_iter().next()
}

// ---------------------------------------------------------------------------------------------
// Semantic tokens, folding, selection ranges, linked editing, inline completions, hierarchies
// ---------------------------------------------------------------------------------------------

/// `SemanticTokensLegend`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SemanticLegend {
    pub types: Vec<String>,
    pub modifiers: Vec<String>,
}

pub fn parse_legend(v: &Value) -> SemanticLegend {
    let list = |k: &str| v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    SemanticLegend { types: list("tokenTypes"), modifiers: list("tokenModifiers") }
}

/// One decoded semantic token (absolute position, UTF-16 columns).
#[derive(Debug, Clone, PartialEq)]
pub struct SemanticToken {
    pub line: usize,
    pub start: usize,
    pub length: usize,
    pub ty: String,
    pub modifiers: Vec<String>,
}

/// Decodes `SemanticTokens.data` (5 integers per token, line / start relative to the previous token).
pub fn decode_semantic_tokens(result: &Value, legend: &SemanticLegend) -> Vec<SemanticToken> {
    let Some(data) = result.get("data").and_then(Value::as_array) else { return Vec::new() };
    let n: Vec<u64> = data.iter().map(|x| x.as_u64().unwrap_or(0)).collect();
    let mut out = Vec::with_capacity(n.len() / 5);
    let (mut line, mut start) = (0usize, 0usize);
    for t in n.chunks_exact(5) {
        let (dl, ds, len, ty, mods) = (t[0] as usize, t[1] as usize, t[2] as usize, t[3] as usize, t[4]);
        if dl > 0 {
            line += dl;
            start = ds;
        } else {
            start += ds;
        }
        let Some(ty) = legend.types.get(ty) else { continue };
        let modifiers = legend.modifiers.iter().enumerate().filter(|(i, _)| *i < 64 && mods & (1 << i) != 0).map(|(_, m)| m.clone()).collect();
        out.push(SemanticToken { line, start, length: len, ty: ty.clone(), modifiers });
    }
    out
}

/// `FoldingRange[]`: `(start line, end line)`.
pub fn parse_folding_ranges(v: &Value) -> Vec<(usize, usize)> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r.get("startLine")?.as_u64()? as usize, r.get("endLine")?.as_u64()? as usize)))
        .filter(|(s, e)| e > s)
        .collect()
}

/// `SelectionRange[]` for one position: the chain from the innermost range outwards.
pub fn parse_selection_ranges(v: &Value) -> Vec<LspRange> {
    let mut out = Vec::new();
    let mut cur = v.as_array().and_then(|a| a.first()).cloned();
    while let Some(r) = cur {
        if let Some(range) = r.get("range").and_then(parse_range)
            && out.last() != Some(&range)
        {
            out.push(range);
        }
        cur = r.get("parent").filter(|p| !p.is_null()).cloned();
    }
    out
}

/// `LinkedEditingRanges.ranges`.
pub fn parse_linked_editing(v: &Value) -> Vec<LspRange> {
    v.get("ranges").and_then(Value::as_array).into_iter().flatten().filter_map(parse_range).collect()
}

/// An inline completion (ghost text) item.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineCompletion {
    pub text: String,
    pub range: Option<LspRange>,
    pub command: Option<CommandRef>,
}

/// `InlineCompletionList | InlineCompletionItem[]` (`insertText` string or snippet).
pub fn parse_inline_completions(v: &Value) -> Vec<InlineCompletion> {
    let items = v.get("items").unwrap_or(v);
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let it = i.get("insertText")?;
            let text = match it {
                Value::String(s) => s.clone(),
                Value::Object(o) => crate::client::snippet_to_text(o.get("value")?.as_str()?).0,
                _ => return None,
            };
            Some(InlineCompletion { text, range: i.get("range").and_then(parse_range), command: i.get("command").and_then(parse_command) })
        })
        .collect()
}

/// A call / type hierarchy item (`CallHierarchyItem` / `TypeHierarchyItem`); `raw` is sent back for
/// the incoming / outgoing / super / sub requests.
#[derive(Debug, Clone, PartialEq)]
pub struct HierarchyItem {
    pub name: String,
    pub detail: String,
    pub kind: SymbolKind,
    pub path: PathBuf,
    pub selection_range: LspRange,
    pub raw: Value,
}

fn hierarchy_item(v: &Value) -> Option<HierarchyItem> {
    Some(HierarchyItem {
        name: v.get("name")?.as_str()?.to_string(),
        detail: v.get("detail").and_then(Value::as_str).unwrap_or("").to_string(),
        kind: symbol_kind(v.get("kind").and_then(Value::as_u64).unwrap_or(13)),
        path: location_path(v, "uri")?,
        selection_range: v.get("selectionRange").or_else(|| v.get("range")).and_then(parse_range)?,
        raw: v.clone(),
    })
}

/// `CallHierarchyItem[]` / `TypeHierarchyItem[]`, or incoming (`from`) / outgoing (`to`) calls.
pub fn parse_hierarchy_items(v: &Value) -> Vec<HierarchyItem> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| hierarchy_item(e.get("from").or_else(|| e.get("to")).unwrap_or(e)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_signature_help_offsets_and_active_parameter() {
        let v = json!({
            "signatures": [{
                "label": "fn add(a: i32, b: i32) -> i32",
                "parameters": [{ "label": "a: i32" }, { "label": [15, 21] }],
                "documentation": { "kind": "markdown", "value": "Adds." }
            }],
            "activeSignature": 0,
            "activeParameter": 1
        });
        let h = parse_signature_help(&v).unwrap();
        let s = &h.signatures[0];
        let label: Vec<char> = s.label.chars().collect();
        let (a0, a1) = s.parameters[0].label;
        assert_eq!(label[a0..a1].iter().collect::<String>(), "a: i32");
        let (b0, b1) = s.parameters[1].label;
        assert_eq!(label[b0..b1].iter().collect::<String>(), "b: i32");
        assert_eq!(h.active_parameter_of(0), 1);
        assert_eq!(s.documentation, "Adds.");
        // Whole-word match: `a` must not match inside `add`.
        assert_eq!(parameter_offsets("fn add(a)", &json!("a")), (7, 8));
    }

    #[test]
    fn test_code_actions_mixed_and_grouped() {
        let v = json!([
            { "title": "Extract into function", "kind": "refactor.extract.function" },
            { "title": "Run command", "command": "x.run", "arguments": [1] },
            { "title": "Add missing import", "kind": "quickfix", "isPreferred": true,
              "edit": { "changes": { "file:///C:/a.rs": [{ "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } }, "newText": "use x;\n" }] } } }
        ]);
        let mut actions = parse_code_actions(&v);
        sort_code_actions(&mut actions);
        assert_eq!(actions[0].title, "Add missing import");
        assert_eq!(actions[0].edit.len(), 1);
        assert_eq!(actions[1].title, "Extract into function");
        assert_eq!(actions[2].command.as_ref().unwrap().command, "x.run");
        assert_eq!(code_action_group("refactor.extract.function"), 1);
        assert_eq!(code_action_group("refactor"), CODE_ACTION_GROUPS.len());
    }

    #[test]
    fn test_inlay_hints_label_parts_sorted() {
        let v = json!([
            { "position": { "line": 2, "character": 9 }, "label": ": i32", "kind": 1 },
            { "position": { "line": 1, "character": 4 }, "label": [{ "value": "count" }, { "value": ":" }], "paddingRight": true }
        ]);
        let h = parse_inlay_hints(&v);
        assert_eq!(h[0].position, (1, 4));
        assert_eq!(h[0].display(), "count: ");
        assert_eq!(h[1].label, ": i32");
    }

    #[test]
    fn test_semantic_tokens_decode() {
        let legend = SemanticLegend { types: vec!["variable".into(), "function".into()], modifiers: vec!["declaration".into(), "readonly".into()] };
        let v = json!({ "data": [0, 4, 3, 1, 1,  0, 6, 2, 0, 2,  2, 1, 5, 0, 3] });
        let t = decode_semantic_tokens(&v, &legend);
        assert_eq!((t[0].line, t[0].start, t[0].length, t[0].ty.as_str()), (0, 4, 3, "function"));
        assert_eq!(t[0].modifiers, vec!["declaration"]);
        assert_eq!((t[1].line, t[1].start), (0, 10));
        assert_eq!(t[1].modifiers, vec!["readonly"]);
        assert_eq!((t[2].line, t[2].start), (2, 1));
        assert_eq!(t[2].modifiers.len(), 2);
    }

    #[test]
    fn test_selection_chain_inline_and_hierarchy() {
        let r = |a: u64, b: u64, c: u64, d: u64| json!({ "start": { "line": a, "character": b }, "end": { "line": c, "character": d } });
        let v = json!([{ "range": r(0, 4, 0, 7), "parent": { "range": r(0, 0, 0, 12), "parent": { "range": r(0, 0, 3, 0) } } }]);
        assert_eq!(parse_selection_ranges(&v), vec![((0, 4), (0, 7)), ((0, 0), (0, 12)), ((0, 0), (3, 0))]);
        let ic = parse_inline_completions(&json!({ "items": [{ "insertText": { "kind": "snippet", "value": "foo(${1:x})" }, "range": r(1, 0, 1, 2) }] }));
        assert_eq!(ic[0].text, "foo(x)");
        let calls = parse_hierarchy_items(&json!([{ "from": { "name": "main", "kind": 12, "uri": "file:///C:/a.rs", "range": r(0, 0, 5, 1), "selectionRange": r(0, 3, 0, 7) }, "fromRanges": [] }]));
        assert_eq!((calls[0].name.as_str(), calls[0].selection_range), ("main", ((0, 3), (0, 7))));
        assert_eq!(parse_folding_ranges(&json!([{ "startLine": 1, "endLine": 4 }, { "startLine": 2, "endLine": 2 }])), vec![(1, 4)]);
    }

    #[test]
    fn test_document_symbols_hierarchical() {
        let v = json!([{
            "name": "Foo", "kind": 23, "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 5, "character": 1 } },
            "selectionRange": { "start": { "line": 0, "character": 7 }, "end": { "line": 0, "character": 10 } },
            "children": [{ "name": "bar", "kind": 6, "detail": "fn bar(&self)",
                "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 20 } },
                "selectionRange": { "start": { "line": 1, "character": 7 }, "end": { "line": 1, "character": 10 } } }]
        }]);
        let syms = parse_document_symbols(&v, Path::new("/w/src/a.rs"), Path::new("/w"));
        assert_eq!(syms.len(), 2);
        assert_eq!((syms[0].name.as_str(), syms[0].kind, syms[0].column), ("Foo", SymbolKind::Struct, 7));
        assert_eq!((syms[1].signature.as_str(), syms[1].line), ("fn bar(&self)", 1));
        assert_eq!(syms[1].relative_path, "src/a.rs");
    }
}
