//! Integrated Media Preview (Images, Git Image Diff, Video & Audio Player), Binary File Guard,
//! and Large File Mode banner, ported from `reference/vscode/src/vs/workbench/contrib/mediaPreview/`.
//!
//! - **Images**: rendered 100% natively in Rust + GPUI (`gpui::img` supports PNG, JPEG, WebP,
//!   animated GIF/WebP, BMP, ICO, TIFF, SVG, TGA, QOI, PNM, EXR, HDR, DDS, Farbfeld, AVIF) with
//!   smooth wheel zoom, click-drag pan, transparency checkerboard, status bar metadata + zoom picker,
//!   Copy Image (`ClipboardItem::new_image`), `Reopen as Text` (for SVG), and side-by-side Git Image Diff.
//! - **Video & Audio**: streamed over `sabicode-webview`'s HTTP `206 Partial Content` Range protocol
//!   (no whole-file RAM spike, instant scrubbing) with codec inspection and automatic background
//!   `ffmpeg` fallback when `ffmpeg` is available on `PATH` (enabling MKV, AVI, FLV, WMV, TS, HEVC, etc.).
//! - **Binary & Large Files**: protects the text editor from loading binary garbage or choking on
//!   >20 MB files.

use std::path::{Path, PathBuf};

use gpui::{
    Bounds, ClipboardItem, Context, Image as GpuiImage, ImageFormat as GpuiImageFormat, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, ScrollDelta, ScrollWheelEvent, SharedString, canvas, div,
    fill, point, prelude::*, px, rgba, size,
};
use sabicode_editor::{EditorTab, ImageDiffState, SpecialTab};
use sabicode_fs::{format_byte_size, is_image_path, read_image_meta, transcode_for_playback};
use sabicode_git::{git_show_head_bytes, git_show_index_bytes};
use sabicode_webview::WebviewOptions;
use serde_json::Value;

use crate::palette::{tca, tk};
use crate::status_pickers::{PickerItem, PickerKind};
use crate::{InputFocus, SabiWorkbench, codicon, codicons};

/// An active pan drag inside an Image Viewer tab.
#[derive(Clone, Copy, Debug)]
pub struct ImagePanDrag {
    pub tab_id: u64,
    pub start_x: f32,
    pub start_y: f32,
    pub orig_pan_x: f32,
    pub orig_pan_y: f32,
}

/// Opens a local file with the operating system's default application.
pub fn open_path_externally(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

fn media_cache_dir() -> PathBuf {
    std::env::temp_dir().join("sabicode-media-cache")
}

fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn gpui_image_format_for(path: &Path) -> Option<GpuiImageFormat> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some(GpuiImageFormat::Png),
        Some("jpg" | "jpeg" | "jpe") => Some(GpuiImageFormat::Jpeg),
        Some("webp") => Some(GpuiImageFormat::Webp),
        Some("gif") => Some(GpuiImageFormat::Gif),
        Some("svg") => Some(GpuiImageFormat::Svg),
        Some("bmp") => Some(GpuiImageFormat::Bmp),
        Some("tif" | "tiff") => Some(GpuiImageFormat::Tiff),
        _ => None,
    }
}

