//! Tasks, ported from `reference/vscode/src/vs/workbench/contrib/tasks/common/{taskConfiguration,tasks}.ts`:
//! `tasks.json` 2.0.0 (`shell` / `process` tasks, `args`, `options.cwd/env`, `group` with `isDefault`,
//! `problemMatcher`, `dependsOn`, per-OS `windows` / `osx` / `linux` overrides) plus auto-detected
//! npm scripts (`extensions/npm`) and cargo commands (rust-analyzer's task provider).

use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskGroup {
    Build,
    Test,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub label: String,
    /// `shell` (command line run by the shell) or `process` (program + args).
    pub kind: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub env: HashMap<String, String>,
    pub group: Option<TaskGroup>,
    pub is_default: bool,
    /// Raw `problemMatcher` value (resolved with a [`crate::MatcherRegistry`]).
    pub problem_matcher: Value,
    pub depends_on: Vec<String>,
    /// `npm`, `cargo` or `tasks.json` (`Workspace`).
    pub source: String,
}

fn os_key() -> &'static str {
    if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "osx" } else { "linux" }
}

fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string).or_else(|| x.get("value").and_then(Value::as_str).map(str::to_string))).collect(),
        Value::String(s) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Merges the per-OS section over the task (`windows: { command: ... }`).
fn with_os_overrides(t: &Value) -> Value {
    let mut base = t.clone();
    if let (Some(os), Some(obj)) = (t.get(os_key()).cloned(), base.as_object_mut()) {
        for (k, v) in os.as_object().into_iter().flatten() {
            obj.insert(k.clone(), v.clone());
        }
    }
    base
}

fn parse_task(raw: &Value, globals: &Value) -> Option<Task> {
    let t = with_os_overrides(raw);
    let label = t.get("label").or(t.get("taskName")).and_then(Value::as_str)?.to_string();
    let command = t.get("command").and_then(Value::as_str).or(globals.get("command").and_then(Value::as_str)).unwrap_or("").to_string();
    let (group, is_default) = match t.get("group") {
        Some(Value::String(g)) => (parse_group(g), false),
        Some(o @ Value::Object(_)) => (o.get("kind").and_then(Value::as_str).and_then(parse_group), o.get("isDefault").map(|d| d.as_bool().unwrap_or(true)).unwrap_or(false)),
        _ => (None, false),
    };
    let options = t.get("options").or(globals.get("options"));
    Some(Task {
        label,
        kind: t.get("type").and_then(Value::as_str).unwrap_or("process").to_string(),
        command,
        args: strings(t.get("args").unwrap_or(&Value::Null)),
        cwd: options.and_then(|o| o.get("cwd")).and_then(Value::as_str).map(str::to_string),
        env: options
            .and_then(|o| o.get("env"))
            .and_then(Value::as_object)
            .map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
            .unwrap_or_default(),
        group,
        is_default,
        problem_matcher: t.get("problemMatcher").cloned().unwrap_or(Value::Null),
        depends_on: strings(t.get("dependsOn").unwrap_or(&Value::Null)),
        source: "Workspace".into(),
    })
}

fn parse_group(g: &str) -> Option<TaskGroup> {
    match g {
        "build" => Some(TaskGroup::Build),
        "test" => Some(TaskGroup::Test),
        _ => None,
    }
}

/// `<workspace>/.vscode/tasks.json` tasks.
pub fn read_tasks_json(workspace: &Path) -> Result<Vec<Task>, String> {
    let path = workspace.join(".vscode").join("tasks.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(Vec::new());
    };
    let v: Value = sabicode_core::parse_jsonc(&text).map_err(|e| format!("tasks.json: {e}"))?;
    let globals = with_os_overrides(&v);
    Ok(v["tasks"].as_array().into_iter().flatten().filter_map(|t| parse_task(t, &globals)).collect())
}

/// Auto-detected tasks: `npm` scripts of `package.json` and `cargo` commands for `Cargo.toml`.
pub fn detect_tasks(workspace: &Path) -> Vec<Task> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string(workspace.join("package.json"))
        && let Ok(pkg) = sabicode_core::parse_jsonc::<Value>(&text)
    {
        for (name, _) in pkg["scripts"].as_object().into_iter().flatten() {
            let group = match name.as_str() {
                "build" | "compile" => Some(TaskGroup::Build),
                "test" => Some(TaskGroup::Test),
                _ => None,
            };
            out.push(Task {
                label: format!("npm: {name}"),
                kind: "shell".into(),
                command: "npm".into(),
                args: vec!["run".into(), name.clone()],
                cwd: None,
                env: HashMap::new(),
                group,
                is_default: false,
                problem_matcher: Value::Null,
                depends_on: Vec::new(),
                source: "npm".into(),
            });
        }
    }
    if workspace.join("Cargo.toml").is_file() {
        for (sub, group) in [("build", Some(TaskGroup::Build)), ("check", Some(TaskGroup::Build)), ("test", Some(TaskGroup::Test)), ("run", None), ("clippy", None)] {
            out.push(Task {
                label: format!("rust: cargo {sub}"),
                kind: "process".into(),
                command: "cargo".into(),
                args: vec![sub.into()],
                cwd: None,
                env: HashMap::new(),
                group,
                is_default: false,
                problem_matcher: json!("$rustc"),
                depends_on: Vec::new(),
                source: "cargo".into(),
            });
        }
    }
    out
}

