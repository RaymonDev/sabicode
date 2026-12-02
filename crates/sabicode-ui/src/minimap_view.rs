//! The editor's minimap (`reference/vscode/src/vs/editor/browser/viewParts/minimap/minimap.ts`)
//! and vertical overview scrollbar (`scrollbar.ts`).
//! Dragging both the minimap slider and the vertical scrollbar thumb is driven from the root
//! workbench mouse handlers so the drag never drops if the pointer leaves the narrow strip.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, Context, MouseButton, MouseDownEvent, Pixels, Rgba, canvas, div, fill, point, prelude::*, px, rgba, size};
use sabicode_editor::EditorTab;
use sabicode_lsp::DiagnosticSeverity;

use crate::{SabiWorkbench, editor_mouse::VSCROLLBAR_WIDTH_PX, vscode_layout};

/// `MINIMAP_GUTTER_WIDTH` and the change markers in it (`GUTTER_DECORATION_WIDTH`, at x = 2), device px.
const GUTTER_PX: f32 = 8.0;
const DECORATION_X_PX: f32 = 2.0;
const DECORATION_WIDTH_PX: f32 = 2.0;

/// A minimap slider drag in progress (driven globally from root `on_mouse_move`).
#[derive(Clone, Copy, Debug)]
pub struct MinimapDrag {
    pub(crate) group: usize,
    pub(crate) origin_y: f32,
    pub(crate) start_y: f32,
    pub(crate) start_scroll: usize,
    pub(crate) rows_per_line: f32,
    pub(crate) row_px: f32,
}

/// A vertical editor scrollbar thumb drag in progress (driven globally from root `on_mouse_move`).
#[derive(Clone, Copy, Debug)]
pub struct VScrollDrag {
    pub(crate) group: usize,
    pub(crate) start_y: f32,
    pub(crate) start_scroll: usize,
    pub(crate) lines_per_px: f32,
}

