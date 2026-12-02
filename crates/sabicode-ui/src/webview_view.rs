//! Extension webviews in the workbench (`MainThreadWebviews`, `MainThreadWebviewPanels`,
//! `MainThreadWebviewsViews` in `reference/vscode/src/vs/workbench/api/browser/`): webview panels are
//! editor tabs, webview views (`contributes.views` with `"type": "webview"`) render in their sidebar
//! section. The pages run in native child webviews (`sabicode-webview`), placed over the area GPUI laid
//! out for them each frame and hidden when that area is not painted (another tab, a collapsed view,
//! an overlay such as Quick Open).

use crate::palette::{tc};
use super::*;
use sabicode_webview::{ParentWindow, WebviewEvent, WebviewHost, WebviewOptions};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
pub struct WebviewState {
    pub host: Rc<RefCell<WebviewHost>>,
    pub parent: Option<ParentWindow>,
    /// Views contributed with `"type": "webview"`.
    pub view_ids: HashSet<String>,
    /// Resolved webview views: view id -> webview handle.
    pub views: HashMap<String, u64>,
    pub resolving: HashMap<u64, String>,
    /// Theme the CSS variables were last built from.
    theme_applied: Option<String>,
    /// Webview that last had focus (its panel reports `active`).
    pub focused: Option<u64>,
    /// `contributes.customEditors` of the extensions with code.
    pub custom_editors: Vec<CustomEditorContribution>,
    /// Registered custom editor providers: view type -> text-based (`CustomTextEditorProvider`).
    pub custom_kinds: HashMap<String, bool>,
    /// Opens waiting for their extension to register the provider: `(view type, file, since)`.
    pub(crate) pending_custom: Vec<(String, PathBuf, std::time::Instant)>,
    /// Custom editor tabs: webview handle -> (view type, file, text-based).
    pub custom_tabs: HashMap<u64, (String, PathBuf, bool)>,
    /// Files the user reopened with the text editor (`Reopen Editor With...`).
    text_mode: HashSet<PathBuf>,
    next_handle: u64,
    resolving_custom: HashMap<u64, u64>,
    saving: HashMap<u64, u64>,
    /// Webview panels: handle -> (view type, title), persisted for `WebviewPanelSerializer`s.
    pub panels: HashMap<u64, (String, String)>,
    saved_panels: Option<String>,
    restoring: HashSet<u64>,
}

/// `contributes.customEditors` entry (`customEditors.ts`).
#[derive(Debug, Clone)]
pub struct CustomEditorContribution {
    pub view_type: String,
    pub display_name: String,
    pub patterns: Vec<String>,
    /// `priority: "default"` (opens automatically) vs `"option"` (only through Reopen Editor With).
    pub default: bool,
    pub activation: String,
    pub extension_dir: PathBuf,
}

/// `filenamePattern` globs match the file name, or the whole path when they contain a `/`.
fn custom_pattern_matches(pattern: &str, path: &Path) -> bool {
    let Ok(glob) = globset::GlobBuilder::new(pattern).case_insensitive(true).literal_separator(false).build() else { return false };
    let m = glob.compile_matcher();
    if pattern.contains('/') {
        m.is_match(path.to_string_lossy().replace('\\', "/"))
    } else {
        path.file_name().is_some_and(|n| m.is_match(n))
    }
}

/// Webview handles the workbench allocates itself (custom editors), above the host's own ids.
const WORKBENCH_HANDLES: u64 = 1 << 40;

