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
    set_property(text, key, value, false)
}

/// Like [`set_jsonc_property`], writing an object or array value over several lines indented like the file
/// (`modify()` with the editor's formatting options), as for the `folders` of a `.code-workspace`.
pub fn set_jsonc_property_formatted(text: &str, key: &str, value: &serde_json::Value) -> String {
    set_property(text, key, value, true)
}

fn set_property(text: &str, key: &str, value: &serde_json::Value, formatted: bool) -> String {
    let quoted_key = serde_json::to_string(key).unwrap_or_default();
    let props = top_level_properties(text);
    // The indent of the top-level properties (one level), else four spaces.
    let indent = props
        .as_ref()
        .and_then(|(_, _, props)| props.first())
        .map(|(_, ks, ..)| {
            let line_start = text[..*ks].rfind('\n').map_or(0, |p| p + 1);
            text[line_start..*ks].to_string()
        })
        .filter(|s| s.chars().all(char::is_whitespace) && !s.is_empty())
        .unwrap_or_else(|| "    ".into());
    let rendered = if formatted {
        let mut out = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        match serde::Serialize::serialize(value, &mut ser) {
            // Lines after the first sit one level in, under the property.
            Ok(()) => String::from_utf8_lossy(&out).replace('\n', &format!("\n{indent}")),
            Err(_) => "null".into(),
        }
    } else {
        serde_json::to_string(value).unwrap_or_else(|_| "null".into())
    };
    let Some((_open, close, props)) = props else {
        return format!("{{\n{indent}{quoted_key}: {rendered}\n}}\n");
    };
    if let Some((_, _, vs, ve)) = props.iter().find(|(k, ..)| k == key) {
        return format!("{}{}{}", &text[..*vs], rendered, &text[*ve..]);
    }
    // Insert after the last property (or as the first one), indented like the file.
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

/// Byte spans of the top-level elements of a JSONC array: `(open_bracket, close_bracket, Vec<(elem_start, elem_end)>)`.
/// Comments and strings are skipped; returns `None` if `text` is not a JSONC array.
/// `(open bracket, close bracket, [(element start, element end)])` byte offsets of a top-level array.
type ArrayElements = (usize, usize, Vec<(usize, usize)>);

fn top_level_array_elements(text: &str) -> Option<ArrayElements> {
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
    if b.get(i) != Some(&b'[') {
        return None;
    }
    let open = i;
    i += 1;
    let mut elems = Vec::new();
    loop {
        skip_ws(&mut i);
        match b.get(i) {
            Some(b']') => return Some((open, i, elems)),
            Some(b',') => {
                i += 1;
                continue;
            }
            Some(_) => {}
            None => return None,
        }
        let elem_start = i;
        let elem_end = match b[i] {
            b'"' => {
                skip_string(&mut i);
                i
            }
            b'{' | b'[' => {
                let mut depth = 0i32;
                while i < b.len() {
                    match b[i] {
                        b'"' => {
                            skip_string(&mut i);
                            continue;
                        }
                        b'/' if matches!(b.get(i + 1), Some(b'/') | Some(b'*')) => {
                            skip_ws(&mut i);
                            continue;
                        }
                        b'{' | b'[' => {
                            depth += 1;
                            i += 1;
                        }
                        b'}' | b']' => {
                            depth -= 1;
                            i += 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => i += 1,
                    }
                }
                if depth != 0 {
                    return None;
                }
                i
            }
            _ => {
                while i < b.len() {
                    if b[i].is_ascii_whitespace()
                        || matches!(b[i], b',' | b']')
                        || (b[i] == b'/' && matches!(b.get(i + 1), Some(b'/') | Some(b'*')))
                    {
                        break;
                    }
                    i += 1;
                }
                text[..i].trim_end().len().max(elem_start)
            }
        };
        elems.push((elem_start, elem_end));
    }
}

fn format_indented_json<T: serde::Serialize + ?Sized>(value: &T, elem_indent: &str, eol: &str) -> String {
    let pretty = serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".into());
    let mut out = String::with_capacity(pretty.len() + elem_indent.len() * 8);
    for (idx, line) in pretty.lines().enumerate() {
        if idx > 0 {
            out.push_str(eol);
        }
        out.push_str(elem_indent);
        let leading_spaces = line.len() - line.trim_start_matches(' ').len();
        let depth = leading_spaces / 2;
        for _ in 0..depth {
            out.push_str(elem_indent);
        }
        out.push_str(&line[depth * 2..]);
    }
    out
}

/// Finds the first `,` outside whitespace and comments starting at `from` before `limit`.
fn find_comma_outside_comments(text: &str, from: usize, limit: usize) -> Option<usize> {
    let b = text.as_bytes();
    let end = limit.min(b.len());
    let mut i = from.min(end);
    while i < end {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i] == b'/' && i + 1 < end && b[i + 1] == b'/' {
            while i < end && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'/' && i + 1 < end && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < end && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(end);
        } else if b[i] == b',' {
            return Some(i);
        } else {
            return None;
        }
    }
    None
}

/// Appends `value` to a top-level JSONC array (e.g. `keybindings.json`), preserving all comments,
/// line endings, and existing element formatting (like VS Code's `jsonc-parser` `modify(text, [-1], value)`).
pub fn append_jsonc_array_element<T: serde::Serialize + ?Sized>(text: &str, value: &T) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let Some((open, close, elems)) = top_level_array_elements(text) else {
        let rendered = format_indented_json(value, "    ", eol);
        return format!("[{eol}{rendered}{eol}]{eol}");
    };
    let indent = elems
        .first()
        .map(|&(es, _)| {
            let line_start = text[..es].rfind('\n').map_or(0, |p| p + 1);
            text[line_start..es].to_string()
        })
        .filter(|s| s.chars().all(char::is_whitespace) && !s.is_empty())
        .unwrap_or_else(|| "    ".into());
    let rendered = format_indented_json(value, &indent, eol);

    let mut out = text.to_string();
    let mut close_pos = close;
    if let Some(&(_, last_end)) = elems.last()
        && find_comma_outside_comments(&out, last_end, close_pos).is_none()
    {
        out.insert(last_end, ',');
        close_pos += 1;
    }

    let close_line_start = out[..close_pos].rfind('\n').map_or(0, |p| p + 1);
    let close_on_own_line = close_line_start > open && out[close_line_start..close_pos].trim().is_empty();
    if close_on_own_line {
        out.insert_str(close_line_start, &format!("{rendered}{eol}"));
    } else {
        let before = out[..close_pos].trim_end_matches([' ', '\t']);
        let trim_len = close_pos - before.len();
        out.replace_range(close_pos - trim_len..close_pos, &format!("{eol}{rendered}{eol}"));
    }
    out
}

