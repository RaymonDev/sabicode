//! SSH configuration parser (`~/.ssh/config`) and OpenSSH transport helpers.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn silent_cmd(program: &str) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// One host entry parsed from `~/.ssh/config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHostConfig {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
}

/// Concrete SSH target parsed from user input (`user@host`, `host:/srv/app`, `ssh -p 2222 user@host`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub destination: String,
    pub port: Option<u16>,
    pub remote_path: String,
}

impl SshTarget {
    pub fn display_host(&self) -> &str {
        self.destination
            .split_once('@')
            .map(|(_, h)| h)
            .unwrap_or(&self.destination)
    }

    pub fn ssh_base_args(&self) -> Vec<String> {
        let mut args = vec![
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=8".into(),
        ];
        if let Some(p) = self.port {
            args.push("-p".into());
            args.push(p.to_string());
        }
        args.push(self.destination.clone());
        args
    }
}

/// Parses OpenSSH `~/.ssh/config` content into concrete `SshHostConfig` entries.
pub fn parse_ssh_config(text: &str) -> Vec<SshHostConfig> {
    let mut hosts: Vec<SshHostConfig> = Vec::new();
    let mut current_indices: Vec<usize> = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_ascii_whitespace() || c == '=');
        let Some(key) = parts.next().map(|s| s.trim().to_ascii_lowercase()) else {
            continue;
        };
        let val = parts
            .next()
            .map(|s| s.trim().trim_start_matches('=').trim().trim_matches('"'))
            .unwrap_or("");
        if val.is_empty() {
            continue;
        }
        if key == "host" {
            current_indices.clear();
            for pat in val.split_whitespace() {
                if pat.contains('*') || pat.contains('?') || pat.starts_with('!') {
                    continue;
                }
                let idx = hosts.len();
                hosts.push(SshHostConfig {
                    alias: pat.to_string(),
                    hostname: None,
                    user: None,
                    port: None,
                    identity_file: None,
                    proxy_jump: None,
                });
                current_indices.push(idx);
            }
            continue;
        }
        for &idx in &current_indices {
            if let Some(h) = hosts.get_mut(idx) {
                match key.as_str() {
                    "hostname" => h.hostname = Some(val.to_string()),
                    "user" => h.user = Some(val.to_string()),
                    "port" => h.port = val.parse::<u16>().ok(),
                    "identityfile" => h.identity_file = Some(val.to_string()),
                    "proxyjump" => h.proxy_jump = Some(val.to_string()),
                    _ => {}
                }
            }
        }
    }
    hosts
}

/// Reads `~/.ssh/config` from the current user's home directory.
pub fn load_user_ssh_hosts() -> Vec<SshHostConfig> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let Some(cfg_path) = home.map(|h| h.join(".ssh").join("config")) else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(cfg_path) else {
        return Vec::new();
    };
    parse_ssh_config(&text)
}

/// Parses user SSH input like `dev-box`, `alice@10.0.0.5`, `alice@host:/var/www`, or `ssh -p 2222 user@host`.
pub fn parse_ssh_target_input(raw: &str) -> Option<SshTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let mut port: Option<u16> = None;
    let mut dest_raw: Option<&str> = None;
    let mut i = 0;
    if tokens.first().is_some_and(|t| t.eq_ignore_ascii_case("ssh")) {
        i = 1;
    }
    while i < tokens.len() {
        if tokens[i] == "-p" && i + 1 < tokens.len() {
            port = tokens[i + 1].parse::<u16>().ok();
            i += 2;
            continue;
        }
        if !tokens[i].starts_with('-') && dest_raw.is_none() {
            dest_raw = Some(tokens[i]);
        }
        i += 1;
    }
    let dest_str = dest_raw?;
    let (destination, remote_path) = if let Some((h, path)) = dest_str.split_once(':') {
        if path.starts_with('/') || path.starts_with('~') {
            (h.to_string(), path.to_string())
        } else if let Ok(p) = path.parse::<u16>() {
            port = Some(p);
            (h.to_string(), ".".to_string())
        } else {
            (h.to_string(), path.to_string())
        }
    } else {
        (dest_str.to_string(), ".".to_string())
    };
    if destination.is_empty() {
        return None;
    }
    Some(SshTarget {
        destination,
        port,
        remote_path,
    })
}