/// Builds the HTML5 `<video>` / `<audio>` player document served inside `sabicode-webview`.
#[allow(clippy::too_many_arguments)]
fn build_media_player_html(
    title: &str,
    src_uri: &str,
    is_video: bool,
    auto_play: bool,
    loop_playback: bool,
    transcoding: bool,
    meta_summary: &str,
    error_msg: Option<&str>,
) -> String {
    let title_esc = escape_html_attr(title);
    let uri_esc = escape_html_attr(src_uri);
    let meta_esc = escape_html_attr(meta_summary);
    let autoplay_attr = if auto_play { " autoplay muted" } else { "" };
    let loop_attr = if loop_playback { " loop" } else { "" };
    let loop_active = if loop_playback { " active" } else { "" };
    let body_content = if let Some(err) = error_msg {
        let err_esc = escape_html_attr(err);
        format!(
            r#"<div class="card">
  <div class="card-title">Unable to play media natively</div>
  <div class="card-sub">{err_esc}</div>
  <button class="btn primary" onclick="vscode.postMessage({{type:'openExternally'}})">Open Externally</button>
</div>"#
        )
    } else if transcoding {
        r#"<div class="card">
  <div class="card-title">Preparing media stream with ffmpeg…</div>
  <div class="card-sub">Converting container/codec to a streamable format in the background.</div>
  <button class="btn" onclick="vscode.postMessage({type:'openExternally'})">Open Externally</button>
</div>"#
            .to_string()
    } else if is_video {
        format!(
            r#"<video id="media" controls playsinline preload="metadata"{autoplay_attr}{loop_attr} src="{uri_esc}"></video>"#
        )
    } else {
        format!(
            r#"<div class="audio-card">
  <div class="audio-title">{title_esc}</div>
  <div class="audio-meta">{meta_esc}</div>
  <audio id="media" controls preload="metadata"{autoplay_attr}{loop_attr} src="{uri_esc}"></audio>
</div>"#
        )
    };

    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  * {{ box-sizing: border-box; }}
  html, body {{
    margin: 0; padding: 0; width: 100%; height: 100%;
    background: var(--vscode-editor-background, #1B1815);
    color: var(--vscode-editor-foreground, #EDE6DA);
    font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    display: flex; flex-direction: column; overflow: hidden;
  }}
  .toolbar {{
    height: 34px; flex-shrink: 0;
    display: flex; align-items: center; justify-content: space-between;
    padding: 0 12px; gap: 10px;
    border-bottom: 1px solid var(--vscode-panel-border, #3A332B);
    background: var(--vscode-editorGroupHeader-tabsBackground, #14120F);
    font-size: 12px;
  }}
  .meta {{ color: var(--vscode-descriptionForeground, #A39889); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }}
  .controls {{ display: flex; align-items: center; gap: 6px; flex-shrink: 0; }}
  .btn, select {{
    background: transparent;
    color: var(--vscode-editor-foreground, #EDE6DA);
    border: 1px solid var(--vscode-panel-border, #3A332B);
    border-radius: 4px; padding: 3px 8px; font-size: 11px; cursor: pointer;
  }}
  .btn:hover, select:hover {{ background: rgba(255,255,255,0.08); }}
  .btn.active {{ border-color: var(--vscode-focusBorder, #E07445); color: var(--vscode-focusBorder, #E07445); }}
  .btn.primary {{ background: var(--vscode-button-background, #E07445); color: var(--vscode-button-foreground, #1B1815); border: none; padding: 6px 14px; font-size: 12px; }}
  .stage {{
    flex: 1; min-height: 0; display: flex; align-items: center; justify-content: center;
    padding: 16px; overflow: hidden;
  }}
  video {{ max-width: 100%; max-height: 100%; outline: none; border-radius: 4px; background: #000; }}
  audio {{ width: min(560px, 90vw); outline: none; }}
  .audio-card, .card {{
    display: flex; flex-direction: column; align-items: center; gap: 12px;
    padding: 24px 32px; border-radius: 8px;
    border: 1px solid var(--vscode-panel-border, #3A332B);
    background: var(--vscode-editorWidget-background, #24201B);
    max-width: 620px; text-align: center;
  }}
  .audio-title, .card-title {{ font-size: 15px; font-weight: 600; }}
  .audio-meta, .card-sub {{ font-size: 12px; color: var(--vscode-descriptionForeground, #A39889); }}
</style>
</head>
<body>
  <div class="toolbar">
    <div class="meta" id="meta-label">{meta_esc}</div>
    <div class="controls">
      <select id="rate" title="Playback speed">
        <option value="0.5">0.5x</option>
        <option value="0.75">0.75x</option>
        <option value="1" selected>1.0x</option>
        <option value="1.25">1.25x</option>
        <option value="1.5">1.5x</option>
        <option value="2">2.0x</option>
      </select>
      <button id="loop-btn" class="btn{loop_active}" title="Toggle Loop">Loop</button>
      <button class="btn" onclick="vscode.postMessage({{type:'openExternally'}})">Open Externally</button>
    </div>
  </div>
  <div class="stage">{body_content}</div>
<script>
  const vscode = acquireVsCodeApi();
  const media = document.getElementById('media');
  const rateSel = document.getElementById('rate');
  const loopBtn = document.getElementById('loop-btn');
  const metaLabel = document.getElementById('meta-label');

  if (media) {{
    rateSel.addEventListener('change', () => {{ media.playbackRate = parseFloat(rateSel.value) || 1.0; }});
    loopBtn.addEventListener('click', () => {{
      media.loop = !media.loop;
      loopBtn.classList.toggle('active', media.loop);
    }});
    media.addEventListener('loadedmetadata', () => {{
      const dur = isFinite(media.duration) ? media.duration : null;
      const w = media.videoWidth || null;
      const h = media.videoHeight || null;
      if (w && h && metaLabel) {{
        const mins = dur ? Math.floor(dur / 60) : 0;
        const secs = dur ? Math.floor(dur % 60) : 0;
        const dStr = dur ? ` · ${{mins}}:${{String(secs).padStart(2,'0')}}` : '';
        metaLabel.textContent = `${{w}}×${{h}}${{dStr}} · {meta_esc}`;
      }}
      vscode.postMessage({{ type: 'mediaLoaded', width: w, height: h, duration: dur }});
    }});
    media.addEventListener('error', () => {{
      const code = media.error ? media.error.code : 0;
      vscode.postMessage({{ type: 'mediaError', code }});
    }});
    window.addEventListener('keydown', (e) => {{
      if (e.target && e.target.tagName === 'SELECT') return;
      if (e.code === 'Space') {{ e.preventDefault(); if (media.paused) media.play(); else media.pause(); }}
      else if (e.code === 'ArrowRight') {{ e.preventDefault(); media.currentTime = Math.min(media.duration || 0, media.currentTime + 5); }}
      else if (e.code === 'ArrowLeft') {{ e.preventDefault(); media.currentTime = Math.max(0, media.currentTime - 5); }}
      else if (e.key === 'm' || e.key === 'M') {{ media.muted = !media.muted; }}
    }});
  }}
</script>
</body>
</html>"#
    )
}

fn format_media_summary(meta: &sabicode_fs::MediaMeta) -> String {
    let mut parts = vec![meta.container.clone(), format_byte_size(meta.byte_len)];
    if !meta.tracks.is_empty() {
        let codecs: Vec<String> = meta
            .tracks
            .iter()
            .map(|t| t.name.clone().unwrap_or_else(|| t.codec.clone()))
            .collect();
        parts.push(codecs.join(" / "));
    }
    if let Some(d) = meta.duration_secs {
        parts.push(format!("{}:{:02}", d / 60, d % 60));
    }
    parts.join(" · ")
}

impl SabiWorkbench {
    /// Initializes (or refreshes) the backing native webview for a Video/Audio `SpecialTab::Media` tab,
    /// spawning background `ffmpeg` transcoding when needed (MKV, AVI, WMV, etc.).
    pub(crate) fn ensure_media_tab_webview(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some((title, path, playback_path, is_video, auto_play, loop_pb, transcoding, meta_summary, error, existing_wv)) =
            self.tab_by_id(tab_id).and_then(|t| {
                let SpecialTab::Media(m) = t.special.as_ref()? else { return None };
                Some((
                    t.title.clone(),
                    t.file_path.clone()?,
                    m.playback_path.clone(),
                    m.meta.is_video,
                    m.auto_play,
                    m.loop_playback,
                    m.transcoding,
                    format_media_summary(&m.meta),
                    m.error.clone(),
                    t.webview,
                ))
            })
        else {
            return;
        };

        let cache_dir = media_cache_dir();
        let _ = std::fs::create_dir_all(&cache_dir);

        let handle = if let Some(h) = existing_wv {
            h
        } else {
            let h = self.alloc_workbench_webview_handle();
            let mut roots = vec![cache_dir.clone()];
            if let Some(parent) = path.parent() {
                roots.push(parent.to_path_buf());
            }
            self.wv.host.borrow_mut().open(
                h,
                WebviewOptions {
                    enable_scripts: true,
                    local_resource_roots: roots,
                    is_view: false,
                },
            );
            if let Some(t) = self.tab_by_id_mut(tab_id) {
                t.webview = Some(h);
            }
            h
        };

        let src_uri = sabicode_webview::as_webview_uri(handle, &playback_path);
        let html = build_media_player_html(
            &title,
            &src_uri,
            is_video,
            auto_play,
            loop_pb,
            transcoding,
            &meta_summary,
            error.as_deref(),
        );
        self.wv.host.borrow_mut().set_html(handle, &html);

        if transcoding {
            self.spawn_media_ffmpeg_fallback(tab_id, path, is_video, cx);
        }
    }

    fn spawn_media_ffmpeg_fallback(&mut self, tab_id: u64, src: PathBuf, is_video: bool, cx: &mut Context<Self>) {
        let cache = media_cache_dir();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { transcode_for_playback(&src, &cache, is_video) })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if let Some(tab) = wb.tab_by_id_mut(tab_id)
                    && let Some(SpecialTab::Media(m)) = tab.special.as_mut()
                {
                    m.transcoding = false;
                    match res {
                        Ok(out_path) => {
                            m.playback_path = out_path;
                            m.error = None;
                        }
                        Err(e) => {
                            let codecs = format_media_summary(&m.meta);
                            m.error = Some(format!(
                                "{codecs}. {e}. Install ffmpeg on PATH for MKV/AVI/HEVC playback, or open with your system player."
                            ));
                        }
                    }
                }
                wb.ensure_media_tab_webview(tab_id, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Handles IPC messages sent by our built-in HTML5 Video/Audio player webviews.
    /// Returns `true` if `handle` belonged to a built-in media tab.
    pub(crate) fn handle_media_webview_message(
        &mut self,
        handle: u64,
        msg: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((tab_id, path, _is_video, already_transcoded)) = self
            .tabs
            .iter()
            .chain(self.split_tabs.iter())
            .find(|t| t.webview == Some(handle) && matches!(t.special, Some(SpecialTab::Media(_))))
            .and_then(|t| {
                let SpecialTab::Media(m) = t.special.as_ref()? else { return None };
                let p = t.file_path.clone()?;
                let transcoded = m.playback_path != p;
                Some((t.id, p, m.meta.is_video, transcoded))
            })
        else {
            return false;
        };

        match msg.get("type").and_then(Value::as_str) {
            Some("openExternally") => {
                open_path_externally(&path);
            }
            Some("mediaLoaded") => {
                if let Some(t) = self.tab_by_id_mut(tab_id)
                    && let Some(SpecialTab::Media(m)) = t.special.as_mut()
                {
                    m.media_width = msg.get("width").and_then(Value::as_u64).map(|v| v as u32);
                    m.media_height = msg.get("height").and_then(Value::as_u64).map(|v| v as u32);
                    m.duration_secs = msg.get("duration").and_then(Value::as_f64);
                }
            }
            Some("mediaError") => {
                if !already_transcoded {
                    if let Some(t) = self.tab_by_id_mut(tab_id)
                        && let Some(SpecialTab::Media(m)) = t.special.as_mut()
                    {
                        m.transcoding = true;
                    }
                    self.ensure_media_tab_webview(tab_id, cx);
                } else if let Some(t) = self.tab_by_id_mut(tab_id)
                    && let Some(SpecialTab::Media(m)) = t.special.as_mut()
                {
                    m.error = Some(format!(
                        "The webview could not decode this media file ({}). Try opening externally.",
                        format_media_summary(&m.meta)
                    ));
                    self.ensure_media_tab_webview(tab_id, cx);
                }
            }
            _ => {}
        }
        true
    }

    /// Opens a side-by-side Git Image Diff tab when clicking a modified/staged image in Source Control.
    pub(crate) fn open_git_image_diff(&mut self, path: &Path, staged: bool) -> bool {
        if !is_image_path(path) {
            return false;
        }
        self.leave_custom_editors();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Image")
            .to_string();
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("png");
        let title = if staged {
            format!("{file_name} (Index)")
        } else {
            format!("{file_name} (Working Tree)")
        };

        let cache = media_cache_dir().join("git-diff");
        let _ = std::fs::create_dir_all(&cache);
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());

        let write_temp = |label: &str, bytes: Option<Vec<u8>>| -> (Option<PathBuf>, Option<sabicode_fs::ImageMeta>) {
            let Some(b) = bytes else { return (None, None) };
            let p = cache.join(format!("{label}-{nonce}.{ext}"));
            if std::fs::write(&p, &b).is_ok() {
                let meta = read_image_meta(&p, b.len() as u64);
                (Some(p), Some(meta))
            } else {
                (None, None)
            }
        };

        let (orig_label, mod_label, orig_bytes, mod_path_opt) = if staged {
            let head = git_show_head_bytes(&self.workspace_root, path);
            let idx = git_show_index_bytes(&self.workspace_root, path);
            let (mod_p, mod_m) = write_temp("idx", idx);
            ("HEAD", "Index (Staged)", head, (mod_p, mod_m))
        } else {
            let base = git_show_index_bytes(&self.workspace_root, path)
                .or_else(|| git_show_head_bytes(&self.workspace_root, path));
            let wt = if path.is_file() {
                let len = std::fs::metadata(path).map_or(0, |m| m.len());
                (Some(path.to_path_buf()), Some(read_image_meta(path, len)))
            } else {
                (None, None)
            };
            ("HEAD / Index", "Working Tree", base, wt)
        };

        let (orig_path, orig_meta) = write_temp("orig", orig_bytes);
        let state = ImageDiffState {
            original_label: orig_label.to_string(),
            modified_label: mod_label.to_string(),
            original_path: orig_path,
            original_meta: orig_meta,
            modified_path: mod_path_opt.0,
            modified_meta: mod_path_opt.1,
            zoom: 0.0,
            checkerboard: true,
        };
        let lang = self.syntax_registry.detect_language(path);
        let tab = EditorTab::new_image_diff(title, Some(path.to_path_buf()), state, lang);
        if self.focused_group == 1 && self.split_editor_active {
            self.split_tabs.push(tab);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            self.tabs.push(tab);
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.input_focus = InputFocus::Editor;
        true
    }

    /// Reopens a binary or SVG image tab as plain editable text (`Open Anyway` / `Reopen as Text`).
    pub(crate) fn reopen_tab_as_text(&mut self, tab_id: u64) {
        let Some(path) = self.tab_by_id(tab_id).and_then(|t| t.file_path.clone()) else {
            return;
        };
        match EditorTab::open_file(&path, &self.syntax_registry) {
            Ok(mut text_tab) => {
                if self.config.get_bool("editor.detectIndentation").unwrap_or(true) {
                    text_tab.apply_detected_indentation();
                }
                text_tab.git_head_text = sabicode_git::git_show_head_file(&self.workspace_root, &path);
                for list in [&mut self.tabs, &mut self.split_tabs] {
                    if let Some(slot) = list.iter_mut().find(|t| t.id == tab_id) {
                        if let Some(h) = slot.webview.take() {
                            self.wv.host.borrow_mut().dispose(h);
                        }
                        *slot = text_tab;
                        self.input_focus = InputFocus::Editor;
                        return;
                    }
                }
            }
            Err(e) => {
                self.status_message = format!("Could not open as text: {e}");
            }
        }
    }

    /// Reopens an SVG text tab back into the Image Viewer (`Reopen as Image Preview`).
    pub(crate) fn reopen_active_svg_as_image(&mut self) {
        let Some((tab_id, path)) = self
            .active_tab()
            .and_then(|t| Some((t.id, t.file_path.clone()?)))
            .filter(|(_, p)| is_image_path(p))
        else {
            return;
        };
        let auto_play = self.config.get_bool("mediaPreview.video.autoPlay").unwrap_or(false);
        let loop_v = self.config.get_bool("mediaPreview.video.loop").unwrap_or(false);
        if let Ok(img_tab) = EditorTab::open_file_smart(&path, &self.syntax_registry, auto_play, loop_v) {
            for list in [&mut self.tabs, &mut self.split_tabs] {
                if let Some(slot) = list.iter_mut().find(|t| t.id == tab_id) {
                    *slot = img_tab;
                    return;
                }
            }
        }
    }

    /// Copies the active image file into the system clipboard (`Copy Image`).
    pub(crate) fn copy_image_to_clipboard(&mut self, path: &Path, cx: &mut Context<Self>) {
        if let Some(fmt) = gpui_image_format_for(path)
            && let Ok(bytes) = std::fs::read(path)
        {
            let img = GpuiImage::from_bytes(fmt, bytes);
            cx.write_to_clipboard(ClipboardItem::new_image(&img));
            self.status_message = format!(
                "Copied image {}",
                path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            );
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
            self.status_message = "Copied image path to clipboard (format not supported for raw image clipboard).".into();
        }
    }

    /// Adjusts zoom on the active Image or ImageDiff tab.
    pub(crate) fn adjust_image_zoom(&mut self, tab_id: u64, factor: Option<f32>, absolute: Option<f32>) {
        let Some(tab) = self.tab_by_id_mut(tab_id) else { return };
        let apply = |zoom: &mut f32, pan_x: Option<&mut f32>, pan_y: Option<&mut f32>| {
            if let Some(abs) = absolute {
                *zoom = abs;
                if abs == 0.0 {
                    if let Some(px) = pan_x { *px = 0.0; }
                    if let Some(py) = pan_y { *py = 0.0; }
                }
            } else if let Some(f) = factor {
                let base = if *zoom <= 0.0 { 1.0 } else { *zoom };
                *zoom = (base * f).clamp(0.05, 32.0);
            }
        };
        match tab.special.as_mut() {
            Some(SpecialTab::Image(st)) => apply(&mut st.zoom, Some(&mut st.pan_x), Some(&mut st.pan_y)),
            Some(SpecialTab::ImageDiff(st)) => apply(&mut st.zoom, None, None),
            _ => {}
        }
    }

    /// Opens the Image Zoom Quick Pick (`Select Zoom Level` from Status Bar or toolbar).
    pub(crate) fn open_image_zoom_picker(&mut self, tab_id: u64) {
        let cur_zoom = match self.tab_by_id(tab_id).and_then(|t| t.special.as_ref()) {
            Some(SpecialTab::Image(st)) => st.zoom,
            Some(SpecialTab::ImageDiff(st)) => st.zoom,
            _ => return,
        };
        let presets: &[(&str, &str, f32)] = &[
            ("fit", "Fit to Window", 0.0),
            ("0.1", "10%", 0.1),
            ("0.25", "25%", 0.25),
            ("0.5", "50%", 0.5),
            ("1.0", "100% (Actual Size)", 1.0),
            ("1.5", "150%", 1.5),
            ("2.0", "200%", 2.0),
            ("4.0", "400%", 4.0),
            ("8.0", "800%", 8.0),
        ];
        let items = presets
            .iter()
            .map(|(id, label, z)| PickerItem {
                id: (*id).to_string(),
                label: (*label).to_string(),
                description: String::new(),
                active: (cur_zoom - z).abs() < 0.01,
            })
            .collect();
        self.open_picker(PickerKind::ImageZoom { tab_id }, "Select zoom level for image", items, None);
    }

    /// Renders a subtle dismissible top banner when Large File Mode is active on `tab`.
    pub(crate) fn render_large_file_banner(&self, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let tab_id = tab.id;
        let bg = self.c("editorWidget.background", 0x24201B);
        let border = self.c("panel.border", 0x3A332B);
        let fg = self.c("descriptionForeground", 0xA39889);
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(4.0))
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_size(px(12.0))
            .text_color(fg)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(codicon(codicons::INFO, 14.0))
                    .child("Large File Mode: syntax highlighting, bracket colorization, folding, and minimap are paused for performance."),
            )
            .child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                    .child(codicon(codicons::CLOSE, 13.0))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(t) = this.tab_by_id_mut(tab_id) {
                                t.large_file_banner_dismissed = true;
                            }
                            cx.notify();
                        }),
                    ),
            )
    }

    /// Renders the native GPUI Image Viewer for `SpecialTab::Image`.
    pub(crate) fn render_image_viewer(
        &self,
        group_idx: usize,
        tab: &EditorTab,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(SpecialTab::Image(state)) = tab.special.as_ref() else {
            return div().flex_1();
        };
        let tab_id = tab.id;
        let path = tab.file_path.clone().unwrap_or_default();
        let zoom = state.zoom;
        let pan_x = state.pan_x;
        let pan_y = state.pan_y;
        let checkerboard = state.checkerboard;
        let meta = state.meta.clone();

        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let bar_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let border_col = self.c("panel.border", 0x2B2B2B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let accent = self.c("focusBorder", 0x0078D4);

        let zoom_label = if zoom <= 0.0 {
            "Fit".to_string()
        } else {
            format!("{}%", (zoom * 100.0).round() as u32)
        };
        let dims_label = match (meta.width, meta.height) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => "Auto".to_string(),
        };
        let mut info_parts = vec![dims_label, format_byte_size(meta.byte_len), meta.format.clone()];
        if meta.is_animated {
            info_parts.push("Animated".to_string());
        }
        let info_str = info_parts.join(" · ");

        let toolbar_btn = |label: &'static str, active: bool| {
            div()
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(if active { accent } else { border_col })
                .text_size(px(11.0))
                .text_color(if active { accent } else { fg })
                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                .child(label)
        };

        let path_for_copy = path.clone();
        let path_for_ext = path.clone();

        let toolbar = div()
            .h(px(32.0))
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .bg(bar_bg)
            .border_b_1()
            .border_color(border_col)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(toolbar_btn("−", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, Some(1.0 / 1.25), None);
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(3.0))
                            .border_1()
                            .border_color(border_col)
                            .text_size(px(11.0))
                            .text_color(fg)
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child(SharedString::from(zoom_label))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_image_zoom_picker(tab_id);
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(toolbar_btn("+", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, Some(1.25), None);
                            cx.notify();
                        }),
                    ))
                    .child(toolbar_btn("Fit", zoom <= 0.0).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, None, Some(0.0));
                            cx.notify();
                        }),
                    ))
                    .child(toolbar_btn("100%", (zoom - 1.0).abs() < 0.01).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, None, Some(1.0));
                            cx.notify();
                        }),
                    ))
                    .child(toolbar_btn("Grid", checkerboard).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(t) = this.tab_by_id_mut(tab_id)
                                && let Some(SpecialTab::Image(st)) = t.special.as_mut()
                            {
                                st.checkerboard = !st.checkerboard;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(toolbar_btn("Copy", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.copy_image_to_clipboard(&path_for_copy, cx);
                            cx.notify();
                        }),
                    ))
                    .children(meta.is_svg.then(|| {
                        toolbar_btn("Open as Text", false).on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.reopen_tab_as_text(tab_id);
                                cx.notify();
                            }),
                        )
                    }))
                    .child(toolbar_btn("Open Externally", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |_, _, _, _| {
                            open_path_externally(&path_for_ext);
                        }),
                    )),
            )
            .child(div().text_size(px(11.0)).text_color(muted).child(SharedString::from(info_str)));

        // Image sizing: Fit constrains within the viewport; explicit zoom renders at native_px * zoom.
        let (nat_w, nat_h) = (meta.width.unwrap_or(512) as f32, meta.height.unwrap_or(512) as f32);
        let img_el = if zoom <= 0.0 {
            gpui::img(path.clone())
                .max_w_full()
                .max_h_full()
                .object_fit(gpui::ObjectFit::Contain)
        } else {
            gpui::img(path.clone())
                .w(px((nat_w * zoom).max(4.0)))
                .h(px((nat_h * zoom).max(4.0)))
                .flex_shrink_0()
        };

        let is_dark = !self.is_light_color_theme();
        let img_frame = div()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .when(zoom <= 0.0, |d| d.max_w_full().max_h_full())
            .when(zoom > 0.0, |d| d.ml(px(pan_x)).mt(px(pan_y)))
            .border_1()
            .border_color(tca(0xFFFFFF18))
            .children(checkerboard.then(|| render_checkerboard_canvas(is_dark)))
            .child(img_el);

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .overflow_hidden()
            .child(toolbar)
            .child(
                div()
                    .id(("img-stage", ((group_idx as u64) << 48) | tab_id))
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .p(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_grab()
                    .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                        let dy = match ev.delta {
                            ScrollDelta::Lines(p) => p.y,
                            ScrollDelta::Pixels(p) => f32::from(p.y) / 24.0,
                        };
                        if dy.abs() > 0.001 {
                            let f = if dy > 0.0 { 1.15 } else { 1.0 / 1.15 };
                            this.adjust_image_zoom(tab_id, Some(f), None);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.focused_group = group_idx;
                            if ev.click_count >= 2 {
                                let target = match this.tab_by_id(tab_id).and_then(|t| t.special.as_ref()) {
                                    Some(SpecialTab::Image(st)) if st.zoom <= 0.0 => 1.0,
                                    _ => 0.0,
                                };
                                this.adjust_image_zoom(tab_id, None, Some(target));
                                cx.notify();
                                return;
                            }
                            if let Some(SpecialTab::Image(st)) =
                                this.tab_by_id(tab_id).and_then(|t| t.special.as_ref())
                            {
                                this.image_pan_drag = Some(ImagePanDrag {
                                    tab_id,
                                    start_x: f32::from(ev.position.x),
                                    start_y: f32::from(ev.position.y),
                                    orig_pan_x: st.pan_x,
                                    orig_pan_y: st.pan_y,
                                });
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        if let Some(drag) = this.image_pan_drag
                            && drag.tab_id == tab_id
                        {
                            let dx = f32::from(ev.position.x) - drag.start_x;
                            let dy = f32::from(ev.position.y) - drag.start_y;
                            if let Some(t) = this.tab_by_id_mut(tab_id)
                                && let Some(SpecialTab::Image(st)) = t.special.as_mut()
                            {
                                if st.zoom <= 0.0 {
                                    st.zoom = 1.0;
                                }
                                st.pan_x = drag.orig_pan_x + dx;
                                st.pan_y = drag.orig_pan_y + dy;
                                cx.notify();
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.image_pan_drag = None;
                        }),
                    )
                    .child(img_frame),
            )
    }

    /// Renders a side-by-side Git Image Diff (`HEAD` vs `Working Tree` / `Index`).
    pub(crate) fn render_image_diff(&self, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let Some(SpecialTab::ImageDiff(st)) = tab.special.as_ref() else {
            return div().flex_1();
        };
        let tab_id = tab.id;
        let zoom = st.zoom;
        let checkerboard = st.checkerboard;
        let is_dark = !self.is_light_color_theme();

        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let bar_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let border_col = self.c("panel.border", 0x2B2B2B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let accent = self.c("focusBorder", 0x0078D4);

        let meta_line = |m: Option<&sabicode_fs::ImageMeta>| -> String {
            match m {
                Some(im) => {
                    let d = match (im.width, im.height) {
                        (Some(w), Some(h)) => format!("{w}×{h}"),
                        _ => "?".into(),
                    };
                    format!("{d} · {} · {}", format_byte_size(im.byte_len), im.format)
                }
                None => "Not present".into(),
            }
        };

        let render_side = |header: &str, path: Option<&PathBuf>, meta: Option<&sabicode_fs::ImageMeta>| {
            let sub = meta_line(meta);
            let body = match path {
                Some(p) => {
                    let (nw, nh) = meta.map_or((400.0, 400.0), |m| {
                        (m.width.unwrap_or(400) as f32, m.height.unwrap_or(400) as f32)
                    });
                    let img = if zoom <= 0.0 {
                        gpui::img(p.clone())
                            .max_w_full()
                            .max_h_full()
                            .object_fit(gpui::ObjectFit::Contain)
                    } else {
                        gpui::img(p.clone())
                            .w(px((nw * zoom).max(4.0)))
                            .h(px((nh * zoom).max(4.0)))
                            .flex_shrink_0()
                    };
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .justify_center()
                        .max_w_full()
                        .max_h_full()
                        .border_1()
                        .border_color(tca(0xFFFFFF18))
                        .children(checkerboard.then(|| render_checkerboard_canvas(is_dark)))
                        .child(img)
                }
                None => div().text_size(px(12.0)).text_color(muted).child("(Image does not exist in this revision)"),
            };

            div()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(
                    div()
                        .h(px(26.0))
                        .px(px(10.0))
                        .bg(bar_bg)
                        .border_b_1()
                        .border_color(border_col)
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(11.0))
                        .child(div().text_color(fg).child(SharedString::from(header.to_string())))
                        .child(div().text_color(muted).child(SharedString::from(sub))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .p(px(12.0))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(body),
                )
        };

        let zoom_label = if zoom <= 0.0 {
            "Fit".to_string()
        } else {
            format!("{}%", (zoom * 100.0).round() as u32)
        };
        let btn = |label: &'static str, active: bool| {
            div()
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(if active { accent } else { border_col })
                .text_size(px(11.0))
                .text_color(if active { accent } else { fg })
                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                .child(label)
        };

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .overflow_hidden()
            .child(
                div()
                    .h(px(32.0))
                    .px(px(12.0))
                    .bg(bar_bg)
                    .border_b_1()
                    .border_color(border_col)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(btn("−", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, Some(1.0 / 1.25), None);
                            cx.notify();
                        }),
                    ))
                    .child(div().px(px(6.0)).text_size(px(11.0)).text_color(fg).child(SharedString::from(zoom_label)))
                    .child(btn("+", false).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, Some(1.25), None);
                            cx.notify();
                        }),
                    ))
                    .child(btn("Fit", zoom <= 0.0).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.adjust_image_zoom(tab_id, None, Some(0.0));
                            cx.notify();
                        }),
                    ))
                    .child(btn("Grid", checkerboard).on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(t) = this.tab_by_id_mut(tab_id)
                                && let Some(SpecialTab::ImageDiff(s)) = t.special.as_mut()
                            {
                                s.checkerboard = !s.checkerboard;
                            }
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .child(render_side(&st.original_label, st.original_path.as_ref(), st.original_meta.as_ref()))
                    .child(div().w(px(1.0)).h_full().bg(border_col))
                    .child(render_side(&st.modified_label, st.modified_path.as_ref(), st.modified_meta.as_ref())),
            )
    }

    /// Renders the Binary File Guard screen (`Open Anyway`, `Reopen Editor With...`, `Open Externally`).
    pub(crate) fn render_binary_guard(&self, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let byte_len = match tab.special.as_ref() {
            Some(SpecialTab::Binary { byte_len }) => *byte_len,
            _ => 0,
        };
        let tab_id = tab.id;
        let path = tab.file_path.clone();
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let card_bg = self.c("editorWidget.background", 0x24201B);
        let border_col = self.c("panel.border", 0x3A332B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let primary_bg = tk("button.background", 0x0078D4);
        let primary_fg = tk("button.foreground", 0xFFFFFF);

        div()
            .flex_1()
            .h_full()
            .bg(ed_bg)
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(
                div()
                    .max_w(px(480.0))
                    .p(px(24.0))
                    .rounded(px(6.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(border_col)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(div().text_color(muted).child(codicon(codicons::FILE, 32.0)))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(SharedString::from(format!("{} ({})", tab.title, format_byte_size(byte_len)))),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(muted)
                            .text_center()
                            .child("This file is not displayed in the text editor because it is either binary or uses an unsupported text encoding."),
                    )
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(4.0))
                                    .bg(primary_bg)
                                    .text_size(px(12.0))
                                    .text_color(primary_fg)
                                    .hover(|s| s.opacity(0.9).cursor_pointer())
                                    .child("Open Anyway")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.reopen_tab_as_text(tab_id);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .children(path.map(|p| {
                                div()
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(border_col)
                                    .text_size(px(12.0))
                                    .text_color(fg)
                                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                    .child("Open Externally")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |_, _, _, _| {
                                            open_path_externally(&p);
                                        }),
                                    )
                            })),
                    ),
            )
    }

    /// Renders a fallback card for Video/Audio tabs on platforms without child webviews (Linux).
    pub(crate) fn render_media_fallback(&self, tab: &EditorTab, cx: &mut Context<Self>) -> gpui::Div {
        let summary = match tab.special.as_ref() {
            Some(SpecialTab::Media(m)) => format_media_summary(&m.meta),
            _ => String::new(),
        };
        let path = tab.file_path.clone();
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let card_bg = self.c("editorWidget.background", 0x24201B);
        let border_col = self.c("panel.border", 0x3A332B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let primary_bg = tk("button.background", 0x0078D4);
        let primary_fg = tk("button.foreground", 0xFFFFFF);

        div()
            .flex_1()
            .h_full()
            .bg(ed_bg)
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(
                div()
                    .max_w(px(480.0))
                    .p(px(24.0))
                    .rounded(px(6.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(border_col)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(fg)
                            .child(SharedString::from(tab.title.clone())),
                    )
                    .child(div().text_size(px(12.0)).text_color(muted).child(SharedString::from(summary)))
                    .children(path.map(|p| {
                        div()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(4.0))
                            .bg(primary_bg)
                            .text_size(px(12.0))
                            .text_color(primary_fg)
                            .hover(|s| s.opacity(0.9).cursor_pointer())
                            .child("Open Externally")
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |_, _, _, _| {
                                    open_path_externally(&p);
                                }),
                            )
                    })),
            )
    }
}

