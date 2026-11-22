//! Tasks in the workbench (Phase 7), ported from
//! `reference/vscode/src/vs/workbench/contrib/tasks/browser/{abstractTaskService,terminalTaskSystem}.ts`:
//! Run Task (quick pick), Run Build Task (`Ctrl+Shift+B`, the group's default), Run Test Task, Rerun Last,
//! Terminate, Configure. Tasks run in integrated terminals; when one ends, its problem matchers turn the
//! output into Problems (owner-scoped, replacing that owner's previous problems).

use super::*;
use sabicode_tasks::{MatcherRegistry, ProblemMatcher, Task, TaskGroup};

pub struct RunningTask {
    pub label: String,
    pub session_id: usize,
    pub matchers: Vec<ProblemMatcher>,
    exited_at: Option<std::time::Instant>,
}

#[derive(Default)]
pub struct TaskState {
    pub matchers: MatcherRegistry,
    pub running: Vec<RunningTask>,
    /// Tasks offered by the open "Run Task" quick pick.
    pub pick: Vec<Task>,
    pub last: Option<Task>,
    /// Problems from task problem matchers, by owner.
    pub problems: HashMap<String, Vec<DiagnosticMarker>>,
}

impl SabiWorkbench {
    /// Problem patterns / matchers: built-ins + every built-in and enabled extension's contributions.
    pub fn tasks_load_matchers(&mut self) {
        let mut reg = MatcherRegistry::with_defaults();
        for root in &self.ext.roots {
            if let Ok(text) = fs::read_to_string(root.join("package.json"))
                && let Ok(m) = sabicode_core::parse_jsonc::<serde_json::Value>(&text)
                && m.pointer("/contributes/problemMatchers").is_some() | m.pointer("/contributes/problemPatterns").is_some()
            {
                reg.add_contributions(&m);
            }
        }
        self.tasks.matchers = reg;
    }

    fn tasks_all(&mut self) -> Vec<Task> {
        let (tasks, err) = sabicode_tasks::all_tasks(&self.workspace_root);
        if let Some(e) = err {
            self.status_message = e;
        }
        tasks
    }

    /// `workbench.action.tasks.runTask`: quick pick of every task.
    pub fn tasks_pick(&mut self, group: Option<TaskGroup>) {
        let mut tasks = self.tasks_all();
        if let Some(g) = group {
            tasks.retain(|t| t.group == Some(g));
        }
        if tasks.is_empty() {
            self.status_message = "No tasks found. Configure them in .vscode/tasks.json (Tasks: Configure Task).".into();
            return;
        }
        self.tasks.pick = tasks;
        self.quick_input_mode = QuickInputMode::Task;
        self.quick_input_query.clear();
        self.quick_input_selected_idx = 0;
        self.quick_input_open = true;
        self.input_focus = InputFocus::QuickInput;
    }

    /// `workbench.action.tasks.build` / `.test`: the group's default task, else a pick.
    pub fn tasks_run_group(&mut self, group: TaskGroup) {
        let tasks = self.tasks_all();
        match sabicode_tasks::default_task(&tasks, group).cloned() {
            Some(t) => self.tasks_run(t),
            None => self.tasks_pick(Some(group)),
        }
    }

    pub fn tasks_filtered(&self) -> Vec<(usize, Task)> {
        let q = self.quick_input_query.trim();
        let mut v: Vec<(i32, usize, Task)> = self
            .tasks
            .pick
            .iter()
            .enumerate()
            .filter_map(|(i, t)| {
                if q.is_empty() {
                    return Some((0, i, t.clone()));
                }
                let s = score_fuzzy(&t.label, q, true).score;
                (s > 0).then(|| (s, i, t.clone()))
            })
            .collect();
        if !q.is_empty() {
            v.sort_by(|a, b| b.0.cmp(&a.0));
        }
        v.into_iter().map(|(_, i, t)| (i, t)).collect()
    }

    pub fn tasks_accept_pick(&mut self) {
        let picked = self.tasks_filtered().get(self.quick_input_selected_idx).map(|(_, t)| t.clone());
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query.clear();
        self.input_focus = InputFocus::Editor;
        if let Some(t) = picked {
            self.tasks_run(t);
        }
    }

