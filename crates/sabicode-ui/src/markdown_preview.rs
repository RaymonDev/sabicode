//! Built-in Rendered Markdown Preview (`markdown.showPreview` / `Ctrl+Shift+V` and
//! `markdown.showPreviewToSide` / `Ctrl+K V`), ported in spirit from
//! `reference/vscode/extensions/markdown-language-features/`.
//!
//! Rendered 100% natively in Rust + GPUI (works across Windows, macOS and Linux with zero webview
//! memory overhead):
//! - Headings (`#`..`######`) with dividers on H1/H2
//! - Inline spans: `**bold**`, `*italic*`, `~~strikethrough~~`, `` `code` ``, `[links](url)`, `![img](path)`
//! - Fenced code blocks highlighted with the built-in lexer (`highlight_line`) + Copy button
//! - GFM tables, nested ordered/unordered lists, task lists (`- [x]` / `- [ ]`), blockquotes, horizontal rules
//! - Live updates as you edit the shared `TextBuffer` + synchronized scrolling with the source editor

use std::path::{Path, PathBuf};

use gpui::{ClipboardItem, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px, rgba};
use sabicode_editor::{EditorTab, SpecialTab};
use sabicode_syntax::highlight_line;

use crate::palette::tca;
use crate::webview_view::open_external;
use crate::{MONO_FONT, SabiWorkbench, UI_FONT, codicon, codicons};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdInline {
    Text(String),
    Bold(String),
    Italic(String),
    Strike(String),
    Code(String),
    Link { label: String, url: String },
    Image { alt: String, src: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        source_line: usize,
        level: u8,
        inlines: Vec<MdInline>,
    },
    Paragraph {
        source_line: usize,
        inlines: Vec<MdInline>,
    },
    CodeFence {
        source_line: usize,
        lang: String,
        code: String,
    },
    Blockquote {
        source_line: usize,
        inlines: Vec<MdInline>,
    },
    ListItem {
        source_line: usize,
        indent: usize,
        ordered: Option<String>,
        checked: Option<bool>,
        inlines: Vec<MdInline>,
    },
    Table {
        source_line: usize,
        headers: Vec<Vec<MdInline>>,
        rows: Vec<Vec<Vec<MdInline>>>,
    },
    Rule {
        source_line: usize,
    },
}

impl MdBlock {
    pub fn source_line(&self) -> usize {
        match self {
            Self::Heading { source_line, .. }
            | Self::Paragraph { source_line, .. }
            | Self::CodeFence { source_line, .. }
            | Self::Blockquote { source_line, .. }
            | Self::ListItem { source_line, .. }
            | Self::Table { source_line, .. }
            | Self::Rule { source_line } => *source_line,
        }
    }
}

