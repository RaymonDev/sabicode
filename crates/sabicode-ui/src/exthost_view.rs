//! Workbench side of the extension host (Phase 6): the `MainThread*` actors of
//! `reference/vscode/src/vs/workbench/api/browser/` (Commands, MessageService, StatusBar, OutputService,
//! Configuration, Documents, TextEditors, Diagnostics, QuickOpen, Clipboard, Window), backed by the
//! Node.js host in `sabicode-exthost` / `exthost-runtime/`.

use crate::palette::{tc, tca, tk};
use super::*;
use sabicode_exthost::{ExtensionDescription, ExtensionHost, HostInit, HostMessage};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// A status bar entry contributed by an extension (`MainThreadStatusBar`).
#[derive(Clone, Debug)]
pub struct ExtStatusItem {
    pub text: String,
    pub tooltip: Option<String>,
    pub command: Option<String>,
    pub args: Option<Value>,
    pub right: bool,
    pub priority: f64,
    pub visible: bool,
}

/// A notification toast (`MainThreadMessageService` → `INotificationService`).
#[derive(Clone, Debug)]
pub struct ExtNotification {
    /// Host request to answer with the clicked item index (`None` for local notifications).
    pub request: Option<u64>,
    pub severity: String,
    pub message: String,
    pub source: String,
    pub items: Vec<String>,
    /// For SabiCode's own notifications: the command each item runs (empty: none).
    pub commands: Vec<String>,
}

/// Pending quick pick / input box shown in the Quick Input widget.
#[derive(Clone, Debug)]
pub enum ExtQuickInput {
    Pick { request: u64, items: Vec<(String, String)>, can_pick_many: bool, placeholder: String },
    Input { request: u64, prompt: String, password: bool },
}

#[derive(Default)]
pub struct ExtHostState {
    pub host: Option<ExtensionHost>,
    /// Host prepared by `restart_extension_host`, started by the next pump tick (spawning Node takes
    /// ~10-30 ms; the window should not wait for it, VS Code also starts its host after the window shows).
    pending_start: Option<HostInit>,
    /// Commands registered at runtime by extensions (`commands.registerCommand`).
    pub commands: HashMap<String, String>,
    /// Command ids declared in `contributes.commands` of extensions with code.
    pub contributed: HashSet<String>,
    pub status_items: BTreeMap<String, ExtStatusItem>,
    /// Output channels in creation order: `(name, text)`.
    pub output: Vec<(String, String)>,
    pub active_output: Option<String>,
    pub notifications: Vec<ExtNotification>,
    pub quick: Option<ExtQuickInput>,
    /// Document versions sent to the host.
    synced: HashMap<PathBuf, (u64, bool)>,
    last_active: Option<(PathBuf, Vec<[usize; 4]>)>,
    last_config: Option<serde_json::Map<String, Value>>,
    /// Palette / keybinding command runs waiting for the host's answer.
    pending_exec: HashMap<u64, String>,
    /// Diagnostics published by extensions: `(owner, file) -> markers`.
    pub diagnostics: HashMap<(String, PathBuf), Vec<DiagnosticMarker>>,
}

fn path_from_params(p: &Value) -> Option<PathBuf> {
    p.get("fsPath").and_then(Value::as_str).map(PathBuf::from)
}

/// `$(icon) text` → `[Glyph(icon), Text(text)]` (`renderLabelWithIcons`).
pub fn split_icon_label(label: &str) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut rest = label;
    while let Some(start) = rest.find("$(") {
        if start > 0 {
            out.push((false, rest[..start].to_string()));
        }
        let after = &rest[start + 2..];
        match after.find(')') {
            Some(end) => {
                match sabicode_theme::codicon_by_name(&after[..end]) {
                    Some(c) => out.push((true, c.to_string())),
                    None => out.push((false, String::new())),
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push((false, rest[start..].to_string()));
                rest = "";
            }
        }
    }
    if !rest.is_empty() {
        out.push((false, rest.to_string()));
    }
    out
}

