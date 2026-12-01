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

- [ ] **Whole-window zoom**: Zoom In / Zoom Out scale the editor and the terminal. GPUI draws a window at its display's scale, so the rest of the workbench keeps its size.
- [ ] **Word wrap**: Home / End move to the start / end of the line, not of the row; the minimap shows lines, not rows.
- [ ] **Bracket matching** counts brackets inside strings and comments.
- [ ] **Closing brackets**: after moving the caret with Left / Right inside an auto-closed pair, typing the closing character inserts another one (VS Code overtypes it while the caret stays inside the pair).
- [ ] **Diff editor**: a staged (read-only) diff cannot be split; splitting a working-tree diff opens the file in a plain editor.
- [ ] **Input methods**: the candidate window ignores wrapped rows and folded lines when placing itself at the caret.
