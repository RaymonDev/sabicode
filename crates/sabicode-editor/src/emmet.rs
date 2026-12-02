//! Native Rust Emmet abbreviation parser, HTML/JSX/CSS expander, and tag actions,
//! ported from `reference/vscode/extensions/emmet/`.
//!
//! Produces VS Code snippet strings (`$1`, `$2`, `$0`) so expanded output hooks directly
//! into `EditorTab::insert_snippet` for live Tab / Shift+Tab / Esc tabstop navigation.

use std::collections::HashMap;
use std::ops::Range;

/// How an Emmet abbreviation should be interpreted in the current editor language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmmetSyntax {
    /// HTML / XML / JSX / TSX / Vue / Svelte / PHP / Handlebars / Astro.
    Markup { jsx: bool, xhtml: bool },
    /// CSS / SCSS / Sass / Less / Stylus.
    Stylesheet { sass: bool },
}

/// Resolves whether Emmet is active for `lang_id`, honoring `emmet.includeLanguages` and `emmet.excludeLanguages`.
pub fn syntax_for_language(
    lang_id: &str,
    include_languages: &HashMap<String, String>,
    exclude_languages: &[String],
) -> Option<EmmetSyntax> {
    let lower = lang_id.to_ascii_lowercase();
    if exclude_languages.iter().any(|e| e.eq_ignore_ascii_case(&lower)) {
        return None;
    }
    let effective = include_languages
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&lower))
        .map(|(_, v)| v.to_ascii_lowercase())
        .unwrap_or(lower);

    match effective.as_str() {
        "html" | "htm" | "handlebars" | "hbs" | "erb" | "php" | "razor" | "twig" | "ejs"
        | "njk" | "liquid" | "vue" | "vue-html" | "svelte" | "astro" | "blade" => {
            Some(EmmetSyntax::Markup { jsx: false, xhtml: false })
        }
        "xml" | "xsl" | "xhtml" | "svg" => Some(EmmetSyntax::Markup { jsx: false, xhtml: true }),
        "javascriptreact" | "typescriptreact" | "jsx" | "tsx" => {
            Some(EmmetSyntax::Markup { jsx: true, xhtml: true })
        }
        "css" | "scss" | "less" | "postcss" => Some(EmmetSyntax::Stylesheet { sass: false }),
        "sass" | "stylus" => Some(EmmetSyntax::Stylesheet { sass: true }),
        _ => None,
    }
}

/// Result of extracting and expanding an Emmet abbreviation at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmmetExpansion {
    /// The matched abbreviation text before the caret.
    pub abbreviation: String,
    /// Character offset within the line where the abbreviation begins.
    pub line_start_char: usize,
    /// Expanded snippet string containing `$1`, `$2`, ..., `$0` tabstops.
    pub snippet: String,
    /// Human-readable preview (with snippet placeholders stripped) for Suggest descriptions.
    pub preview: String,
}

/// Extracts the Emmet abbreviation immediately preceding the caret on `line_before_caret`,
/// returning `(abbreviation_slice, start_char_index_in_line)`.
pub fn extract_abbreviation(line_before_caret: &str, syntax: EmmetSyntax) -> Option<(&str, usize)> {
    if line_before_caret.is_empty() {
        return None;
    }
    let chars: Vec<(usize, char)> = line_before_caret.char_indices().collect();
    let mut i = chars.len();
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;

    while i > 0 {
        let (_, ch) = chars[i - 1];
        match ch {
            '}' => {
                brace_depth += 1;
                i -= 1;
                continue;
            }
            '{' => {
                if brace_depth == 0 {
                    break;
                }
                brace_depth -= 1;
                i -= 1;
                continue;
            }
            ']' => {
                bracket_depth += 1;
                i -= 1;
                continue;
            }
            '[' => {
                if bracket_depth == 0 {
                    break;
                }
                bracket_depth -= 1;
                i -= 1;
                continue;
            }
            ')' if matches!(syntax, EmmetSyntax::Markup { .. }) => {
                paren_depth += 1;
                i -= 1;
                continue;
            }
            '(' if matches!(syntax, EmmetSyntax::Markup { .. }) => {
                if paren_depth == 0 {
                    break;
                }
                paren_depth -= 1;
                i -= 1;
                continue;
            }
            _ => {}
        }

        if brace_depth > 0 || bracket_depth > 0 {
            i -= 1;
            continue;
        }

        let allowed = match syntax {
            EmmetSyntax::Markup { .. } => {
                ch.is_ascii_alphanumeric()
                    || matches!(
                        ch,
                        '_' | '-' | '.' | '#' | '>' | '+' | '^' | '*' | '$' | '@' | ':' | '!'
                    )
            }
            EmmetSyntax::Stylesheet { .. } => {
                ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '-' | ':' | '#' | '.' | '%' | '!' | '+' | '@')
            }
        };
        if !allowed {
            break;
        }
        i -= 1;
    }

    if brace_depth != 0 || bracket_depth != 0 || paren_depth != 0 || i >= chars.len() {
        return None;
    }

    // Do not trigger inside an already-open HTML tag (`<div|`) or after `/` (`</div|`).
    if i > 0 {
        let prev = chars[i - 1].1;
        if matches!(syntax, EmmetSyntax::Markup { .. }) && matches!(prev, '<' | '/' | '=' | '"') {
            return None;
        }
        if matches!(syntax, EmmetSyntax::Stylesheet { .. }) && matches!(prev, ':' | '/' | '"') {
            return None;
        }
    }

    let start_byte = chars[i].0;
    let abbr = &line_before_caret[start_byte..];
    if abbr.is_empty() {
        return None;
    }
    // Reject purely numeric tokens or stray punctuation.
    if abbr.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return None;
    }
    Some((abbr, i))
}

/// Attempts to expand an Emmet abbreviation at the end of `line_before_caret`.
pub fn expand_at_line(
    line_before_caret: &str,
    syntax: EmmetSyntax,
    indent_unit: &str,
    base_indent: &str,
) -> Option<EmmetExpansion> {
    let (abbr, line_start_char) = extract_abbreviation(line_before_caret, syntax)?;
    let raw_snippet = expand_abbreviation(abbr, syntax, indent_unit, None)?;
    let snippet = apply_base_indent(&raw_snippet, base_indent);
    let preview = strip_snippet_markers(&raw_snippet);
    Some(EmmetExpansion {
        abbreviation: abbr.to_string(),
        line_start_char,
        snippet,
        preview,
    })
}

/// Expands an arbitrary Emmet `abbr` string into a VS Code snippet.
/// If `wrapped_content` is `Some(text)`, places `text` inside the deepest leaf node.
pub fn expand_abbreviation(
    abbr: &str,
    syntax: EmmetSyntax,
    indent_unit: &str,
    wrapped_content: Option<&str>,
) -> Option<String> {
    let abbr = abbr.trim();
    if abbr.is_empty() {
        return None;
    }
    match syntax {
        EmmetSyntax::Stylesheet { sass } => expand_css(abbr, sass),
        EmmetSyntax::Markup { jsx, xhtml } => {
            expand_markup(abbr, jsx, xhtml, indent_unit, wrapped_content)
        }
    }
}

fn apply_base_indent(snippet: &str, base_indent: &str) -> String {
    if base_indent.is_empty() || !snippet.contains('\n') {
        return snippet.to_string();
    }
    let mut out = String::with_capacity(snippet.len() + base_indent.len() * 4);
    for (idx, line) in snippet.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(base_indent);
            }
        }
        out.push_str(line);
    }
    out
}