impl SabiWorkbench {
    /// A theme color with its alpha, or `fallback` (`0xRRGGBBAA`).
    pub(crate) fn theme_rgba(&self, keys: &[&str], fallback: u32) -> Rgba {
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
        let measured_h = self
            .editor_bounds
            .get(group_idx.min(1))
            .map(|c| f32::from(c.get().size.height))
            .filter(|&h| h > 0.0);
        let height = measured_h.unwrap_or(tab.visible_line_count as f32 * self.metrics.line_height).max(row_px);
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
            for (row_idx, ml) in lines.lines.iter().enumerate() {
                if ml.doc_line >= start && ml.doc_line <= end {
                    let y = row_idx as f32 * row_px;
                    quads.push((gutter, y, width - gutter, row_px, selection));
                }
            }
        }
        let added = self.theme_rgba(&["minimapGutter.addedBackground", "editorGutter.addedBackground"], 0x2EA043FF);
        let modified = self.theme_rgba(&["minimapGutter.modifiedBackground", "editorGutter.modifiedBackground"], 0x0078D4FF);
        let deleted = self.theme_rgba(&["minimapGutter.deletedBackground", "editorGutter.deletedBackground"], 0xF85149FF);
        let find_hl = self.theme_rgba(&["minimap.findMatchHighlight", "editor.findMatchHighlightBackground"], 0xD18616CC);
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
            if line.has_find_match {
                quads.push((gutter, y, width - gutter, row_px.max(2.0), find_hl));
            }
        }

        let origin_y = Rc::new(Cell::new(0.0f32));
        let paint_origin = Rc::clone(&origin_y);
        let group = format!("minimap-{group_idx}");
        let dragging = self.minimap_drag.is_some_and(|d| d.group == group_idx);
        let slider = self.theme_rgba(&["minimapSlider.background"], 0x79797933);
        let slider_hover = self.theme_rgba(&["minimapSlider.hoverBackground"], 0x64646459);
        let slider_active = self.theme_rgba(&["minimapSlider.activeBackground"], 0xBFBFBF33);
        let slider_top = layout.slider_top * row_px;
        let slider_height = (layout.slider_rows * row_px).max(row_px);
        let first_line = layout.first_line;
        let visible = tab.visible_line_count;
        let row_doc_lines: Vec<usize> = lines.lines.iter().map(|l| l.doc_line).collect();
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
                    let oy = origin_y.get();
                    let y = f32::from(ev.position.y) - oy;
                    this.focused_group = group_idx;
                    let Some(tab) = this.active_tab_mut() else { return };
                    // Outside the slider: the clicked row's logical line comes to the middle of the editor first.
                    if y < slider_top || y > slider_top + slider_height {
                        let clicked_row = (y / row_px).max(0.0) as usize;
                        let line = row_doc_lines
                            .get(clicked_row)
                            .copied()
                            .unwrap_or(first_line + clicked_row);
                        tab.scroll_to_line(line.saturating_sub(visible / 2));
                    }
                    let rows_per_line = tab.minimap_layout(rows).ratio;
                    let start_scroll = tab.scroll_top_line;
                    this.minimap_drag = Some(MinimapDrag {
                        group: group_idx,
                        origin_y: oy,
                        start_y: y,
                        start_scroll,
                        rows_per_line,
                        row_px,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }

    /// 10px vertical editor scrollbar + overview ruler ticks (diagnostics & find matches).
    pub(crate) fn render_editor_vscrollbar(&self, group_idx: usize, tab: &EditorTab, cx: &mut Context<Self>) -> impl IntoElement {
        let total = tab.buffer.len_lines().max(1);
        let visible = tab.visible_line_count.max(1);
        let max_scroll = total.saturating_sub(5);
        let measured_h = self
            .editor_bounds
            .get(group_idx.min(1))
            .map(|c| f32::from(c.get().size.height))
            .filter(|&h| h > 0.0);
        let track_h = measured_h
            .unwrap_or(visible as f32 * self.metrics.line_height)
            .max(40.0);
        let needs_scroll = total > visible;

        let thumb_h = if needs_scroll {
            ((visible as f32 / total as f32) * track_h).clamp(24.0, track_h)
        } else {
            0.0
        };
        let travel = (track_h - thumb_h).max(1.0);
        let thumb_top = if max_scroll > 0 && needs_scroll {
            (tab.scroll_top_line.min(max_scroll) as f32 / max_scroll as f32) * travel
        } else {
            0.0
        };
        let lines_per_px = if needs_scroll && max_scroll > 0 {
            max_scroll as f32 / travel
        } else {
            0.0
        };

        // Overview ruler ticks: diagnostics + find matches.
        let mut ticks: Vec<(f32, f32, Rgba)> = Vec::new();
        let err_col = self.theme_rgba(&["editorOverviewRuler.errorForeground", "editorError.foreground"], 0xF14C4CCC);
        let warn_col = self.theme_rgba(&["editorOverviewRuler.warningForeground", "editorWarning.foreground"], 0xCCA700CC);
        let find_col = self.theme_rgba(&["editorOverviewRuler.findMatchForeground", "editor.findMatchHighlightBackground"], 0xD18616CC);
        let merge_cur_col = self.theme_rgba(&["editorOverviewRuler.currentContentForeground", "merge.currentHeaderBackground"], 0x40C8AECC);
        let merge_inc_col = self.theme_rgba(&["editorOverviewRuler.incomingContentForeground", "merge.incomingHeaderBackground"], 0x40A6FFCC);

        for c in tab.merge_conflicts().iter() {
            let y1 = (c.start_line as f32 / total as f32) * track_h;
            let y2 = (c.splitter_line as f32 / total as f32) * track_h;
            ticks.push((y1, 3.0, merge_cur_col));
            ticks.push((y2, 3.0, merge_inc_col));
        }

        if let Some(path) = tab.file_path.as_deref() {
            for diag in self.lsp_engine.diagnostics.iter().filter(|d| d.file_path == path) {
                let col = match diag.severity {
                    DiagnosticSeverity::Error => err_col,
                    DiagnosticSeverity::Warning => warn_col,
                    _ => continue,
                };
                let y = (diag.line as f32 / total as f32) * track_h;
                ticks.push((y, 3.0, col));
            }
        }
        if tab.find_open && !tab.find_query.is_empty() {
            let (matches, _) = tab.find_matches();
            if !matches.is_empty() {
                // One tick per 2 px of track holding a match: a binary search per slot, so every match
                // counts and the cost does not grow with the number of matches.
                let rope = tab.buffer.rope();
                let lines = rope.len_lines().max(1);
                let slots = (track_h / 2.0).ceil().max(1.0) as usize;
                let mut last_line = usize::MAX;
                for slot in 0..slots {
                    let first_line = slot * lines / slots;
                    if first_line == last_line {
                        continue;
                    }
                    last_line = first_line;
                    let end_line = ((slot + 1) * lines / slots).max(first_line + 1);
                    let start_char = rope.line_to_char(first_line);
                    let end_char = if end_line >= lines { usize::MAX } else { rope.line_to_char(end_line) };
                    let i = matches.partition_point(|r| r.start < start_char);
                    if matches.get(i).is_some_and(|r| r.start < end_char) {
                        ticks.push(((first_line as f32 / total as f32) * track_h, 2.0, find_col));
                    }
                }
            }
        }

        let origin_y = Rc::new(Cell::new(0.0f32));
        let paint_origin = Rc::clone(&origin_y);
        let dragging = self.vscroll_drag.is_some_and(|d| d.group == group_idx);
        let slider = self.theme_rgba(&["scrollbarSlider.background"], 0x79797966);
        let slider_hover = self.theme_rgba(&["scrollbarSlider.hoverBackground"], 0x646464B3);
        let slider_active = self.theme_rgba(&["scrollbarSlider.activeBackground"], 0xBFBFBF66);
        let border_col = self.c("editorOverviewRuler.border", 0x2B2B2B);

        div()
            .id(("vscroll", group_idx))
            .relative()
            .flex_shrink_0()
            .w(px(VSCROLLBAR_WIDTH_PX))
            .h_full()
            .border_l_1()
            .border_color(border_col)
            .bg(self.c("editor.background", 0x1F1F1F))
            .child(
                canvas(
                    move |bounds: Bounds<Pixels>, _, _| paint_origin.set(f32::from(bounds.origin.y)),
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        let w = f32::from(bounds.size.width);
                        for (y, h, color) in ticks {
                            let origin = bounds.origin + point(px(1.0), px(y));
                            window.paint_quad(fill(Bounds::new(origin, size(px((w - 2.0).max(2.0)), px(h))), color));
                        }
                    },
                )
                .size_full(),
            )
            .children(needs_scroll.then(|| {
                div()
                    .absolute()
                    .left_0()
                    .w_full()
                    .top(px(thumb_top))
                    .h(px(thumb_h))
                    .bg(if dragging { slider_active } else { slider })
                    .hover(move |s| s.bg(slider_hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.focused_group = group_idx;
                            let start_scroll = this.active_tab().map_or(0, |t| t.scroll_top_line);
                            this.vscroll_drag = Some(VScrollDrag {
                                group: group_idx,
                                start_y: f32::from(ev.position.y),
                                start_scroll,
                                lines_per_px,
                            });
                            cx.notify();
                        }),
                    )
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if !needs_scroll {
                        return;
                    }
                    this.focused_group = group_idx;
                    let y = (f32::from(ev.position.y) - origin_y.get()).clamp(0.0, track_h);
                    let target = ((y / track_h) * total as f32).round() as usize;
                    if let Some(tab) = this.active_tab_mut() {
                        tab.scroll_to_line(target.saturating_sub(visible / 2));
                        let start_scroll = tab.scroll_top_line;
                        this.vscroll_drag = Some(VScrollDrag {
                            group: group_idx,
                            start_y: f32::from(ev.position.y),
                            start_scroll,
                            lines_per_px,
                        });
                    }
                    cx.notify();
                }),
            )
    }
}
