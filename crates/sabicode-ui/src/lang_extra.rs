//! More editor language features, from language servers and extension providers alike, ported from
//! `reference/vscode/src/vs/editor/contrib/`:
//! - semantic tokens (`semanticTokens/browser/documentSemanticTokens.ts`; styling in `sabicode-theme`)
//! - folding ranges from providers (`folding/browser/syntaxRangeProvider.ts`)
//! - smart select (`smartSelect/browser/smartSelect.ts`: expand `Shift+Alt+Right`, shrink `Shift+Alt+Left`,
//!   with the word / line / document fallback of `wordSelections.ts`)
//! - linked editing (`linkedEditing/browser/linkedEditing.ts`: edits in one range are mirrored to the others)
//! - inline completions / ghost text (`inlineCompletions/browser/`: `Tab` accepts, `Alt+]` / `Alt+[` cycle)

use super::*;
use lang_features::{DocCache, DocFeature, LangReq, LangState, Source};
use sabicode_editor::{Cursor, ForegroundOverride, InlayText};
use sabicode_lsp::features::{self as lf, InlineCompletion, SemanticToken};
use sabicode_theme::SemanticStyle;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::ops::Range;
use std::time::{Duration, Instant};

pub struct InlineState {
    path: PathBuf,
    version: u64,
    cursor: usize,
    pub items: Vec<(InlineCompletion, Source)>,
    pub index: usize,
}

