//! One debug session, ported from `reference/vscode/src/vs/workbench/contrib/debug/browser/{debugSession,rawDebugSession}.ts`:
//! `initialize` (VS Code's client capabilities) → `launch`/`attach`; on the `initialized` event all breakpoints are
//! sent, then `configurationDone`. `stopped` fetches threads → stack trace → scopes → variables of the first scope.
//! The launch response is not awaited before configuration (debugpy answers it only after `configurationDone`).

use crate::breakpoints::BreakpointStore;
use crate::transport::{AdapterExecutable, DapClient, DapMessage};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Initializing,
    Running,
    Stopped,
    Terminated,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thread {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// 1-based.
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scope {
    pub name: String,
    pub variables_reference: i64,
    pub expensive: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    /// > 0 when the variable has children.
    pub variables_reference: i64,
}

/// Something the UI should react to.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// State / threads / frames / scopes / variables changed.
    Changed,
    Output { category: String, text: String },
    Stopped { reason: String, thread_id: Option<i64>, description: Option<String> },
    /// Adapter asks to run the debuggee in the integrated terminal (`runInTerminal`).
    RunInTerminal { request_seq: i64, title: String, cwd: String, args: Vec<String>, env: HashMap<String, String> },
    /// Breakpoints of a file were (un)verified by the adapter: 1-based lines.
    BreakpointsVerified { path: PathBuf, verified: Vec<usize> },
    /// Answer to [`DebugSession::evaluate`].
    Evaluated { token: u64, result: Result<(String, i64), String> },
    Error(String),
    Terminated,
}

#[derive(Debug, Clone)]
enum Pending {
    Initialize,
    Launch,
    SetBreakpoints(PathBuf),
    ConfigurationDone,
    Threads,
    StackTrace,
    Scopes,
    Variables(i64),
    Evaluate(u64),
    Other,
}

pub struct DebugSession {
    client: DapClient,
    pub name: String,
    pub config: Value,
    pub state: SessionState,
    pub capabilities: Value,
    pub threads: Vec<Thread>,
    pub stopped_thread: Option<i64>,
    pub frames: Vec<StackFrame>,
    pub selected_frame: Option<i64>,
    pub scopes: Vec<Scope>,
    pub variables: HashMap<i64, Vec<Variable>>,
    pending: HashMap<i64, Pending>,
    next_token: u64,
    /// Breakpoints to send once the adapter says `initialized`.
    initial_breakpoints: Vec<(PathBuf, Vec<crate::breakpoints::Breakpoint>)>,
}

/// `IDebugAdapter` client capabilities sent with `initialize` (VS Code's set in `debugSession.ts`).
fn initialize_args(adapter_id: &str) -> Value {
    json!({
        "clientID": "sabicode",
        "clientName": "SabiCode",
        "adapterID": adapter_id,
        "pathFormat": "path",
        "linesStartAt1": true,
        "columnsStartAt1": true,
        "supportsVariableType": true,
        "supportsVariablePaging": true,
        "supportsRunInTerminalRequest": true,
        "locale": "en",
        "supportsProgressReporting": false,
        "supportsInvalidatedEvent": true,
        "supportsMemoryReferences": false,
        "supportsArgsCanBeInterpretedByShell": true,
        "supportsStartDebuggingRequest": false,
        "supportsANSIStyling": true,
    })
}

impl DebugSession {
    /// Starts the adapter and sends `initialize`; `launch`/`attach` follows its response.
    pub fn start(adapter: &AdapterExecutable, config: Value, breakpoints: &BreakpointStore) -> Result<Self, String> {
        let client = DapClient::start(adapter)?;
        let adapter_id = config["type"].as_str().unwrap_or("").to_string();
        let mut s = Self {
            client,
            name: config["name"].as_str().unwrap_or("Debug").to_string(),
            config,
            state: SessionState::Initializing,
            capabilities: Value::Null,
            threads: Vec::new(),
            stopped_thread: None,
            frames: Vec::new(),
            selected_frame: None,
            scopes: Vec::new(),
            variables: HashMap::new(),
            pending: HashMap::new(),
            next_token: 1,
            initial_breakpoints: breakpoints.files().map(|(p, b)| (p.clone(), b.clone())).collect(),
        };
        let seq = s.client.request("initialize", initialize_args(&adapter_id));
        s.pending.insert(seq, Pending::Initialize);
        Ok(s)
    }