/// Parses inline Markdown syntax (`**bold**`, `*italic*`, `~~strike~~`, `` `code` ``, `[link](url)`, `![img](src)`).
pub fn parse_md_inlines(input: &str) -> Vec<MdInline> {
    let mut out = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut plain = String::new();

    let flush = |plain: &mut String, out: &mut Vec<MdInline>| {
        if !plain.is_empty() {
            out.push(MdInline::Text(std::mem::take(plain)));
        }
    };

    while i < bytes.len() {
        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end_rel) = input[i + 1..].find('`')
        {
            flush(&mut plain, &mut out);
            out.push(MdInline::Code(input[i + 1..i + 1 + end_rel].to_string()));
            i += end_rel + 2;
            continue;
        }
        // Image: ![alt](src)
        if bytes[i] == b'!'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some(close_b) = input[i + 2..].find("](")
        {
            let after_b = i + 2 + close_b + 2;
            if let Some(close_p) = input[after_b..].find(')') {
                flush(&mut plain, &mut out);
                let alt = input[i + 2..i + 2 + close_b].to_string();
                let src = input[after_b..after_b + close_p].trim().to_string();
                out.push(MdInline::Image { alt, src });
                i = after_b + close_p + 1;
                continue;
            }
        }
        // Link: [label](url)
        if bytes[i] == b'['
            && let Some(close_b) = input[i + 1..].find("](")
        {
            let after_b = i + 1 + close_b + 2;
            if let Some(close_p) = input[after_b..].find(')') {
                flush(&mut plain, &mut out);
                let label = input[i + 1..i + 1 + close_b].to_string();
                let url = input[after_b..after_b + close_p].trim().to_string();
                out.push(MdInline::Link { label, url });
                i = after_b + close_p + 1;
                continue;
            }
        }
        // Bold: **...** or __...__
        if (input[i..].starts_with("**") || input[i..].starts_with("__")) && i + 2 < bytes.len() {
            let delim = &input[i..i + 2];
            if let Some(end_rel) = input[i + 2..].find(delim)
                && end_rel > 0
            {
                flush(&mut plain, &mut out);
                out.push(MdInline::Bold(input[i + 2..i + 2 + end_rel].to_string()));
                i += end_rel + 4;
                continue;
            }
        }
        // Strikethrough: ~~...~~
        if input[i..].starts_with("~~")
            && i + 2 < bytes.len()
            && let Some(end_rel) = input[i + 2..].find("~~")
            && end_rel > 0
        {
            flush(&mut plain, &mut out);
            out.push(MdInline::Strike(input[i + 2..i + 2 + end_rel].to_string()));
            i += end_rel + 4;
            continue;
        }
        // Italic: *...* or _..._
        if (bytes[i] == b'*' || bytes[i] == b'_') && i + 1 < bytes.len() && bytes[i + 1] != b' ' {
            let delim = bytes[i] as char;
            if let Some(end_rel) = input[i + 1..].find(delim)
                && end_rel > 0
            {
                flush(&mut plain, &mut out);
                out.push(MdInline::Italic(input[i + 1..i + 1 + end_rel].to_string()));
                i += end_rel + 2;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        plain.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut plain, &mut out);
    out
}

fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') {
        return false;
    }
    let cells: Vec<&str> = t.trim_matches('|').split('|').collect();
    !cells.is_empty()
        && cells.iter().all(|c| {
            let s = c.trim();
            !s.is_empty() && s.bytes().all(|b| matches!(b, b'-' | b':' | b' '))
        })
}

fn split_table_row(line: &str) -> Vec<Vec<MdInline>> {
    line.trim()
        .trim_matches('|')
        .split('|')
        .map(|c| parse_md_inlines(c.trim()))
        .collect()
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3
        && matches!(chars[0], '-' | '*' | '_')
        && chars.iter().all(|&c| c == chars[0])
}

