//! VS Code Color Theme Loader (`dark_modern.json`, `dark_plus.json`, `dark_vs.json`),
//! VS Code Seti File Icon Theme Loader (`vs-seti-icon-theme.json` + `seti.ttf`),
//! Official VS Code Codicon character table (`codiconsLibrary.ts` + `codicon.ttf`),
//! and exact VS Code Workbench Layout Geometry specification (`src/vs/workbench/browser/layout.ts`).

use sabicode_core::parse_jsonc;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Exact VS Code Desktop Workbench pixel dimensions (`src/vs/workbench/browser/layout.ts`)
pub mod codicon_names;
pub mod icon_theme;
pub use codicon_names::codicon_by_name;
pub use icon_theme::{
    DEFAULT_ICON_THEME, FileIconTheme, IconThemeContribution, IconThemeFont, ResolvedFileIcon,
    find_icon_theme_in, list_icon_themes_in,
};

pub mod vscode_layout {
    pub const TITLE_BAR_HEIGHT_PX: f32 = 35.0;
    pub const WINDOW_CONTROL_WIDTH_PX: f32 = 46.0;
    pub const ACTIVITY_BAR_WIDTH_PX: f32 = 48.0;
    pub const ACTIVITY_BAR_ACTIVE_BORDER_WIDTH_PX: f32 = 2.0;
    pub const DEFAULT_SIDEBAR_WIDTH_PX: f32 = 260.0;
    pub const MIN_SIDEBAR_WIDTH_PX: f32 = 170.0;
    pub const EDITOR_TAB_HEIGHT_PX: f32 = 35.0;
    pub const BREADCRUMBS_HEIGHT_PX: f32 = 22.0;
    pub const DEFAULT_PANEL_HEIGHT_PX: f32 = 185.0;
    pub const STATUS_BAR_HEIGHT_PX: f32 = 22.0;
    pub const SASH_HIT_SIZE_PX: f32 = 4.0;
    pub const LINE_NUMBER_GUTTER_WIDTH_PX: f32 = 64.0;
    pub const MINIMAP_WIDTH_PX: f32 = 96.0;
    pub const QUICK_INPUT_WIDTH_PX: f32 = 600.0;
    pub const QUICK_INPUT_TOP_PX: f32 = 35.0;
}

