//! Debugging UI (Phase 7), ported from `reference/vscode/src/vs/workbench/contrib/debug/browser/`:
//! `debugService.ts` (start / stop / restart, focusing the stopped frame), `debugViewlet.ts` + `variablesView.ts`,
//! `watchExpressionsView.ts`, `callStackView.ts`, `breakpointsView.ts`, `debugToolBar.ts`, `repl.ts` (Debug Console),
//! and the breakpoint / stack frame decorations of `breakpointEditorContribution.ts` / `callStackEditorContribution.ts`.

use crate::palette::{tc, tca, tk};
use super::*;
use sabicode_dap::{BreakpointStore, ContributedDebugger, DebugSession, SessionEvent, SessionState};
use serde_json::{Value, json};

#[derive(Default)]
pub struct DebugState {
    pub breakpoints: BreakpointStore,
    pub session: Option<DebugSession>,
    /// Debug Console lines: `(category, text)`.
    pub console: Vec<(String, String)>,
    pub console_input: String,
    /// Watch expressions and their last value.
    pub watches: Vec<(String, Option<Result<String, String>>)>,
    pub watch_input: String,
    watch_tokens: HashMap<u64, usize>,
    repl_tokens: HashSet<u64>,
    pub expanded: HashSet<i64>,
    /// Top stack frame location while stopped: (file, 1-based line).
    pub stopped_at: Option<(PathBuf, usize)>,
    pub selected_config: usize,
    /// Configuration of the last session (restart).
    last_config: Option<Value>,
    pub contributed: Vec<ContributedDebugger>,
    loaded: bool,
}

/// Codicon glyph by name (`debug-continue`, `debug-step-over`, ...).
fn glyph(name: &str) -> String {
    sabicode_theme::codicon_by_name(name).map(|c| c.to_string()).unwrap_or_default()
}

fn icon(name: &str, size: f32) -> gpui::Div {
    div().font_family("codicon").text_size(px(size)).line_height(px(size)).child(SharedString::from(glyph(name)))
}

impl SabiWorkbench {
    fn breakpoints_file(&self) -> Option<PathBuf> {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.workspace_root.hash(&mut h);
        sabicode_marketplace::default_extensions_dir()
            .and_then(|d| d.parent().map(|p| p.join("data").join("breakpoints").join(format!("{:016x}.json", h.finish()))))
    }

    /// Loads persisted breakpoints once and collects debuggers contributed by extensions.
    pub fn debug_init(&mut self) {
        if !self.dbg.loaded {
            self.dbg.loaded = true;
            if let Some(f) = self.breakpoints_file() {
                self.dbg.breakpoints = BreakpointStore::load(&f);
            }
        }
        self.dbg.contributed = self
            .ext
            .installed
            .iter()
            .filter(|e| e.enabled)
            .flat_map(|e| ContributedDebugger::from_manifest(&e.location, &e.manifest))
            .collect();
    }

    fn save_breakpoints(&self) {
        if let Some(f) = self.breakpoints_file() {
            self.dbg.breakpoints.save(&f);
        }
    }

    /// `F9` / glyph margin click.
    pub fn toggle_breakpoint(&mut self, path: &Path, line_1based: usize) {
        let added = self.dbg.breakpoints.toggle(path, line_1based);
        self.save_breakpoints();
        let bps = self.dbg.breakpoints.for_file(path).to_vec();
        if let Some(s) = &mut self.dbg.session {
            s.set_breakpoints(path, &bps);
        }
        self.status_message = format!("{} breakpoint at line {line_1based}", if added { "Added" } else { "Removed" });
    }

    /// Enables, disables (`Some`) or removes (`None`) every breakpoint.
    pub fn change_all_breakpoints(&mut self, enabled: Option<bool>) {
        let files: Vec<PathBuf> = self.dbg.breakpoints.files().map(|(p, _)| p.clone()).collect();
        match enabled {
            Some(enabled) => self.dbg.breakpoints.set_all_enabled(enabled),
            None => self.dbg.breakpoints.remove_all(),
        }
        self.save_breakpoints();
        for f in files {
            let list = self.dbg.breakpoints.for_file(&f).to_vec();
            if let Some(s) = &mut self.dbg.session {
                s.set_breakpoints(&f, &list);
            }
        }
    }