/// Strips `$0`, `$1`, `${1:text}` placeholders for human-readable Suggest previews.
pub fn strip_snippet_markers(snippet: &str) -> String {
    let bytes = snippet.as_bytes();
    let mut out = String::with_capacity(snippet.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(close) = snippet[i + 2..].find('}') {
                    let inner = &snippet[i + 2..i + 2 + close];
                    if let Some((_, def)) = inner.split_once(':') {
                        out.push_str(def);
                    }
                    i += close + 3;
                    continue;
                }
            } else if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
                i += 2;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                continue;
            }
        }
        let ch = snippet[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

// =================================================================================================
// HTML / XML / JSX Markup Abbreviation Parser & Renderer
// =================================================================================================

#[derive(Debug, Clone)]
struct MarkupAttr {
    name: String,
    value: Option<String>,
}

#[derive(Debug, Clone)]
struct MarkupNode {
    /// Empty string for a grouping container `(...)`.
    tag: String,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<MarkupAttr>,
    text: Option<String>,
    repeat: usize,
    children: Vec<MarkupNode>,
    is_group: bool,
    lorem_words: Option<usize>,
}

impl MarkupNode {
    fn group() -> Self {
        Self {
            tag: String::new(),
            id: None,
            classes: Vec::new(),
            attrs: Vec::new(),
            text: None,
            repeat: 1,
            children: Vec::new(),
            is_group: true,
            lorem_words: None,
        }
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_inline_tag(tag: &str) -> bool {
    matches!(
        tag,
        "a" | "abbr"
            | "b"
            | "bdo"
            | "br"
            | "button"
            | "cite"
            | "code"
            | "dfn"
            | "em"
            | "i"
            | "img"
            | "input"
            | "kbd"
            | "label"
            | "mark"
            | "q"
            | "s"
            | "samp"
            | "small"
            | "span"
            | "strong"
            | "sub"
            | "sup"
            | "time"
            | "u"
            | "var"
    )
}

/// Resolves Emmet's implicit tag when a node omits a tag name (e.g. `.item` inside `ul` -> `li`).
fn implicit_tag_for(parent: Option<&str>) -> &'static str {
    match parent {
        Some("ul" | "ol" | "menu") => "li",
        Some("table" | "tbody" | "thead" | "tfoot") => "tr",
        Some("tr") => "td",
        Some("colgroup") => "col",
        Some("select" | "optgroup") => "option",
        Some("dl") => "dt",
        Some("picture") => "source",
        Some("p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "span" | "a" | "em" | "strong" | "label" | "button") => {
            "span"
        }
        _ => "div",
    }
}

/// Checks built-in Emmet HTML aliases (`!`, `link:css`, `input:checkbox`, `btn`, `a`, `img`, ...).
fn expand_markup_alias(abbr: &str, jsx: bool, xhtml: bool, indent: &str) -> Option<String> {
    let sc = if xhtml { " /" } else { "" };
    let cls_attr = if jsx { "className" } else { "class" };
    match abbr {
        "!" | "html:5" => Some(format!(
            "<!DOCTYPE html>\n<html lang=\"${{1:en}}\">\n<head>\n{indent}<meta charset=\"UTF-8\"{sc}>\n{indent}<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\"{sc}>\n{indent}<title>${{2:Document}}</title>\n</head>\n<body>\n{indent}$0\n</body>\n</html>"
        )),
        "doc" | "doc4" => Some(format!(
            "<html>\n<head>\n{indent}<meta charset=\"UTF-8\"{sc}>\n{indent}<title>${{1:Document}}</title>\n</head>\n<body>\n{indent}$0\n</body>\n</html>"
        )),
        "link:css" => Some(format!("<link rel=\"stylesheet\" href=\"${{1:style.css}}\"{sc}>$0")),
        "link:favicon" => Some(format!(
            "<link rel=\"shortcut icon\" href=\"${{1:favicon.ico}}\" type=\"image/x-icon\"{sc}>$0"
        )),
        "script:src" => Some("<script src=\"$1\"></script>$0".into()),
        "meta:vp" => Some(format!(
            "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\"{sc}>$0"
        )),
        "meta:utf" => Some(format!("<meta charset=\"UTF-8\"{sc}>$0")),
        "a:link" => Some("<a href=\"https://$1\">$2</a>$0".into()),
        "a:mail" => Some("<a href=\"mailto:$1\">$2</a>$0".into()),
        "a:tel" => Some("<a href=\"tel:+$1\">$2</a>$0".into()),
        "btn" => Some("<button>$1</button>$0".into()),
        "btn:s" => Some("<button type=\"submit\">$1</button>$0".into()),
        "btn:r" => Some("<button type=\"reset\">$1</button>$0".into()),
        "btn:b" => Some("<button type=\"button\">$1</button>$0".into()),
        "btn:d" => Some("<button disabled=\"disabled\">$1</button>$0".into()),
        "form:get" => Some(format!("<form action=\"$1\" method=\"get\">\n{indent}$0\n</form>")),
        "form:post" => Some(format!("<form action=\"$1\" method=\"post\">\n{indent}$0\n</form>")),
        "ul+" => Some(format!("<ul>\n{indent}<li>$1</li>\n</ul>$0")),
        "ol+" => Some(format!("<ol>\n{indent}<li>$1</li>\n</ol>$0")),
        "dl+" => Some(format!("<dl>\n{indent}<dt>$1</dt>\n{indent}<dd>$2</dd>\n</dl>$0")),
        "table+" => Some(format!(
            "<table>\n{indent}<tr>\n{indent}{indent}<td>$1</td>\n{indent}</tr>\n</table>$0"
        )),
        "select+" => Some(format!(
            "<select name=\"$1\" id=\"$2\">\n{indent}<option value=\"$3\">$4</option>\n</select>$0"
        )),
        "bq" => Some("<blockquote>$1</blockquote>$0".into()),
        "hdr" => Some("<header>$1</header>$0".into()),
        "ftr" => Some("<footer>$1</footer>$0".into()),
        "sect" => Some("<section>$1</section>$0".into()),
        "art" => Some("<article>$1</article>$0".into()),
        "str" => Some("<strong>$1</strong>$0".into()),
        "c" => Some("<!-- $1 -->$0".into()),
        "cc:ie" => Some("<!--[if IE]>$1<![endif]-->".into()),
        s if s.starts_with("input:") || s.starts_with("inp:") => {
            let kind = s.split_once(':')?.1;
            let ty = match kind {
                "t" | "text" => "text",
                "c" | "checkbox" => "checkbox",
                "r" | "radio" => "radio",
                "s" | "submit" => "submit",
                "b" | "button" => "button",
                "e" | "email" => "email",
                "p" | "password" => "password",
                "n" | "number" => "number",
                "f" | "file" => "file",
                "h" | "hidden" => "hidden",
                "d" | "date" => "date",
                "search" => "search",
                "tel" => "tel",
                "url" => "url",
                "range" => "range",
                "color" => "color",
                _ => return None,
            };
            Some(format!("<input type=\"{ty}\" name=\"$1\" id=\"$2\"{sc}>$0"))
        }
        "div." => Some(format!("<div {cls_attr}=\"$1\">$2</div>$0")),
        _ => None,
    }
}

/// Default attributes Emmet adds to common tags (`a`, `img`, `input`, `link`, `form`, `label`, `iframe`, `script`).
fn default_attrs_for(tag: &str, existing: &[MarkupAttr]) -> Vec<MarkupAttr> {
    let has = |name: &str| existing.iter().any(|a| a.name == name);
    let mut out = Vec::new();
    match tag {
        "a" if !has("href") => out.push(MarkupAttr { name: "href".into(), value: Some(String::new()) }),
        "img" => {
            if !has("src") {
                out.push(MarkupAttr { name: "src".into(), value: Some(String::new()) });
            }
            if !has("alt") {
                out.push(MarkupAttr { name: "alt".into(), value: Some(String::new()) });
            }
        }
        "input" if !has("type") => {
            out.push(MarkupAttr { name: "type".into(), value: Some("text".into()) });
        }
        "link" => {
            if !has("rel") {
                out.push(MarkupAttr { name: "rel".into(), value: Some("stylesheet".into()) });
            }
            if !has("href") {
                out.push(MarkupAttr { name: "href".into(), value: Some(String::new()) });
            }
        }
        "form" if !has("action") => {
            out.push(MarkupAttr { name: "action".into(), value: Some(String::new()) });
        }
        "label" if !has("for") => {
            out.push(MarkupAttr { name: "for".into(), value: Some(String::new()) });
        }
        "iframe" => {
            if !has("src") {
                out.push(MarkupAttr { name: "src".into(), value: Some(String::new()) });
            }
            if !has("frameborder") {
                out.push(MarkupAttr { name: "frameborder".into(), value: Some("0".into()) });
            }
        }
        "area" => {
            if !has("shape") {
                out.push(MarkupAttr { name: "shape".into(), value: Some(String::new()) });
            }
            if !has("coords") {
                out.push(MarkupAttr { name: "coords".into(), value: Some(String::new()) });
            }
            if !has("href") {
                out.push(MarkupAttr { name: "href".into(), value: Some(String::new()) });
            }
            if !has("alt") {
                out.push(MarkupAttr { name: "alt".into(), value: Some(String::new()) });
            }
        }
        _ => {}
    }
    out
}

/// Recognizes standard HTML/SVG tag names or JSX PascalCase components so random prose words don't falsely expand on Tab.
fn is_plausible_markup_tag(tag: &str, jsx: bool) -> bool {
    if tag.is_empty() {
        return true;
    }
    if jsx && tag.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
        return tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    }
    // Web components contain a hyphen (`my-button`).
    if tag.contains('-') && tag.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
        return tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    }
    if tag.contains(':') {
        let base = tag.split(':').next().unwrap_or("");
        if matches!(base, "input" | "inp" | "btn" | "a" | "link" | "meta" | "form" | "script") {
            return true;
        }
    }
    matches!(
        tag,
        "a" | "abbr"
            | "address"
            | "area"
            | "article"
            | "aside"
            | "audio"
            | "b"
            | "base"
            | "bdi"
            | "bdo"
            | "blockquote"
            | "body"
            | "br"
            | "button"
            | "canvas"
            | "caption"
            | "cite"
            | "code"
            | "col"
            | "colgroup"
            | "data"
            | "datalist"
            | "dd"
            | "del"
            | "details"
            | "dfn"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "em"
            | "embed"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "i"
            | "iframe"
            | "img"
            | "input"
            | "ins"
            | "kbd"
            | "label"
            | "legend"
            | "li"
            | "link"
            | "main"
            | "map"
            | "mark"
            | "menu"
            | "meta"
            | "meter"
            | "nav"
            | "noscript"
            | "object"
            | "ol"
            | "optgroup"
            | "option"
            | "output"
            | "p"
            | "param"
            | "picture"
            | "pre"
            | "progress"
            | "q"
            | "rp"
            | "rt"
            | "ruby"
            | "s"
            | "samp"
            | "script"
            | "search"
            | "section"
            | "select"
            | "slot"
            | "small"
            | "source"
            | "span"
            | "strong"
            | "style"
            | "sub"
            | "summary"
            | "sup"
            | "svg"
            | "path"
            | "circle"
            | "rect"
            | "line"
            | "g"
            | "table"
            | "tbody"
            | "td"
            | "template"
            | "textarea"
            | "tfoot"
            | "th"
            | "thead"
            | "time"
            | "title"
            | "tr"
            | "track"
            | "u"
            | "ul"
            | "var"
            | "video"
            | "wbr"
    )
}

