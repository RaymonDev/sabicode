//! Extension features on the workbench side (Phase 6, Tiers 2–3): language feature providers
//! (`MainThreadLanguageFeatures`), tree views + contributed view containers (`MainThreadTreeViews`,
//! `viewsExtensionPoint.ts`), extension terminals (`MainThreadTerminalService`) and source control
//! providers (`MainThreadSCM`). Activation decisions and provider selection are made here in Rust
//! (`sabicode_exthost::{ActivationPlan, ProviderRegistry}`); the Node host only runs extension code.

use crate::palette::{tc};
use super::*;
use serde_json::{Value, json};

/// A request sent to the host whose answer the workbench is waiting for.
#[derive(Debug, Clone)]
pub enum FeatureRequest {
    Completion,
    Hover(String),
    Definition,
    Formatting(PathBuf),
    TreeChildren { view: String, parent: Option<u64> },
    /// Signature help, code actions, references, ... (`lang_features`).
    Lang(lang_features::LangReq),
}

/// One node of an extension tree view (`ITreeItem`).
#[derive(Debug, Clone)]
pub struct TreeNode {
    pub handle: u64,
    pub label: String,
    pub description: String,
    pub collapsible: u64,
    pub icon: Option<String>,
    pub command: Option<(String, Value)>,
    pub resource: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct TreeState {
    pub roots: Option<Vec<TreeNode>>,
    pub children: HashMap<u64, Vec<TreeNode>>,
    pub expanded: HashSet<u64>,
    pub loading: HashSet<Option<u64>>,
}

/// `contributes.viewsContainers.activitybar` entry with its views.
#[derive(Debug, Clone)]
pub struct ViewContainer {
    pub id: String,
    pub title: String,
    /// `$(codicon)` name or an icon file inside the extension.
    pub icon: Option<String>,
    pub icon_path: Option<PathBuf>,
    pub views: Vec<(String, String)>,
}

#[derive(Default)]
pub struct FeatureState {
    pub plan: sabicode_exthost::ActivationPlan,
    pub providers: sabicode_exthost::ProviderRegistry,
    pub pending: HashMap<u64, FeatureRequest>,
    /// Latest completion items from extension providers (merged with LSP / word suggestions).
    pub completion_items: Vec<CompletionItem>,
    pub containers: Vec<ViewContainer>,
    /// Views contributed to the Explorer (`contributes.views.explorer`).
    pub explorer_views: Vec<(String, String)>,
    pub trees: HashMap<String, TreeState>,
    pub collapsed_views: HashSet<String>,
    /// Source control providers: handle -> `scmUpdate` snapshot.
    pub scm: std::collections::BTreeMap<u64, Value>,
    /// Extension terminal id -> terminal session id.
    pub terminals: HashMap<u64, usize>,
}

/// VS Code `CompletionItemKind` number -> our symbol kind (`CompletionItemKinds` in `languages.ts`).
fn completion_kind(k: u64) -> sabicode_lsp::SymbolKind {
    use sabicode_lsp::SymbolKind as S;
    match k {
        1 => S::Method,
        2 | 3 => S::Function,
        4 | 9 => S::Field,
        6 | 21 => S::Struct,
        7 => S::Interface,
        8 => S::Module,
        12 | 19 => S::Enum,
        13 => S::Keyword,
        14 => S::Snippet,
        20 => S::Constant,
        _ => S::Variable,
    }
}

fn range4(v: &Value) -> Option<((usize, usize), (usize, usize))> {
    let a = v.as_array()?;
    let n = |i: usize| a.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
    Some(((n(0), n(1)), (n(2), n(3))))
}

impl SabiWorkbench {
    /// Activates the extensions the plan assigns to `event` (no-op without a host or matches).
    pub fn xh_activate(&mut self, event: &str) {
        if self.xh.host.is_none() {
            return;
        }
        let files: Vec<String> = if event == "workspaceContains" {
            self.indexed_files.iter().map(|f| f.relative_path.clone()).collect()
        } else {
            Vec::new()
        };
        let root = self.workspace_root.clone();
        let contains = |glob: &str| -> bool {
            if !glob.contains(['*', '?', '{', '[']) {
                return root.join(glob).exists();
            }
            globset::Glob::new(glob).map(|g| g.compile_matcher()).is_ok_and(|m| files.iter().any(|f| m.is_match(f)))
        };
        let ids = self.xf.plan.take(event, &contains);
        if !ids.is_empty()
            && let Some(h) = &self.xh.host
        {
            h.notify("activate", json!({ "ids": ids, "reason": event }));
        }
    }