    pub fn toggle_breakpoint_at_cursor(&mut self) {
        let Some(t) = self.active_tab() else { return };
        let Some(path) = t.file_path.clone() else { return };
        let line = t.buffer.char_to_position(t.primary_cursor().head).line + 1;
        self.toggle_breakpoint(&path, line);
    }

    /// Launch configurations: `.vscode/launch.json`, else the default for the active file's language.
    pub fn debug_configurations(&self) -> Vec<Value> {
        match sabicode_dap::read_launch_configurations(&self.workspace_root) {
            Ok(c) if !c.is_empty() => c,
            _ => self
                .active_tab()
                .and_then(|t| sabicode_dap::default_configuration(&t.language.id))
                .into_iter()
                .collect(),
        }
    }

    fn variable_context(&self) -> sabicode_core::variables::VariableContext {
        let tab = self.active_tab();
        let (line, col, sel) = tab
            .map(|t| {
                let p = t.buffer.char_to_position(t.primary_cursor().head);
                let r = t.primary_cursor().selection_range();
                let rope = t.buffer.rope();
                let sel: String = rope.slice(r.start.min(rope.len_chars())..r.end.min(rope.len_chars())).to_string();
                (Some(p.line + 1), Some(p.character_utf16 + 1), (!sel.is_empty()).then_some(sel))
            })
            .unwrap_or((None, None, None));
        sabicode_core::variables::VariableContext {
            workspace_folder: Some(self.workspace_root.clone()),
            file: tab.and_then(|t| t.file_path.clone()),
            line_number: line,
            column_number: col,
            selected_text: sel,
            config: Some(self.config.snapshot()),
        }
    }

    /// `workbench.action.debug.start` (F5) / `.run` (Ctrl+F5, `noDebug`). Continues when stopped.
    pub fn debug_start(&mut self, no_debug: bool) {
        if let Some(s) = &mut self.dbg.session {
            if s.state == SessionState::Stopped {
                s.continue_();
            }
            return;
        }
        self.debug_init();
        let configs = self.debug_configurations();
        let Some(raw) = configs.get(self.dbg.selected_config.min(configs.len().saturating_sub(1))).cloned() else {
            self.status_message = "No launch configuration: create .vscode/launch.json (Run and Debug view).".into();
            self.active_activity = ActivityView::RunAndDebug;
            self.sidebar_visible = true;
            return;
        };
        self.debug_launch(raw, no_debug);
    }

    fn debug_launch(&mut self, raw: Value, no_debug: bool) {
        let mut config = match self.variable_context().resolve_value(&raw) {
            Ok(c) => c,
            Err(e) => {
                self.status_message = e;
                return;
            }
        };
        if no_debug {
            config["noDebug"] = json!(true);
        }
        let adapter = match sabicode_dap::resolve_adapter(&config, &self.dbg.contributed) {
            Ok(a) => a,
            Err(e) => {
                self.status_message = e;
                return;
            }
        };
        match DebugSession::start(&adapter, config.clone(), &self.dbg.breakpoints) {
            Ok(s) => {
                self.dbg.console.push(("console".into(), format!("Starting '{}'…\n", s.name)));
                self.dbg.session = Some(s);
                self.dbg.last_config = Some(raw);
                self.dbg.stopped_at = None;
                self.active_activity = ActivityView::RunAndDebug;
                self.sidebar_visible = true;
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::DebugConsole;
            }
            Err(e) => self.status_message = e,
        }
    }

    pub fn debug_stop(&mut self) {
        if let Some(s) = &mut self.dbg.session {
            s.stop();
        }
    }

    pub fn debug_restart(&mut self) {
        let cfg = self.dbg.last_config.clone();
        if let Some(mut s) = self.dbg.session.take() {
            s.stop();
        }
        self.dbg.stopped_at = None;
        if let Some(c) = cfg {
            self.debug_launch(c, false);
        }
    }

