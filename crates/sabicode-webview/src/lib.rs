//! Extension webviews (`vscode.WebviewPanel` / `WebviewView`) as native child webviews (WebView2 on
//! Windows, WKWebView, WebKitGTK) through `wry`. Ported in behavior from
//! `reference/vscode/src/vs/workbench/contrib/webview/browser/` (`webviewElement.ts`, `pre/index.html`,
//! `resourceLoading.ts`, `themeing.ts`):
//! - each webview document is served from `<origin>/<handle>/index.html` by a custom protocol, so the
//!   extension's HTML, its CSP (`webview.cspSource` = the origin) and relative URLs work unchanged;
//! - `asWebviewUri(file)` maps to `<origin>/<handle>/res/<path>`; only files under the webview's
//!   `localResourceRoots` are served (`resourceLoading.ts`);
//! - a small preload provides `acquireVsCodeApi()` (`postMessage`, `getState`, `setState`), delivers
//!   `postMessage` from the extension as `message` events, applies the theme's `--vscode-*` CSS
//!   variables and `vscode-dark` / `vscode-light` body classes, opens links externally and forwards
//!   shortcut keys to the workbench.
//!
//! Creating a WebView2 pumps the Win32 message loop, so the workbench creates webviews outside of
//! GPUI updates: [`WebviewHost::take_pending`] + [`build`] + [`WebviewHost::attach`].

// Linux builds keep the webview plumbing but cannot create webviews yet (see `build`).
#![cfg_attr(target_os = "linux", allow(dead_code, unused_imports))]

use serde_json::{Value, json};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::http::{Request, Response, StatusCode, header::CONTENT_TYPE};
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::{Rect, WebView, WebViewBuilder};

pub use wry::raw_window_handle;

const SCHEME: &str = "sabicode-webview";

/// Origin of webview documents and resources (`webview.cspSource`).
pub fn origin() -> &'static str {
    if cfg!(windows) { "http://sabicode-webview.localhost" } else { "sabicode-webview://localhost" }
}

/// Options of a webview (`vscode.WebviewOptions`): resolved in the workbench.
#[derive(Debug, Clone, Default)]
pub struct WebviewOptions {
    pub enable_scripts: bool,
    pub local_resource_roots: Vec<PathBuf>,
    /// A webview view (sidebar background) rather than a panel (editor background).
    pub is_view: bool,
}

/// Something the page did.
#[derive(Debug, Clone, PartialEq)]
pub enum WebviewEvent {
    /// `vscode.postMessage(message)` from the page (`onDidReceiveMessage`).
    Message { handle: u64, message: Value },
    /// A link was clicked (opened externally by the workbench).
    OpenLink { handle: u64, url: String },
    /// A key with modifiers (or a function key) pressed while the page had focus: a workbench shortcut.
    Key { handle: u64, key: String, ctrl: bool, shift: bool, alt: bool, meta: bool },
    /// The page got focus (`onDidChangeViewState`).
    Focus { handle: u64 },
}

/// State the protocol handler and IPC callbacks share with the host (all on the UI thread).
#[derive(Default)]
struct Shared {
    html: HashMap<u64, String>,
    roots: HashMap<u64, Vec<PathBuf>>,
    events: VecDeque<WebviewEvent>,
    ready: HashMap<u64, bool>,
    state: HashMap<u64, Value>,
}

struct Entry {
    webview: Option<WebView>,
    options: WebviewOptions,
    /// Messages posted before the page was ready (VS Code queues them the same way).
    queue: Vec<Value>,
    bounds: Option<[f32; 4]>,
    visible: bool,
    placed_frame: u64,
    html_version: u64,
}

/// Everything needed to create one webview (see the module docs for why this is separate).
pub struct PendingWebview {
    handle: u64,
    shared: Rc<RefCell<Shared>>,
    preload: String,
}

/// A raw parent window handle (the GPUI window).
#[derive(Clone, Copy)]
pub struct ParentWindow(pub RawWindowHandle);

impl HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the workbench window outlives every webview (they are dropped with the workbench).
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

