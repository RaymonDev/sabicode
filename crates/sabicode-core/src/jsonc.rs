//! JSON with Comments (JSONC) parser used across VS Code `settings.json`,
//! `keybindings.json`, `product.json`, and color theme `.json` files.

use serde::de::DeserializeOwned;

/// Strips `//` line comments, `/* ... */` block comments, and trailing commas
/// before `}` or `]` outside of string literals, producing valid strict JSON.
pub fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut tokens: Vec<u8> = Vec::with_capacity(len);
    let mut i = 0;
    let mut in_string = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            tokens.push(b);
            if b == b'\\' && i + 1 < len {
                tokens.push(bytes[i + 1]);
                i += 2;
                continue;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
        } else if b == b'"' {
            in_string = true;
            tokens.push(b);
            i += 1;
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            // Line comment
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            // Block comment
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    tokens.push(b'\n');
                }
                i += 1;
            }
            i = (i + 2).min(len);
        } else {
            tokens.push(b);
            i += 1;
        }
    }

    // Second pass: remove trailing commas before `]` or `}` (outside strings)
    let mut out: Vec<u8> = Vec::with_capacity(tokens.len());
    let tlen = tokens.len();
    let mut j = 0;
    in_string = false;
    while j < tlen {
        let b = tokens[j];
        if in_string {
            out.push(b);
            if b == b'\\' && j + 1 < tlen {
                out.push(tokens[j + 1]);
                j += 2;
                continue;
            } else if b == b'"' {
                in_string = false;
            }
            j += 1;
        } else if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
        } else if b == b',' {
            let mut k = j + 1;
            while k < tlen && tokens[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < tlen && (tokens[k] == b'}' || tokens[k] == b']') {
                // Skip trailing comma
                j += 1;
                continue;
            }
            out.push(b);
            j += 1;
        } else {
            out.push(b);
            j += 1;
        }
    }

    String::from_utf8(out).unwrap_or_default()
}

/// Parses a JSONC string into any serde `DeserializeOwned` type.
pub fn parse_jsonc<T: DeserializeOwned>(input: &str) -> Result<T, serde_json::Error> {
    let stripped = strip_jsonc(input);
    serde_json::from_str(&stripped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn test_strip_jsonc_comments_and_trailing_commas() {
        let raw = r#"{
            // Line comment with https://open-vsx.org
            "url": "https://open-vsx.org/vscode/gallery", /* inline block */
            "arr": [1, 2, 3,],
            "nested": {
                "a": true, // trailing comma
            },
        }"#;
        let val: Value = parse_jsonc(raw).expect("valid JSONC");
        assert_eq!(val["url"], "https://open-vsx.org/vscode/gallery");
        assert_eq!(val["arr"].as_array().unwrap().len(), 3);
        assert_eq!(val["nested"]["a"], true);
    }
}

/// Byte spans of the top-level properties of a JSONC object: `(key, key_start, value_start, value_end)`.
/// Comments and strings are skipped; returns `None` if `text` is not an object.
fn top_level_properties(text: &str) -> Option<(usize, usize, Vec<(String, usize, usize, usize)>)> {
    let b = text.as_bytes();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < b.len() {
            if b[*i].is_ascii_whitespace() {
                *i += 1;
            } else if b[*i] == b'/' && b.get(*i + 1) == Some(&b'/') {
                while *i < b.len() && b[*i] != b'\n' {
                    *i += 1;
                }
            } else if b[*i] == b'/' && b.get(*i + 1) == Some(&b'*') {
                *i += 2;
                while *i + 1 < b.len() && !(b[*i] == b'*' && b[*i + 1] == b'/') {
                    *i += 1;
                }
                *i = (*i + 2).min(b.len());
            } else {
                break;
            }
        }
    };
    let skip_string = |i: &mut usize| {
        *i += 1;
        while *i < b.len() && b[*i] != b'"' {
            if b[*i] == b'\\' {
                *i += 1;
            }
            *i += 1;
        }
        *i = (*i + 1).min(b.len());
    };
    skip_ws(&mut i);
    if b.get(i) != Some(&b'{') {
        return None;
    }
    let open = i;
    i += 1;
    let mut props = Vec::new();
    loop {
        skip_ws(&mut i);
        match b.get(i) {
            Some(b'}') => return Some((open, i, props)),
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(b'"') => {}
            _ => return None,
        }
        let key_start = i;
        skip_string(&mut i);
        let key: String = serde_json::from_str(&text[key_start..i]).ok()?;
        skip_ws(&mut i);
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        skip_ws(&mut i);
        let value_start = i;
        let mut depth = 0i32;
        while i < b.len() {
            match b[i] {
                b'"' => {
                    skip_string(&mut i);
                    continue;
                }
                b'/' if matches!(b.get(i + 1), Some(b'/') | Some(b'*')) => {
                    if depth == 0 {
                        break;
                    }
                    skip_ws(&mut i);
                    continue;
                }
                b'{' | b'[' => depth += 1,
                b'}' | b']' if depth == 0 => break,
                b'}' | b']' => depth -= 1,
                b',' if depth == 0 => break,
                _ => {}
            }
            i += 1;
        }
        let value_end = text[..i].trim_end().len().max(value_start);
        props.push((key, key_start, value_start, value_end));
    }
}