/// Parses a Markdown document into source-line-tagged blocks for rendering and scroll sync.
pub fn parse_markdown_doc(src: &str) -> Vec<MdBlock> {
    let lines: Vec<&str> = src.lines().collect();
    let mut blocks = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let raw = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block (``` or ~~~)
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence_ch = trimmed.as_bytes()[0];
            let fence_len = trimmed.bytes().take_while(|&b| b == fence_ch).count();
            let lang = trimmed[fence_len..].split_whitespace().next().unwrap_or("").to_string();
            let start_line = i;
            i += 1;
            let mut code = String::new();
            while i < lines.len() {
                let l = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
                let lt = l.trim();
                if lt.bytes().take_while(|&b| b == fence_ch).count() >= fence_len
                    && lt.bytes().skip(fence_len).all(|b| b == fence_ch || b.is_ascii_whitespace())
                {
                    i += 1;
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(l);
                i += 1;
            }
            blocks.push(MdBlock::CodeFence {
                source_line: start_line,
                lang,
                code,
            });
            continue;
        }

        // ATX Heading (# .. ######)
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            let text = trimmed[hashes + 1..].trim().trim_end_matches('#').trim();
            blocks.push(MdBlock::Heading {
                source_line: i,
                level: hashes as u8,
                inlines: parse_md_inlines(text),
            });
            i += 1;
            continue;
        }

        // Horizontal rule
        if is_horizontal_rule(trimmed) {
            blocks.push(MdBlock::Rule { source_line: i });
            i += 1;
            continue;
        }

        // GFM Table (header row + separator row)
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1]) {
            let start_line = i;
            let headers = split_table_row(trimmed);
            i += 2;
            let mut rows = Vec::new();
            while i < lines.len() {
                let r = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
                if r.is_empty() || !r.contains('|') {
                    break;
                }
                rows.push(split_table_row(r));
                i += 1;
            }
            blocks.push(MdBlock::Table {
                source_line: start_line,
                headers,
                rows,
            });
            continue;
        }

        // Blockquote
        if let Some(rest) = trimmed.strip_prefix('>') {
            let start_line = i;
            let mut joined = rest.trim().to_string();
            i += 1;
            while i < lines.len() {
                let l = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
                if let Some(r) = l.strip_prefix('>') {
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    joined.push_str(r.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Blockquote {
                source_line: start_line,
                inlines: parse_md_inlines(&joined),
            });
            continue;
        }

        // Unordered or task list item
        let leading_spaces = raw.bytes().take_while(|&b| b == b' ' || b == b'\t').count();
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let (checked, body) = if let Some(b) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
                (Some(true), b)
            } else if let Some(b) = rest.strip_prefix("[ ] ") {
                (Some(false), b)
            } else {
                (None, rest)
            };
            blocks.push(MdBlock::ListItem {
                source_line: i,
                indent: leading_spaces / 2,
                ordered: None,
                checked,
                inlines: parse_md_inlines(body.trim()),
            });
            i += 1;
            continue;
        }

        // Ordered list item (`1. ...`)
        let digits = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && trimmed.as_bytes().get(digits) == Some(&b'.')
            && trimmed.as_bytes().get(digits + 1) == Some(&b' ')
        {
            let num = format!("{}.", &trimmed[..digits]);
            let body = &trimmed[digits + 2..];
            blocks.push(MdBlock::ListItem {
                source_line: i,
                indent: leading_spaces / 2,
                ordered: Some(num),
                checked: None,
                inlines: parse_md_inlines(body.trim()),
            });
            i += 1;
            continue;
        }

        // Plain HTML img tag fallback (e.g. `<img src="..." alt="...">` in READMEs)
        if trimmed.starts_with('<') && trimmed.contains("<img")
            && let Some(src) = extract_html_attr(trimmed, "src")
        {
            let alt = extract_html_attr(trimmed, "alt").unwrap_or_default();
            blocks.push(MdBlock::Paragraph {
                source_line: i,
                inlines: vec![MdInline::Image { alt, src }],
            });
            i += 1;
            continue;
        }

        // Paragraph (accumulate consecutive plain lines)
        let start_line = i;
        let mut para = trimmed.to_string();
        i += 1;
        while i < lines.len() {
            let next = lines[i].strip_suffix('\r').unwrap_or(lines[i]).trim();
            if next.is_empty()
                || next.starts_with('#')
                || next.starts_with("```")
                || next.starts_with("~~~")
                || next.starts_with('>')
                || next.starts_with("- ")
                || next.starts_with("* ")
                || next.starts_with("+ ")
                || is_horizontal_rule(next)
            {
                break;
            }
            para.push(' ');
            para.push_str(next);
            i += 1;
        }
        blocks.push(MdBlock::Paragraph {
            source_line: start_line,
            inlines: parse_md_inlines(&para),
        });
    }

    blocks
}

