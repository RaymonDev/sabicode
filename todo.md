# SabiCode to-do

What SabiCode still needs before it can replace VS Code for everyday work. Checked items are done.

## MVP

- [x] **Explorer**: New File, New Folder and Collapse All buttons; rename and delete files and folders.
- [x] **Right-click menus** in the editor, the Explorer and the editor tabs.
- [x] **Long lines**: horizontal scrolling in the editor.

## Next

- [x] **Settings that are ignored**: Word Wrap (`editor.wordWrap`, Alt+Z) and the font size (`editor.fontSize`); zoom with Ctrl+= / Ctrl+-.
- [x] **Terminal**: select and copy text.
- [x] **Auto Save** (`files.autoSave`, File > Auto Save).
- [x] **Single instance**: opening a file from the system file manager while SabiCode is open should use the open window, not start another one.
- [x] **Settings editor**: settings can only be edited as JSON.
- [x] **Update notice** when a newer build is available.

## Later

- [x] **Whole-window zoom**: Zoom In / Zoom Out scale the editor, terminal, and primary workbench UI chrome (`TextMetrics::ui`).
- [x] **Word wrap**: Home / End stop at the start / end of the current visual wrapped row before jumping to the logical line; the minimap renders wrapped rows.
- [x] **Bracket matching** ignores brackets inside strings, comments, and regex scopes (via TextMate scopes).
- [x] **Closing brackets**: moving the caret with Left / Right inside an auto-closed pair preserves closing-bracket overtype while the caret stays inside the pair.
- [x] **Diff editor**: both staged (read-only) and working-tree diffs split as independent diff views (`EditorTab::share_split_view`), keeping read-only guards on Save / Save As / Revert and syncing hunk staging across splits.
- [x] **Bracket pair colors**: ported VS Code's incremental bracket-pair (2,3)-tree AST (`bracketPairsTextModelPart/bracketPairsTree`) driven by TextMate `StandardTokenType` tokens and `colorizedBracketPairs`.
- [x] **Keyboard Shortcuts editor**: edits `keybindings.json` in place (`jsonc.rs` array helpers) so all comments and formatting are preserved on rebind, edit `when`, remove, and reset.
- [x] **Explorer**: caches per-file and ancestor-folder Git and Problems decorations (`ExplorerDecorationsCache`) and only rebuilds when `git_state` or diagnostics change.
- [x] **Input methods**: the candidate window accounts for wrapped rows and folded lines when placing itself at the caret (`EditorTab::visible_row_offset_of`).

## High priority

- [x] **Media preview, binary & large file guard**: native Rust/GPUI image viewer (`media_view.rs`, `sabicode-fs/src/media.rs`: PNG, JPEG, WebP, animated GIF/WebP, BMP, ICO, TIFF, SVG, TGA, QOI, PNM, EXR, HDR, DDS, Farbfeld, AVIF) with wheel zoom, click-drag pan, transparency grid, status bar metadata & zoom picker, Copy Image, `Reopen as Text` / `Reopen as Image` and side-by-side Git Image Diff (`git_show_head_bytes` / `git_show_index_bytes`); integrated video & audio player over `sabicode-webview` HTTP `206 Partial Content` Range streaming (MP4, WebM, MOV, OGV, MP3, WAV, OGG, FLAC, AAC, plus automatic background `ffmpeg` remux/transcode fallback for MKV, AVI, FLV, WMV, TS, HEVC); binary file guard (`Open Anyway` / `Open Externally`) and Large File Mode (>20 MB: disables TextMate, bracket AST, folding, minimap + dismissible banner).
- [x] **Markdown preview**: native Rust/GPUI rendered Markdown preview (`markdown_preview.rs`, `Ctrl+Shift+V` / `Ctrl+K V`, `markdown.showSource`, tab-bar preview button) with live updates on the shared buffer, headings, rich inlines, fenced code blocks with syntax colors + copy button, GFM tables, lists/task lists, blockquotes, inline images, clickable links, and synchronized scrolling.
- [x] **Git merge conflicts**: inline `<<<<<<<` / `||||||| (diff3)` / `=======` / `>>>>>>>` highlights (`sabicode-editor/src/merge.rs`, `merge_view.rs`), inline CodeLens action bar (`Accept Current | Accept Incoming | Accept Both | Compare Changes`), overview scrollbar ticks, `merge-conflict.*` commands, floating `Open in Merge Editor` button, and a full 3-Way Merge Editor (`Incoming | Current` top split + live `Result` bottom pane + `Complete Merge` saving and staging in Git).
- [x] **OS drag and drop**: handles `gpui::ExternalPaths` drops from the OS file manager onto Explorer rows/tree (recursively copies dropped files/folders into the target folder with collision-safe names and LSP/Git refresh) and onto the editor area (opens dropped files directly in the appropriate editor/viewer).
- [x] **File icon themes**: generalized VS Code `FileIconTheme` loader (`sabicode-theme/src/icon_theme.rs`) supporting both font-glyph themes (`vs-seti` and custom `.ttf`/`.otf` fonts registered dynamically in GPUI) and SVG/PNG packs (`vscode-modern-icons` built-in, plus Material Icon Theme / Catppuccin / vscode-icons installed from Open VSX / Marketplace), folder icons, light overrides, multi-segment extensions, `"None"` mode, and `Preferences: File Icon Theme` (`workbench.action.selectIconTheme` / `workbench.iconTheme`).

