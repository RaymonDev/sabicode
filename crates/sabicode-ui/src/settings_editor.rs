//! The Settings editor (`workbench.action.openSettings`, Ctrl+,): settings as a searchable list of controls,
//! writing `settings.json` (User) or `.vscode/settings.json` (Workspace).
//!
//! Ported from `reference/vscode/src/vs/workbench/contrib/preferences/browser/`: `settingsEditor2.ts` (header with
//! the search box and the User / Workspace targets, table of contents, results), `settingsLayout.ts` (the table
//! of contents and Commonly Used), `settingsTreeModels.ts` (`settingKeyToDisplayFormat`, `trimCategoryForGroup`,
//! the matching of TOC patterns), `settingsTree.ts` (an item: modified indicator, "Category: Label", the
//! description, a checkbox, select box or input) and `media/settingsEditor2.css` (sizes).
//!
//! The settings listed are the ones SabiCode applies, with VS Code's descriptions, and every setting contributed
//! by an installed extension (`contributes.configuration`), under Extensions. Settings that are objects or arrays
//! are edited in `settings.json`, as in VS Code.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    AnyElement, Context, HighlightStyle, InteractiveText, MouseButton, ScrollHandle, SharedString, StyledText, anchored, deferred,
    div, prelude::*, px,
};
use sabicode_core::{ConfigTarget, paths};
use serde_json::{Value, json};

use crate::palette::{tca, tk};
use crate::{InputFocus, SabiWorkbench, UI_FONT, codicon, codicons, vscode_layout};

/// The settings file the editor shows and writes (`SettingsTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsScope {
    #[default]
    User,
    Workspace,
}

impl SettingsScope {
    fn target(self) -> ConfigTarget {
        match self {
            Self::User => ConfigTarget::User,
            Self::Workspace => ConfigTarget::Workspace,
        }
    }
}

/// How a setting is edited (`SettingValueType`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Control {
    Bool,
    Number { integer: bool, min: Option<f64>, max: Option<f64> },
    Text,
    /// Values and their descriptions.
    Enum(Vec<(Value, String)>),
    /// Objects and arrays: "Edit in settings.json".
    Json,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SettingDef {
    pub key: String,
    pub control: Control,
    pub default: Value,
    pub description: String,
    pub order: Option<i64>,
    /// `(id, title)` of the extension that contributes it.
    pub extension: Option<(String, String)>,
}

/// A table of contents entry with its settings (`ITOCEntry<ISetting>`).
#[derive(Debug, Clone)]
pub(crate) struct TocNode {
    pub id: String,
    pub label: String,
    /// 1 for top-level entries.
    pub level: usize,
    /// Indexes into the setting definitions.
    pub settings: Vec<usize>,
    pub children: Vec<TocNode>,
}

/// Setting definitions and the resolved table of contents, built when the editor opens.
pub(crate) struct SettingsModel {
    pub defs: Vec<SettingDef>,
    pub toc: Vec<TocNode>,
}

#[derive(Default)]
pub(crate) struct SettingsEditorState {
    /// The Settings editor is open (it has a tab in the first editor group).
    pub open: bool,
    /// It is the editor shown in the first group.
    pub active: bool,
    pub query: String,
    pub scope: SettingsScope,
    model: Option<Rc<SettingsModel>>,
    /// The TOC entry last clicked.
    toc_selected: Option<String>,
    /// The number or text setting being typed into, and its text.
    pub editing: Option<(String, String)>,
    /// The select box open (`group|key`: a setting can be listed twice), and the option under the mouse.
    dropdown: Option<(String, Option<usize>)>,
    pub(crate) scroll: ScrollHandle,
}

impl SettingsEditorState {
    /// Settings definitions are rebuilt when extensions change.
    pub(crate) fn invalidate(&mut self) {
        self.model = None;
    }
}

// --------------------------------------------------------------------------------------------------
// Settings SabiCode applies, with VS Code's descriptions
// --------------------------------------------------------------------------------------------------

fn enum_of(values: &[(&str, &str)]) -> Control {
    Control::Enum(values.iter().map(|(v, d)| (json!(v), d.to_string())).collect())
}