fn extract_html_attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let needle = format!("{name}={q}");
        if let Some(pos) = tag.find(&needle) {
            let rest = &tag[pos + needle.len()..];
            if let Some(end) = rest.find(q) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

pub fn is_markdown_tab(tab: &EditorTab) -> bool {
    tab.language.id.eq_ignore_ascii_case("markdown")
        || tab.file_path.as_deref().is_some_and(|p| {
            matches!(
                p.extension().and_then(|e| e.to_str()).map(|s| s.to_ascii_lowercase()).as_deref(),
                Some("md" | "markdown" | "mdown" | "mkd")
            )
        })
}

impl SabiWorkbench {
    /// Opens a live Markdown Preview tab (`markdown.showPreview` / `markdown.showPreviewToSide`).
    pub(crate) fn open_markdown_preview(&mut self, to_side: bool) {
        self.leave_custom_editors();
        let Some(source) = self.active_tab().filter(|t| is_markdown_tab(t) && t.special.is_none()).cloned() else {
            self.status_message = "Open a Markdown file to preview.".into();
            return;
        };
        let preview_title = format!("Preview {}", source.title);

        if to_side {
            self.split_editor_active = true;
            if let Some(idx) = self.split_tabs.iter().position(|t| {
                matches!(t.special, Some(SpecialTab::MarkdownPreview { .. }))
                    && (t.buffer.ptr_eq(&source.buffer) || t.title == preview_title)
            }) {
                self.active_split_tab_idx = idx;
                return;
            }
            let preview = EditorTab::new_markdown_preview(&source);
            self.split_tabs.push(preview);
            self.active_split_tab_idx = self.split_tabs.len() - 1;
        } else {
            let target = if self.focused_group == 1 && self.split_editor_active {
                &mut self.split_tabs
            } else {
                &mut self.tabs
            };
            if let Some(idx) = target.iter().position(|t| {
                matches!(t.special, Some(SpecialTab::MarkdownPreview { .. }))
                    && (t.buffer.ptr_eq(&source.buffer) || t.title == preview_title)
            }) {
                if self.focused_group == 1 && self.split_editor_active {
                    self.active_split_tab_idx = idx;
                } else {
                    self.active_tab_idx = idx;
                }
                return;
            }
            let preview = EditorTab::new_markdown_preview(&source);
            target.push(preview);
            if self.focused_group == 1 && self.split_editor_active {
                self.active_split_tab_idx = target.len() - 1;
            } else {
                self.active_tab_idx = target.len() - 1;
            }
        }
    }

    /// Switches from a Markdown Preview tab back to its source editor (`markdown.showSource`).
    pub(crate) fn open_markdown_source(&mut self, tab_id: u64) {
        let Some(path) = self.tab_by_id(tab_id).and_then(|t| t.file_path.clone()) else {
            return;
        };
        self.open_or_focus_file(&path);
    }

    /// Synchronizes any open Markdown Preview tab sharing the active `.md` tab's buffer to its `scroll_top_line`.
    pub(crate) fn sync_markdown_previews_from_active(&mut self) {
        let Some((buf, top_line)) = self
            .active_tab()
            .filter(|t| t.special.is_none() && is_markdown_tab(t))
            .map(|t| (t.buffer.share(), t.scroll_top_line))
        else {
            return;
        };
        for t in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()) {
            if t.buffer.ptr_eq(&buf)
                && let Some(SpecialTab::MarkdownPreview { sync_line, .. }) = t.special.as_mut()
            {
                *sync_line = top_line;
            }
        }
    }

    /// Renders a live native GPUI Markdown Preview pane.
    pub(crate) fn render_markdown_preview(
        &self,
        group_idx: usize,
        tab: &EditorTab,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (source_path, sync_line) = match tab.special.as_ref() {
            Some(SpecialTab::MarkdownPreview { source_path, sync_line }) => (source_path.clone(), *sync_line),
            _ => (tab.file_path.clone(), 0),
        };
        let base_dir = source_path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.workspace_root.clone());
        let tab_id = tab.id;
        let text = tab.buffer.text();
        let blocks = parse_markdown_doc(&text);

        // Synchronized scroll: skip leading blocks above the source editor's `sync_line` when scrolled.
        let first_block_idx = if sync_line == 0 {
            0
        } else {
            blocks
                .iter()
                .position(|b| b.source_line() >= sync_line)
                .unwrap_or_else(|| blocks.len().saturating_sub(1))
        };

        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let bar_bg = self.c("editorGroupHeader.tabsBackground", 0x181818);
        let border_col = self.c("panel.border", 0x2B2B2B);
        let fg = self.c("editor.foreground", 0xCCCCCC);
        let muted = self.c("descriptionForeground", 0x9D9D9D);
        let link_fg = self.c("textLink.foreground", 0x3794FF);
        let code_bg = self.c("textCodeBlock.background", 0x24201B);
        let quote_border = self.c("textBlockQuote.border", 0x0078D4);
        let accent = self.c("focusBorder", 0x0078D4);

        let toolbar = div()
            .h(px(30.0))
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
            .text_size(px(11.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_color(muted)
                    .child(codicon(codicons::CODE, 14.0))
                    .child(SharedString::from(if sync_line > 0 {
                        format!("Markdown Preview · Synced to line {}", sync_line + 1)
                    } else {
                        "Markdown Preview · Live".to_string()
                    })),
            )
            .child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(border_col)
                    .text_color(fg)
                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                    .child("Show Source")
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.open_markdown_source(tab_id);
                            cx.notify();
                        }),
                    ),
            );

        let render_inlines = |inlines: &[MdInline], font_px: f32, bold_default: bool, cx: &mut Context<Self>| -> gpui::Div {
            let mut row = div()
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap_y(px(2.0))
                .font_family(UI_FONT)
                .text_size(px(font_px))
                .text_color(fg);
            for item in inlines {
                match item {
                    MdInline::Text(s) => {
                        row = row.child(
                            div()
                                .when(bold_default, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .child(SharedString::from(s.clone())),
                        );
                    }
                    MdInline::Bold(s) => {
                        row = row.child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .child(SharedString::from(s.clone())),
                        );
                    }
                    MdInline::Italic(s) => {
                        row = row.child(div().italic().child(SharedString::from(s.clone())));
                    }
                    MdInline::Strike(s) => {
                        row = row.child(
                            div()
                                .line_through()
                                .text_color(muted)
                                .child(SharedString::from(s.clone())),
                        );
                    }
                    MdInline::Code(s) => {
                        row = row.child(
                            div()
                                .mx(px(2.0))
                                .px(px(4.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(code_bg)
                                .border_1()
                                .border_color(border_col)
                                .font_family(MONO_FONT)
                                .text_size(px((font_px - 1.5).max(11.0)))
                                .child(SharedString::from(s.clone())),
                        );
                    }
                    MdInline::Link { label, url } => {
                        let target_url = url.clone();
                        let base_for_link = base_dir.clone();
                        row = row.child(
                            div()
                                .text_color(link_fg)
                                .underline()
                                .hover(|s| s.opacity(0.85).cursor_pointer())
                                .child(SharedString::from(label.clone()))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        if target_url.starts_with("http://")
                                            || target_url.starts_with("https://")
                                            || target_url.starts_with("mailto:")
                                        {
                                            open_external(&target_url);
                                        } else if !target_url.starts_with('#') {
                                            let clean = target_url.split('#').next().unwrap_or(&target_url);
                                            let candidate = base_for_link.join(clean);
                                            if candidate.is_file() {
                                                this.open_or_focus_file(&candidate);
                                                cx.notify();
                                            }
                                        }
                                    }),
                                ),
                        );
                    }
                    MdInline::Image { alt, src } => {
                        let resolved = resolve_md_image_path(&base_dir, src);
                        if let Some(p) = resolved {
                            row = row.child(
                                div()
                                    .my(px(4.0))
                                    .max_w_full()
                                    .child(gpui::img(p).max_w(px(640.0)).max_h(px(420.0)).object_fit(gpui::ObjectFit::Contain)),
                            );
                        } else if !alt.is_empty() {
                            row = row.child(div().text_color(muted).child(SharedString::from(format!("[image: {alt}]"))));
                        }
                    }
                }
            }
            row
        };

        let mut content = div()
            .w_full()
            .max_w(px(860.0))
            .flex()
            .flex_col()
            .gap(px(10.0));

        for block in blocks.iter().skip(first_block_idx) {
            match block {
                MdBlock::Heading { level, inlines, .. } => {
                    let size = match level {
                        1 => 24.0,
                        2 => 19.0,
                        3 => 16.0,
                        4 => 14.5,
                        _ => 13.5,
                    };
                    content = content.child(
                        div()
                            .w_full()
                            .pt(px(if *level <= 2 { 8.0 } else { 4.0 }))
                            .pb(px(if *level <= 2 { 4.0 } else { 0.0 }))
                            .when(*level <= 2, |d| d.border_b_1().border_color(border_col))
                            .child(render_inlines(inlines, size, true, cx)),
                    );
                }
                MdBlock::Paragraph { inlines, .. } => {
                    content = content.child(render_inlines(inlines, 14.0, false, cx));
                }
                MdBlock::Rule { .. } => {
                    content = content.child(div().w_full().h(px(1.0)).my(px(6.0)).bg(border_col));
                }
                MdBlock::Blockquote { inlines, .. } => {
                    content = content.child(
                        div()
                            .w_full()
                            .pl(px(12.0))
                            .py(px(4.0))
                            .border_l_2()
                            .border_color(quote_border)
                            .bg(tca(0xFFFFFF06))
                            .child(render_inlines(inlines, 13.5, false, cx)),
                    );
                }
                MdBlock::ListItem { indent, ordered, checked, inlines, .. } => {
                    let marker = if let Some(done) = checked {
                        div()
                            .w(px(16.0))
                            .flex_shrink_0()
                            .text_color(if *done { accent } else { muted })
                            .child(codicon(if *done { codicons::CHECK } else { codicons::DASH }, 13.0))
                    } else if let Some(num) = ordered {
                        div()
                            .min_w(px(18.0))
                            .flex_shrink_0()
                            .text_size(px(13.0))
                            .text_color(muted)
                            .child(SharedString::from(num.clone()))
                    } else {
                        div()
                            .w(px(14.0))
                            .flex_shrink_0()
                            .text_size(px(13.0))
                            .text_color(muted)
                            .child("•")
                    };
                    content = content.child(
                        div()
                            .w_full()
                            .pl(px((*indent as f32) * 18.0 + 4.0))
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(6.0))
                            .child(marker)
                            .child(div().flex_1().min_w(px(0.0)).child(render_inlines(inlines, 14.0, false, cx))),
                    );
                }
                MdBlock::CodeFence { lang, code, .. } => {
                    let code_for_copy = code.clone();
                    let lang_label = if lang.is_empty() { "text".to_string() } else { lang.clone() };
                    let lang_id = self.syntax_registry.language_by_id(&lang_label).id;
                    let code_lines: Vec<gpui::Div> = code
                        .lines()
                        .map(|line| {
                            // Plain text (no or an unknown language) is not colored, as in VS Code.
                            let plain = lang_id == "plaintext";
                            let spans = if plain { Vec::new() } else { highlight_line(line, &lang_id, &self.theme) };
                            div()
                                .when(plain, |d| d.text_color(fg).child(SharedString::from(line.to_string())))
                                .min_h(px(19.0))
                                .w_full()
                                .flex()
                                .flex_row()
                                .whitespace_nowrap()
                                .children(spans.into_iter().map(|sp| {
                                    div()
                                        .text_color(rgba(sp.color.to_u32()))
                                        .when(sp.italic, |d| d.italic())
                                        .when(sp.bold, |d| d.font_weight(FontWeight::BOLD))
                                        .child(SharedString::from(sp.text))
                                }))
                        })
                        .collect();

                    content = content.child(
                        div()
                            .w_full()
                            .rounded(px(4.0))
                            .bg(code_bg)
                            .border_1()
                            .border_color(border_col)
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(10.0))
                                    .border_b_1()
                                    .border_color(border_col)
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child(SharedString::from(lang_label))
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .rounded(px(3.0))
                                            .hover(|s| s.bg(tca(0xFFFFFF14)).text_color(fg).cursor_pointer())
                                            .child("Copy")
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(code_for_copy.clone()));
                                                    this.status_message = "Code block copied.".into();
                                                    cx.notify();
                                                }),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .p(px(10.0))
                                    .font_family(MONO_FONT)
                                    .text_size(px(13.0))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .children(code_lines),
                            ),
                    );
                }
                MdBlock::Table { headers, rows, .. } => {
                    let cols = headers.len().max(1);
                    let header_row = div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .bg(bar_bg)
                        .border_b_1()
                        .border_color(border_col)
                        .children(headers.iter().map(|cell| {
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .px(px(8.0))
                                .py(px(5.0))
                                .child(render_inlines(cell, 13.0, true, cx))
                        }));
                    let body_rows: Vec<gpui::Div> = rows
                        .iter()
                        .map(|r| {
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .border_b_1()
                                .border_color(border_col)
                                .children((0..cols).map(|ci| {
                                    let cell = r.get(ci).map(Vec::as_slice).unwrap_or(&[]);
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .child(render_inlines(cell, 13.0, false, cx))
                                }))
                        })
                        .collect();
                    content = content.child(
                        div()
                            .w_full()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(border_col)
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(header_row)
                            .children(body_rows),
                    );
                }
            }
        }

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
                    .id(("md-preview-scroll", ((group_idx as u64) << 48) | tab_id))
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .p(px(24.0))
                    .flex()
                    .justify_center()
                    // Not stretched to the viewport height: that would shrink code blocks and tables (they clip
                    // their overflow, so their minimum height is 0) to nothing in a document taller than the view.
                    .items_start()
                    .child(content),
            )
    }
}