struct MarkupParser<'a> {
    input: &'a str,
    pos: usize,
    jsx: bool,
}

impl<'a> MarkupParser<'a> {
    fn new(input: &'a str, jsx: bool) -> Self {
        Self { input, pos: 0, jsx }
    }

    fn peek(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn parse_tree(&mut self) -> Option<Vec<MarkupNode>> {
        let mut root = MarkupNode::group();
        // Stack of indices along the active path into `root.children`.
        let mut path: Vec<usize> = Vec::new();
        let mut expect_node = true;

        while self.pos < self.input.len() {
            if expect_node {
                let node = if self.peek() == Some('(') {
                    self.bump();
                    let sub_start = self.pos;
                    let mut depth = 1usize;
                    while let Some(c) = self.peek() {
                        if c == '(' {
                            depth += 1;
                        } else if c == ')' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        self.bump();
                    }
                    if depth != 0 {
                        return None;
                    }
                    let sub_str = &self.input[sub_start..self.pos];
                    self.bump(); // consume ')'
                    let mut sub = MarkupParser::new(sub_str, self.jsx);
                    let children = sub.parse_tree()?;
                    let mut g = MarkupNode::group();
                    g.children = children;
                    if self.peek() == Some('*') {
                        g.repeat = self.parse_repeat()?;
                    }
                    g
                } else {
                    self.parse_single_node()?
                };

                let parent = node_at_path_mut(&mut root, &path);
                parent.children.push(node);
                let new_idx = parent.children.len() - 1;
                path.push(new_idx);
                expect_node = false;
            } else {
                match self.peek() {
                    Some('>') => {
                        self.bump();
                        // Keep `path` pointing at the newly pushed node so the next node becomes its child.
                        expect_node = true;
                    }
                    Some('+') => {
                        self.bump();
                        // Pop to parent so the next node is a sibling.
                        path.pop();
                        expect_node = true;
                    }
                    Some('^') => {
                        // Pop current node plus one level for every `^`.
                        path.pop();
                        while self.peek() == Some('^') {
                            self.bump();
                            path.pop();
                        }
                        expect_node = true;
                    }
                    Some(_) => return None,
                    None => break,
                }
            }
        }

        if expect_node || root.children.is_empty() {
            return None;
        }
        Some(root.children)
    }

    fn parse_repeat(&mut self) -> Option<usize> {
        if self.bump() != Some('*') {
            return None;
        }
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        let n: usize = self.input[start..self.pos].parse().ok()?;
        if n == 0 || n > 200 {
            return None;
        }
        Some(n)
    }

    fn parse_ident(&mut self) -> String {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '$' | '@' | ':'))
        {
            self.bump();
        }
        self.input[start..self.pos].to_string()
    }

    fn parse_single_node(&mut self) -> Option<MarkupNode> {
        let start = self.pos;
        // Optional tag name (only if starting with letter or `lorem`)
        let tag = if self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            let t = self.parse_ident();
            if let Some(words) = parse_lorem_token(&t) {
                let mut node = MarkupNode {
                    tag: String::new(),
                    id: None,
                    classes: Vec::new(),
                    attrs: Vec::new(),
                    text: None,
                    repeat: 1,
                    children: Vec::new(),
                    is_group: false,
                    lorem_words: Some(words),
                };
                if self.peek() == Some('*') {
                    node.repeat = self.parse_repeat()?;
                }
                return Some(node);
            }
            t
        } else {
            String::new()
        };

        let mut id = None;
        let mut classes = Vec::new();
        let mut attrs = Vec::new();
        let mut text = None;
        let mut repeat = 1usize;

        while let Some(ch) = self.peek() {
            match ch {
                '#' => {
                    self.bump();
                    let val = self.parse_ident();
                    if val.is_empty() {
                        return None;
                    }
                    id = Some(val);
                }
                '.' => {
                    self.bump();
                    let val = self.parse_ident();
                    if val.is_empty() {
                        return None;
                    }
                    classes.push(val);
                }
                '[' => {
                    self.bump();
                    let attr_start = self.pos;
                    while let Some(c) = self.peek() {
                        if c == ']' {
                            break;
                        }
                        self.bump();
                    }
                    if self.peek() != Some(']') {
                        return None;
                    }
                    let inner = &self.input[attr_start..self.pos];
                    self.bump(); // consume ']'
                    attrs.extend(parse_attrs(inner));
                }
                '{' => {
                    self.bump();
                    let text_start = self.pos;
                    let mut depth = 1usize;
                    while let Some(c) = self.peek() {
                        if c == '{' {
                            depth += 1;
                        } else if c == '}' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        self.bump();
                    }
                    if depth != 0 {
                        return None;
                    }
                    text = Some(self.input[text_start..self.pos].to_string());
                    self.bump(); // consume '}'
                }
                '*' => {
                    repeat = self.parse_repeat()?;
                }
                '>' | '+' | '^' | ')' => break,
                _ => return None,
            }
        }

        if self.pos == start {
            return None;
        }
        // Reject bare identifiers that aren't valid tags AND have no Emmet operators (`#`, `.`, `[`, `{`, `*`).
        let has_emmet_syntax = id.is_some()
            || !classes.is_empty()
            || !attrs.is_empty()
            || text.is_some()
            || repeat > 1;
        if !has_emmet_syntax && !is_plausible_markup_tag(&tag, self.jsx) {
            return None;
        }

        Some(MarkupNode {
            tag,
            id,
            classes,
            attrs,
            text,
            repeat,
            children: Vec::new(),
            is_group: false,
            lorem_words: None,
        })
    }
}