    fn send(&mut self, command: &str, args: Value, kind: Pending) -> i64 {
        let seq = self.client.request(command, args);
        self.pending.insert(seq, kind);
        seq
    }

    fn send_breakpoints(&mut self, path: &Path, bps: &[crate::breakpoints::Breakpoint]) {
        let lines: Vec<Value> = bps
            .iter()
            .filter(|b| b.enabled)
            .map(|b| {
                let mut v = json!({ "line": b.line });
                if let Some(c) = &b.condition {
                    v["condition"] = json!(c);
                }
                if let Some(l) = &b.log_message {
                    v["logMessage"] = json!(l);
                }
                v
            })
            .collect();
        self.send(
            "setBreakpoints",
            json!({ "source": { "path": path.to_string_lossy(), "name": path.file_name().map(|n| n.to_string_lossy().into_owned()) }, "breakpoints": lines, "sourceModified": false }),
            Pending::SetBreakpoints(path.to_path_buf()),
        );
    }

    /// Updates the breakpoints of one file during the session.
    pub fn set_breakpoints(&mut self, path: &Path, bps: &[crate::breakpoints::Breakpoint]) {
        if self.state != SessionState::Initializing && self.state != SessionState::Terminated {
            self.send_breakpoints(path, bps);
        } else if self.state == SessionState::Initializing {
            self.initial_breakpoints.retain(|(p, _)| p != path);
            self.initial_breakpoints.push((path.to_path_buf(), bps.to_vec()));
        }
    }

    fn thread_id(&self) -> i64 {
        self.stopped_thread.or_else(|| self.threads.first().map(|t| t.id)).unwrap_or(1)
    }

    fn resume(&mut self, command: &str) {
        let t = self.thread_id();
        self.send(command, json!({ "threadId": t }), Pending::Other);
        self.state = SessionState::Running;
        self.frames.clear();
        self.scopes.clear();
        self.variables.clear();
    }

    pub fn continue_(&mut self) {
        self.resume("continue");
    }
    pub fn step_over(&mut self) {
        self.resume("next");
    }
    pub fn step_into(&mut self) {
        self.resume("stepIn");
    }
    pub fn step_out(&mut self) {
        self.resume("stepOut");
    }
    pub fn pause(&mut self) {
        let t = self.thread_id();
        self.send("pause", json!({ "threadId": t }), Pending::Other);
    }

    /// `disconnect` (terminating a launched debuggee, like VS Code's Stop).
    pub fn stop(&mut self) {
        if self.state == SessionState::Terminated {
            return;
        }
        let terminate = self.config["request"] != "attach";
        self.send("disconnect", json!({ "restart": false, "terminateDebuggee": terminate }), Pending::Other);
    }

    /// Selects a stack frame and loads its scopes.
    pub fn select_frame(&mut self, frame_id: i64) {
        self.selected_frame = Some(frame_id);
        self.scopes.clear();
        self.send("scopes", json!({ "frameId": frame_id }), Pending::Scopes);
    }

    /// Loads the children of a variable / scope.
    pub fn fetch_variables(&mut self, reference: i64) {
        if reference > 0 && !self.variables.contains_key(&reference) {
            self.send("variables", json!({ "variablesReference": reference }), Pending::Variables(reference));
        }
    }

    /// Evaluates an expression in the selected frame (`context`: `repl`, `watch`, `hover`).
    pub fn evaluate(&mut self, expression: &str, context: &str) -> u64 {
        let token = self.next_token;
        self.next_token += 1;
        let mut args = json!({ "expression": expression, "context": context });
        if let Some(f) = self.selected_frame {
            args["frameId"] = json!(f);
        }
        self.send("evaluate", args, Pending::Evaluate(token));
        token
    }

    /// Answers a `runInTerminal` reverse request once the UI started the process.
    pub fn respond_run_in_terminal(&self, request_seq: i64, ok: bool) {
        self.client.respond(request_seq, "runInTerminal", ok, json!({}));
    }

    /// Processes adapter messages (non-blocking).
    pub fn pump(&mut self) -> Vec<SessionEvent> {
        let msgs = self.client.poll();
        self.handle(msgs)
    }

