//! One SabiCode for files opened from outside: VS Code's single instance (`window.openFilesInNewWindow: off`,
//! `window.openFoldersInNewWindow: default`). A file opened from the file manager or the command line while
//! SabiCode runs goes to the window that was active last, and a folder that is already open brings its
//! window to the front, instead of a new process starting.
//!
//! Every window (one process each) listens on a loopback port and records it, with a random token, in
//! `<user data>/instances/<pid>.json`. A new launch reads those files, connects to the right window, sends
//! the token and the request as one JSON line and exits when it answers `ok`. Entries of windows that are
//! gone are removed when connecting to them fails.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// What a later launch asks a running window to do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenRequest {
    /// Files to open in editors.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// A folder: only the window that has it open takes the request (it comes to the front).
    #[serde(default)]
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstanceInfo {
    pid: u32,
    port: u16,
    token: String,
    workspace: PathBuf,
    /// When the window was last activated (ms since the Unix epoch).
    active_at: u64,
}

#[derive(Serialize, Deserialize)]
struct Message {
    token: String,
    request: OpenRequest,
}

fn instances_dir() -> Option<PathBuf> {
    crate::paths::user_data_dir().map(|d| d.join("instances"))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn random_token() -> String {
    use std::hash::BuildHasher;
    // `RandomState` is seeded from the OS's random source.
    let a = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    let b = std::collections::hash_map::RandomState::new().hash_one(now_ms());
    format!("{a:016x}{b:016x}")
}

fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_string();
    if cfg!(windows) { norm(a).eq_ignore_ascii_case(&norm(b)) } else { norm(a) == norm(b) }
}

/// This window's entry; it is removed when dropped.
pub struct Registration {
    info: InstanceInfo,
    file: PathBuf,
}

impl Registration {
    /// The window became the active one: later files come here.
    pub fn mark_active(&mut self) {
        self.info.active_at = now_ms();
        let _ = write_info(&self.file, &self.info);
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn write_info(file: &Path, info: &InstanceInfo) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(info).map_err(io::Error::other)?)?;
    std::fs::rename(&tmp, file)
}

/// Starts listening for this window (`workspace`); `on_request` runs on the listener thread.
pub fn register(workspace: &Path, on_request: impl Fn(OpenRequest) + Send + 'static) -> io::Result<Registration> {
    let dir = instances_dir().ok_or_else(|| io::Error::other("no user data folder"))?;
    register_in(&dir, workspace, on_request)
}

fn register_in(dir: &Path, workspace: &Path, on_request: impl Fn(OpenRequest) + Send + 'static) -> io::Result<Registration> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let info = InstanceInfo {
        pid: std::process::id(),
        port: listener.local_addr()?.port(),
        token: random_token(),
        workspace: workspace.to_path_buf(),
        active_at: now_ms(),
    };
    let file = dir.join(format!("{}.json", info.pid));
    write_info(&file, &info)?;
    let token = info.token.clone();
    std::thread::Builder::new().name("sabicode-instance".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            match serde_json::from_str::<Message>(&line) {
                Ok(msg) if msg.token == token => {
                    on_request(msg.request);
                    let _ = (&stream).write_all(b"ok\n");
                }
                _ => {}
            }
        }
    })?;
    Ok(Registration { info, file })
}

/// Hands `request` to a running window: the one with the folder open, or for files the one active last.
/// `before_send` gets that window's process id first (Windows lets it come to the front then). Returns
/// whether a window took the request.
pub fn forward(request: &OpenRequest, before_send: impl Fn(u32)) -> bool {
    instances_dir().is_some_and(|dir| forward_in(&dir, request, before_send))
}

fn forward_in(dir: &Path, request: &OpenRequest, before_send: impl Fn(u32)) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    let mut instances: Vec<(PathBuf, InstanceInfo)> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| {
            let info: InstanceInfo = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
            (info.pid != std::process::id()).then_some((p, info))
        })
        .collect();
    instances.sort_by(|a, b| b.1.active_at.cmp(&a.1.active_at));
    for (file, info) in instances {
        if request.folder.as_deref().is_some_and(|f| !same_path(f, &info.workspace)) {
            continue;
        }
        match send(&info, request, &before_send) {
            Ok(()) => return true,
            // Nobody listens there any more: the window is gone.
            Err(e) if matches!(e.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::TimedOut) => {
                let _ = std::fs::remove_file(&file);
            }
            Err(_) => {}
        }
    }
    false
}

fn send(info: &InstanceInfo, request: &OpenRequest, before_send: &impl Fn(u32)) -> io::Result<()> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, info.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    before_send(info.pid);
    let message = Message { token: info.token.clone(), request: request.clone() };
    let mut line = serde_json::to_string(&message).map_err(io::Error::other)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let mut reply = String::new();
    BufReader::new(&stream).read_line(&mut reply)?;
    if reply.trim() == "ok" { Ok(()) } else { Err(io::Error::other("the window did not take the request")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn requests_reach_the_right_window() {
        let dir = std::env::temp_dir().join(format!("sabicode_instances_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, rx) = mpsc::channel();
        let registration = register_in(&dir, Path::new("/work/a"), move |r| tx.send(r).unwrap()).unwrap();
        // The test process is both ends: the entry is made to look like another process's.
        let other = dir.join("999999.json");
        let mut info = registration.info.clone();
        info.pid = 999_999;
        write_info(&other, &info).unwrap();
        std::fs::remove_file(&registration.file).unwrap();

        let files = OpenRequest { files: vec![PathBuf::from("/x/notes.md")], folder: None };
        let pids = std::cell::RefCell::new(Vec::new());
        assert!(forward_in(&dir, &files, |pid| pids.borrow_mut().push(pid)));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), files);
        assert_eq!(*pids.borrow(), [999_999]);

        // A folder goes only to the window that has it open.
        let folder = OpenRequest { files: vec![], folder: Some(PathBuf::from("/work/b")) };
        assert!(!forward_in(&dir, &folder, |_| {}));
        let folder = OpenRequest { files: vec![], folder: Some(PathBuf::from("/work/a/")) };
        assert!(forward_in(&dir, &folder, |_| {}));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().folder, Some(PathBuf::from("/work/a/")));

        // A stale entry (nobody listening) is removed.
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let dead_port = listener.local_addr().unwrap().port();
        drop(listener);
        let stale = InstanceInfo { pid: 999998, port: dead_port, token: "x".into(), workspace: "/w".into(), active_at: u64::MAX };
        write_info(&dir.join("999998.json"), &stale).unwrap();
        assert!(forward_in(&dir, &files, |_| {}), "the live window still takes it");
        assert!(!dir.join("999998.json").exists());

        // A wrong token gets no answer.
        let mut info: InstanceInfo = serde_json::from_str(&std::fs::read_to_string(&other).unwrap()).unwrap();
        info.token = "wrong".into();
        assert!(send(&info, &files, &|_| {}).is_err());
        drop(registration);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