fn node_at_path_mut<'a>(root: &'a mut MarkupNode, path: &[usize]) -> &'a mut MarkupNode {
    let mut cur = root;
    for &idx in path {
        cur = &mut cur.children[idx];
    }
    cur
}

fn parse_attrs(inner: &str) -> Vec<MarkupAttr> {
    let mut out = Vec::new();
    let bytes = inner.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = inner[name_start..i].to_string();
        if name.is_empty() {
            break;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let v_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = inner[v_start..i].to_string();
                if i < bytes.len() {
                    i += 1;
                }
                out.push(MarkupAttr { name, value: Some(val) });
            } else {
                let v_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                out.push(MarkupAttr {
                    name,
                    value: Some(inner[v_start..i].to_string()),
                });
            }
        } else {
            out.push(MarkupAttr { name, value: None });
        }
    }
    out
}

fn parse_lorem_token(t: &str) -> Option<usize> {
    if t == "lorem" || t == "lipsum" {
        return Some(30);
    }
    let rest = t.strip_prefix("lorem").or_else(|| t.strip_prefix("lipsum"))?;
    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
        return rest.parse::<usize>().ok().filter(|&n| n > 0 && n <= 500);
    }
    None
}

const LOREM_WORDS: &[&str] = &[
    "Lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipisicing", "elit",
    "Sed", "do", "eiusmod", "tempor", "incididunt", "ut", "labore", "et", "dolore",
    "magna", "aliqua", "Ut", "enim", "ad", "minim", "veniam", "quis", "nostrud",
    "exercitation", "ullamco", "laboris", "nisi", "ut", "aliquip", "ex", "ea",
    "commodo", "consequat", "Duis", "aute", "irure", "dolor", "in", "reprehenderit",
    "voluptate", "velit", "esse", "cillum", "dolore", "eu", "fugiat", "nulla", "pariatur",
];

fn generate_lorem(words: usize, seed_offset: usize) -> String {
    let mut out = String::new();
    for i in 0..words {
        if i > 0 {
            out.push(' ');
        }
        let w = LOREM_WORDS[(i + seed_offset) % LOREM_WORDS.len()];
        out.push_str(w);
    }
    out.push('.');
    out
}