    /// Rebuilds contributed view containers / explorer views from the extensions with code.
    pub fn xh_collect_views(&mut self, extensions: &[sabicode_exthost::ExtensionDescription]) {
        self.xf = FeatureState { plan: sabicode_exthost::ActivationPlan::new(extensions), ..Default::default() };
        self.wv.view_ids.clear();
        self.wv.custom_editors.clear();
        if matches!(self.active_activity, ActivityView::Contributed(_)) {
            self.active_activity = ActivityView::Explorer;
        }
        for e in extensions {
            let nls = sabicode_marketplace::install::load_nls(&e.location);
            let loc = |s: &str| sabicode_marketplace::install::localize(s, &nls);
            let views = e.manifest.pointer("/contributes/views").and_then(Value::as_object).cloned().unwrap_or_default();
            let list = |container: &str| -> Vec<(String, String)> {
                views
                    .get(container)
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| Some((v.get("id")?.as_str()?.to_string(), loc(v.get("name").and_then(Value::as_str).unwrap_or(""))))).collect())
                    .unwrap_or_default()
            };
            // `"type": "webview"` views render a webview (`registerWebviewViewProvider`) instead of a tree.
            self.wv.view_ids.extend(
                views
                    .values()
                    .filter_map(Value::as_array)
                    .flatten()
                    .filter(|v| v.get("type").and_then(Value::as_str) == Some("webview"))
                    .filter_map(|v| v.get("id").and_then(Value::as_str).map(str::to_string)),
            );
            self.custom_collect(e);
            self.xf.explorer_views.extend(list("explorer"));
            for c in e.manifest.pointer("/contributes/viewsContainers/activitybar").and_then(Value::as_array).into_iter().flatten() {
                let Some(id) = c.get("id").and_then(Value::as_str) else { continue };
                let views = list(id);
                if views.is_empty() {
                    continue;
                }
                let icon = c.get("icon").and_then(Value::as_str).map(str::to_string);
                let icon_path = icon.as_deref().filter(|i| !i.starts_with("$(")).map(|i| e.location.join(i)).filter(|p| p.is_file());
                self.xf.containers.push(ViewContainer {
                    id: id.to_string(),
                    title: loc(c.get("title").and_then(Value::as_str).unwrap_or(id)),
                    icon,
                    icon_path,
                    views,
                });
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Language features
    // ---------------------------------------------------------------------------------------------

    /// `(fsPath, language, (line, utf16 col))` of the active editor.
    fn xh_target(&self) -> Option<(PathBuf, String, (usize, usize))> {
        let t = self.active_tab()?;
        Some((t.file_path.clone()?, t.language.id.clone(), t.primary_lsp_position()))
    }

    pub(crate) fn xh_send(&mut self, method: &str, mut params: Value, handles: Vec<u64>, kind: FeatureRequest) -> bool {
        if handles.is_empty() || self.xh.host.is_none() {
            return false;
        }
        self.exthost_sync_documents();
        params["handles"] = json!(handles);
        let Some(h) = &self.xh.host else { return false };
        let id = h.request(method, params);
        self.xf.pending.insert(id, kind);
        true
    }

    pub fn xh_completion_triggers(&self) -> Vec<char> {
        self.xh_target().map(|(p, l, _)| self.xf.providers.completion_triggers(&l, &p)).unwrap_or_default()
    }

    pub fn xh_has_completion(&self) -> bool {
        self.xh_target().is_some_and(|(p, l, _)| !self.xf.providers.select("completion", &l, &p, None).is_empty())
    }

    pub fn xh_request_completion(&mut self, trigger: Option<char>) -> bool {
        self.xf.completion_items.clear();
        let Some((path, lang, (line, col))) = self.xh_target() else { return false };
        let t = trigger.map(|c| c.to_string());
        let handles = self.xf.providers.select("completion", &lang, &path, t.as_deref());
        self.xh_send(
            "provideCompletion",
            json!({ "fsPath": path.to_string_lossy(), "line": line, "character": col, "triggerCharacter": t }),
            handles,
            FeatureRequest::Completion,
        )
    }

    pub fn xh_request_hover(&mut self) -> bool {
        let Some((path, lang, (line, col))) = self.xh_target() else { return false };
        let word = self.active_tab().and_then(|t| t.word_at_primary_cursor().map(|(w, _)| w)).unwrap_or_default();
        let handles = self.xf.providers.select("hover", &lang, &path, None);
        self.xh_send("provideHover", json!({ "fsPath": path.to_string_lossy(), "line": line, "character": col }), handles, FeatureRequest::Hover(word))
    }

    pub fn xh_request_definition(&mut self) -> bool {
        let Some((path, lang, (line, col))) = self.xh_target() else { return false };
        let handles = self.xf.providers.select("definition", &lang, &path, None);
        self.xh_send("provideDefinition", json!({ "fsPath": path.to_string_lossy(), "line": line, "character": col }), handles, FeatureRequest::Definition)
    }

    /// Formats with an extension formatter (`editor.defaultFormatter` wins). Returns false if none applies.
    pub fn xh_request_formatting(&mut self) -> bool {
        let Some((path, lang, _)) = self.xh_target() else { return false };
        let preferred = self.config.get_str("editor.defaultFormatter");
        let handle = self.xf.providers.select_formatter(&lang, &path, preferred.as_deref());
        let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4);
        let insert_spaces = self.config.get_bool("editor.insertSpaces").unwrap_or(true);
        self.xh_send(
            "provideFormatting",
            json!({ "fsPath": path.to_string_lossy(), "tabSize": tab_size, "insertSpaces": insert_spaces }),
            handle.into_iter().collect(),
            FeatureRequest::Formatting(path),
        )
    }

