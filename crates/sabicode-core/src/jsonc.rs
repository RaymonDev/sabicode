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