/// Sets top-level property `key` of a JSONC object to `value`, keeping comments and formatting elsewhere
/// (like VS Code's `jsonc-parser` `modify()` used when the Settings UI writes `settings.json`).
/// An empty or invalid document is replaced by `{ "key": value }`.
pub fn set_jsonc_property(text: &str, key: &str, value: &serde_json::Value) -> String {
    let rendered = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    let quoted_key = serde_json::to_string(key).unwrap_or_default();
    let Some((_open, close, props)) = top_level_properties(text) else {
        return format!("{{\n    {quoted_key}: {rendered}\n}}\n");
    };
    if let Some((_, _, vs, ve)) = props.iter().find(|(k, ..)| k == key) {
        return format!("{}{}{}", &text[..*vs], rendered, &text[*ve..]);
    }
    // Insert after the last property (or as the first one), indented like the file.
    let indent = props
        .first()
        .map(|(_, ks, ..)| {
            let line_start = text[..*ks].rfind('\n').map_or(0, |p| p + 1);
            text[line_start..*ks].to_string()
        })
        .filter(|s| s.chars().all(char::is_whitespace) && !s.is_empty())
        .unwrap_or_else(|| "    ".into());
    match props.last() {
        Some((_, _, _, ve)) => {
            format!("{},\n{indent}{quoted_key}: {rendered}{}", &text[..*ve], &text[*ve..])
        }
        None => {
            let before = text[..close].trim_end();
            format!("{before}\n{indent}{quoted_key}: {rendered}\n{}", &text[close..])
        }
    }
}

/// Removes top-level property `key` of a JSONC object (the Settings editor's Reset Setting), keeping
/// comments and formatting elsewhere. Returns `text` unchanged when the property is not there.
pub fn remove_jsonc_property(text: &str, key: &str) -> String {
    let Some((_, _, props)) = top_level_properties(text) else { return text.to_string() };
    let Some(idx) = props.iter().position(|(k, ..)| k == key) else { return text.to_string() };
    let (_, key_start, _, value_end) = props[idx];
    // The whole line when only indentation comes before the property.
    let line_start = text[..key_start].rfind('\n').map_or(0, |p| p + 1);
    let own_line = text[line_start..key_start].trim().is_empty();
    let start = if own_line { line_start } else { key_start };
    let mut end = value_end;
    let spaces = |s: &str| s.len() - s.trim_start_matches([' ', '\t']).len();
    let after = &text[end..];
    let ws = spaces(after);
    let had_comma = after[ws..].starts_with(',');
    if had_comma {
        end += ws + 1;
    }
    let rest = &text[end..];
    let ws = rest.len() - rest.trim_start_matches([' ', '\t', '\r']).len();
    if own_line && rest[ws..].starts_with('\n') {
        end += ws + 1;
    } else if !own_line {
        end += spaces(rest);
    }
    let mut out = format!("{}{}", &text[..start], &text[end..]);
    // The last property had no comma after it: the one before it loses its comma.
    if !had_comma && idx > 0 {
        let prev_end = props[idx - 1].3;
        let ws = spaces(&out[prev_end..]);
        if out[prev_end + ws..].starts_with(',') {
            out.replace_range(prev_end + ws..prev_end + ws + 1, "");
        }
    }
    out
}

#[cfg(test)]
mod set_property_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_set_jsonc_property_keeps_comments() {
        let src = "{\n    // my theme\n    \"workbench.colorTheme\": \"Default Dark Modern\", // trailing\n    \"editor.tabSize\": 2\n}\n";
        let out = set_jsonc_property(src, "workbench.colorTheme", &json!("Dracula"));
        assert!(out.contains("// my theme") && out.contains("// trailing"));
        assert!(out.contains("\"workbench.colorTheme\": \"Dracula\","), "{out}");

        let out = set_jsonc_property(src, "editor.fontSize", &json!(15));
        let v: serde_json::Value = parse_jsonc(&out).unwrap();
        assert_eq!(v["editor.fontSize"], 15);
        assert_eq!(v["editor.tabSize"], 2);
        assert!(out.contains("\n    \"editor.fontSize\": 15\n}"), "{out}");

        let out = set_jsonc_property("{}", "a.b", &json!(true));
        assert_eq!(parse_jsonc::<serde_json::Value>(&out).unwrap()["a.b"], true);
        let out = set_jsonc_property("", "a", &json!([1, {"x": "}"}]));
        assert_eq!(parse_jsonc::<serde_json::Value>(&out).unwrap()["a"][1]["x"], "}");
        let nested = "{ \"x\": { \"y\": [1, 2] }, \"z\": 1 }";
        let out = set_jsonc_property(nested, "x", &json!(0));
        assert_eq!(out, "{ \"x\": 0, \"z\": 1 }");
    }

    #[test]
    fn test_remove_jsonc_property() {
        let src = "{\n    // my theme\n    \"workbench.colorTheme\": \"Dracula\", // trailing\n    \"editor.tabSize\": 2\n}\n";
        let out = remove_jsonc_property(src, "editor.tabSize");
        assert_eq!(out, "{\n    // my theme\n    \"workbench.colorTheme\": \"Dracula\" // trailing\n}\n");
        let out = remove_jsonc_property(src, "workbench.colorTheme");
        let v: serde_json::Value = parse_jsonc(&out).unwrap();
        assert_eq!(v, json!({ "editor.tabSize": 2 }));
        assert!(out.contains("// my theme"));
        assert_eq!(remove_jsonc_property("{ \"x\": 0, \"z\": 1 }", "z"), "{ \"x\": 0 }");
        assert_eq!(remove_jsonc_property("{ \"x\": 0, \"z\": 1 }", "x"), "{ \"z\": 1 }");
        assert_eq!(remove_jsonc_property("{\n    \"a\": 1\n}\n", "a"), "{\n}\n");
        assert_eq!(remove_jsonc_property("{ \"a\": 1 }", "b"), "{ \"a\": 1 }");
    }
}