    /// Whether an extension (not the language server) should format this document.
    pub fn xh_prefers_extension_formatter(&mut self) -> bool {
        let Some((path, lang, _)) = self.xh_target() else { return false };
        let has = !self.xf.providers.select("formatting", &lang, &path, None).is_empty();
        let preferred = self.config.get_str("editor.defaultFormatter");
        has && (preferred.is_some() || !self.lsp.supports(&lang))
    }

    /// Handles a host answer to a feature request. Returns false if `id` was not a feature request.
    pub fn xh_feature_response(&mut self, id: u64, result: Result<Value, String>) -> bool {
        let Some(kind) = self.xf.pending.remove(&id) else { return false };
        if let FeatureRequest::Lang(req) = kind {
            match result {
                Ok(v) => self.lang_response(req, lang_features::Source::Ext, v, None),
                Err(e) => self.lang_response(req, lang_features::Source::Ext, Value::Null, Some(e)),
            }
            return true;
        }
        let v = match result {
            Ok(v) => v,
            Err(e) => {
                self.output_append("Extension Host", &format!("[error] {kind:?}: {e}\n"));
                return true;
            }
        };
        match kind {
            FeatureRequest::Completion => {
                let items: Vec<CompletionItem> = v["items"]
                    .as_array()
                    .map(|a| a.iter().map(|i| self.xh_completion_item(i)).collect())
                    .unwrap_or_default();
                self.xf.completion_items = items.clone();
                if self.input_focus == InputFocus::Editor && !items.is_empty() {
                    self.completion_all.extend(items);
                    self.refilter_suggestions();
                }
            }
            FeatureRequest::Hover(word) => {
                let md: Vec<String> = v["contents"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                if !md.is_empty() {
                    let (signature, doc, _) = sabicode_lsp::client::split_hover_markdown(&md.join("\n\n"));
                    match &mut self.hover_info {
                        Some(h) => {
                            h.doc_comment = format!("{}\n\n{}", h.doc_comment, if doc.is_empty() { &signature } else { &doc }).trim().to_string();
                        }
                        None => {
                            self.hover_info = Some(HoverInfo {
                                symbol_name: word,
                                kind: sabicode_lsp::SymbolKind::Variable,
                                signature,
                                doc_comment: doc,
                                defined_in: "extension".into(),
                                target_path: None,
                                target_line: 0,
                                target_col: 0,
                            })
                        }
                    }
                }
            }
            FeatureRequest::Definition => {
                if let Some(loc) = v.as_array().and_then(|a| a.first())
                    && let (Some(p), Some(((l, c), _))) = (loc["fsPath"].as_str(), range4(&loc["range"]))
                {
                    self.open_file_at_location(Path::new(p), l, c);
                }
            }
            FeatureRequest::Formatting(path) => {
                let edits: Vec<((usize, usize), (usize, usize), String)> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(|e| range4(&e["range"]).map(|(s, en)| (s, en, e["text"].as_str().unwrap_or("").to_string()))).collect())
                    .unwrap_or_default();
                let n = edits.len();
                if let Some(tab) = self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())).find(|t| t.file_path.as_deref() == Some(path.as_path())) {
                    tab.apply_position_edits(edits);
                }
                self.status_message = if n == 0 { "Already formatted.".into() } else { format!("Formatted ({n} edits).") };
            }
            FeatureRequest::Lang(_) => {}
            FeatureRequest::TreeChildren { view, parent } => {
                let nodes: Vec<TreeNode> = v
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|n| TreeNode {
                                handle: n["handle"].as_u64().unwrap_or(0),
                                label: n["label"].as_str().unwrap_or("").to_string(),
                                description: n["description"].as_str().unwrap_or("").to_string(),
                                collapsible: n["collapsible"].as_u64().unwrap_or(0),
                                icon: n["icon"].as_str().map(str::to_string),
                                command: n["command"]["command"].as_str().map(|c| (c.to_string(), n["command"]["arguments"].clone())),
                                resource: n["resource"].as_str().map(PathBuf::from),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let tree = self.xf.trees.entry(view).or_default();
                tree.loading.remove(&parent);
                match parent {
                    None => tree.roots = Some(nodes),
                    Some(h) => {
                        tree.children.insert(h, nodes);
                    }
                }
            }
        }
        true
    }