fn builtin_settings(themes: &[String], icon_themes: &[String]) -> Vec<SettingDef> {
    let def = |key: &str, control: Control, default: Value, description: &str| SettingDef {
        key: key.into(),
        control,
        default,
        description: description.into(),
        order: None,
        extension: None,
    };
    let number = Control::Number { integer: false, min: None, max: None };
    let integer = |min: f64| Control::Number { integer: true, min: Some(min), max: None };
    let mut themes: Vec<(Value, String)> = themes.iter().map(|t| (json!(t), String::new())).collect();
    themes.dedup();
    let mut icon_choices: Vec<(Value, String)> = vec![(Value::Null, "Disable file icons".into())];
    for it in icon_themes {
        if !icon_choices.iter().any(|(v, _)| v.as_str() == Some(it.as_str())) {
            icon_choices.push((json!(it), String::new()));
        }
    }
    vec![
        def("editor.fontSize", Control::Number { integer: false, min: Some(6.0), max: Some(100.0) }, json!(14), "Controls the font size in pixels."),
        def(
            "editor.lineHeight",
            number.clone(),
            json!(0),
            "Controls the line height. \n - Use 0 to automatically compute the line height from the font size.\n - Values between 0 and 8 will be used as a multiplier with the font size.\n - Values greater than or equal to 8 will be used as effective values.",
        ),
        def("editor.tabSize", integer(1.0), json!(4), "The number of spaces a tab is equal to."),
        def("editor.insertSpaces", Control::Bool, json!(true), "Insert spaces when pressing `Tab`."),
        def("editor.detectIndentation", Control::Bool, json!(true), "Controls whether `#editor.tabSize#` and `#editor.insertSpaces#` will be automatically detected when a file is opened based on the file contents."),
        def("editor.formatOnSave", Control::Bool, json!(false), "Format a file on save. A formatter must be available and the editor must not be shutting down."),
        def(
            "editor.renderWhitespace",
            enum_of(&[
                ("none", "Do not render whitespace characters."),
                ("boundary", "Render whitespace characters except for single spaces between words."),
                ("selection", "Render whitespace characters only on selected text."),
                ("trailing", "Render only trailing whitespace characters."),
                ("all", "Render all whitespace characters."),
            ]),
            json!("selection"),
            "Controls how the editor should render whitespace characters.",
        ),
        def("editor.bracketPairColorization.enabled", Control::Bool, json!(true), "Controls whether bracket pair colorization is enabled or not."),
        def("editor.stickyScroll.enabled", Control::Bool, json!(true), "Shows the nested current scopes during the scroll at the top of the editor."),
        def(
            "editor.wordWrap",
            enum_of(&[
                ("off", "Lines will never wrap."),
                ("on", "Lines will wrap at the viewport width."),
                ("wordWrapColumn", "Lines will wrap at `#editor.wordWrapColumn#`."),
                ("bounded", "Lines will wrap at the minimum of viewport and `#editor.wordWrapColumn#`."),
            ]),
            json!("off"),
            "Controls how lines should wrap.",
        ),
        def("editor.wordWrapColumn", integer(1.0), json!(80), "Controls the wrapping column of the editor when `#editor.wordWrap#` is `wordWrapColumn` or `bounded`."),
        def(
            "editor.wrappingIndent",
            enum_of(&[
                ("none", "No indentation. Wrapped lines begin at column 1."),
                ("same", "Wrapped lines get the same indentation as the parent."),
                ("indent", "Wrapped lines get +1 indentation toward the parent."),
                ("deepIndent", "Wrapped lines get +2 indentation toward the parent."),
            ]),
            json!("same"),
            "Controls the indentation of wrapped lines.",
        ),
        def(
            "editor.defaultFormatter",
            Control::Text,
            Value::Null,
            "Defines a default formatter which takes precedence over all other formatter settings. Must be the identifier of an extension contributing a formatter.",
        ),
        def(
            "editor.semanticHighlighting.enabled",
            Control::Enum(vec![
                (json!(true), "Semantic highlighting enabled for all color themes.".into()),
                (json!(false), "Semantic highlighting disabled for all color themes.".into()),
                (json!("configuredByTheme"), "Semantic highlighting is configured by the current color theme's `semanticHighlighting` setting.".into()),
            ]),
            json!("configuredByTheme"),
            "Controls whether the semanticHighlighting is shown for the languages that support it.",
        ),
        def(
            "editor.inlayHints.enabled",
            enum_of(&[("on", "Inlay hints are enabled"), ("off", "Inlay hints are disabled")]),
            json!("on"),
            "Enables the inlay hints in the editor.",
        ),
        def("editor.codeLens", Control::Bool, json!(true), "Controls whether the editor shows CodeLens."),
        def("editor.minimap.enabled", Control::Bool, json!(true), "Controls whether the minimap is shown."),
        def("workbench.colorTheme", Control::Enum(themes), json!(sabicode_theme::DEFAULT_COLOR_THEME), "Specifies the color theme used in the workbench."),
        def("workbench.iconTheme", Control::Enum(icon_choices), json!(sabicode_theme::DEFAULT_ICON_THEME), "Specifies the file icon theme used in the workbench or 'null' to not show any file icons."),
        def("mediaPreview.video.autoPlay", Control::Bool, json!(false), "Controls whether videos automatically start playing when opened in the media preview."),
        def("mediaPreview.video.loop", Control::Bool, json!(false), "Controls whether videos loop continuously in the media preview."),
        def("emmet.triggerExpansionOnTab", Control::Bool, json!(false), "When enabled, Emmet abbreviations are expanded when pressing TAB, even when completions do not show up. When disabled, completions that show up can still be accepted by pressing TAB."),
        def(
            "emmet.showExpandedAbbreviation",
            enum_of(&[
                ("always", "Show expanded Emmet abbreviations as suggestions."),
                ("never", "Never show expanded Emmet abbreviations as suggestions."),
            ]),
            json!("always"),
            "Shows expanded Emmet abbreviations as suggestions.",
        ),
        def("zenMode.hideActivityBar", Control::Bool, json!(true), "Controls whether turning on Zen Mode also hides the activity bar."),
        def("zenMode.hideStatusBar", Control::Bool, json!(true), "Controls whether turning on Zen Mode also hides the status bar at the bottom of the workbench."),
        def("zenMode.hideLineNumbers", Control::Bool, json!(true), "Controls whether turning on Zen Mode also hides the editor line numbers."),
        def("zenMode.centerLayout", Control::Bool, json!(true), "Controls whether turning on Zen Mode also centers the layout."),
        def(
            "zenMode.showTabs",
            enum_of(&[
                ("multiple", "Each editor is displayed as a tab in the editor title area."),
                ("single", "The active editor is displayed as a single large tab in the editor title area."),
                ("none", "The editor title area is not displayed."),
            ]),
            json!("multiple"),
            "Controls whether turning on Zen Mode should show multiple editor tabs, a single editor tab, or hide the editor title area completely.",
        ),
        def("zenMode.fullScreen", Control::Bool, json!(true), "Controls whether turning on Zen Mode also puts the workbench into full screen mode."),
        def("workbench.localHistory.enabled", Control::Bool, json!(true), "Controls whether the local file history is enabled. When enabled, the file contents of an editor that is saved will be stored in a backup location to be able to restore or review the contents later."),
        def("workbench.localHistory.maxFileEntries", integer(0.0), json!(50), "Controls the maximum number of local file history entries per file."),
        def("workbench.localHistory.maxFileSize", integer(1.0), json!(256), "Controls the file size limit (in KB) when considering a file to add to the local history."),
        def("workbench.localHistory.mergeWindow", integer(0.0), json!(10), "Configure an interval in seconds during which the last entry in local file history is replaced with the entry that is being added."),
        def("workbench.statusBar.visible", Control::Bool, json!(true), "Controls the visibility of the status bar at the bottom of the workbench."),
        def("workbench.editor.enablePreview", Control::Bool, json!(true), "Controls whether opened editors show as preview editors. Preview editors do not stay open, are reused until explicitly set to be kept open, and show file names in italics."),
        def("explorer.autoReveal", Control::Bool, json!(true), "Controls whether the Explorer should automatically reveal and select files when opening them."),
        def("explorer.confirmDragAndDrop", Control::Bool, json!(true), "Controls whether the Explorer should ask for confirmation to move files and folders via drag and drop."),
        def("git.blame.editorDecoration.enabled", Control::Bool, json!(false), "Controls whether to show blame information in the editor using editor decorations."),
        def("git.blame.statusBarItem.enabled", Control::Bool, json!(true), "Controls whether to show blame information in the status bar."),
        def(
            "files.autoSave",
            enum_of(&[
                ("off", "An editor with changes is never automatically saved."),
                ("afterDelay", "An editor with changes is automatically saved after the configured `#files.autoSaveDelay#`."),
                ("onFocusChange", "An editor with changes is automatically saved when the editor loses focus."),
                ("onWindowChange", "An editor with changes is automatically saved when the window loses focus."),
            ]),
            json!("off"),
            "Controls [auto save](https://code.visualstudio.com/docs/editor/codebasics#_save-auto-save) of editors that have unsaved changes.",
        ),
        def(
            "files.autoSaveDelay",
            Control::Number { integer: true, min: Some(0.0), max: None },
            json!(1000),
            "Controls the delay in milliseconds after which an editor with unsaved changes is saved automatically. Only applies when `#files.autoSave#` is set to `afterDelay`.",
        ),
        def(
            "files.hotExit",
            enum_of(&[
                ("off", "Disable hot exit. A prompt will show when attempting to close a window with editors that have unsaved changes."),
                ("onExit", "Hot exit will be triggered when the last window is closed or when the workbench exits."),
                ("onExitAndWindowClose", "Hot exit will be triggered when the last window is closed and also for any window with a folder opened regardless of whether it is the last window."),
            ]),
            json!("onExit"),
            "Controls whether unsaved files are remembered between sessions, allowing the save prompt when exiting the editor to be skipped.",
        ),
        def("files.trimTrailingWhitespace", Control::Bool, json!(false), "When enabled, will trim trailing whitespace when saving a file."),
        def("files.insertFinalNewline", Control::Bool, json!(false), "When enabled, insert a final newline at the end of the file when saving it."),
        def(
            "window.zoomLevel",
            Control::Number { integer: false, min: Some(-8.0), max: Some(8.0) },
            json!(0),
            "Adjust the default zoom level for all windows. Each increment above `0` (e.g. `1`) or below (e.g. `-1`) represents zooming `20%` larger or smaller. You can also enter decimals to adjust the zoom level with a finer granularity. SabiCode zooms the text of the editor and the terminal.",
        ),
        def(
            "update.mode",
            enum_of(&[
                ("none", "Disable updates."),
                ("manual", "Disable automatic background update checks. Updates will be available if you manually check for updates."),
                ("start", "Check for updates only on startup. Disable automatic background update checks."),
                ("default", "Enable automatic update checks. SabiCode will check for updates automatically and periodically."),
            ]),
            json!("default"),
            "Configure whether you receive automatic updates. Requires a restart after change. The updates are fetched from SabiCode's releases on GitHub.",
        ),
        def(
            "remote.autoForwardPorts",
            Control::Bool,
            json!(true),
            "When enabled, new running processes detected in the integrated terminal are automatically forwarded to the PORTS view.",
        ),
        def(
            "extensions.gallery.microsoft",
            Control::Bool,
            json!(true),
            "Search the Visual Studio Marketplace as well as Open VSX in the Extensions view. Its terms of use limit it to Microsoft products.",
        ),
    ]
}

/// `%key%` placeholders of a manifest resolved from `package.nls.json`.
fn nls_string(value: &Value, nls: Option<&Value>) -> Option<String> {
    let s = value.as_str()?;
    match s.strip_prefix('%').and_then(|k| k.strip_suffix('%')) {
        Some(key) => {
            let found = nls?.get(key)?;
            found.as_str().or_else(|| found.get("message").and_then(Value::as_str)).map(str::to_string)
        }
        None => Some(s.to_string()),
    }
}

