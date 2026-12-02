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