#[derive(Default)]
pub struct WebviewHost {
    shared: Rc<RefCell<Shared>>,
    entries: HashMap<u64, Entry>,
    pending: Vec<u64>,
    /// `--vscode-*` variables and the theme kind (`vscode-dark` / `vscode-light`).
    theme: (Vec<(String, String)>, String),
    frame: u64,
    rendered: bool,
}

impl WebviewHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, handle: u64) -> bool {
        self.entries.contains_key(&handle)
    }

    /// Theme colors as CSS variables (`themeing.ts`: `--vscode-editor-background`, ...).
    pub fn set_theme(&mut self, colors: Vec<(String, String)>, dark: bool) {
        let vars: Vec<(String, String)> = colors.into_iter().map(|(k, v)| (format!("--vscode-{}", k.replace('.', "-")), v)).collect();
        self.theme = (vars, if dark { "vscode-dark".into() } else { "vscode-light".into() });
        let script = format!("window.__sabicodeTheme && window.__sabicodeTheme({});", self.theme_json());
        for e in self.entries.values() {
            if let Some(w) = &e.webview {
                let _ = w.evaluate_script(&script);
            }
        }
    }

    fn theme_json(&self) -> Value {
        let vars: serde_json::Map<String, Value> = self.theme.0.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect();
        json!({ "vars": vars, "kind": self.theme.1 })
    }

    /// Registers a webview; it is created by the next [`take_pending`](Self::take_pending) / [`build`].
    pub fn open(&mut self, handle: u64, options: WebviewOptions) {
        self.shared.borrow_mut().roots.insert(handle, options.local_resource_roots.clone());
        self.entries.insert(handle, Entry { webview: None, options, queue: Vec::new(), bounds: None, visible: false, placed_frame: 0, html_version: 0 });
        self.pending.push(handle);
    }

    pub fn set_options(&mut self, handle: u64, options: WebviewOptions) {
        self.shared.borrow_mut().roots.insert(handle, options.local_resource_roots.clone());
        if let Some(e) = self.entries.get_mut(&handle) {
            e.options = WebviewOptions { is_view: e.options.is_view, ..options };
        }
    }

    /// `webview.html = …`: reloads the page (like VS Code, which rebuilds the iframe document).
    pub fn set_html(&mut self, handle: u64, html: &str) {
        self.shared.borrow_mut().html.insert(handle, html.to_string());
        self.shared.borrow_mut().ready.insert(handle, false);
        if let Some(e) = self.entries.get_mut(&handle) {
            e.html_version += 1;
            if let Some(w) = &e.webview {
                let _ = w.load_url(&format!("{}/{handle}/index.html?v={}", origin(), e.html_version));
            }
        }
    }

    /// `webview.postMessage(message)`; queued until the page is ready.
    pub fn post_message(&mut self, handle: u64, message: Value) -> bool {
        let ready = self.shared.borrow().ready.get(&handle).copied().unwrap_or(false);
        let Some(e) = self.entries.get_mut(&handle) else { return false };
        match (&e.webview, ready) {
            (Some(w), true) => w.evaluate_script(&format!("window.__sabicodeReceive({message});")).is_ok(),
            _ => {
                e.queue.push(message);
                true
            }
        }
    }

    /// The page's last `setState` value (persisted for `WebviewPanelSerializer`).
    pub fn state(&self, handle: u64) -> Option<Value> {
        self.shared.borrow().state.get(&handle).cloned()
    }

    /// Initial `getState()` value of a webview that is not created yet (restored panels).
    pub fn set_state(&mut self, handle: u64, state: Value) {
        self.shared.borrow_mut().state.insert(handle, state);
    }

    pub fn dispose(&mut self, handle: u64) {
        self.entries.remove(&handle);
        self.pending.retain(|h| *h != handle);
        let mut s = self.shared.borrow_mut();
        s.html.remove(&handle);
        s.roots.remove(&handle);
        s.ready.remove(&handle);
        s.state.remove(&handle);
    }

    /// Webviews to create now, outside of any GPUI update.
    pub fn take_pending(&mut self) -> Vec<PendingWebview> {
        let theme = self.theme_json();
        std::mem::take(&mut self.pending)
            .into_iter()
            .filter(|h| self.entries.contains_key(h))
            .map(|handle| {
                let state = self.shared.borrow().state.get(&handle).cloned().unwrap_or(Value::Null);
                // The API is always defined: options (`enableScripts`) often arrive right after creation.
                let scripts = true;
                let background = if self.entries[&handle].options.is_view { "--vscode-sideBar-background" } else { "--vscode-editor-background" };
                PendingWebview { handle, shared: self.shared.clone(), preload: preload(handle, &theme, &state, scripts, background) }
            })
            .collect()
    }

    /// Stores a webview created by [`build`] and shows the page.
    pub fn attach(&mut self, handle: u64, webview: WebView) {
        let Some(e) = self.entries.get_mut(&handle) else { return };
        let _ = webview.set_visible(false);
        e.html_version += 1;
        let _ = webview.load_url(&format!("{}/{handle}/index.html?v={}", origin(), e.html_version));
        e.webview = Some(webview);
        e.visible = false;
        if let Some(b) = e.bounds.take() {
            Self::apply(e, Some(b));
        }
    }

    /// Start of a workbench frame: webviews not placed during it are hidden by [`end_frame`](Self::end_frame).
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.rendered = true;
    }

    /// Shows `handle` at window-logical `[x, y, width, height]` (called while painting).
    pub fn place(&mut self, handle: u64, bounds: [f32; 4]) {
        let frame = self.frame;
        if let Some(e) = self.entries.get_mut(&handle) {
            e.placed_frame = frame;
            Self::apply(e, Some(bounds));
        }
    }

    /// After a rendered frame: hides webviews that were not placed in it (tab switched, view collapsed).
    pub fn end_frame(&mut self) {
        if !std::mem::take(&mut self.rendered) {
            return;
        }
        let frame = self.frame;
        for e in self.entries.values_mut() {
            if e.placed_frame != frame && e.visible {
                Self::apply(e, None);
            }
        }
    }

    fn apply(e: &mut Entry, bounds: Option<[f32; 4]>) {
        let Some(w) = &e.webview else {
            e.bounds = bounds;
            return;
        };
        match bounds {
            Some(b) => {
                if e.bounds != Some(b) {
                    let _ = w.set_bounds(Rect { position: LogicalPosition::new(b[0], b[1]).into(), size: LogicalSize::new(b[2].max(1.0), b[3].max(1.0)).into() });
                    e.bounds = Some(b);
                }
                if !e.visible {
                    let _ = w.set_visible(true);
                    e.visible = true;
                }
            }
            None => {
                let _ = w.set_visible(false);
                e.visible = false;
            }
        }
    }

    /// Delivers queued messages to pages that became ready and returns what the pages did.
    pub fn drain_events(&mut self) -> Vec<WebviewEvent> {
        let ready: Vec<u64> = self.shared.borrow().ready.iter().filter(|(_, r)| **r).map(|(h, _)| *h).collect();
        for h in ready {
            if let Some(e) = self.entries.get_mut(&h)
                && let Some(w) = &e.webview
            {
                for m in e.queue.drain(..) {
                    let _ = w.evaluate_script(&format!("window.__sabicodeReceive({m});"));
                }
            }
        }
        self.shared.borrow_mut().events.drain(..).collect()
    }

    /// Moves keyboard focus back to the workbench window.
    pub fn focus_parent(&self, handle: u64) {
        if let Some(Some(w)) = self.entries.get(&handle).map(|e| &e.webview) {
            let _ = w.focus_parent();
        }
    }

    pub fn focus(&self, handle: u64) {
        if let Some(Some(w)) = self.entries.get(&handle).map(|e| &e.webview) {
            let _ = w.focus();
        }
    }
}

