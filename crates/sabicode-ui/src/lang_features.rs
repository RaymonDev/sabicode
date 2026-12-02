//! Editor language features beyond completion / hover / definition, from language servers and extension
//! providers alike (both answer in LSP shape, parsed by `sabicode_lsp::features`). Ported from the
//! editor contributions in `reference/vscode/src/vs/editor/contrib/`:
//! - `parameterHints/` — signature help (`Ctrl+Shift+Space`, trigger / retrigger characters)
//! - `codeAction/` — lightbulb (`lightBulbWidget.ts`) and the Quick Fix menu (`Ctrl+.`, `codeActionMenu.ts`)
//! - `gotoSymbol/` — references (`Shift+F12`), type definition, implementation (`Ctrl+F12`), declaration
//! - `wordHighlighter/` — document highlights of the symbol under the caret
//! - `inlayHints/`, `codelens/` — inline hints and the actions above lines
//! - `rename/` — rename through extension providers (the language server path is in `lib.rs`)

use crate::palette::{tc};
use super::*;
use sabicode_editor::{InlayText, RangeHighlight};
use sabicode_lsp::features::{self as lf, CodeAction, CodeLens, CommandRef, InlayHint, Location, LspRange, SignatureHelp};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// Where an answer came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Lsp(String),
    Ext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKind {
    References,
    TypeDefinition,
    Implementation,
    Declaration,
}

impl NavKind {
    fn lsp(self) -> (&'static str, &'static str) {
        match self {
            Self::References => ("textDocument/references", "referencesProvider"),
            Self::TypeDefinition => ("textDocument/typeDefinition", "typeDefinitionProvider"),
            Self::Implementation => ("textDocument/implementation", "implementationProvider"),
            Self::Declaration => ("textDocument/declaration", "declarationProvider"),
        }
    }