/// Replaces Emmet `$` numbering (`$`, `$$`, `$@-`, `$@5`, `$@-5`) for item `idx` (0-based) out of `total`.
fn substitute_numbering(s: &str, idx: usize, total: usize) -> String {
    if !s.contains('$') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 4);
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let mut count = 0;
            while i < bytes.len() && bytes[i] == b'$' {
                count += 1;
                i += 1;
            }
            let mut descending = false;
            let mut base: usize = 1;
            if i < bytes.len() && bytes[i] == b'@' {
                i += 1;
                if i < bytes.len() && bytes[i] == b'-' {
                    descending = true;
                    i += 1;
                }
                let num_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i > num_start {
                    base = s[num_start..i].parse().unwrap_or(1);
                }
            }
            let num = if descending {
                base + total.saturating_sub(1 + idx)
            } else {
                base + idx
            };
            out.push_str(&format!("{num:0>width$}", width = count));
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn expand_markup(
    abbr: &str,
    jsx: bool,
    xhtml: bool,
    indent_unit: &str,
    wrapped_content: Option<&str>,
) -> Option<String> {
    if wrapped_content.is_none()
        && let Some(alias) = expand_markup_alias(abbr, jsx, xhtml, indent_unit)
    {
        return Some(alias);
    }

    let mut parser = MarkupParser::new(abbr, jsx);
    let nodes = parser.parse_tree()?;
    let mut out = String::new();
    let mut tabstop = 1usize;
    let mut wrapped_used = wrapped_content;
    render_markup_list(
        &nodes,
        None,
        0,
        jsx,
        xhtml,
        indent_unit,
        0,
        1,
        &mut tabstop,
        &mut wrapped_used,
        &mut out,
    );
    if !out.contains("$0") {
        out.push_str("$0");
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn render_markup_list(
    nodes: &[MarkupNode],
    parent_tag: Option<&str>,
    depth: usize,
    jsx: bool,
    xhtml: bool,
    indent_unit: &str,
    parent_idx: usize,
    parent_total: usize,
    tabstop: &mut usize,
    wrapped: &mut Option<&str>,
    out: &mut String,
) {
    let multiline = nodes.len() > 1
        || nodes.iter().any(|n| n.repeat > 1 || !n.children.is_empty());
    let mut first_item = true;

    for node in nodes {
        let count = node.repeat;
        for r in 0..count {
            let (idx, total) = if count > 1 {
                (r, count)
            } else {
                (parent_idx, parent_total)
            };
            if !first_item && multiline {
                out.push('\n');
                for _ in 0..depth {
                    out.push_str(indent_unit);
                }
            }
            first_item = false;

            if let Some(words) = node.lorem_words {
                out.push_str(&generate_lorem(words, idx * 7));
                continue;
            }

            if node.is_group {
                render_markup_list(
                    &node.children,
                    parent_tag,
                    depth,
                    jsx,
                    xhtml,
                    indent_unit,
                    idx,
                    total,
                    tabstop,
                    wrapped,
                    out,
                );
                continue;
            }

            let raw_tag = if node.tag.is_empty() {
                implicit_tag_for(parent_tag).to_string()
            } else {
                substitute_numbering(&node.tag, idx, total)
            };
            let (tag_raw, mut extra_attrs) = expand_compound_tag_alias(&raw_tag);
            let is_void = is_void_tag(&tag_raw);

            out.push('<');
            out.push_str(&tag_raw);

            if let Some(id_val) = &node.id {
                out.push_str(" id=\"");
                out.push_str(&substitute_numbering(id_val, idx, total));
                out.push('"');
            }
            if !node.classes.is_empty() {
                let cls_key = if jsx { "className" } else { "class" };
                let joined: Vec<String> = node
                    .classes
                    .iter()
                    .map(|c| substitute_numbering(c, idx, total))
                    .collect();
                out.push(' ');
                out.push_str(cls_key);
                out.push_str("=\"");
                out.push_str(&joined.join(" "));
                out.push('"');
            }

            extra_attrs.extend(node.attrs.clone());
            let mut all_attrs = default_attrs_for(&tag_raw, &extra_attrs);
            all_attrs.extend(extra_attrs);
            for a in all_attrs {
                let name = substitute_numbering(&a.name, idx, total);
                out.push(' ');
                out.push_str(&name);
                match a.value {
                    Some(v) if v.is_empty() => {
                        out.push_str("=\"$");
                        out.push_str(&tabstop.to_string());
                        *tabstop += 1;
                        out.push('"');
                    }
                    Some(v) => {
                        out.push_str("=\"");
                        out.push_str(&substitute_numbering(&v, idx, total));
                        out.push('"');
                    }
                    None => {}
                }
            }

            if is_void {
                if xhtml {
                    out.push_str(" />");
                } else {
                    out.push('>');
                }
                continue;
            }
            out.push('>');

            if !node.children.is_empty() {
                let child_block = !is_inline_tag(&tag_raw)
                    && (node.children.len() > 1
                        || node.children.iter().any(|c| {
                            c.repeat > 1
                                || !c.children.is_empty()
                                || (c.lorem_words.is_none() && !is_inline_tag(&c.tag))
                        }));
                if let Some(txt) = &node.text {
                    out.push_str(&substitute_numbering(txt, idx, total));
                }
                if child_block {
                    out.push('\n');
                    for _ in 0..=depth {
                        out.push_str(indent_unit);
                    }
                }
                render_markup_list(
                    &node.children,
                    Some(&tag_raw),
                    depth + 1,
                    jsx,
                    xhtml,
                    indent_unit,
                    idx,
                    total,
                    tabstop,
                    wrapped,
                    out,
                );
                if child_block {
                    out.push('\n');
                    for _ in 0..depth {
                        out.push_str(indent_unit);
                    }
                }
            } else if let Some(txt) = &node.text {
                out.push_str(&substitute_numbering(txt, idx, total));
            } else if let Some(content) = wrapped.take() {
                if content.contains('\n') {
                    out.push('\n');
                    for line in content.lines() {
                        for _ in 0..=depth {
                            out.push_str(indent_unit);
                        }
                        out.push_str(line);
                        out.push('\n');
                    }
                    for _ in 0..depth {
                        out.push_str(indent_unit);
                    }
                } else {
                    out.push_str(content);
                }
            } else {
                out.push('$');
                out.push_str(&tabstop.to_string());
                *tabstop += 1;
            }

            out.push_str("</");
            out.push_str(&tag_raw);
            out.push('>');
        }
    }
}

/// Resolves shorthand node aliases like `input:checkbox` or `btn:s` when used inside compound expressions.
fn expand_compound_tag_alias(raw: &str) -> (String, Vec<MarkupAttr>) {
    if let Some((base, sub)) = raw.split_once(':') {
        match base {
            "input" | "inp" => {
                let ty = match sub {
                    "t" | "text" => "text",
                    "c" | "checkbox" => "checkbox",
                    "r" | "radio" => "radio",
                    "s" | "submit" => "submit",
                    "b" | "button" => "button",
                    "e" | "email" => "email",
                    "p" | "password" => "password",
                    "n" | "number" => "number",
                    "f" | "file" => "file",
                    "h" | "hidden" => "hidden",
                    "d" | "date" => "date",
                    other => other,
                };
                return (
                    "input".into(),
                    vec![MarkupAttr { name: "type".into(), value: Some(ty.into()) }],
                );
            }
            "btn" => {
                let ty = match sub {
                    "s" => "submit",
                    "r" => "reset",
                    "b" => "button",
                    other => other,
                };
                return (
                    "button".into(),
                    vec![MarkupAttr { name: "type".into(), value: Some(ty.into()) }],
                );
            }
            _ => {}
        }
    } else if raw == "btn" {
        return ("button".into(), Vec::new());
    }
    (raw.to_string(), Vec::new())
}

// =================================================================================================
// EditorTab Emmet Integration
// =================================================================================================

impl crate::EditorTab {
    fn emmet_indent_unit(&self) -> String {
        if self.insert_spaces {
            " ".repeat(self.tab_size.max(1))
        } else {
            "\t".to_string()
        }
    }

    /// Computes an Emmet expansion at the primary cursor if one matches.
    pub fn emmet_expansion_at_cursor(
        &self,
        include_languages: &HashMap<String, String>,
        exclude_languages: &[String],
    ) -> Option<(usize, EmmetExpansion)> {
        if self.cursors.len() != 1 || !self.primary_cursor().is_empty() {
            return None;
        }
        let syntax = syntax_for_language(&self.language.id, include_languages, exclude_languages)?;
        let head = self.primary_cursor().head.min(self.buffer.len_chars());
        let rope = self.buffer.rope();
        let line_idx = rope.char_to_line(head);
        let line_start = rope.line_to_char(line_idx);
        // Abbreviations are short: look at most 1,000 characters back, so a long minified line does not
        // cost a full-line copy on every keystroke (this also runs for the suggest widget).
        let scan_start = line_start.max(head.saturating_sub(1000));
        let before: String = rope.slice(scan_start..head).to_string();
        let base_indent: String = rope
            .chars_at(line_start)
            .take(head - line_start)
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let indent_unit = self.emmet_indent_unit();
        let exp = expand_at_line(&before, syntax, &indent_unit, &base_indent)?;
        if exp.line_start_char == 0 && scan_start > line_start {
            return None;
        }
        Some((scan_start + exp.line_start_char, exp))
    }

    /// Expands the Emmet abbreviation at the primary cursor using interactive snippet tabstops.
    pub fn try_expand_emmet(
        &mut self,
        include_languages: &HashMap<String, String>,
        exclude_languages: &[String],
    ) -> bool {
        let Some((replace_start, exp)) =
            self.emmet_expansion_at_cursor(include_languages, exclude_languages)
        else {
            return false;
        };
        self.insert_snippet(replace_start, &exp.snippet, Vec::new());
        true
    }

    /// Wraps the current selection (or current line when empty) with an Emmet abbreviation.
    pub fn emmet_wrap_with_abbreviation(
        &mut self,
        abbr: &str,
        include_languages: &HashMap<String, String>,
        exclude_languages: &[String],
    ) -> bool {
        let syntax = syntax_for_language(&self.language.id, include_languages, exclude_languages)
            .unwrap_or(EmmetSyntax::Markup { jsx: false, xhtml: false });
        let sel = self.primary_cursor().selection_range();
        let rope = self.buffer.rope();
        let range = if sel.start < sel.end {
            sel
        } else {
            let line = rope.char_to_line(sel.start.min(rope.len_chars()));
            let ls = rope.line_to_char(line);
            let raw = rope.line(line).to_string();
            let trimmed_len = raw.trim_end_matches(['\r', '\n']).chars().count();
            let lead = raw.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            (ls + lead)..(ls + trimmed_len)
        };
        let selected: String = rope.slice(range.clone()).to_string();
        let line = rope.char_to_line(range.start.min(rope.len_chars()));
        let line_str = rope.line(line).to_string();
        let base_indent: String = line_str.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        let indent_unit = self.emmet_indent_unit();
        let Some(raw_snip) = expand_abbreviation(abbr, syntax, &indent_unit, Some(&selected)) else {
            return false;
        };
        let snippet = apply_base_indent(&raw_snip, &base_indent);
        // Position primary caret at range.end so `insert_snippet` replaces `range.start..range.end`.
        self.cursors = vec![crate::Cursor { anchor: range.end, head: range.end }];
        self.insert_snippet(range.start, &snippet, Vec::new());
        true
    }

    /// `editor.emmet.action.balanceOut`: expands the selection to the enclosing HTML/JSX tag.
    pub fn emmet_balance_outward(&mut self) -> bool {
        let text = self.buffer.text();
        let sel = self.primary_cursor().selection_range();
        let Some(next) = balance_outward(&text, sel) else {
            return false;
        };
        self.cursors = vec![crate::Cursor { anchor: next.start, head: next.end }];
        true
    }

    /// `editor.emmet.action.removeTag`: unwraps the enclosing HTML/JSX tag around the caret.
    pub fn emmet_remove_tag(&mut self) -> bool {
        let text = self.buffer.text();
        let head = self.primary_cursor().head.min(self.buffer.len_chars());
        let Some((range, inner)) = remove_enclosing_tag(&text, head) else {
            return false;
        };
        let new_head = range.start;
        self.buffer.apply_edits(vec![sabicode_buffer::TextEdit {
            range,
            new_text: inner,
        }]);
        self.cursors = vec![crate::Cursor { anchor: new_head, head: new_head }];
        self.clamp_cursors();
        true
    }
}

// =================================================================================================
// CSS / SCSS / LESS Abbreviation Expander
// =================================================================================================

fn expand_css(raw: &str, sass: bool) -> Option<String> {
    let end = if sass { "" } else { ";" };
    let (abbr, important) = match raw.strip_suffix('!') {
        Some(rest) if !rest.is_empty() => (rest, " !important"),
        _ => (raw, ""),
    };

    // 1. Exact static CSS shortcuts (`df`, `fdc`, `aic`, `jcc`, `dn`, `db`, `pos:a`, ...).
    if let Some((prop, val)) = css_static_shortcut(abbr) {
        return Some(format!("{prop}: {val}{important}{end}$0"));
    }

    // 2. Property + color shortcut (`c#333`, `bg#fff`, `bgc#123456`, `bdc#ccc`).
    if let Some((prefix, hex_raw)) = abbr.split_once('#')
        && !hex_raw.is_empty()
        && hex_raw.chars().all(|c| c.is_ascii_hexdigit())
        && let Some(prop) = match prefix {
            "c" => Some("color"),
            "bg" => Some("background"),
            "bgc" => Some("background-color"),
            "bdc" => Some("border-color"),
            "oc" | "olc" => Some("outline-color"),
            _ => None,
        }
    {
        let hex = normalize_css_hex(hex_raw);
        return Some(format!("{prop}: #{hex}{important}{end}$0"));
    }

    // 3. Shorthand border (`bd1-s-#ccc`, `bdt2-d-#000`, `bd1-s`).
    for (prefix, prop) in [
        ("bdt", "border-top"),
        ("bdr", "border-right"),
        ("bdb", "border-bottom"),
        ("bdl", "border-left"),
        ("bd", "border"),
    ] {
        if let Some(rest) = abbr.strip_prefix(prefix)
            && !rest.is_empty()
            && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
            && rest.contains('-')
        {
            let parts: Vec<String> = rest
                .split('-')
                .filter(|p| !p.is_empty())
                .map(format_border_token)
                .collect();
            if parts.len() >= 2 {
                return Some(format!("{prop}: {}{important}{end}$0", parts.join(" ")));
            }
        }
    }

    // 4. Property + numeric/unit/keyword values (`m10`, `p10-20`, `m0-a`, `w100p`, `h100vh`, `fz1.5`, `fw700`, `op.5`, `z10`).
    const NUMERIC_PROPS: &[(&str, &str, bool)] = &[
        // Longest prefixes first so `mt` matches before `m`, `maw` before `m`, `bdrs` before `bd`.
        ("bdrs", "border-radius", false),
        ("maw", "max-width", false),
        ("mah", "max-height", false),
        ("miw", "min-width", false),
        ("mih", "min-height", false),
        ("lts", "letter-spacing", false),
        ("fz", "font-size", false),
        ("fw", "font-weight", true),
        ("lh", "line-height", true),
        ("mt", "margin-top", false),
        ("mr", "margin-right", false),
        ("mb", "margin-bottom", false),
        ("ml", "margin-left", false),
        ("pt", "padding-top", false),
        ("pr", "padding-right", false),
        ("pb", "padding-bottom", false),
        ("pl", "padding-left", false),
        ("br", "border-radius", false),
        ("op", "opacity", true),
        ("fl", "flex", true),
        ("fg", "flex-grow", true),
        ("fs", "flex-shrink", true),
        ("fb", "flex-basis", false),
        ("rg", "row-gap", false),
        ("cg", "column-gap", false),
        ("m", "margin", false),
        ("p", "padding", false),
        ("w", "width", false),
        ("h", "height", false),
        ("t", "top", false),
        ("r", "right", false),
        ("b", "bottom", false),
        ("l", "left", false),
        ("z", "z-index", true),
        ("g", "gap", false),
    ];

    for &(prefix, prop, unitless) in NUMERIC_PROPS {
        if let Some(rest) = abbr.strip_prefix(prefix) {
            if rest.is_empty() {
                continue;
            }
            let first = rest.chars().next().unwrap();
            let starts_value = first.is_ascii_digit()
                || first == '.'
                || (first == '-' && rest.len() > 1 && rest[1..].starts_with(|c: char| c.is_ascii_digit() || c == '.'))
                || rest == "a"
                || rest == ":a";
            if !starts_value {
                continue;
            }
            let val_src = rest.strip_prefix(':').unwrap_or(rest);
            let tokens = split_css_value_tokens(val_src);
            if tokens.is_empty() {
                continue;
            }
            let mut formatted = Vec::with_capacity(tokens.len());
            let mut ok = true;
            for tok in tokens {
                if let Some(f) = format_css_value(&tok, unitless) {
                    formatted.push(f);
                } else {
                    ok = false;
                    break;
                }
            }
            if ok && !formatted.is_empty() {
                return Some(format!("{prop}: {}{important}{end}$0", formatted.join(" ")));
            }
        }
    }

    // 5. Bare property stub with tabstop (`m` -> `margin: $1;`, `p` -> `padding: $1;`, ...).
    if let Some(prop) = css_property_stub(abbr) {
        return Some(format!("{prop}: $1{important}{end}$0"));
    }

    None
}

fn normalize_css_hex(hex: &str) -> String {
    match hex.len() {
        1 => hex.repeat(3),
        2 => hex.repeat(3),
        3 | 4 | 6 | 8 => hex.to_string(),
        _ => hex.to_string(),
    }
}

fn format_border_token(tok: &str) -> String {
    if let Some(hex) = tok.strip_prefix('#') {
        return format!("#{}", normalize_css_hex(hex));
    }
    match tok {
        "s" => "solid".into(),
        "d" => "dashed".into(),
        "dt" => "dotted".into(),
        "n" => "none".into(),
        _ => format_css_value(tok, false).unwrap_or_else(|| tok.to_string()),
    }
}

/// Splits Emmet hyphen-delimited CSS value tokens like `10-20`, `0-a`, `-10--20` into `["10", "20"]`, `["0", "a"]`, `["-10", "-20"]`.
fn split_css_value_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i] == b'-' {
            i += 1;
        }
        while i < bytes.len() && bytes[i] != b'-' {
            i += 1;
        }
        if i > start {
            out.push(s[start..i].to_string());
        }
        if i < bytes.len() && bytes[i] == b'-' {
            i += 1;
        }
    }
    out
}

