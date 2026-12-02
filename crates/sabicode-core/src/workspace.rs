//! Multi-Root `.code-workspace` file loader and writer, ported from
//! `reference/vscode/src/vs/platform/workspaces/common/workspaces.ts`.
//!
//! Format:
//! ```jsonc
//! {
//!   "folders": [
//!     { "path": "frontend", "name": "Frontend" },
//!     { "path": "../backend" }
//!   ],
//!   "settings": {
//!     "editor.tabSize": 2
//!   }
//! }
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// One root folder in a single-root or multi-root workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceFolder {
    pub path: PathBuf,
    pub name: String,
}

impl WorkspaceFolder {
    pub fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        Self { path, name }
    }
}

/// Parsed contents of a VS Code `.code-workspace` file.
#[derive(Debug, Clone)]
pub struct CodeWorkspaceFile {
    pub file_path: PathBuf,
    pub folders: Vec<WorkspaceFolder>,
    pub settings: Value,
}

#[derive(Debug, Deserialize, Serialize)]
struct RawWorkspaceFolder {
    path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawCodeWorkspace {
    #[serde(default)]
    folders: Vec<RawWorkspaceFolder>,
    #[serde(default)]
    settings: Option<Value>,
}

/// Returns `true` if `path` has the `.code-workspace` extension (case-insensitive).
pub fn is_code_workspace_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("code-workspace"))
}

