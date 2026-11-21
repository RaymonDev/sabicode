# SabiCode — Detailed Rust Rewrite Architecture & Implementation Map

**Reference Baseline:** `reference/vscode` (`sabicode-stripped` branch — 3,212 non-test `.ts` files, 947k LOC, 1,510 desktop-reachable modules)
**Goal:** Rewrite the stripped VS Code desktop editor in native Rust (**SabiCode**) using **GPUI** with **1:1 pixel-accurate VS Code UI parity**, while preserving **VS Code Extension Store compatibility (OpenVSX + Microsoft Marketplace)** and **VS Code Extension compatibility**.

---

## 1. Core Architectural Strategy

A native Rust rewrite of VS Code does **not** translate TypeScript line-by-line into Rust, nor does it embed Electron/Chromium. Instead, it replaces VS Code's 4-process Electron architecture with a **single fast native Rust binary** plus an **on-demand Extension Host sidecar** for JS/TS extensions:

```mermaid
flowchart TD
    subgraph RustApp["SabiCode Native Rust Process (Single Binary)"]
        UI["sabicode-ui (GPU Canvas: GPUI or wgpu + cosmic-text)"]
        WB["Workbench Shell (Layout, Tabs, Explorer, Search, StatusBar, Palette)"]
        ED["sabicode-editor (Viewport, Multi-Cursor, Folding, Diff, Widgets)"]
        BUF["sabicode-buffer (ropey Rope + Undo/Redo)"]
        SYN["sabicode-syntax (tree-sitter + syntect/TextMate)"]
        SRCH["sabicode-search (in-process ripgrep / grep-searcher)"]
        TERM["sabicode-terminal (portable-pty + alacritty_terminal)"]
        GIT["sabicode-git (gix / git2 + diff gutter)"]
        LSP["sabicode-lsp (native async LSP client)"]
        DAP["sabicode-dap (Debug Adapter Protocol client)"]
        MKT["sabicode-marketplace (OpenVSX + MS Marketplace + VSIX)"]
        EXT["sabicode-exthost (RPC Bridge + Extension Registry)"]
        WV["Lazy OS WebView (wry — ONLY if an extension opens a Webview)"]
    end

    subgraph Sidecar["Optional JS Extension Host Sidecar (Spawned On-Demand)"]
        NODE["Node.js Extension Host (extHostProcess)"]
        VSIX["3rd-Party JS/TS .vsix Extensions"]
    end

    UI --> WB
    WB --> ED
    ED --> BUF
    ED --> SYN
    WB --> SRCH
    WB --> TERM
    WB --> GIT
    ED --> LSP
    WB --> DAP
    WB --> MKT
    MKT --> EXT
    EXT -- "IPC / Binary RPC (extHost.protocol)" --> NODE
    NODE --> VSIX
    EXT -. "Only if extension requests WebviewPanel" .-> WV
```

### Why This Architecture Wins
1. **Zero Electron / Zero Chromium RAM tax:** UI, editor, terminal, search, file watching, Git, LSP, and marketplace run natively in Rust (~40–80 MB idle RAM, <100 ms cold start).
2. **100% Native Declarative Extensions:** Color themes, icon themes, TextMate grammars (`.tmLanguage.json`), language configs, snippets, and keymaps from `.vsix` packages load directly in Rust — **no Node.js process is spawned at all** until a code-executing extension activates.
3. **Real VS Code Extension Compatibility:** Extensions with `"main"` JS/TS code run in a sandboxed Node.js Extension Host speaking VS Code's `extHost.protocol` RPC contract to `sabicode-exthost`.
4. **Zero-Bundle Webviews:** If a 3rd-party extension opens a `WebviewPanel`, SabiCode embeds the OS-native webview (`wry`: WebView2 on Windows, WKWebView on macOS, WebKitGTK on Linux) lazily on demand.

---

## 2. Cargo Workspace Layout & 1-to-1 VS Code Subsystem Map

Every remaining subsystem in `reference/vscode/src/vs/` maps cleanly into a modular Cargo workspace:

```text
SabiCode/
├── Cargo.toml                     # Cargo workspace root
├── crates/
│   ├── sabicode-core/              # Config, commands, context keys, keybindings, storage, logging
│   ├── sabicode-fs/                # Async VFS, native file watcher, encodings, atomic save, backups
│   ├── sabicode-buffer/            # Rope text buffer, undo/redo, line endings, dirty state
│   ├── sabicode-syntax/            # TextMate (.tmLanguage.json) + Tree-sitter highlighting & folding
│   ├── sabicode-theme/             # VS Code JSON color themes, icon themes, scope-to-color resolver
│   ├── sabicode-editor/            # Editor state, view model, multi-cursor, find, diff, widgets
│   ├── sabicode-search/            # In-process ripgrep workspace search & replace
│   ├── sabicode-terminal/          # Native PTY + VT100/xterm terminal emulator
│   ├── sabicode-git/               # Native Git status, diff gutter, staging, branches, commits
│   ├── sabicode-lsp/               # Language Server Protocol client & feature aggregation
│   ├── sabicode-dap/               # Debug Adapter Protocol client & debug state
│   ├── sabicode-marketplace/       # Dual OpenVSX + MS Marketplace client & VSIX installer
│   ├── sabicode-exthost/           # Extension manifest loader + Node.js RPC bridge
│   ├── sabicode-ui/                # GPU-accelerated UI toolkit, workbench layout, views, menus
│   └── sabicode-app/               # Desktop binary entrypoint, CLI, windowing, OS integration
├── exthost-runtime/               # Minimal JS shim for Node.js Extension Host (vscode API surface)
├── docs/
│   ├── strip-map.md
│   └── rust-rewrite-map.md
└── reference/vscode/              # Stripped VS Code 1.148.0 reference (sabicode-stripped)
```

### Exact Module Mapping (`reference/vscode/src/vs/` → Rust Crates)

| Stripped VS Code Source | Target Rust Crate | Recommended Rust Crates |
|---|---|---|
| `vs/base/common/*`, `vs/platform/{commands,contextkey,configuration,keybinding,storage,log,actions,registry,lifecycle}` | `sabicode-core` | `serde`, `jsonc-parser`, `tracing`, `rusqlite` (for `state.vscdb` compat), `tokio`, `parking_lot`, `ahash` |
| `vs/platform/files`, `vs/platform/backup`, `vs/workbench/services/{files,textfile,workingCopy}` | `sabicode-fs` | `notify` + `notify-debouncer-mini`, `encoding_rs`, `chardetng`, `tokio::fs`, `tempfile` |
| `vs/editor/common/model/pieceTreeTextBuffer`, `vs/platform/undoRedo` | `sabicode-buffer` | `ropey`, `similar` (Myers/Patience diff) |
| `vs/workbench/services/{textMate,treeSitter}`, `vs/editor/common/languages` | `sabicode-syntax` | `tree-sitter`, `syntect` (with `regex-onig` or `fancy-regex` for `.tmLanguage.json`) |
| `vs/platform/theme`, `vs/workbench/services/themes`, `vs/workbench/contrib/themes` | `sabicode-theme` | `serde_json`, `jsonc-parser`, `csscolorparser` |
| `vs/editor/{browser,common,contrib/*}`, `vs/workbench/contrib/{codeEditor,snippets,format,folding,inlayHints,codeActions,bulkEdit}` | `sabicode-editor` | Custom viewport + `sabicode-buffer` + `sabicode-syntax` + `nucleo-matcher` (fuzzy) |
| `vs/workbench/services/search`, `vs/workbench/contrib/search` | `sabicode-search` | `grep-searcher`, `grep-regex`, `grep-matcher`, `ignore`, `globset`, `rayon` |
| `vs/platform/terminal`, `vs/workbench/contrib/{terminal,terminalContrib}` | `sabicode-terminal` | `portable-pty`, `alacritty_terminal` (or `vte`) |
| `vs/platform/git`, `vs/workbench/contrib/{scm,git}`, `extensions/git` | `sabicode-git` | `gix` (gitoxide) + `git` CLI fallback for credential helpers/hooks |
| `vs/editor/contrib/{hover,suggest,gotoSymbol,rename,codeAction,parameterHints,semanticTokens}`, `vs/workbench/contrib/{markers,outline}` | `sabicode-lsp` | `lsp-types`, `tokio::process`, `serde_json` |
| `vs/platform/debug`, `vs/workbench/contrib/debug` | `sabicode-dap` | `dap` (or custom `serde` DAP types), `tokio` |
| `vs/platform/extensionManagement`, `vs/workbench/services/extensionManagement`, `vs/workbench/contrib/extensions` | `sabicode-marketplace` | `reqwest` (rustls), `zip`, `semver`, `pulldown-cmark` (README rendering) |
| `vs/workbench/api/{browser,common,node}`, `vs/workbench/services/extensions` | `sabicode-exthost` | `tokio::process`, `tokio::net`, `serde_json` / binary framing |
| `vs/workbench/browser/{layout,parts/*}`, `vs/workbench/contrib/{files,output,preferences,quickaccess,webview*,customEditor,mediaPreview}` | `sabicode-ui` | **GPUI** (`gpui` crate) **or** `winit` + `wgpu` + `cosmic-text` + `taffy` (flexbox/grid) |
| `vs/code/electron-main/*`, `vs/platform/{windows,dialogs,clipboard,menubar,native,url}` | `sabicode-app` | `clap`, `rfd` (native file dialogs), `arboard` (clipboard), `muda` (native menu bar), `wry` (lazy webviews) |