impl SabiWorkbench {
    /// (Re)starts the extension host with the enabled user extensions that have code. Purely
    /// declarative extensions never need it (their contributions are activated natively).
    pub fn restart_extension_host(&mut self) {
        if let Some(mut h) = self.xh.host.take() {
            h.shutdown();
        }
        self.xh.pending_start = None;
        let extensions: Vec<ExtensionDescription> = self
            .ext
            .installed
            .iter()
            .filter(|e| e.enabled)
            .map(|e| ExtensionDescription { id: e.id.clone(), location: e.location.clone(), manifest: e.manifest.clone() })
            .filter(ExtensionDescription::has_code)
            .collect();
        self.xh_collect_views(&extensions);
        self.xh.status_items.clear();
        self.xh.commands.clear();
        self.xh.synced.clear();
        self.xh.last_active = None;
        self.xh.contributed = extensions
            .iter()
            .flat_map(|e| {
                e.manifest
                    .pointer("/contributes/commands")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default()
            })
            .filter_map(|c| c.get("command").and_then(Value::as_str).map(str::to_string))
            .collect();
        // Palette entries for contributed commands (`MenuRegistry.addCommand`).
        for e in &extensions {
            let nls = sabicode_marketplace::install::load_nls(&e.location);
            for c in e.manifest.pointer("/contributes/commands").and_then(Value::as_array).into_iter().flatten() {
                let (Some(id), Some(title)) = (c.get("command").and_then(Value::as_str), c.get("title").and_then(Value::as_str)) else {
                    continue;
                };
                let category = c.get("category").and_then(Value::as_str).unwrap_or("");
                self.commands.register_workbench_command(
                    id,
                    &sabicode_marketplace::install::localize(title, &nls),
                    &sabicode_marketplace::install::localize(category, &nls),
                );
            }
        }
        if extensions.is_empty() {
            return;
        }
        let storage = sabicode_marketplace::default_extensions_dir()
            .and_then(|d| d.parent().map(|p| p.join("data")))
            .unwrap_or_else(|| std::env::temp_dir().join("sabicode-data"));
        let init = HostInit {
            extensions,
            workspace_folders: vec![self.workspace_root.clone()],
            configuration: self.config.snapshot(),
            storage_dir: storage,
            workspace_id: format!("{:016x}", {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                self.workspace_root.hash(&mut h);
                h.finish()
            }),
            webview_origin: sabicode_webview::origin().to_string(),
        };
        self.xh.pending_start = Some(init);
    }

    /// Starts the host prepared by `restart_extension_host`; returns whether it did.
    fn xh_start_pending(&mut self) -> bool {
        let Some(init) = self.xh.pending_start.take() else {
            return false;
        };
        match ExtensionHost::start(&init) {
            Ok(h) => {
                self.xh.last_config = Some(init.configuration);
                self.xh.host = Some(h);
                // Startup activation (`*`, `workspaceContains:`), then `onStartupFinished`.
                self.xh_activate("*");
                self.xh_activate("workspaceContains");
                self.xh_activate("onStartupFinished");
                self.webview_restore();
            }
            Err(e) => {
                self.ext_log("error", &e);
                self.status_message = format!("Extensions with code cannot run: {e}");
            }
        }
        true
    }

    /// Appends to the "Extension Host" output channel (`[level] text`).
    pub(crate) fn ext_log(&mut self, level: &str, text: &str) {
        self.output_append("Extension Host", &format!("[{level}] {text}\n"));
    }

    pub(crate) fn output_append(&mut self, channel: &str, text: &str) {
        match self.xh.output.iter_mut().find(|(n, _)| n == channel) {
            Some((_, t)) => {
                t.push_str(text);
                // Bounded like VS Code's output model (keeps the tail).
                if t.len() > 512 * 1024 {
                    let cut = t.len() - 384 * 1024;
                    let cut = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(0);
                    t.replace_range(..cut, "");
                }
            }
            None => self.xh.output.push((channel.to_string(), text.to_string())),
        }
        if self.xh.active_output.is_none() {
            self.xh.active_output = Some(channel.to_string());
        }
    }

    /// True if `id` is (or will be, after activation) provided by an extension.
    pub fn is_extension_command(&self, id: &str) -> bool {
        self.xh.host.is_some() && (self.xh.commands.contains_key(id) || self.xh.contributed.contains(id))
    }

    /// Runs an extension command (activating its extension on `onCommand:` first, in the host).
    pub fn run_extension_command(&mut self, id: &str, args: Option<Value>) {
        self.xh_activate(&format!("onCommand:{id}"));
        let Some(h) = &self.xh.host else { return };
        let args = match args {
            Some(Value::Array(a)) => Value::Array(a),
            Some(Value::Null) | None => json!([]),
            Some(v) => json!([v]),
        };
        let req = h.request("executeCommand", json!({ "id": id, "args": args }));
        self.xh.pending_exec.insert(req, id.to_string());
    }

