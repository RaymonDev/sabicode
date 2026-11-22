//! VS Code extension host bridge (Phase 6). Spawns the Node.js sidecar in `exthost-runtime/` (which
//! exposes the `vscode` module to extensions) and exchanges newline-delimited JSON-RPC with it:
//! `{kind:"req",id,method,params}`, `{kind:"res",id,result|error}`, `{kind:"notify",method,params}`.
//!
//! The Rust side implements the `MainThread*` half (`reference/vscode/src/vs/workbench/api/browser/mainThread*.ts`)
//! in the workbench UI; this crate is the transport and process lifecycle (`extensionHostProcess.ts` +
//! `localProcessExtensionHost.ts`).

use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use sabicode_core::pipe::PipeWriter;
use sabicode_core::wake::WakingSender;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};

/// An extension to load in the host (`IExtensionDescription` subset).
#[derive(Debug, Clone)]
pub struct ExtensionDescription {
    /// `publisher.name`.
    pub id: String,
    pub location: PathBuf,
    /// Raw `package.json`.
    pub manifest: Value,
}

impl ExtensionDescription {
    /// Extensions with code (`main`) need the host; purely declarative ones are handled natively.
    pub fn has_code(&self) -> bool {
        self.manifest.get("main").and_then(Value::as_str).is_some()
    }

    fn to_json(&self) -> Value {
        let display = self
            .manifest
            .get("displayName")
            .and_then(Value::as_str)
            .unwrap_or_else(|| self.manifest.get("name").and_then(Value::as_str).unwrap_or(""));
        json!({
            "id": self.id,
            "location": self.location.to_string_lossy(),
            "manifest": self.manifest,
            "displayName": display,
        })
    }
}

/// A message from the host.
#[derive(Debug, Clone, PartialEq)]
pub enum HostMessage {
    /// The host asks the workbench to do something and waits for [`ExtensionHost::respond`].
    Request { id: u64, method: String, params: Value },
    Notify { method: String, params: Value },
    /// Answer to [`ExtensionHost::request`].
    Response { id: u64, result: Result<Value, String> },
    Exited,
}

/// Finds `node` on `PATH` (`node.exe` on Windows).
pub fn find_node() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["node.exe"] } else { &["node"] };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .flat_map(|d| names.iter().map(move |n| d.join(n)))
        .find(|p| p.is_file())
}

/// `exthost-runtime/` next to the executable (packaged) or in the source tree (`cargo run`).
pub fn runtime_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("exthost-runtime"))),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../exthost-runtime")),
    ];
    candidates.into_iter().flatten().find(|p| p.join("main.js").is_file())
}

/// Init data for the host (`IExtensionHostInitData` subset).
#[derive(Debug, Clone)]
pub struct HostInit {
    pub extensions: Vec<ExtensionDescription>,
    pub workspace_folders: Vec<PathBuf>,
    /// Effective settings, flat dotted keys.
    pub configuration: serde_json::Map<String, Value>,
    /// Root for `globalStorage` / `workspaceStorage` / logs.
    pub storage_dir: PathBuf,
    /// Stable per-workspace id (for `workspaceState`).
    pub workspace_id: String,
    /// Origin of webview documents / resources (`webview.cspSource`, `asWebviewUri`).
    pub webview_origin: String,
}

pub struct ExtensionHost {
    child: Child,
    writer: PipeWriter,
    rx: Receiver<HostMessage>,
    next_id: AtomicU64,
}

fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SABICODE_EXTHOST_TRACE").is_some())
}