    /// Provider kind registered by extensions / feature name in `provideFeature`.
    fn ext(self) -> &'static str {
        match self {
            Self::References => "references",
            Self::TypeDefinition => "typeDefinition",
            Self::Implementation => "implementation",
            Self::Declaration => "declaration",
        }
    }

    fn none_found(self) -> &'static str {
        match self {
            Self::References => "No references found",
            Self::TypeDefinition => "No type definition found",
            Self::Implementation => "No implementation found",
            Self::Declaration => "No declaration found",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocFeature {
    Symbols,
    Inlays,
    Lenses,
    Semantic,
    Folding,
}

/// A request sent to a language server and/or the extension host.
#[derive(Debug, Clone)]
pub enum LangReq {
    SignatureHelp(u64),
    CodeActions { generation: u64, menu: bool },
    Navigate(u64, NavKind),
    Highlights(u64),
    Doc { feature: DocFeature, path: PathBuf, version: u64, generation: u64 },
    Rename(u64),
    Command,
    /// `codeLens/resolve` of lens `index` of a [`DocFeature::Lenses`] answer.
    ResolveLens { path: PathBuf, generation: u64, index: usize },
    Selection(u64),
    Linked(u64),
    Inline(u64),
    HierarchyPrepare(u64),
    HierarchyChildren { generation: u64, node: usize },
}

/// Answers of one request sent to several sources (a language server + extension providers).
#[derive(Debug, Default, Clone, Copy)]
struct Batch {
    generation: u64,
    outstanding: usize,
    answered: bool,
}

/// Per-document results, kept while the document only changes inside lines (see [`LangState::fresh`]).
#[derive(Debug, Clone)]
pub struct DocCache<T> {
    pub version: u64,
    pub line_count: usize,
    pub(crate) generation: u64,
    pub items: Vec<T>,
}

#[derive(Default)]
pub struct LangState {
    lsp_pending: HashMap<(String, u64), LangReq>,
    next_generation: u64,
    // Signature help.
    pub sig: Option<SignatureHelp>,
    pub sig_index: usize,
    sig_batch: Batch,
    sig_requested_at: Option<(PathBuf, u64, (usize, usize))>,
    // Code actions (lightbulb + menu).
    pub actions: Vec<(CodeAction, Source)>,
    actions_key: Option<(PathBuf, u64, usize)>,
    actions_batch: Batch,
    pub menu_open: bool,
    pub menu_selected: usize,
    // Go to references / type definition / implementation / declaration.
    nav_batch: Batch,
    nav_results: Vec<Location>,
    /// `References` quick pick: `(location, "file.rs:12", preview text)`.
    pub refs: Vec<(Location, String, String)>,
    pub refs_title: String,
    // Document highlights.
    pub highlights: Vec<(LspRange, bool)>,
    highlights_key: Option<(PathBuf, u64)>,
    hl_batch: Batch,
    // Per-document caches.
    pub symbols: HashMap<PathBuf, DocCache<WorkspaceSymbol>>,
    pub inlays: HashMap<PathBuf, DocCache<InlayHint>>,
    pub lenses: HashMap<PathBuf, DocCache<(CodeLens, Source)>>,
    doc_generation: HashMap<(PathBuf, DocFeature), u64>,
    rename_batch: Batch,
    // Debouncing (`wordHighlighter` / `lightBulbWidget` wait for the cursor to settle, inlay hints and
    // code lenses for edits to pause).
    cursor_key: Option<(PathBuf, u64, (usize, usize))>,
    cursor_since: Option<Instant>,
    cursor_sent: bool,
    doc_key: Option<(PathBuf, u64)>,
    doc_since: Option<Instant>,
    doc_sent: bool,
    /// Semantic tokens, smart select, linked editing, inline completions (`lang_extra`).
    pub x: lang_extra::ExtraState,
    /// Call / type hierarchy (`hierarchy_view`).
    pub hier: hierarchy_view::HierarchyState,
}

impl LangState {
    pub(crate) fn lsp_pending_insert(&mut self, server: String, id: u64, req: LangReq) {
        self.lsp_pending.insert((server, id), req);
    }

    pub(crate) fn generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Results computed for `version` still apply to a document at `current` with `line_count` lines when
    /// it is the same version, or when edits since then stayed inside lines (same line count) — like VS
    /// Code, which keeps decorations while it recomputes rather than flickering on every keystroke.
    pub fn fresh<T>(cache: &DocCache<T>, current: u64, line_count: usize) -> bool {
        cache.version == current || cache.line_count == line_count
    }
}

/// `DiagnosticSeverity` in LSP numbering.
fn lsp_severity(s: DiagnosticSeverity) -> u64 {
    match s {
        DiagnosticSeverity::Error => 1,
        DiagnosticSeverity::Warning => 2,
        DiagnosticSeverity::Info => 3,
        DiagnosticSeverity::Hint => 4,
    }
}

fn lsp_range_json(((sl, sc), (el, ec)): LspRange) -> Value {
    json!({ "start": { "line": sl, "character": sc }, "end": { "line": el, "character": ec } })
}

impl SabiWorkbench {
    // ---------------------------------------------------------------------------------------------
    // Sending requests
    // ---------------------------------------------------------------------------------------------

    /// Sends `req` to the language server of the active document (if it has `capability`) and to the
    /// extension providers of kind `ext_kind`. Returns how many sources were asked.
    pub(crate) fn lang_send(&mut self, lsp: Option<(&str, &str, Value)>, ext: Option<(&str, Value)>, req: LangReq) -> usize {
        let mut sent = 0;
        if let Some((method, capability, params)) = lsp
            && let Some((_, lang, _)) = self.active_lsp_target()
        {
            self.lsp_sync_all();
            if let Some(c) = self.lsp.client_for(&lang)
                && c.is_ready()
                && c.has_provider(capability)
            {
                let id = c.request_raw(method, params);
                self.lang.lsp_pending.insert((c.name().to_string(), id), req.clone());
                sent += 1;
            }
        }
        if let Some((kind, mut params)) = ext
            && let Some(tab) = self.active_tab()
            && let Some(path) = tab.file_path.clone()
        {
            let handles = self.xf.providers.select(kind, &tab.language.id.clone(), &path, None);
            params["feature"] = json!(kind);
            params["fsPath"] = json!(path.to_string_lossy());
            if self.xh_send("provideFeature", params, handles, exthost_features::FeatureRequest::Lang(req)) {
                sent += 1;
            }
        }
        sent
    }

    /// `(uri, (line, utf16 col))` of the active editor's caret.
    fn lang_position(&self) -> Option<(String, (usize, usize))> {
        let t = self.active_tab()?;
        Some((sabicode_lsp::client::path_to_uri(t.file_path.as_ref()?), t.primary_lsp_position()))
    }

    pub(crate) fn lang_position_params(&self) -> Option<(Value, Value)> {
        let (uri, (line, col)) = self.lang_position()?;
        Some((
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": col } }),
            json!({ "line": line, "character": col }),
        ))
    }

    /// Whether any extension registered a `kind` provider for the active document.
    pub fn lang_has_ext(&self, kind: &str) -> bool {
        self.active_tab()
            .and_then(|t| Some((t.file_path.clone()?, t.language.id.clone())))
            .is_some_and(|(p, l)| !self.xf.providers.select(kind, &l, &p, None).is_empty())
    }

    // ---- signature help ----

    /// `(triggerCharacters, retriggerCharacters)` of the active document's signature help providers.
    fn lang_sig_triggers(&mut self) -> (Vec<char>, Vec<char>) {
        let mut out = (Vec::new(), Vec::new());
        if let Some((path, lang, _)) = self.active_lsp_target()
            && let Some(c) = self.lsp.client_for(&lang)
            && c.has_provider("signatureHelpProvider")
        {
            out = c.signature_trigger_characters();
            let _ = path;
        }
        if let Some(t) = self.active_tab()
            && let Some(p) = t.file_path.clone()
        {
            let (a, b) = self.xf.providers.triggers("signatureHelp", &t.language.id.clone(), &p);
            out.0.extend(a);
            out.1.extend(b);
        }
        out
    }

    /// `editor.action.triggerParameterHints` (kind 1), a trigger character (2) or a content / cursor
    /// change while the widget is visible (3, a retrigger).
    pub fn lang_request_signature(&mut self, trigger_kind: u64, trigger: Option<char>) {
        let Some((lsp_params, ext_params)) = self.lang_position_params() else { return };
        let is_retrigger = self.lang.sig.is_some();
        let mut lsp = lsp_params;
        lsp["context"] = json!({ "triggerKind": trigger_kind, "triggerCharacter": trigger.map(String::from), "isRetrigger": is_retrigger });
        let mut ext = ext_params;
        ext["triggerKind"] = json!(trigger_kind);
        ext["triggerCharacter"] = json!(trigger.map(String::from));
        ext["isRetrigger"] = json!(is_retrigger);
        let generation = self.lang.generation();
        let sent = self.lang_send(
            Some(("textDocument/signatureHelp", "signatureHelpProvider", lsp)),
            Some(("signatureHelp", ext)),
            LangReq::SignatureHelp(generation),
        );
        self.lang.sig_batch = Batch { generation, outstanding: sent, answered: false };
        self.lang.sig_requested_at = self.lang.cursor_key_now_of(self.active_tab());
        if sent == 0 {
            self.lang.sig = None;
        }
    }

    /// Typing in the editor: trigger characters open signature help; other edits retrigger it while open.
    pub fn lang_after_input(&mut self, typed: Option<&str>) {
        if self.input_focus != InputFocus::Editor || self.active_tab().is_none() {
            return;
        }
        self.extra_after_input(typed);
        let last = typed.and_then(|t| t.chars().last());
        let (triggers, retriggers) = self.lang_sig_triggers();
        match last {
            Some(c) if triggers.contains(&c) => self.lang_request_signature(2, Some(c)),
            Some(c) if self.lang.sig.is_some() && retriggers.contains(&c) => self.lang_request_signature(2, Some(c)),
            _ if self.lang.sig.is_some() => self.lang_request_signature(3, None),
            _ => {}
        }
    }

    // ---- code actions ----

    /// Diagnostics overlapping `range` in LSP shape (the `CodeActionContext`).
    fn lang_diagnostics_in(&self, path: &Path, ((sl, _), (el, _)): LspRange) -> Value {
        Value::Array(
            self.lsp_engine
                .diagnostics
                .iter()
                .filter(|d| d.file_path == path && d.line <= el && d.end_line >= sl)
                .map(|d| {
                    json!({
                        "range": lsp_range_json(((d.line, d.column), (d.end_line, d.end_column))),
                        "message": d.message,
                        "severity": lsp_severity(d.severity),
                        "source": d.source,
                        "code": d.code,
                    })
                })
                .collect(),
        )
    }

    /// Code actions at the caret / selection: for the lightbulb (`menu == false`, trigger kind
    /// `Automatic`) or for the `Ctrl+.` menu (`Invoke`).
    pub fn lang_request_code_actions(&mut self, menu: bool) {
        let Some(tab) = self.active_tab() else { return };
        let Some(path) = tab.file_path.clone() else { return };
        let sel = tab.cursors.first().map(|c| c.selection_range()).unwrap_or(0..0);
        let a = tab.buffer.char_to_position(sel.start);
        let b = tab.buffer.char_to_position(sel.end);
        let range: LspRange = ((a.line, a.character_utf16), (b.line, b.character_utf16));
        let version = tab.buffer.version();
        let diagnostics = self.lang_diagnostics_in(&path, range);
        let trigger_kind = if menu { 1 } else { 2 };
        let uri = sabicode_lsp::client::path_to_uri(&path);
        let lsp = json!({
            "textDocument": { "uri": uri },
            "range": lsp_range_json(range),
            "context": { "diagnostics": diagnostics, "triggerKind": trigger_kind },
        });
        let ext = json!({ "range": lsp_range_json(range), "diagnostics": diagnostics, "triggerKind": trigger_kind });
        let generation = self.lang.generation();
        self.lang.actions.clear();
        self.lang.actions_key = Some((path, version, a.line));
        let sent = self.lang_send(
            Some(("textDocument/codeAction", "codeActionProvider", lsp)),
            Some(("codeActions", ext)),
            LangReq::CodeActions { generation, menu },
        );
        self.lang.actions_batch = Batch { generation, outstanding: sent, answered: false };
        if sent == 0 && menu {
            self.status_message = "No code actions available".into();
        }
    }

    /// `editor.action.quickFix` (`Ctrl+.`): the menu for the caret line.
    pub fn lang_quick_fix(&mut self) {
        self.suggest_open = false;
        self.hover_info = None;
        self.lang_request_code_actions(true);
    }

    /// Applies the code action at `idx` (`applyCodeAction`: the edit, then the command).
    pub fn lang_apply_action(&mut self, idx: usize) {
        self.lang.menu_open = false;
        let Some((action, source)) = self.lang.actions.get(idx).cloned() else { return };
        if let Some(reason) = &action.disabled {
            self.status_message = reason.clone();
            return;
        }
        if !action.edit.is_empty() {
            self.apply_workspace_edit(action.edit.clone());
            self.status_message = action.title.clone();
        }
        if let Some(cmd) = &action.command {
            self.lang_run_command(cmd, &source);
        }
        self.lang.actions.clear();
        self.lang.actions_key = None;
        self.lang.cursor_sent = false;
    }

    /// Runs a code action / code lens command: workbench and extension commands by id, extension
    /// commands with cached arguments in the host, server commands via `workspace/executeCommand`, and
    /// the client-side commands language servers rely on (`editor.action.showReferences`, ...).
    pub fn lang_run_command(&mut self, cmd: &CommandRef, source: &Source) {
        if let Some(cache) = cmd.arguments.get("$cache").and_then(Value::as_u64) {
            if let Some(h) = &self.xh.host {
                let id = h.request("executeCachedCommand", json!({ "id": cache }));
                self.xf.pending.insert(id, exthost_features::FeatureRequest::Lang(LangReq::Command));
            }
            return;
        }
        let args = cmd.arguments.as_array().cloned().unwrap_or_default();
        match cmd.command.as_str() {
            // `(uri, position, locations)`
            "editor.action.showReferences" | "rust-analyzer.showReferences" => {
                let locations = args.get(2).map(lf::parse_locations_full).unwrap_or_default();
                self.lang_show_locations("References", locations);
                return;
            }
            "editor.action.triggerParameterHints" | "rust-analyzer.triggerParameterHints" => {
                self.lang_request_signature(1, None);
                return;
            }
            "editor.action.triggerSuggest" => {
                self.trigger_suggest(None);
                return;
            }
            // rust-analyzer runnables: `{ label, kind: "cargo", args: { cargoArgs, executableArgs, cwd } }`.
            "rust-analyzer.runSingle" => {
                if let Some(r) = args.first() {
                    self.lang_run_cargo_runnable(r);
                }
                return;
            }
            _ => {}
        }
        if let Source::Lsp(server) = source
            && let Some(c) = self.lsp.client_by_name(server)
            && c.server_commands().iter().any(|s| s == &cmd.command)
        {
            let id = c.execute_command(&cmd.command, cmd.arguments.clone());
            self.lang.lsp_pending.insert((server.clone(), id), LangReq::Command);
            return;
        }
        if self.is_extension_command(&cmd.command) {
            self.run_extension_command(&cmd.command, Some(cmd.arguments.clone()));
        } else if self.commands.contains(&cmd.command) {
            self.deferred_command = Some(cmd.command.clone());
        } else {
            self.status_message = format!("Command '{}' is not supported", cmd.command);
        }
    }

    /// `rust-analyzer.runSingle`: runs the cargo command of a runnable in a terminal.
    fn lang_run_cargo_runnable(&mut self, r: &Value) {
        let a = &r["args"];
        let mut args: Vec<String> = a["cargoArgs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        let exec: Vec<String> = a["executableArgs"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
        if !exec.is_empty() {
            args.push("--".into());
            args.extend(exec);
        }
        let cwd = a["cwd"].as_str().or_else(|| a["workspaceRoot"].as_str()).map(PathBuf::from).unwrap_or_else(|| self.workspace_root.clone());
        let launch = sabicode_terminal::CustomLaunch {
            name: Some(r["label"].as_str().unwrap_or("cargo").to_string()),
            program: Some("cargo".into()),
            args,
            env: a["environment"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default(),
        };
        self.terminal_service.create_custom_terminal(launch, cwd);
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::Terminal;
    }

    // ---- navigation ----

    /// Go to References (`Shift+F12`) / Type Definition / Implementation (`Ctrl+F12`) / Declaration.
    pub fn lang_navigate(&mut self, kind: NavKind) {
        let Some((mut lsp, ext)) = self.lang_position_params() else { return };
        if kind == NavKind::References {
            lsp["context"] = json!({ "includeDeclaration": true });
        }
        let (method, cap) = kind.lsp();
        let generation = self.lang.generation();
        self.lang.nav_results.clear();
        let sent = self.lang_send(Some((method, cap, lsp)), Some((kind.ext(), ext)), LangReq::Navigate(generation, kind));
        self.lang.nav_batch = Batch { generation, outstanding: sent, answered: false };
        if sent == 0 {
            self.status_message = kind.none_found().into();
        }
    }

    /// One location: open it. Several: the References pick list (VS Code's peek view).
    fn lang_show_locations(&mut self, title: &str, mut locations: Vec<Location>) {
        locations.sort_by(|a, b| (&a.path, a.range).cmp(&(&b.path, b.range)));
        locations.dedup();
        if locations.is_empty() {
            return;
        }
        let items = locations
            .into_iter()
            .map(|l| {
                let line = l.range.0.0;
                let preview = self
                    .tabs
                    .iter()
                    .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                    .find(|t| t.file_path.as_deref() == Some(l.path.as_path()))
                    .map(|t| t.buffer.rope().line(line.min(t.buffer.rope().len_lines().saturating_sub(1))).to_string())
                    .or_else(|| fs::read_to_string(&l.path).ok().and_then(|s| s.lines().nth(line).map(str::to_string)))
                    .unwrap_or_default();
                let name = l.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let label = format!("{name}:{}:{}", line + 1, l.range.0.1 + 1);
                (l, label, preview.trim().to_string())
            })
            .collect::<Vec<_>>();
        self.lang.refs_title = format!("{title} ({})", items.len());
        self.lang.refs = items;
        self.quick_input_mode = QuickInputMode::References;
        self.quick_input_query.clear();
        self.quick_input_selected_idx = 0;
        self.quick_input_open = true;
        self.input_focus = InputFocus::QuickInput;
    }

    pub fn lang_refs_filtered(&self) -> Vec<usize> {
        let q = self.quick_input_query.trim();
        let mut v: Vec<(i32, usize)> = self
            .lang
            .refs
            .iter()
            .enumerate()
            .filter_map(|(i, (_, label, preview))| {
                if q.is_empty() {
                    return Some((0, i));
                }
                let s = score_fuzzy(&format!("{label} {preview}"), q, true).score;
                (s > 0).then_some((s, i))
            })
            .collect();
        if !q.is_empty() {
            v.sort_by(|a, b| b.0.cmp(&a.0));
        }
        v.into_iter().map(|(_, i)| i).collect()
    }

    pub fn lang_accept_ref(&mut self) {
        let picked = self.lang_refs_filtered().get(self.quick_input_selected_idx).and_then(|&i| self.lang.refs.get(i)).map(|r| r.0.clone());
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query.clear();
        self.input_focus = InputFocus::Editor;
        if let Some(l) = picked {
            self.open_file_at_location(&l.path, l.range.0.0, l.range.0.1);
        }
    }

    // ---- highlights, rename ----

    fn lang_request_highlights(&mut self) {
        let Some((lsp, ext)) = self.lang_position_params() else { return };
        let generation = self.lang.generation();
        let sent = self.lang_send(
            Some(("textDocument/documentHighlight", "documentHighlightProvider", lsp)),
            Some(("documentHighlight", ext)),
            LangReq::Highlights(generation),
        );
        self.lang.hl_batch = Batch { generation, outstanding: sent, answered: false };
    }

    /// Rename through extension rename providers (when no language server handles the document).
    pub fn lang_ext_rename(&mut self, new_name: &str) {
        let Some((_, mut ext)) = self.lang_position_params() else { return };
        ext["newName"] = json!(new_name);
        let generation = self.lang.generation();
        let sent = self.lang_send(None, Some(("rename", ext)), LangReq::Rename(generation));
        self.lang.rename_batch = Batch { generation, outstanding: sent, answered: false };
    }

    // ---- per-document features ----

    fn lang_request_document(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let Some(path) = tab.file_path.clone() else { return };
        let version = tab.buffer.version();
        let uri = sabicode_lsp::client::path_to_uri(&path);
        // The whole document: from its start to the end of its last line.
        let last_line = tab.buffer.rope().len_lines().saturating_sub(1);
        let last_col: usize = tab.buffer.rope().line(last_line).chars().filter(|c| !matches!(c, '\n' | '\r')).map(char::len_utf16).sum();
        let mut wanted = vec![DocFeature::Symbols];
        if self.config.get_str("editor.inlayHints.enabled").is_none_or(|v| v != "off") {
            wanted.push(DocFeature::Inlays);
        }
        if self.config.get_bool("editor.codeLens").unwrap_or(true) {
            wanted.push(DocFeature::Lenses);
        }
        for (feature, method, cap, ext_kind, params) in self.extra_document_requests(&uri) {
            let generation = self.lang.generation();
            self.lang.doc_generation.insert((path.clone(), feature), generation);
            self.lang_send(Some((method, cap, params)), Some((ext_kind, json!({}))), LangReq::Doc { feature, path: path.clone(), version, generation });
        }
        for feature in wanted {
            let generation = self.lang.generation();
            self.lang.doc_generation.insert((path.clone(), feature), generation);
            let (method, cap, ext_kind, params) = match feature {
                DocFeature::Symbols => ("textDocument/documentSymbol", "documentSymbolProvider", "documentSymbol", json!({ "textDocument": { "uri": uri } })),
                DocFeature::Inlays => (
                    "textDocument/inlayHint",
                    "inlayHintProvider",
                    "inlayHints",
                    json!({ "textDocument": { "uri": uri }, "range": lsp_range_json(((0, 0), (last_line, last_col))) }),
                ),
                DocFeature::Lenses => ("textDocument/codeLens", "codeLensProvider", "codeLens", json!({ "textDocument": { "uri": uri } })),
                DocFeature::Semantic | DocFeature::Folding => continue,
            };
            self.lang_send(
                Some((method, cap, params)),
                Some((ext_kind, json!({}))),
                LangReq::Doc { feature, path: path.clone(), version, generation },
            );
        }
    }

    /// Symbols of the active document from its language server / extensions, if current.
    pub fn lang_document_symbols(&self) -> Option<Vec<WorkspaceSymbol>> {
        let t = self.active_tab()?;
        let c = self.lang.symbols.get(t.file_path.as_ref()?)?;
        (c.version == t.buffer.version() && !c.items.is_empty()).then(|| c.items.clone())
    }

    // ---------------------------------------------------------------------------------------------
    // Answers
    // ---------------------------------------------------------------------------------------------

    /// Language server events that belong to these features. Returns true if consumed.
    pub fn lang_lsp_event(&mut self, ev: &LspEvent) -> bool {
        match ev {
            LspEvent::Raw { server, request, result, error, .. } => {
                if let Some(req) = self.lang.lsp_pending.remove(&(server.clone(), *request)) {
                    self.lang_response(req, Source::Lsp(server.clone()), result.clone(), error.clone());
                }
                true
            }
            // A server finished starting / indexing: ask again for document-wide results.
            LspEvent::Status { message, .. } if message == "ready" => {
                self.lang.doc_sent = false;
                false
            }
            _ => false,
        }
    }

    fn lang_finish(batch: &mut Batch, generation: u64) -> bool {
        if batch.generation != generation {
            return false;
        }
        batch.outstanding = batch.outstanding.saturating_sub(1);
        true
    }

    pub fn lang_response(&mut self, req: LangReq, source: Source, result: Value, error: Option<String>) {
        // `ContentModified` (the server is still indexing / the document changed): ask again later, quietly.
        if error.as_deref().is_some_and(|e| e.to_ascii_lowercase().contains("content modified")) {
            match &req {
                LangReq::Doc { .. } => self.lang.doc_sent = false,
                LangReq::Highlights(_) | LangReq::CodeActions { menu: false, .. } => self.lang.cursor_sent = false,
                _ => {}
            }
        } else if let Some(e) = &error {
            let what = match &req {
                LangReq::Doc { feature, .. } => format!("{feature:?}"),
                other => format!("{other:?}").split([' ', '(']).next().unwrap_or("").to_string(),
            };
            self.output_append("Language Features", &format!("[error] {what} ({source:?}): {e}\n"));
        }
        match req {
            LangReq::SignatureHelp(g) => {
                if !Self::lang_finish(&mut self.lang.sig_batch, g) {
                    return;
                }
                if !self.lang.sig_batch.answered
                    && let Some(h) = lf::parse_signature_help(&result)
                {
                    self.lang.sig_batch.answered = true;
                    let keep = self.lang.sig.as_ref().is_some_and(|old| old.signatures.len() == h.signatures.len());
                    if !keep || self.lang.sig_index >= h.signatures.len() {
                        self.lang.sig_index = h.active_signature;
                    }
                    self.lang.sig = Some(h);
                }
                if self.lang.sig_batch.outstanding == 0 && !self.lang.sig_batch.answered {
                    self.lang.sig = None;
                }
            }
            LangReq::CodeActions { generation, menu } => {
                if !Self::lang_finish(&mut self.lang.actions_batch, generation) {
                    return;
                }
                self.lang.actions.extend(lf::parse_code_actions(&result).into_iter().map(|a| (a, source.clone())));
                self.lang.actions.sort_by_key(|(a, _)| (lf::code_action_group(&a.kind), !a.is_preferred, a.disabled.is_some()));
                if menu && self.lang.actions_batch.outstanding == 0 {
                    if self.lang.actions.is_empty() {
                        self.status_message = "No code actions available".into();
                    } else {
                        self.lang.menu_open = true;
                        self.lang.menu_selected = self.lang.actions.iter().position(|(a, _)| a.disabled.is_none()).unwrap_or(0);
                    }
                }
            }
            LangReq::Navigate(g, kind) => {
                if !Self::lang_finish(&mut self.lang.nav_batch, g) {
                    return;
                }
                self.lang.nav_results.extend(lf::parse_locations_full(&result));
                if self.lang.nav_batch.outstanding == 0 {
                    let found = std::mem::take(&mut self.lang.nav_results);
                    match found.len() {
                        0 => self.status_message = kind.none_found().into(),
                        1 if kind != NavKind::References => self.open_file_at_location(&found[0].path, found[0].range.0.0, found[0].range.0.1),
                        _ => self.lang_show_locations(
                            match kind {
                                NavKind::References => "References",
                                NavKind::TypeDefinition => "Type Definitions",
                                NavKind::Implementation => "Implementations",
                                NavKind::Declaration => "Declarations",
                            },
                            found,
                        ),
                    }
                }
            }
            LangReq::Highlights(g) => {
                if !Self::lang_finish(&mut self.lang.hl_batch, g) || self.lang.hl_batch.answered {
                    return;
                }
                let h = lf::parse_document_highlights(&result);
                if !h.is_empty() {
                    self.lang.hl_batch.answered = true;
                    self.lang.highlights = h;
                    self.lang.highlights_key = self.active_tab().and_then(|t| Some((t.file_path.clone()?, t.buffer.version())));
                }
            }
            LangReq::Doc { feature, path, version, generation } => {
                if self.lang.doc_generation.get(&(path.clone(), feature)) != Some(&generation) {
                    return;
                }
                if matches!(feature, DocFeature::Semantic | DocFeature::Folding) {
                    self.extra_doc_response(feature, path, version, generation, source, result);
                    return;
                }
                let line_count = self
                    .tabs
                    .iter()
                    .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                    .find(|t| t.file_path.as_deref() == Some(path.as_path()))
                    .map(|t| t.buffer.rope().len_lines())
                    .unwrap_or(0);
                fn merge<T>(map: &mut HashMap<PathBuf, DocCache<T>>, path: PathBuf, version: u64, line_count: usize, generation: u64, items: Vec<T>) {
                    match map.get_mut(&path) {
                        Some(c) if c.generation == generation => c.items.extend(items),
                        _ => {
                            map.insert(path, DocCache { version, line_count, generation, items });
                        }
                    }
                }
                match feature {
                    DocFeature::Symbols => {
                        let syms = lf::parse_document_symbols(&result, &path, &self.workspace_root);
                        merge(&mut self.lang.symbols, path, version, line_count, generation, syms);
                    }
                    DocFeature::Inlays => {
                        let hints = lf::parse_inlay_hints(&result);
                        merge(&mut self.lang.inlays, path.clone(), version, line_count, generation, hints);
                        if let Some(c) = self.lang.inlays.get_mut(&path) {
                            c.items.sort_by_key(|h| h.position);
                        }
                    }
                    DocFeature::Lenses => {
                        let lenses: Vec<(CodeLens, Source)> = lf::parse_code_lenses(&result).into_iter().map(|l| (l, source.clone())).collect();
                        // rust-analyzer sends lenses to resolve (`codeLens/resolve`) for their command.
                        if let Source::Lsp(server) = &source
                            && let Some(c) = self.lsp.client_by_name(server)
                            && c.has_provider("codeLensProvider")
                        {
                            for (i, (l, _)) in lenses.iter().enumerate() {
                                if l.command.is_none() {
                                    let id = c.request_raw("codeLens/resolve", l.raw.clone());
                                    self.lang.lsp_pending.insert((server.clone(), id), LangReq::ResolveLens { path: path.clone(), generation, index: i });
                                }
                            }
                        }
                        merge(&mut self.lang.lenses, path, version, line_count, generation, lenses);
                    }
                    DocFeature::Semantic | DocFeature::Folding => {}
                }
            }
            LangReq::Rename(g) => {
                if !Self::lang_finish(&mut self.lang.rename_batch, g) {
                    return;
                }
                let edit = sabicode_lsp::client::parse_workspace_edit(&result);
                if edit.is_empty() {
                    if self.lang.rename_batch.outstanding == 0 {
                        self.status_message = "No result.".into();
                    }
                } else {
                    self.apply_workspace_edit(edit);
                }
            }
            LangReq::Command => {
                if let Some(e) = error {
                    self.status_message = e;
                }
            }
            req @ (LangReq::Selection(_) | LangReq::Linked(_) | LangReq::Inline(_)) => self.extra_response(req, source, result),
            req @ (LangReq::HierarchyPrepare(_) | LangReq::HierarchyChildren { .. }) => self.hierarchy_response(req, source, result),
            LangReq::ResolveLens { path, generation, index } => {
                if let Some(c) = self.lang.lenses.get_mut(&path)
                    && c.generation == generation
                    && let (Some(slot), Some(l)) = (c.items.get_mut(index), lf::parse_code_lens(&result))
                {
                    slot.0 = l;
                }
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Tick
    // ---------------------------------------------------------------------------------------------

    /// Called every UI tick: keeps highlights / the lightbulb / signature help in step with the caret,
    /// and refreshes inlay hints, code lenses and symbols after edits pause.
    pub fn lang_pump(&mut self) -> bool {
        let Some(key) = self.lang.cursor_key_now_of(self.active_tab()) else { return false };
        let now = Instant::now();
        let mut changed = false;
        if self.lang.cursor_key.as_ref() != Some(&key) {
            let (path, version, pos) = key.clone();
            self.lang.cursor_key = Some(key.clone());
            self.lang.cursor_since = Some(now);
            self.lang.cursor_sent = false;
            // Highlights stay while the caret is inside one of them in the same version.
            let inside = self.lang.highlights_key == Some((path.clone(), version))
                && self.lang.highlights.iter().any(|(((sl, sc), (el, ec)), _)| (*sl, *sc) <= pos && pos <= (*el, *ec));
            if !inside && !self.lang.highlights.is_empty() {
                self.lang.highlights.clear();
                changed = true;
            }
            if !self.lang.menu_open && self.lang.actions_key.as_ref().is_some_and(|(p, v, l)| *p != path || *v != version || *l != pos.0) {
                self.lang.actions.clear();
                self.lang.actions_key = None;
                changed = true;
            }
            if self.lang.sig.is_some() && self.lang.sig_requested_at.as_ref() != Some(&key) {
                self.lang_request_signature(3, None);
            }
        } else if !self.lang.cursor_sent
            && self.lang.cursor_since.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(250))
            && self.input_focus == InputFocus::Editor
            && !self.quick_input_open
        {
            self.lang.cursor_sent = true;
            self.lang_request_highlights();
            self.extra_on_cursor_settled();
            if !self.lang.menu_open {
                self.lang_request_code_actions(false);
            }
        }
        let doc_key = (key.0.clone(), key.1);
        if self.lang.doc_key.as_ref() != Some(&doc_key) {
            self.lang.doc_key = Some(doc_key);
            self.lang.doc_since = Some(now);
            self.lang.doc_sent = false;
        } else if !self.lang.doc_sent && self.lang.doc_since.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(400)) {
            self.lang.doc_sent = true;
            self.lang_request_document();
        }
        changed | self.extra_pump()
    }

    // ---------------------------------------------------------------------------------------------
    // Rendering
    // ---------------------------------------------------------------------------------------------

    /// Highlights and inlay hints to draw in `tab`.
    pub fn lang_decorations(&self, tab: &EditorTab) -> (Vec<RangeHighlight>, Vec<InlayText>) {
        let Some(path) = tab.file_path.as_ref() else { return (Vec::new(), Vec::new()) };
        let version = tab.buffer.version();
        let lines = tab.buffer.rope().len_lines();
        let mut hl = Vec::new();
        if self.lang.highlights_key.as_ref() == Some(&(path.clone(), version)) {
            let read = self.theme.color_or("editor.wordHighlightBackground", Rgba::new(0x57, 0x57, 0x57, 0xB8));
            let write = self.theme.color_or("editor.wordHighlightStrongBackground", Rgba::new(0x00, 0x49, 0x72, 0xB8));
            hl = self
                .lang
                .highlights
                .iter()
                .map(|(((sl, sc), (el, ec)), w)| RangeHighlight {
                    start: sabicode_buffer::Position::new(*sl, *sc),
                    end: sabicode_buffer::Position::new(*el, *ec),
                    color: if *w { write } else { read },
                })
                .collect();
        }
        let mut inlays = Vec::new();
        if let Some(c) = self.lang.inlays.get(path)
            && LangState::fresh(c, version, lines)
        {
            let fg = self.theme.color_or("editorInlayHint.foreground", Rgba::new(0x96, 0x96, 0x96, 0xFF));
            let bg = self.theme.color_or("editorInlayHint.background", Rgba::new(0x80, 0x80, 0x80, 0x1A));
            let cursor_line = tab.primary_lsp_position().0;
            inlays = c
                .items
                .iter()
                // Edited since: hide the hints of the line being typed in (their columns may be off).
                .filter(|h| c.version == version || h.position.0 != cursor_line)
                .map(|h| InlayText {
                    position: sabicode_buffer::Position::new(h.position.0, h.position.1),
                    text: h.display(),
                    color: fg,
                    background: bg,
                })
                .collect();
        }
        inlays.extend(self.extra_ghost_inlay(tab));
        (hl, inlays)
    }

    /// `(char column, width)` of the inlay hints on `line` of the active editor (for mouse hit-testing).
    pub fn lang_inlay_cells(&self, tab: &EditorTab, line: usize) -> Vec<(usize, usize)> {
        let (_, inlays) = self.lang_decorations(tab);
        let text = tab.buffer.rope().line(line.min(tab.buffer.rope().len_lines().saturating_sub(1))).to_string();
        let to_char = |col16: usize| {
            let mut units = 0;
            for (i, c) in text.chars().enumerate() {
                if units >= col16 {
                    return i;
                }
                units += c.len_utf16();
            }
            text.chars().count()
        };
        inlays.iter().filter(|i| i.position.line == line).map(|i| (to_char(i.position.character_utf16), i.text.chars().count())).collect()
    }

    /// Code lenses per line of `tab`: `line -> [(title, index)]`.
    pub fn lang_lenses_by_line(&self, tab: &EditorTab) -> HashMap<usize, Vec<(String, usize)>> {
        let mut out: HashMap<usize, Vec<(String, usize)>> = HashMap::new();
        let Some(path) = tab.file_path.as_ref() else { return out };
        if let Some(c) = self.lang.lenses.get(path)
            && LangState::fresh(c, tab.buffer.version(), tab.buffer.rope().len_lines())
        {
            for (i, (l, _)) in c.items.iter().enumerate() {
                if let Some(cmd) = &l.command
                    && !cmd.title.is_empty()
                {
                    out.entry(l.range.0.0).or_default().push((cmd.title.clone(), i));
                }
            }
        }
        out
    }

    pub fn lang_run_lens(&mut self, path: &Path, idx: usize) {
        let Some((lens, source)) = self.lang.lenses.get(path).and_then(|c| c.items.get(idx)).cloned() else { return };
        if let Some(cmd) = lens.command {
            self.lang_run_command(&cmd, &source);
        }
    }

    /// The lightbulb icon for the caret line: `Some(autofix)` when actions are available.
    pub fn lang_lightbulb(&self, tab: &EditorTab, line: usize) -> Option<bool> {
        let (p, v, l) = self.lang.actions_key.as_ref()?;
        if Some(p) != tab.file_path.as_ref() || *v != tab.buffer.version() || *l != line {
            return None;
        }
        let usable: Vec<&CodeAction> = self.lang.actions.iter().map(|(a, _)| a).filter(|a| a.disabled.is_none()).collect();
        if usable.is_empty() {
            return None;
        }
        Some(usable.iter().any(|a| a.is_preferred && lf::code_action_group(&a.kind) == 0))
    }

    /// Signature help widget (`parameterHintsWidget`), above the caret line.
    pub fn render_signature_help(&self, line_top: f32, left: f32, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let h = self.lang.sig.as_ref()?;
        let idx = self.lang.sig_index.min(h.signatures.len().saturating_sub(1));
        let sig = h.signatures.get(idx)?;
        let active = h.active_parameter_of(idx);
        let chars: Vec<char> = sig.label.chars().collect();
        let (a, b) = sig.parameters.get(active).map(|p| p.label).unwrap_or((0, 0));
        let (a, b) = (a.min(chars.len()), b.min(chars.len()));
        let part = |r: std::ops::Range<usize>| SharedString::from(chars[r].iter().collect::<String>());
        let param_doc = sig.parameters.get(active).map(|p| p.documentation.clone()).unwrap_or_default();
        let multiple = h.signatures.len() > 1;
        let highlight = self.c("editorHoverWidget.highlightForeground", 0x2AAAFF);
        let widget = div()
            .max_w(px(560.0))
            .bg(self.c("editorHoverWidget.background", 0x202020))
            .border_1()
            .border_color(self.c("editorHoverWidget.border", 0x454545))
            .rounded(px(4.0))
            .flex()
            .flex_col()
            .text_size(px(13.0))
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .children(multiple.then(|| {
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .text_size(px(12.0))
                            .text_color(tc(0x9D9D9D))
                            .child(div().cursor_pointer().child(debug_view_icon("chevron-up")).on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.lang_cycle_signature(-1);
                                    cx.notify();
                                }),
                            ))
                            .child(SharedString::from(format!("{}/{}", idx + 1, h.signatures.len())))
                            .child(div().cursor_pointer().child(debug_view_icon("chevron-down")).on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.lang_cycle_signature(1);
                                    cx.notify();
                                }),
                            ))
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .font_family(MONO_FONT)
                            .text_color(self.c("editorHoverWidget.foreground", 0xCCCCCC))
                            .child(part(0..a))
                            .child(div().font_weight(gpui::FontWeight::BOLD).text_color(highlight).child(part(a..b)))
                            .child(part(b..chars.len())),
                    ),
            )
            .children((!param_doc.is_empty()).then(|| {
                div().px(px(8.0)).pb(px(4.0)).text_size(px(12.0)).text_color(tc(0xCCCCCC)).child(SharedString::from(strip_inline_markdown(&param_doc)))
            }))
            .children((!sig.documentation.is_empty()).then(|| {
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .border_t_1()
                    .border_color(tc(0x313131))
                    .text_size(px(12.0))
                    .text_color(tc(0x9D9D9D))
                    .child(SharedString::from(strip_inline_markdown(&sig.documentation)))
            }));
        // Above the line when there is room (a box ending at the line's top), else below it.
        let top_of_code = vscode_layout::EDITOR_TAB_HEIGHT_PX + vscode_layout::BREADCRUMBS_HEIGHT_PX + 2.0;
        Some(if line_top - top_of_code > 60.0 {
            div().absolute().top(px(0.0)).left(px(left)).h(px(line_top)).flex().flex_col().justify_end().child(widget).into_any_element()
        } else {
            div().absolute().top(px(line_top + self.metrics.line_height)).left(px(left)).child(widget).into_any_element()
        })
    }

    pub fn lang_cycle_signature(&mut self, delta: isize) {
        if let Some(h) = &self.lang.sig {
            let n = h.signatures.len() as isize;
            self.lang.sig_index = ((self.lang.sig_index as isize + delta).rem_euclid(n.max(1))) as usize;
        }
    }

    /// Quick Fix menu (`codeActionMenu.ts` / action widget): grouped actions under headers.
    pub fn render_code_action_menu(&self, top: f32, left: f32, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.lang.menu_open || self.lang.actions.is_empty() {
            return None;
        }
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut last_group = usize::MAX;
        for (i, (a, _)) in self.lang.actions.iter().enumerate() {
            let g = lf::code_action_group(&a.kind);
            if g != last_group {
                last_group = g;
                let title = lf::CODE_ACTION_GROUPS.get(g).map(|x| x.1).unwrap_or("More Actions...");
                rows.push(
                    div()
                        .h(px(22.0))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .text_color(tc(0x9D9D9D))
                        .child(title)
                        .into_any_element(),
                );
            }
            let icon = lf::CODE_ACTION_GROUPS.get(g).map(|x| x.2).unwrap_or("lightbulb");
            let selected = i == self.lang.menu_selected;
            let disabled = a.disabled.is_some();
            rows.push(
                div()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(13.0))
                    .bg(if selected { tc(0x04395E) } else { tc(0x202020) })
                    .text_color(if disabled { tc(0x6E6E6E) } else if selected { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .child(div().text_color(if g == 0 { tc(0xFFCC00) } else { tc(0xCCCCCC) }).child(debug_view_icon(icon)))
                    .child(SharedString::from(a.title.clone()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.lang_apply_action(i);
                            this.run_deferred_command(cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
        Some(
            div()
                .id("code-action-menu")
                .absolute()
                .top(px(top))
                .left(px(left))
                .min_w(px(260.0))
                .max_w(px(520.0))
                .max_h(px(360.0))
                .overflow_y_scroll()
                .bg(tc(0x202020))
                .border_1()
                .border_color(tc(0x454545))
                .rounded(px(4.0))
                .p(px(4.0))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element(),
        )
    }

    pub fn lang_menu_move(&mut self, delta: isize) {
        let n = self.lang.actions.len() as isize;
        if n == 0 {
            return;
        }
        let mut i = self.lang.menu_selected as isize;
        for _ in 0..n {
            i = (i + delta).rem_euclid(n);
            if self.lang.actions[i as usize].0.disabled.is_none() {
                break;
            }
        }
        self.lang.menu_selected = i as usize;
    }

    /// Rows of the References pick list.
    pub fn render_ref_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::Div> {
        let quick_bg = self.c("quickInput.background", 0x222222);
        let sel = self.quick_input_selected_idx;
        let first = (sel + 1).saturating_sub(14);
        self.lang_refs_filtered()
            .into_iter()
            .enumerate()
            .skip(first)
            .take(14)
            .filter_map(|(row, i)| {
                let (l, label, preview) = self.lang.refs.get(i)?;
                let icon_el = self.render_file_icon(&l.path.file_name()?.to_string_lossy(), None, 16.0);
                Some(
                    div()
                        .h(px(22.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(2.0))
                        .bg(if row == sel { tc(0x04395E) } else { quick_bg })
                        .text_color(if row == sel { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(13.0))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.quick_input_selected_idx = row;
                                this.lang_accept_ref();
                                cx.notify();
                            }),
                        )
                        .child(icon_el)
                        .child(div().flex_shrink_0().child(SharedString::from(label.clone())))
                        .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().font_family(MONO_FONT).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(preview.clone()))),
                )
            })
            .collect()
    }

    /// The lens row drawn above `line` (`codelensWidget`): titles separated by `|`, each clickable.
    pub fn render_lens_row(&self, tab: &EditorTab, line: usize, lenses: &[(String, usize)], cx: &mut Context<Self>) -> gpui::Div {
        let text = tab.buffer.rope().line(line).to_string();
        let indent = sabicode_editor::visual_column(&text, text.chars().take_while(|c| c.is_whitespace() && *c != '\n').count(), tab.tab_size) as f32;
        let fg = self.c("editorCodeLens.foreground", 0x999999);
        let path = tab.file_path.clone().unwrap_or_default();
        let mut row = div()
            .h(px(self.metrics.line_height))
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .flex()
            .flex_row()
            .items_center()
            .pl(px(self.metrics.gutter_width + indent * self.metrics.char_width))
            .font_family(UI_FONT)
            .text_size(px(12.0))
            .text_color(fg);
        for (n, (title, idx)) in lenses.iter().enumerate() {
            if n > 0 {
                row = row.child(div().px(px(4.0)).child("|"));
            }
            let (p, idx) = (path.clone(), *idx);
            row = row.child(
                div()
                    .hover(|s| s.text_color(tc(0x4E94CE)).cursor_pointer())
                    .child(SharedString::from(title.replace("$(", "").replace(')', "")))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.lang_run_lens(&p, idx);
                            this.run_deferred_command(cx);
                            cx.notify();
                        }),
                    ),
            );
        }
        row
    }
}

impl LangState {
    fn cursor_key_now_of(&self, tab: Option<&EditorTab>) -> Option<(PathBuf, u64, (usize, usize))> {
        let t = tab?;
        Some((t.file_path.clone()?, t.buffer.version(), t.primary_lsp_position()))
    }
}
