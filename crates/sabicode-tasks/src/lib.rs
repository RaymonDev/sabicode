//! Tasks (`tasks.json`, detected npm / cargo tasks) and problem matchers (Phase 7).

pub mod problem_matcher;
pub mod tasks;

pub use problem_matcher::{MatcherRegistry, Problem, ProblemMatcher, Severity};
pub use tasks::{Task, TaskGroup, all_tasks, command_line, default_task, detect_tasks, read_tasks_json, resolve_task, task_cwd};
