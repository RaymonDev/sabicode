//! The editor's minimap (`reference/vscode/src/vs/editor/browser/viewParts/minimap/minimap.ts`), drawn like
//! VS Code's blocks mode at scale 1: one device pixel per character, three per line (a 2 px block and a
//! 1 px gap), 8 px of gutter for the change markers. The slider shows on mouse over; a click centers the
//! clicked line and dragging moves the slider. The lines and colors come from `EditorTab::minimap_lines`.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, Context, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Rgba, canvas, div, fill, point, prelude::*, px, rgba, size};
use sabicode_editor::EditorTab;

use crate::{EDITOR_LINE_HEIGHT_PX, SabiWorkbench, vscode_layout};

/// `MINIMAP_GUTTER_WIDTH` and the change markers in it (`GUTTER_DECORATION_WIDTH`, at x = 2), device px.
const GUTTER_PX: f32 = 8.0;
const DECORATION_X_PX: f32 = 2.0;
const DECORATION_WIDTH_PX: f32 = 2.0;

/// A slider drag in progress: where it started (y in the minimap, editor scroll) and how far the slider
/// moves per scrolled line.
#[derive(Clone, Copy, Debug)]
pub struct MinimapDrag {
    group: usize,
    start_y: f32,
    start_scroll: usize,
    rows_per_line: f32,
    row_px: f32,
}

impl SabiWorkbench {
    /// A theme color with its alpha, or `fallback` (`0xRRGGBBAA`).
    fn theme_rgba(&self, keys: &[&str], fallback: u32) -> Rgba {
        keys.iter()
            .find_map(|k| self.theme.colors.get(*k))
            .map(|c| rgba(c.to_u32()))
            .unwrap_or_else(|| rgba(fallback))
    }

