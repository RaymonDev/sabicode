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
- [ ] **Diff editor**: a staged (read-only) diff cannot be split; splitting a working-tree diff opens the file in a plain editor.
- [ ] **Bracket pair colors**: port VS Code's bracket pair AST (`bracketPairsTextModelPart`), so colors follow the TextMate tokens instead of a small lexer.
- [ ] **Keyboard Shortcuts editor**: keep the comments of `keybindings.json` when it writes to it (VS Code edits the JSON text in place).
- [ ] **Explorer**: cache the Git and problem decorations instead of rebuilding them every frame (matters with thousands of changes or diagnostics).
- [x] **Input methods**: the candidate window accounts for wrapped rows and folded lines when placing itself at the caret (`EditorTab::visible_row_offset_of`).
