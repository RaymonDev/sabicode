//! Docker Container & DevContainer (`.devcontainer/devcontainer.json`) discovery and transport.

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

/// One running Docker container discovered via `docker ps`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerInfo {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub published_ports: Vec<(u16, u16)>,
}

/// Parsed `.devcontainer/devcontainer.json` specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevContainerConfig {
    pub name: String,
    pub image: Option<String>,
    pub workspace_folder: String,
    pub remote_user: Option<String>,
    pub forward_ports: Vec<u16>,
}

/// Parses `.devcontainer/devcontainer.json` (JSONC) into `DevContainerConfig`.
pub fn parse_devcontainer_json(text: &str) -> Option<DevContainerConfig> {
    let val: serde_json::Value = sabicode_core::parse_jsonc(text).ok()?;
    let obj = val.as_object()?;
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Dev Container")
        .to_string();
    let image = obj.get("image").and_then(|v| v.as_str()).map(String::from);
    let workspace_folder = obj
        .get("workspaceFolder")
        .and_then(|v| v.as_str())
        .unwrap_or("/workspace")
        .to_string();
    let remote_user = obj
        .get("remoteUser")
        .and_then(|v| v.as_str())
        .map(String::from);
    let mut forward_ports = Vec::new();
    if let Some(arr) = obj.get("forwardPorts").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(n) = item.as_u64()
                && let Ok(p) = u16::try_from(n)
            {
                forward_ports.push(p);
            } else if let Some(s) = item.as_str() {
                let port_str = s.rsplit(':').next().unwrap_or(s);
                if let Ok(p) = port_str.parse::<u16>() {
                    forward_ports.push(p);
                }
            }
        }
    }
    Some(DevContainerConfig {
        name,
        image,
        workspace_folder,
        remote_user,
        forward_ports,
    })
}

/// Locates and parses `.devcontainer/devcontainer.json` or `.devcontainer.json` inside `workspace_root`.
pub fn find_devcontainer_config(workspace_root: &Path) -> Option<DevContainerConfig> {
    for rel in [".devcontainer/devcontainer.json", ".devcontainer.json"] {
        let p = workspace_root.join(rel);
        if let Ok(text) = fs::read_to_string(&p)
            && let Some(cfg) = parse_devcontainer_json(&text)
        {
            return Some(cfg);
        }
    }
    None
}

/// Parses Docker's `Ports` column (e.g. `0.0.0.0:8080->80/tcp, [::]:3000->3000/tcp`) into `(host_port, container_port)` pairs.
pub fn parse_docker_port_mappings(ports_col: &str) -> Vec<(u16, u16)> {
    let mut out = Vec::new();
    for entry in ports_col.split(',') {
        let e = entry.trim();
        let Some((left, right)) = e.split_once("->") else {
            continue;
        };
        let host_port = left
            .rsplit(':')
            .next()
            .and_then(|s| s.parse::<u16>().ok());
        let container_port = right
            .split('/')
            .next()
            .and_then(|s| s.parse::<u16>().ok());
        if let (Some(hp), Some(cp)) = (host_port, container_port)
            && !out.contains(&(hp, cp))
        {
            out.push((hp, cp));
        }
    }
    out
}

/// Parses tab-delimited `docker ps --format "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.Ports}}"` output.
pub fn parse_docker_ps_output(raw: &str) -> Vec<ContainerInfo> {
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(5, '\t');
            let id = parts.next()?.trim().to_string();
            let name = parts.next()?.trim().to_string();
            let image = parts.next()?.trim().to_string();
            let status = parts.next()?.trim().to_string();
            let ports_raw = parts.next().unwrap_or("");
            if id.is_empty() {
                return None;
            }
            Some(ContainerInfo {
                id,
                name,
                image,
                status,
                published_ports: parse_docker_port_mappings(ports_raw),
            })
        })
        .collect()
}

/// Lists running Docker containers (returns empty if Docker isn't installed or daemon isn't running).
pub fn discover_running_containers() -> Vec<ContainerInfo> {
    let Ok(out) = silent_cmd("docker")
        .args(["ps", "--format", "{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.Status}}\t{{.Ports}}"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_docker_ps_output(&String::from_utf8_lossy(&out.stdout))
}

/// Builds `(program, args)` for an interactive container shell inside the Integrated Terminal.
pub fn container_terminal_launch(container_id: &str, workdir: Option<&str>) -> (String, Vec<String>) {
    let mut args = vec!["exec".into(), "-it".into()];
    if let Some(w) = workdir.filter(|s| !s.is_empty()) {
        args.push("-w".into());
        args.push(w.to_string());
    }
    args.push(container_id.to_string());
    args.push("sh".into());
    args.push("-c".into());
    args.push("if command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh; fi".into());
    ("docker".to_string(), args)
}

/// Mirrors a container's working directory into a local temp workspace folder for instant browsing/editing.
pub fn sync_container_dir_to_local(container_id: &str, workdir: &str) -> Result<(PathBuf, String), String> {
    let resolved = if workdir.is_empty() {
        let out = silent_cmd("docker")
            .args(["exec", container_id, "pwd"])
            .output()
            .map_err(|e| format!("Failed to invoke docker: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if p.is_empty() { "/".to_string() } else { p }
    } else {
        workdir.to_string()
    };

    let mirror = std::env::temp_dir()
        .join("sabicode-remote-container")
        .join(container_id);
    fs::create_dir_all(&mirror).map_err(|e| format!("Could not create mirror folder: {e}"))?;

    let esc = resolved.replace('\'', "'\\''");
    let tar_out = silent_cmd("docker")
        .args([
            "exec",
            container_id,
            "sh",
            "-c",
            &format!("tar -C '{esc}' --exclude=.git --exclude=node_modules --exclude=target -cf - . 2>/dev/null"),
        ])
        .output();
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
    Ok((mirror, resolved))
}

/// Writes `content` back into `remote_file` inside a running container when saving.
pub fn write_container_file(container_id: &str, remote_file: &str, content: &[u8]) -> Result<(), String> {
    let esc = remote_file.replace('\'', "'\\''");
    let dir_part = Path::new(remote_file)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| "/".to_string());
    let esc_dir = dir_part.replace('\'', "'\\''");
    let mut child = silent_cmd("docker")
        .args([
            "exec",
            "-i",
            container_id,
            "sh",
            "-c",
            &format!("mkdir -p '{esc_dir}' && cat > '{esc}'"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn docker exec: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(content)
            .map_err(|e| format!("Failed to stream file into container: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("docker exec error: {e}"))?;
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
    fn parses_devcontainer_json_and_docker_ps() {
        let jsonc = r#"{
  // Rust DevContainer
  "name": "Rust Dev",
  "image": "mcr.microsoft.com/devcontainers/rust:1",
  "workspaceFolder": "/workspaces/app",
  "remoteUser": "vscode",
  "forwardPorts": [3000, "db:5432"],
}"#;
        let cfg = parse_devcontainer_json(jsonc).unwrap();
        assert_eq!(cfg.name, "Rust Dev");
        assert_eq!(cfg.workspace_folder, "/workspaces/app");
        assert_eq!(cfg.forward_ports, vec![3000, 5432]);

        let ps = "a1b2c3d4\tapi-dev\tnode:20\tUp 2 hours\t0.0.0.0:8080->80/tcp, [::]:3000->3000/tcp\n";
        let list = parse_docker_ps_output(ps);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "api-dev");
        assert_eq!(list[0].published_ports, vec![(8080, 80), (3000, 3000)]);
    }
}