/// Creates the webview of `p` as a child of `parent`. Pumps the platform message loop on Windows.
///
/// Linux: wry's child webviews are WebKitGTK widgets that need GTK initialized and pumped on the UI
/// thread (and an X11 parent); GPUI runs neither, and wry panics without them. Until that is wired up,
/// webviews report an error there instead of taking the editor down.
#[cfg(target_os = "linux")]
pub fn build(_p: PendingWebview, _parent: &ParentWindow) -> Result<(u64, WebView), String> {
    Err("extension webviews are not available on Linux yet".into())
}

/// Creates the webview of `p` as a child of `parent`. Pumps the platform message loop on Windows.
#[cfg(not(target_os = "linux"))]
pub fn build(p: PendingWebview, parent: &ParentWindow) -> Result<(u64, WebView), String> {
    let handle = p.handle;
    let shared = p.shared.clone();
    let ipc_shared = p.shared.clone();
    let builder = WebViewBuilder::new()
        .with_visible(false)
        // Keyboard focus stays in the workbench until the user clicks into the page.
        .with_focused(false)
        .with_devtools(cfg!(debug_assertions))
        .with_initialization_script(p.preload)
        .with_custom_protocol(SCHEME.to_string(), move |_id, req| serve(&shared, handle, &req))
        .with_ipc_handler(move |req: Request<String>| on_ipc(&ipc_shared, handle, req.body()))
        .with_bounds(Rect { position: LogicalPosition::new(0.0, 0.0).into(), size: LogicalSize::new(1.0, 1.0).into() });
    builder.build_as_child(parent).map(|w| (handle, w)).map_err(|e| e.to_string())
}