    fn xh_completion_item(&self, i: &Value) -> CompletionItem {
        let raw = i["insertText"].as_str().unwrap_or("").to_string();
        let is_snippet = i["snippet"].as_bool().unwrap_or(false);
        let snippet_source = is_snippet.then_some(raw.clone());
        let (insert_text, caret_offset) = if is_snippet {
            sabicode_lsp::client::snippet_to_text(&raw)
        } else {
            (raw, None)
        };
        let to_edit = |r: &Value, text: String| range4(r).map(|(s, e)| LspTextEdit { start: s, end: e, new_text: text });
        CompletionItem {
            label: i["label"].as_str().unwrap_or("").to_string(),
            kind: completion_kind(i["kind"].as_u64().unwrap_or(0)),
            detail: i["detail"].as_str().unwrap_or("").to_string(),
            documentation: i["documentation"].as_str().unwrap_or("").to_string(),
            text_edit: to_edit(&i["range"], insert_text.clone()),
            insert_text,
            caret_offset,
            snippet_source,
            filter_text: i["filterText"].as_str().map(str::to_string),
            sort_text: i["sortText"].as_str().map(str::to_string),
            additional_edits: i["additionalEdits"]
                .as_array()
                .map(|a| a.iter().filter_map(|e| to_edit(&e["range"], e["text"].as_str().unwrap_or("").to_string())).collect())
                .unwrap_or_default(),
            score: if i["preselect"].as_bool().unwrap_or(false) { 100 } else { 0 },
        }
    }