## Medium priority

- [x] **Flexible editor grid**: recursive horizontal/vertical split grid (`editor_grid.rs`, ported from `grid.ts` / `editorDropTarget.ts`) supporting >2 editor groups (`Ctrl+3`..`Ctrl+8`, `Ctrl+K Ctrl+\` Split Down, `Split Up/Down/Left/Right`, layout presets `Single`/`Two Columns`/`Two Rows`/`Three Columns`/`2×2 Grid`, `Join All Editor Groups`), live per-branch resize sashes, and dragging any tab to a pane's top/bottom/left/right edge with a half-pane drop-target preview to split.
- [x] **Multi-root workspaces**: open and manage `.code-workspace` files (`sabicode-core/src/workspace.rs`, `workspace_roots.rs`, `Add Folder to Workspace...`, `Remove Folder from Workspace...`, `Open Workspace from File...`, `Save Workspace As...`, CLI `.code-workspace` loading) across Explorer (`build_multi_root_tree_rows`), Search & Quick Open (`index_workspace_roots`, `search_workspace_roots_cancellable`), per-root Git (`repo_root_for_path`), LSP (`did_change_workspace_folders`), and workspace settings.
- [x] **Terminal splits**: split terminals side-by-side within the active terminal group (`sabicode-terminal` `TerminalService::groups`, `Ctrl+Shift+5`, header Split button, `Alt+Left`/`Alt+Right` pane navigation, proportional column resizing, tree connectors `┌`/`├`/`└` in the terminal tabs list, and sibling-preserving kill).
- [x] **Timeline and Local History**: Timeline view in the Explorer drawer and Secondary Sidebar (`sabicode-core/src/history.rs`, `timeline_view.rs`) merging automatic per-save local snapshots (`<user_data>/History/<hash>/entries.json` with dedup, `mergeWindow`, `maxFileSize`, `maxFileEntries` pruning) with Git file commits (`All` / `Local` / `Git` filters, inline Diff comparison, safe Restore with `"Before Restore"` snapshot, and Delete).
- [x] **Emmet**: native Rust HTML/XML/JSX/Vue/Svelte and CSS/SCSS/Sass/Less abbreviation parser & expander (`sabicode-editor/src/emmet.rs`: `>`, `+`, `^`, `(...)`, `*N`, `$`/`@N`/`@-`, `#id`, `.class`/`className`, `[attrs]`, `{text}`, `!` HTML5 boilerplate, `loremN`, implicit tags, CSS shorthands + units + `!important`) on `Tab` (`emmet.triggerExpansionOnTab`) and Suggest (`emmet.showExpandedAbbreviation`), plus `Wrap with Abbreviation`, `Balance (outward)`, and `Remove Tag`.
- [x] **Secondary Sidebar and Zen Mode**: right-hand auxiliary sidebar (`layout_aux.rs`, `Ctrl+Alt+B`, titlebar toggle, resize sash, Outline / Timeline / References tabs) and distraction-free Zen Mode (`Ctrl+K Z`, double-`Esc` to exit, `zenMode.*` settings for fullscreen, activity bar, status bar, tabs, line numbers, and centered editor layout).

## Remote

- [x] **Remotes and port forwarding**: `crates/sabicode-remote` + `remote_view.rs` supporting Remote SSH (`~/.ssh/config` host discovery, `user@host[:/path]` input, directory mirror + background write-back on save, interactive SSH terminal, `ssh -N -L` tunnels), WSL (`wsl.exe -l -v` UTF-16LE discovery, native `\\wsl.localhost\<distro>` UNC workspace, interactive WSL terminal), Docker / Dev Containers (`docker ps` attach, `.devcontainer/devcontainer.json` `forwardPorts`, `docker exec -it` shell), clickable bottom-left Status Bar Remote indicator (`remoteIndicator.ts`), and an interactive **PORTS** panel (`tunnelView.ts`) with automatic terminal dev-server port detection (`remote.autoForwardPorts`), listening port scan, pure-Rust TCP relay (`8080:3000`), Open in Browser, Copy Address, Private/Public visibility toggle, and Stop.