fn respond(status: StatusCode, mime: &str, body: Vec<u8>) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, mime)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-cache")
        .body(Cow::Owned(body))
        .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
}

fn not_found() -> Response<Cow<'static, [u8]>> {
    respond(StatusCode::NOT_FOUND, "text/plain", b"Not Found".to_vec())
}

/// Percent-decodes a URL path.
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
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(b as char);
            }
            _ => {
                use std::fmt::Write;
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// Maps a local file path to its `<origin>/<handle>/res/<path>` webview resource URI,
/// matching [`resource_path`].
pub fn as_webview_uri(handle: u64, path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let stripped = raw.strip_prefix("//?/").unwrap_or(&raw);
    let encoded = percent_encode_path(stripped.trim_start_matches('/'));
    format!("{}/{handle}/res/{encoded}", origin())
}

/// File path of a resource URL path `/<handle>/res/<path>` (`/c:/x/y.js` or `/home/x/y.js`).
pub fn resource_path(url_path: &str) -> Option<(u64, PathBuf)> {
    let rest = url_path.trim_start_matches('/');
    let (h, rest) = rest.split_once('/')?;
    let handle = h.parse().ok()?;
    let p = percent_decode(rest.strip_prefix("res/")?);
    let p = if cfg!(windows) {
        // `/c:/Users/...` -> `c:\Users\...`
        p.trim_start_matches('/').replace('/', "\\")
    } else {
        format!("/{}", p.trim_start_matches('/'))
    };
    Some((handle, PathBuf::from(p)))
}

/// `localResourceRoots` check: the canonical file must be inside a canonical root.
pub fn is_allowed(path: &Path, roots: &[PathBuf]) -> bool {
    let Ok(file) = path.canonicalize() else { return false };
    roots.iter().filter_map(|r| r.canonicalize().ok()).any(|r| file.starts_with(r))
}

fn mime_for(path: &Path) -> &'static str {
    match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html",
        Some("js" | "mjs" | "cjs") => "text/javascript",
        Some("css") => "text/css",
        Some("json" | "map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg" | "jpe") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("tif" | "tiff") => "image/tiff",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("ogv") => "video/ogg",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("flv") => "video/x-flv",
        Some("wmv") => "video/x-ms-wmv",
        Some("m2ts") => "video/mp2t",
        Some("3gp") => "video/3gpp",
        Some("mpg" | "mpeg") => "video/mpeg",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg" | "oga") => "audio/ogg",
        Some("opus") => "audio/opus",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("weba") => "audio/webm",
        Some("wma") => "audio/x-ms-wma",
        Some("aiff" | "aif") => "audio/aiff",
        _ => "application/octet-stream",
    }
}

/// Maximum bytes served in a single open-ended HTTP `Range` chunk (4 MB), keeping seeking instant
/// without pulling multi-gigabyte videos into memory.
const MAX_RANGE_CHUNK: u64 = 4 * 1024 * 1024;