fn resolve_md_image_path(base_dir: &Path, src: &str) -> Option<PathBuf> {
    if src.starts_with("http://") || src.starts_with("https://") || src.starts_with("data:") {
        return None;
    }
    let clean = src.split(['?', '#']).next().unwrap_or(src);
    let p = Path::new(clean);
    let resolved = if p.is_absolute() { p.to_path_buf() } else { base_dir.join(p) };
    resolved.is_file().then_some(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_tables_tasks_code_fences_and_inlines() {
        let md = "\
# Title

Hello **world** and `code` with [docs](https://example.com) and ~~old~~.

- [x] Done task
- [ ] Open task

| Key | Value |
| --- | --- |
| a | 1 |

```rust
fn main() {}
```
";
        let blocks = parse_markdown_doc(md);
        assert!(matches!(&blocks[0], MdBlock::Heading { level: 1, source_line: 0, .. }));
        assert!(matches!(&blocks[1], MdBlock::Paragraph { inlines, .. } if inlines.iter().any(|i| matches!(i, MdInline::Bold(s) if s == "world")) && inlines.iter().any(|i| matches!(i, MdInline::Link { label, .. } if label == "docs"))));
        assert!(matches!(&blocks[2], MdBlock::ListItem { checked: Some(true), .. }));
        assert!(matches!(&blocks[3], MdBlock::ListItem { checked: Some(false), .. }));
        assert!(matches!(&blocks[4], MdBlock::Table { headers, rows, .. } if headers.len() == 2 && rows.len() == 1));
        assert!(matches!(&blocks[5], MdBlock::CodeFence { lang, code, .. } if lang == "rust" && code == "fn main() {}"));
    }
}