fn options_of(p: &Value) -> WebviewOptions {
    WebviewOptions {
        enable_scripts: p["enableScripts"].as_bool().unwrap_or(false),
        local_resource_roots: p["localResourceRoots"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect(),
        is_view: false,
    }
}

impl SabiWorkbench {
    /// Allocates a unique workbench-owned webview handle (for custom editors and built-in media players).
    pub(crate) fn alloc_workbench_webview_handle(&mut self) -> u64 {
        self.wv.next_handle += 1;
        WORKBENCH_HANDLES + self.wv.next_handle
    }

    /// Webview notifications from the extension host. Returns true if handled.
    pub fn webview_notify(&mut self, method: &str, p: &Value) -> bool {
        let handle = p["handle"].as_u64().unwrap_or(0);
        match method {
            "registerWebviewView" => {}
            "registerCustomEditor" => {
                let vt = p["viewType"].as_str().unwrap_or("").to_string();
                self.wv.custom_kinds.insert(vt.clone(), p["text"].as_bool().unwrap_or(false));
                let ready: Vec<PathBuf> = self.wv.pending_custom.iter().filter(|(v, ..)| *v == vt).map(|(_, f, _)| f.clone()).collect();
                self.wv.pending_custom.retain(|(v, ..)| *v != vt);
                for f in ready {
                    self.custom_open(&vt, &f);
                }
            }
            "customDocumentChanged" => {
                if let Some(t) = self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())).find(|t| t.webview == Some(handle)) {
                    t.custom_dirty = true;
                }
            }
            "webviewCreate" => {
                let options = WebviewOptions { is_view: p["kind"] == "view", ..options_of(&p["options"]) };
                self.wv.host.borrow_mut().open(handle, options);
                if p["kind"] == "view" {
                    if let Some(view) = p["viewId"].as_str() {
                        self.wv.views.insert(view.to_string(), handle);
                    }
                } else {
                    let title = p["title"].as_str().unwrap_or("Webview").to_string();
                    self.wv.panels.insert(handle, (p["viewType"].as_str().unwrap_or("").to_string(), title.clone()));
                    if !p["state"].is_null() {
                        self.wv.host.borrow_mut().set_state(handle, p["state"].clone());
                    }
                    let mut tab = EditorTab::new_untitled(title, "", self.syntax_registry.detect_language(Path::new("webview.txt")));
                    tab.webview = Some(handle);
                    let preserve = p["preserveFocus"].as_bool().unwrap_or(false);
                    // `ViewColumn.Beside` (-2) / a column > 1 opens in the side group.
                    let beside = p["viewColumn"].as_i64().is_some_and(|c| c == -2 || c > 1);
                    if beside {
                        let prev_focus = self.focused_group;
                        if self.group_count() == 1 {
                            self.create_split_group(0, crate::editor_grid::GroupDirection::Right, vec![tab]);
                        } else {
                            self.split_tabs.push(tab);
                            self.active_split_tab_idx = self.split_tabs.len() - 1;
                        }
                        self.focused_group = if preserve { prev_focus } else { 1 };
                    } else {
                        self.tabs.push(tab);
                        self.active_tab_idx = self.tabs.len() - 1;
                        if !preserve {
                            self.focused_group = 0;
                        }
                    }
                    self.leave_custom_editors();
                }
            }
            "webviewSetHtml" => self.wv.host.borrow_mut().set_html(handle, p["html"].as_str().unwrap_or("")),
            "webviewSetOptions" => self.wv.host.borrow_mut().set_options(handle, options_of(&p["options"])),
            "webviewPostMessage" => {
                self.wv.host.borrow_mut().post_message(handle, p["message"].clone());
            }
            "webviewSetTitle" => {
                if let Some(t) = self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())).find(|t| t.webview == Some(handle)) {
                    t.title = p["title"].as_str().unwrap_or("").to_string();
                }
                if let Some(e) = self.wv.panels.get_mut(&handle) {
                    e.1 = p["title"].as_str().unwrap_or("").to_string();
                }
            }
            "webviewReveal" => {
                if let Some(i) = self.tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.active_tab_idx = i;
                    self.focused_group = 0;
                    self.leave_custom_editors();
                } else if let Some(i) = self.split_tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.active_split_tab_idx = i;
                    self.focused_group = 1;
                } else if let Some(view) = self.wv.views.iter().find(|(_, h)| **h == handle).map(|(v, _)| v.clone()) {
                    self.webview_reveal_view(&view);
                }
            }
            "webviewDispose" => {
                self.wv.panels.remove(&handle);
                self.wv.custom_tabs.remove(&handle);
                self.wv.host.borrow_mut().dispose(handle);
                self.wv.views.retain(|_, h| *h != handle);
                if let Some(i) = self.tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.tabs.remove(i);
                    self.active_tab_idx = self.active_tab_idx.min(self.tabs.len().saturating_sub(1));
                }
                if let Some(i) = self.split_tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.close_split_tab(i);
                }
            }
            _ => return false,
        }
        true
    }

    /// The user closed a webview panel tab: tell the extension (`onDidDispose`).
    pub fn webview_closed(&mut self, handle: u64) {
        let was_ext = self.wv.panels.remove(&handle).is_some()
            | self.wv.custom_tabs.remove(&handle).is_some();
        self.wv.host.borrow_mut().dispose(handle);
        if was_ext && let Some(h) = &self.xh.host {
            h.notify("webviewDisposed", json!({ "handle": handle }));
        }
    }

    /// Opens the sidebar container holding webview view `view`.
    fn webview_reveal_view(&mut self, view: &str) {
        if let Some(i) = self.xf.containers.iter().position(|c| c.views.iter().any(|(id, _)| id == view)) {
            self.active_activity = ActivityView::Contributed(i as u16);
            self.sidebar_visible = true;
        } else if self.xf.explorer_views.iter().any(|(id, _)| id == view) {
            self.active_activity = ActivityView::Explorer;
            self.sidebar_visible = true;
        }
        self.xf.collapsed_views.remove(view);
    }

    /// Asks the host to resolve webview view `view` (activating `onView:<id>` first).
    fn webview_resolve_view(&mut self, view: &str) {
        if self.wv.views.contains_key(view) || self.wv.resolving.values().any(|v| v == view) || self.xh.host.is_none() {
            return;
        }
        self.xh_activate(&format!("onView:{view}"));
        let title = self
            .xf
            .containers
            .iter()
            .flat_map(|c| c.views.iter())
            .chain(self.xf.explorer_views.iter())
            .find(|(id, _)| id == view)
            .map(|(_, n)| n.clone())
            .unwrap_or_default();
        if let Some(h) = &self.xh.host {
            let id = h.request("resolveWebviewView", json!({ "viewId": view, "title": title }));
            self.wv.resolving.insert(id, view.to_string());
        }
    }

    /// Host answers to `resolveWebviewView`. Returns false if `id` is not one.
    pub fn webview_response(&mut self, id: u64, result: &Result<Value, String>) -> bool {
        if let Some(handle) = self.wv.resolving_custom.remove(&id) {
            if let Err(e) = result {
                self.status_message = format!("Could not open the custom editor: {e}");
                self.ext_log("error", &format!("custom editor: {e}"));
                if let Some(i) = self.tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.close_tab(i);
                }
            }
            return true;
        }
        if let Some(handle) = self.wv.saving.remove(&id) {
            match result {
                Ok(Value::Bool(true)) => {
                    if let Some(t) = self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())).find(|t| t.webview == Some(handle)) {
                        t.custom_dirty = false;
                        self.status_message = format!("Saved {}", t.title);
                    }
                }
                Ok(_) => self.status_message = "This editor cannot be saved.".into(),
                Err(e) => self.status_message = format!("Failed to save: {e}"),
            }
            return true;
        }
        if self.wv.restoring.remove(&id) {
            return true;
        }
        let Some(view) = self.wv.resolving.remove(&id) else { return false };
        match result {
            Ok(Value::Null) => self.ext_log("warning", &format!("no webview view provider registered for '{view}'")),
            Err(e) => self.ext_log("error", &format!("resolving webview view '{view}': {e}")),
            Ok(_) => {}
        }
        true
    }

    /// Page events: messages to the extension, links, shortcut keys, focus.
    pub fn webview_events(&mut self, cx: &mut Context<Self>) -> bool {
        let events = self.wv.host.borrow_mut().drain_events();
        let changed = !events.is_empty();
        self.webview_persist();
        self.custom_timeouts();
        for e in events {
            match e {
                WebviewEvent::Message { handle, message } => {
                    if self.handle_media_webview_message(handle, &message, cx) {
                        continue;
                    }
                    if let Some(h) = &self.xh.host {
                        h.notify("webviewMessage", json!({ "handle": handle, "message": message }));
                    }
                }
                WebviewEvent::OpenLink { url, .. } => {
                    if let Some(cmd) = url.strip_prefix("command:") {
                        // `command:` links run (enabled) commands, like `enableCommandUris`.
                        let (id, args) = cmd.split_once('?').unwrap_or((cmd, ""));
                        let decoded = percent_decode(args);
                        let args = serde_json::from_str::<Value>(&decoded).ok();
                        self.execute_command(id, args, cx);
                    } else {
                        open_external(&url);
                    }
                }
                WebviewEvent::Key { handle, key, ctrl, shift, alt, meta } => {
                    let key = match key.as_str() {
                        k if k.len() == 1 => k.to_ascii_lowercase(),
                        "ArrowUp" => "up".into(),
                        "ArrowDown" => "down".into(),
                        "ArrowLeft" => "left".into(),
                        "ArrowRight" => "right".into(),
                        k => k.to_ascii_lowercase(),
                    };
                    let ks = GpuiKeystroke {
                        modifiers: gpui::Modifiers { control: ctrl, shift, alt, platform: meta, function: false },
                        key,
                        key_char: None,
                    };
                    self.wv.host.borrow().focus_parent(handle);
                    self.handle_keystroke(&ks, cx);
                }
                WebviewEvent::Focus { handle } => {
                    self.webview_focus_changed(Some(handle));
                }
            }
        }
        changed
    }

    /// A click in the workbench (not in a page): keyboard focus returns from a webview to the window.
    pub fn webview_blur(&mut self) {
        if let Some(h) = self.wv.focused {
            self.wv.host.borrow().focus_parent(h);
            self.webview_focus_changed(None);
        }
    }

    /// Tracks the active webview panel (`onDidChangeViewState`).
    fn webview_focus_changed(&mut self, now: Option<u64>) {
        if self.wv.focused == now {
            return;
        }
        let Some(h) = &self.xh.host else { return };
        if let Some(old) = self.wv.focused {
            h.notify("webviewViewState", json!({ "handle": old, "active": false, "visible": true }));
        }
        if let Some(new) = now {
            h.notify("webviewViewState", json!({ "handle": new, "active": true, "visible": true }));
        }
        self.wv.focused = now;
    }

    /// Start of `render`: remembers the window handle, starts a webview frame, syncs theme variables.
    pub fn webview_begin_frame(&mut self, window: &Window) {
        if self.wv.parent.is_none()
            && let Ok(h) = sabicode_webview::raw_window_handle::HasWindowHandle::window_handle(window)
        {
            self.wv.parent = Some(ParentWindow(h.as_raw()));
        }
        if self.wv.theme_applied.as_deref() != Some(self.theme.name.as_str()) {
            self.wv.theme_applied = Some(self.theme.name.clone());
            let colors: Vec<(String, String)> = self.theme.colors.iter().map(|(k, c)| (k.clone(), format!("#{:08x}", c.to_u32()))).collect();
            let bg = self.theme.color_or("editor.background", Rgba::new(0x1F, 0x1F, 0x1F, 0xFF));
            let dark = (bg.r as u32 + bg.g as u32 + bg.b as u32) < 384;
            self.wv.host.borrow_mut().set_theme(colors, dark);
        }
        self.wv.host.borrow_mut().begin_frame();
    }

    /// Called from the UI loop outside of GPUI updates: webviews waiting to be created.
    pub fn webview_take_pending(&mut self) -> Option<(ParentWindow, Vec<sabicode_webview::PendingWebview>)> {
        let parent = self.wv.parent?;
        let list = self.wv.host.borrow_mut().take_pending();
        (!list.is_empty()).then_some((parent, list))
    }

    /// An element filling its parent that keeps webview `handle` over it.
    pub fn webview_slot(&self, handle: u64) -> gpui::AnyElement {
        let host = self.wv.host.clone();
        gpui::canvas(
            move |bounds, _, _| {
                let o = bounds.origin;
                let s = bounds.size;
                host.borrow_mut().place(handle, [f32::from(o.x), f32::from(o.y), f32::from(s.width), f32::from(s.height)]);
            },
            |_, _, _, _| {},
        )
        .size_full()
        .into_any_element()
    }

    /// The content of a webview view section (resolving it on first show).
    pub fn render_webview_view(&mut self, view: &str) -> gpui::AnyElement {
        match self.wv.views.get(view).copied() {
            Some(h) if !self.quick_input_open && !self.menubar.is_open() => self.webview_slot(h),
            Some(_) => div().into_any_element(),
            None => {
                self.webview_resolve_view(view);
                div().px(px(20.0)).py(px(4.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("Loading…").into_any_element()
            }
        }
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl SabiWorkbench {
    // ---------------------------------------------------------------------------------------------
    // Custom editors (`customEditors` contribution, `registerCustomEditorProvider`)
    // ---------------------------------------------------------------------------------------------

    /// Reads `contributes.customEditors` of an extension with code.
    pub fn custom_collect(&mut self, e: &sabicode_exthost::ExtensionDescription) {
        let nls = sabicode_marketplace::install::load_nls(&e.location);
        for c in e.manifest.pointer("/contributes/customEditors").and_then(Value::as_array).into_iter().flatten() {
            let Some(vt) = c["viewType"].as_str() else { continue };
            self.wv.custom_editors.push(CustomEditorContribution {
                view_type: vt.to_string(),
                display_name: sabicode_marketplace::install::localize(c["displayName"].as_str().unwrap_or(vt), &nls),
                patterns: c["selector"].as_array().into_iter().flatten().filter_map(|s| s["filenamePattern"].as_str().map(str::to_string)).collect(),
                default: c["priority"].as_str().is_none_or(|p| p == "default"),
                activation: format!("onCustomEditor:{vt}"),
                extension_dir: e.location.clone(),
            });
        }
    }

    /// Custom editors for `path` (`defaults_only`: those that open without asking).
    fn custom_editors_for(&self, path: &Path, defaults_only: bool) -> Vec<CustomEditorContribution> {
        self.wv
            .custom_editors
            .iter()
            .filter(|c| (c.default || !defaults_only) && c.patterns.iter().any(|p| custom_pattern_matches(p, path)))
            .cloned()
            .collect()
    }

    /// `open_or_focus_file` hook: opens `path` in its default custom editor. Returns true if it did.
    pub fn custom_editor_open(&mut self, path: &Path) -> bool {
        if self.wv.text_mode.contains(path) || self.xh.host.is_none() {
            return false;
        }
        if let Some(i) = self.tabs.iter().position(|t| t.webview.is_some() && self.wv.custom_tabs.get(&t.webview.unwrap_or(0)).is_some_and(|c| c.1 == path)) {
            self.active_tab_idx = i;
            self.focused_group = 0;
            return true;
        }
        let Some(c) = self.custom_editors_for(path, true).into_iter().next() else { return false };
        self.custom_open(&c.view_type, path);
        true
    }

    /// Opens `path` with custom editor `view_type` (activating its extension first if needed).
    fn custom_open(&mut self, view_type: &str, path: &Path) {
        let Some(c) = self.wv.custom_editors.iter().find(|c| c.view_type == view_type).cloned() else { return };
        let Some(&text) = self.wv.custom_kinds.get(view_type) else {
            self.xh_activate(&c.activation);
            self.wv.pending_custom.push((view_type.to_string(), path.to_path_buf(), std::time::Instant::now()));
            return;
        };
        self.wv.next_handle += 1;
        let handle = WORKBENCH_HANDLES + self.wv.next_handle;
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // A text-based custom editor edits a real document (synced to the extension, saved normally).
        let mut tab = if text {
            match EditorTab::open_file(path, &self.syntax_registry) {
                Ok(t) => t,
                Err(e) => {
                    self.status_message = format!("Could not open {}: {e}", path.display());
                    return;
                }
            }
        } else {
            EditorTab::new_untitled(title.clone(), "", self.syntax_registry.detect_language(Path::new("custom.txt")))
        };
        tab.webview = Some(handle);
        self.tabs.push(tab);
        self.active_tab_idx = self.tabs.len() - 1;
        self.focused_group = 0;
        self.leave_custom_editors();
        let roots = vec![c.extension_dir.clone(), self.workspace_root.clone(), path.parent().map(Path::to_path_buf).unwrap_or_default()];
        self.wv.host.borrow_mut().open(handle, WebviewOptions { enable_scripts: true, local_resource_roots: roots, is_view: false });
        self.wv.custom_tabs.insert(handle, (view_type.to_string(), path.to_path_buf(), text));
        if text {
            self.exthost_sync_documents();
        }
        if let Some(h) = &self.xh.host {
            let id = h.request("resolveCustomEditor", json!({ "viewType": view_type, "handle": handle, "fsPath": path.to_string_lossy(), "title": title }));
            self.wv.resolving_custom.insert(id, handle);
        }
    }

    /// Provider never registered: open the file as text after a while.
    fn custom_timeouts(&mut self) {
        let late: Vec<PathBuf> = self
            .wv
            .pending_custom
            .iter()
            .filter(|(_, _, t)| t.elapsed() > std::time::Duration::from_secs(5))
            .map(|(_, f, _)| f.clone())
            .collect();
        if late.is_empty() {
            return;
        }
        self.wv.pending_custom.retain(|(_, _, t)| t.elapsed() <= std::time::Duration::from_secs(5));
        for f in late {
            self.wv.text_mode.insert(f.clone());
            self.open_or_focus_file(&f);
        }
    }

    /// Save of a custom editor tab that is not text-based (`saveCustomDocument`). Returns true if it was one.
    pub fn custom_save_active(&mut self) -> bool {
        let Some(handle) = self.active_tab().and_then(|t| t.webview) else { return false };
        let Some((_, _, text)) = self.wv.custom_tabs.get(&handle) else { return false };
        if *text {
            return false;
        }
        if let Some(h) = &self.xh.host {
            let id = h.request("saveCustomDocument", json!({ "handle": handle }));
            self.wv.saving.insert(id, handle);
        }
        true
    }

    /// `workbench.action.reopenWithEditor`: switches between the text editor and the custom editors
    /// of the active file.
    pub fn custom_reopen_with(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let custom = tab.webview.and_then(|h| self.wv.custom_tabs.get(&h).cloned());
        let path = custom.as_ref().map(|c| c.1.clone()).or_else(|| tab.file_path.clone());
        let Some(path) = path else { return };
        let options = self.custom_editors_for(&path, false);
        let next = match &custom {
            // From a custom editor: the next custom editor, then the text editor.
            Some((vt, ..)) => options.iter().skip_while(|c| &c.view_type != vt).nth(1).map(|c| c.view_type.clone()),
            None => options.first().map(|c| c.view_type.clone()),
        };
        if custom.is_none() && next.is_none() {
            self.status_message = "No other editors are available for this file.".into();
            return;
        }
        let idx = self.active_tab_idx;
        if self.focused_group == 0 {
            self.close_tab(idx);
        }
        match next {
            Some(vt) => {
                self.wv.text_mode.remove(&path);
                self.custom_open(&vt, &path);
            }
            None => {
                self.wv.text_mode.insert(path.clone());
                self.open_or_focus_file(&path);
            }
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Webview panel persistence (`WebviewPanelSerializer`)
    // ---------------------------------------------------------------------------------------------

    fn webview_panels_file(&self) -> Option<PathBuf> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.workspace_root.hash(&mut h);
        sabicode_marketplace::default_extensions_dir().and_then(|d| d.parent().map(|p| p.join("data").join("webviews").join(format!("{:016x}.json", h.finish()))))
    }

    /// Writes the open webview panels (view type, title, last `setState`) when they change.
    fn webview_persist(&mut self) {
        let mut list: Vec<(u64, Value)> = self
            .wv
            .panels
            .iter()
            .map(|(h, (vt, title))| (*h, json!({ "viewType": vt, "title": title, "state": self.wv.host.borrow().state(*h).unwrap_or(Value::Null) })))
            .collect();
        list.sort_by_key(|(h, _)| *h);
        let text = serde_json::to_string_pretty(&list.into_iter().map(|(_, v)| v).collect::<Vec<_>>()).unwrap_or_default();
        if self.wv.saved_panels.as_deref() == Some(text.as_str()) {
            return;
        }
        if let Some(f) = self.webview_panels_file() {
            let _ = fs::create_dir_all(f.parent().unwrap_or(&self.workspace_root));
            let _ = fs::write(&f, &text);
        }
        self.wv.saved_panels = Some(text);
    }

    /// After the extension host starts: asks the serializers to restore the panels of the last session.
    pub fn webview_restore(&mut self) {
        let Some(f) = self.webview_panels_file() else { return };
        let Ok(text) = fs::read_to_string(&f) else { return };
        self.wv.saved_panels = Some(text.clone());
        let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&text) else { return };
        for p in list {
            let Some(vt) = p["viewType"].as_str().map(str::to_string) else { continue };
            self.xh_activate(&format!("onWebviewPanel:{vt}"));
            if let Some(h) = &self.xh.host {
                let id = h.request("deserializeWebviewPanel", json!({ "viewType": vt, "title": p["title"], "state": p["state"] }));
                self.wv.restoring.insert(id);
            }
        }
    }
}

/// Opens an http(s) / mailto link in the system browser.
pub fn open_external(url: &str) {
    if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:")) {
        return;
    }
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}