fn format_css_value(tok: &str, unitless: bool) -> Option<String> {
    if tok == "a" || tok == "auto" {
        return Some("auto".into());
    }
    if tok == "n" || tok == "none" {
        return Some("none".into());
    }
    let (neg, body) = match tok.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", tok),
    };
    let mut num_end = 0;
    let mut has_dot = false;
    for (i, ch) in body.char_indices() {
        if ch.is_ascii_digit() {
            num_end = i + 1;
        } else if ch == '.' && !has_dot {
            has_dot = true;
            num_end = i + 1;
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let raw_num = &body[..num_end];
    let num = if raw_num.starts_with('.') {
        format!("0{raw_num}")
    } else {
        raw_num.to_string()
    };
    let suffix = &body[num_end..];
    let unit = match suffix {
        "" => {
            if unitless || num == "0" {
                ""
            } else if has_dot {
                "em"
            } else {
                "px"
            }
        }
        "p" | "%" => "%",
        "e" | "em" => "em",
        "r" | "rem" => "rem",
        "x" | "ex" => "ex",
        "px" => "px",
        "vw" => "vw",
        "vh" => "vh",
        "vmin" => "vmin",
        "vmax" => "vmax",
        "fr" => "fr",
        "ch" => "ch",
        "s" => "s",
        "ms" => "ms",
        "deg" => "deg",
        _ => return None,
    };
    Some(format!("{neg}{num}{unit}"))
}

fn css_static_shortcut(abbr: &str) -> Option<(&'static str, &'static str)> {
    Some(match abbr {
        // Display & Flexbox / Grid
        "df" | "d:f" => ("display", "flex"),
        "dif" | "d:if" => ("display", "inline-flex"),
        "dg" | "d:g" => ("display", "grid"),
        "dig" | "d:ig" => ("display", "inline-grid"),
        "db" | "d:b" => ("display", "block"),
        "di" | "d:i" => ("display", "inline"),
        "dib" | "d:ib" => ("display", "inline-block"),
        "dn" | "d:n" => ("display", "none"),
        "fdc" | "fxd:c" => ("flex-direction", "column"),
        "fdr" | "fxd:r" => ("flex-direction", "row"),
        "fdcr" => ("flex-direction", "column-reverse"),
        "fdrr" => ("flex-direction", "row-reverse"),
        "fww" | "fxw:w" => ("flex-wrap", "wrap"),
        "fwnw" | "fxw:n" => ("flex-wrap", "nowrap"),
        "aic" | "ai:c" => ("align-items", "center"),
        "aifs" | "ai:fs" => ("align-items", "flex-start"),
        "aife" | "ai:fe" => ("align-items", "flex-end"),
        "ais" | "ai:s" => ("align-items", "stretch"),
        "jcc" | "jc:c" => ("justify-content", "center"),
        "jcsb" | "jc:sb" => ("justify-content", "space-between"),
        "jcsa" | "jc:sa" => ("justify-content", "space-around"),
        "jcse" | "jc:se" => ("justify-content", "space-evenly"),
        "jcfs" | "jc:fs" => ("justify-content", "flex-start"),
        "jcfe" | "jc:fe" => ("justify-content", "flex-end"),
        // Position
        "pos:r" | "por" => ("position", "relative"),
        "pos:a" | "poa" => ("position", "absolute"),
        "pos:f" | "pof" => ("position", "fixed"),
        "pos:s" | "pos" => ("position", "static"),
        "pos:st" => ("position", "sticky"),
        // Overflow & Visibility
        "ovh" | "ov:h" => ("overflow", "hidden"),
        "ova" | "ov:a" => ("overflow", "auto"),
        "ovs" | "ov:s" => ("overflow", "scroll"),
        "ovv" | "ov:v" => ("overflow", "visible"),
        "vh" | "v:h" => ("visibility", "hidden"),
        "vv" | "v:v" => ("visibility", "visible"),
        // Box sizing
        "bxz" | "bxz:bb" => ("box-sizing", "border-box"),
        "bxz:cb" => ("box-sizing", "content-box"),
        // Typography
        "fwb" | "fw:b" => ("font-weight", "bold"),
        "fwn" | "fw:n" => ("font-weight", "normal"),
        "fsi" | "fs:i" => ("font-style", "italic"),
        "fsn" | "fs:n" => ("font-style", "normal"),
        "tac" | "ta:c" => ("text-align", "center"),
        "tal" | "ta:l" => ("text-align", "left"),
        "tar" | "ta:r" => ("text-align", "right"),
        "taj" | "ta:j" => ("text-align", "justify"),
        "tdn" | "td:n" => ("text-decoration", "none"),
        "tdu" | "td:u" => ("text-decoration", "underline"),
        "ttu" | "tt:u" => ("text-transform", "uppercase"),
        "ttl" | "tt:l" => ("text-transform", "lowercase"),
        "ttc" | "tt:c" => ("text-transform", "capitalize"),
        "wsnw" | "whs:nw" => ("white-space", "nowrap"),
        "wsn" | "whs:n" => ("white-space", "normal"),
        // Borders / Background / Cursor
        "bdn" | "bd:n" => ("border", "none"),
        "bgn" | "bg:n" => ("background", "none"),
        "oln" | "ol:n" => ("outline", "none"),
        "cp" | "cur:p" => ("cursor", "pointer"),
        "cur:d" => ("cursor", "default"),
        "cur:m" => ("cursor", "move"),
        "cur:t" => ("cursor", "text"),
        "usn" | "us:n" => ("user-select", "none"),
        "pe:n" | "pen" => ("pointer-events", "none"),
        "lis:n" | "lsn" => ("list-style", "none"),
        "fl:l" => ("float", "left"),
        "fl:r" => ("float", "right"),
        "fl:n" => ("float", "none"),
        "cl:b" => ("clear", "both"),
        _ => return None,
    })
}

fn css_property_stub(abbr: &str) -> Option<&'static str> {
    Some(match abbr {
        "m" => "margin",
        "mt" => "margin-top",
        "mr" => "margin-right",
        "mb" => "margin-bottom",
        "ml" => "margin-left",
        "p" => "padding",
        "pt" => "padding-top",
        "pr" => "padding-right",
        "pb" => "padding-bottom",
        "pl" => "padding-left",
        "w" => "width",
        "h" => "height",
        "c" => "color",
        "bg" => "background",
        "bgc" => "background-color",
        "bd" => "border",
        "bdrs" | "br" => "border-radius",
        "bxsh" => "box-shadow",
        "fz" => "font-size",
        "ff" => "font-family",
        "fw" => "font-weight",
        "lh" => "line-height",
        "d" => "display",
        "g" => "gap",
        "z" => "z-index",
        "op" => "opacity",
        "tr" | "trs" => "transition",
        "trf" => "transform",
        "gtc" => "grid-template-columns",
        "gtr" => "grid-template-rows",
        _ => return None,
    })
}