/// Builds `(program, args)` to launch an interactive SSH shell inside SabiCode's Integrated Terminal.
pub fn ssh_terminal_launch(target: &SshTarget) -> (String, Vec<String>) {
    let mut args = vec!["-t".to_string()];
    if let Some(p) = target.port {
        args.push("-p".into());
        args.push(p.to_string());
    }
    args.push(target.destination.clone());
    if !target.remote_path.is_empty() && target.remote_path != "." {
        let escaped = target.remote_path.replace('\'', "'\\''");
        args.push(format!("cd '{escaped}' && exec ${{SHELL:-/bin/sh}} -l"));
    }
    ("ssh".to_string(), args)
}

/// Pulls a remote SSH directory snapshot into a local mirror folder using `ssh ... tar` so
/// Explorer, Search, TextMate, Diff, and Timeline work with native responsiveness.
pub fn sync_ssh_dir_to_local(target: &SshTarget) -> Result<(PathBuf, String), String> {
    let safe_name: String = target
        .destination
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let mirror = std::env::temp_dir()
        .join("sabicode-remote-ssh")
        .join(safe_name);
    fs::create_dir_all(&mirror).map_err(|e| format!("Could not create mirror folder: {e}"))?;

    // Resolve remote working directory first so we have a canonical absolute path for write-back.
    let mut pwd_args = target.ssh_base_args();
    let cd_part = if target.remote_path.is_empty() || target.remote_path == "." {
        "pwd".to_string()
    } else {
        let esc = target.remote_path.replace('\'', "'\\''");
        format!("cd '{esc}' && pwd")
    };
    pwd_args.push(cd_part);
    let out = silent_cmd("ssh")
        .args(&pwd_args)
        .output()
        .map_err(|e| format!("Failed to invoke ssh: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("SSH connection to {} failed (exit {}).", target.destination, out.status)
        } else {
            stderr
        });
    }
    let resolved_remote = String::from_utf8_lossy(&out.stdout).trim().to_string();

    // Stream a lightweight directory archive (excluding heavy build/git directories) via `tar`.
    let mut tar_args = target.ssh_base_args();
    let esc = resolved_remote.replace('\'', "'\\''");
    tar_args.push(format!(
        "tar -C '{esc}' --exclude=.git --exclude=node_modules --exclude=target -cf - . 2>/dev/null"
    ));
    let tar_out = silent_cmd("ssh").args(&tar_args).output();
    if let Ok(o) = tar_out
        && o.status.success()
        && !o.stdout.is_empty()
        && let Ok(mut child) = silent_cmd("tar")
            .args(["-xf", "-", "-C"])
            .arg(&mirror)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&o.stdout);
        }
        let _ = child.wait();
    }
    Ok((mirror, resolved_remote))
}

/// Writes `content` back to `remote_file` on the SSH host when saving an edited mirrored file.
pub fn write_ssh_file(target: &SshTarget, remote_file: &str, content: &[u8]) -> Result<(), String> {
    let esc = remote_file.replace('\'', "'\\''");
    let dir_part = Path::new(remote_file)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| ".".to_string());
    let esc_dir = dir_part.replace('\'', "'\\''");
    let mut args = target.ssh_base_args();
    args.push(format!("mkdir -p '{esc_dir}' && cat > '{esc}'"));
    let mut child = silent_cmd("ssh")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn ssh: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(content)
            .map_err(|e| format!("Failed to stream file over SSH: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("SSH write error: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_config_and_target_inputs() {
        let cfg = r#"
# Dev hosts
Host *
    ServerAliveInterval 60

Host prod-api staging
    HostName 10.20.30.40
    User deploy
    Port 2222
    IdentityFile ~/.ssh/id_ed25519
    ProxyJump bastion
"#;
        let hosts = parse_ssh_config(cfg);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "prod-api");
        assert_eq!(hosts[0].hostname.as_deref(), Some("10.20.30.40"));
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[1].alias, "staging");

        let t1 = parse_ssh_target_input("ssh -p 2200 alice@box:/srv/app").unwrap();
        assert_eq!(t1.destination, "alice@box");
        assert_eq!(t1.port, Some(2200));
        assert_eq!(t1.remote_path, "/srv/app");

        let t2 = parse_ssh_target_input("prod-api").unwrap();
        assert_eq!(t2.destination, "prod-api");
        assert_eq!(t2.remote_path, ".");
    }
}