/// Parses a single HTTP `Range: bytes=start-end` header against a file of `total` bytes.
/// Returns `Some(Ok((start, end_inclusive)))`, `Some(Err(()))` when unsatisfiable (416),
/// or `None` when the header is missing or malformed.
pub fn parse_byte_range(header: &str, total: u64) -> Option<Result<(u64, u64), ()>> {
    let spec = header.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if total == 0 {
        return Some(Err(()));
    }
    if start_s.is_empty() {
        // Suffix range: `bytes=-N` (last N bytes)
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total.saturating_sub(suffix.min(MAX_RANGE_CHUNK));
        return Some(Ok((start, total - 1)));
    }
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total {
        return Some(Err(()));
    }
    let end = if end_s.trim().is_empty() {
        (start + MAX_RANGE_CHUNK - 1).min(total - 1)
    } else {
        let parsed: u64 = end_s.trim().parse().ok()?;
        if parsed < start {
            return Some(Err(()));
        }
        parsed.min(total - 1).min(start + MAX_RANGE_CHUNK - 1)
    };
    Some(Ok((start, end)))
}

fn serve_file_response(file: &Path, range_header: Option<&str>) -> Response<Cow<'static, [u8]>> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(file) else { return not_found() };
    let Ok(meta) = f.metadata() else { return not_found() };
    let total = meta.len();
    let mime = mime_for(file);

    if let Some(rh) = range_header
        && let Some(parsed) = parse_byte_range(rh, total)
    {
        return match parsed {
            Ok((start, end)) => {
                let len = (end - start + 1) as usize;
                let mut buf = vec![0u8; len];
                if f.seek(SeekFrom::Start(start)).is_err() {
                    return not_found();
                }
                let mut filled = 0usize;
                while filled < len {
                    match f.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(_) => return not_found(),
                    }
                }
                buf.truncate(filled);
                let actual_end = start + filled.saturating_sub(1) as u64;
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(CONTENT_TYPE, mime)
                    .header("Accept-Ranges", "bytes")
                    .header("Content-Range", format!("bytes {start}-{actual_end}/{total}"))
                    .header("Content-Length", buf.len().to_string())
                    .header("Access-Control-Allow-Origin", "*")
                    .header("Cache-Control", "no-cache")
                    .body(Cow::Owned(buf))
                    .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
            }
            Err(()) => Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header("Content-Range", format!("bytes */{total}"))
                .header("Access-Control-Allow-Origin", "*")
                .body(Cow::Owned(Vec::new()))
                .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new()))),
        };
    }

    let mut bytes = Vec::with_capacity((total as usize).min(MAX_RANGE_CHUNK as usize));
    if f.read_to_end(&mut bytes).is_err() {
        return not_found();
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(CONTENT_TYPE, mime)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", bytes.len().to_string())
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-cache")
        .body(Cow::Owned(bytes))
        .unwrap_or_else(|_| Response::new(Cow::Owned(Vec::new())))
}

fn serve(shared: &Rc<RefCell<Shared>>, own: u64, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path();
    if path == format!("/{own}/index.html") {
        let html = shared.borrow().html.get(&own).cloned().unwrap_or_default();
        return respond(StatusCode::OK, "text/html; charset=utf-8", html.into_bytes());
    }
    let Some((handle, file)) = resource_path(path) else { return not_found() };
    if handle != own {
        return not_found();
    }
    let roots = shared.borrow().roots.get(&own).cloned().unwrap_or_default();
    if !is_allowed(&file, &roots) {
        return respond(StatusCode::FORBIDDEN, "text/plain", b"Access denied (not under localResourceRoots)".to_vec());
    }
    let range = req.headers().get("range").and_then(|v| v.to_str().ok());
    serve_file_response(&file, range)
}

fn on_ipc(shared: &Rc<RefCell<Shared>>, handle: u64, body: &str) {
    let Ok(v) = serde_json::from_str::<Value>(body) else { return };
    sabicode_core::wake::wake();
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    let mut s = shared.borrow_mut();
    match v.get("type").and_then(Value::as_str) {
        Some("ready") => {
            s.ready.insert(handle, true);
        }
        Some("message") => s.events.push_back(WebviewEvent::Message { handle, message: data }),
        Some("setState") => {
            s.state.insert(handle, data);
        }
        Some("link") => {
            if let Some(url) = data.as_str() {
                s.events.push_back(WebviewEvent::OpenLink { handle, url: url.to_string() });
            }
        }
        Some("focus") => s.events.push_back(WebviewEvent::Focus { handle }),
        Some("key") => {
            let b = |k: &str| data.get(k).and_then(Value::as_bool).unwrap_or(false);
            s.events.push_back(WebviewEvent::Key {
                handle,
                key: data.get("key").and_then(Value::as_str).unwrap_or("").to_string(),
                ctrl: b("ctrl"),
                shift: b("shift"),
                alt: b("alt"),
                meta: b("meta"),
            });
        }
        _ => {}
    }
}