#[derive(Default)]
pub struct ExtraState {
    pub semantic: HashMap<PathBuf, DocCache<SemanticToken>>,
    /// Resolved styles per `type.mods:language`, for the theme named in `.0`.
    styles: RefCell<(String, HashMap<String, SemanticStyle>)>,
    /// Smart select: the provider's chain for the current document version, and the shrink history.
    sel_chain: Option<(PathBuf, u64, Vec<Range<usize>>)>,
    sel_history: Vec<Range<usize>>,
    sel_generation: u64,
    /// Linked editing ranges (chars) valid for one document version.
    pub linked: Option<(PathBuf, u64, Vec<Range<usize>>)>,
    linked_generation: u64,
    pub inline: Option<InlineState>,
    pub(crate) inline_due: Option<Instant>,
    inline_request: Option<(u64, PathBuf, u64, usize)>,
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl SabiWorkbench {
    fn extra_target(&self) -> Option<(PathBuf, u64, usize)> {
        let t = self.active_tab()?;
        Some((t.file_path.clone()?, t.buffer.version(), t.primary_cursor().head))
    }

    /// Whether the active document has a language server `capability` or an extension `kind` provider.
    fn extra_has_provider(&mut self, capability: &str, kind: &str) -> bool {
        let lsp = self.active_lsp_target().is_some_and(|(_, lang, _)| self.lsp.client_for(&lang).is_some_and(|c| c.is_ready() && c.has_provider(capability)));
        lsp || self.lang_has_ext(kind)
    }

    // ---------------------------------------------------------------------------------------------
    // Document-wide: semantic tokens and folding ranges (requested with symbols / inlay hints / lenses)
    // ---------------------------------------------------------------------------------------------

    /// `editor.semanticHighlighting.enabled`: `true`, `false` or `"configuredByTheme"` (default).
    pub fn extra_semantic_enabled(&self) -> bool {
        self.config.get_bool("editor.semanticHighlighting.enabled").unwrap_or(self.theme.semantic_highlighting)
    }

    /// Extra document requests: `(feature, method, capability, extension kind, params)`.
    pub fn extra_document_requests(&self, uri: &str) -> Vec<(DocFeature, &'static str, &'static str, &'static str, Value)> {
        let mut out = vec![(DocFeature::Folding, "textDocument/foldingRange", "foldingRangeProvider", "folding", json!({ "textDocument": { "uri": uri } }))];
        if self.extra_semantic_enabled() {
            out.push((DocFeature::Semantic, "textDocument/semanticTokens/full", "semanticTokensProvider", "semanticTokens", json!({ "textDocument": { "uri": uri } })));
        }
        out
    }

    pub fn extra_doc_response(&mut self, feature: DocFeature, path: PathBuf, version: u64, generation: u64, source: Source, result: Value) {
        match feature {
            DocFeature::Folding => {
                let ranges = lf::parse_folding_ranges(&result);
                if !ranges.is_empty() {
                    // Apply LSP folding ranges to every open view of this file (including split panes).
                    for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                        if tab.file_path.as_deref() == Some(path.as_path()) {
                            tab.set_provider_folds(version, ranges.clone());
                        }
                    }
                }
            }
            DocFeature::Semantic => {
                let Some(tab) = self.tabs.iter().chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter())).find(|t| t.file_path.as_deref() == Some(path.as_path())) else { return };
                let lang = tab.language.id.clone();
                let line_count = tab.buffer.rope().len_lines();
                let legend = match &source {
                    Source::Lsp(server) => self.lsp.client_by_name(server).and_then(|c| c.semantic_legend()),
                    Source::Ext => self
                        .xf
                        .providers
                        .select("semanticTokens", &lang, &path, None)
                        .first()
                        .and_then(|h| self.xf.providers.get(*h))
                        .map(|r| lf::parse_legend(&r.legend)),
                };
                let Some(legend) = legend else { return };
                let tokens = lf::decode_semantic_tokens(&result, &legend);
                // First non-empty answer of this generation wins (language server first).
                let keep = self.lang.x.semantic.get(&path).is_some_and(|c| c.generation == generation && !c.items.is_empty());
                if !tokens.is_empty() && !keep {
                    self.lang.x.semantic.insert(path, DocCache { version, line_count, generation, items: tokens });
                }
            }
            _ => {}
        }
    }

    /// Semantic token styles of the visible part of `tab`.
    pub fn extra_semantic_decorations(&self, tab: &EditorTab) -> Vec<ForegroundOverride> {
        let Some(c) = tab.file_path.as_ref().and_then(|p| self.lang.x.semantic.get(p)) else { return Vec::new() };
        let version = tab.buffer.version();
        if !self.extra_semantic_enabled() || !LangState::fresh(c, version, tab.buffer.rope().len_lines()) {
            return Vec::new();
        }
        let first = tab.scroll_top_line;
        let last = first + tab.visible_line_count * 4 + 50;
        let edited_line = (c.version != version).then(|| tab.primary_lsp_position().0);
        let mut cache = self.lang.x.styles.borrow_mut();
        if cache.0 != self.theme.name {
            *cache = (self.theme.name.clone(), HashMap::new());
        }
        let lang = tab.language.id.as_str();
        c.items
            .iter()
            .filter(|t| t.line >= first && t.line <= last && Some(t.line) != edited_line)
            .filter_map(|t| {
                let key = format!("{}.{}:{lang}", t.ty, t.modifiers.join("."));
                let style = *cache.1.entry(key).or_insert_with(|| {
                    let mods: Vec<&str> = t.modifiers.iter().map(String::as_str).collect();
                    self.theme.semantic_token_style(&t.ty, &mods, lang)
                });
                (style.foreground.is_some() || style.bold.is_some() || style.italic.is_some()).then(|| ForegroundOverride {
                    start: sabicode_buffer::Position::new(t.line, t.start),
                    end: sabicode_buffer::Position::new(t.line, t.start + t.length),
                    color: style.foreground,
                    italic: style.italic,
                    bold: style.bold,
                })
            })
            .collect()
    }

    // ---------------------------------------------------------------------------------------------
    // Smart select
    // ---------------------------------------------------------------------------------------------

    /// `wordSelections.ts`-style fallback chain: word, line content, whole lines, document.
    fn extra_default_chain(tab: &EditorTab, at: usize) -> Vec<Range<usize>> {
        let rope = tab.buffer.rope();
        let mut out = Vec::new();
        let line = rope.char_to_line(at.min(rope.len_chars()));
        let ls = rope.line_to_char(line);
        let text: Vec<char> = rope.line(line).chars().collect();
        let content_end = text.iter().rposition(|c| !matches!(c, '\n' | '\r')).map(|i| i + 1).unwrap_or(0);
        let col = at - ls;
        let (mut a, mut b) = (col, col);
        while a > 0 && text.get(a - 1).is_some_and(|c| word_char(*c)) {
            a -= 1;
        }
        while b < content_end && text.get(b).is_some_and(|c| word_char(*c)) {
            b += 1;
        }
        if b > a {
            out.push(ls + a..ls + b);
        }
        let indent = text.iter().take_while(|c| **c == ' ' || **c == '\t').count().min(content_end);
        out.push(ls + indent..ls + content_end);
        out.push(ls..ls + text.len());
        out.push(0..rope.len_chars());
        out
    }

    fn extra_apply_selection(&mut self, r: Range<usize>) {
        if let Some(tab) = self.active_tab_mut() {
            tab.cursors = vec![Cursor { anchor: r.start, head: r.end }];
        }
    }

    /// `editor.action.smartSelect.expand` / `.shrink`.
    pub fn extra_smart_select(&mut self, expand: bool) {
        let Some(tab) = self.active_tab() else { return };
        let sel = tab.primary_cursor().selection_range();
        if !expand {
            if let Some(prev) = self.lang.x.sel_history.pop() {
                self.extra_apply_selection(prev);
            }
            return;
        }
        let key = tab.file_path.clone().map(|p| (p, tab.buffer.version()));
        let fallback = Self::extra_default_chain(tab, sel.start);
        if let (Some((p, v)), Some((cp, cv, chain))) = (&key, &self.lang.x.sel_chain)
            && p == cp
            && v == cv
            && let Some(next) = chain.iter().find(|r| r.start <= sel.start && r.end >= sel.end && **r != sel).cloned()
        {
            self.lang.x.sel_history.push(sel);
            self.extra_apply_selection(next);
            return;
        }
        if !self.extra_has_provider("selectionRangeProvider", "selectionRange") {
            // Only when the chain changes (else the selection is already the whole document).
            if let Some((p, v)) = key
                && self.lang.x.sel_chain.as_ref().is_none_or(|(cp, cv, _)| *cp != p || *cv != v)
            {
                self.lang.x.sel_chain = Some((p, v, fallback));
                self.extra_smart_select(true);
            }
            return;
        }
        let Some((mut lsp, ext)) = self.lang_position_params() else { return };
        lsp["positions"] = json!([lsp["position"].take()]);
        let generation = self.lang.generation();
        self.lang.x.sel_generation = generation;
        self.lang_send(Some(("textDocument/selectionRange", "selectionRangeProvider", lsp)), Some(("selectionRange", ext)), LangReq::Selection(generation));
    }

    // ---------------------------------------------------------------------------------------------
    // Linked editing
    // ---------------------------------------------------------------------------------------------

    /// Called when the caret settles: asks for linked editing ranges at it.
    pub fn extra_on_cursor_settled(&mut self) {
        self.lang.x.linked = None;
        if !self.extra_has_provider("linkedEditingRangeProvider", "linkedEditing") {
            return;
        }
        let Some((lsp, ext)) = self.lang_position_params() else { return };
        let generation = self.lang.generation();
        self.lang.x.linked_generation = generation;
        self.lang_send(Some(("textDocument/linkedEditingRange", "linkedEditingRangeProvider", lsp)), Some(("linkedEditing", ext)), LangReq::Linked(generation));
    }

    /// Mirrors a typed character / Backspace / Delete inside a linked range into the others. Returns
    /// true when it handled the key.
    pub fn extra_linked_edit(&mut self, key: &str, typed: Option<&str>) -> bool {
        let Some((path, version, ranges)) = self.lang.x.linked.clone() else { return false };
        let Some(tab) = self.active_tab_mut() else { return false };
        if tab.file_path.as_ref() != Some(&path) || tab.buffer.version() != version || tab.cursors.len() != 1 || !tab.cursors[0].is_empty() {
            return false;
        }
        let c = tab.cursors[0].head;
        let Some(i) = ranges.iter().position(|r| r.start <= c && c <= r.end) else { return false };
        let k = c - ranges[i].start;
        let len = ranges[i].end - ranges[i].start;
        // (offset in the range, chars removed, inserted text)
        let (at, remove, insert) = match (key, typed) {
            ("backspace", _) if k > 0 => (k - 1, 1, String::new()),
            ("delete", _) if k < len => (k, 1, String::new()),
            (_, Some(t)) if !matches!(key, "backspace" | "delete" | "enter" | "tab") && t.chars().all(|ch| word_char(ch) || ch == '-' || ch == ':' || ch == '.') => (k, 0, t.to_string()),
            _ => {
                self.lang.x.linked = None;
                return false;
            }
        };
        let delta = insert.chars().count() as isize - remove as isize;
        let edits: Vec<((usize, usize), (usize, usize), String)> = ranges
            .iter()
            .map(|r| {
                let s = tab.buffer.char_to_position(r.start + at);
                let e = tab.buffer.char_to_position(r.start + at + remove);
                ((s.line, s.character_utf16), (e.line, e.character_utf16), insert.clone())
            })
            .collect();
        tab.apply_position_edits(edits);
        let shift = |j: usize| (j as isize * delta) as isize;
        let new_ranges: Vec<Range<usize>> = ranges
            .iter()
            .enumerate()
            .map(|(j, r)| {
                let s = (r.start as isize + shift(j)) as usize;
                s..(s as isize + (r.end - r.start) as isize + delta) as usize
            })
            .collect();
        let cursor = (new_ranges[i].start + at) as isize + insert.chars().count() as isize;
        tab.cursors = vec![Cursor::new(cursor.max(0) as usize)];
        let v = tab.buffer.version();
        self.lang.x.linked = Some((path, v, new_ranges));
        true
    }

    // ---------------------------------------------------------------------------------------------
    // Inline completions (ghost text)
    // ---------------------------------------------------------------------------------------------

    /// After typing: keep the ghost text if it still continues what was typed, and ask again shortly.
    pub fn extra_after_input(&mut self, typed: Option<&str>) {
        let target = self.extra_target();
        if let (Some(st), Some(t), Some((p, v, c))) = (&mut self.lang.x.inline, typed, &target) {
            // Typing the next characters of the suggestion keeps it (`extra_ghost` then checks they match).
            if st.path == *p && *c == st.cursor + t.chars().count() {
                st.version = *v;
                st.cursor = *c;
            } else {
                self.lang.x.inline = None;
            }
        } else {
            self.lang.x.inline = None;
        }
        if typed.is_some() && self.extra_has_provider("inlineCompletionProvider", "inlineCompletion") {
            self.lang.x.inline_due = Some(Instant::now() + Duration::from_millis(75));
        }
    }

    /// `editor.action.inlineSuggest.trigger` (`Alt+\`) and the debounced automatic trigger.
    pub fn extra_request_inline(&mut self, invoked: bool) {
        self.lang.x.inline_due = None;
        let Some((path, version, cursor)) = self.extra_target() else { return };
        let Some((mut lsp, mut ext)) = self.lang_position_params() else { return };
        // LSP `InlineCompletionTriggerKind`: Invoked 1 / Automatic 2; vscode: Invoke 0 / Automatic 1.
        lsp["context"] = json!({ "triggerKind": if invoked { 1 } else { 2 } });
        ext["triggerKind"] = json!(if invoked { 0 } else { 1 });
        let generation = self.lang.generation();
        self.lang.x.inline_request = Some((generation, path, version, cursor));
        self.lang_send(Some(("textDocument/inlineCompletion", "inlineCompletionProvider", lsp)), Some(("inlineCompletion", ext)), LangReq::Inline(generation));
    }

    /// The ghost text at the caret: `(suffix to show, replace range start)`.
    pub fn extra_ghost(&self, tab: &EditorTab) -> Option<(String, usize)> {
        let st = self.lang.x.inline.as_ref()?;
        if tab.file_path.as_ref() != Some(&st.path) || tab.buffer.version() != st.version || tab.primary_cursor().head != st.cursor || !tab.primary_cursor().is_empty() {
            return None;
        }
        let (item, _) = st.items.get(st.index)?;
        let start = item.range.map(|(s, _)| tab.lsp_position_to_char(s)).unwrap_or(st.cursor).min(st.cursor);
        if let Some((_, e)) = item.range
            && tab.lsp_position_to_char(e) > st.cursor
        {
            return None;
        }
        let existing: String = tab.buffer.rope().slice(start..st.cursor).to_string();
        let suffix = item.text.strip_prefix(&existing)?;
        (!suffix.is_empty()).then(|| (suffix.to_string(), start))
    }

    pub fn extra_ghost_visible(&self) -> bool {
        self.active_tab().is_some_and(|t| self.extra_ghost(t).is_some())
    }

    /// The first ghost line as virtual text at the caret.
    pub fn extra_ghost_inlay(&self, tab: &EditorTab) -> Option<InlayText> {
        let (suffix, _) = self.extra_ghost(tab)?;
        let first = suffix.split('\n').next().unwrap_or("").trim_end_matches('\r').to_string();
        let p = tab.buffer.char_to_position(tab.primary_cursor().head);
        let fg = self.theme.color_or("editorGhostText.foreground", Rgba::new(0xFF, 0xFF, 0xFF, 0x56));
        (!first.is_empty()).then(|| InlayText { position: p, text: first, color: fg, background: Rgba::new(0, 0, 0, 0) })
    }

    /// Further ghost lines, drawn below the caret line: `(caret line, lines)`.
    pub fn extra_ghost_rows(&self, tab: &EditorTab) -> Option<(usize, Vec<String>)> {
        let (suffix, _) = self.extra_ghost(tab)?;
        let rest: Vec<String> = suffix.split('\n').skip(1).map(|l| l.trim_end_matches('\r').to_string()).collect();
        (!rest.is_empty()).then(|| (tab.primary_lsp_position().0, rest))
    }

    /// `editor.action.inlineSuggest.commit` (`Tab`).
    pub fn extra_inline_commit(&mut self) {
        let Some(tab) = self.active_tab() else { return };
        let Some((_, start)) = self.extra_ghost(tab) else { return };
        let Some(st) = self.lang.x.inline.take() else { return };
        let (item, source) = st.items[st.index].clone();
        let Some(tab) = self.active_tab_mut() else { return };
        let s = tab.buffer.char_to_position(start);
        let e = tab.buffer.char_to_position(st.cursor);
        tab.apply_position_edits(vec![((s.line, s.character_utf16), (e.line, e.character_utf16), item.text.clone())]);
        tab.cursors = vec![Cursor::new(start + item.text.chars().count())];
        if let Some(cmd) = &item.command {
            self.lang_run_command(cmd, &source);
        }
    }

    pub fn extra_inline_cycle(&mut self, delta: isize) {
        if let Some(st) = &mut self.lang.x.inline {
            let n = st.items.len() as isize;
            st.index = (st.index as isize + delta).rem_euclid(n.max(1)) as usize;
        }
    }

    pub fn extra_inline_hide(&mut self) {
        self.lang.x.inline = None;
    }

    // ---------------------------------------------------------------------------------------------
    // Answers + tick
    // ---------------------------------------------------------------------------------------------

    pub fn extra_response(&mut self, req: LangReq, source: Source, result: Value) {
        match req {
            LangReq::Selection(g) if g == self.lang.x.sel_generation => {
                let Some(tab) = self.active_tab() else { return };
                let mut chain: Vec<Range<usize>> = lf::parse_selection_ranges(&result)
                    .into_iter()
                    .map(|(s, e)| tab.lsp_position_to_char(s)..tab.lsp_position_to_char(e))
                    .collect();
                if chain.is_empty() {
                    chain = Self::extra_default_chain(tab, tab.primary_cursor().selection_range().start);
                } else {
                    chain.push(0..tab.buffer.rope().len_chars());
                }
                let key = tab.file_path.clone().map(|p| (p, tab.buffer.version()));
                if let Some((p, v)) = key {
                    self.lang.x.sel_generation = 0;
                    self.lang.x.sel_chain = Some((p, v, chain));
                    self.extra_smart_select(true);
                }
            }
            LangReq::Linked(g) if g == self.lang.x.linked_generation => {
                let Some((path, version, _)) = self.extra_target() else { return };
                let Some(tab) = self.active_tab() else { return };
                let mut ranges: Vec<Range<usize>> = lf::parse_linked_editing(&result)
                    .into_iter()
                    .map(|(s, e)| tab.lsp_position_to_char(s)..tab.lsp_position_to_char(e))
                    .collect();
                ranges.sort_by_key(|r| r.start);
                if ranges.len() >= 2 {
                    self.lang.x.linked = Some((path, version, ranges));
                }
            }
            LangReq::Inline(g) => {
                let Some((rg, path, version, cursor)) = self.lang.x.inline_request.clone() else { return };
                if rg != g || self.extra_target() != Some((path.clone(), version, cursor)) {
                    return;
                }
                let items: Vec<(InlineCompletion, Source)> = lf::parse_inline_completions(&result).into_iter().map(|i| (i, source.clone())).collect();
                if items.is_empty() {
                    return;
                }
                match &mut self.lang.x.inline {
                    Some(st) if st.path == path && st.version == version && st.cursor == cursor => st.items.extend(items),
                    _ => self.lang.x.inline = Some(InlineState { path, version, cursor, items, index: 0 }),
                }
            }
            _ => {}
        }
    }

    /// Every tick: fires the debounced inline completion request, drops ghost text the caret left.
    pub fn extra_pump(&mut self) -> bool {
        if self.lang.x.inline_due.is_some_and(|t| Instant::now() >= t) && self.input_focus == InputFocus::Editor {
            self.extra_request_inline(false);
        }
        let stale = match (&self.lang.x.inline, self.extra_target()) {
            (Some(st), Some((p, v, c))) => st.path != p || st.version != v || st.cursor != c,
            (Some(_), None) => true,
            _ => false,
        };
        if stale {
            self.lang.x.inline = None;
        }
        stale
    }
}
