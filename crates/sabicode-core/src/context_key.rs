//! VS Code Context Key Service & `when`-clause expression evaluator
//! (`src/vs/platform/contextkey/common/contextkey.ts`).

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContextValue {
    Bool(bool),
    String(String),
    Number(f64),
    Array(Vec<String>),
}

impl ContextValue {
    pub fn is_truthy(&self) -> bool {
        match self {
            ContextValue::Bool(b) => *b,
            ContextValue::String(s) => !s.is_empty(),
            ContextValue::Number(n) => *n != 0.0,
            ContextValue::Array(a) => !a.is_empty(),
        }
    }

    pub fn as_str(&self) -> String {
        match self {
            ContextValue::Bool(b) => b.to_string(),
            ContextValue::String(s) => s.clone(),
            ContextValue::Number(n) => n.to_string(),
            ContextValue::Array(_) => String::new(),
        }
    }
}

#[derive(Default)]
pub struct ContextKeyService {
    keys: RwLock<HashMap<String, ContextValue>>,
}

impl ContextKeyService {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, key: impl Into<String>, value: ContextValue) {
        self.keys.write().insert(key.into(), value);
    }

    pub fn set_bool(&self, key: impl Into<String>, value: bool) {
        self.set(key, ContextValue::Bool(value));
    }

    pub fn set_str(&self, key: impl Into<String>, value: impl Into<String>) {
        self.set(key, ContextValue::String(value.into()));
    }

    pub fn get(&self, key: &str) -> Option<ContextValue> {
        self.keys.read().get(key).cloned()
    }

    /// Evaluates a VS Code `when` clause expression such as:
    /// `"editorTextFocus && !inQuickOpen && resourceExtname == '.rs'"`
    pub fn matches(&self, when_clause: Option<&str>) -> bool {
        let Some(expr) = when_clause.map(str::trim).filter(|s| !s.is_empty()) else {
            return true;
        };
        let snapshot = self.keys.read();
        eval_or(expr, &snapshot)
    }
}

fn eval_or(expr: &str, ctx: &HashMap<String, ContextValue>) -> bool {
    split_top_level(expr, "||")
        .into_iter()
        .any(|part| eval_and(part, ctx))
}

fn eval_and(expr: &str, ctx: &HashMap<String, ContextValue>) -> bool {
    split_top_level(expr, "&&")
        .into_iter()
        .all(|part| eval_atom(part.trim(), ctx))
}

fn eval_atom(expr: &str, ctx: &HashMap<String, ContextValue>) -> bool {
    let expr = expr.trim();
    if expr.is_empty() || expr == "true" {
        return true;
    }
    if expr == "false" {
        return false;
    }
    if expr.starts_with('(') && expr.ends_with(')') && has_matching_outer_parens(expr) {
        return eval_or(&expr[1..expr.len() - 1], ctx);
    }
    if let Some(rest) = expr.strip_prefix('!') {
        return !eval_atom(rest, ctx);
    }
    if let Some((lhs, rhs)) = expr.split_once("==") {
        let key = lhs.trim();
        let expected = unquote(rhs.trim());
        return ctx
            .get(key)
            .map(|v| v.as_str() == expected)
            .unwrap_or(expected.is_empty());
    }
    if let Some((lhs, rhs)) = expr.split_once("!=") {
        let key = lhs.trim();
        let expected = unquote(rhs.trim());
        return ctx
            .get(key)
            .map(|v| v.as_str() != expected)
            .unwrap_or(!expected.is_empty());
    }
    ctx.get(expr).map(ContextValue::is_truthy).unwrap_or(false)
}

fn unquote(s: &str) -> &str {
    if (s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"')) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn has_matching_outer_parens(s: &str) -> bool {
    let mut depth = 0i32;
    for (i, ch) in s.char_indices() {
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 && i < s.len() - 1 {
                return false;
            }
        }
    }
    depth == 0
}

fn split_top_level<'a>(s: &'a str, delim: &str) -> Vec<&'a str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_quote: Option<char> = None;
    let mut last = 0;
    let bytes = s.as_bytes();
    let dbytes = delim.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            }
            i += ch.len_utf8();
            continue;
        }
        if ch == '\'' || ch == '"' {
            in_quote = Some(ch);
            i += 1;
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
        } else if depth == 0 && bytes[i..].starts_with(dbytes) {
            parts.push(&s[last..i]);
            i += dbytes.len();
            last = i;
            continue;
        }
        i += ch.len_utf8();
    }
    parts.push(&s[last..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_when_clause_evaluation() {
        let ctx = ContextKeyService::new();
        ctx.set_bool("editorTextFocus", true);
        ctx.set_bool("inQuickOpen", false);
        ctx.set_str("resourceExtname", ".rs");

        assert!(ctx.matches(Some(
            "editorTextFocus && !inQuickOpen && resourceExtname == '.rs'"
        )));
        assert!(!ctx.matches(Some("editorTextFocus && inQuickOpen")));
        assert!(ctx.matches(Some(
            "(inQuickOpen || editorTextFocus) && resourceExtname != '.ts'"
        )));
    }
}