    /// Feature-related notifications from the host. Returns true if handled.
    pub fn xh_feature_notify(&mut self, method: &str, p: &Value) -> bool {
        if self.xf.providers.apply(method, p) {
            return true;
        }
        match method {
            "registerTreeView" => {}
            "treeDataChanged" => {
                if let Some(v) = p["viewId"].as_str()
                    && let Some(t) = self.xf.trees.get_mut(v)
                {
                    let expanded = std::mem::take(&mut t.expanded);
                    *t = TreeState { expanded, ..Default::default() };
                }
            }
            "scmUpdate" => {
                if let Some(h) = p["handle"].as_u64() {
                    self.xf.scm.insert(h, p.clone());
                }
            }
            "scmDispose" => {
                if let Some(h) = p["handle"].as_u64() {
                    self.xf.scm.remove(&h);
                }
            }
            "createTerminal" => {
                let id = p["id"].as_u64().unwrap_or(0);
                let launch = sabicode_terminal::CustomLaunch {
                    name: p["name"].as_str().map(str::to_string),
                    program: p["shellPath"].as_str().map(str::to_string),
                    args: p["shellArgs"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
                    env: p["env"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default(),
                };
                let cwd = p["cwd"].as_str().map(PathBuf::from).filter(|d| d.is_dir()).unwrap_or_else(|| self.workspace_root.clone());
                let idx = self.terminal_service.create_custom_terminal(launch, cwd);
                let sid = self.terminal_service.sessions[idx].id;
                self.xf.terminals.insert(id, sid);
                if p["show"].as_bool().unwrap_or(true) {
                    self.panel_visible = true;
                    self.active_panel_tab = PanelTab::Terminal;
                }
            }
            "terminalSendText" => {
                let sid = p["id"].as_u64().and_then(|i| self.xf.terminals.get(&i).copied());
                if let Some(s) = sid.and_then(|sid| self.terminal_service.sessions.iter_mut().find(|s| s.id == sid)) {
                    s.paste(p["text"].as_str().unwrap_or(""));
                }
            }
            "terminalShow" => {
                let sid = p["id"].as_u64().and_then(|i| self.xf.terminals.get(&i).copied());
                if let Some(idx) = sid.and_then(|sid| self.terminal_service.sessions.iter().position(|s| s.id == sid)) {
                    self.terminal_service.active_idx = idx;
                    self.panel_visible = true;
                    self.active_panel_tab = PanelTab::Terminal;
                    if !p["preserveFocus"].as_bool().unwrap_or(false) {
                        self.input_focus = InputFocus::Terminal;
                    }
                }
            }
            "terminalDispose" => {
                if let Some(sid) = p["id"].as_u64().and_then(|i| self.xf.terminals.remove(&i))
                    && let Some(idx) = self.terminal_service.sessions.iter().position(|s| s.id == sid)
                {
                    let mut s = self.terminal_service.sessions.remove(idx);
                    s.kill();
                    self.terminal_service.active_idx = self.terminal_service.active_idx.min(self.terminal_service.sessions.len().saturating_sub(1));
                }
            }
            _ => return false,
        }
        true
    }

    /// Tells the host about extension terminals closed by the user (`onDidCloseTerminal`).
    pub fn xh_check_terminals(&mut self) {
        let alive: HashSet<usize> = self.terminal_service.sessions.iter().map(|s| s.id).collect();
        let closed: Vec<u64> = self.xf.terminals.iter().filter(|(_, sid)| !alive.contains(sid)).map(|(id, _)| *id).collect();
        for id in closed {
            self.xf.terminals.remove(&id);
            if let Some(h) = &self.xh.host {
                h.notify("terminalClosed", json!({ "id": id }));
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Tree views
    // ---------------------------------------------------------------------------------------------

    fn xh_tree_fetch(&mut self, view: &str, parent: Option<u64>) {
        if self.xh.host.is_none() {
            return;
        }
        let tree = self.xf.trees.entry(view.to_string()).or_default();
        if !tree.loading.insert(parent) {
            return;
        }
        self.xh_activate(&format!("onView:{view}"));
        if let Some(h) = &self.xh.host {
            let id = h.request("getTreeChildren", json!({ "viewId": view, "handle": parent }));
            self.xf.pending.insert(id, FeatureRequest::TreeChildren { view: view.to_string(), parent });
        }
    }

    /// Activity bar title of a view (built-in or contributed container).
    pub fn activity_title(&self, view: ActivityView) -> String {
        match view {
            ActivityView::Contributed(i) => self.xf.containers.get(i as usize).map(|c| c.title.to_uppercase()).unwrap_or_default(),
            v => v.title().to_string(),
        }
    }

    pub fn activity_icon(&self, view: ActivityView, size: f32) -> gpui::AnyElement {
        if let ActivityView::Contributed(i) = view
            && let Some(c) = self.xf.containers.get(i as usize)
        {
            if let Some(p) = &c.icon_path {
                return gpui::svg().path(SharedString::from(p.to_string_lossy().into_owned())).size(px(size)).text_color(tc(0xCCCCCC)).into_any_element();
            }
            let glyph = c
                .icon
                .as_deref()
                .and_then(|i| i.strip_prefix("$(").and_then(|r| r.strip_suffix(')')))
                .and_then(sabicode_theme::codicon_by_name)
                .map(|g| g.to_string())
                .unwrap_or_else(|| codicons::EXTENSIONS.to_string());
            return div().font_family("codicon").text_size(px(size)).child(SharedString::from(glyph)).into_any_element();
        }
        codicon(view.codicon(), size).into_any_element()
    }

    /// Collapsible sections (one per view) rendering each extension tree.
    pub fn render_view_sections(&mut self, views: Vec<(String, String)>, cx: &mut Context<Self>) -> gpui::AnyElement {
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let expanded = views.iter().filter(|(v, _)| !self.xf.collapsed_views.contains(v)).count();
        for (view, name) in views {
            let collapsed = self.xf.collapsed_views.contains(&view);
            let v2 = view.clone();
            rows.push(
                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .px(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(tc(0xCCCCCC))
                    .border_t_1()
                    .border_color(tc(0x2B2B2B))
                    .cursor_pointer()
                    .child(codicon(if collapsed { codicons::CHEVRON_RIGHT } else { codicons::CHEVRON_DOWN }, 16.0))
                    .child(SharedString::from(name.to_uppercase()))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if !this.xf.collapsed_views.remove(&v2) {
                                this.xf.collapsed_views.insert(v2.clone());
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            if collapsed {
                continue;
            }
            if self.wv.view_ids.contains(&view) {
                let body = self.render_webview_view(&view);
                rows.push(
                    div()
                        .w_full()
                        .when(expanded == 1, |d| d.flex_1().min_h(px(200.0)))
                        .when(expanded != 1, |d| d.h(px(320.0)))
                        .child(body)
                        .into_any_element(),
                );
                continue;
            }
            let roots = self.xf.trees.get(&view).and_then(|t| t.roots.clone());
            match roots {
                None => {
                    self.xh_tree_fetch(&view, None);
                    rows.push(div().px(px(20.0)).py(px(4.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("Loading…").into_any_element());
                }
                Some(nodes) if nodes.is_empty() => {
                    rows.push(div().px(px(20.0)).py(px(4.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("No items.").into_any_element());
                }
                Some(nodes) => self.render_tree_nodes(&view, nodes, 0, &mut rows, cx),
            }
        }
        let has_webview = rows.len() <= 2 && expanded == 1;
        div()
            .id("ext-view-sections")
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .when(!has_webview, |d| d.overflow_y_scroll())
            .children(rows)
            .into_any_element()
    }

    fn render_tree_nodes(&mut self, view: &str, nodes: Vec<TreeNode>, depth: usize, rows: &mut Vec<gpui::AnyElement>, cx: &mut Context<Self>) {
        for n in nodes {
            let expanded = self.xf.trees.get(view).is_some_and(|t| t.expanded.contains(&n.handle));
            let (v, handle, collapsible, cmd, resource) = (view.to_string(), n.handle, n.collapsible > 0, n.command.clone(), n.resource.clone());
            let icon = n.icon.as_deref().and_then(sabicode_theme::codicon_by_name);
            rows.push(
                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .pl(px(8.0 + depth as f32 * 8.0))
                    .pr(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(13.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .child(div().w(px(16.0)).flex_shrink_0().children(collapsible.then(|| codicon(if expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 16.0))))
                    .children(icon.map(|g| div().flex_shrink_0().font_family("codicon").text_size(px(16.0)).child(SharedString::from(g.to_string()))))
                    .child(div().flex_shrink_0().text_color(tc(0xCCCCCC)).child(SharedString::from(n.label.clone())))
                    .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(n.description.clone())))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if collapsible {
                                let t = this.xf.trees.entry(v.clone()).or_default();
                                if !t.expanded.remove(&handle) {
                                    t.expanded.insert(handle);
                                }
                            } else if let Some((c, args)) = &cmd {
                                this.execute_command(c, Some(args.clone()), cx);
                            } else if let Some(p) = &resource {
                                this.open_or_focus_file(p);
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            if collapsible && expanded {
                match self.xf.trees.get(view).and_then(|t| t.children.get(&n.handle).cloned()) {
                    Some(kids) => self.render_tree_nodes(view, kids, depth + 1, rows, cx),
                    None => self.xh_tree_fetch(view, Some(n.handle)),
                }
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Source control providers
    // ---------------------------------------------------------------------------------------------

    pub fn render_ext_scm(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let mut out = Vec::new();
        for sc in self.xf.scm.values() {
            out.push(
                div()
                    .mt(px(8.0))
                    .h(px(22.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(tc(0xCCCCCC))
                    .child(SharedString::from(sc["label"].as_str().unwrap_or("").to_uppercase()))
                    .into_any_element(),
            );
            for g in sc["groups"].as_array().into_iter().flatten() {
                let resources = g["resources"].as_array().cloned().unwrap_or_default();
                out.push(
                    div()
                        .h(px(22.0))
                        .px(px(12.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .text_color(tc(0xCCCCCC))
                        .child(SharedString::from(g["label"].as_str().unwrap_or("").to_string()))
                        .child(div().px(px(5.0)).rounded(px(2.0)).bg(tc(0x616161)).text_size(px(10.0)).child(resources.len().to_string()))
                        .into_any_element(),
                );
                for r in resources {
                    let path = PathBuf::from(r["fsPath"].as_str().unwrap_or(""));
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let dir = path.parent().and_then(|d| d.strip_prefix(&self.workspace_root).ok()).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
                    let cmd = r["command"]["command"].as_str().map(|c| (c.to_string(), r["command"]["arguments"].clone()));
                    let strike = r["strikeThrough"].as_bool().unwrap_or(false);
                    out.push(
                        div()
                            .h(px(22.0))
                            .pl(px(20.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(13.0))
                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                            .child(div().text_color(tc(0xCCCCCC)).when(strike, |d| d.line_through()).child(SharedString::from(name)))
                            .child(div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(dir)))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    match &cmd {
                                        Some((c, args)) => this.execute_command(c, Some(args.clone()), cx),
                                        None => this.open_or_focus_file(&path),
                                    }
                                    cx.notify();
                                }),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }
}
