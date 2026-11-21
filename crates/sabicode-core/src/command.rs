//! VS Code Command Registry (`src/vs/platform/commands/common/commands.ts`).

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CommandError {
    #[error("Command not found: '{0}'")]
    NotFound(String),
    #[error("Command execution failed: {0}")]
    ExecutionFailed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandDescriptor {
    pub id: String,
    pub title: Option<String>,
    pub category: Option<String>,
}

pub type CommandHandler = Arc<dyn Fn(Value) -> Result<Value, CommandError> + Send + Sync>;

struct RegisteredCommand {
    descriptor: CommandDescriptor,
    /// `None` for commands implemented by the workbench itself (it dispatches them by id); `Some` for
    /// commands contributed with a handler (e.g. by extensions through the extension host).
    handler: Option<CommandHandler>,
}

#[derive(Default)]
pub struct CommandRegistry {
    commands: RwLock<HashMap<String, RegisteredCommand>>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<F>(&self, id: impl Into<String>, title: Option<&str>, category: Option<&str>, handler: F)
    where
        F: Fn(Value) -> Result<Value, CommandError> + Send + Sync + 'static,
    {
        let id_str = id.into();
        let cmd = RegisteredCommand {
            descriptor: CommandDescriptor {
                id: id_str.clone(),
                title: title.map(str::to_owned),
                category: category.map(str::to_owned),
            },
            handler: Some(Arc::new(handler)),
        };
        self.commands.write().insert(id_str, cmd);
    }

    /// Registers a command implemented by the workbench (metadata only: shown in the Command Palette).
    pub fn register_workbench_command(&self, id: &str, title: &str, category: &str) {
        self.commands.write().insert(
            id.to_owned(),
            RegisteredCommand {
                descriptor: CommandDescriptor {
                    id: id.to_owned(),
                    title: Some(title.to_owned()),
                    category: Some(category.to_owned()),
                },
                handler: None,
            },
        );
    }

    pub fn contains(&self, id: &str) -> bool {
        self.commands.read().contains_key(id)
    }

    pub fn descriptor(&self, id: &str) -> Option<CommandDescriptor> {
        self.commands.read().get(id).map(|c| c.descriptor.clone())
    }

    /// Executes a command that has a handler. Workbench commands (no handler) return `NotFound`
    /// so the caller can dispatch them itself.
    pub fn execute(&self, id: &str, args: Value) -> Result<Value, CommandError> {
        let handler = {
            let guard = self.commands.read();
            guard
                .get(id)
                .and_then(|c| c.handler.as_ref().map(Arc::clone))
                .ok_or_else(|| CommandError::NotFound(id.to_owned()))?
        };
        handler(args)
    }

    pub fn list_commands(&self) -> Vec<CommandDescriptor> {
        let mut list: Vec<CommandDescriptor> = self
            .commands
            .read()
            .values()
            .map(|c| c.descriptor.clone())
            .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_register_and_execute_command() {
        let reg = CommandRegistry::new();
        reg.register(
            "workbench.action.files.save",
            Some("Save"),
            Some("File"),
            |args| Ok(json!({ "saved": args })),
        );
        let res = reg
            .execute("workbench.action.files.save", json!("main.rs"))
            .unwrap();
        assert_eq!(res["saved"], "main.rs");
        assert_eq!(reg.list_commands().len(), 1);
    }
}
