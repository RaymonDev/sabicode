//! Port Forwarding (`TunnelManager`) and automatic port detection, ported from
//! `reference/vscode/src/vs/workbench/services/remote/common/tunnelModel.ts` and
//! `src/vs/platform/tunnel/common/tunnel.ts`.
//!
//! Supports:
//! - Automatic port detection from terminal output (`localhost:3000`, `127.0.0.1:5173`, `Listening on port 8080`)
//! - OS listening port scanning (`netstat -ano` on Windows, `ss -tln` / `lsof` on Unix)
//! - Real SSH port forwarding (`ssh -N -L 127.0.0.1:<local>:127.0.0.1:<remote> <host>`)
//! - Pure-Rust local TCP proxy (`TcpListener`) when binding a distinct local port (`8080:3000`)

use std::collections::HashMap;
use std::io;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use crate::ssh::SshTarget;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortOrigin {
    Manual,
    AutoDetected,
    DevContainer,
    ContainerPublished,
}

impl PortOrigin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Manual => "User Forwarded",
            Self::AutoDetected => "Auto Forwarded",
            Self::DevContainer => "Dev Container",
            Self::ContainerPublished => "Container Port",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortVisibility {
    Private,
    Public,
}

impl PortVisibility {
    pub fn label(self) -> &'static str {
        match self {
            Self::Private => "Private",
            Self::Public => "Public",
        }
    }
}

/// One row in the VS Code **PORTS** panel (`tunnelView.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedPort {
    pub remote_port: u16,
    pub local_port: u16,
    pub local_address: String,
    pub label: String,
    pub process_name: String,
    pub origin: PortOrigin,
    pub visibility: PortVisibility,
    pub active: bool,
}

enum ActiveTunnel {
    SshChild(Child),
    TcpProxy(Arc<AtomicBool>),
    Passive,
}

impl ActiveTunnel {
    fn stop(&mut self) {
        match self {
            Self::SshChild(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
            Self::TcpProxy(flag) => {
                flag.store(true, Ordering::Relaxed);
            }
            Self::Passive => {}
        }
    }
}

/// Parses user port forwarding specs like `"3000"` (`local=3000, remote=3000`) or `"8080:3000"` (`local=8080, remote=3000`).
pub fn parse_port_forward_spec(input: &str) -> Option<(u16, u16)> {
    let trimmed = input.trim();
    if let Some((l, r)) = trimmed.split_once(':') {
        let lp = l.trim().parse::<u16>().ok()?;
        let rp = r.trim().parse::<u16>().ok()?;
        (lp > 0 && rp > 0).then_some((lp, rp))
    } else {
        let p = trimmed.parse::<u16>().ok()?;
        (p > 0).then_some((p, p))
    }
}

/// Extracts candidate listening ports from terminal output lines (matching VS Code's auto-forward heuristics).
pub fn detect_ports_in_text(text: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    let push_port = |ports: &mut Vec<u16>, slice: &str| {
        let digits: String = slice.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() >= 2
            && digits.len() <= 5
            && let Ok(p) = digits.parse::<u16>()
            && p >= 80
            && !ports.contains(&p)
        {
            ports.push(p);
        }
    };

    // Match host:port patterns (`localhost:3000`, `127.0.0.1:5173`, `0.0.0.0:8080`, `[::]:8000`, `[::1]:4000`).
    for needle in ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::]:", "[::1]:"] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(needle) {
            let after = search_from + rel + needle.len();
            push_port(&mut ports, &lower[after..]);
            search_from = after;
        }
    }

    // Match prose patterns (`listening on port 3000`, `listening on :8080`, `started on port 5173`).
    for needle in ["listening on port ", "listening at port ", "running on port ", "server on port ", "listening on :"] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(needle) {
            let after = search_from + rel + needle.len();
            let rest = lower[after..].trim_start();
            push_port(&mut ports, rest);
            search_from = after;
        }
    }

    let _ = bytes;
    ports
}