    pub fn debug_step(&mut self, kind: &str) {
        let Some(s) = &mut self.dbg.session else { return };
        match kind {
            "over" if s.state == SessionState::Stopped => s.step_over(),
            "into" if s.state == SessionState::Stopped => s.step_into(),
            "out" if s.state == SessionState::Stopped => s.step_out(),
            "pause" if s.state == SessionState::Running => s.pause(),
            _ => {}
        }
    }

    /// Debug Console `Enter`.
    pub fn debug_console_submit(&mut self) {
        let expr = std::mem::take(&mut self.dbg.console_input);
        if expr.trim().is_empty() {
            return;
        }
        self.dbg.console.push(("input".into(), format!("> {expr}\n")));
        match &mut self.dbg.session {
            Some(s) => {
                let t = s.evaluate(&expr, "repl");
                self.dbg.repl_tokens.insert(t);
            }
            None => self.dbg.console.push(("stderr".into(), "No active debug session.\n".into())),
        }
    }

    pub fn debug_add_watch(&mut self) {
        let expr = std::mem::take(&mut self.dbg.watch_input);
        if !expr.trim().is_empty() {
            self.dbg.watches.push((expr.trim().to_string(), None));
            self.debug_refresh_watches();
        }
        self.input_focus = InputFocus::Editor;
    }

    fn debug_refresh_watches(&mut self) {
        let Some(s) = &mut self.dbg.session else { return };
        if s.state != SessionState::Stopped {
            return;
        }
        for (i, (expr, _)) in self.dbg.watches.iter().enumerate() {
            let t = s.evaluate(expr, "watch");
            self.dbg.watch_tokens.insert(t, i);
        }
    }

    /// Called every UI tick. Returns true when something visible changed.
    pub fn debug_pump(&mut self) -> bool {
        let Some(s) = &mut self.dbg.session else { return false };
        let events = s.pump();
        if events.is_empty() {
            return false;
        }
        let mut refresh_watches = false;
        for e in events {
            match e {
                SessionEvent::Changed => {}
                SessionEvent::Output { category, text } => self.dbg.console.push((category, text)),
                SessionEvent::Stopped { reason, description, .. } => {
                    self.status_message = format!("Paused on {}", description.unwrap_or(reason));
                }
                SessionEvent::RunInTerminal { request_seq, title, cwd, args, env } => {
                    let mut it = args.into_iter();
                    let ok = match it.next() {
                        Some(program) => {
                            let launch = sabicode_terminal::CustomLaunch { name: Some(title), program: Some(program), args: it.collect(), env: env.into_iter().collect() };
                            let cwd = PathBuf::from(&cwd);
                            let cwd = if cwd.is_dir() { cwd } else { self.workspace_root.clone() };
                            self.terminal_service.create_custom_terminal(launch, cwd);
                            true
                        }
                        None => false,
                    };
                    if let Some(s) = &self.dbg.session {
                        s.respond_run_in_terminal(request_seq, ok);
                    }
                }
                SessionEvent::BreakpointsVerified { path, verified } => self.dbg.breakpoints.set_verified(&path, &verified),
                SessionEvent::Evaluated { token, result } => {
                    if let Some(i) = self.dbg.watch_tokens.remove(&token) {
                        if let Some(w) = self.dbg.watches.get_mut(i) {
                            w.1 = Some(result.map(|(v, _)| v));
                        }
                    } else if self.dbg.repl_tokens.remove(&token) {
                        match result {
                            Ok((v, _)) => self.dbg.console.push(("result".into(), format!("{v}\n"))),
                            Err(e) => self.dbg.console.push(("stderr".into(), format!("{e}\n"))),
                        }
                    }
                }
                SessionEvent::Error(e) => {
                    self.dbg.console.push(("stderr".into(), format!("{e}\n")));
                    self.status_message = e;
                }
                SessionEvent::Terminated => {
                    self.dbg.console.push(("console".into(), "Debug session ended.\n".into()));
                    self.status_message.clear();
                }
            }
        }
        // Reveal the top frame when (re)stopped (`DebugService.focusStackFrame`).
        let top = self.dbg.session.as_ref().and_then(|s| {
            if s.state != SessionState::Stopped {
                return None;
            }
            let f = s.frames.iter().find(|f| Some(f.id) == s.selected_frame).or(s.frames.first())?;
            Some((f.path.clone()?, f.line))
        });
        if top != self.dbg.stopped_at {
            if let Some((p, l)) = &top {
                self.open_file_at_location(p, l.saturating_sub(1), 0);
                self.input_focus = InputFocus::Editor;
            }
            // Watches are evaluated against the newly focused frame.
            refresh_watches = top.is_some();
            self.dbg.stopped_at = top;
        }
        if self.dbg.session.as_ref().is_some_and(|s| s.state == SessionState::Terminated) {
            self.dbg.session = None;
            self.dbg.stopped_at = None;
        }
        if refresh_watches {
            self.debug_refresh_watches();
        }
        true
    }

