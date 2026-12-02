//! Windows Subsystem for Linux (WSL) discovery, UNC path mapping (`\\wsl.localhost\<distro>\...`),
//! and interactive terminal launch helpers.

use std::path::PathBuf;
use std::process::Command;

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

/// One WSL distribution discovered via `wsl.exe -l -v`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslDistro {
    pub name: String,
    pub state: String,
    pub version: u8,
    pub is_default: bool,
}

/// Decodes raw bytes from `wsl.exe -l -v` (which Windows emits as UTF-16LE!) into `WslDistro` entries.
pub fn parse_wsl_list_output(bytes: &[u8]) -> Vec<WslDistro> {
    let text = decode_wsl_text(bytes);
    let mut out = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip header row (`NAME  STATE  VERSION`).
        if idx == 0 && trimmed.to_ascii_uppercase().contains("NAME") && trimmed.to_ascii_uppercase().contains("STATE") {
            continue;
        }
        let (is_default, rest) = match trimmed.strip_prefix('*') {
            Some(r) => (true, r.trim()),
            None => (false, trimmed),
        };
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() >= 3 {
            let version = cols.last().and_then(|v| v.parse::<u8>().ok()).unwrap_or(2);
            let state = cols[cols.len() - 2].to_string();
            let name = cols[..cols.len() - 2].join(" ");
            if !name.is_empty() {
                out.push(WslDistro {
                    name,
                    state,
                    version,
                    is_default,
                });
            }
        }
    }
    out
}

fn decode_wsl_text(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && (bytes.starts_with(&[0xFF, 0xFE]) || bytes.iter().skip(1).step_by(2).take(16).filter(|&&b| b == 0).count() >= 4) {
        let start = if bytes.starts_with(&[0xFF, 0xFE]) { 2 } else { 0 };
        let u16s: Vec<u16> = bytes[start..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Discovers installed WSL distributions on Windows (returns empty on non-Windows platforms).
pub fn discover_wsl_distros() -> Vec<WslDistro> {
    if !cfg!(windows) {
        return Vec::new();
    }
    let Ok(out) = silent_cmd("wsl.exe").args(["-l", "-v"]).output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_wsl_list_output(&out.stdout)
}

/// Resolves the Linux `$HOME` directory inside `distro`.
pub fn wsl_home_dir(distro: &str) -> String {
    if !cfg!(windows) {
        return "/".to_string();
    }
    let Ok(out) = silent_cmd("wsl.exe")
        .args(["-d", distro, "--", "sh", "-lc", "printf %s \"$HOME\""])
        .output()
    else {
        return "/home".to_string();
    };
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.starts_with('/') { s } else { "/home".to_string() }
}

/// Maps `(distro, linux_path)` to the native Windows UNC path `\\wsl.localhost\<distro>\...`
/// (or `\\wsl$\<distro>\...` on older Windows 10 builds).
pub fn wsl_unc_path(distro: &str, linux_path: &str) -> PathBuf {
    let rel = linux_path.trim_start_matches('/').replace('/', "\\");
    let modern = if rel.is_empty() {
        PathBuf::from(format!(r"\\wsl.localhost\{distro}"))
    } else {
        PathBuf::from(format!(r"\\wsl.localhost\{distro}\{rel}"))
    };
    if modern.exists() {
        return modern;
    }
    let legacy = if rel.is_empty() {
        PathBuf::from(format!(r"\\wsl$\{distro}"))
    } else {
        PathBuf::from(format!(r"\\wsl$\{distro}\{rel}"))
    };
    if legacy.exists() {
        legacy
    } else {
        modern
    }
}

/// Builds `(program, args)` to spawn an interactive WSL shell inside SabiCode's Integrated Terminal.
pub fn wsl_terminal_launch(distro: &str, linux_cwd: Option<&str>) -> (String, Vec<String>) {
    let mut args = vec!["-d".to_string(), distro.to_string()];
    if let Some(dir) = linux_cwd.filter(|d| !d.is_empty()) {
        args.push("--cd".into());
        args.push(dir.to_string());
    }
    ("wsl.exe".to_string(), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utf16le_wsl_list_output() {
        let sample = "  NAME            STATE           VERSION\r\n* Ubuntu-24.04    Running         2\r\n  Debian          Stopped         2\r\n";
        let mut utf16_bytes = vec![0xFFu8, 0xFE];
        for u in sample.encode_utf16() {
            utf16_bytes.extend_from_slice(&u.to_le_bytes());
        }
        let distros = parse_wsl_list_output(&utf16_bytes);
        assert_eq!(distros.len(), 2);
        assert_eq!(distros[0].name, "Ubuntu-24.04");
        assert!(distros[0].is_default);
        assert_eq!(distros[0].state, "Running");
        assert_eq!(distros[0].version, 2);
        assert_eq!(distros[1].name, "Debian");
        assert!(!distros[1].is_default);
    }
}
