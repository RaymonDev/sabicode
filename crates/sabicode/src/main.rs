// A GUI application on Windows: started from Explorer or the Start menu it must not open a console window
// (creating one also cost ~300 ms before `main`). Debug builds keep the console for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use sabicode_core::{ConfigTarget, ConfigurationService, paths};
use sabicode_git::query_repository_state;
use sabicode_lsp::LspIntelligenceEngine;
use sabicode_search::{
    PatternInfo, TextSearchQuery, index_workspace_files, quick_open_files, search_workspace,
};
use sabicode_syntax::SyntaxRegistry;
use sabicode_terminal::TerminalService;
use sabicode_theme::{DEFAULT_COLOR_THEME, SetiIconTheme, builtin_extensions_dir, load_color_theme, vscode_layout};
use sabicode_ui::{StartupData, run_workbench_app};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Loads settings, scans the built-in languages and grammars, and loads the color and file icon themes.
/// Returns the startup data and the number of linked grammars.
/// Without a path argument: the working directory, unless it is the filesystem root or SabiCode's own
/// folder (started from Finder, a desktop launcher or the Start menu shortcut), where the home folder is
/// opened instead of indexing the disk or the installation.
fn default_workspace() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let exe_dir = env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    if cwd.parent().is_none() || exe_dir.as_deref() == Some(cwd.as_path()) {
        env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or(cwd)
    } else {
        cwd
    }
}

fn prepare(workspace_root: &Path, open_files: Vec<PathBuf>) -> (StartupData, usize) {
    let config = Arc::new(ConfigurationService::new());
    for e in load_settings(&config, workspace_root) {
        eprintln!("settings: {e}");
    }
    sabicode_ui::perf::phase("settings");
    let mut syntax_reg = SyntaxRegistry::new();
    let ext_dir = builtin_extensions_dir();
    let linked_grammars = ext_dir
        .as_deref()
        .map(|d| syntax_reg.scan_vscode_extensions_dir(d))
        .unwrap_or(0);
    sabicode_ui::perf::phase("grammars");
    let wanted_theme = config
        .get_str("workbench.colorTheme")
        .unwrap_or_else(|| DEFAULT_COLOR_THEME.into());
    // The default theme is compiled in (same file); others are looked up among the built-in extensions.
    let theme = if wanted_theme == DEFAULT_COLOR_THEME {
        sabicode_theme::VsCodeTheme::sabicode_sumi()
    } else {
        load_color_theme(&wanted_theme)
    };
    sabicode_ui::perf::phase("theme");
    let seti_icons = ext_dir
        .as_deref()
        .map(|d| d.join("theme-seti/icons/vs-seti-icon-theme.json"))
        .and_then(|p| SetiIconTheme::load_from_file(p).ok())
        .unwrap_or_default();
    sabicode_ui::perf::phase("icons");
    let startup = StartupData { theme, seti_icons, syntax_registry: Arc::new(syntax_reg), config, open_files };
    (startup, linked_grammars)
}

/// GPUI's text system starts by building DirectWrite's system font collection (~65 ms in a fresh
/// process), right after creating the Direct3D device (~50 ms). Building it first on a thread of its own
/// overlaps the two. The factory is DirectWrite's process-wide shared one, which GPUI then gets with the
/// collection already loaded, so this costs no extra memory.
#[cfg(windows)]
fn warm_directwrite() {
    use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory5};
    std::thread::spawn(|| {
        // SAFETY: plain DirectWrite calls; the shared factory is thread-safe.
        unsafe {
            if let Ok(factory) = DWriteCreateFactory::<IDWriteFactory5>(DWRITE_FACTORY_TYPE_SHARED) {
                let mut collection = None;
                let _ = factory.GetSystemFontCollection(false, &mut collection, true);
                // Keep the shared factory and its collection alive for GPUI, which uses the same objects.
                std::mem::forget((factory, collection));
            }
        }
    });
}