/// `contributes.configuration` of an extension (`IConfigurationPropertySchema`).
fn extension_settings(id: &str, display_name: &str, location: &std::path::Path, manifest: &Value) -> Vec<SettingDef> {
    let sections = match manifest.pointer("/contributes/configuration") {
        Some(Value::Array(a)) => a.clone(),
        Some(o @ Value::Object(_)) => vec![o.clone()],
        _ => return Vec::new(),
    };
    let nls = sabicode_core::manifest::read_nls(location);
    let nls = nls.as_deref();
    let mut out = Vec::new();
    for section in sections {
        let title = section.get("title").and_then(|t| nls_string(t, nls)).filter(|t| !t.is_empty()).unwrap_or_else(|| display_name.to_string());
        let Some(props) = section.get("properties").and_then(Value::as_object) else { continue };
        for (key, schema) in props {
            if schema.get("deprecationMessage").is_some() || schema.get("markdownDeprecationMessage").is_some() {
                continue;
            }
            let description = schema
                .get("markdownDescription")
                .or_else(|| schema.get("description"))
                .and_then(|d| nls_string(d, nls))
                .unwrap_or_default();
            let ty = match schema.get("type") {
                Some(Value::Array(types)) => types.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("string").to_string(),
                Some(Value::String(t)) => t.clone(),
                _ => String::new(),
            };
            let enum_descriptions: Vec<String> = schema
                .get("markdownEnumDescriptions")
                .or_else(|| schema.get("enumDescriptions"))
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|d| nls_string(d, nls).unwrap_or_default()).collect())
                .unwrap_or_default();
            let control = match (schema.get("enum").and_then(Value::as_array), ty.as_str()) {
                (Some(values), _) => Control::Enum(
                    values.iter().enumerate().map(|(i, v)| (v.clone(), enum_descriptions.get(i).cloned().unwrap_or_default())).collect(),
                ),
                (None, "boolean") => Control::Bool,
                (None, "number" | "integer") => Control::Number {
                    integer: ty == "integer",
                    min: schema.get("minimum").and_then(Value::as_f64),
                    max: schema.get("maximum").and_then(Value::as_f64),
                },
                (None, "string") => Control::Text,
                _ => Control::Json,
            };
            let default = schema.get("default").cloned().unwrap_or(match &control {
                Control::Bool => json!(false),
                Control::Number { .. } => json!(0),
                Control::Text => json!(""),
                _ => Value::Null,
            });
            out.push(SettingDef {
                key: key.clone(),
                control,
                default,
                description,
                order: schema.get("order").and_then(Value::as_i64),
                extension: Some((id.to_string(), title.clone())),
            });
        }
    }
    out
}

// --------------------------------------------------------------------------------------------------
// Labels (`settingKeyToDisplayFormat`, `wordifyKey`)
// --------------------------------------------------------------------------------------------------

const KNOWN_ACRONYMS: &[&str] = &["css", "html", "scss", "less", "json", "js", "ts", "ie", "id", "php", "scm"];
const KNOWN_TERMS: &[(&str, &str)] = &[
    ("power shell", "PowerShell"),
    ("powershell", "PowerShell"),
    ("javascript", "JavaScript"),
    ("typescript", "TypeScript"),
    ("github", "GitHub"),
    ("ocaml", "OCaml"),
    ("jet brains", "JetBrains"),
    ("jetbrains", "JetBrains"),
    ("re sharper", "ReSharper"),
    ("resharper", "ReSharper"),
];

/// `wordifyKey`: `editor.fontSize` -> `Editor › Font Size`.
pub(crate) fn wordify_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    let mut out = String::with_capacity(key.len() + 8);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let prev = out.chars().last();
        if c == '.' && chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase() || n.is_ascii_digit()) {
            out.push_str(" \u{203A} ");
            out.push(chars[i + 1].to_ascii_uppercase());
            i += 2;
            continue;
        }
        // fooBar -> foo Bar; AISearch -> AI Search.
        if c.is_ascii_uppercase()
            && (prev.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
                || (prev.is_some_and(|p| p.is_ascii_uppercase()) && chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase())))
        {
            out.push(' ');
        }
        out.push(c);
        i += 1;
    }
    let mut out: String = out
        .split(' ')
        .enumerate()
        .map(|(n, w)| {
            if KNOWN_ACRONYMS.contains(&w.to_ascii_lowercase().as_str()) {
                w.to_ascii_uppercase()
            } else if n == 0 {
                let mut c = w.chars();
                c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    for (term, mapped) in KNOWN_TERMS {
        out = replace_word_ignore_case(&out, term, mapped);
    }
    out
}

fn replace_word_ignore_case(text: &str, term: &str, replacement: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::new();
    let mut last = 0;
    let mut from = 0;
    while let Some(pos) = lower[from..].find(term).map(|p| p + from) {
        let end = pos + term.len();
        let boundary = |i: Option<char>| i.is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if boundary(lower[..pos].chars().last()) && boundary(lower[end..].chars().next()) {
            out.push_str(&text[last..pos]);
            out.push_str(replacement);
            last = end;
        }
        from = end;
    }
    out.push_str(&text[last..]);
    out
}

/// `trimCategoryForGroup`: the part of the category the group (TOC entry or extension id) does not say.
fn trim_category_for_group(category: &str, group_id: &str) -> String {
    let do_trim = |forward: bool| -> Option<String> {
        let mut parts: Vec<String> = group_id
            .split('.')
            .map(|part| if part.replace('-', "").eq_ignore_ascii_case(category) { part.replace('-', "") } else { part.to_string() })
            .collect();
        while !parts.is_empty() {
            let prefix = parts.join(".").to_ascii_lowercase();
            let lower = category.to_ascii_lowercase();
            if lower == prefix {
                return Some(String::new());
            }
            if lower.starts_with(&format!("{prefix}.")) {
                return Some(category[prefix.len() + 1..].to_string());
            }
            if forward {
                parts.pop();
            } else {
                parts.remove(0);
            }
        }
        None
    };
    do_trim(true).or_else(|| do_trim(false)).unwrap_or_else(|| category.to_string())
}

/// `settingKeyToDisplayFormat`: `("Editor", "Font Size")` for `editor.fontSize`.
pub(crate) fn display_format(key: &str, group_id: &str) -> (String, String) {
    let (category, last) = match key.rfind('.') {
        Some(i) => (&key[..i], &key[i + 1..]),
        None => ("", key),
    };
    let category = trim_category_for_group(category, &group_id.replace('/', "."));
    (wordify_key(&category), wordify_key(last))
}

// --------------------------------------------------------------------------------------------------
// Table of contents (`settingsLayout.ts` `tocData`, without the Chat entries)
// --------------------------------------------------------------------------------------------------

struct TocSpec {
    id: &'static str,
    label: &'static str,
    settings: &'static [&'static str],
    children: &'static [TocSpec],
}

const fn toc(id: &'static str, label: &'static str, settings: &'static [&'static str], children: &'static [TocSpec]) -> TocSpec {
    TocSpec { id, label, settings, children }
}

const TOC_DATA: &[TocSpec] = &[
    toc("editor", "Text Editor", &["editor.*"], &[
        toc("editor/cursor", "Cursor", &["editor.cursor*"], &[]),
        toc("editor/find", "Find", &["editor.find.*"], &[]),
        toc("editor/font", "Font", &["editor.font*"], &[]),
        toc("editor/format", "Formatting", &["editor.format*"], &[]),
        toc("editor/diffEditor", "Diff Editor", &["diffEditor.*"], &[]),
        toc("editor/minimap", "Minimap", &["editor.minimap.*"], &[]),
        toc("editor/suggestions", "Suggestions", &["editor.*suggest*"], &[]),
        toc("editor/files", "Files", &["files.*"], &[]),
    ]),
    toc("workbench", "Workbench", &["workbench.*"], &[
        toc(
            "workbench/appearance",
            "Appearance",
            &["workbench.activityBar.*", "workbench.*color*", "workbench.fontAliasing", "workbench.iconTheme", "workbench.sidebar.location", "workbench.*.visible", "workbench.tips.enabled", "workbench.tree.*", "workbench.view.*"],
            &[],
        ),
        toc("workbench/breadcrumbs", "Breadcrumbs", &["breadcrumbs.*"], &[]),
        toc("workbench/editor", "Editor Management", &["workbench.editor.*"], &[]),
        toc("workbench/settings", "Settings Editor", &["workbench.settings.*"], &[]),
    ]),
    toc("window", "Window", &["window.*"], &[toc("window/newWindow", "New Window", &["window.*newwindow*"], &[])]),
    toc("features", "Features", &[], &[
        toc("features/explorer", "Explorer", &["explorer.*", "outline.*"], &[]),
        toc("features/search", "Search", &["search.*"], &[]),
        toc("features/debug", "Debug", &["debug.*", "launch"], &[]),
        toc("features/scm", "Source Control", &["scm.*"], &[]),
        toc("features/extensions", "Extensions", &["extensions.*"], &[]),
        toc("features/terminal", "Terminal", &["terminal.*"], &[]),
        toc("features/task", "Task", &["task.*"], &[]),
        toc("features/problems", "Problems", &["problems.*"], &[]),
        toc("features/output", "Output", &["output.*"], &[]),
    ]),
    toc("application", "Application", &[], &[
        toc("application/http", "Proxy", &["http.*"], &[]),
        toc("application/keyboard", "Keyboard", &["keyboard.*"], &[]),
        toc("application/update", "Update", &["update.*"], &[]),
    ]),
    toc("security", "Security", &["security.*"], &[toc("security/workspace", "Workspace", &["security.workspace.*"], &[])]),
];