    /// Blocks up to `timeout` for the next message (tests).
    pub fn pump_wait(&mut self, timeout: std::time::Duration) -> Vec<SessionEvent> {
        match self.client.recv_timeout(timeout) {
            Some(m) => {
                let mut msgs = vec![m];
                msgs.extend(self.client.poll());
                self.handle(msgs)
            }
            None => Vec::new(),
        }
    }

    fn handle(&mut self, msgs: Vec<DapMessage>) -> Vec<SessionEvent> {
        let mut out = Vec::new();
        for m in msgs {
            match m {
                DapMessage::Response { request_seq, command, success, message, body } => {
                    let kind = self.pending.remove(&request_seq).unwrap_or(Pending::Other);
                    if !success {
                        let msg = message.unwrap_or_else(|| format!("'{command}' failed"));
                        match kind {
                            Pending::Evaluate(token) => out.push(SessionEvent::Evaluated { token, result: Err(msg) }),
                            Pending::Initialize | Pending::Launch => {
                                out.push(SessionEvent::Error(msg));
                                self.state = SessionState::Terminated;
                                out.push(SessionEvent::Terminated);
                            }
                            _ => out.push(SessionEvent::Error(msg)),
                        }
                        continue;
                    }
                    self.on_response(kind, body, &mut out);
                }
                DapMessage::Event { event, body } => self.on_event(&event, body, &mut out),
                DapMessage::Request { seq, command, arguments } => {
                    if command == "runInTerminal" {
                        out.push(SessionEvent::RunInTerminal {
                            request_seq: seq,
                            title: arguments["title"].as_str().unwrap_or(&self.name).to_string(),
                            cwd: arguments["cwd"].as_str().unwrap_or("").to_string(),
                            args: arguments["args"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
                            env: arguments["env"]
                                .as_object()
                                .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
                                .unwrap_or_default(),
                        });
                    } else {
                        self.client.respond(seq, &command, false, json!({ "error": { "id": 1, "format": format!("'{command}' is not supported") } }));
                    }
                }
                DapMessage::Exited => {
                    if self.state != SessionState::Terminated {
                        self.state = SessionState::Terminated;
                        out.push(SessionEvent::Terminated);
                    }
                }
            }
        }
        out
    }

    fn on_response(&mut self, kind: Pending, body: Value, out: &mut Vec<SessionEvent>) {
        match kind {
            Pending::Initialize => {
                self.capabilities = body;
                let request = if self.config["request"] == "attach" { "attach" } else { "launch" };
                let cfg = self.config.clone();
                self.send(request, cfg, Pending::Launch);
            }
            Pending::Launch => {
                if self.state == SessionState::Initializing {
                    self.state = SessionState::Running;
                }
                out.push(SessionEvent::Changed);
            }
            Pending::SetBreakpoints(path) => {
                let verified = body["breakpoints"]
                    .as_array()
                    .map(|a| a.iter().filter(|b| b["verified"].as_bool().unwrap_or(false)).filter_map(|b| b["line"].as_u64().map(|l| l as usize)).collect())
                    .unwrap_or_default();
                out.push(SessionEvent::BreakpointsVerified { path, verified });
            }
            Pending::ConfigurationDone => {
                if self.state == SessionState::Initializing {
                    self.state = SessionState::Running;
                }
                out.push(SessionEvent::Changed);
            }
            Pending::Threads => {
                self.threads = body["threads"]
                    .as_array()
                    .map(|a| a.iter().map(|t| Thread { id: t["id"].as_i64().unwrap_or(0), name: t["name"].as_str().unwrap_or("").to_string() }).collect())
                    .unwrap_or_default();
                out.push(SessionEvent::Changed);
            }
            Pending::StackTrace => {
                self.frames = body["stackFrames"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|f| StackFrame {
                                id: f["id"].as_i64().unwrap_or(0),
                                name: f["name"].as_str().unwrap_or("").to_string(),
                                path: f["source"]["path"].as_str().map(PathBuf::from),
                                line: f["line"].as_u64().unwrap_or(0) as usize,
                                column: f["column"].as_u64().unwrap_or(0) as usize,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                // Focus the first frame that has source (`DebugService.focusStackFrame`).
                if let Some(f) = self.frames.iter().find(|f| f.path.is_some()).or(self.frames.first()).map(|f| f.id) {
                    self.select_frame(f);
                }
                out.push(SessionEvent::Changed);
            }
            Pending::Scopes => {
                self.scopes = body["scopes"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|s| Scope {
                                name: s["name"].as_str().unwrap_or("").to_string(),
                                variables_reference: s["variablesReference"].as_i64().unwrap_or(0),
                                expensive: s["expensive"].as_bool().unwrap_or(false),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                // Expand the first non-expensive scope (Locals), like the Variables view does.
                if let Some(r) = self.scopes.iter().find(|s| !s.expensive).map(|s| s.variables_reference) {
                    self.fetch_variables(r);
                }
                out.push(SessionEvent::Changed);
            }
            Pending::Variables(reference) => {
                let vars = body["variables"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| Variable {
                                name: v["name"].as_str().unwrap_or("").to_string(),
                                value: v["value"].as_str().unwrap_or("").to_string(),
                                type_name: v["type"].as_str().map(str::to_string),
                                variables_reference: v["variablesReference"].as_i64().unwrap_or(0),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.variables.insert(reference, vars);
                out.push(SessionEvent::Changed);
            }
            Pending::Evaluate(token) => {
                out.push(SessionEvent::Evaluated {
                    token,
                    result: Ok((body["result"].as_str().unwrap_or("").to_string(), body["variablesReference"].as_i64().unwrap_or(0))),
                });
            }
            Pending::Other => {}
        }
    }

    fn on_event(&mut self, event: &str, body: Value, out: &mut Vec<SessionEvent>) {
        match event {
            "initialized" => {
                for (path, bps) in std::mem::take(&mut self.initial_breakpoints) {
                    self.send_breakpoints(&path, &bps);
                }
                if self.capabilities["exceptionBreakpointFilters"].is_array() {
                    self.send("setExceptionBreakpoints", json!({ "filters": [] }), Pending::Other);
                }
                if self.capabilities["supportsConfigurationDoneRequest"].as_bool().unwrap_or(false) {
                    self.send("configurationDone", json!({}), Pending::ConfigurationDone);
                } else {
                    self.state = SessionState::Running;
                }
            }
            "stopped" => {
                self.state = SessionState::Stopped;
                self.stopped_thread = body["threadId"].as_i64().or(self.stopped_thread);
                // Frame ids of the previous stop are invalid now (evaluations must wait for the new stack).
                self.selected_frame = None;
                self.frames.clear();
                self.scopes.clear();
                self.variables.clear();
                self.send("threads", json!({}), Pending::Threads);
                let t = self.thread_id();
                self.send("stackTrace", json!({ "threadId": t, "startFrame": 0, "levels": 20 }), Pending::StackTrace);
                out.push(SessionEvent::Stopped {
                    reason: body["reason"].as_str().unwrap_or("").to_string(),
                    thread_id: body["threadId"].as_i64(),
                    description: body["text"].as_str().or(body["description"].as_str()).map(str::to_string),
                });
            }
            "continued" => {
                self.state = SessionState::Running;
                self.frames.clear();
                self.scopes.clear();
                self.variables.clear();
                out.push(SessionEvent::Changed);
            }
            "output" => {
                let category = body["category"].as_str().unwrap_or("console").to_string();
                if category != "telemetry" {
                    out.push(SessionEvent::Output { category, text: body["output"].as_str().unwrap_or("").to_string() });
                }
            }
            "terminated" => {
                if self.state != SessionState::Terminated {
                    // VS Code disconnects after `terminated` so the adapter can clean up.
                    self.send("disconnect", json!({ "restart": false }), Pending::Other);
                    self.state = SessionState::Terminated;
                    out.push(SessionEvent::Terminated);
                }
            }
            "exited" => out.push(SessionEvent::Output {
                category: "console".into(),
                text: format!("Process exited with code {}\n", body["exitCode"].as_i64().unwrap_or(0)),
            }),
            "thread" => {
                self.send("threads", json!({}), Pending::Threads);
            }
            "breakpoint" => out.push(SessionEvent::Changed),
            _ => {}
        }
    }
}