    /// Effective settings changed (settings.json saved / updated by an extension).
    pub fn exthost_config_changed(&mut self) {
        let snap = self.config.snapshot();
        if self.xh.last_config.as_ref() == Some(&snap) {
            return;
        }
        if let Some(h) = &self.xh.host {
            h.notify("configurationChanged", json!({ "configuration": snap }));
        }
        self.xh.last_config = Some(snap);
    }

    /// Called every UI tick: processes host messages and syncs documents / the active editor.
    /// Returns true when something visible changed.
    pub fn exthost_pump(&mut self, cx: &mut Context<Self>) -> bool {
        let started = self.xh_start_pending();
        if self.xh.host.is_none() {
            return started;
        }
        self.exthost_sync_documents();
        self.xh_check_terminals();
        let msgs = self.xh.host.as_ref().map(ExtensionHost::poll).unwrap_or_default();
        let changed = !msgs.is_empty();
        for m in msgs {
            match m {
                HostMessage::Request { id, method, params } => self.exthost_request(id, &method, params, cx),
                HostMessage::Notify { method, params } => self.exthost_notify(&method, params),
                HostMessage::Response { id, result } => {
                    if self.xh_feature_response(id, result.clone()) || self.webview_response(id, &result) {
                        continue;
                    }
                    if let Some(cmd) = self.xh.pending_exec.remove(&id)
                        && let Err(e) = result
                    {
                        self.status_message = format!("Command '{cmd}' failed: {e}");
                        self.ext_log("error", &format!("command '{cmd}': {e}"));
                    }
                }
                HostMessage::Exited => {
                    self.xh.host = None;
                    self.xh.status_items.clear();
                    self.status_message = "The extension host terminated unexpectedly.".into();
                    self.ext_log("error", "extension host exited");
                }
            }
        }
        changed
    }

    pub fn exthost_sync_documents(&mut self) {
        let mut opened_languages: Vec<String> = Vec::new();
        self.exthost_sync_documents_inner(&mut opened_languages);
        for lang in opened_languages {
            self.xh_activate(&format!("onLanguage:{lang}"));
        }
    }