// =================================================================================================
// HTML / JSX Tag Actions (`Balance Outward`, `Remove Tag`)
// =================================================================================================

#[derive(Debug, Clone)]
struct TagMatch {
    open_start: usize,
    open_end: usize,
    close_start: usize,
    close_end: usize,
}

/// Finds the innermost matched `<tag>...</tag>` pair enclosing `selection` (character offsets).
fn find_enclosing_tag(text: &str, selection: Range<usize>) -> Option<TagMatch> {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut stack: Vec<(String, usize, usize)> = Vec::new();
    let mut best: Option<TagMatch> = None;
    let mut i = 0;

    while i < len {
        if chars[i] != '<' {
            i += 1;
            continue;
        }
        // Skip HTML comments `<!-- ... -->`.
        if i + 3 < len && chars[i + 1] == '!' && chars[i + 2] == '-' && chars[i + 3] == '-' {
            i += 4;
            while i + 2 < len && !(chars[i] == '-' && chars[i + 1] == '-' && chars[i + 2] == '>') {
                i += 1;
            }
            i = (i + 3).min(len);
            continue;
        }
        let start = i;
        i += 1;
        let is_close = i < len && chars[i] == '/';
        if is_close {
            i += 1;
        }
        let name_start = i;
        while i < len && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '-' | '_' | ':' | '.')) {
            i += 1;
        }
        let name: String = chars[name_start..i].iter().collect();
        let mut quote: Option<char> = None;
        let mut self_closing = false;
        while i < len {
            let c = chars[i];
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                }
            } else if c == '"' || c == '\'' {
                quote = Some(c);
            } else if c == '>' {
                if i > start && chars[i - 1] == '/' {
                    self_closing = true;
                }
                i += 1;
                break;
            }
            i += 1;
        }
        let end = i;
        if name.is_empty() {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if is_close {
            if let Some(pos) = stack.iter().rposition(|(t, _, _)| *t == lower) {
                let (_, open_start, open_end) = stack.remove(pos);
                let encloses = open_start <= selection.start && selection.end <= end;
                let strictly_larger = (open_start < selection.start || end > selection.end)
                    || (open_end <= selection.start && selection.end <= start && (open_end < selection.start || start > selection.end));
                if encloses && strictly_larger {
                    let candidate = TagMatch {
                        open_start,
                        open_end,
                        close_start: start,
                        close_end: end,
                    };
                    if best
                        .as_ref()
                        .is_none_or(|b| (candidate.close_end - candidate.open_start) < (b.close_end - b.open_start))
                    {
                        best = Some(candidate);
                    }
                }
            }
        } else if !self_closing && !is_void_tag(&lower) {
            stack.push((lower, start, end));
        }
    }
    best
}

