//! `${variable}` substitution for `launch.json` / `tasks.json`, ported from
//! `reference/vscode/src/vs/workbench/services/configurationResolver/common/variableResolver.ts`
//! (`AbstractVariableResolverService.evaluateSingleVariable`).

use serde_json::Value;
use std::path::{Path, PathBuf};

/// Editor / workspace state the variables are resolved against.
#[derive(Debug, Clone, Default)]
pub struct VariableContext {
    pub workspace_folder: Option<PathBuf>,
    /// Active editor file.
    pub file: Option<PathBuf>,
    /// 1-based line / column of the primary cursor.
    pub line_number: Option<usize>,
    pub column_number: Option<usize>,
    pub selected_text: Option<String>,
    /// `${config:key}` lookup.
    pub config: Option<serde_json::Map<String, Value>>,
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

impl VariableContext {
    /// Value of one variable (`workspaceFolder`, `env:PATH`, `config:editor.tabSize`, ...).
    /// `Err` carries VS Code's message for variables that cannot be resolved.
    pub fn evaluate(&self, name: &str) -> Result<String, String> {
        let (kind, arg) = match name.split_once(':') {
            Some((k, a)) => (k, Some(a)),
            None => (name, None),
        };
        let file = || self.file.as_deref().ok_or_else(|| format!("Variable {name} can not be resolved. Please open an editor."));
        let folder = || {
            self.workspace_folder
                .as_deref()
                .ok_or_else(|| format!("Variable {name} can not be resolved. Please open a folder."))
        };
        match kind {
            "env" => Ok(arg.and_then(|a| std::env::var(a).ok()).unwrap_or_default()),
            "config" => {
                let key = arg.ok_or_else(|| format!("Variable {name} can not be resolved because no settings name is given."))?;
                let v = self.config.as_ref().and_then(|c| c.get(key)).cloned();
                match v {
                    Some(Value::String(s)) => Ok(s),
                    Some(Value::Null) | None => Err(format!("Variable {name} can not be resolved because setting '{key}' not found.")),
                    Some(Value::Object(_)) | Some(Value::Array(_)) => {
                        Err(format!("Variable {name} can not be resolved because '{key}' is a structured value."))
                    }
                    Some(other) => Ok(other.to_string()),
                }
            }
            "workspaceRoot" | "workspaceFolder" => folder().map(s),
            "cwd" => Ok(self.workspace_folder.as_deref().map(s).unwrap_or_else(|| {
                std::env::current_dir().map(|d| s(&d)).unwrap_or_default()
            })),
            "workspaceRootFolderName" | "workspaceFolderBasename" => {
                folder().map(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            }
            "userHome" => Ok(std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default()),
            "lineNumber" => self.line_number.map(|l| l.to_string()).ok_or_else(|| format!("Variable {name} can not be resolved. Make sure to have a line selected in the active editor.")),
            "columnNumber" => self.column_number.map(|c| c.to_string()).ok_or_else(|| format!("Variable {name} can not be resolved. Make sure to have a column selected in the active editor.")),
            "selectedText" => self.selected_text.clone().ok_or_else(|| format!("Variable {name} can not be resolved. Make sure to have some text selected in the active editor.")),
            "file" => file().map(s),
            "fileWorkspaceFolder" => file().and_then(|_| folder().map(s)),
            "fileWorkspaceFolderBasename" => file().and_then(|_| folder().map(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
            "relativeFile" => {
                let f = file()?;
                Ok(self.workspace_folder.as_deref().and_then(|w| f.strip_prefix(w).ok()).map(s).unwrap_or_else(|| s(f)))
            }
            "relativeFileDirname" => {
                let d = file()?.parent().unwrap_or(Path::new(""));
                let rel = self.workspace_folder.as_deref().and_then(|w| d.strip_prefix(w).ok()).map(s).unwrap_or_else(|| s(d));
                Ok(if rel.is_empty() { ".".into() } else { rel })
            }
            "fileDirname" => Ok(file()?.parent().map(s).unwrap_or_default()),
            "fileExtname" => Ok(file()?.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()),
            "fileBasename" => Ok(file()?.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            "fileBasenameNoExtension" => Ok(file()?.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            "fileDirnameBasename" => Ok(file()?.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            "execPath" => Ok(std::env::current_exe().map(|p| s(&p)).unwrap_or_default()),
            "execInstallFolder" => Ok(std::env::current_exe().ok().and_then(|p| p.parent().map(s)).unwrap_or_default()),
            "pathSeparator" | "/" => Ok(std::path::MAIN_SEPARATOR.to_string()),
            other => Err(format!("Variable {other} can not be resolved.")),
        }
    }

    /// Replaces every `${...}` in `text` (unknown variables are left untouched, like VS Code).
    pub fn resolve_str(&self, text: &str) -> Result<String, String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("${") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find('}') else {
                out.push_str(&rest[start..]);
                return Ok(out);
            };
            let name = &after[..end];
            match self.evaluate(name) {
                Ok(v) => out.push_str(&v),
                Err(e) if name.starts_with("command:") || name.starts_with("input:") || e.starts_with("Variable ") && !self.knows(name) => {
                    out.push_str(&rest[start..start + 2 + end + 1]);
                }
                Err(e) => return Err(e),
            }
            rest = &after[end + 1..];
        }
        out.push_str(rest);
        Ok(out)
    }

    fn knows(&self, name: &str) -> bool {
        let kind = name.split(':').next().unwrap_or(name);
        !matches!(self.evaluate(kind), Err(e) if e == format!("Variable {kind} can not be resolved."))
    }

    /// Resolves every string inside a JSON value (keys untouched).
    pub fn resolve_value(&self, v: &Value) -> Result<Value, String> {
        Ok(match v {
            Value::String(s) => Value::String(self.resolve_str(s)?),
            Value::Array(a) => Value::Array(a.iter().map(|x| self.resolve_value(x)).collect::<Result<_, _>>()?),
            Value::Object(o) => Value::Object(o.iter().map(|(k, x)| Ok((k.clone(), self.resolve_value(x)?))).collect::<Result<_, String>>()?),
            other => other.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_resolves_like_vscode() {
        let ws = PathBuf::from("/work/proj");
        let ctx = VariableContext {
            workspace_folder: Some(ws.clone()),
            file: Some(ws.join("src").join("main.py")),
            line_number: Some(7),
            config: Some(serde_json::Map::from_iter([("python.path".to_string(), json!("py3"))])),
            ..Default::default()
        };
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(ctx.resolve_str("${fileBasenameNoExtension}${fileExtname}:${lineNumber}").unwrap(), "main.py:7");
        assert_eq!(ctx.resolve_str("${relativeFile}").unwrap(), format!("src{sep}main.py"));
        assert_eq!(ctx.resolve_str("${workspaceFolderBasename} ${config:python.path}").unwrap(), "proj py3");
        assert_eq!(ctx.resolve_str("${command:pickProcess} ${input:x}").unwrap(), "${command:pickProcess} ${input:x}");
        assert!(ctx.resolve_str("${selectedText}").is_err());
        let v = ctx.resolve_value(&json!({ "program": "${file}", "args": ["${lineNumber}"] })).unwrap();
        assert_eq!(v["args"][0], "7");
        let none = VariableContext::default();
        assert!(none.resolve_str("${file}").unwrap_err().contains("Please open an editor"));
    }
}
