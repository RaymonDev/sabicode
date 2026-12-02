//! Minimap model, ported from `reference/vscode/src/vs/editor/browser/viewParts/minimap/minimap.ts`:
//! `MinimapLayout.create` (which lines it shows and where the slider is) and `_renderLine` in blocks mode
//! (`editor.minimap.renderCharacters: false`): every character is a block in its token's color, blended
//! halfway into the background (`MinimapCharRenderer.blockRenderChar`), whitespace is left empty. The UI
//! paints the blocks; this module only decides what they are.

use super::*;

/// The lines a minimap shows and its slider, in minimap rows (one row per document line).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapLayout {
    /// First document line in the minimap.
    pub first_line: usize,
    /// Rows from the top of the minimap to the slider (the viewport).
    pub slider_top: f32,
    /// Rows the slider covers (the lines visible in the editor).
    pub slider_rows: f32,
    /// Minimap rows the slider moves per editor line scrolled (`computedSliderRatio`).
    pub ratio: f32,
}

/// One line of the minimap: non-blank runs as `(first column, end column, color)`, in visual columns
/// (tabs expanded), plus the line's change marker and whether it has a Find match.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinimapLine {
    /// 0-based logical document line represented by this minimap row.
    pub doc_line: usize,
    pub runs: Vec<(u32, u32, Rgba)>,
    pub diff: Option<GutterDiffKind>,
    pub has_find_match: bool,
}

/// What the minimap shows for one layout. Cached until the text, the theme, the layout or the
/// tokenizer's progress change.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinimapLines {
    pub first_line: usize,
    pub lines: Vec<MinimapLine>,
}

#[derive(Clone, PartialEq)]
pub(crate) struct MinimapKey {
    version: u64,
    theme: String,
    first_line: usize,
    rows: usize,
    max_columns: usize,
    tokenized: usize,
    head: Option<(usize, usize)>,
    find_key: Option<(String, FindOptions, Option<Range<usize>>)>,
    wrap: Option<WrapConfig>,
}

/// Time spent per frame tokenizing lines that only the minimap shows (the rest comes on later frames).
const MINIMAP_TOKENIZATION_BUDGET: Duration = Duration::from_millis(4);

/// `MinimapLayout.create` for a minimap of `rows` rows over `total` lines, `visible` of them in the editor,
/// scrolled to `scroll_top`, and at most `max_scroll` (SabiCode scrolls until 5 lines are left).
pub fn minimap_layout(total: usize, visible: usize, scroll_top: usize, max_scroll: usize, rows: usize) -> MinimapLayout {
    let max_scroll = max_scroll.max(scroll_top).max(1) as f32;
    let slider_rows = visible as f32;
    if total <= rows {
        // Everything fits: the slider moves over the lines themselves.
        let max_slider_top = (total as f32 - 1.0).min(rows as f32 - slider_rows).max(0.0);
        return MinimapLayout { first_line: 0, slider_top: scroll_top as f32, slider_rows, ratio: max_slider_top / max_scroll };
    }
    // The slider goes from the top to the bottom of the minimap while the editor scrolls from the first
    // to the last line, and the minimap scrolls under it to keep the viewport's lines inside it.
    let max_slider_top = (rows as f32 - slider_rows).max(0.0);
    let ratio = max_slider_top / max_scroll;
    let slider_top = scroll_top as f32 * ratio;
    let first_line = ((scroll_top as f32 - slider_top).floor().max(0.0) as usize).min(total.saturating_sub(rows));
    MinimapLayout { first_line, slider_top: scroll_top as f32 - first_line as f32, slider_rows, ratio }
}

/// Mixes `color` halfway into `background` (`blockRenderChar` with an opaque `minimap.foregroundOpacity`).
fn block_color(color: Rgba, background: Rgba) -> Rgba {
    let mix = |c: u8, b: u8| (b as f32 + (c as f32 - b as f32) * 0.5).round() as u8;
    Rgba::new(mix(color.r, background.r), mix(color.g, background.g), mix(color.b, background.b), 0xFF)
}

