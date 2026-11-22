//! Debug Adapter Protocol client (Phase 7), ported from `reference/vscode/src/vs/workbench/contrib/debug/`:
//! - [`transport`]: adapter process + `Content-Length` framed messages (`node/debugAdapter.ts`).
//! - [`session`]: session lifecycle, threads / stack / scopes / variables (`browser/debugSession.ts`).
//! - [`launch`]: `launch.json`, default configurations, adapter resolution (`debugConfigurationManager.ts`).
//! - [`breakpoints`]: source breakpoints (`common/debugModel.ts`).

pub mod breakpoints;
pub mod launch;
pub mod session;
pub mod transport;

pub use breakpoints::{Breakpoint, BreakpointStore};
pub use launch::{ContributedDebugger, default_configuration, launch_json_template, read_launch_configurations, resolve_adapter};
pub use session::{DebugSession, Scope, SessionEvent, SessionState, StackFrame, Thread, Variable};
pub use transport::AdapterExecutable;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    /// Python with debugpy (`SABICODE_TEST_PYTHON`, e.g. a venv); skipped when unset.
    fn python() -> Option<String> {
        std::env::var("SABICODE_TEST_PYTHON").ok().filter(|p| std::path::Path::new(p).is_file())
    }

    fn wait(s: &mut DebugSession, secs: u64, mut pred: impl FnMut(&SessionEvent, &DebugSession) -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < deadline {
            for e in s.pump_wait(Duration::from_millis(200)) {
                if let SessionEvent::Error(m) = &e {
                    eprintln!("debug error: {m}");
                }
                if pred(&e, s) {
                    return true;
                }
            }
        }
        false
    }

    #[test]
    fn test_debugpy_breakpoint_variables_evaluate_step() {
        let Some(py) = python() else {
            eprintln!("SABICODE_TEST_PYTHON not set; skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("sabicode_dap_it_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("prog.py");
        std::fs::write(&script, "total = 0\nfor i in range(3):\n    total += i\nprint('done', total)\n").unwrap();

        let mut bps = BreakpointStore::default();
        bps.toggle(&script, 3);
        let config = json!({
            "name": "test", "type": "debugpy", "request": "launch", "program": script.to_string_lossy(),
            "console": "internalConsole", "python": py, "justMyCode": true,
        });
        let adapter = resolve_adapter(&config, &[]).unwrap();
        let mut s = DebugSession::start(&adapter, config, &bps).expect("start debugpy");

        assert!(wait(&mut s, 60, |e, _| matches!(e, SessionEvent::BreakpointsVerified { verified, .. } if verified == &vec![3])), "breakpoint verified");
        assert!(wait(&mut s, 60, |e, _| matches!(e, SessionEvent::Stopped { reason, .. } if reason == "breakpoint")), "stopped at breakpoint");
        // Frames → scopes → locals arrive asynchronously.
        assert!(wait(&mut s, 30, |_, s| s.scopes.first().is_some_and(|sc| s.variables.contains_key(&sc.variables_reference))));
        assert_eq!(s.frames[0].line, 3);
        assert_eq!(s.frames[0].path.as_deref().map(|p| p.file_name().unwrap().to_owned()), Some("prog.py".into()));
        let locals = &s.variables[&s.scopes[0].variables_reference];
        assert!(locals.iter().any(|v| v.name == "total" && v.value == "0"), "{locals:?}");

        let token = s.evaluate("total + 40", "repl");
        assert!(wait(&mut s, 30, |e, _| matches!(e, SessionEvent::Evaluated { token: t, result: Ok((v, _)) } if *t == token && v == "40")));

        // Continue to the next hit: i == 1, total == 0 + 0.
        s.continue_();
        assert!(wait(&mut s, 30, |e, _| matches!(e, SessionEvent::Stopped { .. })));
        assert!(wait(&mut s, 30, |_, s| s.scopes.first().is_some_and(|sc| s.variables.contains_key(&sc.variables_reference))));
        let locals = &s.variables[&s.scopes[0].variables_reference];
        assert!(locals.iter().any(|v| v.name == "i" && v.value == "1"), "{locals:?}");

        // Remove the breakpoint and run to the end.
        bps.toggle(&script, 3);
        s.set_breakpoints(&script, bps.for_file(&script));
        s.continue_();
        let mut output = String::new();
        assert!(wait(&mut s, 60, |e, _| {
            if let SessionEvent::Output { text, .. } = e {
                output.push_str(text);
            }
            matches!(e, SessionEvent::Terminated)
        }));
        assert!(output.contains("done 3"), "{output}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