/// Removes element `index` from a top-level JSONC array while keeping all surrounding comments and formatting.
/// Returns `text` unchanged when `text` is not a JSONC array or `index` is out of bounds.
pub fn remove_jsonc_array_element(text: &str, index: usize) -> String {
    let Some((_, close, elems)) = top_level_array_elements(text) else {
        return text.to_string();
    };
    let Some(&(elem_start, elem_end)) = elems.get(index) else {
        return text.to_string();
    };
    let line_start = text[..elem_start].rfind('\n').map_or(0, |p| p + 1);
    let own_line = text[line_start..elem_start].trim().is_empty();
    let start = if own_line { line_start } else { elem_start };

    let mut end = elem_end;
    let spaces = |s: &str| s.len() - s.trim_start_matches([' ', '\t']).len();
    let after = &text[end..];
    let ws = spaces(after);
    let had_comma = after[ws..].starts_with(',');
    if had_comma {
        end += ws + 1;
    }
    let rest = &text[end..];
    let ws_nl = rest.len() - rest.trim_start_matches([' ', '\t', '\r']).len();
    if own_line && rest[ws_nl..].starts_with('\n') {
        end += ws_nl + 1;
    } else if !own_line {
        end += spaces(rest);
    }

    let mut out = format!("{}{}", &text[..start], &text[end..]);
    // If we removed the last element (or one with no trailing comma after it), drop the preceding comma
    // so the array remains valid strict JSON as well as JSONC.
    let is_last = index + 1 == elems.len();
    if (is_last || !had_comma) && index > 0 {
        let prev_end = elems[index - 1].1;
        let search_limit = start.min(out.len()).min(close);
        if let Some(comma_pos) = find_comma_outside_comments(&out, prev_end, search_limit) {
            out.replace_range(comma_pos..comma_pos + 1, "");
        }
    }
    out
}