/// The page-side bridge (our equivalent of VS Code's webview `pre/index.html` host script).
fn preload(handle: u64, theme: &Value, state: &Value, scripts: bool, background: &str) -> String {
    format!(
        r#"(() => {{
  if (window.__sabicodeReceive || location.pathname.indexOf('/{handle}/') !== 0) return;
  const post = (type, data) => window.ipc.postMessage(JSON.stringify({{ type, data }}));
  let state = {state};
  let acquired = false;
  {api}
  window.__sabicodeReceive = data => window.dispatchEvent(new MessageEvent('message', {{ data }}));
  const theme = {theme};
  window.__sabicodeTheme = t => {{
    const root = document.documentElement;
    if (!root) return;
    for (const [k, v] of Object.entries(t.vars)) root.style.setProperty(k, v);
    root.style.setProperty('--vscode-font-family', '"Segoe WPC", "Segoe UI", sans-serif');
    root.style.setProperty('--vscode-font-size', '13px');
    root.style.setProperty('--vscode-font-weight', 'normal');
    root.style.setProperty('--vscode-editor-font-family', 'Consolas, "Courier New", monospace');
    root.style.setProperty('--vscode-editor-font-size', '14px');
    if (document.body) {{
      document.body.classList.remove('vscode-dark', 'vscode-light');
      document.body.classList.add(t.kind);
      document.body.dataset.vscodeThemeKind = t.kind;
    }}
  }};
  // Default styles of VS Code webviews (`pre/index.html`), before the extension's own CSS.
  // A constructable sheet (not blocked by the page's CSP `style-src`) with zero specificity (`:where`),
  // so the extension's own CSS still wins.
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(`:where(html) {{ background-color: var({background}); scrollbar-color: var(--vscode-scrollbarSlider-background) transparent; }}
:where(body) {{ background-color: transparent; color: var(--vscode-foreground); font-family: var(--vscode-font-family);
  font-weight: var(--vscode-font-weight); font-size: var(--vscode-font-size); margin: 0; padding: 0 20px; }}
:where(a, a code) {{ color: var(--vscode-textLink-foreground); }}
:where(a:hover) {{ color: var(--vscode-textLink-activeForeground); }}
:where(code) {{ font-family: var(--vscode-editor-font-family); color: var(--vscode-textPreformat-foreground); }}
:where(button) {{ font-family: inherit; }}`);
  const init = () => {{
    window.__sabicodeTheme(theme);
    if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
  }};
  if (document.documentElement) init();
  document.addEventListener('DOMContentLoaded', () => {{ init(); post('ready'); }});
  window.addEventListener('focus', () => post('focus'));
  // Links open in the system browser; in-page anchors scroll.
  document.addEventListener('click', e => {{
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a) return;
    const href = a.getAttribute('href');
    if (href.startsWith('#')) return;
    e.preventDefault();
    if (/^(https?|mailto|command):/i.test(a.href)) post('link', a.href);
  }}, true);
  // Workbench shortcuts keep working while the page has focus.
  window.addEventListener('keydown', e => {{
    const fn = /^F([1-9]|1[0-2])$/.test(e.key);
    if (!(e.ctrlKey || e.altKey || e.metaKey || fn)) return;
    if ((e.ctrlKey || e.metaKey) && !e.altKey && ['c', 'v', 'x', 'a', 'z', 'y'].includes(e.key.toLowerCase())) return;
    post('key', {{ key: e.key, ctrl: e.ctrlKey, shift: e.shiftKey, alt: e.altKey, meta: e.metaKey }});
    e.preventDefault();
  }}, true);
}})();"#,
        handle = handle,
        background = background,
        state = state,
        theme = theme,
        api = if scripts {
            r#"window.acquireVsCodeApi = () => {
    if (acquired) throw new Error('An instance of the VS Code API has already been acquired');
    acquired = true;
    return Object.freeze({
      postMessage: message => post('message', message),
      setState: s => { state = s; post('setState', s); return s; },
      getState: () => state,
    });
  };"#
        } else {
            ""
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resource_path_and_roots() {
        let (h, p) = resource_path("/12/res/c%3A/Users/me/ext/media/main.js").unwrap();
        assert_eq!(h, 12);
        if cfg!(windows) {
            assert_eq!(p, PathBuf::from(r"c:\Users\me\ext\media\main.js"));
        }
        assert!(resource_path("/12/index.html").is_none());

        let dir = std::env::temp_dir().join(format!("sabicode-webview-test-{}", std::process::id()));
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(media.join("a.css"), "body{}").unwrap();
        std::fs::write(dir.join("secret.txt"), "x").unwrap();
        assert!(is_allowed(&media.join("a.css"), &[media.clone()]));
        assert!(!is_allowed(&dir.join("secret.txt"), &[media.clone()]));
        // `..` cannot escape the root.
        assert!(!is_allowed(&media.join("..").join("secret.txt"), &[media.clone()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_ipc_events_and_ready() {
        let shared = Rc::new(RefCell::new(Shared::default()));
        on_ipc(&shared, 3, r#"{"type":"message","data":{"command":"hello"}}"#);
        on_ipc(&shared, 3, r#"{"type":"ready"}"#);
        on_ipc(&shared, 3, r#"{"type":"key","data":{"key":"p","ctrl":true,"shift":true}}"#);
        let s = shared.borrow();
        assert_eq!(s.ready.get(&3), Some(&true));
        assert_eq!(s.events[0], WebviewEvent::Message { handle: 3, message: json!({ "command": "hello" }) });
        assert!(matches!(&s.events[1], WebviewEvent::Key { key, ctrl: true, shift: true, .. } if key == "p"));
    }

    #[test]
    fn test_preload_mentions_handle_and_api() {
        let p = preload(7, &json!({ "vars": {}, "kind": "vscode-dark" }), &Value::Null, true, "--x");
        assert!(p.contains("'/7/'"));
        assert!(p.contains("acquireVsCodeApi"));
        assert!(!preload(7, &json!({ "vars": {}, "kind": "vscode-dark" }), &Value::Null, false, "--x").contains("acquireVsCodeApi"));
    }

    #[test]
    fn test_http_range_streaming_206_and_416() {
        assert_eq!(parse_byte_range("bytes=0-9", 100), Some(Ok((0, 9))));
        assert_eq!(parse_byte_range("bytes=10-", 100), Some(Ok((10, 99))));
        assert_eq!(parse_byte_range("bytes=-15", 100), Some(Ok((85, 99))));
        assert_eq!(parse_byte_range("bytes=100-110", 100), Some(Err(())));

        let dir = std::env::temp_dir().join(format!("sabicode-wv-range-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("clip.mp4");
        std::fs::write(&f, b"0123456789abcdefghij").unwrap();

        let resp = serve_file_response(&f, Some("bytes=5-9"));
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(resp.body().as_ref(), b"56789");
        assert_eq!(resp.headers().get("Content-Range").unwrap(), "bytes 5-9/20");
        assert_eq!(resp.headers().get(CONTENT_TYPE).unwrap(), "video/mp4");

        let bad = serve_file_response(&f, Some("bytes=50-60"));
        assert_eq!(bad.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_as_webview_uri_roundtrip() {
        let p = if cfg!(windows) {
            PathBuf::from(r"C:\Users\demo\my video #1.mp4")
        } else {
            PathBuf::from("/tmp/demo/my video #1.mp4")
        };
        let uri = as_webview_uri(42, &p);
        let path_part = uri.strip_prefix(origin()).expect("starts with origin");
        let (handle, decoded) = resource_path(path_part).expect("roundtrip resource_path");
        assert_eq!(handle, 42);
        assert_eq!(decoded, p);
    }
}