/// All tasks: `tasks.json` first, then detected ones whose label isn't taken.
pub fn all_tasks(workspace: &Path) -> (Vec<Task>, Option<String>) {
    let (mut tasks, err) = match read_tasks_json(workspace) {
        Ok(t) => (t, None),
        Err(e) => (Vec::new(), Some(e)),
    };
    for t in detect_tasks(workspace) {
        if !tasks.iter().any(|x| x.label == t.label) {
            tasks.push(t);
        }
    }
    (tasks, err)
}

/// The task `Ctrl+Shift+B` / Run Test Task runs: the default of the group, else the only one.
pub fn default_task(tasks: &[Task], group: TaskGroup) -> Option<&Task> {
    let in_group: Vec<&Task> = tasks.iter().filter(|t| t.group == Some(group)).collect();
    in_group.iter().find(|t| t.is_default).copied().or(if in_group.len() == 1 { Some(in_group[0]) } else { None })
}

/// How to launch a (variable-resolved) task: `(program, args)`. Shell tasks run through the
/// platform shell like VS Code's default `terminal.integrated.automationProfile`.
pub fn command_line(task: &Task) -> (String, Vec<String>) {
    if task.kind == "shell" {
        let quote = |a: &String| if a.contains([' ', '\t']) && !a.starts_with('"') { format!("\"{a}\"") } else { a.clone() };
        let line = std::iter::once(task.command.clone()).chain(task.args.iter().map(quote)).collect::<Vec<_>>().join(" ");
        if cfg!(windows) {
            ("powershell.exe".into(), vec!["-NoProfile".into(), "-Command".into(), line])
        } else {
            ("/bin/sh".into(), vec!["-c".into(), line])
        }
    } else {
        (task.command.clone(), task.args.clone())
    }
}

/// Resolves `${...}` variables in command, args, cwd and env.
pub fn resolve_task(task: &Task, ctx: &sabicode_core::variables::VariableContext) -> Result<Task, String> {
    let mut t = task.clone();
    t.command = ctx.resolve_str(&t.command)?;
    t.args = t.args.iter().map(|a| ctx.resolve_str(a)).collect::<Result<_, _>>()?;
    t.cwd = t.cwd.as_deref().map(|c| ctx.resolve_str(c)).transpose()?;
    for v in t.env.values_mut() {
        *v = ctx.resolve_str(v)?;
    }
    Ok(t)
}

/// Working directory of a task (`options.cwd`, else the workspace).
pub fn task_cwd(task: &Task, workspace: &Path) -> PathBuf {
    task.cwd.as_deref().map(PathBuf::from).filter(|p| p.is_dir()).unwrap_or_else(|| workspace.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_tasks_json_detection_and_defaults() {
        let dir = std::env::temp_dir().join(format!("sabicode_tasks_{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".vscode")).unwrap();
        std::fs::write(
            dir.join(".vscode/tasks.json"),
            r#"{ "version": "2.0.0", "tasks": [
                { "label": "build app", "type": "shell", "command": "make", "args": ["all", "my file"],
                  "windows": { "command": "nmake" },
                  "group": { "kind": "build", "isDefault": true }, "problemMatcher": "$gcc" },
                { "label": "unit", "command": "pytest", "group": "test", "options": { "cwd": "${workspaceFolder}/tests" } },
            ] }"#,
        )
        .unwrap();
        std::fs::write(dir.join("package.json"), r#"{ "scripts": { "test": "jest", "lint": "eslint ." } }"#).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let (tasks, err) = all_tasks(&dir);
        assert!(err.is_none());
        let build = default_task(&tasks, TaskGroup::Build).unwrap();
        assert_eq!(build.label, "build app");
        assert_eq!(build.command, if cfg!(windows) { "nmake" } else { "make" });
        let (prog, args) = command_line(build);
        assert!(args.last().unwrap().ends_with("all \"my file\""), "{prog} {args:?}");
        assert!(tasks.iter().any(|t| t.label == "npm: lint" && t.args == ["run", "lint"]));
        assert!(tasks.iter().any(|t| t.label == "rust: cargo check" && t.problem_matcher == "$rustc"));
        // Two test tasks (tasks.json + npm), none default → ask.
        assert!(default_task(&tasks, TaskGroup::Test).is_none());
        let ctx = sabicode_core::variables::VariableContext { workspace_folder: Some(dir.clone()), ..Default::default() };
        let unit = resolve_task(tasks.iter().find(|t| t.label == "unit").unwrap(), &ctx).unwrap();
        assert!(unit.cwd.unwrap().ends_with("tests"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