/// Console output (`--version`, `--check`, traces) goes to the terminal SabiCode was started from: a GUI
/// application has no console of its own. Redirected output (`> file`, pipes) already works and is kept.
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE};
    // SAFETY: plain Win32 calls without pointers.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

/// Puts this process in a Job Object that kills every process in it when SabiCode exits, even when it
/// crashes or is killed: the extension host, language servers, debug adapters, task and terminal
/// processes (child processes join the job automatically). Windows does not otherwise end children
/// with their parent, and orphaned Node hosts were left spinning.
#[cfg(windows)]
fn kill_children_on_exit() {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain Win32 calls with valid arguments; the job handle is intentionally kept open for the
    // life of the process (closing it at exit is what kills the children).
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        // BREAKAWAY_OK: other SabiCode windows (File > New Window / Open Folder) are started outside the job
        // so they outlive this one.
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const _,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok != 0 {
            AssignProcessToJobObject(job, GetCurrentProcess());
        }
    }
}

/// Loads user `settings.json` and the workspace's `.vscode/settings.json` into the configuration layers.
fn load_settings(config: &ConfigurationService, workspace_root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let layers = [
        (ConfigTarget::User, paths::user_settings_path()),
        (ConfigTarget::Workspace, Some(paths::workspace_settings_path(workspace_root))),
    ];
    for (target, path) in layers {
        if let Some(path) = path
            && let Ok(raw) = std::fs::read_to_string(&path)
            && let Err(e) = config.load_jsonc(target, &raw)
        {
            errors.push(format!("{}: {e}", path.display()));
        }
    }
    errors
}

/// Lets the SabiCode window in process `pid` come to the front (Windows only lets the process that has
/// the focus pass that on).
fn allow_foreground(pid: u32) {
    #[cfg(windows)]
    // SAFETY: plain call with a process id.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid);
    }
    #[cfg(not(windows))]
    let _ = pid;
}

