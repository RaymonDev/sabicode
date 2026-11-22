//! Native (Rust-side) activation of declarative `contributes` points, so installed extensions work
//! without an extension host:
//! - `keybindings`: `WorkbenchKeybindingService._asCommandRule` / `bindToCurrentPlatform`
//!   (`reference/vscode/src/vs/workbench/services/keybinding/browser/keybindingService.ts`).
//! - `configuration`: property defaults (`configurationExtensionPoint.ts`).
//! - `snippets`: `SnippetFile._parseSnippet` (`workbench/contrib/snippets/browser/snippetsFile.ts`).
//!
//! Themes and grammars are registered by `sabicode-theme` / `sabicode-syntax` from the same folders.

use crate::install::{load_nls, localize};
use sabicode_core::keybinding::KeybindingRule;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn read_manifest(root: &Path) -> Option<std::sync::Arc<Value>> {
    sabicode_core::manifest::read_manifest(root)
}

/// `bindToCurrentPlatform`: the `win` / `mac` / `linux` key when present for this OS, else `key`.
fn bind_to_current_platform(b: &Value) -> Option<String> {
    let get = |k: &str| b.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
    let platform = if cfg!(windows) {
        get("win")
    } else if cfg!(target_os = "macos") {
        get("mac")
    } else {
        get("linux")
    };
    platform.or_else(|| get("key"))
}

/// `contributes.keybindings` of every extension in `roots`, in order (later extensions win ties).
pub fn keybinding_rules(roots: &[PathBuf]) -> Vec<KeybindingRule> {
    let mut out = Vec::new();
    for root in roots {
        let Some(pkg) = read_manifest(root) else { continue };
        let list = match pkg.pointer("/contributes/keybindings") {
            Some(Value::Array(a)) => a.clone(),
            Some(o @ Value::Object(_)) => vec![o.clone()],
            _ => continue,
        };
        for b in list {
            let (Some(command), Some(key)) = (b.get("command").and_then(Value::as_str), bind_to_current_platform(&b)) else {
                continue;
            };
            out.push(KeybindingRule {
                key,
                command: command.to_string(),
                when: b.get("when").and_then(Value::as_str).map(str::to_string),
                args: b.get("args").cloned(),
            });
        }
    }
    out
}

/// `contributes.configuration` property defaults (`[(key, default)]`) of every extension in `roots`.
pub fn configuration_defaults(roots: &[PathBuf]) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for root in roots {
        let Some(pkg) = read_manifest(root) else { continue };
        let sections = match pkg.pointer("/contributes/configuration") {
            Some(Value::Array(a)) => a.clone(),
            Some(o @ Value::Object(_)) => vec![o.clone()],
            _ => continue,
        };
        for section in sections {
            let Some(props) = section.get("properties").and_then(Value::as_object) else { continue };
            for (key, schema) in props {
                if let Some(default) = schema.get("default") {
                    out.push((key.clone(), default.clone()));
                }
            }
        }
    }
    out
}

/// One snippet (`Snippet` in `snippetsFile.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct Snippet {
    pub name: String,
    pub prefix: String,
    /// Snippet body in TextMate snippet syntax (`$1`, `${2:default}`, ...).
    pub body: String,
    pub description: String,
    /// Extension display name (shown as the completion detail).
    pub source: String,
}

/// Snippets per language id. Files are only located when extensions load; each language's files are
/// parsed the first time snippets for it are requested (most languages are never edited in a session).
#[derive(Debug, Clone, Default)]
pub struct SnippetRegistry {
    by_language: HashMap<String, LanguageSnippets>,
}

#[derive(Debug, Clone, Default)]
struct LanguageSnippets {
    /// `(snippet file, extension folder)`; the folder gives the source name shown as completion detail.
    files: Vec<(PathBuf, PathBuf)>,
    parsed: std::sync::OnceLock<Vec<Snippet>>,
}

impl SnippetRegistry {
    /// Loads `contributes.snippets` (`[{ language, path }]`) of every extension in `roots`.
    pub fn load(roots: &[PathBuf]) -> Self {
        let mut reg = Self::default();
        for root in roots {
            let Some(pkg) = read_manifest(root) else { continue };
            let Some(list) = pkg.pointer("/contributes/snippets").and_then(Value::as_array) else { continue };
            for entry in list {
                let (Some(path), langs) = (entry.get("path").and_then(Value::as_str), entry.get("language")) else {
                    continue;
                };
                let langs: Vec<String> = match langs {
                    Some(Value::String(l)) => vec![l.clone()],
                    Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                    _ => continue,
                };
                for l in langs {
                    reg.by_language.entry(l).or_default().files.push((root.join(path), root.clone()));
                }
            }
        }
        reg
    }