/// `COMMONLY_USED_SETTINGS` that SabiCode has.
const COMMONLY_USED: &[&str] = &["editor.fontSize", "files.autoSave", "editor.defaultFormatter", "editor.wordWrap", "workbench.colorTheme", "editor.tabSize"];

/// `createSettingMatchRegExp`: `*` matches anything, case-insensitive, whole key.
fn pattern_matches(pattern: &str, key: &str) -> bool {
    fn go(p: &[u8], k: &[u8]) -> bool {
        match p.split_first() {
            None => k.is_empty(),
            Some((b'*', rest)) => (0..=k.len()).any(|i| go(rest, &k[i..])),
            Some((c, rest)) => k.first().is_some_and(|f| f.eq_ignore_ascii_case(c)) && go(rest, &k[1..]),
        }
    }
    go(pattern.as_bytes(), key.as_bytes())
}

/// `_resolveSettingsTree`: children claim their settings first, then the entry's own patterns take the rest;
/// entries without settings are left out.
fn resolve_toc(spec: &TocSpec, level: usize, defs: &[SettingDef], unclaimed: &mut Vec<usize>) -> Option<TocNode> {
    let children: Vec<TocNode> = spec.children.iter().filter_map(|c| resolve_toc(c, level + 1, defs, unclaimed)).collect();
    let mut settings = Vec::new();
    for pattern in spec.settings {
        let (matched, rest): (Vec<usize>, Vec<usize>) = unclaimed.iter().partition(|&&i| pattern_matches(pattern, &defs[i].key));
        settings.extend(matched);
        *unclaimed = rest;
    }
    sort_settings(&mut settings, defs);
    (!children.is_empty() || !settings.is_empty()).then(|| TocNode { id: spec.id.into(), label: spec.label.into(), level, settings, children })
}

fn sort_settings(settings: &mut [usize], defs: &[SettingDef]) {
    settings.sort_by(|&a, &b| {
        let (a, b) = (&defs[a], &defs[b]);
        match (a.order, b.order) {
            (Some(x), Some(y)) => x.cmp(&y).then_with(|| a.key.cmp(&b.key)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.key.cmp(&b.key),
        }
    });
}

fn build_model(defs: Vec<SettingDef>) -> SettingsModel {
    let mut toc = Vec::new();
    let commonly: Vec<usize> = COMMONLY_USED.iter().filter_map(|k| defs.iter().position(|d| d.key == *k)).collect();
    if !commonly.is_empty() {
        toc.push(TocNode { id: "commonlyUsed".into(), label: "Commonly Used".into(), level: 1, settings: commonly, children: Vec::new() });
    }
    let mut unclaimed: Vec<usize> = (0..defs.len()).filter(|&i| defs[i].extension.is_none()).collect();
    toc.extend(TOC_DATA.iter().filter_map(|spec| resolve_toc(spec, 1, &defs, &mut unclaimed)));
    // `resolveExtensionsSettings`: one entry per extension.
    let mut extensions: Vec<TocNode> = Vec::new();
    for (i, d) in defs.iter().enumerate() {
        let Some((id, title)) = &d.extension else { continue };
        match extensions.iter_mut().find(|n| &n.id == id) {
            Some(node) => node.settings.push(i),
            None => extensions.push(TocNode { id: id.clone(), label: title.clone(), level: 2, settings: vec![i], children: Vec::new() }),
        }
    }
    for node in &mut extensions {
        sort_settings(&mut node.settings, &defs);
    }
    extensions.sort_by_key(|n| n.label.to_lowercase());
    if !extensions.is_empty() {
        toc.push(TocNode { id: "extensions".into(), label: "Extensions".into(), level: 1, settings: Vec::new(), children: extensions });
    }
    SettingsModel { defs, toc }
}

/// A row of the results: a group title or a setting (with the group its category is trimmed for).
#[derive(Debug, Clone)]
enum Row {
    Title { level: usize, label: String, toc_id: String },
    Setting { def: usize, group: String },
}

fn rows_for(toc: &[TocNode], out: &mut Vec<Row>) {
    for node in toc {
        out.push(Row::Title { level: node.level, label: node.label.clone(), toc_id: node.id.clone() });
        out.extend(node.settings.iter().map(|&def| Row::Setting { def, group: node.id.clone() }));
        rows_for(&node.children, out);
    }
}

/// The TOC entries with their number of matches, flattened in order (for the TOC while searching).
fn toc_counts(toc: &[TocNode], matches: &HashSet<usize>, out: &mut Vec<(String, String, usize, usize)>) -> usize {
    let mut total = 0;
    for node in toc {
        let start = out.len();
        out.push((node.id.clone(), node.label.clone(), node.level, 0));
        let own = node.settings.iter().filter(|i| matches.contains(i)).count();
        let count = own + toc_counts(&node.children, matches, out);
        out[start].3 = count;
        total += count;
    }
    total
}

// --------------------------------------------------------------------------------------------------
// Descriptions: inline markdown (code, links, `#setting.links#`)
// --------------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum LinkTarget {
    Url(String),
    Setting(String),
}

/// A description as plain text with the ranges to style as code and as links.
struct Description {
    text: String,
    code: Vec<Range<usize>>,
    links: Vec<(Range<usize>, LinkTarget)>,
}

fn parse_description(text: &str) -> Description {
    let mut out = String::with_capacity(text.len());
    let mut code = Vec::new();
    let mut links = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            let inner = &after[..end];
            let start = out.len();
            match inner.strip_prefix('#').and_then(|s| s.strip_suffix('#')) {
                Some(key) => {
                    let (category, label) = display_format(key, "");
                    out.push_str(&if category.is_empty() { label } else { format!("{category}: {label}") });
                    links.push((start..out.len(), LinkTarget::Setting(key.to_string())));
                }
                None => {
                    out.push_str(inner);
                    code.push(start..out.len());
                }
            }
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(close) = after.find("](")
            && let Some(end) = after[close + 2..].find(')')
        {
            let label = &after[..close];
            let url = &after[close + 2..close + 2 + end];
            let start = out.len();
            out.push_str(label);
            links.push((start..out.len(), LinkTarget::Url(url.to_string())));
            rest = &after[close + 3 + end..];
            continue;
        }
        let c = rest.chars().next().unwrap_or(' ');
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    Description { text: out, code, links }
}

/// Words of `query` all found in the setting (`@modified` keeps the settings set in the current file).
fn setting_matches(def: &SettingDef, words: &[String], text_of: impl Fn(&SettingDef) -> String) -> bool {
    if words.is_empty() {
        return true;
    }
    let haystack = text_of(def).to_lowercase();
    words.iter().all(|w| haystack.contains(w.as_str()))
}

// --------------------------------------------------------------------------------------------------
// Workbench
// --------------------------------------------------------------------------------------------------

impl SabiWorkbench {
    /// `settings.*` colors default to the general ones (`settingsEditorColorRegistry.ts`).
    fn settings_color(&self, key: &str, fallback_key: &str, hex: u32) -> gpui::Rgba {
        match self.theme.colors.get(key) {
            Some(c) => gpui::rgba(c.to_u32()),
            None => self.c(fallback_key, hex),
        }
    }

    /// `settings.rowHoverBackground`: `list.hoverBackground` at 30%.
    fn settings_row_hover(&self) -> gpui::Rgba {
        match self.theme.colors.get("settings.rowHoverBackground") {
            Some(c) => gpui::rgba(c.to_u32()),
            None => {
                let mut c = self.c("list.hoverBackground", 0x2A2D2E);
                c.a *= 0.3;
                c
            }
        }
    }

    /// `workbench.action.openSettings` (with a query, as extensions call it) and the Workspace variant.
    pub(crate) fn settings_open(&mut self, query: Option<String>, scope: Option<SettingsScope>) {
        self.ext.details_active = false;
        self.keybindings_ui.active = false;
        self.keybindings_ui.recording = None;
        self.keybindings_ui.editing_when = None;
        self.settings_ui.open = true;
        self.settings_ui.active = true;
        self.focused_group = 0;
        if let Some(scope) = scope {
            self.settings_ui.scope = scope;
        }
        if let Some(q) = query {
            self.settings_ui.query = q;
            self.settings_ui.scroll.scroll_to_item(0);
        }
        self.settings_ui.dropdown = None;
        self.input_focus = InputFocus::SettingsSearch;
    }