/// Non-blank runs of one line's highlight spans, cut at `max_columns`.
fn line_runs(spans: &[HighlightSpan], tab_size: usize, max_columns: usize, background: Rgba) -> Vec<(u32, u32, Rgba)> {
    let mut runs: Vec<(u32, u32, Rgba)> = Vec::new();
    let mut column = 0usize;
    for span in spans {
        let color = block_color(span.color, background);
        for ch in span.text.chars() {
            if column >= max_columns {
                return runs;
            }
            match ch {
                '\t' => column += tab_size - column % tab_size,
                ' ' | '\r' | '\n' => column += 1,
                _ => {
                    match runs.last_mut() {
                        Some(last) if last.1 as usize == column && last.2 == color => last.1 += 1,
                        _ => runs.push((column as u32, column as u32 + 1, color)),
                    }
                    column += 1;
                }
            }
        }
    }
    runs
}

/// Slices a line's visual-column runs into one run list per wrapped row of `breaks`.
fn slice_runs_for_wrap(
    runs: &[(u32, u32, Rgba)],
    breaks: &LineBreaks,
    max_columns: usize,
) -> Vec<Vec<(u32, u32, Rgba)>> {
    let mut out = Vec::with_capacity(breaks.row_count());
    let max_c = max_columns as u32;
    for r in 0..breaks.row_count() {
        let (col_start, col_end) = breaks.row_columns(r);
        let indent = if r == 0 { 0 } else { breaks.indent };
        let cs = col_start as u32;
        let ce = col_end as u32;
        let ind = indent as u32;
        let mut row_runs = Vec::new();
        for &(s, e, color) in runs {
            if e <= cs || s >= ce {
                continue;
            }
            let local_s = (s.max(cs) - cs + ind).min(max_c);
            let local_e = (e.min(ce) - cs + ind).min(max_c);
            if local_e > local_s {
                row_runs.push((local_s, local_e, color));
            }
        }
        out.push(row_runs);
    }
    out
}

impl EditorTab {
    /// Minimap layout for a minimap of `rows` rows.
    pub fn minimap_layout(&self, rows: usize) -> MinimapLayout {
        let total = self.buffer.len_lines();
        minimap_layout(total, self.visible_line_count, self.scroll_top_line, total.saturating_sub(5), rows)
    }

    /// Scrolls so `line` is the first visible line (clamped like the scroll wheel).
    pub fn scroll_to_line(&mut self, line: usize) {
        self.scroll_top_line = line.min(self.buffer.len_lines().saturating_sub(5));
        self.scroll_top_row = 0;
    }

