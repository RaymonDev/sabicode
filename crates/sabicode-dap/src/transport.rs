//! Debug Adapter Protocol transport over stdio (`Content-Length` framing), ported from
//! `reference/vscode/src/vs/workbench/contrib/debug/node/debugAdapter.ts` (`StreamDebugAdapter`,
//! `ExecutableDebugAdapter`) and `common/abstractDebugAdapter.ts`.

use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// How to start a debug adapter (`IDebugAdapterExecutable`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AdapterExecutable {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: HashMap<String, String>,
}

/// A message from the adapter.
#[derive(Debug, Clone, PartialEq)]
pub enum DapMessage {
    Response { request_seq: i64, command: String, success: bool, message: Option<String>, body: Value },
    Event { event: String, body: Value },
    /// Reverse request (`runInTerminal`, `startDebugging`).
    Request { seq: i64, command: String, arguments: Value },
    /// The adapter process ended / closed its output.
    Exited,
}

pub struct DapClient {
    child: Child,
    writer: Arc<Mutex<ChildStdin>>,
    rx: Receiver<DapMessage>,
    seq: AtomicI64,
}

fn trace() -> bool {
    std::env::var_os("SABICODE_DAP_TRACE").is_some()
}

fn read_message(r: &mut impl BufRead) -> Option<Value> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            len = v.trim().parse().ok();
        }
    }
    let mut buf = vec![0; len?];
    r.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

impl DapClient {
    pub fn start(exe: &AdapterExecutable) -> Result<Self, String> {
        let mut cmd = Command::new(&exe.command);
        cmd.args(&exe.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(cwd) = exe.cwd.as_ref().filter(|d| d.is_dir()) {
            cmd.current_dir(cwd);
        }
        cmd.envs(&exe.env);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start debug adapter '{}': {e}", exe.command))?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let stderr = child.stderr.take().ok_or("no stderr")?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let (tx, rx) = channel();
        spawn_reader(stdout, tx.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = tx.send(DapMessage::Event { event: "output".into(), body: json!({ "category": "stderr", "output": format!("{line}\n") }) });
            }
        });
        Ok(Self { child, writer: Arc::new(Mutex::new(stdin)), rx, seq: AtomicI64::new(1) })
    }

    fn write(&self, msg: &Value) {
        if trace() {
            eprintln!("[dap ->] {msg}");
        }
        let body = msg.to_string();
        if let Ok(mut w) = self.writer.lock() {
            let _ = write!(w, "Content-Length: {}\r\n\r\n{}", body.len(), body);
            let _ = w.flush();
        }
    }

    /// Sends a request; returns its `seq` (matched by `request_seq` in the response).
    pub fn request(&self, command: &str, arguments: Value) -> i64 {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.write(&json!({ "seq": seq, "type": "request", "command": command, "arguments": arguments }));
        seq
    }

    /// Answers a reverse request.
    pub fn respond(&self, request_seq: i64, command: &str, success: bool, body: Value) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        self.write(&json!({ "seq": seq, "type": "response", "request_seq": request_seq, "command": command, "success": success, "body": body }));
    }

    pub fn poll(&self) -> Vec<DapMessage> {
        self.rx.try_iter().collect()
    }

    pub fn recv_timeout(&self, t: std::time::Duration) -> Option<DapMessage> {
        self.rx.recv_timeout(t).ok()
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
    }
}

impl Drop for DapClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn spawn_reader(stdout: std::process::ChildStdout, tx: Sender<DapMessage>) {
    std::thread::spawn(move || {
        let mut r = BufReader::new(stdout);
        while let Some(msg) = read_message(&mut r) {
            if trace() {
                eprintln!("[dap <-] {msg}");
            }
            let s = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let out = match msg.get("type").and_then(Value::as_str) {
                Some("response") => DapMessage::Response {
                    request_seq: msg["request_seq"].as_i64().unwrap_or(0),
                    command: s("command"),
                    success: msg["success"].as_bool().unwrap_or(false),
                    message: msg.get("message").and_then(Value::as_str).map(str::to_string),
                    body: msg.get("body").cloned().unwrap_or(Value::Null),
                },
                Some("event") => DapMessage::Event { event: s("event"), body: msg.get("body").cloned().unwrap_or(Value::Null) },
                Some("request") => DapMessage::Request {
                    seq: msg["seq"].as_i64().unwrap_or(0),
                    command: s("command"),
                    arguments: msg.get("arguments").cloned().unwrap_or(Value::Null),
                },
                _ => continue,
            };
            if tx.send(out).is_err() {
                return;
            }
        }
        let _ = tx.send(DapMessage::Exited);
    });
}
