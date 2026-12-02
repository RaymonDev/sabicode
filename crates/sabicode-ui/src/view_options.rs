//! Editor font size, zoom and word wrap.
//!
//! - Text metrics from `editor.fontSize` and `editor.lineHeight` (`reference/vscode/src/vs/editor/common/config/
//!   fontInfo.ts`, `BareFontInfo._create`), times the editor font zoom (`editorZoom.ts`,
//!   `editor.action.fontZoomIn/Out/Reset`) and the window zoom level (`workbench/electron-browser/actions/
//!   windowActions.ts`, `workbench.action.zoomIn/Out/Reset`, `window.zoomLevel`). GPUI draws a window at its
//!   display's scale, so the window zoom applies to the text of the editor and the terminal.
//! - Word wrap: `editor.wordWrap`, `editor.wordWrapColumn` and `editor.wrappingIndent` resolved to a wrapping
//!   column for the editor's width (`EditorLayoutInfoComputer`), and View > Word Wrap (Alt+Z), a per-document
//!   override kept in memory (`codeEditor/browser/toggleWordWrap.ts`).

use gpui::Window;
use sabicode_editor::{WrapConfig, WrappingIndent};

use crate::{MONO_FONT, SabiWorkbench, vscode_layout};

/// `MIN_ZOOM_LEVEL` / `MAX_ZOOM_LEVEL` (`platform/window/electron-browser/window.ts`).
const MIN_ZOOM_LEVEL: f32 = -8.0;
const MAX_ZOOM_LEVEL: f32 = 8.0;
/// `editor.fontSize` bounds (`EditorFontSize`).
const MIN_FONT_SIZE: f32 = 6.0;
const MAX_FONT_SIZE: f32 = 100.0;
/// `MINIMUM_LINE_HEIGHT` (`fontInfo.ts`).
const MINIMUM_LINE_HEIGHT: f32 = 8.0;
/// SabiCode's line height at the default 14px (VS Code's `GOLDEN_LINE_HEIGHT_RATIO` gives 19px).
const LINE_HEIGHT_RATIO: f32 = 22.0 / 14.0;
/// The terminal's font size and row height at zoom level 0.
const TERMINAL_FONT_SIZE: f32 = 13.0;
const TERMINAL_ROW_HEIGHT: f32 = 17.0;

/// Sizes of the editor, terminal, and workbench chrome in this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct TextMetrics {
    pub font_size: f32,
    pub line_height: f32,
    /// Advance width of a character of the monospace font (`typicalHalfwidthCharacterWidth`).
    pub char_width: f32,
    /// Width of the line number gutter (glyph margin, numbers, folding and quick diff).
    pub gutter_width: f32,
    pub terminal_font_size: f32,
    pub terminal_row_height: f32,
    pub terminal_cell_width: f32,
    /// Whole-window UI zoom factor (`1.2 ^ window.zoomLevel`).
    pub window_scale: f32,
}

impl Default for TextMetrics {
    fn default() -> Self {
        Self::compute(14.0, 0.0, 0, 0.0, 0.6)
    }
}

impl TextMetrics {
    /// Scales a workbench UI dimension or font size by the active window zoom factor.
    pub fn ui(&self, base_px: f32) -> f32 {
        (base_px * self.window_scale).round().max(1.0)
    }

    /// Metrics for `editor.fontSize` / `editor.lineHeight`, the editor font zoom level and the window zoom
    /// level, with the monospace font's advance width per pixel of font size.
    fn compute(font_size: f32, line_height: f32, editor_zoom: i32, window_zoom: f32, advance_em: f32) -> Self {
        let font_size = font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        let mut line_height = if line_height == 0.0 {
            LINE_HEIGHT_RATIO * font_size
        } else if line_height < MINIMUM_LINE_HEIGHT {
            // Values too small to be line heights in pixels are in ems.
            line_height * font_size
        } else {
            line_height
        };
        line_height = line_height.round().max(MINIMUM_LINE_HEIGHT);
        let editor_scale = 1.0 + editor_zoom as f32 * 0.1;
        // `zoomLevelToZoomFactor`.
        let window_scale = 1.2f32.powf(window_zoom);
        let font_size = font_size * editor_scale * window_scale;
        let line_height = line_height * editor_scale * window_scale;
        let char_width = font_size * advance_em;
        let terminal_font_size = TERMINAL_FONT_SIZE * window_scale;
        Self {
            font_size,
            line_height,
            char_width,
            gutter_width: vscode_layout::LINE_NUMBER_GUTTER_WIDTH_PX * (font_size / 14.0).max(1.0),
            terminal_font_size,
            terminal_row_height: (TERMINAL_ROW_HEIGHT * window_scale).round(),
            terminal_cell_width: terminal_font_size * advance_em,
            window_scale,
        }
    }
}

/// Zoom levels of this window.
#[derive(Debug, Default)]
pub(crate) struct ZoomState {
    /// Set by Zoom In / Zoom Out for this window (`window.zoomPerWindow`); `None` follows `window.zoomLevel`.
    window_level: Option<f32>,
    /// Editor font zoom (`EditorZoom`), -5..=20.
    editor_level: i32,
    /// Advance width of the monospace font per pixel of font size, measured once.
    advance_em: Option<f32>,
}

