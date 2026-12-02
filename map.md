# SabiCode Codebase Map (`map.md`)

> **Purpose of this file:** This is the living master reference map of **SabiCode**—a native Rust + GPUI rewrite of Visual Studio Code (`1.148.0`). It is updated at the completion of every phase so that whenever you need to locate, modify, debug, or extend any subsystem, algorithm, UI widget, theme token, font, or keyboard shortcut, you can read this file and know immediately where it lives and which `reference/vscode/src/vs/...` file it rewrites.

---

## 1. Workspace & Repository Layout (Updated through Phase 4)

```text
SabiCode/
├── Cargo.toml                          # Rust workspace root (19 crates; default-members = ["crates/sabicode"])
├── .gitignore                          # Excludes /target/, *.rs.bk, *.sabicode-tmp
├── map.md                              # THIS FILE: Complete architectural & source code map of SabiCode
├── README.md                           # Public overview: principles, benchmarks, features, install, build, configuration
├── LICENSE                             # MIT (SabiCode contributors) + the Code - OSS MIT notice
├── .github/workflows/build.yml         # CI: Windows / Linux / macOS packages on every push; `v*` tags publish a release
├── scripts/
│   ├── bench.ps1                       # SabiCode vs. VS Code startup + memory benchmark
│   └── fetch-extensions.sh             # Sparse download of VS Code's `extensions/` (pinned commit) into reference/vscode
├── assets/                             # Runtime assets served by `SabiAssets` (next to the exe in packages)
│   ├── brand/                          # SabiCode logo SVGs (torii mark, lockup, wordmark, seal, app icons) — see §5
│   └── fonts/
│       ├── codicon.ttf                 # Official @vscode/codicons TrueType font (family: "codicon")
│       ├── seti.ttf                    # Official VS Code Seti File Icon TrueType font (family: "seti")
│       ├── IBMPlexSans-{Regular,Medium,SemiBold}.ttf   # Brand UI face (`UI_FONT`)
│       ├── IBMPlexMono-{Regular,Medium,SemiBold}.ttf   # Brand code face (`MONO_FONT`, 14px / 22px)
│       ├── ShipporiMincho-SemiBold.ttf # Brand display face (`DISPLAY_FONT`), subset: Latin + 錆簡素渋い円相
│       └── OFL-IBMPlex.txt, OFL-ShipporiMincho.txt     # SIL OFL licenses
├── extensions/
│   └── theme-sabicode/                 # Built-in themes "SabiCode Sumi" (dark, default) and "SabiCode Washi" (light)
├── resources/                          # Platform icons for packaging (see §5)
│   ├── win32/sabicode.ico              # Torii without background: embedded in sabicode.exe by build.rs
│   ├── win32/sabicode-installer.ico    # Icon with Sumi background: setup exe + Add/Remove Programs
│   ├── win32/sabicode.iss              # Inno Setup User Installer (port of VS Code's build/win32/code.iss)
│   ├── win32/inno-{big,small}-*.bmp    # Setup wizard images (torii on Sumi ink; app icon), 100/150/200 %
│   ├── win32/i18n/messages.{en,es}.isl # Setup custom messages (VS Code's build/win32/i18n)
│   ├── darwin/sabicode.icns            # macOS bundle icon
│   └── linux/sabicode.png, sabicode-app.png  # Desktop entry icons (no background / with background)
├── crates/
│   ├── sabicode/                       # Main binary crate (`cargo run` / `cargo run -- --check`)
│   │   ├── Cargo.toml
│   │   └── src/main.rs
│   ├── sabicode-core/                  # Core services: JSONC, Commands, ContextKeys, Config, Keybindings, FuzzyScorer
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── jsonc.rs                # Zero-dep JSON with Comments & trailing-comma stripper/parser
│   │       ├── command.rs              # CommandRegistry & CommandDescriptor
│   │       ├── context_key.rs          # ContextKeyService & recursive VS Code `when`-clause parser/evaluator
│   │       ├── config.rs               # Layered ConfigurationService (Default -> User -> Workspace)
│   │       ├── keybinding.rs           # KeybindingService with multi-chord support (e.g. Ctrl+K Ctrl+S)
│   │       └── fuzzy.rs                # Direct port of VS Code's `fuzzyScorer.ts` (`score_fuzzy`, `score_item_fuzzy`)
│   ├── sabicode-theme/                 # Color themes, Seti icon theme, Codicon codepoints, layout constants
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-buffer/                # Rope-backed TextBuffer, UTF-8 <-> UTF-16 Position, transactions, undo/redo
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-fs/                    # BOM/encoding detection, atomic file save, sorted tree & flattener
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-syntax/                # VS Code extension grammar scanner (70 languages), TextMate highlighting, folding
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-editor/                # EditorTab ViewModel: multi-cursor, Ctrl+D, auto-indent, comments, folding, find, gutter diff, completion/word helpers
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-search/                # Workspace file indexer, Quick Open fuzzy file search, regex search & replace
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-terminal/              # [Phase 3] Integrated Terminal Service, Shell profiles, ANSI VT100/SGR color parser
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-git/                   # [Phase 3] Native Git & Source Control Service, `GitStatusParser`, stage/unstage/commit, Quick Diff
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-lsp/                   # [Phase 4] LSP JSON-RPC 2.0 Framing, Symbol Indexing, Completions, Hover, Go-to-Definition, Diagnostics
│   │   ├── Cargo.toml
│   │   └── src/lib.rs
│   ├── sabicode-remote/                # Remote SSH, WSL, Docker / Dev Containers & Port Forwarding (`TunnelManager`)
│   │   ├── Cargo.toml
│   │   └── src/{lib,ssh,wsl,container,tunnel}.rs
│   └── sabicode-ui/                    # GPUI 1:1 VS Code Desktop Workbench UI
│       ├── Cargo.toml
│       └── src/lib.rs
├── docs/
│   ├── brand/png/                      # Brand PNGs 16–1024 px + lockups, for README / web
│   ├── images/screenshot-{sumi,washi}.png  # README screenshots (dark / light theme)
│   ├── rust-rewrite-map.md             # 7-phase Rust rewrite blueprint
│   └── strip-map.md                    # Reference VS Code stripping report (-71.1% files, -76.8% size, 2.69x faster)
└── reference/vscode/                   # Stripped VS Code 1.148.0 reference baseline (branch `sabicode-stripped`)
    ├── product.json                    # Configured with Dual Marketplace (`extensionsGallery` OpenVSX + `extensionsGalleryAlt` MS)
    ├── extensions/                     # 77 built-in language, grammar, theme (`theme-defaults`, `theme-seti`), and git extensions
    └── src/vs/                         # 3,506 TypeScript/CSS reference files (0 telemetry, 0 AI/chat bloat)
```

---

## 2. Crate-by-Crate & Module-by-Module Reference

### 2.1 `crates/sabicode` (Main Binary Crate)
- **File:** `crates/sabicode/src/main.rs`
- **VS Code Origin:** `reference/vscode/src/main.ts` & `src/vs/code/electron-main/app.ts`
- **Responsibilities:**
  1. Parses CLI arguments (`--check` / `--version` for headless verification, or optional `<workspace_path>`).
  2. Initializes `ConfigurationService::new()`, `SyntaxRegistry::new()` (`70` grammars linked), `VsCodeTheme::load_from_file` (`dark_modern.json`: `152` colors, `65` TextMate rules), and `SetiIconTheme::load_from_file` (`vs-seti-icon-theme.json`).
  3. Initializes `sabicode_search::index_workspace_files`, `sabicode_git::query_repository_state`, `sabicode_terminal::TerminalService`, `sabicode_lsp::LspIntelligenceEngine`, and launches the GPUI window via `sabicode_ui::run_workbench_app`.

---

### 2.2 `crates/sabicode-core` (Core Platform Services & Algorithms)
- **`src/jsonc.rs`** (`src/vs/base/common/json.ts`): `strip_jsonc`, `parse_jsonc`
- **`src/command.rs`** (`src/vs/platform/commands/common/commands.ts`): `CommandDescriptor`, `CommandRegistry`
- **`src/context_key.rs`** (`src/vs/platform/contextkey/common/contextkey.ts`): `ContextValue`, `ContextKeyService`, recursive `when`-clause evaluator
- **`src/config.rs`** (`src/vs/platform/configuration/common/configurationModels.ts`): `ConfigTarget`, `ConfigurationService` (`Workspace -> User -> Default`)
- **`src/keybinding.rs`** (`src/vs/platform/keybinding/common/abstractKeybindingService.ts`): `Keystroke`, `KeyChord`, `KeybindingRule`, `KeymatchResult`, `KeybindingService`. Bindings name physical keys like VS Code (`ctrl+shift+5`); on Windows GPUI reports Shift plus a digit as the shifted character without Shift, so `handle_keystroke` maps it back with `VkKeyScanW` (`physical_digit_key`) when Ctrl or Alt is held.
- **`src/fuzzy.rs`** (`src/vs/base/common/fuzzyScorer.ts`): `FuzzyMatchSpan`, `FuzzyScore`, `ItemFuzzyScore`, `score_fuzzy`, `score_item_fuzzy`, `positions_to_spans`

---