/// Normalizes `.` and `..` path components lexically without requiring the target to exist.
fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp.as_os_str());
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Loads and parses a VS Code `.code-workspace` JSONC file, resolving relative folder paths
/// against the `.code-workspace` file's parent directory.
pub fn load_code_workspace(file_path: &Path) -> io::Result<CodeWorkspaceFile> {
    let raw_text = fs::read_to_string(file_path)?;
    let parsed: RawCodeWorkspace = crate::parse_jsonc(&raw_text)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid .code-workspace: {e}")))?;
    let base_dir = file_path.parent().unwrap_or_else(|| Path::new("."));
    let mut folders = Vec::new();
    for entry in parsed.folders {
        let p = Path::new(&entry.path);
        let resolved = if p.is_absolute() {
            normalize_lexical(p)
        } else {
            normalize_lexical(&base_dir.join(p))
        };
        let resolved = fs::canonicalize(&resolved).unwrap_or(resolved);
        // Strip Windows `\\?\` prefix if `canonicalize` added it so paths match user/dialog paths cleanly.
        let clean = strip_verbatim_prefix(resolved);
        let mut wf = WorkspaceFolder::from_path(clean);
        if let Some(custom_name) = entry.name.filter(|n| !n.trim().is_empty()) {
            wf.name = custom_name;
        }
        if !folders.iter().any(|existing: &WorkspaceFolder| existing.path == wf.path) {
            folders.push(wf);
        }
    }
    let settings = parsed
        .settings
        .unwrap_or_else(|| Value::Object(Map::new()));
    Ok(CodeWorkspaceFile {
        file_path: file_path.to_path_buf(),
        folders,
        settings,
    })
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str()
            && let Some(rest) = s.strip_prefix(r"\\?\")
            && !rest.starts_with("UNC\\")
        {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Writes `folders` to a `.code-workspace` file, storing relative paths when folders live inside the
/// workspace file's directory. `template` is the workspace file whose other content is kept (the file
/// itself when adding or removing a folder, the current workspace for Save Workspace As): only its
/// `folders` property is replaced, so comments, `settings`, `launch`, `tasks` and `extensions` survive
/// (`jsonc-parser` `modify()` in `workspaceEditingService.ts`). A template that does not parse is never
/// overwritten. Without a template the file gets `folders` and empty `settings`.
pub fn save_code_workspace(file_path: &Path, folders: &[WorkspaceFolder], template: Option<&Path>) -> io::Result<()> {
    let base_dir = file_path.parent().unwrap_or_else(|| Path::new("."));
    let raw_folders: Vec<RawWorkspaceFolder> = folders
        .iter()
        .map(|f| {
            let stored = f
                .path
                .strip_prefix(base_dir)
                .ok()
                .map(|rel| {
                    let s = rel.to_string_lossy().replace('\\', "/");
                    if s.is_empty() { ".".to_string() } else { s }
                })
                .unwrap_or_else(|| f.path.to_string_lossy().into_owned());
            let default_name = f.path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let custom_name = (f.name != default_name && !f.name.is_empty()).then(|| f.name.clone());
            RawWorkspaceFolder { path: stored, name: custom_name }
        })
        .collect();
    let base = match template.filter(|p| p.is_file()) {
        Some(p) => Some(fs::read_to_string(p)?),
        None => None,
    };
    let body = match base {
        Some(text) => {
            crate::parse_jsonc::<Value>(&text).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("the workspace file does not parse, so it was not changed: {e}"))
            })?;
            let folders_val = serde_json::to_value(&raw_folders).map_err(|e| io::Error::other(e.to_string()))?;
            crate::jsonc::set_jsonc_property_formatted(&text, "folders", &folders_val)
        }
        None => {
            let doc = json!({ "folders": raw_folders, "settings": {} });
            let pretty = serde_json::to_string_pretty(&doc).map_err(|e| io::Error::other(e.to_string()))?;
            format!("{pretty}\n")
        }
    };
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(file_path, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_workspace_round_trip_with_relative_paths_and_comments() {
        let root = std::env::temp_dir().join(format!("sabicode_ws_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let a = root.join("frontend");
        let b = root.join("backend");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();

        let ws_file = root.join("app.code-workspace");
        assert!(is_code_workspace_file(&ws_file));
        fs::write(
            &ws_file,
            r#"{
  // Multi-root workspace
  "folders": [
    { "path": "frontend", "name": "Web UI" },
    { "path": "backend" },
  ],
  "settings": { "editor.tabSize": 2 }
}"#,
        )
        .unwrap();

        let loaded = load_code_workspace(&ws_file).unwrap();
        assert_eq!(loaded.folders.len(), 2);
        assert_eq!(loaded.folders[0].name, "Web UI");
        assert_eq!(loaded.folders[1].name, "backend");
        assert_eq!(loaded.settings.get("editor.tabSize").and_then(Value::as_u64), Some(2));

        let saved_file = root.join("saved.code-workspace");
        save_code_workspace(&saved_file, &loaded.folders, Some(&ws_file)).unwrap();
        let reloaded = load_code_workspace(&saved_file).unwrap();
        assert_eq!(reloaded.folders.len(), 2);
        assert_eq!(reloaded.folders[0].name, "Web UI");
        assert_eq!(reloaded.settings.get("editor.tabSize").and_then(Value::as_u64), Some(2));

        // Removing a folder edits the file in place: comments, settings and other keys survive.
        fs::write(&ws_file, fs::read_to_string(&ws_file).unwrap().replace("\"settings\"", "\"launch\": { \"version\": \"0.2.0\" },\n  \"settings\"")).unwrap();
        save_code_workspace(&ws_file, &loaded.folders[..1], Some(&ws_file)).unwrap();
        let text = fs::read_to_string(&ws_file).unwrap();
        assert!(text.contains("// Multi-root workspace") && text.contains("\"launch\"") && text.contains("\"editor.tabSize\": 2"));
        // `folders` is written over several lines with the file's two-space indent.
        assert!(text.contains("\"folders\": [\n    {\n      \"path\": \"frontend\""), "{text}");
        assert!(text.contains("\"folders\": [
    {
      \"path\": \"frontend\""), "{text}");
        assert_eq!(load_code_workspace(&ws_file).unwrap().folders.len(), 1);

        // A file that does not parse is left alone.
        fs::write(&ws_file, "{ \"folders\": [ oops").unwrap();
        assert!(save_code_workspace(&ws_file, &loaded.folders, Some(&ws_file)).is_err());
        assert_eq!(fs::read_to_string(&ws_file).unwrap(), "{ \"folders\": [ oops");

        let _ = fs::remove_dir_all(&root);
    }
}