/// Probes currently listening TCP ports on the local machine (`netstat -ano` on Windows, `ss -tln` on Linux/macOS).
pub fn probe_local_listening_ports() -> Vec<(u16, String)> {
    let mut found = Vec::new();
    #[cfg(windows)]
    {
        let mut cmd = Command::new("netstat");
        cmd.args(["-ano", "-p", "TCP"]).creation_flags(CREATE_NO_WINDOW);
        if let Ok(out) = cmd.output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if !line.contains("LISTENING") {
                    continue;
                }
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 5
                    && let Some(port_str) = cols[1].rsplit(':').next()
                    && let Ok(port) = port_str.parse::<u16>()
                    && port >= 1024
                    && !found.iter().any(|(p, _)| *p == port)
                {
                    found.push((port, format!("PID {}", cols[4])));
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(out) = Command::new("ss").args(["-tln"]).output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines().skip(1) {
                let cols: Vec<&str> = line.split_whitespace().collect();
                if cols.len() >= 4
                    && let Some(port_str) = cols[3].rsplit(':').next()
                    && let Ok(port) = port_str.parse::<u16>()
                    && port >= 1024
                    && !found.iter().any(|(p, _)| *p == port)
                {
                    found.push((port, "local".into()));
                }
            }
        }
    }
    found.sort_by_key(|(p, _)| *p);
    found.truncate(32);
    found
}

/// Manages active forwarded ports, SSH `-L` tunnels, and pure-Rust local TCP relays.
#[derive(Default)]
pub struct TunnelManager {
    pub ports: Vec<ForwardedPort>,
    active: HashMap<u16, ActiveTunnel>,
}

impl TunnelManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forwards `remote_port` to `local_port`. Uses `ssh -N -L` when `ssh_target` is `Some`,
    /// a pure-Rust `TcpListener` relay when `local_port != remote_port`, or tracks a direct local port.
    pub fn forward_port(
        &mut self,
        local_port: u16,
        remote_port: u16,
        label: String,
        process_name: String,
        origin: PortOrigin,
        ssh_target: Option<&SshTarget>,
    ) -> Result<&ForwardedPort, String> {
        if let Some(existing) = self.ports.iter().position(|p| p.remote_port == remote_port) {
            return Ok(&self.ports[existing]);
        }

        let tunnel = if let Some(target) = ssh_target {
            let mut cmd = Command::new("ssh");
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            cmd.args([
                "-N",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "BatchMode=yes",
                "-L",
                &format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"),
            ]);
            if let Some(p) = target.port {
                cmd.args(["-p", &p.to_string()]);
            }
            cmd.arg(&target.destination)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let child = cmd
                .spawn()
                .map_err(|e| format!("Failed to start SSH tunnel on port {local_port}: {e}"))?;
            ActiveTunnel::SshChild(child)
        } else if local_port != remote_port {
            let stop = spawn_tcp_relay(local_port, remote_port)?;
            ActiveTunnel::TcpProxy(stop)
        } else {
            ActiveTunnel::Passive
        };

        self.active.insert(remote_port, tunnel);
        self.ports.push(ForwardedPort {
            remote_port,
            local_port,
            local_address: format!("http://localhost:{local_port}"),
            label,
            process_name,
            origin,
            visibility: PortVisibility::Private,
            active: true,
        });
        self.ports.sort_by_key(|p| p.remote_port);
        let pos = self
            .ports
            .iter()
            .position(|p| p.remote_port == remote_port)
            .unwrap();
        Ok(&self.ports[pos])
    }

    /// Stops and removes forwarding for `remote_port`.
    pub fn stop_port(&mut self, remote_port: u16) -> bool {
        if let Some(mut t) = self.active.remove(&remote_port) {
            t.stop();
        }
        let before = self.ports.len();
        self.ports.retain(|p| p.remote_port != remote_port);
        self.ports.len() != before
    }

    /// Records auto-detected ports without overwriting user-forwarded entries. Returns how many were newly added.
    pub fn record_detected_ports(
        &mut self,
        detected: &[(u16, String)],
        origin: PortOrigin,
        ssh_target: Option<&SshTarget>,
    ) -> usize {
        let mut added = 0;
        for (port, proc_name) in detected {
            if self.ports.iter().any(|p| p.remote_port == *port) {
                continue;
            }
            if self
                .forward_port(*port, *port, String::new(), proc_name.clone(), origin, ssh_target)
                .is_ok()
            {
                added += 1;
            }
        }
        added
    }

    pub fn toggle_visibility(&mut self, remote_port: u16) {
        if let Some(p) = self.ports.iter_mut().find(|p| p.remote_port == remote_port) {
            p.visibility = match p.visibility {
                PortVisibility::Private => PortVisibility::Public,
                PortVisibility::Public => PortVisibility::Private,
            };
        }
    }

    pub fn stop_all(&mut self) {
        for (_, mut t) in self.active.drain() {
            t.stop();
        }
        self.ports.clear();
    }
}