    /// Runs a task (and its `dependsOn` tasks first, sequentially started) in a new terminal.
    pub fn tasks_run(&mut self, task: Task) {
        if !task.depends_on.is_empty() {
            let all = self.tasks_all();
            for dep in &task.depends_on {
                if let Some(d) = all.iter().find(|t| &t.label == dep).cloned() {
                    self.tasks_run(Task { depends_on: Vec::new(), ..d });
                }
            }
            if task.command.is_empty() {
                return;
            }
        }
        let ctx = sabicode_core::variables::VariableContext {
            workspace_folder: Some(self.workspace_root.clone()),
            file: self.active_tab().and_then(|t| t.file_path.clone()),
            config: Some(self.config.snapshot()),
            ..Default::default()
        };
        let resolved = match sabicode_tasks::resolve_task(&task, &ctx) {
            Ok(t) => t,
            Err(e) => {
                self.status_message = e;
                return;
            }
        };
        let (program, args) = sabicode_tasks::command_line(&resolved);
        let cwd = sabicode_tasks::task_cwd(&resolved, &self.workspace_root);
        let launch = sabicode_terminal::CustomLaunch {
            name: Some(format!("Task - {}", task.label)),
            program: Some(program),
            args,
            env: resolved.env.clone().into_iter().collect(),
        };
        let idx = self.terminal_service.create_custom_terminal(launch, cwd);
        let session = &mut self.terminal_service.sessions[idx];
        session.capture = Some(String::new());
        let session_id = session.id;
        let matchers = self.tasks.matchers.resolve(&task.problem_matcher);
        self.tasks.running.push(RunningTask { label: task.label.clone(), session_id, matchers, exited_at: None });
        self.tasks.last = Some(task.clone());
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::Terminal;
        self.status_message = format!("Running task '{}'…", task.label);
    }

    pub fn tasks_terminate(&mut self) {
        let ids: Vec<usize> = self.tasks.running.iter().map(|t| t.session_id).collect();
        for s in self.terminal_service.sessions.iter_mut().filter(|s| ids.contains(&s.id)) {
            s.interrupt();
        }
    }

    /// `workbench.action.tasks.configureTaskRunner`: opens (creating) `.vscode/tasks.json`.
    pub fn tasks_configure(&mut self) {
        let path = self.workspace_root.join(".vscode").join("tasks.json");
        if !path.exists() {
            let template = "{\n    // See https://go.microsoft.com/fwlink/?LinkId=733558\n    // for the documentation about the tasks.json format\n    \"version\": \"2.0.0\",\n    \"tasks\": [\n        {\n            \"label\": \"echo\",\n            \"type\": \"shell\",\n            \"command\": \"echo Hello\",\n            \"problemMatcher\": []\n        }\n    ]\n}\n";
            let _ = fs::create_dir_all(path.parent().unwrap_or(&self.workspace_root));
            let _ = fs::write(&path, template);
        }
        self.open_or_focus_file(&path);
        self.input_focus = InputFocus::Editor;
    }

    /// Called every UI tick: finishes tasks whose process exited (problem matching, exit message).
    pub fn tasks_pump(&mut self) -> bool {
        if self.tasks.running.is_empty() {
            return false;
        }
        let now = std::time::Instant::now();
        let mut changed = false;
        let mut finished: Vec<usize> = Vec::new();
        for (i, rt) in self.tasks.running.iter_mut().enumerate() {
            let Some(session) = self.terminal_service.sessions.iter().find(|s| s.id == rt.session_id) else {
                finished.push(i);
                continue;
            };
            if session.exit_code.is_some() && rt.exited_at.is_none() {
                rt.exited_at = Some(now);
            }
            // Let the last output chunks arrive before matching.
            if rt.exited_at.is_some_and(|t| now.duration_since(t) > std::time::Duration::from_millis(300)) {
                finished.push(i);
            }
        }
        for i in finished.into_iter().rev() {
            let rt = self.tasks.running.remove(i);
            changed = true;
            let Some(session) = self.terminal_service.sessions.iter_mut().find(|s| s.id == rt.session_id) else { continue };
            let code = session.exit_code.unwrap_or(0);
            let output = session.capture.take().unwrap_or_default();
            if let Some(trace) = std::env::var_os("SABICODE_TASK_TRACE") {
                let _ = fs::write(trace, &output);
            }
            session.print_local("\n\x1b[0m * Terminal will be reused by tasks, press any key to close it.\n");
            let mut count = 0;
            for m in &rt.matchers {
                let problems = m.match_output(&output, &self.workspace_root);
                count += problems.len();
                let markers = problems
                    .into_iter()
                    .map(|p| {
                        let rel = p.file.strip_prefix(&self.workspace_root).unwrap_or(&p.file).to_string_lossy().replace('\\', "/");
                        DiagnosticMarker {
                            file_name: p.file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                            relative_path: rel,
                            file_path: p.file.clone(),
                            severity: match p.severity {
                                sabicode_tasks::Severity::Error => DiagnosticSeverity::Error,
                                sabicode_tasks::Severity::Warning => DiagnosticSeverity::Warning,
                                sabicode_tasks::Severity::Info => DiagnosticSeverity::Info,
                            },
                            message: p.message,
                            source: p.source,
                            code: p.code,
                            line: p.line - 1,
                            column: p.column - 1,
                            end_line: p.end_line.saturating_sub(1),
                            end_column: p.end_column.saturating_sub(1).max(p.column),
                        }
                    })
                    .collect();
                self.tasks.problems.insert(m.owner.clone(), markers);
            }
            self.rebuild_diagnostics();
            self.status_message = format!(
                "Task '{}' finished with exit code {code}{}",
                rt.label,
                if rt.matchers.is_empty() { String::new() } else { format!(" ({count} problems)") }
            );
        }
        changed
    }
}
