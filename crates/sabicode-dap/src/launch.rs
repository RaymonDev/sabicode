//! `launch.json` configurations and debug adapter resolution, ported from
//! `reference/vscode/src/vs/workbench/contrib/debug/browser/{debugConfigurationManager,debugAdapterManager}.ts`
//! and `common/debugger.ts` (`contributes.debuggers` executables: `program` / `runtime` / `args`, per-OS overrides).

use crate::transport::AdapterExecutable;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// `<workspace>/.vscode/launch.json` → `configurations` (JSONC). `Ok(vec![])` when the file doesn't exist.
pub fn read_launch_configurations(workspace: &Path) -> Result<Vec<Value>, String> {
    let path = workspace.join(".vscode").join("launch.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(Vec::new());
    };
    let v: Value = sabicode_core::parse_jsonc(&text).map_err(|e| format!("launch.json: {e}"))?;
    Ok(v["configurations"].as_array().cloned().unwrap_or_default())
}

/// Template written by "create a launch.json file" (VS Code's `initialConfigurations`).
pub fn launch_json_template(configs: &[Value]) -> String {
    let body = json!({ "version": "0.2.0", "configurations": configs });
    format!(
        "{{\n    // Use IntelliSense to learn about possible attributes.\n    // Hover to view descriptions of existing attributes.\n{}",
        &serde_json::to_string_pretty(&body).unwrap_or_default()[1..]
    )
}

/// Default configuration for a file when there is no launch.json (`Debug: Start Debugging` without config).
pub fn default_configuration(language_id: &str) -> Option<Value> {
    match language_id {
        "python" => Some(json!({
            "name": "Python Debugger: Current File",
            "type": "debugpy",
            "request": "launch",
            "program": "${file}",
            "console": "integratedTerminal"
        })),
        "rust" | "c" | "cpp" => Some(json!({
            "name": "Debug executable",
            "type": "lldb-dap",
            "request": "launch",
            "program": "${workspaceFolder}/target/debug/${workspaceFolderBasename}",
            "cwd": "${workspaceFolder}"
        })),
        _ => None,
    }
}

/// A debugger contributed by an extension (`contributes.debuggers`).
#[derive(Debug, Clone)]
pub struct ContributedDebugger {
    pub debug_type: String,
    pub label: String,
    pub extension_dir: PathBuf,
    pub manifest: Value,
}

impl ContributedDebugger {
    pub fn from_manifest(extension_dir: &Path, manifest: &Value) -> Vec<Self> {
        manifest
            .pointer("/contributes/debuggers")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|d| {
                        Some(Self {
                            debug_type: d.get("type")?.as_str()?.to_string(),
                            label: d.get("label").and_then(Value::as_str).unwrap_or("").to_string(),
                            extension_dir: extension_dir.to_path_buf(),
                            manifest: d.clone(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `Debugger.getDebugAdapterDescriptor` for executable adapters (`program` [+ `runtime`]).
    pub fn executable(&self) -> Option<AdapterExecutable> {
        let os = if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "osx" } else { "linux" };
        let pick = |k: &str| {
            self.manifest
                .get(os)
                .and_then(|o| o.get(k))
                .or_else(|| self.manifest.get(k))
                .cloned()
        };
        let program = pick("program")?.as_str()?.to_string();
        let program = if Path::new(&program).is_relative() {
            let rel = program.trim_start_matches("./").trim_start_matches(".\\");
            self.extension_dir.join(rel).to_string_lossy().into_owned()
        } else {
            program
        };
        let args: Vec<String> = pick("args").and_then(|a| a.as_array().cloned()).unwrap_or_default().iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        Some(match pick("runtime").and_then(|r| r.as_str().map(str::to_string)) {
            Some(runtime) => AdapterExecutable { command: runtime, args: std::iter::once(program).chain(args).collect(), cwd: None, env: Default::default() },
            None => AdapterExecutable { command: program, args, cwd: None, env: Default::default() },
        })
    }
}

fn find_on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|d| names.iter().map(move |n| d.join(n))).find(|p| p.is_file())
}

/// The adapter to start for a (resolved) configuration. Built in: `debugpy` / `python`
/// (`python -m debugpy.adapter`) and `lldb-dap` / `lldb`; otherwise an extension's executable adapter.
pub fn resolve_adapter(config: &Value, contributed: &[ContributedDebugger]) -> Result<AdapterExecutable, String> {
    let ty = config["type"].as_str().unwrap_or("");
    match ty {
        "debugpy" | "python" => {
            let python = config["python"]
                .as_str()
                .or(config["pythonPath"].as_str())
                .map(str::to_string)
                .or_else(|| find_on_path(if cfg!(windows) { &["python.exe", "py.exe"] } else { &["python3", "python"] }).map(|p| p.to_string_lossy().into_owned()))
                .ok_or("Python was not found. Set \"python\" in the launch configuration.")?;
            Ok(AdapterExecutable { command: python, args: vec!["-m".into(), "debugpy.adapter".into()], cwd: None, env: Default::default() })
        }
        "lldb-dap" | "lldb" => {
            let exe = find_on_path(if cfg!(windows) { &["lldb-dap.exe", "lldb-vscode.exe"] } else { &["lldb-dap", "lldb-vscode"] })
                .ok_or("lldb-dap was not found on PATH (install LLVM).")?;
            Ok(AdapterExecutable { command: exe.to_string_lossy().into_owned(), ..Default::default() })
        }
        "" => Err("The launch configuration has no \"type\".".into()),
        other => contributed
            .iter()
            .find(|d| d.debug_type == other)
            .and_then(ContributedDebugger::executable)
            .ok_or_else(|| format!("Configured debug type '{other}' is not supported (no executable debug adapter is installed for it).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_launch_json_and_adapters() {
        let dir = std::env::temp_dir().join(format!("sabicode_launch_{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(
            dir.join(".vscode/launch.json"),
            "{\n // comment\n \"version\": \"0.2.0\", \"configurations\": [{ \"name\": \"Py\", \"type\": \"debugpy\", \"request\": \"launch\", \"program\": \"${file}\", },],\n}",
        )
        .unwrap();
        let cfgs = read_launch_configurations(&dir).unwrap();
        assert_eq!(cfgs.len(), 1);
        assert_eq!(cfgs[0]["name"], "Py");
        let parsed: Value = sabicode_core::parse_jsonc(&launch_json_template(&cfgs)).unwrap();
        assert_eq!(parsed["configurations"][0]["type"], "debugpy");

        let dbg = ContributedDebugger::from_manifest(
            Path::new("/ext"),
            &json!({ "contributes": { "debuggers": [{ "type": "mock", "program": "./out/adapter.js", "runtime": "node", "windows": { "args": ["--win"] } }] } }),
        );
        let exe = resolve_adapter(&json!({ "type": "mock" }), &dbg).unwrap();
        assert_eq!(exe.command, "node");
        assert!(exe.args[0].replace('\\', "/").ends_with("/ext/out/adapter.js"));
        if cfg!(windows) {
            assert_eq!(exe.args[1], "--win");
        }
        assert!(resolve_adapter(&json!({ "type": "unknown" }), &dbg).unwrap_err().contains("not supported"));
        let py = resolve_adapter(&json!({ "type": "debugpy", "python": "C:/py/python.exe" }), &[]).unwrap();
        assert_eq!(py.args, ["-m", "debugpy.adapter"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