    pub(crate) fn render_minimap(&self, group_idx: usize, tab: &EditorTab, cx: &mut Context<Self>) -> impl IntoElement {
        // VS Code draws in device pixels: `minimapScale` is 2 from a pixel ratio of 2 up.
        let ratio = self.scale_factor.max(1.0);
        let unit = if ratio >= 2.0 { 2.0 } else { 1.0 } / ratio;
        let (row_px, block_px, char_px) = (3.0 * unit, 2.0 * unit, unit);
        let gutter = GUTTER_PX / ratio;
        let width = vscode_layout::MINIMAP_WIDTH_PX;
        let height = tab.visible_line_count as f32 * EDITOR_LINE_HEIGHT_PX;
        let rows = (height / row_px).floor().max(1.0) as usize;
        let max_columns = ((width - gutter) / char_px).floor().max(1.0) as usize;
        let layout = tab.minimap_layout(rows);
        let lines = tab.minimap_lines(&self.theme, rows, max_columns);

        // Everything is painted as rectangles, relative to the minimap's top left corner.
        let mut quads: Vec<(f32, f32, f32, f32, Rgba)> = Vec::new();
        let selection = self.theme_rgba(&["minimap.selectionHighlight", "editor.selectionBackground"], 0x264F78FF);
        let rope = tab.buffer.rope();
        for c in tab.cursors.iter().filter(|c| !c.is_empty()) {
            let r = c.selection_range();
            let (start, end) = (rope.char_to_line(r.start), rope.char_to_line(r.end.min(rope.len_chars())));
            let from = start.max(lines.first_line);
            let to = end.min(lines.first_line + lines.lines.len().saturating_sub(1));
            if from <= to {
                let y = (from - lines.first_line) as f32 * row_px;
                quads.push((gutter, y, width - gutter, (to - from + 1) as f32 * row_px, selection));
            }
        }
        let added = self.theme_rgba(&["minimapGutter.addedBackground", "editorGutter.addedBackground"], 0x2EA043FF);
        let modified = self.theme_rgba(&["minimapGutter.modifiedBackground", "editorGutter.modifiedBackground"], 0x0078D4FF);
        let deleted = self.theme_rgba(&["minimapGutter.deletedBackground", "editorGutter.deletedBackground"], 0xF85149FF);
        for (i, line) in lines.lines.iter().enumerate() {
            let y = i as f32 * row_px;
            if let Some(kind) = line.diff {
                let color = match kind {
                    sabicode_git::GutterDiffKind::Added => added,
                    sabicode_git::GutterDiffKind::Modified => modified,
                    sabicode_git::GutterDiffKind::DeletedBelow => deleted,
                };
                quads.push((DECORATION_X_PX / ratio, y, DECORATION_WIDTH_PX / ratio, row_px, color));
            }
            for &(start, end, color) in &line.runs {
                let x = gutter + start as f32 * char_px;
                quads.push((x, y, (end - start) as f32 * char_px, block_px, rgba(color.to_u32())));
            }
        }

        let origin_y = Rc::new(Cell::new(0.0f32));
        let paint_origin = Rc::clone(&origin_y);
        let drag_origin = Rc::clone(&origin_y);
        let group = format!("minimap-{group_idx}");
        let dragging = self.minimap_drag.is_some_and(|d| d.group == group_idx);
        let slider = self.theme_rgba(&["minimapSlider.background"], 0x79797933);
        let slider_hover = self.theme_rgba(&["minimapSlider.hoverBackground"], 0x64646459);
        let slider_active = self.theme_rgba(&["minimapSlider.activeBackground"], 0xBFBFBF33);
        let slider_top = layout.slider_top * row_px;
        let slider_height = (layout.slider_rows * row_px).max(row_px);
        let first_line = layout.first_line;
        let visible = tab.visible_line_count;
        div()
            .id(("minimap", group_idx))
            .group(group.clone())
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .overflow_hidden()
            .bg(self.theme_rgba(&["minimap.background", "editor.background"], 0x1F1F1FFF))
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| paint_origin.set(f32::from(bounds.origin.y)),
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        for (x, y, w, h, color) in quads {
                            let origin = bounds.origin + point(px(x), px(y));
                            window.paint_quad(fill(Bounds::new(origin, size(px(w), px(h))), color));
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .w_full()
                    .top(px(slider_top))
                    .h(px(slider_height))
                    .when(dragging, |d| d.bg(slider_active))
                    .when(!dragging, |d| d.group_hover(group, move |s| s.bg(slider)).hover(move |s| s.bg(slider_hover))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let y = f32::from(ev.position.y) - origin_y.get();
                    this.focused_group = group_idx;
                    let Some(tab) = this.active_tab_mut() else { return };
                    // Outside the slider: the clicked line comes to the middle of the editor first.
                    if y < slider_top || y > slider_top + slider_height {
                        let line = first_line + (y / row_px).max(0.0) as usize;
                        tab.scroll_to_line(line.saturating_sub(visible / 2));
                    }
                    let rows_per_line = tab.minimap_layout(rows).ratio;
                    let start_scroll = tab.scroll_top_line;
                    this.minimap_drag = Some(MinimapDrag { group: group_idx, start_y: y, start_scroll, rows_per_line, row_px });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                let Some(drag) = this.minimap_drag.filter(|d| d.group == group_idx) else { return };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.minimap_drag = None;
                    cx.notify();
                    return;
                }
                if drag.rows_per_line <= 0.0 {
                    return;
                }
                // `getDesiredScrollTopFromDelta`: the slider follows the mouse, the editor follows the slider.
                let y = f32::from(ev.position.y) - drag_origin.get();
                let lines = (y - drag.start_y) / drag.row_px / drag.rows_per_line;
                let target = (drag.start_scroll as f32 + lines).round().max(0.0) as usize;
                if let Some(tab) = this.active_tab_mut()
                    && tab.scroll_top_line != target
                {
                    tab.scroll_to_line(target);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.minimap_drag = None;
                    cx.notify();
                }),
            )
    }
}