    fn exthost_sync_documents_inner(&mut self, opened_languages: &mut Vec<String>) {
        let Some(h) = &self.xh.host else { return };
        let mut open: HashSet<PathBuf> = HashSet::new();
        for t in self.tabs.iter().chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter())) {
            let Some(p) = t.file_path.clone() else { continue };
            open.insert(p.clone());
            let state = (t.buffer.version(), t.buffer.is_dirty());
            match self.xh.synced.get(&p) {
                Some(s) if *s == state => continue,
                Some((v, true)) if *v == state.0 && !state.1 => {
                    h.notify("documentSaved", json!({ "fsPath": p.to_string_lossy() }));
                }
                prev => {
                    let method = if prev.is_some() { "documentChanged" } else { "documentOpened" };
                    if prev.is_none() {
                        opened_languages.push(t.language.id.clone());
                    }
                    h.notify(
                        method,
                        json!({ "fsPath": p.to_string_lossy(), "languageId": t.language.id, "version": state.0, "text": t.buffer.text(), "isDirty": state.1 }),
                    );
                }
            }
            self.xh.synced.insert(p, state);
        }
        let closed: Vec<PathBuf> = self.xh.synced.keys().filter(|p| !open.contains(*p)).cloned().collect();
        for p in closed {
            self.xh.synced.remove(&p);
            h.notify("documentClosed", json!({ "fsPath": p.to_string_lossy() }));
        }
        // Active editor + selections (LSP-style line / UTF-16 column).
        let active = self.active_tab().and_then(|t| {
            let path = t.file_path.clone()?;
            let sels = t
                .cursors
                .iter()
                .map(|c| {
                    let a = t.buffer.char_to_position(c.anchor);
                    let b = t.buffer.char_to_position(c.head);
                    [a.line, a.character_utf16, b.line, b.character_utf16]
                })
                .collect::<Vec<_>>();
            Some((path, sels))
        });
        let active = if self.ext.details_active { None } else { active };
        if active != self.xh.last_active {
            match &active {
                Some((p, sels)) => h.notify("activeEditorChanged", json!({ "fsPath": p.to_string_lossy(), "selections": sels })),
                None => h.notify("activeEditorChanged", json!({ "fsPath": Value::Null })),
            }
            self.xh.last_active = active;
        }
    }

    fn exthost_respond(&self, id: u64, result: Result<Value, String>) {
        if let Some(h) = &self.xh.host {
            h.respond(id, result);
        }
    }

    fn tab_for_path_mut(&mut self, path: &Path) -> Option<&mut EditorTab> {
        self.tabs
            .iter_mut()
            .chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut()))
            .find(|t| t.file_path.as_deref() == Some(path))
    }

    fn exthost_request(&mut self, id: u64, method: &str, p: Value, cx: &mut Context<Self>) {
        let result: Result<Value, String> = match method {
            "showMessage" => {
                let items: Vec<String> = p["items"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                self.xh.notifications.push(ExtNotification {
                    request: Some(id),
                    severity: p["severity"].as_str().unwrap_or("info").to_string(),
                    message: p["message"].as_str().unwrap_or("").to_string(),
                    source: p["source"].as_str().unwrap_or("").to_string(),
                    items,
                    commands: Vec::new(),
                });
                return; // answered when the user clicks / dismisses
            }
            "quickPick" => {
                let items = p["items"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|i| (i["label"].as_str().unwrap_or("").to_string(), i["description"].as_str().unwrap_or("").to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                self.exthost_cancel_quick();
                self.xh.quick = Some(ExtQuickInput::Pick {
                    request: id,
                    items,
                    can_pick_many: p["canPickMany"].as_bool().unwrap_or(false),
                    placeholder: p["placeHolder"].as_str().unwrap_or("").to_string(),
                });
                self.quick_input_mode = QuickInputMode::Extension;
                self.quick_input_query.clear();
                self.quick_input_selected_idx = 0;
                self.quick_input_open = true;
                self.input_focus = InputFocus::QuickInput;
                return;
            }
            "inputBox" => {
                self.exthost_cancel_quick();
                self.xh.quick = Some(ExtQuickInput::Input {
                    request: id,
                    prompt: p["prompt"].as_str().or(p["placeHolder"].as_str()).unwrap_or("").to_string(),
                    password: p["password"].as_bool().unwrap_or(false),
                });
                self.quick_input_mode = QuickInputMode::Extension;
                self.quick_input_query = p["value"].as_str().unwrap_or("").to_string();
                self.quick_input_open = true;
                self.input_focus = InputFocus::QuickInput;
                return;
            }
            "executeCommand" => {
                let cmd = p["id"].as_str().unwrap_or("").to_string();
                let args = p["args"].as_array().cloned().unwrap_or_default();
                match cmd.as_str() {
                    // `setContext` drives `when` clauses of extension keybindings / menus.
                    "setContext" => {
                        if let Some(key) = args.first().and_then(Value::as_str) {
                            let v = args.get(1).cloned().unwrap_or(Value::Null);
                            match v {
                                Value::Bool(b) => self.context_keys.set_bool(key, b),
                                Value::Null => self.context_keys.set_bool(key, false),
                                other => self.context_keys.set(key, sabicode_core::ContextValue::String(other.as_str().map(str::to_string).unwrap_or_else(|| other.to_string()))),
                            }
                        }
                        Ok(Value::Null)
                    }
                    "vscode.open" | "vscode.openFolder" => {
                        if let Some(path) = args.first().and_then(|a| a.get("fsPath")).and_then(Value::as_str) {
                            self.open_or_focus_file(Path::new(path));
                        }
                        Ok(Value::Null)
                    }
                    c if self.commands.contains(c) && !self.xh.contributed.contains(c) => {
                        self.execute_command(c, Some(Value::Array(args)), cx);
                        Ok(Value::Null)
                    }
                    c => Err(format!("command '{c}' not found")),
                }
            }
            "applyEdits" => {
                let Some(path) = path_from_params(&p) else {
                    self.exthost_respond(id, Err("missing fsPath".into()));
                    return;
                };
                if self.tab_for_path_mut(&path).is_none() {
                    self.open_or_focus_file(&path);
                }
                let edits: Vec<((usize, usize), (usize, usize), String)> = p["edits"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|e| {
                                let r = e["range"].as_array()?;
                                let n = |i: usize| r.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
                                Some(((n(0), n(1)), (n(2), n(3)), e["text"].as_str().unwrap_or("").to_string()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                match self.tab_for_path_mut(&path) {
                    Some(tab) => {
                        tab.apply_position_edits(edits);
                        Ok(Value::Bool(true))
                    }
                    None => Ok(Value::Bool(false)),
                }
            }
            "openFile" => {
                if let Some(path) = path_from_params(&p) {
                    self.open_or_focus_file(&path);
                    self.input_focus = InputFocus::Editor;
                }
                Ok(Value::Null)
            }
            "saveDocument" => {
                let target = p["uri"].as_str().and_then(|u| url::Url::parse(u).ok()).and_then(|u| u.to_file_path().ok());
                let idx = target.and_then(|t| self.tabs.iter().position(|x| x.file_path.as_deref() == Some(t.as_path())));
                if let Some(i) = idx {
                    let prev = self.active_tab_idx;
                    self.active_tab_idx = i;
                    self.save_active_tab();
                    self.active_tab_idx = prev;
                }
                Ok(Value::Bool(idx.is_some()))
            }
            "clipboardRead" => Ok(Value::String(cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default())),
            "clipboardWrite" => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(p["text"].as_str().unwrap_or("").to_string()));
                Ok(Value::Null)
            }
            "openExternal" => {
                let url = p["uri"].as_str().unwrap_or("").to_string();
                let ok = url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:");
                if ok {
                    #[cfg(windows)]
                    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
                    #[cfg(target_os = "macos")]
                    let _ = std::process::Command::new("open").arg(&url).spawn();
                    #[cfg(all(unix, not(target_os = "macos")))]
                    let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
                }
                Ok(Value::Bool(ok))
            }
            "updateConfiguration" => {
                let key = p["key"].as_str().unwrap_or("").to_string();
                let path = if p["target"] == "workspace" {
                    Some(paths::workspace_settings_path(&self.workspace_root))
                } else {
                    paths::user_settings_path()
                };
                match path {
                    Some(path) => {
                        let cur = fs::read_to_string(&path).unwrap_or_default();
                        let updated = sabicode_core::set_jsonc_property(&cur, &key, &p["value"]);
                        if let Some(dir) = path.parent() {
                            let _ = fs::create_dir_all(dir);
                        }
                        match fs::write(&path, &updated) {
                            Ok(()) => {
                                self.reload_settings_if_needed(&path, &updated);
                                self.exthost_config_changed();
                                Ok(Value::Null)
                            }
                            Err(e) => Err(e.to_string()),
                        }
                    }
                    None => Err("no settings location".into()),
                }
            }
            "getCommands" => Ok(Value::Array(self.commands.list_commands().into_iter().map(|d| Value::String(d.id)).collect())),
            "languageOf" => Ok(Value::String(
                path_from_params(&p).map(|f| self.syntax_registry.detect_language(&f).id).unwrap_or_else(|| "plaintext".into()),
            )),
            "getLanguages" => Ok(json!(self.syntax_registry.language_ids())),
            "findFiles" => {
                let pattern = p["include"].as_str().unwrap_or("**/*").to_string();
                let max = p["maxResults"].as_u64().unwrap_or(10_000) as usize;
                match globset::Glob::new(&pattern) {
                    Ok(g) => {
                        let m = g.compile_matcher();
                        let hits: Vec<Value> = self
                            .indexed_files
                            .iter()
                            .filter(|f| m.is_match(&f.relative_path))
                            .take(max)
                            .map(|f| Value::String(f.path.to_string_lossy().into_owned()))
                            .collect();
                        Ok(Value::Array(hits))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
            other => Err(format!("SabiCode does not support '{other}' yet")),
        };
        self.exthost_respond(id, result);
    }

    fn exthost_notify(&mut self, method: &str, p: Value) {
        if self.xh_feature_notify(method, &p) || self.webview_notify(method, &p) {
            return;
        }
        match method {
            "registerCommand" => {
                if let Some(id) = p["id"].as_str() {
                    self.xh.commands.insert(id.to_string(), p["extension"].as_str().unwrap_or("").to_string());
                    if !self.commands.contains(id) {
                        // Registered without a `contributes.commands` entry: still runnable via keybindings.
                        self.commands.register(id.to_string(), None, None, |_| Ok(Value::Null));
                    }
                }
            }
            "unregisterCommand" => {
                if let Some(id) = p["id"].as_str() {
                    self.xh.commands.remove(id);
                }
            }
            "statusBarItem" => {
                if let Some(id) = p["id"].as_str() {
                    self.xh.status_items.insert(
                        id.to_string(),
                        ExtStatusItem {
                            text: p["text"].as_str().unwrap_or("").to_string(),
                            tooltip: p["tooltip"].as_str().map(str::to_string),
                            command: p["command"].as_str().map(str::to_string),
                            args: p.get("args").cloned().filter(|a| !a.is_null()),
                            right: p["alignment"] == "right",
                            priority: p["priority"].as_f64().unwrap_or(0.0),
                            visible: p["visible"].as_bool().unwrap_or(false),
                        },
                    );
                }
            }
            "statusBarItemDispose" => {
                if let Some(id) = p["id"].as_str() {
                    self.xh.status_items.remove(id);
                }
            }
            "statusMessage" => self.status_message = p["text"].as_str().unwrap_or("").to_string(),
            "output" => {
                let ch = p["channel"].as_str().unwrap_or("Extension").to_string();
                let text = p["text"].as_str().unwrap_or("");
                match p["op"].as_str().unwrap_or("") {
                    "append" => self.output_append(&ch, text),
                    "replace" | "clear" => {
                        match self.xh.output.iter_mut().find(|(n, _)| *n == ch) {
                            Some((_, t)) => *t = text.to_string(),
                            None => self.xh.output.push((ch.clone(), text.to_string())),
                        }
                    }
                    "show" => {
                        if !self.xh.output.iter().any(|(n, _)| *n == ch) {
                            self.xh.output.push((ch.clone(), String::new()));
                        }
                        self.xh.active_output = Some(ch);
                        self.panel_visible = true;
                        self.active_panel_tab = PanelTab::Output;
                    }
                    "dispose" => self.xh.output.retain(|(n, _)| *n != ch),
                    _ => {}
                }
            }
            "log" => {
                let level = p["level"].as_str().unwrap_or("info").to_string();
                let text = p["text"].as_str().unwrap_or("").to_string();
                self.ext_log(&level, &text);
            }
            "activated" => {
                let id = p["id"].as_str().unwrap_or("");
                match p["error"].as_str() {
                    Some(err) => {
                        self.status_message = format!("Extension '{id}' failed to activate: {err}");
                        self.ext_log("error", &format!("activating {id}: {err}"));
                    }
                    None => {
                        let ms = p["ms"].as_u64().unwrap_or(0);
                        let reason = p["reason"].as_str().unwrap_or("");
                        self.ext_log("info", &format!("activated {id} in {ms}ms ({reason})"));
                    }
                }
            }
            "diagnostics" => {
                let owner = p["owner"].as_str().unwrap_or("extension").to_string();
                let Some(path) = path_from_params(&p) else { return };
                let rel = path.strip_prefix(&self.workspace_root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                let items: Vec<DiagnosticMarker> = p["items"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|d| {
                                let r = d["range"].as_array()?;
                                let n = |i: usize| r.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
                                Some(DiagnosticMarker {
                                    file_path: path.clone(),
                                    relative_path: rel.clone(),
                                    file_name: path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
                                    // vscode.DiagnosticSeverity: Error 0, Warning 1, Information 2, Hint 3.
                                    severity: match d["severity"].as_u64().unwrap_or(0) {
                                        0 => DiagnosticSeverity::Error,
                                        1 => DiagnosticSeverity::Warning,
                                        2 => DiagnosticSeverity::Info,
                                        _ => DiagnosticSeverity::Hint,
                                    },
                                    message: d["message"].as_str().unwrap_or("").to_string(),
                                    source: d["source"].as_str().unwrap_or(&owner).to_string(),
                                    code: d["code"].as_str().map(str::to_string),
                                    line: n(0),
                                    column: n(1),
                                    end_line: n(2),
                                    end_column: n(3),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if items.is_empty() {
                    self.xh.diagnostics.remove(&(owner, path));
                } else {
                    self.xh.diagnostics.insert((owner, path), items);
                }
                self.rebuild_diagnostics();
            }
            "setSelections" => {
                let sels: Vec<[usize; 4]> = p["selections"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| {
                                let s = s.as_array()?;
                                let n = |i: usize| s.get(i).and_then(Value::as_u64).unwrap_or(0) as usize;
                                Some([n(0), n(1), n(2), n(3)])
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(tab) = self.active_tab_mut()
                    && !sels.is_empty()
                {
                    tab.cursors = sels
                        .iter()
                        .map(|s| sabicode_editor::Cursor { anchor: tab.lsp_position_to_char((s[0], s[1])), head: tab.lsp_position_to_char((s[2], s[3])) })
                        .collect();
                    tab.break_undo_group();
                }
            }
            "revealRange" => {
                if let (Some(tab), Some(r)) = (self.active_tab_mut(), p["range"].as_array()) {
                    let line = r.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                    let col = r.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
                    let cursors = tab.cursors.clone();
                    tab.reveal_line_column(line, col);
                    tab.cursors = cursors;
                }
            }
            _ => {}
        }
    }

    /// Problems = language servers + extension diagnostic collections.
    pub fn rebuild_diagnostics(&mut self) {
        let mut all: Vec<DiagnosticMarker> = self
            .lsp_diagnostics
            .values()
            .flatten()
            .chain(self.xh.diagnostics.values().flatten())
            .chain(self.tasks.problems.values().flatten())
            .cloned()
            .collect();
        all.sort_by(|a, b| {
            b.severity
                .cmp(&a.severity)
                .then_with(|| a.relative_path.cmp(&b.relative_path))
                .then(a.line.cmp(&b.line))
        });
        self.lsp_engine.diagnostics = all;
        self.explorer.decorations.invalidate_diagnostics();
    }

    /// Answers a pending extension quick pick / input box with "cancelled".
    pub fn exthost_cancel_quick(&mut self) {
        if let Some(q) = self.xh.quick.take() {
            let req = match q {
                ExtQuickInput::Pick { request, .. } | ExtQuickInput::Input { request, .. } => request,
            };
            self.exthost_respond(req, Ok(Value::Null));
        }
    }

    /// Items of the pending extension quick pick that match the query (index into the original list).
    pub fn exthost_pick_items(&self) -> Vec<(usize, String, String)> {
        let Some(ExtQuickInput::Pick { items, .. }) = &self.xh.quick else {
            return Vec::new();
        };
        let q = self.quick_input_query.trim();
        let mut v: Vec<(i32, usize, String, String)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, (l, d))| {
                if q.is_empty() {
                    return Some((0, i, l.clone(), d.clone()));
                }
                let s = score_fuzzy(l, q, true).score;
                (s > 0).then(|| (s, i, l.clone(), d.clone()))
            })
            .collect();
        if !q.is_empty() {
            v.sort_by(|a, b| b.0.cmp(&a.0));
        }
        v.into_iter().map(|(_, i, l, d)| (i, l, d)).collect()
    }

    /// Enter in the Quick Input while an extension pick / input box is showing.
    pub fn exthost_accept_quick(&mut self) {
        let picked = self.exthost_pick_items();
        let Some(q) = self.xh.quick.take() else { return };
        let (request, value) = match q {
            ExtQuickInput::Pick { request, can_pick_many, .. } => {
                let chosen = picked.get(self.quick_input_selected_idx).map(|(i, ..)| *i);
                let v = match (chosen, can_pick_many) {
                    (Some(i), true) => json!([i]),
                    (Some(i), false) => json!(i),
                    (None, _) => Value::Null,
                };
                (request, v)
            }
            ExtQuickInput::Input { request, .. } => (request, Value::String(self.quick_input_query.clone())),
        };
        self.exthost_respond(request, Ok(value));
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query.clear();
        self.input_focus = InputFocus::Editor;
    }

    /// Clicking a notification button (or the close button: `None`).
    /// Closes notification `idx`, `item` being the button clicked. Returns the command that button runs.
    pub fn exthost_dismiss_notification(&mut self, idx: usize, item: Option<usize>) -> Option<String> {
        if idx >= self.xh.notifications.len() {
            return None;
        }
        let n = self.xh.notifications.remove(idx);
        if let Some(req) = n.request {
            self.exthost_respond(req, Ok(item.map_or(Value::Null, |i| json!(i))));
        }
        item.and_then(|i| n.commands.get(i)).filter(|c| !c.is_empty()).cloned()
    }

    /// Status bar entries contributed by extensions: `(id, item)` sorted like VS Code (priority, then id).
    pub fn ext_status_entries(&self, right: bool) -> Vec<(String, ExtStatusItem)> {
        let mut v: Vec<(String, ExtStatusItem)> = self
            .xh
            .status_items
            .iter()
            .filter(|(_, i)| i.visible && i.right == right && !i.text.is_empty())
            .map(|(k, i)| (k.clone(), i.clone()))
            .collect();
        v.sort_by(|a, b| b.1.priority.partial_cmp(&a.1.priority).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
        v
    }

    pub fn render_icon_label(label: &str) -> gpui::Div {
        div().flex().flex_row().items_center().gap(px(3.0)).children(split_icon_label(label).into_iter().map(|(icon, t)| {
            if icon {
                div().font_family("codicon").text_size(px(14.0)).child(SharedString::from(t))
            } else {
                div().child(SharedString::from(t))
            }
        }))
    }

    pub fn render_ext_status_items(&self, right: bool, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        self.ext_status_entries(right)
            .into_iter()
            .map(|(_, item)| {
                let cmd = item.command.clone();
                let args = item.args.clone();
                Self::render_icon_label(&item.text)
                    .h_full()
                    .px(px(5.0))
                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(c) = &cmd {
                                this.execute_command(c, args.clone(), cx);
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    /// Notification toasts (bottom-right, `notificationsToasts.css`: 450px wide).
    pub fn render_notifications(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.xh.notifications.is_empty() {
            return None;
        }
        let shown: Vec<(usize, ExtNotification)> = self.xh.notifications.iter().cloned().enumerate().rev().take(3).collect();
        Some(
            div()
                .absolute()
                .right(px(12.0))
                .bottom(px(vscode_layout::STATUS_BAR_HEIGHT_PX + 10.0))
                .w(px(450.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(shown.into_iter().rev().map(|(idx, n)| {
                    let (icon, color) = match n.severity.as_str() {
                        "error" => (codicons::ERROR, 0xF14C4C),
                        "warning" => (codicons::WARNING, 0xCCA700),
                        _ => (codicons::INFO, 0x3794FF),
                    };
                    div()
                        .bg(tc(0x202020))
                        .border_1()
                        .border_color(tc(0x454545))
                        .rounded(px(4.0))
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .text_size(px(13.0))
                        .text_color(tc(0xCCCCCC))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(8.0))
                                .child(div().flex_shrink_0().text_color(tc(color)).child(codicon(icon, 16.0)))
                                .child(div().flex_1().min_w(px(0.0)).child(SharedString::from(n.message.clone())))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .cursor_pointer()
                                        .hover(|s| s.text_color(tc(0xFFFFFF)))
                                        .child(codicon(codicons::CLOSE, 14.0))
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.exthost_dismiss_notification(idx, None);
                                                cx.notify();
                                            }),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(div().text_size(px(11.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(if n.source.is_empty() {
                                    String::new()
                                } else {
                                    format!("Source: {}", n.source)
                                })))
                                .child(div().flex().flex_row().gap(px(6.0)).children(n.items.iter().cloned().enumerate().map(|(i, label)| {
                                    div()
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(2.0))
                                        // The first action is the primary button, the others secondary ones.
                                        .bg(if i == 0 { tc(0x0078D4) } else { tk("button.secondaryBackground", 0x313131) })
                                        .text_color(if i == 0 { tk("button.foreground", 0xFFFFFF) } else { tk("button.secondaryForeground", 0xCCCCCC) })
                                        .text_size(px(12.0))
                                        .cursor_pointer()
                                        .child(SharedString::from(label))
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(command) = this.exthost_dismiss_notification(idx, Some(i)) {
                                                    this.execute_command(&command, None, cx);
                                                }
                                                cx.notify();
                                            }),
                                        )
                                }))),
                        )
                })),
        )
    }

    /// OUTPUT panel: channel tabs + the selected channel's text (tail).
    pub fn render_output_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let active = self.xh.active_output.clone();
        let text = active
            .as_ref()
            .and_then(|a| self.xh.output.iter().find(|(n, _)| n == a))
            .map(|(_, t)| t.clone())
            .unwrap_or_default();
        let lines: Vec<String> = text.lines().rev().take(200).map(str::to_string).collect::<Vec<_>>().into_iter().rev().collect();
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(16.0))
                    .py(px(4.0))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .children(self.xh.output.iter().map(|(name, _)| {
                        let sel = active.as_deref() == Some(name.as_str());
                        let n = name.clone();
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(2.0))
                            .bg(if sel { tc(0x04395E) } else { tc(0x2B2B2B) })
                            .text_color(tc(0xCCCCCC))
                            .cursor_pointer()
                            .child(SharedString::from(name.clone()))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.xh.active_output = Some(n.clone());
                                    cx.notify();
                                }),
                            )
                    }))
                    .children(self.xh.output.is_empty().then(|| div().text_color(tc(0x9D9D9D)).child("No output yet."))),
            )
            .child(
                div()
                    .id("output-lines")
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(20.0))
                    .font_family(MONO_FONT)
                    .text_size(px(12.0))
                    .text_color(tc(0xCCCCCC))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .children(lines.into_iter().map(|l| div().whitespace_nowrap().child(SharedString::from(l)))),
            )
    }
}