    /// The minimap's lines for a minimap of `rows` rows and `max_columns` columns, colored like the editor
    /// (TextMate tokens, or the fallback highlighter until the tokenizer reaches them).
    pub fn minimap_lines(&self, theme: &VsCodeTheme, rows: usize, max_columns: usize) -> Arc<MinimapLines> {
        let first_line = self.minimap_layout(rows).first_line;
        self.ensure_view_cache();
        let has_textmate = self.sync_token_cache(theme);
        let tokenized = self.token_cache.borrow().as_ref().map_or(0, |c| c.states.len());
        let find_key = (self.find_open && !self.find_query.is_empty()).then(|| {
            (
                self.find_query.clone(),
                self.find_options,
                self.find_options.find_in_selection.then(|| self.find_selection_scope.clone()).flatten(),
            )
        });
        let key = MinimapKey {
            version: self.buffer.version(),
            theme: theme.name.clone(),
            first_line,
            rows,
            max_columns,
            tokenized,
            head: self.git_head_text.as_deref().map(|s| (s.as_ptr() as usize, s.len())),
            find_key,
            wrap: self.wrap,
        };
        if let Some((cached_key, lines)) = self.minimap_cache.borrow().as_ref()
            && *cached_key == key
        {
            return Arc::clone(lines);
        }

        let background = theme.color_or("minimap.background", theme.color_or("editor.background", Rgba::new(0x1F, 0x1F, 0x1F, 0xFF)));
        let rope = self.buffer.rope();
        let end = (first_line + rows).min(rope.len_lines());
        let mut find_match_lines: HashSet<usize> = HashSet::new();
        if self.find_open && !self.find_query.is_empty() {
            let (matches, _) = self.find_matches();
            for r in matches.iter() {
                let s = rope.char_to_line(r.start.min(rope.len_chars()));
                let e = rope.char_to_line(r.end.saturating_sub(1).min(rope.len_chars()));
                for l in s.max(first_line)..=e.min(end.saturating_sub(1)) {
                    find_match_lines.insert(l);
                }
            }
        }
        let deadline = Instant::now() + MINIMAP_TOKENIZATION_BUDGET;
        let mut pending = false;
        let mut lines = Vec::with_capacity(end - first_line);
        let run_limit = if self.wrap.is_some() { usize::MAX } else { max_columns };
        {
            let mut slot = self.token_cache.borrow_mut();
            let view = self.view_cache.borrow();
            for line in first_line..end {
                if lines.len() >= rows {
                    break;
                }
                let mut runs = None;
                if has_textmate && let Some(cache) = slot.as_mut() {
                    // Like `textmate_spans`, without copying the spans.
                    while cache.states.len() <= line && Instant::now() < deadline {
                        let next = cache.states.len() - 1;
                        self.tokenize_cached_line(cache, next, theme);
                    }
                    if cache.states.len() > line && !matches!(cache.spans.get(line), Some(Some(_))) {
                        self.tokenize_cached_line(cache, line, theme);
                    }
                    if let Some(Some(spans)) = cache.spans.get(line) {
                        runs = Some(line_runs(spans, self.tab_size.max(1), run_limit, background));
                    } else {
                        pending = true;
                    }
                }
                let runs = runs.unwrap_or_else(|| {
                    let spans = highlight_line(&line_without_eol(&rope, line), &self.language.id, theme);
                    line_runs(&spans, self.tab_size.max(1), run_limit, background)
                });
                let diff = view.as_ref().and_then(|v| v.diff_markers.get(&line).copied());
                let has_find_match = find_match_lines.contains(&line);
                if let Some(wrap_cfg) = self.wrap {
                    let raw = line_without_eol(&rope, line);
                    let chars: Vec<char> = raw.chars().collect();
                    if let Some(breaks) = compute_line_breaks(&chars, self.tab_size.max(1), wrap_cfg) {
                        for (r_idx, row_runs) in slice_runs_for_wrap(&runs, &breaks, max_columns).into_iter().enumerate() {
                            if lines.len() >= rows {
                                break;
                            }
                            lines.push(MinimapLine {
                                doc_line: line,
                                runs: row_runs,
                                diff: if r_idx == 0 { diff } else { None },
                                has_find_match,
                            });
                        }
                        continue;
                    }
                }
                let clipped_runs = if run_limit == usize::MAX {
                    let mc = max_columns as u32;
                    runs.into_iter()
                        .filter(|&(s, _, _)| s < mc)
                        .map(|(s, e, c)| (s, e.min(mc), c))
                        .collect()
                } else {
                    runs
                };
                lines.push(MinimapLine {
                    doc_line: line,
                    runs: clipped_runs,
                    diff,
                    has_find_match,
                });
            }
        }
        if pending {
            self.tokenization_pending.set(true);
        }
        let tokenized = self.token_cache.borrow().as_ref().map_or(0, |c| c.states.len());
        let lines = Arc::new(MinimapLines { first_line, lines });
        *self.minimap_cache.borrow_mut() = Some((MinimapKey { tokenized, ..key }, Arc::clone(&lines)));
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_documents_fit_and_the_slider_follows_the_scroll() {
        let l = minimap_layout(100, 30, 0, 95, 300);
        assert_eq!((l.first_line, l.slider_top, l.slider_rows), (0, 0.0, 30.0));
        let l = minimap_layout(100, 30, 40, 95, 300);
        assert_eq!((l.first_line, l.slider_top), (0, 40.0));
    }

    #[test]
    fn long_documents_scroll_the_minimap_under_the_slider() {
        // 1000 lines, 30 visible, 300 rows: the slider moves 270 rows while the editor scrolls 995 lines.
        let top = minimap_layout(1000, 30, 0, 995, 300);
        assert_eq!((top.first_line, top.slider_top), (0, 0.0));
        let bottom = minimap_layout(1000, 30, 995, 995, 300);
        assert_eq!(bottom.first_line, 700, "the last rows of the minimap are the last lines");
        assert!((bottom.slider_top - 295.0).abs() < 0.01);
        let middle = minimap_layout(1000, 30, 500, 995, 300);
        // The viewport's first line sits under the slider.
        assert_eq!(middle.first_line + middle.slider_top.round() as usize, 500);
        assert!(middle.slider_top > 100.0 && middle.slider_top < 170.0);
        assert!((middle.ratio - 270.0 / 995.0).abs() < 1e-4);
    }

    #[test]
    fn runs_skip_whitespace_and_expand_tabs() {
        let bg = Rgba::new(0, 0, 0, 255);
        let white = Rgba::new(200, 100, 50, 255);
        let span = |text: &str, color| HighlightSpan {
            byte_range: 0..text.len(),
            text: text.into(),
            scope: String::new(),
            color,
            italic: false,
            bold: false,
        };
        let spans = [span("\tlet", white), span(" x", white), span(" = 1;", Rgba::new(0, 0, 200, 255))];
        let runs = line_runs(&spans, 4, 120, bg);
        let half = Rgba::new(100, 50, 25, 255);
        assert_eq!(runs[0], (4, 7, half));
        assert_eq!(runs[1], (8, 9, half));
        assert_eq!(runs[2].0..runs[2].1, 10..11);
        assert_eq!(runs[3].0..runs[3].1, 12..14);
        // Cut at the minimap's width.
        assert_eq!(line_runs(&spans, 4, 6, bg), vec![(4, 6, half)]);
    }

    #[test]
    fn lines_follow_the_document_and_the_cache() {
        let reg = SyntaxRegistry::new();
        let mut tab = EditorTab::new_untitled("a.rs", &"fn main() {}\n\n    let x = 1;\n".repeat(50), reg.detect_language("a.rs"));
        let theme = VsCodeTheme::dark_modern_default();
        let lines = tab.minimap_lines(&theme, 300, 100);
        assert_eq!(lines.first_line, 0);
        assert_eq!(lines.lines.len(), 151);
        assert!(lines.lines[1].runs.is_empty(), "blank line");
        assert_eq!(lines.lines[2].runs[0].0, 4, "indentation is empty");
        assert!(Arc::ptr_eq(&lines, &tab.minimap_lines(&theme, 300, 100)), "cached");
        tab.cursors = vec![Cursor::new(0)];
        tab.insert_text("x");
        assert!(!Arc::ptr_eq(&lines, &tab.minimap_lines(&theme, 300, 100)), "an edit invalidates it");
        tab.git_head_text = Some(String::new());
        assert_eq!(tab.minimap_lines(&theme, 300, 100).lines[0].diff, Some(GutterDiffKind::Added));
    }

    #[test]
    fn wrapped_lines_emit_multiple_minimap_rows() {
        let reg = SyntaxRegistry::new();
        let theme = VsCodeTheme::dark_modern_default();
        let mut tab = EditorTab::new_untitled(
            "wrap.rs",
            "    alpha beta gamma delta epsilon\nshort\n",
            reg.detect_language("wrap.rs"),
        );
        tab.wrap = Some(WrapConfig { column: 16, indent: WrappingIndent::Same });
        let mm = tab.minimap_lines(&theme, 50, 40);
        // Line 0 wraps into multiple minimap rows, all tagged with `doc_line == 0`, followed by line 1.
        let line0_rows: Vec<&MinimapLine> = mm.lines.iter().filter(|l| l.doc_line == 0).collect();
        assert!(line0_rows.len() >= 2, "expected wrapped minimap rows, got {}", line0_rows.len());
        assert_eq!(line0_rows[1].runs[0].0, 4, "continuation row preserves wrap indent");
        assert!(mm.lines.iter().any(|l| l.doc_line == 1));
    }
}