### 2.3 `crates/sabicode-theme` (Color Themes, File Icon Themes, Codicons & Layout Geometry)
- **Files:** `crates/sabicode-theme/src/lib.rs`, `crates/sabicode-theme/src/icon_theme.rs`, `crates/sabicode-theme/src/codicon_names.rs`
- **VS Code Origins:** `colorThemeData.ts`, `fileIconThemeData.ts`, `dark_modern.json`, `vs-seti-icon-theme.json`, `codiconsLibrary.ts`, `layout.ts`
- **Modules & Structs:**
  - `vscode_layout`: Exact pixel constants (`TITLE_BAR_HEIGHT_PX = 35.0`, `WINDOW_CONTROL_WIDTH_PX = 46.0`, `ACTIVITY_BAR_WIDTH_PX = 48.0`, `DEFAULT_SIDEBAR_WIDTH_PX = 260.0`, `EDITOR_TAB_HEIGHT_PX = 35.0`, `BREADCRUMBS_HEIGHT_PX = 22.0`, `DEFAULT_PANEL_HEIGHT_PX = 185.0`, `STATUS_BAR_HEIGHT_PX = 22.0`, `LINE_NUMBER_GUTTER_WIDTH_PX = 64.0`, `MINIMAP_WIDTH_PX = 96.0`, `QUICK_INPUT_WIDTH_PX = 600.0`, `QUICK_INPUT_TOP_PX = 35.0`).
  - `codicons`: Official Codicon codepoints from `codiconsLibrary.ts`, including symbol icons (`SYMBOL_FUNCTION` `\u{ea8c}`, `SYMBOL_STRUCT` `\u{ea91}`, `SYMBOL_ENUM` `\u{ea95}`, `SYMBOL_INTERFACE` `\u{eb61}`, `SYMBOL_FIELD` `\u{eb5f}`, `SYMBOL_VARIABLE` `\u{ea88}`, `SYMBOL_CONSTANT` `\u{eb5d}`, `SYMBOL_MODULE` `\u{ea8b}`, `SYMBOL_KEYWORD` `\u{eb62}`, `SYMBOL_SNIPPET` `\u{eb66}`, `INFO` `\u{ea74}`, `LIGHTBULB` `\u{ea61}`, `GIT_MERGE` `\u{eafe}`, `PREVIEW` `\u{eb2f}`).
  - `icon_theme`: Generalized VS Code `FileIconTheme` loader (`IconThemeContribution`, `ResolvedFileIcon::{Glyph, Image}`, `list_icon_themes_in`, `find_icon_theme_in`, `font_bytes_to_register`, `icon_for_file`, `icon_for_folder`) supporting both font-glyph themes (`vs-seti`, custom `.ttf`/`.otf` packs) and SVG/PNG packs (`vscode-modern-icons`, Material Icon Theme, Catppuccin Icons, etc.), light overrides, multi-segment extensions (`d.ts`), and `"None"` mode.
  - `Rgba`, `VsCodeTheme`, `SetiIconTheme`, `FileIconGlyph`.

---

### 2.4 `crates/sabicode-buffer` (Rope Text Buffer & Transactions)
- **File:** `crates/sabicode-buffer/src/lib.rs`
- **VS Code Origin:** `src/vs/editor/common/model/pieceTreeTextBuffer/`
- **Public API:** `LineEnding`, `Position`, `TextEdit`, `TextBuffer` (`from_text`, `position_to_char`, `char_to_position`, `apply_edits`, `undo`, `redo`).

---

### 2.5 `crates/sabicode-fs` (Filesystem, Encoding Detection, Media Probing & Explorer Tree)
- **Files:** `crates/sabicode-fs/src/lib.rs`, `crates/sabicode-fs/src/media.rs`
- **VS Code Origin:** `diskFileSystemProvider.ts`, `explorerViewer.ts`, `mediaPreview/mediaCodecs.ts`
- **Public API:** `TextEncoding`, `DecodedFile`, `read_text_file`, `write_text_file_atomic`, `FileEntry`, `list_directory_sorted`, `TreeRow`, `build_visible_tree_rows`, `LARGE_FILE_BYTES`, `FileOpenKind`, `ImageMeta`, `MediaMeta`, `probe_file`, `read_image_meta`, `read_media_meta`, `is_binary_bytes`, `format_byte_size`, `ffmpeg_available`, `transcode_for_playback`.

---

### 2.6 `crates/sabicode-syntax` (Grammar Discovery, TextMate Highlighting & Folding)
- **File:** `crates/sabicode-syntax/src/lib.rs`
- **VS Code Origin:** `TMGrammarFactory.ts` & `indentRangeProvider.ts`
- **Public API:** `LanguageInfo`, `SyntaxRegistry`, `HighlightSpan`, `highlight_line`, `FoldRegion`, `compute_fold_regions`.

---

### 2.7 `crates/sabicode-editor` (Headless Editor ViewModel, Multi-Cursor, Quick Diff, Merge Conflicts & Special Tabs)
- **Files:** `crates/sabicode-editor/src/{lib,commands,diff,brackets,minimap,merge,special}.rs`
- **VS Code Origin:** `viewModelImpl.ts`, `multicursor.ts`, `dirtydiffDecorator.ts`, `suggestController.ts`, `bracketPairsTree/`, `merge-conflict/`, `mergeEditor/`
- **Key `EditorTab` Methods:**
  - Editing & navigation: `open_file_smart` (routes images, audio/video, binary guard, >20 MB large file mode, and plain text), `insert_text`, `backspace`, `insert_newline_auto_indent`, `move_{left,right,up,down}`, `reveal_line_column`, `add_cursor_next_occurrence` (`Ctrl+D`), `toggle_line_comment` (`Ctrl+/`), `toggle_fold_at_line`, `find_next`; `commands.rs`: copy / move lines, duplicate selection, block comment, cursors above / below / at line ends, previous and all occurrences, find previous, replace one / all, go to bracket, next / previous change.
  - Special tabs & merge conflicts: `SpecialTab` (`Image`, `ImageDiff`, `Media`, `Binary`, `MarkdownPreview`, `MergeEditor`), `parse_merge_conflicts` (standard + diff3 `|||||||`), `conflict_line_kind`, `resolve_conflict_edit`, `apply_merge_choices`, `split_conflict_sides`.
  - Phase 3 Quick Diff: `git_head_text: Option<String>` -> `VisibleLine.gutter_diff: Option<GutterDiffKind>`.
  - Phase 4 LSP Helpers: `word_at_primary_cursor(&self)`, `prefix_at_primary_cursor(&self)`, `accept_completion(&mut self, insert_text: &str)`.

---

### 2.8 `crates/sabicode-search` (Workspace File Indexer, Quick Open & Multi-File Search/Replace)
- **File:** `crates/sabicode-search/src/lib.rs`
- **VS Code Origins:** `src/vs/workbench/services/search/common/{search.ts,replace.ts}`
- **Public API:** `PatternInfo`, `TextSearchQuery`, `LineSearchMatch`, `FileSearchMatch`, `WorkspaceSearchResult`, `WorkspaceFileEntry`, `QuickOpenFileMatch`, `index_workspace_files`, `quick_open_files`, `search_workspace`, `replace_in_file`, `replace_all_in_workspace`.

---

### 2.9 `crates/sabicode-terminal` (Integrated Terminal Service & ANSI VT100/SGR Parser — Phase 3)
- **File:** `crates/sabicode-terminal/src/lib.rs`
- **VS Code Origins:** `src/vs/platform/terminal/common/terminal.ts` & `terminalColorRegistry.ts`
- **Public API:** `VSCODE_DARK_ANSI_PALETTE`, `ShellProfile`, `TerminalSpan`, `TerminalLine`, `parse_ansi_line`, `TerminalSession`, `TerminalService`.

---

### 2.10 `crates/sabicode-git` (Native Git & Source Control Service — Phase 3)
- **File:** `crates/sabicode-git/src/lib.rs`
- **VS Code Origins:** `extensions/git/src/{git.ts,repository.ts,quickDiffProvider.ts}` & `dirtydiffDecorator.ts`
- **Public API:** `GitFileStatus`, `RawGitStatusEntry`, `parse_git_status_z`, `GitResourceItem`, `GitRepositoryState`, `GutterDiffKind`, `query_repository_state`, `git_stage_file`, `git_stage_all`, `git_unstage_file`, `git_unstage_all`, `git_discard_file`, `git_commit`, `git_show_head_file`, `compute_gutter_diff_markers`.

---

### 2.11 `crates/sabicode-lsp` (Native LSP Framing & Code Intelligence Engine — Phase 4)
- **File:** `crates/sabicode-lsp/src/lib.rs`
- **VS Code Origins:**
  - `reference/vscode/src/vs/editor/common/languages.ts` (`CompletionItemKind`, `CompletionItemKinds.toIcon`, `SymbolKind`)
  - `reference/vscode/src/vs/editor/contrib/symbolIcons/browser/symbolIcons.ts` (`SYMBOL_ICON_*_FOREGROUND` Dark Modern colors: `#B180D7` fn/method, `#EE9D28` struct/enum, `#75BEFF` trait/field/variable, `#CCCCCC` const/mod/keyword)
  - `reference/vscode/src/vs/platform/markers/common/markers.ts` (`MarkerSeverity`, `IMarkerData`)
- **Public API:**
  - **JSON-RPC 2.0 LSP Framing:** `encode_lsp_message`, `decode_lsp_messages`, `build_lsp_initialize_request` (`Content-Length: <N>\r\n\r\n<JSON>`).
  - **Symbols, Completions, Hover & Diagnostics Types:** `SymbolKind`, `DiagnosticSeverity`, `DiagnosticMarker`, `WorkspaceSymbol`, `CompletionItem`, `HoverInfo`.
  - **Intelligence Engine (`LspIntelligenceEngine`):**
    - `extract_document_symbols(file_path, relative_path, text)` (parses `fn`, `struct`, `enum`, `trait`, `const`, `mod`, `function`, `class`, `interface` + leading `///` / `//!` doc comments).
    - `compute_completions(prefix, current_file_text, limit)` (fuzzy-ranked workspace symbols + local identifiers + language keywords).
    - `find_definition(symbol_name)` (`F12` Go-to-Definition).
    - `compute_hover(symbol_name)` (`Alt+H` Hover Documentation card).
    - `analyze_file_diagnostics(file_path, relative_path, text)` & `error_and_warning_counts()`.

---

### 2.12 `crates/sabicode-ui` (1:1 GPUI VS Code Desktop Workbench UI)
- **File:** `crates/sabicode-ui/src/lib.rs`
- **Central Struct:** `pub struct SabiWorkbench`
- **Entry Point:** `pub fn run_workbench_app(workspace_root, theme, seti_icons, syntax_registry)`

#### Complete Map of UI Regions in `crates/sabicode-ui/src/lib.rs`:

| Workbench Region | Method in `crates/sabicode-ui/src/lib.rs` | VS Code CSS & TS Origin in `reference/vscode/src/vs/` | Key Dimensions, Colors & Behavior |
| :--- | :--- | :--- | :--- |
| **1. Custom 35px Titlebar** | `Render::render` section 1 | `titlebarpart.css`, `menubarControl.css`, `commandCenterControl.ts` | `35px` height, `#181818` bg. Left: torii mark + menu bar (§9, `menubar.rs`). Center: Go Back / Go Forward arrows (`nav_history.rs`) + `420x22px` Command Center pill. Right: layout toggles + `3 x 46px` Windows caption controls. The empty space between the three groups drags the window (`render_title_drag_area`); under 900 px wide the Command Center pill hides. |
| **2a. 48px Activity Bar + SCM Badge** | `Render::render` section 2a | `activitybarpart.css`, `activityaction.css` | `48px` width, `24px` `"codicon"` icons, `2px solid #0078D4` active left border, live `#0078D4` changes count badge on Source Control icon. |
| **2b. 260px Sidebar — Explorer + Interactive `OUTLINE` (Phase 4)** | `Render::render` section 2b + `explorer_view.rs` (tree, New File / New Folder / Rename input, delete to the system trash via `sabicode_fs::move_to_trash`, keyboard in the tree, context menu) | `explorerviewlet.css`, `outlinePane.ts` | File tree (`22px` rows, Seti file icons) + interactive collapsible **`OUTLINE`** pane at the bottom displaying live document symbols (`fn`, `struct`, `enum`, `trait`, `const`) with authentic Dark Modern symbol icon colors; clicking any symbol jumps to its line. |
| **2b. 260px Sidebar — Search & Replace Viewlet** | `SabiWorkbench::render_search_viewlet` | `searchview.css`, `searchView.ts` | `18px` toggle-replace button, `26px` Search input with `Aa`/`ab`/`.*` toggles, Replace input + Replace All button, expandable `FileSearchMatch` & clickable `LineSearchMatch` rows. |
| **2b. 260px Sidebar — Source Control Viewlet** | `SabiWorkbench::render_scm_viewlet` | `scm.css`, `extensions/git/src/repository.ts` | `28px` Commit Message box, `#0078D4` Commit button, **STAGED CHANGES** & **CHANGES** groups with Stage (`+`), Unstage (`-`), Discard (`\u{eae2}`), and colored status letters (`M`/`U`/`A`/`D`). |
| **2b. 260px Sidebar — Extensions Viewlet** | `Render::render` section 2b | `extensionsViewlet.css` | Marketplace search box, dual OpenVSX + Microsoft Marketplace status, 77 built-in extensions summary. |
| **2c. Editor Group(s), Gutter Quick Diff, Suggest Widget & Hover Card (Phase 4)** | `SabiWorkbench::render_editor_group` | `editorgroupview.css`, `findWidget.css`, `suggest.css`, `hover.css`, `dirtydiffDecorator.ts` | Side-by-side Split Editor Groups, word wrap and text sizes from the settings and the zoom (§10), horizontal scrolling (`EditorTab::scroll_left`, the caret revealed when it moves, Shift+wheel / sideways swipe, a 10 px scrollbar under the text), `35px` Tabs, `22px` Breadcrumbs, `Ctrl+F` Find Widget, `64px` Gutter with fold chevrons + `3px` Quick Diff bars, `96px` Minimap (`minimap_view.rs` + `sabicode-editor/src/minimap.rs`: VS Code's blocks mode, token colors blended halfway into the background, 3 device px per line, change markers in the 8 px gutter, slider on mouse over, click centers the line, drag moves the slider; cached until the text, theme, layout or tokenizer progress change), Empty Editor Watermark (one-ink torii `brand/sabicode-mark-mono.svg` + motto in Shippori Mincho), **Floating `430px` Suggest/Autocomplete Widget (`Ctrl+Space`)**, and **Floating `460px` Hover Documentation Card (`Alt+H`)** with clickable `"Go to Definition (F12)"`. |
| **Bottom 185px Panel — Interactive Terminal & `PROBLEMS` Panel (Phase 4)** | `render_terminal_panel` + `render_problems_panel` | `panelpart.css`, `terminal.css`, `markers.css` | `35px` panel header (`PROBLEMS`, `OUTPUT`, `DEBUG CONSOLE`, `TERMINAL`, `PORTS`). `TERMINAL` renders ANSI-colored scrollback, live shell prompt, a mouse selection (drag, double click: word with `terminal.integrated.wordSeparators`, triple click: line; Ctrl+C copies while text is selected, Ctrl+Shift+C, on Windows a right click copies or pastes; new output, input, scrolling and resizing clear it), and, with more than one terminal, the tab list (`terminalTabsList.ts`): the process name as title (`process_title`: on Windows the console title's file name without extension, `powershell`), and a kill action on the selected or hovered row. `PROBLEMS` renders `DiagnosticMarker` rows with severity Codicons (`\u{ea87}`, `\u{ea6c}`, `\u{ea74}`, colored by `editorError/Warning/Info.foreground`) that jump to file/line on click. |
| **3. 22px Status Bar** | `Render::render` section 3 | `statusbarpart.css` | Left: `34px` `#0078D4` Remote indicator, live Git branch (`main*`), Sync, live **Error & Warning counters** from `sabicode-lsp` (click opens `PROBLEMS`), status notifications. Right: `Ln/Col`, `Spaces: 4`, encoding, EOL, language, Bell. |
| **4. Floating 600px Quick Input Modal (`Ctrl+P` / `>` / `@` / `:` / `#`)** | `SabiWorkbench::render_quick_input_modal` | `quickInput.css`, `quickInputController.ts` | Supports **File Quick Open (`Ctrl+P`)**, **Command Palette (`>` / `Ctrl+Shift+P` / `F1`)**, and **Go to Symbol in Editor (`@` / `Ctrl+Shift+O`)** with colored symbol Codicons, **Go to Line/Column (`:` / `Ctrl+G`)** and **Go to Symbol in Workspace (`#` / `Ctrl+T`)** (`menu_commands.rs`). |

---

## 3. Keyboard Shortcuts & Command Routing Map

| Shortcut | VS Code Command ID | Handler Method in `SabiWorkbench` / `EditorTab` | Action |
| :--- | :--- | :--- | :--- |
| `Ctrl+P` | `workbench.action.quickOpen` | `SabiWorkbench::open_quick_input(false)` | Opens Quick Input in File Quick Open mode. |
| `Ctrl+Shift+P` / `F1` | `workbench.action.showCommands` | `SabiWorkbench::open_quick_input(true)` | Opens Quick Input in Command Palette (`>`) mode. |
| `Ctrl+Shift+O` | `workbench.action.gotoSymbol` | `execute_palette_command("workbench.action.gotoSymbol")` | Opens Quick Input in Document Symbol (`@`) mode. |
| `F12` | `editor.action.revealDefinition` | `SabiWorkbench::trigger_go_to_definition()` | Jumps to the workspace definition of the symbol under the primary cursor. |
| `Ctrl+Space` | `editor.action.triggerSuggest` | `SabiWorkbench::trigger_suggest()` | Opens the floating 430px Suggest / Autocomplete widget (`Up`/`Down` navigate, `Tab`/`Enter` accept). |
| `Alt+H` | `editor.action.showHover` | `SabiWorkbench::trigger_hover()` | Toggles the floating 460px Hover Documentation card for the symbol under the primary cursor. |
| `Ctrl+Shift+M` | `workbench.actions.view.problems` | `active_panel_tab = PanelTab::Problems` | Opens and focuses the bottom **PROBLEMS** panel. |
| `Ctrl+Shift+F` / `Ctrl+Shift+H` | `workbench.action.{find,replace}InFiles` | `active_activity = ActivityView::Search` | Opens Search / Replace sidebar viewlet. |
| `Ctrl+Shift+G` / `Ctrl+Enter` | `workbench.view.scm` / `git.commit` | `active_activity = ActivityView::SourceControl` / `commit_staged_git_changes()` | Opens Source Control viewlet or commits staged changes. |
| `Ctrl+Shift+\`` | `workbench.action.terminal.new` | `TerminalService::create_terminal` | Spawns a new Integrated Terminal tab. |
| `Ctrl+\` | `workbench.action.splitEditor` | `SabiWorkbench::split_editor_right()` | Splits the active tab into a side-by-side right Editor Group. |
| `Ctrl+B` / `Ctrl+J` / `Ctrl+\`` | `toggleSidebarVisibility` / `togglePanel` | `sidebar_visible` / `panel_visible` | Toggles Primary Sidebar or Bottom Panel. |
| `Ctrl+F` / `Ctrl+S` / `Ctrl+Z` / `Ctrl+Y` / `Ctrl+D` / `Ctrl+/` | Editor commands | `EditorTab::*` | Find, Save (+ Git refresh), Undo, Redo, Multi-Cursor Next Occurrence, Toggle Line Comment. |
| `Escape` | Close overlays | `SabiWorkbench::handle_keystroke` | Dismisses Suggest Widget, Hover Card, Quick Input, or Find Widget in priority order. |

---

## 4. Reference VS Code Baseline Map (`reference/vscode`)

| Subsystem | Reference Path in `reference/vscode/` | SabiCode Target Crate | Status |
| :--- | :--- | :--- | :--- |
| **DI, Commands, ContextKeys, Config, Keybindings, FuzzyScorer** | `src/vs/platform/...`, `src/vs/base/common/fuzzyScorer.ts` | `crates/sabicode-core` | **Completed (Phase 0 & 2)** |
| **Color Themes, Seti File Icons, Codicons & Layout Geometry** | `extensions/theme-defaults`, `extensions/theme-seti`, `codiconsLibrary.ts`, `layout.ts` | `crates/sabicode-theme` | **Completed (Phase 0 & 1)** |
| **TextBuffer, Filesystem, TextMate Grammars & Code Editor** | `src/vs/editor/...`, `src/vs/platform/files/` | `crates/sabicode-{buffer,fs,syntax,editor}` | **Completed (Phase 1 & 2)** |
| **Workspace Search, Replace & Quick Open** | `src/vs/workbench/services/search/`, `src/vs/platform/quickinput/` | `crates/sabicode-search` + `crates/sabicode-ui` | **Completed (Phase 2)** |
| **Integrated Terminal & Native Git / Source Control** | `src/vs/platform/terminal/`, `extensions/git/src/`, `src/vs/workbench/contrib/scm/` | `crates/sabicode-{terminal,git}` + `crates/sabicode-ui` | **Completed (Phase 3)** |
| **Native LSP & Code Intelligence (Suggest, Hover, F12, Outline, Problems)** | `src/vs/editor/common/languages.ts`, `src/vs/editor/contrib/{suggest,hover,symbolIcons}/`, `src/vs/platform/markers/` | `crates/sabicode-lsp` + `crates/sabicode-editor` + `crates/sabicode-ui` | **Completed (Phase 4)** |
| **Dual Extension Store (OpenVSX + MS Marketplace)** | `src/vs/platform/extensionManagement/common/{extensionGalleryService.ts,extensionGalleryManifestService.ts}`, `product.json` | `crates/sabicode-marketplace` + `crates/sabicode-ui/src/extensions_view.rs` | **Done (Phase 5)**: gallery search, VSIX install/update/uninstall/disable, details editor + README, native color themes, file icon themes (`sabicode-theme/src/icon_theme.rs`, `workbench.action.selectIconTheme`), grammars, snippets, keybindings, setting defaults. |
| **Media Preview, Markdown Preview, Merge Conflicts & OS Drag/Drop** | `src/vs/workbench/contrib/{mediaPreview,mergeEditor}/`, `extensions/{markdown-language-features,merge-conflict}/` | `crates/sabicode-fs/src/media.rs`, `crates/sabicode-webview/src/lib.rs`, `crates/sabicode-editor/src/{special,merge}.rs`, `crates/sabicode-ui/src/{media_view,markdown_preview,merge_view,explorer_view}.rs` | **Done**: native GPUI Image Viewer (22 formats, zoom/pan/checkerboard/Copy Image/Git Image Diff), WebView Video/Audio Player with HTTP `206 Partial Content` Range streaming + optional `ffmpeg` fallback, Binary Guard & >20 MB Large File Mode, native GPUI Markdown Preview (`Ctrl+Shift+V` / `Ctrl+K V`), Git Merge Conflict inline highlights/CodeLens + 3-Way Merge Editor (Complete Merge refuses while conflicts are unresolved, then closes and returns to the file), and OS `ExternalPaths` drag-and-drop onto Explorer and Editor (symlinked subfolders are not followed). Image, media, binary, preview and merge editor tabs are read-only: typing, paste and undo do not reach their buffer, and a change on disk does not load an image or video into it as text. `.ts` stays TypeScript (only `.m2ts` is video). |
| **VS Code Extension Host Sidecar (`vscode.*` API)** | `src/vs/workbench/api/{common,node}/`, `src/vs/workbench/services/extensions/` | `crates/sabicode-exthost` + `exthost-runtime/` + `crates/sabicode-ui/src/exthost_view.rs` | **Mostly done (Phase 6)**: Node sidecar (thin JS shim: RPC, `require`/ESM `import 'vscode'` hooks, API objects); activation planning, document-selector matching and provider selection in Rust (`ActivationPlan`, `ProviderRegistry`); commands, messages, status bar, output, configuration, workspace, documents/editors, quick pick / input box, diagnostics, completion / hover / definition / formatting providers, tree views + contributed view containers, extension terminals, SCM providers. Verified with Tyriar.sort-lines and esbenp.prettier-vscode 12 (ESM). Webviews (panels as editor tabs, `type: webview` views in the sidebar) render in native child webviews (`crates/sabicode-webview`, wry/WebView2) with `acquireVsCodeApi`, messaging, `asWebviewUri` resources limited to `localResourceRoots`, theme CSS variables. Language features shared by LSP servers and extension providers (`sabicode-lsp/src/features.rs`, `sabicode-ui/src/lang_features.rs`): signature help, code actions + lightbulb (`Ctrl+.`), references / type definition / implementation / declaration, document highlights, document symbols (Outline, `@`), inlay hints, code lens (incl. rust-analyzer Run), rename via extensions. Also semantic tokens (theme `semanticTokenColors` + `tokenClassificationRegistry` scope probes, in `sabicode-theme`), provider folding ranges, smart select (`Shift+Alt+→/←`), linked editing, inline completions (ghost text, `Tab`), call / type hierarchy (References view, `Shift+Alt+H`), custom editors (text-based and custom documents, `Reopen Editor With...`), webview panel restore (`WebviewPanelSerializer`) — `sabicode-ui/src/{lang_extra,hierarchy_view,webview_view}.rs`. Pending: semantic token deltas / range requests, custom document undo/revert/backup, notebooks. |
| **Debug Adapter Protocol (DAP) & Task Runner** | `src/vs/workbench/contrib/{debug,tasks}/` | `crates/sabicode-dap`, `crates/sabicode-tasks`, `crates/sabicode-ui/src/{debug_view,tasks_view}.rs`, `crates/sabicode-core/src/variables.rs` | **Done (Phase 7)**: DAP client (launch.json + `${…}` variables, contributed debuggers, debugpy / lldb-dap defaults), breakpoint gutter (persisted per workspace), Run and Debug view (variables, watch, call stack, breakpoints), debug toolbar, Debug Console, `runInTerminal`, F5/F9/F10/F11 keys. Tasks: `tasks.json` 2.0.0 + detected npm/cargo tasks, Run Task / Run Build Task pickers, ported problem matchers (`$tsc`, `$rustc`, `$eslint-*`, …, plus contributed ones) feeding Problems. Verified with debugpy and `cargo check`. |
| **Startup performance & packaging** | `src/vs/workbench/contrib/performance/`, `build/gulpfile.vscode*.js` | `crates/sabicode-ui/src/perf.rs`, `xtask/`, `scripts/bench.ps1` | **Done (Phase 7)**: `Developer: Startup Performance`, `SABICODE_BENCH=1`; `cargo run -p xtask -- bench` / `scripts/bench.ps1` (vs. VS Code, clean profiles, same workspace); `cargo run -p xtask -- dist` → portable folder + zip (≈9 MB) and the platform installer (Windows User Installer with Inno Setup 6, macOS `.dmg`, Linux `.deb`). Measured 2026-11-21: SabiCode first frame ≈350 ms, window ≈545 ms, 197 MB private across 4 processes vs. VS Code window ≈435 ms, ≈1.6 GB private across 11 processes. Re-measured 2026-11-22 on AC power after the startup pass (7 runs, medians, as published in the README; both apps launched through the shell like a shortcut): SabiCode window 221 ms, 204 MB private / 202 MB working set, 3 processes vs. VS Code 1.147.0 460 ms, 1,603 MB private / 2,190 MB working set, 11 processes. `SABICODE_BENCH=1` reports `loader_ms` (process creation → `main`), the startup phases (`perf::phase`: settings, grammars, theme, icons on the worker thread; app, fonts, startup_data, window_shown, workbench_init, ext_* inside `reload_extension_contributions`, contributions) and `first_render_ms`; `SABICODE_PERF_TRACE=1` prints renders / pump ticks every 5 s. Pending: `.dmg` / `.AppImage`, typing-latency and scroll benchmarks. |
| **Flexible Editor Grid, Multi-Root Workspaces, Terminal Splits, Timeline/Local History, Emmet, Secondary Sidebar & Zen Mode** | `base/browser/ui/grid/grid.ts`, `editorDropTarget.ts`, `platform/workspaces/`, `terminalGroup.ts`, `workingCopyHistoryService.ts`, `timelinePane.ts`, `extensions/emmet`, `auxiliaryBarPart.ts`, `layout.ts` | `crates/sabicode-core/src/{history,workspace}.rs`, `crates/sabicode-editor/src/emmet.rs`, `crates/sabicode-terminal/src/lib.rs`, `crates/sabicode-ui/src/{editor_grid,workspace_roots,timeline_view,layout_aux}.rs` | **Done**: recursive N-group horizontal/vertical editor grid with branch sashes & edge-drop split previews, `.code-workspace` multi-root workspaces across Explorer/Search/Git/LSP/Settings, side-by-side split terminal panes (`Ctrl+Shift+5`, `Alt+Left/Right`), merged Local History + Git Timeline view with diff & safe restore, HTML/CSS/JSX Emmet abbreviation expansion + Wrap/Balance/Remove Tag, right-hand Secondary Sidebar (`Ctrl+Alt+B`) and Zen Mode (`Ctrl+K Z`). |
| **Remotes (SSH, WSL, Containers) & Port Forwarding (`PORTS`)** | `workbench/contrib/remote/browser/{remoteIndicator,tunnelView}.ts`, `workbench/services/remote/common/tunnelModel.ts`, `platform/tunnel/` | `crates/sabicode-remote/src/{lib,ssh,wsl,container,tunnel}.rs`, `crates/sabicode-ui/src/remote_view.rs` | **Done**: clickable bottom-left Status Bar Remote indicator, OpenSSH (`~/.ssh/config` + `user@host[:/path]` + mirror/write-back + `ssh -N -L`), WSL (`wsl.exe -l -v` UTF-16LE + native UNC workspace + terminal), Docker / Dev Containers (`docker ps` attach, `.devcontainer/devcontainer.json` `forwardPorts`, `docker exec -it`), and the interactive **PORTS** panel with automatic terminal dev-server detection (`remote.autoForwardPorts`), listening port scan, pure-Rust TCP relay, Open in Browser, Copy, Private/Public toggle, and Stop. |

---

## 5. Brand (SabiCode identity)

Principles: **Kanso** (remove until only the essential is left: no decorative badges or meaningless color), **Shibui** (muted mineral pigments, 1 px borders instead of shadows, no gradients or celebration animations), **Sabi** (reliability is the aesthetic), **Ensō** (open source, completed by the community). Motto: "Forged in Rust" (formerly "An editor that ages well.") Name: **SabiCode** in prose, `sabicode` in the logotype; never "Sabi Code", "SABICODE", "Sabicode", "SC". Voice: calm, direct, precise; short sentences, verbs first ("Open Folder"), sentence case; no exclamations, emojis, superlatives or "blazingly fast".

Palette (every tone is a Japanese oxidation pigment; text meets 4.5:1 on all surfaces):

| Token | Washi (light) | Sumi (dark) | Use |
| --- | --- | --- | --- |
| `surface` / `surface-raised` / `surface-sunken` | `#F4EFE6` / `#FBF8F2` / `#EAE3D7` | `#1B1815` / `#24201B` / `#14120F` | Editor & panels / menus, palette, tooltips / activity bar, terminal |
| `line` | `#D6CCBC` | `#3A332B` | 1 px borders |
| `ink` / `ink-muted` | `#221D19` / `#6B6157` | `#EDE6DA` / `#A39889` | Text / secondary text, comments, line numbers |
| `sabi` / `sabi-soft` / `on-sabi` | `#A8431F` / `#F0DCCD` / `#FFF8F0` | `#E07445` / `#3E2519` / `#1B1815` | The only brand color: cursor, focus, primary action / selection, active item / text on sabi |
| `rokusho` / `-soft` | `#2D6E61` / `#D7E8E1` | `#72B8A6` / `#1D3430` | Success, strings, Git added |
| `odo` / `-soft` | `#7E5C10` / `#F1E4C6` | `#D9A848` / `#3A2F17` | Warnings, numbers, constants |
| `konjo` | `#2F4C7C` | `#8FA8D6` | Functions, links (never the brand) |
| `bengara` / `-soft` | `#8E2A1F` / `#F3D9D3` | `#F08C7C` / `#3F1D18` | Errors, deletions (always with icon or text) |
| `ebicha` | `#7A3A55` | `#D492AE` | Types, lifetimes |
| `logo-top` / `-face` / `-shade` / `-beam` | `#D2582D` / `#A8431F` / `#7A2A18` / `#BE4A26` | `#E8794A` / `#C2462E` / `#8E2A1F` / `#D4572F` | Torii logo and app icon only |

Type: `display` Shippori Mincho (headlines, 56/60 and 32/40, weight 600), `sans` IBM Plex Sans (UI: 20/28 heading, 14/22 body, 13/18 ui, 12/16 caption), `mono` IBM Plex Mono (code 14/22, 12/18). Spacing on a 4 px grid (4, 8, 12, 16, 24, 32). Radii 2 / 4 / 8 px; app icon corner 22.3 % (114 px on 512), torii at 84 % width. Logo: keep one pillar width of clear space, minimum 16 px (mark) / 80 px wide (lockup); `-dark` variants on dark surfaces; never rotate, recolor, add gradients or shadows. Windows/Linux taskbar uses the torii without background; dock, installer and stores use the icon with the Sumi background. The 錆 seal (bengara hanko) is secondary: docs, splash, merchandise — never the app icon. UI icons: Codicons in `ink-muted`, `ink` on hover, `sabi` when active.

Where it lives:

| What | Where | Used by |
| --- | --- | --- |
| Color themes | `extensions/theme-sabicode/themes/sabicode-{sumi,washi}.json` | Built-in extension, discovered via `sabicode_theme::builtin_extension_roots()` (repo `extensions/` + VS Code built-ins; merged into `<exe>/extensions` by `xtask dist`). Default `workbench.colorTheme` = `sabicode_theme::DEFAULT_COLOR_THEME` ("SabiCode Sumi"); `VsCodeTheme::sabicode_sumi()` compiles Sumi in as the fallback. |
| Token → VS Code key mapping | Sumi/Washi JSON | `surface` = editor/sidebar/panel; `surface-sunken` = activity/title/status bars, tab strip, terminal; `surface-raised` = widgets, menus, quick input, current line; `line` = every border; `sabi` = cursor, focus, active borders, primary buttons only; `sabi-soft` = selections; `rokusho` = strings, Git added; `odo` = numbers/constants, warnings, Git modified; `konjo` = functions, links, info; `bengara` = errors, Git deleted; `ebicha` = types/lifetimes; `ink-muted` = comments, punctuation, line numbers. Keywords (not specified by the manual) = `ink` bold. |
| Workbench colors | `crates/sabicode-ui/src/palette.rs` | `tc(0xRRGGBB)` / `tca(0xRRGGBBAA)` resolve a Dark Modern literal through its theme key (`KEYS` table; `sabicode.*` keys are SabiCode additions), `tk(key, fallback)` names a key, `terminal_color` maps the terminal ANSI palette to `terminal.ansi*`. `set_theme` runs on every theme change. New UI code: use `tk`/`self.c` with a theme key, never a bare `rgb(0x..)`. |
| Fonts | `assets/fonts/` → `BRAND_FONTS` in `sabicode-ui/src/lib.rs` | `UI_FONT` (IBM Plex Sans), `MONO_FONT` (IBM Plex Mono; `EDITOR_CHAR_WIDTH_PX` 8.4, `EDITOR_LINE_HEIGHT_PX` 22, rows per viewport computed each frame), `DISPLAY_FONT` (Shippori Mincho). |
| Logo SVGs | `assets/brand/` | Title bar torii (`brand_asset("sabicode-mark")`, `-dark` variant on dark themes), empty-editor letterpress (`sabicode-mark-mono.svg` tinted `sabicode.letterpress`) + motto "Forged in Rust" |
| App icon | `resources/win32/sabicode.ico` | `crates/sabicode/build.rs` writes a `.res` (RT_ICON/RT_GROUP_ICON id 1 + VERSIONINFO "SabiCode") in pure Rust and links it; GPUI loads icon id 1 for the window. |
| Installer / packages | `resources/{win32/sabicode-installer.ico,darwin,linux}` | `xtask dist` (setup icon `SetupIconFile`, `UninstallDisplayIcon`, shortcuts use the exe icon; icns/png staged on macOS/Linux). |
| Radii | `rounded(px(..))` across `sabicode-ui` | 2 px inputs/tabs/badges/list items, 4 px buttons/menus/widgets, 8 px quick input. |
| README images | `docs/brand/png/`, `assets/brand/` | Lockups `sabicode-lockup.png` (light bg) / `sabicode-lockup-dark.png` (dark bg), icons `sabicode-icon-{16..1024}.png`, `sabicode-icon-light-1024.png`, `sabicode-torii-sin-fondo-{16..1024}.png`; SVGs in `assets/brand/`. GitHub's social preview (Settings > Social preview, 1280×640): `docs/images/social-preview.png`, generated from the dark lockup, the motto and `screenshot-sumi.png`. |

Pending: a brand-voice pass over every user-facing string, the 錆 seal on a splash/about screen, IBM Plex Sans JP for kanji in the UI.

README lockup that follows the GitHub light/dark theme:

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/png/sabicode-lockup-dark.png">
  <img alt="SabiCode" src="docs/brand/png/sabicode-lockup.png" width="320">
</picture>
```

---

## 6. Performance conventions (optimization pass 2026-11-22)

| Mechanism | Where | Rule |
| --- | --- | --- |
| Adaptive pump | `SabiWorkbench::new` (pump loop), `perf::note_render` | ~30 Hz while anything happens and for 3 s after the last frame; idle it sleeps until `sabicode_core::wake::wake()` or 500 ms. Idle CPU 3–4x lower (A/B: 9–18 vs. 38–50 ms CPU/s; the rest is GPUI's vsync handling). Timed work in flight (debounces, running tasks, debug session, pending custom editors, inline-suggest due) keeps it at full rate. |
| Worker wake-ups | `sabicode_core::wake` (`wake`, `WakingSender`) | Every thread that queues output for the UI must wake the pump: terminal PTY readers, LSP / extension-host / DAP readers (`WakingSender`), the file watcher, webview IPC. New worker threads must do the same. |
| Non-blocking child stdin | `sabicode_core::pipe::PipeWriter` | LSP, extension host and DAP write through a per-process writer thread; the UI thread never blocks on a full pipe (was ~30 ms at startup for the host's `initialize`). |
| Manifest cache | `sabicode_core::manifest` (`read_manifest`, `read_nls`, `clear`) | Grammars, themes, snippets, keybindings, configuration, problem matchers and the extension list read `package.json` through it: one parse per pass, validated by mtime + size, cleared at the end of `reload_extension_contributions`. |
| Startup work | `sabicode_theme::builtin_extension_roots`, `SyntaxRegistry` (`Clone`, parallel `scan_extensions`), `ExtHostState::pending_start` | Built-in grammars scanned once (in parallel, registered in order) and reused by extension reloads; default theme compiled in; extension host spawned on the first pump tick after the window is up. |
| Lazy compilation | `SnippetRegistry` (per-language `OnceLock`), `LazyRegex` in `sabicode-tasks`, `GrammarRegistry::grammar` (single-flight `OnceLock` per scope) | Parse/compile on first use, not when extensions load. |
| Palette | `palette.rs` `by_literal` | `tc()` is one hash lookup (table built per theme). |

| Windows GUI subsystem | `crates/sabicode/src/main.rs` (`windows_subsystem`, release only) | No console window when started from Explorer / the Start menu (allocating one cost ~300 ms before `main` and a `conhost` process). Output for `--version` / `--check` / `SABICODE_*_TRACE` / `SABICODE_BENCH` goes to the parent terminal (`attach_parent_console`). Every console child process must be spawned with `CREATE_NO_WINDOW` (git, LSP, extension host, DAP do). |
| Parallel startup | `main.rs` (`prepare` on a worker thread, `warm_directwrite`), `run_workbench_app(root, startup)` | Settings, grammar scan and themes are prepared while GPUI creates the GPU device and window; a thread builds DirectWrite's shared system font collection first, so GPUI's text system finds it ready (A/B on the same binary: window 596 → 529 ms launched from PowerShell, −57 ms from `main`). |

Tried and rejected: pre-tokenizing the open editors on a background thread before the first frame (−5 ms first render, +30 MB working set); pre-creating a Direct3D device on a thread (no gain: device creation does not overlap).

Benchmark pitfall: on this machine Bitdefender adds ~270 ms before `main` to unsigned executables started directly by PowerShell (`Start-Process`); `scripts/bench.ps1` therefore starts both editors through `cmd /c start` and measures from the process creation time.

---

## 7. CI and packaging

`.github/workflows/build.yml` runs on every push and pull request (matrix: `windows-latest`, `ubuntu-24.04`, `macos-latest` on Apple silicon):
`bash scripts/fetch-extensions.sh` (VS Code's built-in extensions are not in this repo; the script fetches only `extensions/` of commit `20c481e4c47`, minus the 13 extensions the stripped reference removes) → `cargo run -p xtask -- dist` → upload the installers: `SabiCodeUserSetup-x64-<version>.exe` (Windows; Inno Setup 6.7.4 is installed from its signed GitHub release when the runner lacks it, and `xtask` fails on CI without `ISCC.exe`), `SabiCode-<version>-macos-aarch64.dmg`, and on Linux the `.deb` plus the zip with `install.sh` (the zip keeps Unix permissions; artifact archives do not). Pushes to `main` publish a release tagged `build-<run number>` (title "SabiCode <version> (build <sha>)"), mark it as the repository's Latest release so `releases/latest` is always the newest build, and delete the previous one with its tag. The tag never moves: the old moving `nightly` tag clashed with every clone's copy on `git pull --tags` (VS Code's pull); tags `v*` attach every package to a numbered GitHub release.

Platform specifics:
- GPUI features are per target in `crates/sabicode-ui/Cargo.toml`: Linux `x11` + `wayland` + `font-kit`, macOS `font-kit` (without them Linux has no platform and macOS no text system). Windows keeps only `windows-manifest`.
- `xtask dist`: macOS wraps the package into `SabiCode.app` (`Contents/MacOS` = the portable folder, `Info.plist`, `Resources/sabicode.icns`); Linux adds `sabicode.png`, `sabicode.desktop` and `install.sh` (per-user install into `~/.local/share/sabicode`, `~/.local/bin/sabicode`, menu entry, Dolphin service menu, Nemo action, Nautilus script, `--uninstall`) and, when `dpkg-deb` exists (CI), `sabicode_<version>_<arch>.deb` (`/opt/sabicode`, `/usr/bin/sabicode`, desktop entry, icon, KDE / Nemo actions).
- Windows setup (`resources/win32/sabicode.iss`, `xtask` `windows_installer`): VS Code's User Installer (`code.iss` with `InstallTarget == "user"`): `{userpf}\SabiCode` (`%LOCALAPPDATA%\Programs`), `PrivilegesRequired=lowest`, English and Spanish, Start menu entry, and VS Code's tasks: desktop icon, "Open with SabiCode" for files (`*\shell`, `%1`) and for folders, folder backgrounds and drives (`directory\shell`, `directory\background\shell`, `Drive\shell`, `%V`), "Open with" for the 142 file types of `code.iss` (`FILE_ASSOCIATIONS`, written by `inno_associations` into an `#include`d file; `OpenWithProgids` only, defaults stay), `{app}\bin` (`bin\sabicode.cmd`, `start`s the exe) on the user `PATH` (removed on uninstall), and App Paths. `[InstallDelete]` clears `assets`, `extensions` and `exthost-runtime` before an update; `CloseApplications` offers to close a running SabiCode; `DisableAppDirInheritance` as in `code.iss`. macOS: `mac_dmg` (`ditto` + `/Applications` link + `hdiutil create -format UDZO`).
- Command line (`main.rs`): every non-flag argument is a path; the first folder is the workspace, files open in editors (`StartupData::open_files`), and with only files the first file's folder is the workspace. Without arguments, a working directory equal to `/` or SabiCode's own folder (Finder, launchers, Start menu) opens the home folder.
- Linux: `sabicode_webview::build` returns an error instead of creating webviews (wry's child webviews need GTK initialized and pumped on the UI thread plus an X11 parent, and panic otherwise).
- `main.rs`: launched from Finder / a desktop launcher (working directory `/`), SabiCode opens the home folder.
- `third_party/xattr-0.2.3` (via `[patch.crates-io]`): GPUI's HTTP client pulls `xattr 0.2.3` through `zed-async-tar`; current `libc` has no `ENOATTR` on Linux, so the copy maps it to `ENODATA`. Drop it once GPUI moves to a newer `xattr`.
- `notify` keeps `default-features = false` but enables `macos_fsevent`: notify always compiles its FSEvents backend on macOS, and its dependencies come only with that feature (macOS-only crates; nothing changes on Windows / Linux).
- Linux and macOS builds have not been run by hand; CI is where they compile (Windows passed first; Linux failed on `xattr`, macOS on the retired `macos-14` image and then on `notify` features, all fixed).

---

## 8. Files, windows and sessions (`crates/sabicode-ui/src/files_view.rs`, `crates/sabicode-core/src/session.rs`)

| Feature | Commands / keys | Notes |
| --- | --- | --- |
| New File | `workbench.action.files.newUntitledFile`, Ctrl+N | `Untitled-N` editor; Ctrl+S on it opens Save As. |
| Open File... | `workbench.action.files.openFile`, Ctrl+O | Platform dialog (`cx.prompt_for_paths`), multiple selection; files go to the recent list. |
| Open Folder... | `workbench.action.files.openFolder`, Ctrl+K Ctrl+O | Asks about unsaved editors, saves the session, starts SabiCode on the folder and quits (like VS Code reloading the window; every subsystem starts clean). |
| New Window | `workbench.action.newWindow`, Ctrl+Shift+N | Picks a folder and opens it in another SabiCode process. |
| Open Recent | `workbench.action.openRecent`, Ctrl+R | Quick pick (`QuickInputMode::Recent`) of recent folders (replace this window) and files. |
| Save As / Save All | Ctrl+Shift+S / Ctrl+K S | `cx.prompt_for_new_path`; the editor becomes the new file's (language re-detected, LSP synced, Explorer refreshed). Save All asks a name for each untitled editor in turn. |
| Close Editor / Close Window / Exit | Ctrl+W, Ctrl+Shift+W, File > Exit, title bar X, Alt+F4 | Closing an editor with unsaved changes asks "Do you want to save...?" (Save / Don't Save / Cancel; "Save All" for several), unless another view of the same buffer stays open. Closing the window keeps unsaved editors through Hot Exit; with `files.hotExit: off` it asks the same question. The window's `on_window_should_close` runs the same check; closing the last window quits. |
| Hot Exit | `files.hotExit` (`onExit`, `onExitAndWindowClose`, `off`) | `<user data>/backups/<workspace hash>/`: `manifest.json` plus one `.txt` per dirty or untitled editor (deduplicated across views of one buffer, read-only diffs left out). Written about 1 s after edits stop (on a short-lived thread) and on close (synchronously); every write takes a ticket when its editors are read, and a write older than the last one is dropped (`HotExitManifest::ticket`), so a late thread never overwrites newer backups. Restored at startup, also when files are passed on the command line (the next write would otherwise delete backups that were not loaded); a backup of a file that no longer exists opens as an unsaved editor for that path. |
| Files changed outside | file watcher, Ctrl+S | `EditorTab::disk_stamp` (modification time and size when loaded or saved). A file changed or deleted on disk under unsaved edits shows a banner above the editor: Overwrite / Save to Recreate, Compare (a Saved ↔ Modified diff), Revert. Ctrl+S on such a file asks first ("The content of X is newer on disk."). Editors without unsaved changes reload silently. |
| Reopen Closed Editor / Revert File / Clear Recently Opened | Ctrl+Shift+T, File menu | Last 20 closed editors with their caret; Revert reloads the file from disk. The File menu (Open Recent submenu included) is part of the menu bar, §9. |
| Session | automatic | `<user data>/sessions/<FNV hash of the workspace path>.json`: open file editors (both groups), caret, active one, sidebar width, panel height and split ratio; written whenever that set changes (pump) and on close; restored when the workspace opens without file arguments. |
| Auto Save | File > Auto Save, `files.autoSave` | `afterDelay` (`files.autoSaveDelay`, 1000 ms: an editor whose buffer version has not changed for that long is saved by the pump), `onFocusChange` (the editor that loses the focus, or all on window deactivation), `onWindowChange`. Saves quietly (no message), file editors only. |
| Single instance | automatic (`sabicode_core::instance`) | Each window listens on a loopback port recorded with a random token in `<user data>/instances/<pid>.json` (updated on activation, removed on quit). A launch with only files hands them to the window active last; with one folder, to the window that has it open (which comes to the front); otherwise, or with `-n` / `--new-window` or `SABICODE_BENCH`, it starts as before. `AllowSetForegroundWindow` lets the receiving window come to the front on Windows. New windows from File > New Window / Open Folder pass `-n`. |
| Recent | automatic | `<user data>/recent.json` (20 folders, 20 files). Started without arguments, SabiCode reopens the most recent existing folder. |

Editors are identified by `EditorTab::id` across the asynchronous dialogs. New windows are spawned with `CREATE_BREAKAWAY_FROM_JOB` (the job object allows breakaway) so they outlive the window that opened them. Without session or candidates the editor area shows the watermark (Open Folder, Open Recent entries).

---

## 9. Menu bar (`crates/sabicode-ui/src/menubar.rs`, `menu_commands.rs`, `nav_history.rs`)

File, Edit, Selection, View, Go, Run, Terminal and Help, ported from `menubar.ts` and the `MenuId.Menubar*Menu` contributions.

- `MENUS` holds the entries as data (`cmd`, `when`, `toggle`, submenus; `&&` marks the mnemonic). `when` (precondition) and `toggled` are context key expressions; shortcuts come from the keybinding service, so user keybindings show up. An entry exists only if its command does: `every_entry_has_a_command` fails otherwise. Open Recent is built when the File menu opens.
- Mouse: a title opens on mouse down (press, drag, release works), pointing at another title switches, a click outside only closes (`render_menubar_backdrop`). Keyboard: Alt+letter (a key binding wins, and the terminal keeps its Alt keys), arrows, Home / End, Enter, Escape, mnemonics.
- Keys reach the menu in the root's `on_key_down` (`menubar_key`), which stops them there: no shortcut, no text, no system beep.
- The open menu is a `deferred` element under its title. GPUI does not allow `deferred` inside `deferred`, so the submenu is an absolute child of the same element. Webviews are hidden while a menu is open (native child windows draw above GPUI).
- New commands go to `menu_command` (workbench) or `sabicode-editor/src/commands.rs` (editing), plus `WORKBENCH_COMMANDS` for the palette and `DEFAULT_KEYBINDINGS` for the key.
- `nav_tick` runs every frame and records the caret: another file, or 10 or more lines away, adds a Go Back location; smaller moves update the current one.
- Window frame: areas with a `WindowControlArea` (drag, maximize) and the top resize edge must `occlude()`. The root's `track_focus` prevents the default action of any mouse down it sees, and on Windows that action is the native drag / resize / maximize. The initial window fits the primary display minus 60 px per side (`initial_bounds`; GPUI only reports the whole display).
- Context menus (`ContextMenuKind`: editor, Explorer, editor tabs) are the same menus opened at the mouse on a right click (`open_context_menu`); the Explorer's file or folder travels in `ExplorerState::context_resource`, which closing the menu clears after the command ran.
- The Explorer's tree is a list with its own focus (`InputFocus::Explorer`, context keys `filesExplorerFocus` / `listFocus`): a single click opens a file and keeps the focus in the tree, a double click moves it to the editor, like VS Code.
- The Manage gear (bottom of the activity bar) opens `ContextMenuKind::Manage` (`MenuId.GlobalActivity`): Command Palette, Settings, Extensions, Keyboard Shortcuts, Themes, and the update entry. `Spec::Update` (also in Help, before About) is Check for Updates... / Checking for Updates... / Download Update, or nothing when updates are off (`getUpdateAction`); entries left out drop the separators they would leave doubled or at an end.
- Not in the menus yet, because SabiCode does not have them: column selection, conditional / function breakpoints, Copy As.

---

## 10. Text sizes, zoom, word wrap, Settings editor and updates

| Feature | Where | Ported from (`reference/vscode/src/vs/`) | Notes |
| --- | --- | --- | --- |
| Text metrics | `sabicode-ui/src/view_options.rs` (`TextMetrics`, every frame) | `editor/common/config/fontInfo.ts` (`BareFontInfo._create`) | `editor.fontSize` (6-100) and `editor.lineHeight` (0: from the font size, below 8: a multiple of it, else pixels). SabiCode's line height at 14px stays 22px (VS Code computes 19px). The character width is the monospace font's measured advance (`em_advance`, once). Line height, character width and gutter width replace the old 14px constants in the editor, the mouse hit test, the minimap, code lens and widgets. |
| Zoom | `workbench.action.zoomIn/Out/Reset` (Ctrl+= or Ctrl++, Ctrl+- or Ctrl+_, Ctrl+Numpad0; View > Appearance), `editor.action.fontZoomIn/Out/Reset` | `workbench/electron-browser/actions/windowActions.ts`, `editor/common/config/editorZoom.ts` | Window zoom: 1.2^level, -8..8, per window (`window.zoomPerWindow`), Reset goes back to `window.zoomLevel`. GPUI draws a window at its display's scale, so the zoom scales the editor and the terminal (font, rows, cells, PTY size) and the rest of the workbench keeps its size. Editor font zoom: +10% per level. GPUI reports Shift+= as `+` and Shift+- as `_`, without Shift, hence the extra bindings; `Keystroke::parse` reads `ctrl++`. |
| Word wrap | `sabicode-editor/src/wrap.rs`, `EditorTab::{wrap, word_wrap_override, scroll_top_row}`, `view_options.rs` (`update_word_wrap`) | `editor/common/viewModel/monospaceLineBreaksComputer.ts` (`createLineBreaks`, `canBreak`, `computeWrappedTextIndentLength`), `editor/common/config/editorOptions.ts` (wrapping column), `workbench/contrib/codeEditor/browser/toggleWordWrap.ts` | `editor.wordWrap` `off` / `on` / `wordWrapColumn` / `bounded`, `editor.wordWrapColumn`, `editor.wrappingIndent`. A line breaks in its drawn text (tabs expanded, inlay hints injected) with VS Code's break-before / break-after characters. `visible_lines_with` returns one `VisibleLine` per row (`wrap_row`, `row_start`, `row_indent`, `last_row`); the line number, glyph margin, folding and code lens go with the first row, ghost text with the last. Up / Down move by rows keeping the screen column, the wheel scrolls rows, revealing walks rows (bounded by a screen). View > Word Wrap / Alt+Z overrides the setting per document, in memory. Home / End still work on lines; the minimap shows lines. |
| Settings editor | `sabicode-ui/src/settings_editor.rs`; `workbench.action.openSettings` (Ctrl+,, File > Preferences > Settings, Manage), `workbench.action.openWorkspaceSettings` | `workbench/contrib/preferences/browser/{settingsEditor2.ts, settingsLayout.ts, settingsTreeModels.ts, settingsTree.ts, media/settingsEditor2.css}`, `contrib/preferences/common/preferences.ts` (`wordifyKey`) | Shown in the first editor group like the extension details (`SettingsEditorState::active`; a Settings tab stays in the tab bar while it is open). Search box (`@modified`, counts per TOC entry), User / Workspace targets, table of contents (`tocData` without Chat; children claim settings before their parent, empty entries are left out; Commonly Used; one entry per extension under Extensions), items with the modified indicator, "Category: Label" trimmed for their group, descriptions with code spans, links and setting links, a checkbox, select box (with the hovered option's description), number / text input (validated) or "Edit in settings.json". Reset Setting shows in the gutter of a modified item. Lists the settings SabiCode applies (with VS Code's descriptions) and every `contributes.configuration` property of the enabled extensions (`%nls%` resolved). Writes with `set_jsonc_property` / `remove_jsonc_property`, which keep the file's comments. |
| Updates | `sabicode-marketplace/src/update.rs`, `sabicode-ui/src/update_view.rs`; `update.checkForUpdate`, `update.downloadUpdate` | `platform/update` (stripped in the reference: the states and menu labels come from `workbench/browser/parts/titlebar/menubarControl.ts`) | A CI build knows its run number (`GITHUB_RUN_NUMBER` at compile time); the check asks GitHub for the Latest release and compares `build-<n>` with it (`v<version>` by version). `update.mode`: `none`, `manual`, `start` (once, 30 s after startup), `default` (then every hour). A newer release: "There is an available update." (Download Update / Later), Download Update in the Manage and Help menus, a badge on the Manage gear. Download Update opens the release page; nothing is downloaded or installed. Builds made from source never check. |

---

## 11. Editing, find, diff, text input and layout

| Feature | Where | Ported from (`reference/vscode/src/vs/`) | Notes |
| --- | --- | --- | --- |
| Shared buffers | `sabicode-buffer` (`TextBuffer` = `Arc<RwLock<..>>`, `share`, `ptr_eq`, `replace_all_text`), `EditorTab::share_view` | `editor/common/model/textModel.ts` (one model, many editors) | Views of one file (both groups, a working-tree diff) share text, undo stack, version and dirty state; closing one view of several does not ask to save. Cloning a `TextBuffer` shares it: never clone one to take a snapshot (`rope()` is the O(1) snapshot). Undo entries keep every cursor before and after (`undo_with_cursors`). Join Editor Groups keeps one editor per shared buffer. |
| Editing commands | `sabicode-editor/src/editing.rs`, `commands.rs` | `editor/common/cursor/cursorWordOperations.ts`, `editor/common/commands/shiftCommand.ts`, `editor/contrib/linesOperations/browser/linesOperations.ts` | Word moves and deletes (Ctrl+Left / Right / Backspace / Delete), Tab / Shift+Tab and Ctrl+] / Ctrl+[ indentation, Delete Line, Insert Line Above / Below, Expand Line Selection (Ctrl+L). Up / Down keep a sticky column (`desired_columns`) while the cursors are the ones it was taken for (`desired_columns_for`): a click, Find or Go to Line drops it. |
| Brackets and quotes | `editing.rs` (`type_text`), `sabicode-syntax` (`language-configuration.json`: `brackets`, `autoClosingPairs`, `surroundingPairs`, `autoCloseBefore`) | `editor/common/cursor/cursorTypeEditOperations.ts` | Auto-close (only before a character in `autoCloseBefore`; quotes not after a word character or with an odd count on the line), surround a selection, overtype the closing character, delete an empty pair with Backspace, Enter between brackets on three lines. Overtype applies to closing characters that were auto-inserted (`auto_closed_positions`, valid at `auto_closed_version`): typing or deleting inside the pair maps them, any other edit drops them. Carets after an edit with several cursors come from the edits in document order (`starts_after_edits`): cursors added above come later in `cursors`. |
| Bracket match, indent guides | `editing.rs` (`matching_brackets`, `compute_indent_guides`), drawn in `render_editor_group` | `editor/contrib/bracketMatching/browser/bracketMatching.ts`, `editor/common/model/guidesTextModelPart.ts` | Both are asked for every frame. Bracket matching scans at most 50,000 characters, skips brackets in string, comment and regex scopes (`line_non_code_mask`, TextMate tokens or the fallback highlighter), and is cached per buffer version and caret (`bracket_match_cache`). Indent guides read the leading whitespace of the rows around the viewport, plus up to 1,000 lines more to reach the caret for the active guide, in linear time. |
| Find and replace (editor) | `sabicode-editor/src/find.rs`, widget in `menu_commands.rs` | `editor/contrib/find/browser/{findModel.ts, findWidget.ts, replacePattern.ts}` | Match Case, Whole Word, Regex (Alt+C / W / R), Find in Selection (Alt+L), Preserve Case (Alt+P); matches cached per buffer version, at most 20,000 highlighted (also on the minimap and the scrollbar). Replace patterns: `sabicode_search::ReplacePattern` (`$n`, `$nn`, `$&` / `$0`, `$$`, `\n`, `\t`, `\u \U \l \L`); Replace takes its groups from matching in place; Replace All replaces every match in the scope, not only the highlighted ones. |
| Search and replace (workspace) | `sabicode-search` (`search_workspace_cancellable`, `replace_in_file`, `replace.rs`) | `workbench/services/search/common/{search.ts, replace.ts}`, `base/common/search.ts` | Runs off the UI thread and is cancelled by the next query; comma-separated include / exclude globs with `!` and folder shorthands; Use Exclude Settings and Ignore Files; files over 4 MiB or with a NUL in the first 8 KiB are skipped. The regex runs in CRLF mode, so a replace leaves the file's line endings as they were. Files with unsaved changes in an editor are skipped. Results are a `uniform_list`. |
| Diff editor | `sabicode-editor/src/diff.rs` (`similar`, Myers), `sabicode-ui/src/diff_view.rs`, `sabicode-git` (`git_show_index_file`, `git_apply_patch_cached`) | `editor/browser/widget/diffEditor/` | Side by side or inline, word changes inside modified lines, Previous / Next Change (Shift+Alt+F5 / Alt+F5), Revert Hunk (undoable), Stage Hunk, Open File. Opened from Source Control (working tree against the index or HEAD; staged: HEAD against the index, read only), Compare Active File with Saved and the external-change banner. The working-tree side shares the file's buffer and is editable. Split Editor splits any diff into an independent diff view on the same buffer (`EditorTab::share_split_view`); a read-only diff stays read only there (Save, Save As and Revert refuse it) and is not compared or backed up (its buffer holds the index, but its path is the file's). The line diff is `similar`'s Myers, not VS Code's `DefaultLinesDiffComputer`. |
| Text input | `sabicode-ui/src/text_input.rs` (`TextCursor`, `InputCursors`, `apply_key`, `render_single_line`) | `base/browser/ui/inputbox/inputBox.ts` | One component for the 14 inputs outside the editor (Quick Open, Find / Replace, Search with include / exclude, commit message, Explorer rename, Settings, Extensions, Debug Console and Watch): caret, Shift selection, word moves, Ctrl+A / C / X / V, multi-line for the commit message. |
| IME, dead keys, AltGr | `sabicode-ui/src/ime.rs` (`EntityInputHandler`), registered in the root's paint (`window.handle_input`) | `editor/browser/controller/editContext/` | The root's `on_key_down` handles bound keys and editing keys; printable keys go on to the OS, which sends the composed text (dead keys, AltGr, CJK IME) to `replace_text_in_range`; compositions show underlined (`ime_marked_range`) and commit as one undo step. `bounds_for_range` places the candidate window at the caret (it ignores wrapped rows and folds). Works in the editor, the 14 inputs and the terminal. |
| Layout and mouse | `render` (sashes, `SashKind`), `editor_mouse.rs`, `minimap_view.rs` | `base/browser/ui/sash/sash.ts`, `base/browser/ui/scrollbar/`, `editor/browser/controller/mouseHandler.ts` | 4 px sashes for the sidebar width, the panel height and the split ratio (saved in the session); Maximize Panel. A 10 px vertical scrollbar with overview ticks (diagnostics, find matches). Double / triple click selects words / lines and drags by them, Alt+Click adds or removes a cursor, Ctrl+Click opens a link or goes to the definition, the hover waits for the mouse to rest 300 ms. Problems, Source Control, Outline, Quick Input, Suggest and the tab bar scroll (middle click closes a tab). `editor.minimap.enabled`. |

## 12. Status bar, Git, Explorer, tabs, terminal and editor extras

| Feature | Where | Ported from (`reference/vscode/src/vs/`, `extensions/git`) | Notes |
| --- | --- | --- | --- |
| Status bar pickers | `sabicode-ui/src/status_pickers.rs` | `workbench/browser/parts/editor/editorStatus.ts` | Go to Line, indentation (spaces, tabs, tab size, detect, convert), end of line, encoding (UTF-8, UTF-8 with BOM, UTF-16 LE / BE, Windows 1252), language mode, notifications. Changing the end of line is one undo step that keeps the carets on their line and column; undo and redo restore the buffer's end of line too (`eol_change`). Reopen with Encoding refuses a file with unsaved edits. Windows 1252 writes characters it cannot encode as `&#NNNN;` (encoding_rs). |
| Save participants | `status_pickers.rs` (`apply_save_participants_to_tab`, `maybe_start_format_on_save`) | `workbench/contrib/codeEditor/browser/saveParticipants.ts` | `files.trimTrailingWhitespace` (Auto Save keeps the caret lines, as VS Code does), `files.insertFinalNewline`, `editor.formatOnSave` through the language server with a 1.5 s timeout. |
| Git workflow | `sabicode-git` (branches, ahead / behind, fetch / pull / push / sync, amend, stash, blame, log), `sabicode-ui/src/git_actions.rs` | `extensions/git/src/commands.ts`, `blame.ts` | Remote operations run on the background executor. Blame uses VS Code's settings and default templates: `git.blame.statusBarItem.enabled` (on, `${authorName} (${authorDateAgo})`) and `git.blame.editorDecoration.enabled` (off, `${subject}, ${authorName} (${authorDateAgo})`); both hide while the file has unsaved edits, because blame lines are those of the saved file. |
| Explorer | `sabicode-ui/src/explorer_view.rs` | `workbench/contrib/files/browser/{fileActions.ts, views/explorerViewer.ts}` | Copy, Cut, Paste (`name copy.ext`), drag and drop between folders (asks first, `explorer.confirmDragAndDrop`), `explorer.autoReveal`, Git letters and colors with folder propagation, error and warning counts. The decorations are cached (`ExplorerDecorationsCache`) and rebuilt only when the Git state or the diagnostics change (`invalidate_git`, `invalidate_diagnostics`). |
| Tabs | `sabicode-ui/src/lib.rs` (`open_or_focus_file_with_preview`, `set_tab_pinned`, `tab_drag`) | `workbench/browser/parts/editor/` | Preview tabs (`workbench.editor.enablePreview`): a single click reuses the unmodified preview tab; a double click or an edit keeps it. Pinned tabs stay first and survive Close All. Tabs drag within and between groups. |
| Snippets | `sabicode-editor/src/snippet.rs` | `editor/contrib/snippet/browser/snippetParser.ts`, `snippetSession.ts` | Tab stops `$1` to `$0`, mirrored placeholders, Tab / Shift+Tab / Escape; used by LSP and extension completions. |
| TextMate tokenization | `sabicode-editor/src/lib.rs` (`TokenizationCache`, `StaleTail`, `try_converge`) | `editor/common/model/textModelTokens.ts` (`TokenizationStateStore`) | Lines are tokenized from the top down to the last visible line, 12 ms per frame. After an edit the lines below keep their states and tokens as a stale tail; when re-tokenizing reaches the tail with the same state, the tail is taken over in one step, so typing re-tokenizes one line instead of everything below it. Dropping tokens is not a token change; a line records one when it is tokenized again with different types. |
| Bracket pair colors | `sabicode-editor/src/{brackets.rs, bracket_pairs_tree.rs}` | `editor/common/model/bracketPairsTextModelPart/bracketPairsTree/` | Port of the incremental (2,3) tree: `Length`, `SmallSet`, the tokenizer, parser and node reuse, `BeforeEditPositionMapper`, `combineTextEditInfos`. Brackets are classified with `StandardTokenType` from the TextMate scopes (`meta.embedded` counts as code) and `colorizedBracketPairs`. Edits come from `TextBuffer::edits_since` (`LineColEdit`) and token changes from the tokenization cache. Lines not tokenized yet count as code until their tokens arrive, as in VS Code: the nesting of a visible bracket only depends on the lines above it, which are tokenized first, so nothing below the viewport is tokenized for it. |
| Sticky Scroll | `brackets.rs` (`sticky_scroll_lines`) | `editor/contrib/stickyScroll/browser/stickyScrollProvider.ts` | Up to 5 enclosing declaration headers from the fold regions, clickable. |
| Folding without a provider | `sabicode-syntax` (`compute_fold_regions`) | `editor/contrib/folding/browser/indentRangeProvider.ts` | Port of `computeRanges`: bottom-up indentation ranges, `folding.offSide` and `folding.markers` from `language-configuration.json`, at most 5,000 regions (the least indented are kept). The closing `}` of a block stays visible, as in VS Code. A language server's ranges replace these. |
| Keyboard Shortcuts editor | `sabicode-ui/src/keybindings_editor.rs`, `KeybindingService::effective_rules` | `workbench/contrib/preferences/browser/keybindingsEditor.ts` | Search, `@source:user` / `@source:default` / `@unbound`, record a key or chord, edit the when clause, remove, reset. Changes edit `keybindings.json` in place (`append_jsonc_array_element` and the other array helpers in `sabicode-core/src/jsonc.rs`), keeping its comments and formatting; a file that does not parse is never overwritten. |
| Terminal | `sabicode-terminal` (`available_profiles`, `detect_terminal_link`, `find_in_scrollback`, `groups` / `split_active_terminal`) | `workbench/contrib/terminal/`, `terminalGroup.ts` | Profiles (PowerShell 7, Windows PowerShell, Command Prompt, Git Bash, WSL; zsh, fish), side-by-side terminal splits (`Ctrl+Shift+5`, `Alt+Left/Right`, tree connectors in terminal tabs list, proportional resizing), `Ctrl+Click` links (URLs and `file:line[:col]` in the formats of Rust, TypeScript, MSBuild and Python), find in the scrollback (`Ctrl+F`, `F3`, `Shift+F3`). |
| Emmet | `sabicode-editor/src/emmet.rs`, `sabicode-ui/src/{lib,status_pickers}.rs` | `extensions/emmet/` | HTML/XML/JSX/Vue/Svelte (`>`, `+`, `^`, `()`, `*N`, `$`, `@N`, `#id`, `.class`/`className`, `[attrs]`, `{text}`, `!`, `loremN`, implicit tags) and CSS/SCSS/Sass/Less abbreviation expansion on `Tab` (`emmet.triggerExpansionOnTab`) and Suggest (`emmet.showExpandedAbbreviation`), feeding snippet tab stops, plus Wrap with Abbreviation, Balance (outward), and Remove Tag. Tab expansion is off by default (`emmet.triggerExpansionOnTab: false`, as in VS Code); the suggestion is not offered on `//` lines or for `this.x` / `a[i]` in JS/TS (`defaultCompletionProvider.ts`), and only the last 1,000 characters before the cursor are scanned. |
| Secondary Sidebar & Zen Mode | `sabicode-ui/src/layout_aux.rs` | `workbench/browser/parts/auxiliaryBar/auxiliaryBarPart.ts`, `workbench/browser/layout.ts` | Right-hand auxiliary sidebar (`Ctrl+Alt+B`, left sash, Outline / Timeline / References tabs) and Zen Mode (`Ctrl+K Z`, double-`Esc` exit, `zenMode.*` settings + centered layout). `zenMode.showTabs`: `multiple` (default), `single`, `none`. |
| Timeline & Local History | `sabicode-core/src/history.rs`, `sabicode-ui/src/timeline_view.rs` | `workingCopyHistoryService.ts`, `localHistoryTimeline.ts`, `timelinePane.ts` | Automatic snapshots on save under `<user_data>/History/<hash>/entries.json` (`workbench.localHistory.*`: dedup, `mergeWindow`, `maxFileSize`, `maxFileEntries`) merged chronologically with Git file history (`All`/`Local`/`Git` filter, diff view, safe restore with `"Before Restore"` snapshot, delete). |
| Flexible Editor Grid | `sabicode-ui/src/editor_grid.rs` | `base/browser/ui/grid/grid.ts`, `editorGroupsService.ts`, `editorDropTarget.ts` | Recursive `GridNode` horizontal/vertical split tree supporting >2 editor groups (`Ctrl+3`..`Ctrl+8`, `Ctrl+K Ctrl+\`, layout presets, live branch sashes) and drag-tab-to-edge split with half-pane drop-target preview. Every per-tab pass (Hot Exit, Save All, disk reload, LSP sync, settings) covers all groups; Join keeps unsaved changes and the active editor; Move Editor to Next/Previous Group follows grid order and splits right when there is no next group (`moveActiveEditor`). The session saves every group and the grid shape (`Session::extra_groups`, `Session::grid`, permille sizes) and restores them when the saved grid holds exactly the reopened groups; groups left without editors are dropped, and Hot Exit backups return to their group. |
| Multi-Root Workspaces | `sabicode-core/src/workspace.rs`, `sabicode-fs` (`build_multi_root_tree_rows`), `sabicode-search` (`index_workspace_roots`, `search_workspace_roots_cancellable`), `sabicode-lsp` (`did_change_workspace_folders`), `sabicode-ui/src/workspace_roots.rs` | `platform/workspaces/common/workspaces.ts`, `abstractWorkspaceEditingService.ts` | `.code-workspace` JSONC load/save with relative paths, Add/Remove Folder, Open/Save Workspace As, unified Explorer/Search/Quick Open/Git/LSP/Settings across all roots. Adding or removing a folder edits the `.code-workspace` in place (`set_jsonc_property_formatted` on `folders`, written over several lines with the file's indent), keeping comments, `settings`, `launch`, `tasks` and `extensions`; a file that does not parse is never overwritten. Save Workspace As carries the current file's other keys over. |
| Remotes & Port Forwarding | `crates/sabicode-remote`, `crates/sabicode-ui/src/remote_view.rs` | `workbench/contrib/remote/browser/{remoteIndicator,tunnelView}.ts`, `tunnelModel.ts` | Status Bar Remote indicator menu (`SSH`, `WSL`, `Docker` attach, `.devcontainer/devcontainer.json`, `Close Remote Connection`), background save write-back for mirrored workspaces, and the interactive **PORTS** panel (auto-detect terminal dev servers via `remote.autoForwardPorts`, OS port scan, `ssh -N -L` + pure-Rust TCP relay, Open in Browser, Copy, Private/Public visibility, Stop). Saves are written back on one worker thread in save order (a newer save of a file replaces a queued one) and failures show in the status bar; terminal output is only auto-forwarded in a remote window, and a port the user stopped is not forwarded again from the same output. New Terminal and Split Terminal open the remote shell in a remote window (`remote_terminal_launch`, like the remote default profile). Close Remote Connection closes the remote editors and shells, and stays connected while a remote editor has unsaved changes. Private forwards listen on `127.0.0.1`, Public ones on `0.0.0.0` (the relay or `ssh -L` restarts on the new address); a port SabiCode does not relay has no visibility to change. |