---

## 3. UI Framework Choice (Critical Decision Before Writing Code)

| Option | Pros | Cons | Recommendation |
|---|---|---|---|
| **Option A: `gpui` (Zed's Rust GPU UI framework)** | Purpose-built for 120fps code editors; built-in text shaping, GPU atlases, flexbox (`taffy`), keyboard dispatch, actions, focus trees, themes, and virtualized lists. Saves 6–12 months of UI engine work. | Rapidly evolving API; requires matching Zed's GPUI crate version; Windows support is newer than macOS/Linux. | **Best if you want maximum velocity** |
| **Option B: Custom `winit` + `wgpu` + `cosmic-text` + `taffy`** | 100% control over rendering, zero framework lock-in, rock-solid cross-platform (Windows DX12/Vulkan, macOS Metal, Linux Vulkan). | You must build your own widget library (trees, tabs, inputs, scrollbars, popovers, menus, IME handling). | **Best if you want full ownership** |
| **Option C: `iced` / `egui` / `floem`** | Fast to prototype widgets. | `egui` is immediate-mode (harder to hit VS Code polish/IME/selection); `iced` lacks a battle-tested multi-million-line virtualized code canvas. | Not recommended for a full VS Code replacement |

> [!TIP]
> Regardless of whether you pick **GPUI** or **custom `wgpu + cosmic-text + taffy`**, keep **100% of editor logic, buffer, syntax, search, git, LSP, terminal state, and marketplace in headless crates** (`sabicode-core` through `sabicode-exthost`) with zero UI dependencies. That way the UI layer is strictly a thin reactive renderer over clean Rust state!

---

## 4. Phased Implementation Roadmap

### Phase 0 — Cargo Workspace & Core Foundation (Weeks 1–2)
**Goal:** Headless foundation that loads VS Code settings, keybindings, themes, and files.
- Initialize root `Cargo.toml` workspace with `sabicode-core`, `sabicode-fs`, `sabicode-theme`, `sabicode-buffer`.
- **`sabicode-core`:**
  - `CommandRegistry` (register/execute commands by string ID like `workbench.action.files.save`).
  - `ContextKeyService` + boolean expression evaluator (`editorTextFocus && !inQuickOpen`).
  - `ConfigurationService` reading `settings.json` (JSONC) with default/user/workspace layers and live reload.
  - `KeybindingService` parsing VS Code `keybindings.json` chords (`Ctrl+K Ctrl+S`) + `when` clauses.
  - `StorageService` backed by SQLite (`rusqlite`) for window state, recent folders, and global state.
- **`sabicode-fs`:**
  - Async file read/write, encoding detection (`encoding_rs` + `chardetng`), atomic write-via-temp, and live filesystem watching (`notify`).
- **`sabicode-theme`:**
  - Parse VS Code `.json` color themes (from `reference/vscode/extensions/theme-defaults/themes/`) into typed `ThemeColors` + TextMate scope rules.
- **Done when:** `cargo test` passes unit tests for config layering, context-key evaluation, keybinding chord matching, theme parsing, and atomic file I/O.

### Phase 1 — High-Performance Text Buffer, Syntax & GPU Editor Canvas (Weeks 3–6)
**Goal:** Open and edit any file at 120fps with VS Code themes and syntax highlighting.
- **`sabicode-buffer`:**
  - Wrap `ropey::Rope` with UTF-8 / UTF-16 offset conversion (critical for LSP & VS Code extension API!), LF/CRLF handling, transaction-based undo/redo stack, and dirty tracking.
- **`sabicode-syntax`:**
  - Load `.tmLanguage.json` grammars directly from `reference/vscode/extensions/*/syntaxes/` via `syntect` (for instant support of all 77 built-in languages!).
  - Add incremental `tree-sitter` parser layer for structural folding, indentation, and semantic queries.
- **`sabicode-editor` + `sabicode-ui` + `sabicode-app`:**
  - Open a native GPU window (`sabicode-app`) rendering a single editable buffer:
    - Smooth scrolling, line numbers gutter, active-line highlight, cursor blinking, selection, clipboard copy/cut/paste.
    - Multi-cursor (`Alt+Click`, `Ctrl+D`), word/line navigation, auto-indent, bracket matching, comment toggle (`Ctrl+/`), in-file Find & Replace (`Ctrl+F` / `Ctrl+H`), code folding.
- **Done when:** You can launch `sabicode path/to/file.rs`, edit a 100k-line file smoothly at 120fps with Dark+ syntax highlighting, multi-cursor, undo/redo, find/replace, and save (`Ctrl+S`).

### Phase 2 — Workbench Shell, Explorer, Command Palette & Ripgrep Search (Weeks 7–10)
**Goal:** A genuinely usable daily-driver lightweight code editor.
- **Workbench Layout (`sabicode-ui`):**
  - Activity Bar, collapsible Primary Sidebar, Editor Groups with Tabs & Splits (horizontal/vertical), bottom Panel, Status Bar, native Menu Bar (`muda`) & File Dialogs (`rfd`).
- **File Explorer (`sabicode-fs` + `sabicode-ui`):**
  - Virtualized file tree with `notify` live refresh, create/rename/delete/drag-and-drop, `.gitignore` dimming, Seti file icons (`theme-seti`).
- **Quick Open (`Ctrl+P`) & Command Palette (`Ctrl+Shift+P`):**
  - Powered by `nucleo-matcher` (Helix's ultra-fast fuzzy matcher) + `ignore` crate for instant project file indexing.
- **Workspace Search & Replace (`sabicode-search`):**
  - In-process `grep-searcher` + `rayon` parallel search across workspace with regex, case-sensitive, whole-word, include/exclude globs, and multi-file replace.
- **Settings UI:**
  - Open `settings.json` / `keybindings.json` directly + searchable Settings editor view.
- **Done when:** You can open the SabiCode repo itself in SabiCode, jump between files with `Ctrl+P`, search across the codebase in <50ms, split panes, and edit/save files.

### Phase 3 — Integrated Terminal & Git/SCM (Weeks 11–13)
**Goal:** Replace external terminal and Git GUI.
- **`sabicode-terminal`:**
  - Spawn shells (PowerShell/cmd on Windows via ConPTY, zsh/bash on macOS/Linux) using `portable-pty`.
  - Feed byte stream into `alacritty_terminal::Term` state machine and render cells directly on the GPU canvas with ANSI 256/truecolor, mouse reporting, selection, copy/paste, and multiple terminal tabs/splits.
- **`sabicode-git`:**
  - Read repo state via `gix` (gitoxide): current branch, modified/staged/untracked files, inline editor gutter diff markers (added/modified/deleted lines using `similar`).
  - Source Control sidebar: stage/unstage files & hunks, discard changes, commit message input, branch switcher, and 2-way diff editor view.
- **Done when:** You can run `cargo test` inside SabiCode's integrated terminal and inspect/stage/commit Git changes from the SCM sidebar.

### Phase 4 — Native LSP & Code Intelligence (Weeks 14–17)
**Goal:** Full IDE intelligence (`rust-analyzer`, `typescript-language-server`, `pyright`, `clangd`, etc.).
- **`sabicode-lsp`:**
  - Async JSON-RPC 2.0 transport over stdio/TCP with `lsp-types`, managing per-language server lifecycles (`initialize`, `didOpen`, `didChange` incremental sync, `didSave`, `didClose`).
- **Editor Intelligence Widgets (`sabicode-editor` + `sabicode-ui`):**
  - Diagnostics (squiggly underlines + bottom **Problems** panel).
  - Autocomplete / Suggest popup (`textDocument/completion` + snippet expansion).
  - Hover docs (`textDocument/hover` rendered via `pulldown-cmark`).
  - Go to Definition / Type Definition / References (`F12`, `Shift+F12`, Peek view).
  - Signature Help, Rename Symbol (`F2`), Code Actions / Quick Fixes (`Ctrl+.`), Format Document, Document Outline & Breadcrumbs, Inlay Hints, Semantic Tokens.
- **Done when:** Opening SabiCode with `rust-analyzer` gives full completions, hover docs, inline errors, go-to-definition, and quick fixes.

### Phase 5 — Dual-Registry Extension Store (`sabicode-marketplace`) (Weeks 18–20)
**Goal:** Working Extension Store supporting **both OpenVSX and Microsoft VS Code Marketplace** out of the box.
- **`sabicode-marketplace`:**
  - Implement the VS Code Gallery REST client (`POST /extensionquery` with exact filter/flag/sort payloads matching `reference/vscode/src/vs/platform/extensionManagement/common/extensionGalleryService.ts`).
  - Query **OpenVSX** (`https://open-vsx.org/vscode/gallery`) and **Microsoft Marketplace** (`https://marketplace.visualstudio.com/_apis/public/gallery`) concurrently with `tokio::join!`, deduplicating by `publisher.name` (case-insensitive).
  - Download `.vsix` packages, verify `engines.vscode` semver compatibility, unzip into `~/.sabicode/extensions/<publisher.name-version>/`, and track installed/enabled/disabled state in `extensions.json`.
  - Render Extension Store sidebar (Search, Installed, Popular, Updates) and Extension Details tab (icon, stats, README markdown via `pulldown-cmark`, Install/Uninstall/Disable buttons).
- **Native Declarative Extension Activation:**
  - Immediately load `contributes.{themes, iconThemes, grammars, languages, snippets, keybindings, configuration}` from any installed `.vsix` natively in Rust!
- **Done when:** You can search for any theme, icon pack, or language grammar in the Extensions sidebar, click **Install**, and see it activate immediately in Rust.

### Phase 6 — VS Code Extension Host Bridge (`sabicode-exthost`) (Weeks 21–26)
**Goal:** Run real JS/TS VS Code extensions from the Extension Store.
- **Extension Host Sidecar (`exthost-runtime/`):**
  - Keep a minimal Node.js worker process (derived from `reference/vscode/src/vs/workbench/api/common/` + `node/extensionHostProcess.ts`) that exposes the `vscode` module to extensions and speaks binary/JSON RPC to Rust over a named pipe / Unix domain socket.
- **Incremental `MainThread*` RPC Implementation in Rust (`sabicode-exthost`):**
  - Implement the protocol actors in priority order (the top ~15 actors cover ~85–90% of real extensions):
    1. **Tier 1 (Core):** `MainThreadExtensionService`, `MainThreadCommands`, `MainThreadConfiguration`, `MainThreadMessageService`, `MainThreadStatusBar`, `MainThreadOutputService`, `MainThreadFileSystem`, `MainThreadWorkspace`.
    2. **Tier 2 (Documents & Editors):** `MainThreadDocuments`, `MainThreadTextEditors`, `MainThreadDiagnostics`, `MainThreadDecorations`, `MainThreadLanguageFeatures` (bridging extension providers into `sabicode-editor` alongside native LSP!).
    3. **Tier 3 (Views & Tools):** `MainThreadTreeViews`, `MainThreadQuickOpen`, `MainThreadTerminalService`, `MainThreadStorage`, `MainThreadSecretState`, `MainThreadSCM`.
    4. **Tier 4 (Webviews):** `MainThreadWebviews` backed by lazy `wry` OS webviews.
- **Done when:** Popular JS/TS extensions from OpenVSX / Marketplace (e.g., `rust-analyzer`, `prettier`, `eslint`, `error-lens`, `gitlens-lite`) install from the Extension Store, activate in the sidecar, and interact cleanly with SabiCode.

### Phase 7 — Debugging (DAP), Tasks, Polish & Native Packaging (Weeks 27–30)
**Goal:** Production-ready desktop IDE.
- **`sabicode-dap`:** Breakpoints gutter, launch.json parsing, Debug sidebar (Variables, Watch, Call Stack, Breakpoints), Debug toolbar (Continue, Step Over/Into/Out, Restart, Stop), Debug Console.
- **Tasks (`tasks.json`):** Build/test task runner integrated into `sabicode-terminal` with problem matchers.
- **Performance & Packaging:**
  - Benchmark cold startup, memory footprint, typing latency, and large-file scroll FPS against Electron VS Code.
  - Package native installers: Windows (`.msi` / `.exe`), macOS (`.dmg` universal), Linux (`.AppImage` / `.deb`).

---

## 5. Performance Targets (SabiCode vs. Electron VS Code)

| Metric | Electron VS Code (`main`) | SabiCode (Rust Target) |
|---|---:|---:|
| **Cold Startup to Interactive** | ~1,200–2,500 ms | **< 100 ms** |
| **Idle Memory (1 workspace open)** | ~450–900 MB | **< 80 MB** (no JS exthost) / **< 160 MB** (with JS exthost) |
| **Typing / Input-to-Photon Latency** | ~16–35 ms | **< 4 ms (120–240 fps)** |
| **Workspace Search (10k files)** | ~200–600 ms | **< 40 ms** (in-process ripgrep) |
| **Binary / Install Size** | ~350–450 MB | **< 40 MB** |

---

## 6. Key Technical Gotchas to Plan For Upfront

1. **UTF-8 vs. UTF-16 Offsets:** Rust strings & `ropey` are UTF-8, while LSP and VS Code's `vscode.Position` use UTF-16 code units. Build `utf8_to_utf16` / `utf16_to_utf8` line helpers into `sabicode-buffer` on Day 1.
2. **TextMate Regex Compatibility:** `.tmLanguage.json` files rely heavily on Oniguruma features (lookbehinds, backreferences, possessive quantifiers) that Rust's `regex` crate does not support. Use `syntect` with `regex-onig` (or `fancy-regex`) so all 77 built-in grammars work without rewriting them.
3. **JSONC Everywhere:** VS Code `settings.json`, `keybindings.json`, `launch.json`, `tasks.json`, and many themes contain `//` comments and trailing commas. Always parse them with `jsonc-parser`, never raw `serde_json`.
4. **Don't Boil the Extension Host Ocean:** `extHost.protocol.ts` has 70+ `MainThread*` shapes. Stub unsupported optional shapes gracefully and implement the Tier 1–3 shapes first so real extensions work early.
5. **Keep `sabicode-ui` Strictly Decoupled:** Never put buffer mutations, LSP state, or Git logic inside UI widget callbacks; dispatch typed `Command`s through `sabicode-core` so every feature is testable headlessly with `cargo test`.