/// Official VS Code Codicon Unicode codepoints from `reference/vscode/src/vs/base/common/codiconsLibrary.ts`
/// rendered with `assets/fonts/codicon.ttf` (`font-family: "codicon"`).
pub mod codicons {
    pub const ADD: &str = "\u{ea60}";
    pub const LIGHTBULB: &str = "\u{ea61}";
    pub const SOURCE_CONTROL: &str = "\u{ea68}";
    pub const WARNING: &str = "\u{ea6c}";
    pub const SEARCH: &str = "\u{ea6d}";
    pub const CIRCLE_FILLED: &str = "\u{ea71}";
    pub const INFO: &str = "\u{ea74}";
    pub const CLOSE: &str = "\u{ea76}";
    pub const SYNC: &str = "\u{ea77}";
    pub const FILE: &str = "\u{ea7b}";
    pub const ELLIPSIS: &str = "\u{ea7c}";
    pub const NEW_FILE: &str = "\u{ea7f}";
    pub const NEW_FOLDER: &str = "\u{ea80}";
    pub const TRASH: &str = "\u{ea81}";
    pub const FOLDER: &str = "\u{ea83}";
    pub const TERMINAL: &str = "\u{ea85}";
    pub const ERROR: &str = "\u{ea87}";
    pub const SYMBOL_VARIABLE: &str = "\u{ea88}";
    pub const SYMBOL_MODULE: &str = "\u{ea8b}";
    pub const SYMBOL_METHOD: &str = "\u{ea8c}";
    pub const SYMBOL_FUNCTION: &str = "\u{ea8c}";
    pub const SYMBOL_STRUCT: &str = "\u{ea91}";
    pub const GO_TO_FILE: &str = "\u{ea94}";
    pub const SYMBOL_ENUM: &str = "\u{ea95}";
    pub const ARROW_DOWN: &str = "\u{ea9a}";
    pub const ARROW_LEFT: &str = "\u{ea9b}";
    pub const ARROW_RIGHT: &str = "\u{ea9c}";
    pub const ARROW_UP: &str = "\u{eaa1}";
    pub const BELL: &str = "\u{eaa2}";
    pub const BUG: &str = "\u{eaaf}";
    pub const CASE_SENSITIVE: &str = "\u{eab1}";
    pub const CHECK: &str = "\u{eab2}";
    pub const CHEVRON_DOWN: &str = "\u{eab4}";
    pub const CHEVRON_RIGHT: &str = "\u{eab6}";
    pub const CHEVRON_UP: &str = "\u{eab7}";
    pub const CHROME_CLOSE: &str = "\u{eab8}";
    pub const CHROME_MAXIMIZE: &str = "\u{eab9}";
    pub const CHROME_MINIMIZE: &str = "\u{eaba}";
    pub const CHROME_RESTORE: &str = "\u{eabb}";
    pub const CLEAR_ALL: &str = "\u{eabf}";
    pub const CLOUD_UPLOAD: &str = "\u{eac3}";
    pub const CLOUD_DOWNLOAD: &str = "\u{eac2}";
    pub const STAR_FULL: &str = "\u{eb59}";
    pub const VERIFIED_FILLED: &str = "\u{ebe9}";
    pub const CODE: &str = "\u{eac4}";
    pub const COLLAPSE_ALL: &str = "\u{eac5}";
    pub const DASH: &str = "\u{eacc}";
    pub const DIFF: &str = "\u{eae1}";
    pub const DIFF_SINGLE: &str = "\u{ec22}";
    pub const DISCARD: &str = "\u{eae2}";
    pub const EMPTY_WINDOW: &str = "\u{eae4}";
    pub const EXCLUDE: &str = "\u{eae5}";
    pub const EXTENSIONS: &str = "\u{eae6}";
    pub const FILES: &str = "\u{eaf0}";
    pub const FILTER: &str = "\u{eaf1}";
    pub const FOLDER_OPENED: &str = "\u{eaf7}";
    pub const GIT_COMMIT: &str = "\u{eafc}";
    pub const GIT_MERGE: &str = "\u{eafe}";
    pub const HISTORY: &str = "\u{ea82}";
    pub const GLOBE: &str = "\u{eb01}";
    pub const COPY: &str = "\u{ebcc}";
    pub const PLUG: &str = "\u{eb2d}";
    pub const RADIO_TOWER: &str = "\u{eb34}";
    pub const VM: &str = "\u{ea7a}";
    pub const DEBUG_RESTART: &str = "\u{ead2}";
    pub const OPEN_PREVIEW: &str = "\u{eb28}";
    pub const PREVIEW: &str = "\u{eb2f}";
    pub const KEYBOARD: &str = "\u{ea65}";
    pub const PIN: &str = "\u{eb2b}";
    pub const PINNED: &str = "\u{eba0}";
    pub const PINNED_DIRTY: &str = "\u{ebb2}";
    pub const PRESERVE_CASE: &str = "\u{eb2e}";
    pub const REFERENCES: &str = "\u{eb36}";
    pub const REFRESH: &str = "\u{eb37}";
    pub const REGEX: &str = "\u{eb38}";
    pub const REMOTE: &str = "\u{eb3a}";
    pub const REMOVE: &str = "\u{eb3b}";
    pub const REPLACE_ALL: &str = "\u{eb3c}";
    pub const REPLACE: &str = "\u{eb3d}";
    pub const SETTINGS_GEAR: &str = "\u{eb51}";
    pub const SPLIT_HORIZONTAL: &str = "\u{eb56}";
    pub const SYMBOL_CLASS: &str = "\u{eb5b}";
    pub const SYMBOL_CONSTANT: &str = "\u{eb5d}";
    pub const SYMBOL_FIELD: &str = "\u{eb5f}";
    pub const SYMBOL_INTERFACE: &str = "\u{eb61}";
    pub const SYMBOL_KEYWORD: &str = "\u{eb62}";
    pub const SYMBOL_SNIPPET: &str = "\u{eb66}";
    pub const WHOLE_WORD: &str = "\u{eb7e}";
    pub const LIST_FLAT: &str = "\u{eb84}";
    pub const LIST_SELECTION: &str = "\u{eb85}";
    pub const LIST_TREE: &str = "\u{eb86}";
    pub const DEBUG_ALT: &str = "\u{eb91}";
    pub const ACCOUNT: &str = "\u{eb99}";
    pub const OUTPUT: &str = "\u{eb9d}";
    pub const LAYOUT: &str = "\u{ebeb}";
    pub const LAYOUT_PANEL: &str = "\u{ebf2}";
    pub const LAYOUT_SIDEBAR_LEFT: &str = "\u{ebf3}";
    pub const LAYOUT_SIDEBAR_RIGHT: &str = "\u{ebf4}";
    pub const LAYOUT_SIDEBAR_RIGHT_OFF: &str = "\u{ec00}";
    pub const LAYOUT_PANEL_OFF: &str = "\u{ec01}";
    pub const LAYOUT_SIDEBAR_LEFT_OFF: &str = "\u{ec02}";
    pub const GIT_BRANCH: &str = "\u{ec6f}";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` hex color strings used in VS Code themes.
    pub fn from_hex(hex: &str) -> Option<Self> {
        let h = hex.trim().strip_prefix('#')?;
        match h.len() {
            3 => {
                let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
                Some(Self::new(r, g, b, 255))
            }
            4 => {
                let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
                let a = u8::from_str_radix(&h[3..4], 16).ok()? * 17;
                Some(Self::new(r, g, b, a))
            }
            6 => {
                let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                Some(Self::new(r, g, b, 255))
            }
            8 => {
                let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                let a = u8::from_str_radix(&h[6..8], 16).ok()?;
                Some(Self::new(r, g, b, a))
            }
            _ => None,
        }
    }

    /// Converts to a packed `0xRRGGBBAA` u32 suitable for `gpui::rgba(...)`.
    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 24)
            | ((self.g as u32) << 16)
            | ((self.b as u32) << 8)
            | (self.a as u32)
    }
}

/// Resolved Seti File Icon glyph + foreground color from `vs-seti-icon-theme.json`.
#[derive(Debug, Clone)]
pub struct SetiIcon {
    pub glyph: String,
    pub color: Rgba,
}

#[derive(Debug, Deserialize)]
struct RawSetiIconDef {
    #[serde(rename = "fontCharacter")]
    font_character: Option<String>,
    #[serde(rename = "fontColor")]
    font_color: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawSetiThemeFile {
    #[serde(rename = "iconDefinitions", default)]
    icon_definitions: HashMap<String, RawSetiIconDef>,
    file: Option<String>,
    #[serde(rename = "fileExtensions", default)]
    file_extensions: HashMap<String, String>,
    #[serde(rename = "fileNames", default)]
    file_names: HashMap<String, String>,
    #[serde(rename = "languageIds", default)]
    language_ids: HashMap<String, String>,
}

#[derive(Debug, Clone, Default)]
pub struct SetiIconTheme {
    defs: HashMap<String, SetiIcon>,
    default_file: Option<String>,
    by_ext: HashMap<String, String>,
    by_name: HashMap<String, String>,
    by_lang: HashMap<String, String>,
}

impl SetiIconTheme {
    /// Loads `reference/vscode/extensions/theme-seti/icons/vs-seti-icon-theme.json`.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let path = path.as_ref();
        let raw_text =
            fs::read_to_string(path).map_err(|e| ThemeError::Io(path.display().to_string(), e))?;
        let raw: RawSetiThemeFile =
            parse_jsonc(&raw_text).map_err(|e| ThemeError::Json(path.display().to_string(), e))?;

        let mut defs = HashMap::new();
        for (id, def) in raw.icon_definitions {
            let Some(ch_str) = def.font_character else {
                continue;
            };
            let hex_code = ch_str.trim_start_matches('\\');
            let Some(cp) = u32::from_str_radix(hex_code, 16).ok().and_then(char::from_u32) else {
                continue;
            };
            let color = def
                .font_color
                .as_deref()
                .and_then(Rgba::from_hex)
                .unwrap_or(Rgba::new(0xCC, 0xCC, 0xCC, 0xFF));
            defs.insert(
                id,
                SetiIcon {
                    glyph: cp.to_string(),
                    color,
                },
            );
        }

        Ok(Self {
            defs,
            default_file: raw.file,
            by_ext: raw
                .file_extensions
                .into_iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect(),
            by_name: raw
                .file_names
                .into_iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect(),
            by_lang: raw
                .language_ids
                .into_iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v))
                .collect(),
        })
    }

    /// Resolves the Seti file icon for a file name / extension / language ID.
    pub fn icon_for_file(&self, file_name: &str, lang_id: Option<&str>) -> SetiIcon {
        let lower_name = file_name.to_ascii_lowercase();
        if let Some(def_id) = self.by_name.get(&lower_name) {
            if let Some(icon) = self.defs.get(def_id) {
                return icon.clone();
            }
        }
        if let Some(ext) = Path::new(&lower_name).extension().and_then(|e| e.to_str()) {
            if let Some(def_id) = self.by_ext.get(ext) {
                if let Some(icon) = self.defs.get(def_id) {
                    return icon.clone();
                }
            }
        }
        if let Some(lid) = lang_id {
            if let Some(def_id) = self.by_lang.get(&lid.to_ascii_lowercase()) {
                if let Some(icon) = self.defs.get(def_id) {
                    return icon.clone();
                }
            }
        }
        // Built-in language ID mappings from VS Code's language extensions
        let inferred_id = match Path::new(&lower_name).extension().and_then(|e| e.to_str()) {
            Some("rs") => Some("_rust"),
            Some("ts" | "mts") => Some("_typescript"),
            Some("tsx") => Some("_react"),
            Some("js" | "mjs" | "cjs") => Some("_javascript"),
            Some("json" | "jsonc") => Some("_json"),
            Some("toml" | "ini" | "cfg") => Some("_config"),
            Some("md" | "markdown") => Some("_markdown"),
            Some("py") => Some("_python"),
            Some("html" | "htm") => Some("_html_3"),
            Some("css") => Some("_css"),
            Some("yaml" | "yml") => Some("_yml"),
            Some("sh" | "bash" | "ps1") => Some("_shell"),
            Some("lock") => Some("_lock"),
            _ if lower_name.starts_with(".git") => Some("_git"),
            _ => self.default_file.as_deref(),
        };
        if let Some(id) = inferred_id {
            if let Some(icon) = self.defs.get(id) {
                return icon.clone();
            }
        }
        SetiIcon {
            glyph: "\u{E023}".into(),
            color: Rgba::new(0x85, 0x85, 0x85, 0xFF),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ScopeSelector {
    Single(String),
    Multiple(Vec<String>),
}

impl ScopeSelector {
    pub fn into_vec(self) -> Vec<String> {
        match self {
            ScopeSelector::Single(s) => s
                .split(',')
                .map(|p| p.trim().to_owned())
                .filter(|p| !p.is_empty())
                .collect(),
            ScopeSelector::Multiple(v) => v,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenStyle {
    pub foreground: Option<String>,
    #[serde(rename = "fontStyle")]
    pub font_style: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RawTokenRule {
    pub name: Option<String>,
    pub scope: Option<ScopeSelector>,
    pub settings: TokenStyle,
}

#[derive(Debug, Clone, Deserialize)]
struct RawThemeFile {
    #[serde(rename = "$schema")]
    _schema: Option<String>,
    pub name: Option<String>,
    pub include: Option<String>,
    #[serde(default)]
    pub colors: HashMap<String, String>,
    #[serde(rename = "tokenColors", default)]
    pub token_colors: Vec<RawTokenRule>,
    #[serde(rename = "semanticHighlighting", default)]
    pub semantic_highlighting: Option<bool>,
    #[serde(rename = "semanticTokenColors", default)]
    pub semantic_token_colors: HashMap<String, serde_json::Value>,
}

/// A `semanticTokenColors` entry: `type.modifier…:language` selector and its style
/// (`colorThemeData.ts` `readSemanticTokenRule`).
#[derive(Debug, Clone)]
pub struct SemanticTokenRule {
    pub ty: String,
    pub modifiers: Vec<String>,
    pub language: Option<String>,
    pub style: SemanticStyle,
}

/// Style of a semantic token; `None` = not set by this rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SemanticStyle {
    pub foreground: Option<Rgba>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
}

/// `parseClassifierString`: `type.mod1.mod2:language`.
fn parse_classifier(s: &str) -> (String, Vec<String>, Option<String>) {
    let (rest, lang) = match s.split_once(':') {
        Some((r, l)) => (r, Some(l.to_string())),
        None => (s, None),
    };
    let mut parts = rest.split('.');
    let ty = parts.next().unwrap_or("*").to_string();
    (ty, parts.map(str::to_string).collect(), lang)
}

fn semantic_style_of(v: &serde_json::Value) -> SemanticStyle {
    match v {
        serde_json::Value::String(hex) => SemanticStyle { foreground: Rgba::from_hex(hex), ..Default::default() },
        serde_json::Value::Object(o) => {
            let mut st = SemanticStyle { foreground: o.get("foreground").and_then(|f| f.as_str()).and_then(Rgba::from_hex), ..Default::default() };
            if let Some(fs) = o.get("fontStyle").and_then(|f| f.as_str()) {
                st.bold = Some(fs.contains("bold"));
                st.italic = Some(fs.contains("italic"));
                st.underline = Some(fs.contains("underline"));
            }
            for (k, slot) in [("bold", &mut st.bold), ("italic", &mut st.italic), ("underline", &mut st.underline)] {
                if let Some(b) = o.get(k).and_then(|b| b.as_bool()) {
                    *slot = Some(b);
                }
            }
            st
        }
        _ => SemanticStyle::default(),
    }
}

/// Semantic token types and their TextMate `scopesToProbe` (`tokenClassificationRegistry.ts`,
/// `registerTokenType` / `registerTokenStyleDefault`): `(selector, [scopes to probe])`.
const SEMANTIC_DEFAULTS: &[(&str, &[&str])] = &[
    ("comment", &["comment"]),
    ("string", &["string"]),
    ("keyword", &["keyword.control"]),
    ("number", &["constant.numeric"]),
    ("regexp", &["constant.regexp"]),
    ("operator", &["keyword.operator"]),
    ("namespace", &["entity.name.namespace"]),
    ("type", &["entity.name.type", "support.type"]),
    ("struct", &["entity.name.type.struct"]),
    ("class", &["entity.name.type.class", "support.class"]),
    ("interface", &["entity.name.type.interface"]),
    ("enum", &["entity.name.type.enum"]),
    ("typeParameter", &["entity.name.type.parameter"]),
    ("function", &["entity.name.function", "support.function"]),
    ("method", &["entity.name.function.member", "support.function"]),
    ("macro", &["entity.name.function.preprocessor"]),
    ("variable", &["variable.other.readwrite", "entity.name.variable"]),
    ("parameter", &["variable.parameter"]),
    ("property", &["variable.other.property"]),
    ("enumMember", &["variable.other.enummember"]),
    ("event", &["variable.other.event"]),
    ("decorator", &["entity.name.decorator", "entity.name.function"]),
    ("variable.readonly", &["variable.other.constant"]),
    ("property.readonly", &["variable.other.constant.property"]),
    ("type.defaultLibrary", &["support.type"]),
    ("class.defaultLibrary", &["support.class"]),
    ("interface.defaultLibrary", &["support.class"]),
    ("variable.defaultLibrary", &["support.variable", "support.other.variable"]),
    ("variable.defaultLibrary.readonly", &["support.constant"]),
    ("property.defaultLibrary", &["support.variable.property"]),
    ("property.defaultLibrary.readonly", &["support.constant.property"]),
    ("function.defaultLibrary", &["support.function"]),
    ("member.defaultLibrary", &["support.function"]),
];

/// Type hierarchy of semantic token types (`getTypeHierarchy`: `member` is a deprecated `method`).
fn type_hierarchy(ty: &str) -> Vec<&str> {
    match ty {
        "member" => vec!["member", "method"],
        t => vec![t],
    }
}

/// `TokenSelector.match`: -1 for no match, else a score (language 10, type 100 - level, modifiers 100 each).
fn selector_score(sel_ty: &str, sel_mods: &[String], sel_lang: Option<&str>, ty: &str, mods: &[&str], lang: &str) -> i32 {
    let mut score = 0;
    if let Some(l) = sel_lang {
        if l != lang {
            return -1;
        }
        score += 10;
    }
    if sel_ty != "*" {
        let Some(level) = type_hierarchy(ty).iter().position(|t| *t == sel_ty) else { return -1 };
        score += 100 - level as i32;
    }
    if sel_mods.iter().any(|m| !mods.contains(&m.as_str())) {
        return -1;
    }
    score + sel_mods.len() as i32 * 100
}

#[derive(Debug, Clone)]
pub struct TokenRule {
    pub scopes: Vec<String>,
    pub foreground: Option<Rgba>,
    pub italic: bool,
    pub bold: bool,
    pub underline: bool,
    /// Whether the rule sets `fontStyle` at all (an explicit `""` resets inherited italics/bold).
    pub has_font_style: bool,
}

/// Fully resolved style for one token's scope stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ResolvedTokenStyle {
    pub foreground: Option<Rgba>,
    pub italic: bool,
    pub bold: bool,
    pub underline: bool,
}

/// `a.b` matches `a.b` and `a.b.c`, but not `a.bc` (TextMate prefix-on-dot-boundary rule).
fn scope_prefix_matches(selector: &str, scope: &str) -> bool {
    scope == selector
        || (scope.starts_with(selector) && scope.as_bytes().get(selector.len()) == Some(&b'.'))
}

/// Scores a theme selector (e.g. `"meta.embedded source.js"`) against a scope stack (outermost first),
/// following vscode-textmate's theme matching: the last selector part must match a scope, the preceding
/// parts must match ancestors in order. Higher score wins: deeper match, then more specific, then more parents.
fn score_selector(selector: &str, scopes: &[&str]) -> Option<(usize, usize, usize)> {
    let parts: Vec<&str> = selector.split_whitespace().collect();
    let (last, parents) = parts.split_last()?;
    for depth in (0..scopes.len()).rev() {
        if !scope_prefix_matches(last, scopes[depth]) {
            continue;
        }
        let mut search_end = depth;
        let mut ok = true;
        for parent in parents.iter().rev() {
            match (0..search_end).rev().find(|&i| scope_prefix_matches(parent, scopes[i])) {
                Some(i) => search_end = i,
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            let specificity = last.split('.').count();
            return Some((depth + 1, specificity, parents.len()));
        }
    }
    None
}

#[derive(Debug, Error)]
pub enum ThemeError {
    #[error("Failed to read theme file '{0}': {1}")]
    Io(String, #[source] std::io::Error),
    #[error("Failed to parse theme JSONC '{0}': {1}")]
    Json(String, #[source] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct VsCodeTheme {
    pub name: String,
    pub colors: HashMap<String, Rgba>,
    pub token_rules: Vec<TokenRule>,
    /// `semanticHighlighting` (inherited through `include`).
    pub semantic_highlighting: bool,
    pub semantic_rules: Vec<SemanticTokenRule>,
}

impl VsCodeTheme {
    /// Built-in VS Code "Dark Modern" fallback theme.
    pub fn dark_modern_default() -> Self {
        let mut colors = HashMap::new();
        let pairs = [
            ("editor.background", "#1F1F1F"),
            ("editor.foreground", "#CCCCCC"),
            ("activityBar.background", "#181818"),
            ("activityBar.foreground", "#D7D7D7"),
            ("activityBar.inactiveForeground", "#868686"),
            ("activityBar.activeBorder", "#0078D4"),
            ("activityBar.border", "#2B2B2B"),
            ("sideBar.background", "#181818"),
            ("sideBar.foreground", "#CCCCCC"),
            ("sideBar.border", "#2B2B2B"),
            ("titleBar.activeBackground", "#181818"),
            ("titleBar.activeForeground", "#CCCCCC"),
            ("titleBar.border", "#2B2B2B"),
            ("tab.activeBackground", "#1F1F1F"),
            ("tab.activeForeground", "#FFFFFF"),
            ("tab.activeBorderTop", "#0078D4"),
            ("tab.inactiveBackground", "#181818"),
            ("tab.inactiveForeground", "#9D9D9D"),
            ("tab.border", "#2B2B2B"),
            ("statusBar.background", "#181818"),
            ("statusBar.foreground", "#CCCCCC"),
            ("statusBar.border", "#2B2B2B"),
            ("statusBarItem.remoteBackground", "#0078D4"),
            ("statusBarItem.remoteForeground", "#FFFFFF"),
            ("panel.background", "#181818"),
            ("panel.border", "#2B2B2B"),
            ("panelTitle.activeBorder", "#0078D4"),
            ("panelTitle.activeForeground", "#CCCCCC"),
            ("panelTitle.inactiveForeground", "#9D9D9D"),
            ("focusBorder", "#0078D4"),
        ];
        for (k, hex) in pairs {
            if let Some(c) = Rgba::from_hex(hex) {
                colors.insert(k.to_owned(), c);
            }
        }
        Self {
            name: "Dark Modern".into(),
            colors,
            token_rules: Vec::new(),
            semantic_highlighting: true,
            semantic_rules: Vec::new(),
        }
    }

    /// SabiCode Sumi, the default theme, compiled in so the brand colors never depend on finding
    /// `extensions/theme-sabicode` on disk.
    pub fn sabicode_sumi() -> Self {
        const SUMI: &str = include_str!("../../../extensions/theme-sabicode/themes/sabicode-sumi.json");
        Self::from_text(SUMI, Path::new("sabicode-sumi.json")).unwrap_or_else(|_| Self::dark_modern_default())
    }

    /// Loads a VS Code theme `.json` file from disk, recursively resolving any `"include"` base themes.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let path = path.as_ref();
        let raw_text = fs::read_to_string(path)
            .map_err(|e| ThemeError::Io(path.display().to_string(), e))?;
        Self::from_text(&raw_text, path)
    }

    /// Parses a theme file's text; `path` resolves `"include"` and names a nameless theme.
    fn from_text(raw_text: &str, path: &Path) -> Result<Self, ThemeError> {
        let raw: RawThemeFile = parse_jsonc(raw_text)
            .map_err(|e| ThemeError::Json(path.display().to_string(), e))?;

        let mut merged_colors = HashMap::new();
        let mut merged_tokens = Vec::new();
        let mut semantic_highlighting = false;
        let mut semantic_rules = Vec::new();

        if let Some(inc) = &raw.include {
            if let Some(parent_dir) = path.parent() {
                let inc_path = parent_dir.join(inc);
                if inc_path.exists() {
                    let base = Self::load_from_file(&inc_path)?;
                    merged_colors.extend(base.colors);
                    merged_tokens.extend(base.token_rules);
                    semantic_highlighting = base.semantic_highlighting;
                    semantic_rules.extend(base.semantic_rules);
                }
            }
        }

        for (k, hex) in raw.colors {
            if let Some(rgba) = Rgba::from_hex(&hex) {
                merged_colors.insert(k, rgba);
            }
        }

        for rule in raw.token_colors {
            let scopes = rule.scope.map(ScopeSelector::into_vec).unwrap_or_default();
            let fg = rule
                .settings
                .foreground
                .as_deref()
                .and_then(Rgba::from_hex);
            let style = rule.settings.font_style.as_deref().unwrap_or("");
            merged_tokens.push(TokenRule {
                scopes,
                foreground: fg,
                italic: style.contains("italic"),
                bold: style.contains("bold"),
                underline: style.contains("underline"),
                has_font_style: rule.settings.font_style.is_some(),
            });
        }

        if let Some(sh) = raw.semantic_highlighting {
            semantic_highlighting = sh;
        }
        for (sel, v) in &raw.semantic_token_colors {
            let (ty, modifiers, language) = parse_classifier(sel);
            semantic_rules.push(SemanticTokenRule { ty, modifiers, language, style: semantic_style_of(v) });
        }

        Ok(Self {
            semantic_highlighting,
            semantic_rules,
            // The name keys tokenization caches, so a nameless theme must still get a distinct one.
            name: raw.name.unwrap_or_else(|| {
                path.file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "VS Code Theme".into())
            }),
            colors: merged_colors,
            token_rules: merged_tokens,
        })
    }

    /// Style of a semantic token (`ColorThemeData.getTokenStyle`): the theme's `semanticTokenColors`
    /// rules, then — for properties they leave unset — the default rules' TextMate `scopesToProbe`.
    pub fn semantic_token_style(&self, ty: &str, modifiers: &[&str], language: &str) -> SemanticStyle {
        let mut result = SemanticStyle::default();
        let mut score = [-1i32; 4];
        let process = |match_score: i32, st: &SemanticStyle, score: &mut [i32; 4], result: &mut SemanticStyle| {
            if st.foreground.is_some() && score[0] <= match_score {
                score[0] = match_score;
                result.foreground = st.foreground;
            }
            for (i, (src, dst)) in [(st.bold, &mut result.bold), (st.italic, &mut result.italic), (st.underline, &mut result.underline)].into_iter().enumerate() {
                if src.is_some() && score[i + 1] <= match_score {
                    score[i + 1] = match_score;
                    *dst = src;
                }
            }
        };
        for r in &self.semantic_rules {
            let m = selector_score(&r.ty, &r.modifiers, r.language.as_deref(), ty, modifiers, language);
            if m >= 0 {
                process(m, &r.style, &mut score, &mut result);
            }
        }
        if score.contains(&-1) {
            for s in score.iter_mut().filter(|s| **s != -1) {
                *s = i32::MAX;
            }
            for (sel, probes) in SEMANTIC_DEFAULTS {
                let (sty, smods, _) = parse_classifier(sel);
                let m = selector_score(&sty, &smods, None, ty, modifiers, language);
                if m < 0 {
                    continue;
                }
                // `resolveScopes`: the first probe some theme rule styles.
                if let Some(st) = probes.iter().find_map(|scope| {
                    let r = self.resolve_token_style(&[scope]);
                    r.foreground.map(|fg| SemanticStyle { foreground: Some(fg), bold: Some(r.bold), italic: Some(r.italic), underline: Some(r.underline) })
                }) {
                    process(m, &st, &mut score, &mut result);
                }
            }
        }
        result
    }

    pub fn color_or(&self, key: &str, fallback: Rgba) -> Rgba {
        self.colors.get(key).copied().unwrap_or(fallback)
    }

    /// Resolves the style of a token from its full TextMate scope stack (outermost first, e.g.
    /// `["source.rust", "meta.function.rust", "entity.name.function.rust"]`). Foreground and font style are
    /// resolved independently, each from the best-scoring rule that defines it; later rules win ties.
    pub fn resolve_token_style(&self, scopes: &[&str]) -> ResolvedTokenStyle {
        let mut best_fg: Option<((usize, usize, usize), Rgba)> = None;
        let mut best_fs: Option<((usize, usize, usize), &TokenRule)> = None;
        for rule in &self.token_rules {
            let Some(score) = rule
                .scopes
                .iter()
                .filter_map(|sel| score_selector(sel, scopes))
                .max()
            else {
                continue;
            };
            if let Some(fg) = rule.foreground
                && best_fg.is_none_or(|(s, _)| score >= s)
            {
                best_fg = Some((score, fg));
            }
            if rule.has_font_style && best_fs.is_none_or(|(s, _)| score >= s) {
                best_fs = Some((score, rule));
            }
        }
        ResolvedTokenStyle {
            foreground: best_fg.map(|(_, c)| c),
            italic: best_fs.is_some_and(|(_, r)| r.italic),
            bold: best_fs.is_some_and(|(_, r)| r.bold),
            underline: best_fs.is_some_and(|(_, r)| r.underline),
        }
    }

    /// Resolves a TextMate scope (e.g. `"keyword.control.rust"`) to its theme foreground color.
    pub fn resolve_scope_color(&self, scope: &str) -> Option<Rgba> {
        let mut best_match: Option<(usize, Rgba)> = None;
        for rule in &self.token_rules {
            let Some(fg) = rule.foreground else { continue };
            for pat in &rule.scopes {
                if scope == pat
                    || (scope.starts_with(pat) && scope.as_bytes().get(pat.len()) == Some(&b'.'))
                {
                    let score = pat.len();
                    if best_match.map(|(best, _)| score >= best).unwrap_or(true) {
                        best_match = Some((score, fg));
                    }
                }
            }
        }
        best_match.map(|(_, fg)| fg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_load_real_vscode_dark_modern_and_seti_icons() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let theme_path = manifest_dir
            .join("../../reference/vscode/extensions/theme-defaults/themes/dark_modern.json");
        let theme =
            VsCodeTheme::load_from_file(&theme_path).expect("load real VS Code dark_modern.json");

        assert_eq!(theme.name, "Dark Modern");
        assert_eq!(
            theme.colors.get("editor.background"),
            Some(&Rgba::new(0x1F, 0x1F, 0x1F, 0xFF))
        );

        let seti_path = manifest_dir
            .join("../../reference/vscode/extensions/theme-seti/icons/vs-seti-icon-theme.json");
        let seti = SetiIconTheme::load_from_file(&seti_path)
            .expect("load real VS Code vs-seti-icon-theme.json");
        let rust_icon = seti.icon_for_file("main.rs", Some("rust"));
        assert_eq!(rust_icon.color, Rgba::new(0x6D, 0x80, 0x86, 0xFF));
    }
}

/// A `contributes.themes` entry of an extension's `package.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorThemeContribution {
    /// Setting value (`workbench.colorTheme`), e.g. `Dark Modern`.
    pub id: String,
    /// Display label with `%nls%` placeholders resolved from `package.nls.json`.
    pub label: String,
    /// `vs`, `vs-dark`, `hc-black` or `hc-light`.
    pub ui_theme: String,
    pub path: PathBuf,
}

/// Locates the built-in extensions folder independently of the current working directory:
/// `<exe dir>/extensions` (packaged), `<cwd>/reference/vscode/extensions`, then the source tree (`cargo run`).
/// SabiCode's own built-in extensions (the repo's `extensions/`: the SabiCode color themes). Packaged
/// builds merge them into `<exe>/extensions`, next to VS Code's built-ins.
pub fn sabicode_extensions_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("extensions"))),
        Some(PathBuf::from("extensions")),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../extensions")),
    ];
    candidates.into_iter().flatten().find(|p| p.join("theme-sabicode").is_dir())
}

