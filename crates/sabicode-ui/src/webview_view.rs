//! Extension webviews in the workbench (`MainThreadWebviews`, `MainThreadWebviewPanels`,
//! `MainThreadWebviewsViews` in `reference/vscode/src/vs/workbench/api/browser/`): webview panels are
//! editor tabs, webview views (`contributes.views` with `"type": "webview"`) render in their sidebar
//! section. The pages run in native child webviews (`sabicode-webview`), placed over the area GPUI laid
//! out for them each frame and hidden when that area is not painted (another tab, a collapsed view,
//! an overlay such as Quick Open).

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
}

fn options_of(p: &Value) -> WebviewOptions {
    WebviewOptions {
        enable_scripts: p["enableScripts"].as_bool().unwrap_or(false),
        local_resource_roots: p["localResourceRoots"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect(),
        is_view: false,
    }
}

impl SabiWorkbench {
    /// Webview notifications from the extension host. Returns true if handled.
    pub fn webview_notify(&mut self, method: &str, p: &Value) -> bool {
        let handle = p["handle"].as_u64().unwrap_or(0);
        match method {
            "registerWebviewView" => {}
            "webviewCreate" => {
                let options = WebviewOptions { is_view: p["kind"] == "view", ..options_of(&p["options"]) };
                self.wv.host.borrow_mut().open(handle, options);
                if p["kind"] == "view" {
                    if let Some(view) = p["viewId"].as_str() {
                        self.wv.views.insert(view.to_string(), handle);
                    }
                } else {
                    let title = p["title"].as_str().unwrap_or("Webview").to_string();
                    let mut tab = EditorTab::new_untitled(title, "", self.syntax_registry.detect_language(Path::new("webview.txt")));
                    tab.webview = Some(handle);
                    let preserve = p["preserveFocus"].as_bool().unwrap_or(false);
                    // `ViewColumn.Beside` (-2) / a column > 1 opens in the side group.
                    let beside = p["viewColumn"].as_i64().is_some_and(|c| c == -2 || c > 1);
                    if beside {
                        self.split_editor_active = true;
                        self.split_tabs.push(tab);
                        self.active_split_tab_idx = self.split_tabs.len() - 1;
                        if !preserve {
                            self.focused_group = 1;
                        }
                    } else {
                        self.tabs.push(tab);
                        self.active_tab_idx = self.tabs.len() - 1;
                        if !preserve {
                            self.focused_group = 0;
                        }
                    }
                    self.ext.details_active = false;
                }
            }
            "webviewSetHtml" => self.wv.host.borrow_mut().set_html(handle, p["html"].as_str().unwrap_or("")),
            "webviewSetOptions" => self.wv.host.borrow_mut().set_options(handle, options_of(&p["options"])),
            "webviewPostMessage" => {
                self.wv.host.borrow_mut().post_message(handle, p["message"].clone());
            }
            "webviewSetTitle" => {
                if let Some(t) = self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).find(|t| t.webview == Some(handle)) {
                    t.title = p["title"].as_str().unwrap_or("").to_string();
                }
            }
            "webviewReveal" => {
                if let Some(i) = self.tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.active_tab_idx = i;
                    self.focused_group = 0;
                    self.ext.details_active = false;
                } else if let Some(i) = self.split_tabs.iter().position(|t| t.webview == Some(handle)) {
                    self.active_split_tab_idx = i;
                    self.focused_group = 1;
                } else if let Some(view) = self.wv.views.iter().find(|(_, h)| **h == handle).map(|(v, _)| v.clone()) {
                    self.webview_reveal_view(&view);
                }
            }
            "webviewDispose" => {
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
        self.wv.host.borrow_mut().dispose(handle);
        if let Some(h) = &self.xh.host {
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
        for e in events {
            match e {
                WebviewEvent::Message { handle, message } => {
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
            Some(h) if !self.quick_input_open => self.webview_slot(h),
            Some(_) => div().into_any_element(),
            None => {
                self.webview_resolve_view(view);
                div().px(px(20.0)).py(px(4.0)).text_size(px(12.0)).text_color(rgb(0x9D9D9D)).child("Loading…").into_any_element()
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