    pub(crate) fn settings_close(&mut self) {
        self.settings_commit_edit();
        self.settings_ui.open = false;
        self.settings_ui.active = false;
        if matches!(self.input_focus, InputFocus::SettingsSearch | InputFocus::SettingsValue) {
            self.input_focus = InputFocus::Editor;
        }
    }

    /// The text editors of the first group show again (a file tab was chosen).
    pub(crate) fn leave_custom_editors(&mut self) {
        self.ext.details_active = false;
        if self.settings_ui.active {
            self.settings_commit_edit();
            self.settings_ui.active = false;
            if matches!(self.input_focus, InputFocus::SettingsSearch | InputFocus::SettingsValue) {
                self.input_focus = InputFocus::Editor;
            }
        }
        if self.keybindings_ui.active {
            self.keybindings_ui.active = false;
            self.keybindings_ui.recording = None;
            self.keybindings_ui.editing_when = None;
            if matches!(self.input_focus, InputFocus::KeybindingsSearch | InputFocus::KeybindingsWhen) {
                self.input_focus = InputFocus::Editor;
            }
        }
    }

    fn settings_model(&self) -> Rc<SettingsModel> {
        if let Some(model) = &self.settings_ui.model {
            return Rc::clone(model);
        }
        let themes: Vec<String> = self.available_color_themes().into_iter().map(|t| t.id).collect();
        let icon_themes: Vec<String> = self.available_icon_themes().into_iter().map(|t| t.id).collect();
        let mut defs = builtin_settings(&themes, &icon_themes);
        for e in self.ext.installed.iter().filter(|e| e.enabled) {
            let name = if e.display_name.is_empty() { e.name.clone() } else { e.display_name.clone() };
            defs.extend(extension_settings(&e.id, &name, &e.location, &e.manifest));
        }
        // A built-in definition wins over an extension declaring the same key.
        let mut seen = HashSet::new();
        defs.retain(|d| seen.insert(d.key.clone()));
        Rc::new(build_model(defs))
    }

    /// Builds the definitions once per opening (extensions can change in between).
    pub(crate) fn settings_prepare(&mut self) {
        if self.settings_ui.active && self.settings_ui.model.is_none() {
            self.settings_ui.model = Some(self.settings_model());
        }
        // An input that lost the focus keeps what was typed.
        if self.input_focus != InputFocus::SettingsValue && self.settings_ui.editing.is_some() {
            self.settings_commit_edit();
        }
    }

    /// The value shown: the current file's, else what applies there (`inspect().value`).
    fn settings_value(&self, def: &SettingDef) -> Value {
        let target = self.settings_ui.scope.target();
        self.config
            .get_in(target, &def.key)
            .or_else(|| (target == ConfigTarget::Workspace).then(|| self.config.get_in(ConfigTarget::User, &def.key)).flatten())
            .unwrap_or_else(|| def.default.clone())
    }

    fn settings_is_configured(&self, key: &str) -> bool {
        self.config.get_in(self.settings_ui.scope.target(), key).is_some()
    }