/// Updates property `key` inside object element `index` of a top-level JSONC array in place,
/// preserving comments both outside and inside that object.
pub fn set_jsonc_array_element_property(
    text: &str,
    index: usize,
    key: &str,
    value: &serde_json::Value,
) -> String {
    let Some((_, _, elems)) = top_level_array_elements(text) else {
        return text.to_string();
    };
    let Some(&(elem_start, elem_end)) = elems.get(index) else {
        return text.to_string();
    };
    let updated = set_jsonc_property(&text[elem_start..elem_end], key, value);
    format!("{}{}{}", &text[..elem_start], updated, &text[elem_end..])
}

/// Removes property `key` inside object element `index` of a top-level JSONC array in place,
/// preserving comments both outside and inside that object.
pub fn remove_jsonc_array_element_property(text: &str, index: usize, key: &str) -> String {
    let Some((_, _, elems)) = top_level_array_elements(text) else {
        return text.to_string();
    };
    let Some(&(elem_start, elem_end)) = elems.get(index) else {
        return text.to_string();
    };
    let updated = remove_jsonc_property(&text[elem_start..elem_end], key);
    format!("{}{}{}", &text[..elem_start], updated, &text[elem_end..])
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

    #[test]
    fn test_jsonc_array_edit_preserves_comments_and_formatting() {
        let src = "\
// Place your key bindings in this file to override the defaults
[
    // Save shortcut
    {
        \"key\": \"ctrl+alt+s\", // inline key comment
        \"command\": \"workbench.action.files.save\"
    }
    // footer comment
]
";
        // Update `"key"` in place without losing any comment.
        let updated = set_jsonc_array_element_property(src, 0, "key", &json!("ctrl+shift+s"));
        assert!(updated.contains("// Place your key bindings"));
        assert!(updated.contains("// Save shortcut"));
        assert!(updated.contains("// inline key comment"));
        assert!(updated.contains("// footer comment"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&updated).unwrap();
        assert_eq!(parsed[0]["key"], "ctrl+shift+s");

        // Add `"when"` then remove `"when"` in place.
        let with_when = set_jsonc_array_element_property(&updated, 0, "when", &json!("editorTextFocus"));
        assert!(with_when.contains("// inline key comment"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&with_when).unwrap();
        assert_eq!(parsed[0]["when"], "editorTextFocus");
        let without_when = remove_jsonc_array_element_property(&with_when, 0, "when");
        assert!(without_when.contains("// inline key comment"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&without_when).unwrap();
        assert!(parsed[0].get("when").is_none());

        // Append a second rule while preserving header, element, inline, and footer comments.
        let appended = append_jsonc_array_element(
            &without_when,
            &json!({ "key": "f2", "command": "editor.action.rename" }),
        );
        assert!(appended.contains("// Place your key bindings"));
        assert!(appended.contains("// Save shortcut"));
        assert!(appended.contains("// inline key comment"));
        assert!(appended.contains("// footer comment"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&appended).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["command"], "editor.action.rename");

        // Remove the second rule and verify valid strict JSON without dangling comma + comments intact.
        let removed = remove_jsonc_array_element(&appended, 1);
        assert!(removed.contains("// Place your key bindings"));
        assert!(removed.contains("// footer comment"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&removed).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0]["key"], "ctrl+shift+s");

        // Appending into an empty comments-only array preserves header and interior comments.
        let empty_commented = "// header\n[\n    // put rules here\n]\n";
        let added = append_jsonc_array_element(empty_commented, &json!({ "key": "f1", "command": "cmd" }));
        assert!(added.contains("// header") && added.contains("// put rules here"));
        let parsed: Vec<serde_json::Value> = parse_jsonc(&added).unwrap();
        assert_eq!(parsed.len(), 1);
    }
}