/// Every built-in extension folder: SabiCode's own first, then VS Code's (sorted per base). In packaged
/// builds both bases are `<exe>/extensions`, so a base is listed once; an extension folder name that appears
/// in both keeps SabiCode's copy.
pub fn builtin_extension_roots() -> Vec<PathBuf> {
    let mut bases: Vec<PathBuf> = Vec::new();
    let mut canonical: Vec<PathBuf> = Vec::new();
    for base in [sabicode_extensions_dir(), builtin_extensions_dir()].into_iter().flatten() {
        let canon = base.canonicalize().unwrap_or_else(|_| base.clone());
        if !canonical.contains(&canon) {
            canonical.push(canon);
            bases.push(base);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for base in bases {
        let Ok(rd) = fs::read_dir(&base) else { continue };
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        out.extend(dirs.into_iter().filter(|d| seen.insert(d.file_name().map(|n| n.to_os_string()))));
    }
    out
}

pub fn builtin_extensions_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(|d| d.join("extensions"))),
        Some(PathBuf::from("reference/vscode/extensions")),
        Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions")),
    ];
    candidates.into_iter().flatten().find(|p| p.is_dir())
}

/// Every color theme contributed by the extensions in `ext_dir` (`theme-defaults`, `theme-monokai`, ...).
pub fn list_color_themes(ext_dir: &Path) -> Vec<ColorThemeContribution> {
    let Ok(entries) = fs::read_dir(ext_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    list_color_themes_in(&dirs)
}

/// Color themes contributed by each extension folder in `roots` (built-ins and installed user extensions).
pub fn list_color_themes_in(roots: &[PathBuf]) -> Vec<ColorThemeContribution> {
    let mut out = Vec::new();
    for dir in roots {
        let Some(pkg) = sabicode_core::manifest::read_manifest(dir) else {
            continue;
        };
        let Some(themes) = pkg
            .get("contributes")
            .and_then(|c| c.get("themes"))
            .and_then(|t| t.as_array())
        else {
            continue;
        };
        let nls = sabicode_core::manifest::read_nls(dir).unwrap_or_default();
        let localize = |v: &str| -> String {
            v.strip_prefix('%')
                .and_then(|k| k.strip_suffix('%'))
                .and_then(|k| nls.get(k))
                .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.get("message")?.as_str().map(str::to_string)))
                .unwrap_or_else(|| v.to_string())
        };
        for t in themes {
            let str_of = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let file = str_of("path");
            if file.is_empty() {
                continue;
            }
            let label = localize(&str_of("label"));
            let id = Some(str_of("id")).filter(|s| !s.is_empty()).unwrap_or_else(|| label.clone());
            out.push(ColorThemeContribution {
                id,
                label,
                ui_theme: str_of("uiTheme"),
                path: dir.join(file),
            });
        }
    }
    out
}