impl ExtensionHost {
    /// Starts `node exthost-runtime/main.js` and sends `initialize`.
    pub fn start(init: &HostInit) -> Result<Self, String> {
        let node = find_node().ok_or("Node.js was not found on PATH (needed to run extensions)")?;
        let runtime = runtime_dir().ok_or("exthost-runtime/ was not found")?;
        let mut cmd = Command::new(node);
        cmd.arg(runtime.join("main.js"))
            .current_dir(
                init.workspace_folders
                    .first()
                    .filter(|p| p.is_dir())
                    .cloned()
                    .unwrap_or_else(|| runtime.clone()),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("VSCODE_PID", std::process::id().to_string())
            .env("ELECTRON_RUN_AS_NODE", "1");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("failed to start the extension host: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let (tx, rx) = channel();
        let tx = WakingSender(tx);
        spawn_reader(stdout, tx.clone());
        let err_tx = tx;
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = err_tx.send(HostMessage::Notify {
                    method: "log".into(),
                    params: json!({ "level": "error", "text": line }),
                });
            }
        });
        let host = Self {
            child,
            writer: PipeWriter::new(stdin, "exthost"),
            rx,
            next_id: AtomicU64::new(1),
        };
        let machine_id = format!("{:016x}", fxhash(&init.storage_dir.to_string_lossy()));
        host.request(
            "initialize",
            json!({
                "extensions": init.extensions.iter().map(ExtensionDescription::to_json).collect::<Vec<_>>(),
                "workspaceFolders": init.workspace_folders.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>(),
                "configuration": init.configuration,
                "storageDir": init.storage_dir.to_string_lossy(),
                "workspaceId": init.workspace_id,
                "webviewOrigin": init.webview_origin,
                "machineId": machine_id,
                "sessionId": format!("{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)),
                "productVersion": sabicode_marketplace_version(),
            }),
        );
        Ok(host)
    }

    fn write(&self, msg: &Value) {
        if trace_enabled() {
            eprintln!("[exthost ->] {msg}");
        }
        // Node reads stdin only between JS tasks; the pipe thread keeps a busy host from blocking the UI.
        let mut line = msg.to_string();
        line.push('\n');
        self.writer.write(line.into_bytes());
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.write(&json!({ "kind": "notify", "method": method, "params": params }));
    }

    /// Sends a request; the answer arrives as [`HostMessage::Response`] with the returned id.
    pub fn request(&self, method: &str, params: Value) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.write(&json!({ "kind": "req", "id": id, "method": method, "params": params }));
        id
    }

    pub fn respond(&self, id: u64, result: Result<Value, String>) {
        match result {
            Ok(v) => self.write(&json!({ "kind": "res", "id": id, "result": v })),
            Err(e) => self.write(&json!({ "kind": "res", "id": id, "error": e })),
        }
    }

    /// Messages received since the last call (non-blocking).
    pub fn poll(&self) -> Vec<HostMessage> {
        self.rx.try_iter().collect()
    }

    /// Blocks up to `timeout` for the next message (tests).
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<HostMessage> {
        self.rx.recv_timeout(timeout).ok()
    }

    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Deactivates extensions (`deactivate()`), then kills the process if it does not exit.
    pub fn shutdown(&mut self) {
        if self.is_running() {
            self.request("shutdown", json!({}));
            for _ in 0..40 {
                if !self.is_running() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
        let _ = self.child.kill();
    }
}

impl Drop for ExtensionHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn sabicode_marketplace_version() -> &'static str {
    "1.148.0"
}

fn fxhash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}

fn spawn_reader(stdout: std::process::ChildStdout, tx: WakingSender<HostMessage>) {
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if trace_enabled() {
                eprintln!("[exthost <-] {line}");
            }
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                let _ = tx.send(HostMessage::Notify { method: "log".into(), params: json!({ "level": "info", "text": line }) });
                continue;
            };
            let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("");
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let id = msg.get("id").and_then(Value::as_u64).unwrap_or(0);
            let out = match kind {
                "req" => HostMessage::Request { id, method, params },
                "notify" => HostMessage::Notify { method, params },
                "res" => HostMessage::Response {
                    id,
                    result: match msg.get("error") {
                        Some(e) if !e.is_null() => Err(e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())),
                        _ => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    },
                },
                _ => continue,
            };
            if tx.send(out).is_err() {
                return;
            }
        }
        let _ = tx.send(HostMessage::Exited);
    });
}

/// Decides which extensions to activate for an activation event (port of
/// `ExtensionsActivator.activateByEvent` + `ImplicitActivationEvents`); the host only runs `activate(id)`.
#[derive(Debug, Clone, Default)]
pub struct ActivationPlan {
    /// `(extension id, activation events)`.
    events: Vec<(String, Vec<String>)>,
    activated: std::collections::HashSet<String>,
}

impl ActivationPlan {
    pub fn new(extensions: &[ExtensionDescription]) -> Self {
        Self {
            events: extensions.iter().map(|e| (e.id.clone(), activation_events(&e.manifest))).collect(),
            activated: Default::default(),
        }
    }

