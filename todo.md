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

- [ ] **Flexible editor grid**: support more than two editor groups, vertical (top/bottom) splits, and dragging a tab to an editor edge to split.
- [ ] **Multi-root workspaces**: open and manage `.code-workspace` files with multiple root folders across Explorer, Search, Git and LSP.
- [ ] **Terminal splits**: split terminals side-by-side within the same terminal panel tab.
- [ ] **Timeline and Local History**: Timeline view in the Explorer combining Git file history with automatic local snapshots on each save.
- [ ] **Emmet**: HTML/CSS/JSX abbreviation expansion on `Tab` (`extensions/emmet`).
- [ ] **Secondary Sidebar and Zen Mode**: right-hand auxiliary sidebar (e.g. Outline or References alongside Explorer) and distraction-free Zen Mode (`Ctrl+K Z`).

## Remote

- [ ] **Remotes and port forwarding**: Remote SSH, WSL and container workspaces, plus automatic and manual port forwarding in the **PORTS** panel.