/// Finds the theme a `workbench.colorTheme` value names: by id or label, also accepting the
/// `Default ` prefix older VS Code versions used (`Default Dark Modern` -> `Dark Modern`).
pub fn find_color_theme(ext_dir: &Path, wanted: &str) -> Option<ColorThemeContribution> {
    find_theme_in(&list_color_themes(ext_dir), wanted)
}

/// Finds a `workbench.colorTheme` value among `themes` (by id or label, accepting the old `Default ` prefix).
pub fn find_theme_in(themes: &[ColorThemeContribution], wanted: &str) -> Option<ColorThemeContribution> {
    let wanted = wanted.trim();
    let stripped = wanted.strip_prefix("Default ").unwrap_or(wanted);
    [wanted, stripped].into_iter().find_map(|w| {
        themes
            .iter()
            .find(|t| t.id.eq_ignore_ascii_case(w) || t.label.eq_ignore_ascii_case(w))
            .cloned()
    })
}

/// The default `workbench.colorTheme`.
pub const DEFAULT_COLOR_THEME: &str = "SabiCode Sumi";

/// Loads the built-in theme named by `workbench.colorTheme`, falling back to SabiCode Sumi.
pub fn load_color_theme(wanted: &str) -> VsCodeTheme {
    find_theme_in(&list_color_themes_in(&builtin_extension_roots()), wanted)
        .and_then(|t| VsCodeTheme::load_from_file(t.path).ok())
        .unwrap_or_else(VsCodeTheme::sabicode_sumi)
}