impl SabiWorkbench {
    fn setting_f32(&self, key: &str) -> Option<f32> {
        self.config.get(key).and_then(|v| v.as_f64()).map(|v| v as f32)
    }

    /// Window zoom level in effect.
    fn window_zoom_level(&self) -> f32 {
        self.zoom.window_level.unwrap_or_else(|| self.setting_f32("window.zoomLevel").unwrap_or(0.0)).clamp(MIN_ZOOM_LEVEL, MAX_ZOOM_LEVEL)
    }

    /// Recomputes the text metrics for this frame (settings and zoom can change at any time).
    pub(crate) fn update_text_metrics(&mut self, window: &Window) {
        let advance_em = *self.zoom.advance_em.get_or_insert_with(|| {
            let text_system = window.text_system();
            let font = text_system.resolve_font(&gpui::font(MONO_FONT));
            text_system.em_advance(font, gpui::px(100.0)).map(|w| f32::from(w) / 100.0).unwrap_or(0.6)
        });
        self.metrics = TextMetrics::compute(
            self.setting_f32("editor.fontSize").unwrap_or(14.0),
            self.setting_f32("editor.lineHeight").unwrap_or(0.0),
            self.zoom.editor_level,
            self.window_zoom_level(),
            advance_em,
        );
    }

    /// Resolves word wrap for every editor at the current width (`wordWrapOverride2` > `editor.wordWrap`).
    pub(crate) fn update_word_wrap(&mut self) {
        let setting = self.config.get_str("editor.wordWrap").unwrap_or_else(|| "off".into());
        let wrap_column = self.config.get_u64("editor.wordWrapColumn").unwrap_or(80).max(1) as usize;
        let indent = WrappingIndent::from_setting(&self.config.get_str("editor.wrappingIndent").unwrap_or_default());
        // (leaving 2px for the cursor to have space after the last character)
        let viewport_column = ((self.editor_text_width() - 2.0) / self.metrics.char_width).floor().max(1.0) as usize;
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            let mode = match tab.word_wrap_override {
                Some(true) => "on",
                Some(false) => "off",
                None => setting.as_str(),
            };
            let column = match mode {
                "on" => Some(viewport_column),
                "bounded" => Some(viewport_column.min(wrap_column)),
                "wordWrapColumn" => Some(wrap_column),
                _ => None,
            };
            tab.wrap = column.map(|column| WrapConfig { column, indent });
            if column.is_some_and(|c| c <= viewport_column) {
                // Everything fits: no horizontal scrolling.
                tab.scroll_left.set(0.0);
            }
        }
    }

    /// Zoom and word wrap commands.
    pub(crate) fn view_option_command(&mut self, id: &str) -> bool {
        match id {
            "workbench.action.zoomIn" | "workbench.action.zoomOut" => {
                let delta = if id == "workbench.action.zoomIn" { 1.0 } else { -1.0 };
                // `Math.round`: no fractional levels from the commands.
                let level = (self.window_zoom_level() + delta).round();
                if (MIN_ZOOM_LEVEL..=MAX_ZOOM_LEVEL).contains(&level) {
                    self.zoom.window_level = Some(level);
                }
            }
            "workbench.action.zoomReset" => self.zoom.window_level = None,
            "editor.action.fontZoomIn" => self.zoom.editor_level = (self.zoom.editor_level + 1).min(20),
            "editor.action.fontZoomOut" => self.zoom.editor_level = (self.zoom.editor_level - 1).max(-5),
            "editor.action.fontZoomReset" => self.zoom.editor_level = 0,
            "editor.action.toggleWordWrap" => {
                if let Some(tab) = self.active_tab_mut().filter(|t| t.webview.is_none()) {
                    // A first toggle flips what is shown; a second one goes back to the setting.
                    tab.word_wrap_override = match tab.word_wrap_override {
                        Some(_) => None,
                        None => Some(tab.wrap.is_none()),
                    };
                    tab.scroll_top_row = 0;
                    tab.ensure_primary_cursor_visible();
                }
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::TextMetrics;

    #[test]
    fn metrics_follow_font_size_line_height_and_zoom() {
        let m = TextMetrics::compute(14.0, 0.0, 0, 0.0, 0.6);
        assert_eq!((m.font_size, m.line_height), (14.0, 22.0));
        assert!((m.char_width - 8.4).abs() < 1e-4);
        assert_eq!(m.gutter_width, 64.0);
        let m = TextMetrics::compute(20.0, 1.5, 0, 0.0, 0.6);
        assert_eq!(m.line_height, 30.0);
        let m = TextMetrics::compute(14.0, 30.0, 0, 1.0, 0.6);
        assert!((m.font_size - 16.8).abs() < 1e-4 && (m.line_height - 36.0).abs() < 1e-4);
        assert!((m.window_scale - 1.2).abs() < 1e-4 && m.ui(22.0) == 26.0);
        let m = TextMetrics::compute(14.0, 0.0, 2, 0.0, 0.6);
        assert!((m.font_size - 16.8).abs() < 1e-4);
        assert_eq!(TextMetrics::compute(2.0, 0.0, 0, 0.0, 0.6).font_size, 6.0);
    }
}