    /// Writes (or with `None` removes) `key` in the settings file of the current target, then applies it.
    pub(crate) fn write_setting(&mut self, target: ConfigTarget, key: &str, value: Option<Value>) -> bool {
        let path: PathBuf = match target {
            ConfigTarget::User => match paths::user_settings_path() {
                Some(p) => p,
                None => return false,
            },
            ConfigTarget::Workspace => paths::workspace_settings_path(&self.workspace_root),
            ConfigTarget::Default => return false,
        };
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        let updated = match &value {
            Some(v) => sabicode_core::set_jsonc_property(&current, key, v),
            None if current.is_empty() => return true,
            None => sabicode_core::remove_jsonc_property(&current, key),
        };
        if updated == current {
            return true;
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&path, &updated) {
            self.status_message = format!("Could not write {}: {e}", path.display());
            return false;
        }
        // Keep an open settings.json editor in sync.
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            if tab.file_path.as_deref() == Some(path.as_path()) && !tab.buffer.is_dirty() {
                tab.buffer.replace_all_text(&updated);
                tab.disk_stamp = sabicode_editor::read_disk_stamp(&path);
                tab.clamp_cursors();
            }
        }
        let _ = self.config.load_jsonc(target, &updated);
        self.apply_color_theme_setting();
        self.apply_icon_theme_setting();
        self.exthost_config_changed();
        true
    }

    fn settings_set(&mut self, key: &str, value: Option<Value>) {
        let target = self.settings_ui.scope.target();
        self.write_setting(target, key, value);
    }

    /// Commits the number / text being typed (`onDidChangeSetting`); an invalid number is dropped.
    pub(crate) fn settings_commit_edit(&mut self) {
        let Some((key, text)) = self.settings_ui.editing.take() else { return };
        let Some(model) = self.settings_ui.model.clone() else { return };
        let Some(def) = model.defs.iter().find(|d| d.key == key) else { return };
        let value = match &def.control {
            Control::Number { .. } => match number_value(&def.control, &text) {
                Ok(v) => v,
                Err(_) => return,
            },
            _ => json!(text),
        };
        if value != self.settings_value(def) {
            self.settings_set(&key, Some(value));
        }
    }

    fn settings_reveal(&mut self, key: String) {
        self.settings_ui.query = key;
        self.input_cursors.set_end(InputFocus::SettingsSearch, &self.settings_ui.query);
        self.settings_ui.scroll.scroll_to_item(0);
        self.input_focus = InputFocus::SettingsSearch;
    }

    // ----------------------------------------------------------------------------------------------
    // Rendering
    // ----------------------------------------------------------------------------------------------

    /// The Settings editor in the first editor group: tabs, header, table of contents and results.
    pub(crate) fn render_settings_editor(&self, cx: &mut Context<Self>) -> gpui::Div {
        let Some(model) = self.settings_ui.model.clone() else { return div().flex_1() };
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let border = self.c("editorGroup.border", 0x2B2B2B);
        let fg = self.c("foreground", 0xCCCCCC);
        let header_fg = tk("settings.headerForeground", 0xFFFFFF);
        let focus_border = self.c("focusBorder", 0x0078D4);

        // Results: the whole tree, or the settings matching the search, flat (`searchResultModel`).
        let query = self.settings_ui.query.trim().to_lowercase();
        let modified_only = query.split_whitespace().any(|w| w == "@modified");
        let words: Vec<String> = query.split_whitespace().filter(|w| !w.starts_with('@')).map(str::to_string).collect();
        let searching = !words.is_empty() || modified_only;
        let text_of = |d: &SettingDef| {
            let (category, label) = display_format(&d.key, "");
            format!("{} {category} {label} {} {}", d.key, d.description, d.extension.as_ref().map(|e| e.1.as_str()).unwrap_or(""))
        };
        let mut rows: Vec<Row> = Vec::new();
        let mut matches: HashSet<usize> = HashSet::new();
        if searching {
            let mut all = Vec::new();
            rows_for(&model.toc, &mut all);
            for row in all {
                if let Row::Setting { def, .. } = &row
                    && !matches.contains(def)
                    && setting_matches(&model.defs[*def], &words, text_of)
                    && (!modified_only || self.settings_is_configured(&model.defs[*def].key))
                {
                    matches.insert(*def);
                    rows.push(row);
                }
            }
        } else {
            rows_for(&model.toc, &mut rows);
        }
        let mut toc_rows = Vec::new();
        toc_counts(&model.toc, &matches, &mut toc_rows);
        let count_label = if searching {
            match matches.len() {
                0 => "No Settings Found".to_string(),
                1 => "1 Setting Found".to_string(),
                n => format!("{n} Settings Found"),
            }
        } else {
            String::new()
        };

        let file_tabs: Vec<(usize, String)> = self.tabs.iter().enumerate().map(|(i, t)| (i, t.title.clone())).collect();
        let scope = self.settings_ui.scope;
        let search_focused = self.input_focus == InputFocus::SettingsSearch;
        let query_text = self.settings_ui.query.clone();

        div()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .font_family(UI_FONT)
            .text_color(fg)
            // Tabs: the group's files, then Settings.
            .child(
                div()
                    .h(px(vscode_layout::EDITOR_TAB_HEIGHT_PX))
                    .w_full()
                    .flex_shrink_0()
                    .bg(self.c("editorGroupHeader.tabsBackground", 0x181818))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .flex_row()
                    .justify_between()
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .children(file_tabs.into_iter().map(|(idx, title)| {
                                div()
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .items_center()
                                    .text_size(px(13.0))
                                    .text_color(self.c("tab.inactiveForeground", 0x9D9D9D))
                                    .border_r_1()
                                    .border_color(border)
                                    .hover(|s| s.bg(tca(0xFFFFFF0A)).cursor_pointer())
                                    .child(SharedString::from(title))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.leave_custom_editors();
                                            this.active_tab_idx = idx;
                                            this.focused_group = 0;
                                            this.input_focus = InputFocus::Editor;
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .child(
                                div()
                                    .h_full()
                                    .px(px(10.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .bg(ed_bg)
                                    .border_t_1()
                                    .border_color(self.c("tab.activeBorderTop", 0x0078D4))
                                    .text_size(px(13.0))
                                    .text_color(self.c("tab.activeForeground", 0xFFFFFF))
                                    .child(codicon(codicons::SETTINGS_GEAR, 14.0))
                                    .child("Settings")
                                    .child(
                                        div()
                                            .w(px(20.0))
                                            .h(px(20.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                            .child(codicon(codicons::CLOSE, 14.0))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.settings_close();
                                                    cx.notify();
                                                }),
                                            ),
                                    ),
                            ),
                    )
                    // Open Settings (JSON) (`settings.action.openSettingsJson` in the editor title).
                    .child(
                        div().h_full().flex().items_center().pr(px(10.0)).child(
                            div()
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(fg)
                                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                .child(codicon(codicons::GO_TO_FILE, 16.0))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        let id = match scope {
                                            SettingsScope::User => "workbench.action.openSettingsJson",
                                            SettingsScope::Workspace => "workbench.action.openWorkspaceSettingsFile",
                                        };
                                        this.leave_custom_editors();
                                        this.execute_command(id, None, cx);
                                        cx.notify();
                                    }),
                                ),
                        ),
                    ),
            )
            // Header (`.settings-header`): search box, then the User / Workspace targets.
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .max_w(px(1400.0))
                    .mt(px(11.0))
                    .pt(px(3.0))
                    .px(px(24.0))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(8.0))
                            .bg(self.c("input.background", 0x313131))
                            .border_1()
                            .border_color(if search_focused { focus_border } else { self.c("input.border", 0x3C3C3C) })
                            .rounded(px(2.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(14.0))
                            .cursor_text()
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.settings_commit_edit();
                                    this.input_focus = InputFocus::SettingsSearch;
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(self.render_text_input(
                                        InputFocus::SettingsSearch,
                                        &query_text,
                                        "Search settings",
                                        search_focused,
                                    )),
                            )
                            .child(div().text_size(px(12.0)).text_color(self.c("descriptionForeground", 0x9D9D9D)).child(SharedString::from(count_label)))
                            .children((!query_text.is_empty()).then(|| {
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(3.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.settings_ui.query.clear();
                                            this.input_focus = InputFocus::SettingsSearch;
                                            cx.notify();
                                        }),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .mt(px(10.0))
                            .border_b_1()
                            .border_color(tk("settings.headerBorder", 0x2B2B2B))
                            .flex()
                            .flex_row()
                            .children([SettingsScope::User, SettingsScope::Workspace].into_iter().map(|s| {
                                let checked = s == scope;
                                div()
                                    .px(px(8.0))
                                    .pt(px(7.0))
                                    .pb(px(6.5))
                                    .text_size(px(13.0))
                                    .border_b_1()
                                    .border_color(if checked { header_fg } else { tca(0x00000000) })
                                    .text_color(if checked { header_fg } else { self.c("panelTitle.inactiveForeground", 0x9D9D9D) })
                                    .hover(|st| st.text_color(header_fg).cursor_pointer())
                                    .child(if s == SettingsScope::User { "User" } else { "Workspace" })
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.settings_commit_edit();
                                            this.settings_ui.scope = s;
                                            this.settings_ui.dropdown = None;
                                            cx.notify();
                                        }),
                                    )
                            })),
                    ),
            )
            // Body: table of contents and results.
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .max_w(px(1400.0))
                    .mt(px(14.0))
                    .pl(px(24.0))
                    .flex()
                    .flex_row()
                    .child(self.render_settings_toc(&toc_rows, searching, cx))
                    .child(self.render_settings_results(&model, &rows, searching, cx)),
            )
    }

    /// Table of contents (`tocTree.ts`): 22px rows, the selected one bold, counts while searching.
    fn render_settings_toc(&self, rows: &[(String, String, usize, usize)], searching: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.settings_ui.toc_selected.clone();
        let toc_hover = self.c("list.hoverBackground", 0x2A2D2E);
        div()
            .id("settings-toc")
            .w(px(200.0))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .text_size(px(13.0))
            .children(rows.iter().filter(|r| !searching || r.3 > 0).cloned().map(|(id, label, level, count)| {
                let is_selected = selected.as_deref() == Some(id.as_str());
                div()
                    .h(px(22.0))
                    .pl(px(8.0 + (level as f32 - 1.0) * 12.0))
                    .pr(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(if is_selected { tk("settings.headerForeground", 0xFFFFFF) } else { self.c("foreground", 0xCCCCCC) })
                    .when(is_selected, |d| d.font_weight(gpui::FontWeight::BOLD))
                    .hover(move |s| s.bg(toc_hover).cursor_pointer())
                    .child(SharedString::from(label))
                    .children(searching.then(|| div().ml(px(3.0)).opacity(0.8).child(SharedString::from(format!("({count})")))))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.settings_toc_select(&id);
                            cx.notify();
                        }),
                    )
            }))
    }

    /// TOC click: the results scroll to the entry's title (the search is cleared first).
    fn settings_toc_select(&mut self, id: &str) {
        self.settings_ui.toc_selected = Some(id.to_string());
        self.settings_ui.query.clear();
        let Some(model) = self.settings_ui.model.clone() else { return };
        let mut rows = Vec::new();
        rows_for(&model.toc, &mut rows);
        if let Some(ix) = rows.iter().position(|r| matches!(r, Row::Title { toc_id, .. } if toc_id == id)) {
            self.settings_ui.scroll.scroll_to_top_of_item(ix);
        }
    }

    fn render_settings_results(&self, model: &SettingsModel, rows: &[Row], searching: bool, cx: &mut Context<Self>) -> gpui::Div {
        let mut list = div()
            .id("settings-results")
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.settings_ui.scroll)
            .flex()
            .flex_col()
            // Room on the left for the Reset Setting button of a hovered item.
            .pl(px(24.0))
            .pr(px(24.0))
            .pb(px(40.0));
        if rows.is_empty() {
            list = list.child(div().pl(px(14.0)).pt(px(6.0)).text_size(px(13.0)).child("No Settings Found"));
        }
        let header_fg = tk("settings.headerForeground", 0xFFFFFF);
        for row in rows {
            list = list.child(match row {
                Row::Title { level, label, .. } => div()
                    .w_full()
                    .p(px(10.0))
                    .pl(px(15.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(header_fg)
                    .text_size(px(match level {
                        1 => 26.0,
                        2 => 22.0,
                        _ => 18.0,
                    }))
                    .child(SharedString::from(label.clone()))
                    .into_any_element(),
                Row::Setting { def, group } => {
                    let group = if searching { "" } else { group.as_str() };
                    self.render_setting_item(&model.defs[*def], group, cx)
                }
            });
        }
        div().flex_1().min_w(px(0.0)).h_full().flex().child(list)
    }

    /// One setting (`SettingsTreeItemRenderer`): modified indicator, title, description and control.
    fn render_setting_item(&self, def: &SettingDef, group: &str, cx: &mut Context<Self>) -> AnyElement {
        let key = def.key.clone();
        let (category, label) = display_format(&def.key, group);
        let configured = self.settings_is_configured(&def.key);
        let value = self.settings_value(def);
        let header_fg = tk("settings.headerForeground", 0xFFFFFF);
        let fg = self.c("foreground", 0xCCCCCC);
        // "Also modified in: Workspace" when the other file sets it too (`setting-item-overrides`).
        let other = match self.settings_ui.scope {
            SettingsScope::User => self.config.get_in(ConfigTarget::Workspace, &def.key).map(|_| "Also modified in: Workspace"),
            SettingsScope::Workspace => self.config.get_in(ConfigTarget::User, &def.key).map(|_| "Also modified in: User"),
        };
        let is_bool = def.control == Control::Bool;
        let title = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .pb(px(2.0))
            .gap(px(6.0))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .children((!category.is_empty()).then(|| div().opacity(0.9).child(SharedString::from(format!("{category}: ")))))
                    .child(div().text_color(header_fg).child(SharedString::from(label))),
            )
            .children(other.map(|o| div().font_weight(gpui::FontWeight::NORMAL).text_size(px(12.0)).opacity(0.9).child(o)));
        let description = self.render_setting_description(&def.key, &def.description, cx);
        let control: AnyElement = match &def.control {
            Control::Bool => {
                let checked = value.as_bool().unwrap_or(false);
                let toggle_key = key.clone();
                div()
                    .mt(px(4.0))
                    .flex()
                    .flex_row()
                    .items_start()
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(18.0))
                            .h(px(18.0))
                            .mr(px(9.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(self.settings_color("settings.checkboxBorder", "checkbox.border", 0x3C3C3C))
                            .bg(self.settings_color("settings.checkboxBackground", "checkbox.background", 0x313131))
                            .text_color(self.settings_color("settings.checkboxForeground", "checkbox.foreground", 0xCCCCCC))
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(checked.then(|| codicon(codicons::CHECK, 16.0))),
                    )
                    .child(div().flex_1().min_w(px(0.0)).opacity(0.9).child(description))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.settings_commit_edit();
                            this.settings_set(&toggle_key, Some(json!(!checked)));
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
            Control::Enum(options) => self.render_setting_select(&key, &format!("{group}|{key}"), options, &value, cx),
            Control::Number { .. } | Control::Text => self.render_setting_input(def, &value, cx),
            Control::Json => {
                let target = self.settings_ui.scope;
                div()
                    .mt(px(9.0))
                    .text_size(px(13.0))
                    .text_color(self.c("textLink.foreground", 0x4DAAFC))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child("Edit in settings.json")
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let id = match target {
                                SettingsScope::User => "workbench.action.openSettingsJson",
                                SettingsScope::Workspace => "workbench.action.openWorkspaceSettingsFile",
                            };
                            this.leave_custom_editors();
                            this.execute_command(id, None, cx);
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
        };
        let reset_key = key.clone();
        let row_hover = self.settings_row_hover();
        let item = div()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .pt(px(12.0))
            .pr(px(14.0))
            .pb(px(if is_bool { 26.0 } else { 18.0 }))
            .pl(px(14.0))
            .text_size(px(13.0))
            .text_color(fg)
            .hover(move |s| s.bg(row_hover))
            // Modified indicator (`.setting-item-modified-indicator`).
            .children(configured.then(|| {
                div()
                    .absolute()
                    .left(px(5.0))
                    .top(px(15.0))
                    .bottom(px(if is_bool { 23.0 } else { 18.0 }))
                    .w(px(2.0))
                    .bg(tk("settings.modifiedItemIndicator", 0x0C7D9D))
            }))
            .child(title)
            .children((!is_bool).then(|| div().mt(px(-1.0)).opacity(0.9).child(self.render_setting_description(&key, &def.description, cx))))
            .child(control);
        // The item with the gutter to its left, where Reset Setting shows while the mouse is over either
        // (the first entry of the item's "More Actions" menu in VS Code).
        div()
            .group("setting-item")
            .relative()
            .ml(px(-22.0))
            .pl(px(22.0))
            .flex()
            .flex_row()
            .child(item)
            .children(configured.then(|| {
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(11.0))
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded(px(3.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .invisible()
                    .group_hover("setting-item", |s| s.visible())
                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                    .child(codicon(codicons::DISCARD, 14.0))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.settings_ui.editing = None;
                            this.settings_set(&reset_key, None);
                            cx.notify();
                        }),
                    )
            }))
            .into_any_element()
    }

    /// A description with code spans and links (setting links reveal that setting).
    fn render_setting_description(&self, key: &str, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let Description { text: plain, code, links } = parse_description(text);
        if plain.is_empty() {
            return div().into_any_element();
        }
        let code_style = HighlightStyle {
            color: Some(self.c("textPreformat.foreground", 0xD7BA7D).into()),
            background_color: Some(self.c("textPreformat.background", 0x3C3C3C).into()),
            ..Default::default()
        };
        let link_style = HighlightStyle { color: Some(self.c("textLink.foreground", 0x4DAAFC).into()), ..Default::default() };
        let mut highlights: Vec<(Range<usize>, HighlightStyle)> = code.into_iter().map(|r| (r, code_style)).collect();
        highlights.extend(links.iter().map(|(r, _)| (r.clone(), link_style)));
        highlights.sort_by_key(|(r, _)| r.start);
        let styled = StyledText::new(plain).with_highlights(highlights);
        if links.is_empty() {
            return div().child(styled).into_any_element();
        }
        let ranges: Vec<Range<usize>> = links.iter().map(|(r, _)| r.clone()).collect();
        let targets: Vec<LinkTarget> = links.into_iter().map(|(_, t)| t).collect();
        let view = cx.entity().downgrade();
        InteractiveText::new(SharedString::from(format!("settings-desc-{key}")), styled)
            .on_click(ranges, move |ix, _, cx| {
                let Some(target) = targets.get(ix).cloned() else { return };
                match target {
                    LinkTarget::Url(url) => crate::webview_view::open_external(&url),
                    LinkTarget::Setting(key) => {
                        let _ = view.update(cx, |this, cx| {
                            this.settings_reveal(key);
                            cx.notify();
                        });
                    }
                }
            })
            .into_any_element()
    }

    /// A select box (`SelectBox`, 320px) with its option list and the hovered option's description.
    fn render_setting_select(&self, key: &str, instance: &str, options: &[(Value, String)], value: &Value, cx: &mut Context<Self>) -> AnyElement {
        let open = self.settings_ui.dropdown.as_ref().filter(|(k, _)| k == instance).map(|(_, hovered)| *hovered);
        let label = |v: &Value| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        let key_open = instance.to_string();
        let mut select = div()
            .relative()
            .mt(px(9.0))
            .w(px(320.0))
            .h(px(26.0))
            .px(px(6.0))
            .bg(self.settings_color("settings.dropdownBackground", "dropdown.background", 0x313131))
            .border_1()
            .border_color(if open.is_some() { self.c("focusBorder", 0x0078D4) } else { self.settings_color("settings.dropdownBorder", "dropdown.border", 0x3C3C3C) })
            .rounded(px(2.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .text_color(self.settings_color("settings.dropdownForeground", "dropdown.foreground", 0xCCCCCC))
            .cursor_pointer()
            .child(div().overflow_hidden().whitespace_nowrap().child(SharedString::from(label(value))))
            .child(codicon(codicons::CHEVRON_DOWN, 14.0))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.settings_commit_edit();
                    let already = this.settings_ui.dropdown.as_ref().is_some_and(|(k, _)| k == &key_open);
                    this.settings_ui.dropdown = (!already).then(|| (key_open.clone(), None));
                    cx.notify();
                }),
            );
        if let Some(hovered) = open {
            let current = options.iter().position(|(v, _)| v == value);
            let shown = hovered.or(current);
            let description = shown.and_then(|i| options.get(i)).map(|(_, d)| d.clone()).filter(|d| !d.is_empty());
            let list_bg = self.settings_color("settings.dropdownBackground", "dropdown.listBackground", 0x1F1F1F);
            let items: Vec<AnyElement> = options
                .iter()
                .enumerate()
                .map(|(i, (v, _))| {
                    let set_key = key.to_string();
                    let hover_key = instance.to_string();
                    let chosen = v.clone();
                    div()
                        .h(px(22.0))
                        .px(px(6.0))
                        .flex()
                        .items_center()
                        .when(shown == Some(i), |d| d.bg(self.c("list.activeSelectionBackground", 0x04395E)))
                        .child(SharedString::from(label(v)))
                        .on_mouse_move(cx.listener(move |this, _, _, cx| {
                            if this.settings_ui.dropdown.as_ref().is_some_and(|(k, h)| k == &hover_key && *h != Some(i)) {
                                this.settings_ui.dropdown = Some((hover_key.clone(), Some(i)));
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.settings_ui.dropdown = None;
                                this.settings_set(&set_key, Some(chosen.clone()));
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                })
                .collect();
            let panel = div()
                .w(px(320.0))
                .bg(list_bg)
                .border_1()
                .border_color(self.settings_color("settings.dropdownListBorder", "editorWidget.border", 0x454545))
                .text_size(px(13.0))
                .text_color(self.settings_color("settings.dropdownForeground", "dropdown.foreground", 0xCCCCCC))
                .font_family(UI_FONT)
                .occlude()
                .child(div().id("settings-select-options").max_h(px(22.0 * 12.0)).overflow_y_scroll().children(items))
                .children(description.map(|d| {
                    div()
                        .px(px(6.0))
                        .py(px(4.0))
                        .border_t_1()
                        .border_color(self.c("dropdown.border", 0x3C3C3C))
                        .child(self.render_setting_description(&format!("{key}-option"), &d, cx))
                }));
            // Below the box, over everything else (a zero-size anchor at its bottom-left corner).
            select = select.child(
                div()
                    .absolute()
                    .left(px(-1.0))
                    .top(px(25.0))
                    .child(deferred(anchored().snap_to_window_with_margin(px(4.0)).child(panel)).with_priority(1)),
            );
        }
        select.into_any_element()
    }

    /// An input box for numbers (min 200px) and text (420px), with the validation message under it.
    fn render_setting_input(&self, def: &SettingDef, value: &Value, cx: &mut Context<Self>) -> AnyElement {
        let editing = self.settings_ui.editing.as_ref().filter(|(k, _)| k == &def.key).map(|(_, t)| t.clone());
        let focused = editing.is_some() && self.input_focus == InputFocus::SettingsValue;
        let shown = editing.clone().unwrap_or_else(|| match value {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        });
        let error = match (&def.control, &editing) {
            (Control::Number { .. }, Some(text)) => number_value(&def.control, text).err(),
            _ => None,
        };
        let is_text = matches!(def.control, Control::Text);
        let width = if is_text { 420.0 } else { 200.0 };
        let (bg_key, fg_key, border_key) = if is_text {
            ("settings.textInputBackground", "settings.textInputForeground", "settings.textInputBorder")
        } else {
            ("settings.numberInputBackground", "settings.numberInputForeground", "settings.numberInputBorder")
        };
        let key = def.key.clone();
        let start = shown.clone();
        div()
            .mt(px(9.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .w(px(width))
                    .h(px(26.0))
                    .px(px(6.0))
                    .bg(self.settings_color(bg_key, "input.background", 0x313131))
                    .border_1()
                    .border_color(if error.is_some() {
                        self.c("inputValidation.errorBorder", 0xBE1100)
                    } else if focused {
                        self.c("focusBorder", 0x0078D4)
                    } else {
                        self.settings_color(border_key, "input.border", 0x3C3C3C)
                    })
                    .rounded(px(2.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(self.settings_color(fg_key, "input.foreground", 0xCCCCCC))
                    .cursor_text()
                    .child(self.render_text_input(InputFocus::SettingsValue, &shown, "", focused))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.settings_ui.editing.as_ref().is_none_or(|(k, _)| k != &key) {
                                this.settings_commit_edit();
                                this.settings_ui.editing = Some((key.clone(), start.clone()));
                                this.input_cursors.set_end(InputFocus::SettingsValue, &start);
                            }
                            this.settings_ui.dropdown = None;
                            this.input_focus = InputFocus::SettingsValue;
                            cx.notify();
                        }),
                    ),
            )
            .children(error.map(|e| {
                div()
                    .w(px(width))
                    .px(px(6.0))
                    .py(px(2.0))
                    .bg(self.c("inputValidation.errorBackground", 0x5A1D1D))
                    .border_1()
                    .border_color(self.c("inputValidation.errorBorder", 0xBE1100))
                    .text_size(px(12.0))
                    .child(e)
            }))
            .into_any_element()
    }
}

/// A number setting's text as a value, or why it is not one (`validateNumber` messages).
fn number_value(control: &Control, text: &str) -> Result<Value, &'static str> {
    let Control::Number { integer, min, max } = control else { return Ok(json!(text)) };
    let text = text.trim();
    let n: f64 = text.parse().map_err(|_| "Value must be a number.")?;
    if *integer && n.fract() != 0.0 {
        return Err("Value must be an integer.");
    }
    if min.is_some_and(|m| n < m) {
        return Err("Value is below the minimum.");
    }
    if max.is_some_and(|m| n > m) {
        return Err("Value is above the maximum.");
    }
    Ok(if n.fract() == 0.0 && n.abs() < 1e15 { json!(n as i64) } else { json!(n) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_like_vscode() {
        assert_eq!(display_format("editor.fontSize", ""), ("Editor".into(), "Font Size".into()));
        assert_eq!(display_format("editor.minimap.enabled", ""), ("Editor \u{203A} Minimap".into(), "Enabled".into()));
        assert_eq!(display_format("editor.fontSize", "editor/font"), (String::new(), "Font Size".into()));
        assert_eq!(display_format("editor.minimap.enabled", "editor/minimap"), (String::new(), "Enabled".into()));
        assert_eq!(display_format("files.autoSave", "editor/files"), (String::new(), "Auto Save".into()));
        assert_eq!(display_format("rust-analyzer.cargo.features", "rust-lang.rust-analyzer"), ("Cargo".into(), "Features".into()));
        assert_eq!(wordify_key("typescript.tsdk"), "TypeScript \u{203A} Tsdk");
        assert_eq!(wordify_key("css.lint.idSelector"), "CSS \u{203A} Lint \u{203A} ID Selector");
    }

    #[test]
    fn toc_claims_settings_children_first() {
        let defs = builtin_settings(&["Dark Modern".into()], &["vs-seti".into()]);
        let model = build_model(defs);
        let ids: Vec<&str> = model.toc.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, vec!["commonlyUsed", "editor", "workbench", "window", "features", "application"]);
        let editor = &model.toc[1];
        let font = editor.children.iter().find(|c| c.id == "editor/font").unwrap();
        let keys: Vec<&str> = font.settings.iter().map(|&i| model.defs[i].key.as_str()).collect();
        assert_eq!(keys, vec!["editor.fontSize"]);
        let files = editor.children.iter().find(|c| c.id == "editor/files").unwrap();
        assert_eq!(files.settings.len(), 5);
        assert!(editor.settings.iter().all(|&i| !model.defs[i].key.starts_with("editor.font")));
        assert!(pattern_matches("workbench.*.visible", "workbench.statusBar.visible"));
        assert!(!pattern_matches("editor.font*", "editor.formatOnSave"));
    }

    #[test]
    fn descriptions_and_numbers() {
        let Description { text, code, links } = parse_description("Lines will wrap at `#editor.wordWrapColumn#` or `bounded`, see [docs](https://x.y).");
        assert_eq!(text, "Lines will wrap at Editor: Word Wrap Column or bounded, see docs.");
        assert_eq!(&text[code[0].clone()], "bounded");
        assert_eq!(links[0].1, LinkTarget::Setting("editor.wordWrapColumn".into()));
        assert_eq!(links[1].1, LinkTarget::Url("https://x.y".into()));
        let int = Control::Number { integer: true, min: Some(1.0), max: None };
        assert_eq!(number_value(&int, "12"), Ok(json!(12)));
        assert!(number_value(&int, "1.5").is_err() && number_value(&int, "0").is_err() && number_value(&int, "x").is_err());
        assert_eq!(number_value(&Control::Number { integer: false, min: None, max: None }, "1.5"), Ok(json!(1.5)));
    }

    #[test]
    fn extension_settings_from_the_manifest() {
        let manifest = json!({ "contributes": { "configuration": { "title": "Demo", "properties": {
            "demo.enabled": { "type": "boolean", "default": true, "description": "Turns it on." },
            "demo.mode": { "type": "string", "enum": ["a", "b"], "enumDescriptions": ["A", "B"], "default": "a" },
            "demo.paths": { "type": "array", "default": [] },
            "demo.old": { "type": "string", "deprecationMessage": "Gone." }
        } } } });
        let defs = extension_settings("me.demo", "Demo Ext", std::path::Path::new("."), &manifest);
        let keys: Vec<&str> = defs.iter().map(|d| d.key.as_str()).collect();
        assert_eq!(keys, vec!["demo.enabled", "demo.mode", "demo.paths"]);
        assert_eq!(defs[0].control, Control::Bool);
        assert_eq!(defs[1].control, Control::Enum(vec![(json!("a"), "A".into()), (json!("b"), "B".into())]));
        assert_eq!(defs[2].control, Control::Json);
        assert_eq!(defs[0].extension, Some(("me.demo".into(), "Demo".into())));
    }
}