    pub fn for_language(&self, language_id: &str) -> &[Snippet] {
        self.by_language.get(language_id).map_or(&[], |l| {
            l.parsed
                .get_or_init(|| l.files.iter().flat_map(|(path, root)| parse_snippet_file(path, &snippet_source(root))).collect())
                .as_slice()
        })
    }

    pub fn len(&self) -> usize {
        self.by_language.keys().map(|l| self.for_language(l).len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The extension's display name (localized), or its `name`: the snippet's completion detail.
fn snippet_source(root: &Path) -> String {
    let Some(pkg) = read_manifest(root) else { return String::new() };
    let nls = load_nls(root);
    pkg.get("displayName")
        .and_then(Value::as_str)
        .map(|d| localize(d, &nls))
        .filter(|n| !n.is_empty())
        .or_else(|| pkg.get("name").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// Parses a `.json` / `.code-snippets` file: `{ name: { prefix, body, description } }`, also the nested
/// `{ scope: { name: snippet } }` form.
pub fn parse_snippet_file(path: &Path, source: &str) -> Vec<Snippet> {
    let Some(data) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| sabicode_core::parse_jsonc::<serde_json::Map<String, Value>>(&t).ok())
    else {
        return Vec::new();
    };
    let is_snippet = |v: &Value| v.get("body").is_some();
    let mut out = Vec::new();
    for (name, v) in &data {
        if is_snippet(v) {
            parse_snippet(name, v, source, &mut out);
        } else if let Some(inner) = v.as_object() {
            for (n, s) in inner {
                parse_snippet(n, s, source, &mut out);
            }
        }
    }
    out
}

fn join_lines(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n")),
        _ => None,
    }
}

fn parse_snippet(name: &str, v: &Value, source: &str, out: &mut Vec<Snippet>) {
    let Some(body) = join_lines(v.get("body")) else { return };
    let description = join_lines(v.get("description")).unwrap_or_default();
    // `prefix` may be a string or a list; each prefix is its own entry (`Iterable.wrap(prefix)`).
    let prefixes: Vec<String> = match v.get("prefix") {
        Some(Value::String(p)) => vec![p.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => vec![String::new()],
    };
    for prefix in prefixes {
        out.push(Snippet {
            name: name.to_string(),
            prefix,
            body: body.clone(),
            description: description.clone(),
            source: source.to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_contributions_from_extension_folder() {
        let dir = std::env::temp_dir().join(format!("sabicode_contrib_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("snippets")).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{ "name": "demo", "displayName": "Demo Ext", "contributes": {
                "keybindings": [
                    { "command": "workbench.action.quickOpen", "key": "ctrl+shift+o", "win": "alt+o", "when": "editorTextFocus" },
                    { "command": "noKey" }
                ],
                "configuration": { "properties": { "demo.enabled": { "type": "boolean", "default": true }, "demo.noDefault": {} } },
                "snippets": [{ "language": "rust", "path": "./snippets/rust.json" }]
            } }"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("snippets/rust.json"),
            r#"{ "Print": { "prefix": ["pr", "println"], "body": ["println!(\"$1\");", "$0"], "description": "print" } }"#,
        )
        .unwrap();
        let roots = vec![dir.clone()];

        let rules = keybinding_rules(&roots);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].key, if cfg!(windows) { "alt+o" } else { "ctrl+shift+o" });
        assert_eq!(rules[0].when.as_deref(), Some("editorTextFocus"));

        assert_eq!(configuration_defaults(&roots), vec![("demo.enabled".to_string(), Value::Bool(true))]);

        let snippets = SnippetRegistry::load(&roots);
        let rust = snippets.for_language("rust");
        assert_eq!(rust.len(), 2, "one entry per prefix");
        assert_eq!(rust[0].body, "println!(\"$1\");\n$0");
        assert_eq!(rust[0].source, "Demo Ext");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod builtin_snippet_tests {
    use super::*;

    #[test]
    fn test_builtin_typescript_snippets_load() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions");
        if !dir.is_dir() {
            return;
        }
        let roots: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect();
        let reg = SnippetRegistry::load(&roots);
        let ts = reg.for_language("typescript");
        assert!(ts.iter().any(|s| s.prefix == "forof"), "{} ts snippets, total {}", ts.len(), reg.len());
    }
}