    pub fn debug_state_label(&self) -> &'static str {
        match self.dbg.session.as_ref().map(|s| s.state) {
            None => "inactive",
            Some(SessionState::Initializing) => "initializing",
            Some(SessionState::Running) => "running",
            Some(SessionState::Stopped) => "stopped",
            Some(SessionState::Terminated) => "inactive",
        }
    }

    // ---------------------------------------------------------------------------------------------
    // Rendering
    // ---------------------------------------------------------------------------------------------

    fn section(title: &str) -> gpui::Div {
        div()
            .h(px(22.0))
            .flex_shrink_0()
            .px(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(tc(0xCCCCCC))
            .border_t_1()
            .border_color(tc(0x2B2B2B))
            .child(codicon(codicons::CHEVRON_DOWN, 16.0))
            .child(SharedString::from(title.to_string()))
    }

    fn var_rows(&self, reference: i64, depth: usize, rows: &mut Vec<gpui::AnyElement>, cx: &mut Context<Self>) {
        let Some(vars) = self.dbg.session.as_ref().and_then(|s| s.variables.get(&reference)).cloned() else {
            rows.push(div().pl(px(20.0 + depth as f32 * 8.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("…").into_any_element());
            return;
        };
        for v in vars {
            let r = v.variables_reference;
            let open = self.dbg.expanded.contains(&r);
            rows.push(
                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .pl(px(8.0 + depth as f32 * 8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .font_family(MONO_FONT)
                    .text_size(px(12.0))
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .child(div().w(px(16.0)).flex_shrink_0().children((r > 0).then(|| codicon(if open { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 16.0))))
                    .child(div().text_color(tc(0xC586C0)).child(SharedString::from(v.name.clone())))
                    .child(div().text_color(tc(0xCCCCCC)).child(":"))
                    .child(div().min_w(px(0.0)).overflow_hidden().text_ellipsis().text_color(tc(0xCE9178)).child(SharedString::from(v.value.clone())))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if r > 0 && !this.dbg.expanded.remove(&r) {
                                this.dbg.expanded.insert(r);
                                if let Some(s) = &mut this.dbg.session {
                                    s.fetch_variables(r);
                                }
                            }
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            if r > 0 && open {
                self.var_rows(r, depth + 1, rows, cx);
            }
        }
    }

    /// RUN AND DEBUG viewlet.
    pub fn render_debug_viewlet(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.debug_init();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let configs = self.debug_configurations();
        let cfg_name = configs
            .get(self.dbg.selected_config.min(configs.len().saturating_sub(1)))
            .and_then(|c| c["name"].as_str())
            .unwrap_or("No Configurations")
            .to_string();
        let n_cfg = configs.len();

        // Start bar: ▶ + configuration (click cycles) + gear (open launch.json).
        rows.push(
            div()
                .px(px(12.0))
                .pb(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .h(px(26.0))
                        .rounded(px(2.0))
                        .bg(tk("button.background", 0x0078D4))
                        .text_color(tk("button.foreground", 0xFFFFFF))
                        .text_size(px(13.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(tc(0x026EC1)))
                        .child(icon("debug-start", 14.0))
                        .child(if self.dbg.session.is_some() { "Running" } else { "Run and Debug" })
                        .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            this.debug_start(false);
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(px(12.0))
                        .text_color(tc(0xCCCCCC))
                        .cursor_pointer()
                        .child(SharedString::from(cfg_name))
                        .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            if n_cfg > 0 {
                                this.dbg.selected_config = (this.dbg.selected_config + 1) % n_cfg;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .text_color(tc(0xCCCCCC))
                        .cursor_pointer()
                        .child(codicon(codicons::SETTINGS_GEAR, 16.0))
                        .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                            this.open_launch_json();
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );

        let session_info = self.dbg.session.as_ref().map(|s| (s.scopes.clone(), s.threads.clone(), s.frames.clone(), s.selected_frame, s.state));
        if let Some((scopes, threads, frames, selected, state)) = session_info {
            rows.push(Self::section("VARIABLES").into_any_element());
            if state != SessionState::Stopped {
                rows.push(div().px(px(20.0)).py(px(4.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).child("Running…").into_any_element());
            }
            for (i, sc) in scopes.iter().enumerate() {
                let r = sc.variables_reference;
                let open = (i == 0 && !sc.expensive && !self.dbg.expanded.contains(&-r)) || self.dbg.expanded.contains(&r);
                rows.push(
                    div()
                        .h(px(22.0))
                        .pl(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(13.0))
                        .text_color(tc(0xCCCCCC))
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .child(codicon(if open { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT }, 16.0))
                        .child(SharedString::from(sc.name.clone()))
                        .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            // First scope starts expanded: `-ref` marks "user collapsed it".
                            if open {
                                this.dbg.expanded.remove(&r);
                                this.dbg.expanded.insert(-r);
                            } else {
                                this.dbg.expanded.remove(&-r);
                                this.dbg.expanded.insert(r);
                                if let Some(s) = &mut this.dbg.session {
                                    s.fetch_variables(r);
                                }
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
                if open {
                    self.var_rows(r, 1, &mut rows, cx);
                }
            }

            rows.push(Self::section("WATCH").into_any_element());
            let watches = self.dbg.watches.clone();
            for (i, (expr, val)) in watches.into_iter().enumerate() {
                let (text, color) = match val {
                    Some(Ok(v)) => (v, 0xCE9178),
                    Some(Err(e)) => (e, 0xF14C4C),
                    None => ("not available".into(), 0x9D9D9D),
                };
                rows.push(
                    div()
                        .h(px(22.0))
                        .pl(px(20.0))
                        .pr(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .font_family(MONO_FONT)
                        .text_size(px(12.0))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(div().text_color(tc(0xC586C0)).child(SharedString::from(expr)))
                        .child(div().text_color(tc(0xCCCCCC)).child(":"))
                        .child(div().flex_1().min_w(px(0.0)).overflow_hidden().text_ellipsis().text_color(tc(color)).child(SharedString::from(text)))
                        .child(div().cursor_pointer().text_color(tc(0x9D9D9D)).child(codicon(codicons::CLOSE, 14.0)).on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if i < this.dbg.watches.len() {
                                    this.dbg.watches.remove(i);
                                }
                                cx.notify();
                            }),
                        ))
                        .into_any_element(),
                );
            }
            let focused = self.input_focus == InputFocus::DebugWatch;
            let input = self.dbg.watch_input.clone();
            rows.push(
                div()
                    .mx(px(12.0))
                    .my(px(2.0))
                    .h(px(22.0))
                    .px(px(6.0))
                    .bg(tc(0x313131))
                    .border_1()
                    .border_color(if focused { tc(0x0078D4) } else { tc(0x3C3C3C) })
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .text_size(px(12.0))
                    .cursor_text()
                    .child(self.render_text_input(InputFocus::DebugWatch, &input, "+ Add Expression", focused))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        this.input_focus = InputFocus::DebugWatch;
                        cx.notify();
                    }))
                    .into_any_element(),
            );

            rows.push(Self::section("CALL STACK").into_any_element());
            for t in threads {
                rows.push(
                    div()
                        .h(px(22.0))
                        .pl(px(20.0))
                        .flex()
                        .items_center()
                        .text_size(px(13.0))
                        .text_color(tc(0xCCCCCC))
                        .child(SharedString::from(format!("{}  {}", t.name, if state == SessionState::Stopped { "PAUSED" } else { "RUNNING" })))
                        .into_any_element(),
                );
            }
            for f in frames {
                let sel = Some(f.id) == selected;
                let (id, path, line) = (f.id, f.path.clone(), f.line);
                let file = f.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                rows.push(
                    div()
                        .h(px(22.0))
                        .pl(px(28.0))
                        .pr(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.0))
                        .when(sel, |d| d.bg(tc(0x37373D)))
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .child(div().text_color(tc(0xCCCCCC)).child(SharedString::from(f.name.clone())))
                        .child(div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(format!("{file}:{line}"))))
                        .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            if let Some(s) = &mut this.dbg.session {
                                s.select_frame(id);
                            }
                            if let Some(p) = &path {
                                this.open_file_at_location(p, line.saturating_sub(1), 0);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        } else {
            rows.push(
                div()
                    .px(px(20.0))
                    .py(px(6.0))
                    .text_size(px(13.0))
                    .text_color(tc(0xCCCCCC))
                    .child("To customize Run and Debug, create a launch.json file.")
                    .into_any_element(),
            );
            rows.push(
                div()
                    .px(px(20.0))
                    .text_size(px(13.0))
                    .text_color(tc(0x3794FF))
                    .cursor_pointer()
                    .child("create a launch.json file")
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        this.open_launch_json();
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }

        rows.push(Self::section("BREAKPOINTS").into_any_element());
        let bps: Vec<(PathBuf, sabicode_dap::Breakpoint)> = self
            .dbg
            .breakpoints
            .files()
            .flat_map(|(p, l)| l.iter().map(move |b| (p.clone(), b.clone())))
            .collect();
        for (path, b) in bps {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (p1, p2, p3, line, enabled) = (path.clone(), path.clone(), path.clone(), b.line, b.enabled);
            rows.push(
                div()
                    .h(px(22.0))
                    .pl(px(20.0))
                    .pr(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(13.0))
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(tc(0x6E7681))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(enabled, |d| d.bg(tk("button.background", 0x0078D4)).child(codicon(codicons::CHECK, 12.0)))
                            .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dbg.breakpoints.set_enabled(&p1, line, !enabled);
                                this.save_breakpoints();
                                let bps = this.dbg.breakpoints.for_file(&p1).to_vec();
                                if let Some(s) = &mut this.dbg.session {
                                    s.set_breakpoints(&p1, &bps);
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().size(px(10.0)).rounded(px(5.0)).bg(if b.verified || self.dbg.session.is_none() { tc(0xE51400) } else { tc(0x848484) }))
                    .child(div().flex_1().text_color(tc(0xCCCCCC)).child(SharedString::from(name)))
                    .child(div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(line.to_string()))
                    .child(div().text_color(tc(0x9D9D9D)).child(codicon(codicons::CLOSE, 14.0)).on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_breakpoint(&p2, line);
                        cx.notify();
                    })))
                    .on_mouse_up(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        this.open_file_at_location(&p3, line.saturating_sub(1), 0);
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        div().id("debug-viewlet").flex_1().min_h(px(0.0)).flex().flex_col().overflow_y_scroll().children(rows).into_any_element()
    }

    /// Opens (creating it if needed) `.vscode/launch.json` with the default configuration for the active file.
    pub fn open_launch_json(&mut self) {
        let path = self.workspace_root.join(".vscode").join("launch.json");
        if !path.exists() {
            let defaults: Vec<Value> = self.active_tab().and_then(|t| sabicode_dap::default_configuration(&t.language.id)).into_iter().collect();
            let _ = fs::create_dir_all(path.parent().unwrap_or(&self.workspace_root));
            let _ = fs::write(&path, sabicode_dap::launch_json_template(&defaults));
        }
        self.open_or_focus_file(&path);
        self.input_focus = InputFocus::Editor;
    }

    /// Floating debug toolbar (`debugToolBar.ts`).
    pub fn render_debug_toolbar(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let s = self.dbg.session.as_ref()?;
        let stopped = s.state == SessionState::Stopped;
        let button = |name: &'static str, enabled: bool, color: u32, action: &'static str| {
            div()
                .w(px(26.0))
                .h(px(26.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .text_color(if enabled { tc(color) } else { tc(0x6E7681) })
                .when(enabled, |d| d.hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer()))
                .child(icon(name, 16.0))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        match action {
                            "continue" => this.debug_start(false),
                            "pause" => this.debug_step("pause"),
                            "over" | "into" | "out" => this.debug_step(action),
                            "restart" => this.debug_restart(),
                            _ => this.debug_stop(),
                        }
                        cx.notify();
                    }),
                )
        };
        Some(
            div()
                .absolute()
                .top(px(vscode_layout::TITLE_BAR_HEIGHT_PX + 4.0))
                .left(px(560.0))
                .h(px(32.0))
                .px(px(4.0))
                .bg(tc(0x252526))
                .border_1()
                .border_color(tc(0x454545))
                .rounded(px(4.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(div().w(px(10.0)).h(px(20.0)).text_color(tc(0x6E7681)).child(icon("gripper", 14.0)))
                .child(if stopped { button("debug-continue", true, 0x75BEFF, "continue") } else { button("debug-pause", true, 0x75BEFF, "pause") })
                .child(button("debug-step-over", stopped, 0x75BEFF, "over"))
                .child(button("debug-step-into", stopped, 0x75BEFF, "into"))
                .child(button("debug-step-out", stopped, 0x75BEFF, "out"))
                .child(button("debug-restart", true, 0x89D185, "restart"))
                .child(button("debug-stop", true, 0xF48771, "stop")),
        )
    }

    /// DEBUG CONSOLE panel (`repl.ts`): output + expression input.
    pub fn render_debug_console(&self, cx: &mut Context<Self>) -> gpui::Div {
        let focused = self.input_focus == InputFocus::DebugConsole;
        let input = self.dbg.console_input.clone();
        // Output arrives in chunks (not always whole lines): join per category run, then split into lines.
        let mut lines: Vec<(String, String)> = Vec::new();
        let mut open_line = false;
        for (cat, text) in &self.dbg.console {
            for (i, part) in text.split('\n').enumerate() {
                if i == 0 && open_line {
                    if let Some(last) = lines.last_mut() {
                        last.1.push_str(part);
                    }
                } else {
                    lines.push((cat.clone(), part.to_string()));
                }
            }
            open_line = !text.ends_with('\n');
            if !open_line {
                lines.pop();
            }
        }
        let lines = lines[lines.len().saturating_sub(300)..].to_vec();
        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .id("debug-console-lines")
                    .flex_1()
                    .min_h(px(0.0))
                    .px(px(20.0))
                    .py(px(4.0))
                    .font_family(MONO_FONT)
                    .text_size(px(12.0))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .children(lines.into_iter().map(|(cat, l)| {
                        let color = match cat.as_str() {
                            "stderr" => 0xF48771,
                            "input" => 0x9D9D9D,
                            "result" => 0x4EC9B0,
                            "console" => 0x75BEFF,
                            _ => 0xCCCCCC,
                        };
                        div().whitespace_nowrap().text_color(tc(color)).child(SharedString::from(if l.is_empty() { " ".to_string() } else { l }))
                    })),
            )
            .child(
                div()
                    .h(px(24.0))
                    .mx(px(20.0))
                    .mb(px(4.0))
                    .px(px(6.0))
                    .border_t_1()
                    .border_color(if focused { tc(0x0078D4) } else { tc(0x3C3C3C) })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .font_family(MONO_FONT)
                    .text_size(px(12.0))
                    .cursor_text()
                    .child(codicon(codicons::CHEVRON_RIGHT, 14.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(self.render_text_input(InputFocus::DebugConsole, &input, "Evaluate expression...", focused)),
                    )
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                        this.input_focus = InputFocus::DebugConsole;
                        cx.notify();
                    })),
            )
    }
}
