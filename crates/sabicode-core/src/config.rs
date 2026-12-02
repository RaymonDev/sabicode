//! VS Code layered Configuration Service (`src/vs/platform/configuration/common/configuration.ts`).

use crate::jsonc::parse_jsonc;
use parking_lot::RwLock;
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigTarget {
    Default,
    User,
    Workspace,
}

pub struct ConfigurationService {
    defaults: RwLock<Map<String, Value>>,
    user: RwLock<Map<String, Value>>,
    workspace: RwLock<Map<String, Value>>,
}

impl Default for ConfigurationService {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigurationService {
    pub fn new() -> Self {
        let mut defaults = Map::new();
        // Standard VS Code default settings
        defaults.insert("editor.fontSize".into(), json!(14));
        defaults.insert(
            "editor.fontFamily".into(),
            json!("Consolas, 'Courier New', monospace"),
        );
        defaults.insert("editor.tabSize".into(), json!(4));
        defaults.insert("editor.insertSpaces".into(), json!(true));
        defaults.insert("editor.detectIndentation".into(), json!(true));
        defaults.insert("editor.formatOnSave".into(), json!(false));
        defaults.insert("editor.renderWhitespace".into(), json!("selection"));
        defaults.insert("editor.bracketPairColorization.enabled".into(), json!(true));
        defaults.insert("editor.stickyScroll.enabled".into(), json!(true));
        defaults.insert("editor.lineNumbers".into(), json!("on"));
        defaults.insert("editor.wordWrap".into(), json!("off"));
        defaults.insert("editor.wordWrapColumn".into(), json!(80));
        defaults.insert("editor.wrappingIndent".into(), json!("same"));
        defaults.insert("editor.lineHeight".into(), json!(0));
        defaults.insert("window.zoomLevel".into(), json!(0));
        defaults.insert("update.mode".into(), json!("default"));
        defaults.insert("editor.minimap.enabled".into(), json!(true));
        defaults.insert("workbench.colorTheme".into(), json!("SabiCode Sumi"));
        defaults.insert("workbench.iconTheme".into(), json!("vs-seti"));
        defaults.insert("workbench.sideBar.location".into(), json!("left"));
        defaults.insert("workbench.editor.enablePreview".into(), json!(true));
        defaults.insert("explorer.autoReveal".into(), json!(true));
        defaults.insert("explorer.confirmDragAndDrop".into(), json!(true));
        defaults.insert("files.encoding".into(), json!("utf8"));
        defaults.insert("files.eol".into(), json!("auto"));
        defaults.insert("files.autoSave".into(), json!("off"));
        defaults.insert("files.hotExit".into(), json!("onExit"));
        defaults.insert("files.trimTrailingWhitespace".into(), json!(false));
        defaults.insert("files.insertFinalNewline".into(), json!(false));
        defaults.insert("git.blame.editorDecoration.enabled".into(), json!(false));
        defaults.insert("git.blame.statusBarItem.enabled".into(), json!(true));
        defaults.insert("extensions.gallery.provider".into(), json!("both"));

        Self {
            defaults: RwLock::new(defaults),
            user: RwLock::new(Map::new()),
            workspace: RwLock::new(Map::new()),
        }
    }

    /// Effective settings (defaults < user < workspace) as flat dotted keys, for the extension host.
    pub fn snapshot(&self) -> Map<String, Value> {
        let mut out = self.defaults.read().clone();
        for (k, v) in self.user.read().iter() {
            out.insert(k.clone(), v.clone());
        }
        for (k, v) in self.workspace.read().iter() {
            out.insert(k.clone(), v.clone());
        }
        out
    }

    pub fn load_jsonc(&self, target: ConfigTarget, jsonc_str: &str) -> Result<(), serde_json::Error> {
        let parsed: Map<String, Value> = parse_jsonc(jsonc_str)?;
        match target {
            ConfigTarget::Default => *self.defaults.write() = parsed,
            ConfigTarget::User => *self.user.write() = parsed,
            ConfigTarget::Workspace => *self.workspace.write() = parsed,
        }
        Ok(())
    }

    pub fn set(&self, target: ConfigTarget, key: impl Into<String>, value: Value) {
        let k = key.into();
        match target {
            ConfigTarget::Default => {
                self.defaults.write().insert(k, value);
            }
            ConfigTarget::User => {
                self.user.write().insert(k, value);
            }
            ConfigTarget::Workspace => {
                self.workspace.write().insert(k, value);
            }
        }
    }

    /// Resolves a configuration key with precedence: `Workspace -> User -> Default`.
    pub fn get(&self, key: &str) -> Option<Value> {
        if let Some(v) = lookup_key(&self.workspace.read(), key) {
            return Some(v);
        }
        if let Some(v) = lookup_key(&self.user.read(), key) {
            return Some(v);
        }
        lookup_key(&self.defaults.read(), key)
    }

    /// The value set for `key` in one layer only (the Settings editor shows what each file says).
    pub fn get_in(&self, target: ConfigTarget, key: &str) -> Option<Value> {
        match target {
            ConfigTarget::Default => lookup_key(&self.defaults.read(), key),
            ConfigTarget::User => lookup_key(&self.user.read(), key),
            ConfigTarget::Workspace => lookup_key(&self.workspace.read(), key),
        }
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|v| v.as_u64())
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(|v| v.as_bool())
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        self.get(key)
            .and_then(|v| v.as_str().map(ToOwned::to_owned))
    }
}

fn lookup_key(map: &Map<String, Value>, key: &str) -> Option<Value> {
    if let Some(direct) = map.get(key) {
        return Some(direct.clone());
    }
    // Also support nested object path lookup e.g. `{"editor": {"fontSize": 16}}`
    let mut current: &Value = return_nested(map, key)?;
    let _ = &mut current;
    Some(current.clone())
}

fn return_nested<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let first = parts.next()?;
    let mut cur = map.get(first)?;
    for p in parts {
        cur = cur.as_object()?.get(p)?;
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_cascade_and_jsonc() {
        let cfg = ConfigurationService::new();
        assert_eq!(cfg.get_u64("editor.fontSize"), Some(14));

        cfg.load_jsonc(
            ConfigTarget::User,
            r#"{
                // User override
                "editor.fontSize": 16,
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.get_u64("editor.fontSize"), Some(16));

        cfg.load_jsonc(
            ConfigTarget::Workspace,
            r#"{
                "editor.fontSize": 18
            }"#,
        )
        .unwrap();
        assert_eq!(cfg.get_u64("editor.fontSize"), Some(18));
    }
}