impl Drop for TunnelManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Spawns a clean, stoppable pure-Rust TCP port forwarder (`127.0.0.1:local_port -> 127.0.0.1:remote_port`).
fn spawn_tcp_relay(local_port: u16, remote_port: u16) -> Result<Arc<AtomicBool>, String> {
    let listener = TcpListener::bind(("127.0.0.1", local_port))
        .map_err(|e| format!("Could not bind local port {local_port}: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("Could not configure listener: {e}"))?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    thread::spawn(move || {
        while !stop_bg.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((client, _)) => {
                    let _ = client.set_nonblocking(false);
                    thread::spawn(move || {
                        if let Ok(upstream) = TcpStream::connect(("127.0.0.1", remote_port)) {
                            let (Ok(mut c_in), Ok(mut u_out)) = (client.try_clone(), upstream.try_clone()) else {
                                return;
                            };
                            let (mut u_in, mut c_out) = (upstream, client);
                            let t1 = thread::spawn(move || {
                                let _ = io::copy(&mut c_in, &mut u_out);
                                let _ = u_out.shutdown(std::net::Shutdown::Write);
                            });
                            let _ = io::copy(&mut u_in, &mut c_out);
                            let _ = c_out.shutdown(std::net::Shutdown::Write);
                            let _ = t1.join();
                        }
                    });
                }
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(40));
                }
                Err(_) => break,
            }
        }
    });
    Ok(stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_ports_from_dev_server_output_and_parses_specs() {
        let log = "  VITE v5.4.0  ready in 140 ms\n  ➜  Local:   http://localhost:5173/\n  API listening on port 8080\n  Metrics at http://127.0.0.1:9090/metrics\n";
        let ports = detect_ports_in_text(log);
        assert_eq!(ports, vec![5173, 9090, 8080]);

        assert_eq!(parse_port_forward_spec("3000"), Some((3000, 3000)));
        assert_eq!(parse_port_forward_spec("8080:3000"), Some((8080, 3000)));
        assert_eq!(parse_port_forward_spec("bad"), None);
    }

    #[test]
    fn tcp_relay_forwards_bytes_and_stops_cleanly() {
        let backend = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let backend_port = backend.local_addr().unwrap().port();
        let probe = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let local_port = probe.local_addr().unwrap().port();
        drop(probe);

        let bg = thread::spawn(move || {
            if let Ok((mut s, _)) = backend.accept() {
                use std::io::Write;
                let _ = s.write_all(b"pong");
            }
        });

        let mut mgr = TunnelManager::new();
        mgr.forward_port(
            local_port,
            backend_port,
            "Test".into(),
            "test-srv".into(),
            PortOrigin::Manual,
            None,
        )
        .unwrap();

        let mut client = TcpStream::connect(("127.0.0.1", local_port)).unwrap();
        let mut buf = Vec::new();
        io::Read::read_to_end(&mut client, &mut buf).unwrap();
        assert_eq!(&buf, b"pong");

        assert!(mgr.stop_port(backend_port));
        assert!(mgr.ports.is_empty());
        let _ = bg.join();
    }
}