/// `editor.emmet.action.balanceOut`: selects inner content of the enclosing tag, or the full tag if inner is already selected.
pub fn balance_outward(text: &str, selection: Range<usize>) -> Option<Range<usize>> {
    let m = find_enclosing_tag(text, selection.clone())?;
    let inner = m.open_end..m.close_start;
    if selection.start >= inner.start && selection.end <= inner.end && selection != inner {
        Some(inner)
    } else {
        Some(m.open_start..m.close_end)
    }
}

/// `editor.emmet.action.removeTag`: returns `(full_tag_range, inner_text)` to unwrap the enclosing tag.
pub fn remove_enclosing_tag(text: &str, caret: usize) -> Option<(Range<usize>, String)> {
    let m = find_enclosing_tag(text, caret..caret)?;
    let chars: Vec<char> = text.chars().collect();
    let inner: String = chars[m.open_end..m.close_start].iter().collect();
    Some((m.open_start..m.close_end, inner))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_hierarchy_multiplier_numbering_and_implicit_tags() {
        let out = expand_abbreviation(
            "div#app.container>ul.list>li.item$*3>a[href=\"#\"]{Item $}",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            None,
        )
        .unwrap();
        assert!(out.contains("<div id=\"app\" class=\"container\">"));
        assert!(out.contains("<ul class=\"list\">"));
        assert!(out.contains("<li class=\"item1\"><a href=\"#\">Item 1</a></li>"));
        assert!(out.contains("<li class=\"item2\"><a href=\"#\">Item 2</a></li>"));
        assert!(out.contains("<li class=\"item3\"><a href=\"#\">Item 3</a></li>"));
    }

    #[test]
    fn jsx_uses_classname_and_self_closing_void_tags() {
        let out = expand_abbreviation(
            "Card.primary>img+input:checkbox",
            EmmetSyntax::Markup { jsx: true, xhtml: true },
            "  ",
            None,
        )
        .unwrap();
        assert!(out.contains("<Card className=\"primary\">"));
        assert!(out.contains("<img src=\"$1\" alt=\"$2\" />"));
    }

    #[test]
    fn climb_up_groups_boilerplate_and_lorem() {
        let climbed = expand_abbreviation(
            "header>h1{Title}^main>p{Body}",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            None,
        )
        .unwrap();
        assert!(climbed.contains("<header>\n  <h1>Title</h1>\n</header>"));
        assert!(climbed.contains("<main>\n  <p>Body</p>\n</main>"));

        let grouped = expand_abbreviation(
            "(dt{Key $}+dd{Val $})*2",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            None,
        )
        .unwrap();
        assert!(grouped.contains("<dt>Key 1</dt>"));
        assert!(grouped.contains("<dd>Val 2</dd>"));

        let html5 = expand_abbreviation(
            "!",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            None,
        )
        .unwrap();
        assert!(html5.starts_with("<!DOCTYPE html>"));

        let lorem = expand_abbreviation(
            "p>lorem5",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            None,
        )
        .unwrap();
        assert!(lorem.starts_with("<p>Lorem ipsum dolor sit amet.</p>"));
    }

    #[test]
    fn css_abbreviations_cover_units_colors_borders_and_important() {
        let css = EmmetSyntax::Stylesheet { sass: false };
        assert_eq!(expand_abbreviation("df", css, "  ", None).unwrap(), "display: flex;$0");
        assert_eq!(expand_abbreviation("m10-20", css, "  ", None).unwrap(), "margin: 10px 20px;$0");
        assert_eq!(expand_abbreviation("m0-a", css, "  ", None).unwrap(), "margin: 0 auto;$0");
        assert_eq!(expand_abbreviation("w100p", css, "  ", None).unwrap(), "width: 100%;$0");
        assert_eq!(expand_abbreviation("h100vh", css, "  ", None).unwrap(), "height: 100vh;$0");
        assert_eq!(expand_abbreviation("fz1.5", css, "  ", None).unwrap(), "font-size: 1.5em;$0");
        assert_eq!(expand_abbreviation("bg#fff", css, "  ", None).unwrap(), "background: #fff;$0");
        assert_eq!(expand_abbreviation("bd1-s-#ccc", css, "  ", None).unwrap(), "border: 1px solid #ccc;$0");
        assert_eq!(expand_abbreviation("dn!", css, "  ", None).unwrap(), "display: none !important;$0");
        assert_eq!(
            expand_abbreviation("df", EmmetSyntax::Stylesheet { sass: true }, "  ", None).unwrap(),
            "display: flex$0"
        );
    }

    #[test]
    fn wrap_balance_outward_and_remove_tag() {
        let wrapped = expand_abbreviation(
            "div.card>p",
            EmmetSyntax::Markup { jsx: false, xhtml: false },
            "  ",
            Some("Hello"),
        )
        .unwrap();
        assert!(wrapped.contains("<p>Hello</p>"));

        let doc = "<div><span>hello</span></div>";
        let r1 = balance_outward(doc, 13..13).unwrap();
        assert_eq!(&doc[r1.clone()], "hello");
        let r2 = balance_outward(doc, r1).unwrap();
        assert_eq!(&doc[r2.clone()], "<span>hello</span>");

        let (rem_range, inner) = remove_enclosing_tag(doc, 13).unwrap();
        assert_eq!(&doc[rem_range], "<span>hello</span>");
        assert_eq!(inner, "hello");
    }
}