/// Paints a crisp 10×10px transparency checkerboard canvas directly behind an image.
fn render_checkerboard_canvas(is_dark: bool) -> gpui::AnyElement {
    let c1 = if is_dark { rgba(0x2B2B2BFF) } else { rgba(0xE8E8E8FF) };
    let c2 = if is_dark { rgba(0x1E1E1EFF) } else { rgba(0xCCCCCCFF) };
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<Pixels>, _, window, _| {
            let cell = 10.0f32;
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            let cols = (w / cell).ceil() as usize;
            let rows = (h / cell).ceil() as usize;
            // Cap quads on very large zoomed images by doubling tile size if needed.
            let step = if cols * rows > 16_000 { cell * 4.0 } else if cols * rows > 4_000 { cell * 2.0 } else { cell };
            let cols = (w / step).ceil() as usize;
            let rows = (h / step).ceil() as usize;
            window.paint_quad(fill(bounds, c1));
            for r in 0..rows {
                for c in 0..cols {
                    if (r + c) % 2 == 1 {
                        let x = c as f32 * step;
                        let y = r as f32 * step;
                        let rw = (w - x).min(step);
                        let rh = (h - y).min(step);
                        let origin = bounds.origin + point(px(x), px(y));
                        window.paint_quad(fill(Bounds::new(origin, size(px(rw), px(rh))), c2));
                    }
                }
            }
        },
    )
    .absolute()
    .size_full()
    .into_any_element()
}