fn main() {
    sabicode_ui::perf::mark_process_start();
    #[cfg(windows)]
    kill_children_on_exit();
    // Extension webviews are native child windows (WebView2). GPUI's DirectComposition target is created
    // `topmost`, which would draw over them; a plain HWND swap chain lets them show.
    #[cfg(windows)]
    if std::env::var_os("GPUI_DISABLE_DIRECT_COMPOSITION").is_none() {
        // SAFETY: single-threaded at this point (before GPUI or any worker thread starts).
        unsafe { std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1") };
    }
    #[cfg(windows)]
    warm_directwrite();
    let args: Vec<String> = env::args().collect();
    let headless_check = args.iter().any(|a| a == "--check" || a == "--version");
    #[cfg(windows)]
    if headless_check
        || ["SABICODE_BENCH", "SABICODE_PERF_TRACE", "SABICODE_LSP_TRACE", "SABICODE_EXTHOST_TRACE"]
            .iter()
            .any(|v| env::var_os(v).is_some())
    {
        attach_parent_console();
    }

    // Folders and files from the command line (`sabicode .`, `sabicode src/main.rs`, the file manager's
    // "Open with SabiCode"): the first folder is the workspace and files open in editors; with only files,
    // the first file's folder is the workspace.
    let paths: Vec<PathBuf> = args
        .iter()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .map(|a| std::path::absolute(a).unwrap_or_else(|_| PathBuf::from(a)))
        .collect();
    let open_files: Vec<PathBuf> = paths.iter().filter(|p| p.is_file()).cloned().collect();

    // Single instance: files go to the SabiCode window that was active last, and a folder that is already
    // open brings its window to the front; this process then ends. `-n` / `--new-window` opens a new
    // window anyway.
    let new_window = args.iter().any(|a| a == "-n" || a == "--new-window");
    if !headless_check && !new_window && env::var_os("SABICODE_BENCH").is_none() {
        let folders: Vec<&PathBuf> = paths.iter().filter(|p| p.is_dir()).collect();
        let request = match (folders.as_slice(), open_files.is_empty()) {
            ([], false) => Some(sabicode_core::instance::OpenRequest { files: open_files.clone(), folder: None }),
            ([folder], true) => Some(sabicode_core::instance::OpenRequest { files: Vec::new(), folder: Some((*folder).clone()) }),
            _ => None,
        };
        if request.is_some_and(|r| sabicode_core::instance::forward(&r, allow_foreground)) {
            return;
        }
    }
    let workspace_root = paths
        .iter()
        .find(|p| !p.is_file())
        .cloned()
        .or_else(|| open_files.first().and_then(|f| f.parent()).map(Path::to_path_buf))
        // No arguments: the folder used last (like VS Code reopening its last window).
        .or_else(|| paths.is_empty().then(|| sabicode_core::session::Recent::load().last_folder().map(Path::to_path_buf)).flatten())
        .unwrap_or_else(default_workspace);

    if !headless_check {
        // Settings, grammars and themes are read on a worker thread while GPUI sets up the GPU, the
        // window and fonts on this one; the workbench joins it once the platform is ready.
        let root = workspace_root.clone();
        let worker = std::thread::spawn(move || prepare(&root, open_files));
        run_workbench_app(workspace_root, move || {
            let (startup, _) = worker.join().expect("startup preparation panicked");
            startup
        });
        return;
    }
    let (startup, linked_grammars) = prepare(&workspace_root, open_files);
    let StartupData { theme, config, .. } = startup;

    // `--check`: headless smoke test of every subsystem (kept out of the normal startup path).
    let gallery_provider = config
        .get_str("extensions.gallery.provider")
        .unwrap_or_default();
    let indexed_files = index_workspace_files(&workspace_root, 3000);
    let quick_hits = quick_open_files(&indexed_files, "main.rs", 5);
    let search_res = search_workspace(
        &workspace_root,
        &indexed_files,
        &TextSearchQuery::new(PatternInfo::new("SabiWorkbench")),
    )
    .unwrap_or_default();
    let git_state = query_repository_state(&workspace_root);
    let term_service = TerminalService::new(&workspace_root);
    let lsp_engine = LspIntelligenceEngine::new(&workspace_root, &indexed_files);
    let def_check = lsp_engine
        .find_definition("SabiWorkbench")
        .map(|s| format!("{}:{}", s.relative_path, s.line + 1))
        .unwrap_or_else(|| "none".to_string());

    println!(
        "SabiCode v{} | Theme: '{}' ({} colors, {} token rules) | Linked Grammars: {} | Indexed Files: {} (QuickOpen top='{}', Search 'SabiWorkbench'={} hits in {} files) | Git: branch='{}' ({} staged, {} changes) | Terminal: {} ('{}') | LSP: {} symbols, {} diagnostics, def(SabiWorkbench)='{}' | Gallery: {} | Layout: ActivityBar={}px, StatusBar={}px",
        env!("CARGO_PKG_VERSION"),
        theme.name,
        theme.colors.len(),
        theme.token_rules.len(),
        linked_grammars,
        indexed_files.len(),
        quick_hits
            .first()
            .map(|h| h.entry.relative_path.as_str())
            .unwrap_or("none"),
        search_res.total_matches,
        search_res.file_matches.len(),
        git_state.branch_name,
        git_state.staged_changes.len(),
        git_state.working_tree_changes.len(),
        term_service.sessions.len(),
        term_service
            .active_session()
            .map(|s| s.title.as_str())
            .unwrap_or("none"),
        lsp_engine.workspace_symbols.len(),
        lsp_engine.diagnostics.len(),
        def_check,
        gallery_provider,
        vscode_layout::ACTIVITY_BAR_WIDTH_PX,
        vscode_layout::STATUS_BAR_HEIGHT_PX,
    );
}