    /// Extensions (not yet activated) that `event` activates. `onStartupFinished` also activates `*`.
    /// `workspaceContains` checks each extension's `workspaceContains:<glob>` events with `contains`.
    pub fn take(&mut self, event: &str, contains: &dyn Fn(&str) -> bool) -> Vec<String> {
        let mut out = Vec::new();
        for (id, evs) in &self.events {
            if self.activated.contains(id) {
                continue;
            }
            let hit = evs.iter().any(|ev| {
                ev == event
                    || (event == "onStartupFinished" && ev == "*")
                    || (event == "workspaceContains"
                        && ev.strip_prefix("workspaceContains:").is_some_and(|globs| globs.split(',').any(|g| contains(g.trim()))))
            });
            if hit {
                out.push(id.clone());
            }
        }
        self.activated.extend(out.iter().cloned());
        out
    }
}

/// `vscode.DocumentSelector` entry (`languageSelector.ts` `score`), matched on the workbench side.
#[derive(Debug, Clone)]
pub struct DocumentSelector {
    pub language: Option<String>,
    pub scheme: Option<String>,
    pattern: Option<globset::GlobMatcher>,
    notebook: bool,
}

impl DocumentSelector {
    /// Parses the normalized `[{language, scheme, pattern, base, notebookType}]` sent by the host.
    pub fn parse_list(v: &Value) -> Vec<Self> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|s| {
                        let pattern = s["pattern"].as_str().map(|p| {
                            let p = p.replace('\\', "/");
                            let full = match s["base"].as_str() {
                                Some(base) => format!("{}/{}", base.replace('\\', "/").trim_end_matches('/'), p),
                                None if p.starts_with("**/") || p.starts_with('/') || p.contains(':') => p,
                                None => format!("**/{p}"),
                            };
                            globset::GlobBuilder::new(&full).case_insensitive(true).literal_separator(true).build().map(|g| g.compile_matcher())
                        });
                        Self {
                            language: s["language"].as_str().map(str::to_string),
                            scheme: s["scheme"].as_str().map(str::to_string),
                            pattern: pattern.and_then(Result::ok),
                            notebook: s["notebookType"].is_string(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether a `file:` document with `language` at `path` matches.
    pub fn matches(&self, language: &str, path: &Path) -> bool {
        if self.notebook {
            return false;
        }
        if let Some(l) = &self.language
            && l != "*"
            && l != language
        {
            return false;
        }
        if let Some(s) = &self.scheme
            && s != "*"
            && s != "file"
        {
            return false;
        }
        match &self.pattern {
            Some(m) => m.is_match(path.to_string_lossy().replace('\\', "/")),
            None => true,
        }
    }
}

/// A language feature provider registered by an extension (`MainThreadLanguageFeatures.$register*`).
#[derive(Debug, Clone)]
pub struct ProviderRegistration {
    pub kind: String,
    pub selectors: Vec<DocumentSelector>,
    pub trigger_characters: Vec<String>,
    /// Signature help `retriggerCharacters`.
    pub retrigger_characters: Vec<String>,
    /// `SemanticTokensLegend` of semantic token providers (`{ tokenTypes, tokenModifiers }`).
    pub legend: Value,
    pub extension: String,
}

/// Registered providers, and the selection logic of `LanguageFeatureRegistry.ordered` /
/// `FormattingConflicts` (which providers answer a request for a document).
#[derive(Debug, Clone, Default)]
pub struct ProviderRegistry {
    regs: std::collections::BTreeMap<u64, ProviderRegistration>,
}

impl ProviderRegistry {
    /// Applies `registerProvider` / `unregisterProvider` notifications; returns false for other messages.
    pub fn apply(&mut self, method: &str, params: &Value) -> bool {
        match method {
            "registerProvider" => {
                let Some(handle) = params["handle"].as_u64() else { return true };
                self.regs.insert(
                    handle,
                    ProviderRegistration {
                        kind: params["kind"].as_str().unwrap_or("").to_string(),
                        selectors: DocumentSelector::parse_list(&params["selectors"]),
                        trigger_characters: params["triggerCharacters"]
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default(),
                        retrigger_characters: params["retriggerCharacters"]
                            .as_array()
                            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                            .unwrap_or_default(),
                        legend: params["legend"].clone(),
                        extension: params["extension"].as_str().unwrap_or("").to_string(),
                    },
                );
                true
            }
            "unregisterProvider" => {
                if let Some(h) = params["handle"].as_u64() {
                    self.regs.remove(&h);
                }
                true
            }
            _ => false,
        }
    }

    /// Handles of `kind` providers for the document; with a trigger character only providers that
    /// declared it.
    pub fn select(&self, kind: &str, language: &str, path: &Path, trigger: Option<&str>) -> Vec<u64> {
        self.regs
            .iter()
            .filter(|(_, r)| r.kind == kind && r.selectors.iter().any(|s| s.matches(language, path)))
            .filter(|(_, r)| trigger.is_none_or(|t| r.trigger_characters.iter().any(|c| c == t)))
            .map(|(h, _)| *h)
            .collect()
    }

    /// The document formatter: the extension named by `editor.defaultFormatter`, else the first one.
    pub fn select_formatter(&self, language: &str, path: &Path, preferred: Option<&str>) -> Option<u64> {
        let all = self.select("formatting", language, path, None);
        preferred
            .and_then(|p| all.iter().copied().find(|h| self.regs[h].extension.eq_ignore_ascii_case(p)))
            .or_else(|| all.first().copied())
    }

    /// Trigger characters of completion providers matching the document.
    pub fn completion_triggers(&self, language: &str, path: &Path) -> Vec<char> {
        self.triggers("completion", language, path).0
    }

    /// `(triggerCharacters, retriggerCharacters)` of `kind` providers matching the document.
    pub fn triggers(&self, kind: &str, language: &str, path: &Path) -> (Vec<char>, Vec<char>) {
        let matching = || self.regs.values().filter(move |r| r.kind == kind && r.selectors.iter().any(|s| s.matches(language, path)));
        (
            matching().flat_map(|r| r.trigger_characters.iter().filter_map(|c| c.chars().next())).collect(),
            matching().flat_map(|r| r.retrigger_characters.iter().filter_map(|c| c.chars().next())).collect(),
        )
    }

    pub fn get(&self, handle: u64) -> Option<&ProviderRegistration> {
        self.regs.get(&handle)
    }

    pub fn clear(&mut self) {
        self.regs.clear();
    }
}

/// Activation events of an extension (`ImplicitActivationEvents.readActivationEvents`), used by the
/// workbench to decide when to start the host and which events to forward.
pub fn activation_events(manifest: &Value) -> Vec<String> {
    let mut out: Vec<String> = manifest
        .get("activationEvents")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    if let Some(cmds) = manifest.pointer("/contributes/commands").and_then(Value::as_array) {
        out.extend(cmds.iter().filter_map(|c| c.get("command").and_then(Value::as_str)).map(|c| format!("onCommand:{c}")));
    }
    if let Some(langs) = manifest.pointer("/contributes/languages").and_then(Value::as_array) {
        out.extend(
            langs
                .iter()
                .filter(|l| l.get("configuration").is_some())
                .filter_map(|l| l.get("id").and_then(Value::as_str))
                .map(|l| format!("onLanguage:{l}")),
        );
    }
    if let Some(containers) = manifest.pointer("/contributes/views").and_then(Value::as_object) {
        for views in containers.values().filter_map(Value::as_array) {
            out.extend(views.iter().filter_map(|v| v.get("id").and_then(Value::as_str)).map(|v| format!("onView:{v}")));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn fixture() -> ExtensionDescription {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hello-ext");
        let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap()).unwrap();
        ExtensionDescription { id: "sabicode-test.hello-ext".into(), location: dir, manifest }
    }

    /// Waits for a message matching `pred`, answering host requests with `answer` meanwhile.
    fn wait_for(host: &ExtensionHost, mut pred: impl FnMut(&HostMessage) -> bool, answer: &mut dyn FnMut(&HostMessage) -> Option<(u64, Value)>) -> HostMessage {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let msg = host.recv_timeout(left).expect("timed out waiting for the extension host");
            if pred(&msg) {
                return msg;
            }
            if let Some((id, v)) = answer(&msg) {
                host.respond(id, Ok(v));
            }
        }
    }

    /// Sends a request and returns its result, answering nothing and collecting notifications meanwhile.
    fn call(host: &ExtensionHost, method: &str, params: Value, seen: &mut Vec<(String, Value)>) -> Value {
        let id = host.request(method, params);
        match wait_for(host, |m| matches!(m, HostMessage::Response { id: rid, .. } if *rid == id), &mut |m| {
            if let HostMessage::Notify { method, params } = m {
                seen.push((method.clone(), params.clone()));
            }
            None
        }) {
            HostMessage::Response { result, .. } => result.expect("request failed"),
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_language_features_trees_terminals_scm() {
        if find_node().is_none() {
            return;
        }
        let storage = std::env::temp_dir().join(format!("sabicode_exthost_feat_{}", std::process::id()));
        std::fs::create_dir_all(&storage).unwrap();
        let init = HostInit {
            extensions: vec![fixture()],
            workspace_folders: vec![storage.clone()],
            configuration: serde_json::Map::new(),
            storage_dir: storage.clone(),
            workspace_id: "t".into(),
            webview_origin: String::new(),
        };
        let host = ExtensionHost::start(&init).expect("start");
        let mut seen = Vec::new();
        call(&host, "activate", json!({ "ids": ActivationPlan::new(&[fixture()]).take("*", &|_| false) }), &mut seen);
        let kinds: Vec<String> = seen.iter().filter(|(m, _)| m == "registerProvider").map(|(_, p)| p["kind"].as_str().unwrap().to_string()).collect();
        assert!(kinds.contains(&"completion".into()) && kinds.contains(&"hover".into()) && kinds.contains(&"formatting".into()), "{kinds:?}");
        let completion = seen.iter().find(|(m, p)| m == "registerProvider" && p["kind"] == "completion").unwrap();
        assert_eq!(completion.1["triggerCharacters"], json!(["."]));
        assert!(seen.iter().any(|(m, p)| m == "registerTreeView" && p["viewId"] == "helloTree"));
        let scm = seen.iter().find(|(m, _)| m == "scmUpdate").expect("scm update");
        assert_eq!(scm.1["groups"][0]["label"], "Changes");
        assert_eq!(scm.1["groups"][0]["resources"].as_array().unwrap().len(), 1);

        let mut registry = ProviderRegistry::default();
        for (m, p) in &seen {
            registry.apply(m, p);
        }
        let file = storage.join("a.txt");
        let fs_path = file.to_string_lossy().into_owned();
        host.notify("documentOpened", json!({ "fsPath": fs_path, "languageId": "plaintext", "version": 1, "text": "hi there  \nfoo" }));
        let completion_handles = registry.select("completion", "plaintext", &file, None);
        assert_eq!(completion_handles.len(), 1);
        assert!(registry.select("completion", "plaintext", &file, Some(":")).is_empty(), "trigger characters are per provider");
        assert!(registry.select("completion", "rust", &file, None).is_empty());
        assert_eq!(registry.completion_triggers("plaintext", &file), ['.']);

        let res = call(&host, "provideCompletion", json!({ "fsPath": fs_path, "line": 1, "character": 3, "handles": completion_handles }), &mut seen);
        let item = &res["items"][0];
        assert_eq!(item["label"], "helloWorld");
        assert_eq!(item["insertText"], "hello(${1:x})");
        assert_eq!(item["snippet"], true);

        let hover = call(&host, "provideHover", json!({ "fsPath": fs_path, "line": 0, "character": 1, "handles": registry.select("hover", "plaintext", &file, None) }), &mut seen);
        assert_eq!(hover["contents"], json!(["**hi** says hello"]));

        let edits = call(&host, "provideFormatting", json!({ "fsPath": fs_path, "tabSize": 4, "insertSpaces": true, "handles": registry.select_formatter("plaintext", &file, None).into_iter().collect::<Vec<_>>() }), &mut seen);
        assert_eq!(edits, json!([{ "range": [0, 8, 0, 10], "text": "" }]));

        let roots = call(&host, "getTreeChildren", json!({ "viewId": "helloTree", "handle": null }), &mut seen);
        assert_eq!(roots.as_array().unwrap().len(), 2);
        assert_eq!(roots[0]["label"], "root-a");
        assert_eq!(roots[0]["collapsible"], 1);
        assert_eq!(roots[0]["icon"], "symbol-event");
        assert_eq!(roots[0]["command"]["command"], "hello.say");
        let kids = call(&host, "getTreeChildren", json!({ "viewId": "helloTree", "handle": roots[0]["handle"] }), &mut seen);
        assert_eq!(kids[0]["label"], "child-1");

        seen.clear();
        let name = call(&host, "executeCommand", json!({ "id": "hello.term", "args": [] }), &mut seen);
        assert_eq!(name, json!("Hello Term"));
        let created = seen.iter().find(|(m, _)| m == "createTerminal").expect("createTerminal");
        assert_eq!(created.1["name"], "Hello Term");
        assert!(seen.iter().any(|(m, p)| m == "terminalSendText" && p["text"] == "echo hi\r"));

        drop(host);
        let _ = std::fs::remove_dir_all(&storage);
    }

    #[test]
    fn test_esm_extension_imports_vscode() {
        if find_node().is_none() {
            return;
        }
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/esm-ext");
        let manifest: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("package.json")).unwrap()).unwrap();
        let ext = ExtensionDescription { id: "sabicode-test.esm-ext".into(), location: dir, manifest };
        let storage = std::env::temp_dir().join(format!("sabicode_exthost_esm_{}", std::process::id()));
        let init = HostInit {
            extensions: vec![ext.clone()],
            workspace_folders: vec![],
            configuration: serde_json::Map::new(),
            storage_dir: storage.clone(),
            workspace_id: "esm".into(),
            webview_origin: String::new(),
        };
        let host = ExtensionHost::start(&init).expect("start");
        let mut plan = ActivationPlan::new(&[ext]);
        let mut seen = Vec::new();
        call(&host, "activate", json!({ "ids": plan.take("onCommand:esm.hi", &|_| false) }), &mut seen);
        assert!(!seen.iter().any(|(m, p)| m == "activated" && p.get("error").is_some_and(|e| !e.is_null())), "{seen:?}");
        let id = host.request("executeCommand", json!({ "id": "esm.hi", "args": [] }));
        let mut message = None;
        wait_for(&host, |m| matches!(m, HostMessage::Response { id: r, .. } if *r == id), &mut |m| match m {
            HostMessage::Request { id, method, params } if method == "showMessage" => {
                message = params["message"].as_str().map(str::to_string);
                Some((*id, json!(0)))
            }
            _ => None,
        });
        assert_eq!(message.as_deref(), Some("esm 1.148.0 file"));
        drop(host);
        let _ = std::fs::remove_dir_all(&storage);
    }

    #[test]
    fn test_extension_host_end_to_end() {
        if find_node().is_none() {
            eprintln!("node not installed; skipping");
            return;
        }
        let storage = std::env::temp_dir().join(format!("sabicode_exthost_{}", std::process::id()));
        let mut config = serde_json::Map::new();
        config.insert("hello.greeting".into(), json!("Howdy"));
        let init = HostInit {
            extensions: vec![fixture()],
            workspace_folders: vec![storage.clone()],
            configuration: config,
            storage_dir: storage.clone(),
            workspace_id: "test".into(),
            webview_origin: String::new(),
        };
        let host = ExtensionHost::start(&init).expect("start host");
        let mut no_answer = |_: &HostMessage| None;
        wait_for(&host, |m| matches!(m, HostMessage::Response { id: 1, result: Ok(_) }), &mut no_answer);

        // `*` activation registers the command, creates a status bar item and an output channel.
        let act = host.request("activate", json!({ "ids": ["sabicode-test.hello-ext"] }));
        let mut status = None;
        let mut output = String::new();
        wait_for(&host, |m| matches!(m, HostMessage::Response { id, .. } if *id == act), &mut |m| {
            match m {
                HostMessage::Notify { method, params } if method == "statusBarItem" => status = Some(params.clone()),
                HostMessage::Notify { method, params } if method == "output" => output.push_str(params["text"].as_str().unwrap_or("")),
                _ => {}
            }
            None
        });
        let status = status.expect("status bar item");
        assert_eq!(status["text"], "$(smiley) Hello");
        assert_eq!(status["command"], "hello.say");
        assert!(output.contains("activated with greeting Howdy"), "{output}");

        // Command -> showInformationMessage with items; the chosen item comes back to the command.
        let run = host.request("executeCommand", json!({ "id": "hello.say", "args": [] }));
        let mut asked = None;
        let res = wait_for(&host, |m| matches!(m, HostMessage::Response { id, .. } if *id == run), &mut |m| match m {
            HostMessage::Request { id, method, params } if method == "showMessage" => {
                asked = Some(params.clone());
                Some((*id, json!(1)))
            }
            _ => None,
        });
        let asked = asked.expect("showMessage");
        assert_eq!(asked["message"], "Howdy from SabiCode!");
        assert_eq!(asked["items"], json!(["One", "Two"]));
        assert_eq!(res, HostMessage::Response { id: run, result: Ok(json!("Two")) });

        // Documents + editor edits: uppercase the selection through `editor.edit`.
        let file = storage.join("a.txt");
        host.notify("documentOpened", json!({ "fsPath": file.to_string_lossy(), "languageId": "plaintext", "version": 1, "text": "hello world" }));
        host.notify("activeEditorChanged", json!({ "fsPath": file.to_string_lossy(), "selections": [[0, 0, 0, 5]] }));
        let up = host.request("executeCommand", json!({ "id": "hello.upper", "args": [] }));
        let mut edits = None;
        wait_for(&host, |m| matches!(m, HostMessage::Response { id, .. } if *id == up), &mut |m| match m {
            HostMessage::Request { id, method, params } if method == "applyEdits" => {
                edits = Some(params["edits"].clone());
                Some((*id, json!(true)))
            }
            _ => None,
        });
        assert_eq!(edits.expect("applyEdits"), json!([{ "range": [0, 0, 0, 5], "text": "HELLO" }]));

        // Built-in commands called by extensions go to the workbench.
        let ws = host.request("executeCommand", json!({ "id": "hello.builtin", "args": [] }));
        let mut called = None;
        wait_for(&host, |m| matches!(m, HostMessage::Response { id, .. } if *id == ws), &mut |m| match m {
            HostMessage::Request { id, method, params } if method == "executeCommand" => {
                called = Some(params["id"].clone());
                Some((*id, Value::Null))
            }
            _ => None,
        });
        assert_eq!(called, Some(json!("workbench.action.toggleSidebarVisibility")));

        drop(host);
        let _ = std::fs::remove_dir_all(&storage);
    }

    #[test]
    fn test_activation_plan_and_selectors() {
        let ext = |id: &str, m: Value| ExtensionDescription { id: id.into(), location: PathBuf::new(), manifest: m };
        let exts = [
            ext("a.star", json!({ "main": "x", "activationEvents": ["*"] })),
            ext("b.cmd", json!({ "main": "x", "contributes": { "commands": [{ "command": "b.run" }] } })),
            ext("c.ws", json!({ "main": "x", "activationEvents": ["workspaceContains:**/Cargo.toml"] })),
            ext("d.view", json!({ "main": "x", "contributes": { "views": { "explorer": [{ "id": "d.tree" }] } } })),
        ];
        let mut plan = ActivationPlan::new(&exts);
        assert_eq!(plan.take("onCommand:b.run", &|_| false), ["b.cmd"]);
        assert!(plan.take("onCommand:b.run", &|_| false).is_empty(), "activated once");
        assert_eq!(plan.take("onStartupFinished", &|_| false), ["a.star"]);
        assert_eq!(plan.take("workspaceContains", &|g| g == "**/Cargo.toml"), ["c.ws"]);
        assert_eq!(plan.take("onView:d.tree", &|_| false), ["d.view"]);

        let sels = DocumentSelector::parse_list(&json!([{ "language": "javascript" }, { "pattern": "**/*.md" }, { "scheme": "untitled", "language": "rust" }]));
        assert!(sels[0].matches("javascript", Path::new("C:/w/a.js")));
        assert!(!sels[0].matches("typescript", Path::new("C:/w/a.ts")));
        assert!(sels[1].matches("markdown", Path::new(r"C:\w\docs\README.md")));
        assert!(!sels[2].matches("rust", Path::new("C:/w/main.rs")), "untitled scheme only");
        let based = DocumentSelector::parse_list(&json!([{ "pattern": "*.txt", "base": r"C:\w" }]));
        assert!(based[0].matches("plaintext", Path::new(r"C:\w\a.txt")));
        assert!(!based[0].matches("plaintext", Path::new(r"C:\other\a.txt")));
    }
}