#[cfg(test)]
mod theme_discovery_tests {
    use super::*;

    #[test]
    fn test_find_builtin_color_themes() {
        let Some(dir) = builtin_extensions_dir() else {
            return; // reference checkout not present
        };
        let modern = find_color_theme(&dir, "Default Dark Modern").expect("dark modern");
        assert!(modern.path.ends_with("dark_modern.json"));
        assert_eq!(modern.label, "Dark Modern");
        let monokai = find_color_theme(&dir, "Monokai").expect("monokai");
        let theme = VsCodeTheme::load_from_file(&monokai.path).unwrap();
        assert_ne!(theme.name, load_color_theme("Dark Modern").name);
        assert!(find_color_theme(&dir, "No Such Theme").is_none());
    }

    #[test]
    fn test_sabicode_themes_are_builtin() {
        let themes = list_color_themes_in(&builtin_extension_roots());
        let sumi = find_theme_in(&themes, DEFAULT_COLOR_THEME).expect("sumi");
        assert_eq!(sumi.ui_theme, "vs-dark");
        assert!(find_theme_in(&themes, "SabiCode Washi").is_some());
        let theme = load_color_theme("No Such Theme");
        assert_eq!(theme.name, "SabiCode Sumi");
        assert_eq!(theme.colors["editor.background"].to_u32(), 0x1B1815FF);
        assert_eq!(theme.colors["editorCursor.foreground"].to_u32(), 0xE07445FF);
    }
}

#[cfg(test)]
mod semantic_tests {
    use super::*;

    #[test]
    fn test_semantic_token_style_rules_and_scope_probes() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../reference/vscode/extensions/theme-defaults/themes/dark_modern.json");
        if !dir.exists() {
            return;
        }
        let theme = VsCodeTheme::load_from_file(&dir).unwrap();
        assert!(theme.semantic_highlighting);
        // `function` probes `entity.name.function` (#DCDCAA in Dark+).
        assert_eq!(theme.semantic_token_style("function", &[], "rust").foreground, Rgba::from_hex("#DCDCAA"));
        // `semanticTokenColors.newOperator` wins over probing.
        assert_eq!(theme.semantic_token_style("newOperator", &[], "typescript").foreground, Rgba::from_hex("#C586C0"));
        // `variable.readonly` -> `variable.other.constant` (more specific than `variable`).
        let ro = theme.semantic_token_style("variable", &["readonly"], "ts").foreground;
        assert_eq!(ro, theme.resolve_token_style(&["variable.other.constant"]).foreground);
        // Unknown types stay unstyled (the TextMate color is kept).
        assert_eq!(theme.semantic_token_style("label", &[], "rust").foreground, None);
    }
}
