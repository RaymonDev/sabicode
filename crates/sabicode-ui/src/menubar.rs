//! The title bar's menu bar: File, Edit, Selection, View, Go, Run, Terminal, Help.
//!
//! Ported from `reference/vscode/src/vs/base/browser/ui/menu/menubar.ts` (opening, hover switching, keyboard)
//! and the `MenuId.Menubar*Menu` contributions (entries, groups, order, mnemonics, preconditions). `&&` marks
//! the mnemonic, as in VS Code's labels. Preconditions and check marks are context key expressions evaluated
//! against the same `ContextKeyService` the keybindings use. Entries whose command SabiCode does not have are
//! left out.
//!
//! The same menus serve as context menus (`MenuId.EditorContext`, `MenuId.ExplorerContext`,
//! `MenuId.EditorTitleContext`), opened at the mouse on a right click.

use gpui::{
    AnyElement, Context, HighlightStyle, Keystroke as GpuiKeystroke, MouseButton, MouseDownEvent, MouseMoveEvent, Rgba,
    Pixels, Point, SharedString, StyledText, UnderlineStyle, Window, WindowControlArea, anchored, deferred, div, prelude::*, px,
};
use sabicode_core::Keystroke;

use crate::palette::{tca, tk};
use crate::{InputFocus, SabiWorkbench, UI_FONT, codicon, codicons, vscode_layout};

/// Active editor kinds (`activeEditor` context key).
pub(crate) const TEXT_EDITOR: &str = "workbench.editors.files.textFileEditor";
const IN_TEXT_EDITOR: &str = "activeEditor == 'workbench.editors.files.textFileEditor'";
const IN_FILE_EDITOR: &str = "activeEditor == 'workbench.editors.files.textFileEditor' && activeEditorHasFile";

/// Height of an entry and of a separator.
const ROW_PX: f32 = 26.0;
const SEPARATOR_PX: f32 = 9.0;

enum Spec {
    Separator,
    Command { label: &'static str, id: &'static str, when: &'static str, toggled: Option<&'static str> },
    Submenu(&'static str, &'static [Spec]),
    /// File > Open Recent.
    Recent(&'static str),
    /// Check for Updates... / Download Update, or nothing when updates are off (`getUpdateAction`).
    Update,
}

const SEP: Spec = Spec::Separator;

const fn cmd(label: &'static str, id: &'static str) -> Spec {
    Spec::Command { label, id, when: "", toggled: None }
}

/// Enabled only while `when` holds (`precondition`).
const fn when(label: &'static str, id: &'static str, when: &'static str) -> Spec {
    Spec::Command { label, id, when, toggled: None }
}

/// With a check mark while `toggled` holds.
const fn toggle(label: &'static str, id: &'static str, toggled: &'static str) -> Spec {
    Spec::Command { label, id, when: "", toggled: Some(toggled) }
}

const MENUS: &[(&str, &[Spec])] = &[
    ("&&File", FILE),
    ("&&Edit", EDIT),
    ("&&Selection", SELECTION),
    ("&&View", VIEW),
    ("&&Go", GO),
    ("&&Run", RUN),
    ("&&Terminal", TERMINAL),
    ("&&Help", HELP),
];

const FILE: &[Spec] = &[
    cmd("&&New Text File", "workbench.action.files.newUntitledFile"),
    cmd("New &&Window", "workbench.action.newWindow"),
    SEP,
    cmd("&&Open File...", "workbench.action.files.openFile"),
    cmd("Open &&Folder...", "workbench.action.files.openFolder"),
    cmd("Open &&Workspace from File...", "workbench.action.openWorkspace"),
    Spec::Recent("Open &&Recent"),
    SEP,
    cmd("Add Folder to Wo&&rkspace...", "workbench.action.addRootFolder"),
    cmd("Save Workspace As...", "workbench.action.saveWorkspaceAs"),
    SEP,
    when("&&Save", "workbench.action.files.save", "editorIsOpen"),
    when("Save &&As...", "workbench.action.files.saveAs", "editorIsOpen"),
    when("Save A&&ll", "workbench.action.files.saveAll", "dirtyWorkingCopies"),
    SEP,
    toggle("A&&uto Save", "workbench.action.toggleAutoSave", "autoSaveEnabled"),
    Spec::Submenu("&&Preferences", PREFERENCES),
    SEP,
    when("Re&&vert File", "workbench.action.files.revert", "activeEditorCanRevert"),
    when("&&Close Editor", "workbench.action.closeActiveEditor", "editorIsOpen"),
    cmd("Clos&&e Window", "workbench.action.closeWindow"),
    SEP,
    cmd("E&&xit", "workbench.action.quit"),
];

const PREFERENCES: &[Spec] = &[
    cmd("&&Settings", "workbench.action.openSettings"),
    cmd("&&Workspace Settings", "workbench.action.openWorkspaceSettings"),
    cmd("&&Extensions", "workbench.view.extensions"),
    cmd("&&Keyboard Shortcuts", "workbench.action.openGlobalKeybindings"),
    SEP,
    cmd("Color &&Theme", "workbench.action.selectTheme"),
    cmd("File &&Icon Theme", "workbench.action.selectIconTheme"),
];

const EDIT: &[Spec] = &[
    when("&&Undo", "undo", IN_TEXT_EDITOR),
    when("&&Redo", "redo", IN_TEXT_EDITOR),
    SEP,
    when("Cu&&t", "editor.action.clipboardCutAction", "activeEditor == 'workbench.editors.files.textFileEditor' || inputFocus"),
    when("&&Copy", "editor.action.clipboardCopyAction", "activeEditor == 'workbench.editors.files.textFileEditor' || inputFocus || terminalTextSelected"),
    when("&&Paste", "editor.action.clipboardPasteAction", "activeEditor == 'workbench.editors.files.textFileEditor' || inputFocus || terminalFocus"),
    SEP,
    when("&&Find", "actions.find", IN_TEXT_EDITOR),
    when("&&Replace", "editor.action.startFindReplaceAction", IN_TEXT_EDITOR),
    SEP,
    cmd("Find &&in Files", "workbench.action.findInFiles"),
    cmd("Replace in Files", "workbench.action.replaceInFiles"),
    SEP,
    when("&&Toggle Line Comment", "editor.action.commentLine", IN_TEXT_EDITOR),
    when("Toggle &&Block Comment", "editor.action.blockComment", IN_TEXT_EDITOR),
];

const SELECTION: &[Spec] = &[
    when("&&Select All", "editor.action.selectAll", IN_TEXT_EDITOR),
    when("&&Expand Selection", "editor.action.smartSelect.expand", IN_TEXT_EDITOR),
    when("&&Shrink Selection", "editor.action.smartSelect.shrink", IN_TEXT_EDITOR),
    SEP,
    when("&&Copy Line Up", "editor.action.copyLinesUpAction", IN_TEXT_EDITOR),
    when("Co&&py Line Down", "editor.action.copyLinesDownAction", IN_TEXT_EDITOR),
    when("Mo&&ve Line Up", "editor.action.moveLinesUpAction", IN_TEXT_EDITOR),
    when("Move &&Line Down", "editor.action.moveLinesDownAction", IN_TEXT_EDITOR),
    when("&&Duplicate Selection", "editor.action.duplicateSelection", IN_TEXT_EDITOR),
    SEP,
    when("&&Add Cursor Above", "editor.action.insertCursorAbove", IN_TEXT_EDITOR),
    when("A&&dd Cursor Below", "editor.action.insertCursorBelow", IN_TEXT_EDITOR),
    when("Add C&&ursors to Line Ends", "editor.action.insertCursorAtEndOfEachLineSelected", IN_TEXT_EDITOR),
    when("Add &&Next Occurrence", "editor.action.addSelectionToNextFindMatch", IN_TEXT_EDITOR),
    when("Add P&&revious Occurrence", "editor.action.addSelectionToPreviousFindMatch", IN_TEXT_EDITOR),
    when("Select All &&Occurrences", "editor.action.selectHighlights", IN_TEXT_EDITOR),
];

const VIEW: &[Spec] = &[
    cmd("&&Command Palette...", "workbench.action.showCommands"),
    SEP,
    Spec::Submenu("&&Appearance", APPEARANCE),
    Spec::Submenu("Editor &&Layout", EDITOR_LAYOUT),
    SEP,
    cmd("&&Explorer", "workbench.view.explorer"),
    cmd("&&Search", "workbench.view.search"),
    cmd("Source &&Control", "workbench.view.scm"),
    cmd("&&Run", "workbench.view.debug"),
    cmd("E&&xtensions", "workbench.view.extensions"),
    SEP,
    cmd("&&Problems", "workbench.actions.view.problems"),
    cmd("&&Output", "workbench.action.output.toggleOutput"),
    cmd("De&&bug Console", "workbench.debug.action.toggleRepl"),
    cmd("&&Terminal", "workbench.action.terminal.toggleTerminal"),
    SEP,
    Spec::Command { label: "&&Word Wrap", id: "editor.action.toggleWordWrap", when: "canToggleWordWrap", toggled: Some("editorWordWrap") },
];

const APPEARANCE: &[Spec] = &[
    toggle("&&Full Screen", "workbench.action.toggleFullScreen", "isFullscreen"),
    toggle("&&Zen Mode", "workbench.action.toggleZenMode", "inZenMode"),
    toggle("&&Centered Layout", "workbench.action.toggleCenteredLayout", "centeredLayout"),
    SEP,
    toggle("&&Primary Side Bar", "workbench.action.toggleSidebarVisibility", "sideBarVisible"),
    toggle("S&&econdary Side Bar", "workbench.action.toggleAuxiliaryBar", "auxiliaryBarVisible"),
    toggle("S&&tatus Bar", "workbench.action.toggleStatusbarVisibility", "statusBarVisible"),
    toggle("&&Panel", "workbench.action.togglePanel", "panelVisible"),
    SEP,
    cmd("&&Zoom In", "workbench.action.zoomIn"),
    cmd("&&Zoom Out", "workbench.action.zoomOut"),
    cmd("&&Reset Zoom", "workbench.action.zoomReset"),
];

const EDITOR_LAYOUT: &[Spec] = &[
    when("Split &&Right", "workbench.action.splitEditor", "editorIsOpen"),
    when("Split &&Down", "workbench.action.splitEditorDown", "editorIsOpen"),
    when("Split &&Left", "workbench.action.splitEditorLeft", "editorIsOpen"),
    when("Split &&Up", "workbench.action.splitEditorUp", "editorIsOpen"),
    SEP,
    when("&&Single", "workbench.action.editorLayoutSingle", "multipleEditorGroups"),
    when("&&Two Columns", "workbench.action.editorLayoutTwoColumns", "editorIsOpen"),
    when("Two &&Rows", "workbench.action.editorLayoutTwoRows", "editorIsOpen"),
    when("Th&&ree Columns", "workbench.action.editorLayoutThreeColumns", "editorIsOpen"),
    when("&&Grid (2x2)", "workbench.action.editorLayoutTwoByTwoGrid", "editorIsOpen"),
    SEP,
    when("&&Join All Groups", "workbench.action.joinAllGroups", "multipleEditorGroups"),
];

const GO: &[Spec] = &[
    when("&&Back", "workbench.action.navigateBack", "canNavigateBack"),
    when("&&Forward", "workbench.action.navigateForward", "canNavigateForward"),
    when("&&Last Edit Location", "workbench.action.navigateToLastEditLocation", "canNavigateToLastEditLocation"),
    SEP,
    Spec::Submenu("Switch &&Editor", SWITCH_EDITOR),
    Spec::Submenu("Switch &&Group", SWITCH_GROUP),
    SEP,
    cmd("Go to &&File...", "workbench.action.quickOpen"),
    cmd("Go to Symbol in &&Workspace...", "workbench.action.showAllSymbols"),
    SEP,
    when("Go to &&Symbol in Editor...", "workbench.action.gotoSymbol", IN_TEXT_EDITOR),
    when("Go to &&Definition", "editor.action.revealDefinition", IN_FILE_EDITOR),
    when("Go to &&Declaration", "editor.action.revealDeclaration", IN_FILE_EDITOR),
    when("Go to &&Type Definition", "editor.action.goToTypeDefinition", IN_FILE_EDITOR),
    when("Go to &&Implementations", "editor.action.goToImplementation", IN_FILE_EDITOR),
    when("Go to &&References", "editor.action.goToReferences", IN_FILE_EDITOR),
    SEP,
    when("Go to &&Line/Column...", "workbench.action.gotoLine", IN_TEXT_EDITOR),
    when("Go to &&Bracket", "editor.action.jumpToBracket", IN_TEXT_EDITOR),
    SEP,
    cmd("Next &&Problem", "editor.action.marker.nextInFiles"),
    cmd("Previous &&Problem", "editor.action.marker.prevInFiles"),
    SEP,
    when("Next &&Change", "workbench.action.editor.nextChange", IN_FILE_EDITOR),
    when("Previous &&Change", "workbench.action.editor.previousChange", IN_FILE_EDITOR),
];

const SWITCH_EDITOR: &[Spec] = &[
    when("&&Next Editor", "workbench.action.nextEditor", "editorIsOpen"),
    when("&&Previous Editor", "workbench.action.previousEditor", "editorIsOpen"),
];

const SWITCH_GROUP: &[Spec] = &[
    cmd("Group &&1", "workbench.action.focusFirstEditorGroup"),
    when("Group &&2", "workbench.action.focusSecondEditorGroup", "editorIsOpen"),
    SEP,
    when("&&Next Group", "workbench.action.focusNextGroup", "multipleEditorGroups"),
    when("&&Previous Group", "workbench.action.focusPreviousGroup", "multipleEditorGroups"),
];

const RUN: &[Spec] = &[
    when("&&Start Debugging", "workbench.action.debug.start", "!inDebugMode"),
    when("Run &&Without Debugging", "workbench.action.debug.run", "!inDebugMode"),
    when("&&Stop Debugging", "workbench.action.debug.stop", "inDebugMode"),
    when("&&Restart Debugging", "workbench.action.debug.restart", "inDebugMode"),
    SEP,
    cmd("Open &&Configurations", "workbench.action.debug.configure"),
    cmd("A&&dd Configuration...", "debug.addConfiguration"),
    SEP,
    when("Step &&Over", "workbench.action.debug.stepOver", "debugState == 'stopped'"),
    when("Step &&Into", "workbench.action.debug.stepInto", "debugState == 'stopped'"),
    when("Step O&&ut", "workbench.action.debug.stepOut", "debugState == 'stopped'"),
    when("&&Continue", "workbench.action.debug.continue", "debugState == 'stopped'"),
    SEP,
    when("Toggle &&Breakpoint", "editor.debug.action.toggleBreakpoint", IN_FILE_EDITOR),
    SEP,
    when("&&Enable All Breakpoints", "workbench.debug.viewlet.action.enableAllBreakpoints", "breakpointsExist"),
    when("Disable A&&ll Breakpoints", "workbench.debug.viewlet.action.disableAllBreakpoints", "breakpointsExist"),
    when("Remove &&All Breakpoints", "workbench.debug.viewlet.action.removeAllBreakpoints", "breakpointsExist"),
    SEP,
    cmd("&&Install Additional Debuggers...", "debug.installAdditionalDebuggers"),
];

const TERMINAL: &[Spec] = &[
    cmd("&&New Terminal", "workbench.action.terminal.new"),
    SEP,
    cmd("&&Run Task...", "workbench.action.tasks.runTask"),
    cmd("Run &&Build Task...", "workbench.action.tasks.build"),
    when("Run &&Active File", "workbench.action.terminal.runActiveFile", IN_FILE_EDITOR),
    when("Run &&Selected Text", "workbench.action.terminal.runSelectedText", IN_TEXT_EDITOR),
    SEP,
    when("R&&estart Running Task...", "workbench.action.tasks.reRunTask", "taskRunning"),
    when("&&Terminate Task...", "workbench.action.tasks.terminate", "taskRunning"),
    SEP,
    cmd("&&Configure Tasks...", "workbench.action.tasks.configureTaskRunner"),
];

const HELP: &[Spec] = &[
    cmd("Show &&All Commands", "workbench.action.showCommands"),
    cmd("&&Documentation", "workbench.action.openDocumentationUrl"),
    cmd("Show &&Release Notes", "update.showCurrentReleaseNotes"),
    SEP,
    cmd("&&Keyboard Shortcuts", "workbench.action.openGlobalKeybindings"),
    cmd("&&Startup Performance", "perfview.show"),
    SEP,
    cmd("Report &&Issue", "workbench.action.openIssueReporter"),
    cmd("View &&License", "workbench.action.openLicenseUrl"),
    SEP,
    Spec::Update,
    SEP,
    cmd("&&About", "workbench.action.showAboutDialog"),
];

/// The Manage gear's menu (`MenuId.GlobalActivity`).
const MANAGE: &[Spec] = &[
    cmd("Command Palette...", "workbench.action.showCommands"),
    SEP,
    cmd("Settings", "workbench.action.openSettings"),
    cmd("Extensions", "workbench.view.extensions"),
    cmd("Keyboard Shortcuts", "workbench.action.openGlobalKeybindings"),
    SEP,
    Spec::Submenu("Themes", MANAGE_THEMES),
    SEP,
    Spec::Update,
];

const MANAGE_THEMES: &[Spec] = &[
    cmd("Color Theme", "workbench.action.selectTheme"),
    cmd("File Icon Theme", "workbench.action.selectIconTheme"),
];

/// "Reveal in File Explorer" on each platform (`revealFileInOS`).
const REVEAL_IN_OS: &str = if cfg!(windows) {
    "Reveal in File Explorer"
} else if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else {
    "Open Containing Folder"
};

/// `MenuId.ExplorerContext`.
const EXPLORER_CONTEXT: &[Spec] = &[
    cmd("New File...", "explorer.newFile"),
    cmd("New Folder...", "explorer.newFolder"),
    cmd(REVEAL_IN_OS, "revealFileInOS"),
    cmd("Open in Integrated Terminal", "openInTerminal"),
    SEP,
    when("Cut", "filesExplorer.cut", "!explorerResourceIsRoot"),
    when("Copy", "filesExplorer.copy", "!explorerResourceIsRoot"),
    when("Paste", "filesExplorer.paste", "explorerClipboardAvailable"),
    SEP,
    cmd("Copy Path", "copyFilePath"),
    cmd("Copy Relative Path", "copyRelativeFilePath"),
    SEP,
    when("Rename...", "renameFile", "!explorerResourceIsRoot"),
    when("Delete", "moveFileToTrash", "!explorerResourceIsRoot"),
];

/// `MenuId.EditorContext`.
const EDITOR_CONTEXT: &[Spec] = &[
    when("Go to Definition", "editor.action.revealDefinition", IN_FILE_EDITOR),
    when("Go to Declaration", "editor.action.revealDeclaration", IN_FILE_EDITOR),
    when("Go to Type Definition", "editor.action.goToTypeDefinition", IN_FILE_EDITOR),
    when("Go to Implementations", "editor.action.goToImplementation", IN_FILE_EDITOR),
    when("Go to References", "editor.action.goToReferences", IN_FILE_EDITOR),
    SEP,
    when("Find All References", "references-view.findReferences", IN_FILE_EDITOR),
    when("Show Call Hierarchy", "editor.showCallHierarchy", IN_FILE_EDITOR),
    when("Show Type Hierarchy", "editor.showTypeHierarchy", IN_FILE_EDITOR),
    SEP,
    when("Rename Symbol", "editor.action.rename", IN_FILE_EDITOR),
    when("Change All Occurrences", "editor.action.changeAll", IN_TEXT_EDITOR),
    when("Format Document", "editor.action.formatDocument", IN_FILE_EDITOR),
    when("Refactor...", "editor.action.refactor", IN_FILE_EDITOR),
    when("Source Action...", "editor.action.sourceAction", IN_FILE_EDITOR),
    SEP,
    when("Cut", "editor.action.clipboardCutAction", IN_TEXT_EDITOR),
    when("Copy", "editor.action.clipboardCopyAction", IN_TEXT_EDITOR),
    when("Paste", "editor.action.clipboardPasteAction", IN_TEXT_EDITOR),
    SEP,
    cmd("Command Palette...", "workbench.action.showCommands"),
];

/// `MenuId.EditorTitleContext`: the tab that was right-clicked is the active one.
const TAB_CONTEXT: &[Spec] = &[
    cmd("Close", "workbench.action.closeActiveEditor"),
    cmd("Close Others", "workbench.action.closeOtherEditors"),
    cmd("Close to the Right", "workbench.action.closeEditorsToTheRight"),
    cmd("Close Saved", "workbench.action.closeUnmodifiedEditors"),
    cmd("Close All", "workbench.action.closeAllEditors"),
    SEP,
    when("Pin", "workbench.action.pinEditor", "!activeEditorIsPinned"),
    when("Unpin", "workbench.action.unpinEditor", "activeEditorIsPinned"),
    when("Keep Open", "workbench.action.keepEditor", "activeEditorIsPreview"),
    SEP,
    when("Copy Path", "copyFilePath", "activeEditorHasFile"),
    when("Copy Relative Path", "copyRelativeFilePath", "activeEditorHasFile"),
    SEP,
    when(REVEAL_IN_OS, "revealFileInOS", "activeEditorHasFile"),
    when("Reveal in Explorer View", "workbench.files.action.showActiveFileInExplorer", "activeEditorHasFile"),
    SEP,
    when("Split Right", "workbench.action.splitEditor", "editorIsOpen"),
    when("Move into Next Group", "workbench.action.moveEditorToNextGroup", "editorIsOpen"),
    when("Move into Previous Group", "workbench.action.moveEditorToPreviousGroup", "multipleEditorGroups"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMenuKind {
    Editor,
    Explorer,
    Tab,
    /// The Manage gear at the bottom of the activity bar.
    Manage,
}

impl ContextMenuKind {
    fn specs(self) -> &'static [Spec] {
        match self {
            Self::Editor => EDITOR_CONTEXT,
            Self::Explorer => EXPLORER_CONTEXT,
            Self::Tab => TAB_CONTEXT,
            Self::Manage => MANAGE,
        }
    }
}

#[derive(Default)]
pub struct MenubarState {
    /// Index of the open menu.
    open: Option<usize>,
    /// The open context menu and where it was opened.
    context: Option<(Point<Pixels>, ContextMenuKind)>,
    /// Highlighted entry of the open menu.
    selected: Option<usize>,
    /// Highlighted entry of the open submenu; the submenu is the one of `selected`.
    sub_selected: Option<usize>,
    sub_open: bool,
    /// Opened from the keyboard: mnemonics are underlined.
    mnemonics: bool,
    /// `isFullscreen`, updated every frame.
    pub fullscreen: bool,
    /// The button went down on an empty part of the title bar: moving the mouse drags the window.
    drag_armed: bool,
}

impl MenubarState {
    pub fn is_open(&self) -> bool {
        self.open.is_some() || self.context.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Command(&'static str),
    /// Entry of the recent folders / files list.
    Recent(usize),
}

enum Kind {
    Separator,
    Action(Action),
    Submenu(Vec<Entry>),
}

/// A menu entry ready to show.
struct Entry {
    label: String,
    shortcut: String,
    enabled: bool,
    checked: bool,
    kind: Kind,
}

impl Entry {
    fn selectable(&self) -> bool {
        self.enabled && !matches!(self.kind, Kind::Separator)
    }

    fn height(&self) -> f32 {
        if matches!(self.kind, Kind::Separator) { SEPARATOR_PX } else { ROW_PX }
    }
}

fn separator() -> Entry {
    Entry { label: String::new(), shortcut: String::new(), enabled: true, checked: false, kind: Kind::Separator }
}

/// `"Save &&As..."` -> (`"Save As..."`, byte offset of the mnemonic).
fn clean_label(label: &str) -> (String, Option<usize>) {
    let at = label.find("&&").filter(|i| i + 2 < label.len());
    (label.replacen("&&", "", 1), at)
}

fn mnemonic(label: &str) -> Option<char> {
    let (clean, at) = clean_label(label);
    clean[at?..].chars().next().map(|c| c.to_ascii_lowercase())
}

/// Next selectable entry from `from` in direction `step`, wrapping around (`focusNext` / `focusPrevious`).
fn step(entries: &[Entry], from: Option<usize>, forward: bool) -> Option<usize> {
    let n = entries.len();
    let start = match from {
        Some(i) => i,
        None if forward => n.checked_sub(1)?,
        None => 0,
    };
    (1..=n)
        .map(|k| if forward { (start + k) % n } else { (start + n * 2 - k) % n })
        .find(|&i| entries[i].selectable())
}

/// Selectable entries with the mnemonic `key`, the ones after `current` first.
fn mnemonic_targets(entries: &[Entry], key: char, current: Option<usize>) -> Vec<usize> {
    let matching = |i: &usize| entries[*i].selectable() && mnemonic(&entries[*i].label) == Some(key);
    let after = current.map_or(0, |i| i + 1);
    (after..entries.len()).chain(0..after.min(entries.len())).filter(matching).collect()
}

impl SabiWorkbench {
    // ----------------------------------------------------------------------------------------------
    // Model
    // ----------------------------------------------------------------------------------------------

    fn menu_entries(&self, specs: &[Spec]) -> Vec<Entry> {
        let entries: Vec<Entry> = specs
            .iter()
            .filter_map(|spec| Some(match spec {
                Spec::Separator => separator(),
                Spec::Update => {
                    let (label, id, enabled) = self.update_menu_entry()?;
                    Entry {
                        label: label.to_string(),
                        shortcut: String::new(),
                        enabled,
                        checked: false,
                        kind: Kind::Action(Action::Command(id)),
                    }
                }
                Spec::Command { label, id, when, toggled } => Entry {
                    label: (*label).to_string(),
                    shortcut: self.keybindings.label_for_command(id).unwrap_or_default(),
                    enabled: self.context_keys.matches(Some(when)),
                    checked: toggled.is_some_and(|t| self.context_keys.matches(Some(t))),
                    kind: Kind::Action(Action::Command(id)),
                },
                Spec::Submenu(label, specs) => Entry {
                    label: (*label).to_string(),
                    shortcut: String::new(),
                    enabled: true,
                    checked: false,
                    kind: Kind::Submenu(self.menu_entries(specs)),
                },
                Spec::Recent(label) => Entry {
                    label: (*label).to_string(),
                    shortcut: String::new(),
                    enabled: true,
                    checked: false,
                    kind: Kind::Submenu(self.recent_entries()),
                },
            }))
            .collect();
        // An entry left out can leave two separators together, or one at an end.
        let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
        for entry in entries {
            let is_separator = matches!(entry.kind, Kind::Separator);
            if is_separator && out.last().is_none_or(|e| matches!(e.kind, Kind::Separator)) {
                continue;
            }
            out.push(entry);
        }
        if out.last().is_some_and(|e| matches!(e.kind, Kind::Separator)) {
            out.pop();
        }
        out
    }

    /// File > Open Recent (`MenuId.MenubarRecentMenu`): Reopen Closed Editor, folders, files, More..., Clear.
    fn recent_entries(&self) -> Vec<Entry> {
        let mut out = self.menu_entries(&[
            when("&&Reopen Closed Editor", "workbench.action.reopenClosedEditor", "canReopenClosedEditor"),
            SEP,
        ]);
        for folders in [true, false] {
            let group = self.recent_for_menu(folders);
            if group.is_empty() {
                continue;
            }
            out.extend(group.into_iter().map(|(index, path)| Entry {
                // `&&` in a path would read as a mnemonic.
                label: path.replace("&&", "&"),
                shortcut: String::new(),
                enabled: true,
                checked: false,
                kind: Kind::Action(Action::Recent(index)),
            }));
            out.push(separator());
        }
        out.extend(self.menu_entries(&[
            cmd("&&More...", "workbench.action.openRecent"),
            SEP,
            when("&&Clear Recently Opened...", "workbench.action.clearRecentFiles", "recentlyOpened"),
        ]));
        out
    }

    fn open_menu_entries(&self) -> Vec<Entry> {
        if let Some((_, kind)) = self.menubar.context {
            return self.menu_entries(kind.specs());
        }
        self.menubar.open.and_then(|i| MENUS.get(i)).map(|(_, specs)| self.menu_entries(specs)).unwrap_or_default()
    }

    pub(crate) fn menubar_close(&mut self) {
        let MenubarState { fullscreen, drag_armed, .. } = self.menubar;
        self.menubar = MenubarState { fullscreen, drag_armed, ..Default::default() };
        self.explorer.context_resource = None;
    }

    /// Opens a context menu at `position` (window coordinates).
    pub(crate) fn open_context_menu(&mut self, kind: ContextMenuKind, position: Point<Pixels>) {
        let resource = self.explorer.context_resource.take();
        self.menubar_close();
        self.explorer.context_resource = resource;
        self.menubar.context = Some((position, kind));
        self.update_context_keys();
    }

    fn menubar_open(&mut self, index: usize, keyboard: bool) {
        self.menubar_close();
        self.menubar.open = Some(index);
        self.menubar.mnemonics = keyboard;
        if index == 0 {
            self.load_recent_for_menu();
        }
        self.update_context_keys();
        if keyboard {
            self.menubar.selected = step(&self.open_menu_entries(), None, true);
        }
    }

    /// Runs the entry (a submenu opens instead).
    fn menubar_activate(&mut self, entries: &[Entry], index: usize, in_submenu: bool, cx: &mut Context<Self>) {
        let Some(entry) = entries.get(index).filter(|e| e.selectable()) else { return };
        match &entry.kind {
            Kind::Separator => {}
            Kind::Submenu(sub) if !in_submenu => {
                self.menubar.selected = Some(index);
                self.menubar.sub_open = true;
                self.menubar.sub_selected = step(sub, None, true);
            }
            Kind::Submenu(_) => {}
            Kind::Action(action) => {
                let action = *action;
                // The context menu's file or folder is for the command; closing the menu forgets it.
                let resource = self.explorer.context_resource.take();
                self.menubar_close();
                self.explorer.context_resource = resource;
                match action {
                    Action::Command(id) => self.execute_command(id, None, cx),
                    Action::Recent(i) => self.open_recent_from_menu(i, cx),
                }
                self.explorer.context_resource = None;
                self.run_deferred_command(cx);
                self.lsp_sync_all();
            }
        }
    }

    // ----------------------------------------------------------------------------------------------
    // Keyboard
    // ----------------------------------------------------------------------------------------------

    /// Keys for the menu bar; returns whether the key was used (and must not reach anything else).
    pub(crate) fn menubar_key(&mut self, ks: &GpuiKeystroke, cx: &mut Context<Self>) -> bool {
        let m = &ks.modifiers;
        let (ctrl, alt) = (m.control || m.platform, m.alt);
        let key = ks.key.to_ascii_lowercase();
        if !self.menubar.is_open() {
            return self.menubar_mnemonic(&key, ctrl, alt, m.shift, ks);
        }
        let open = self.menubar.open;
        if alt && key == "f4" {
            return false;
        }
        // Alt+letter moves to another menu; any other shortcut closes the menu and runs.
        if alt && open.is_some() && let Some(i) = menu_for_mnemonic(&key) {
            self.menubar_open(i, true);
            return true;
        }
        if ctrl || alt || (key.len() > 1 && key.starts_with('f') && key[1..].chars().all(|c| c.is_ascii_digit())) {
            self.menubar_close();
            return false;
        }
        let entries = self.open_menu_entries();
        let sub = self.menubar.selected.filter(|_| self.menubar.sub_open).and_then(|i| match entries.get(i).map(|e| &e.kind) {
            Some(Kind::Submenu(sub)) => Some(sub),
            _ => None,
        });
        let in_sub = sub.is_some();
        let list: &[Entry] = sub.map_or(&entries, |s| s);
        let current = if in_sub { self.menubar.sub_selected } else { self.menubar.selected };
        let is_submenu = |i: Option<usize>| i.and_then(|i| list.get(i)).is_some_and(|e| matches!(e.kind, Kind::Submenu(_)));
        match key.as_str() {
            "escape" | "left" if in_sub => {
                self.menubar.sub_open = false;
                self.menubar.sub_selected = None;
            }
            "escape" => self.menubar_close(),
            "down" | "up" | "home" | "end" | "tab" => {
                let next = match key.as_str() {
                    "home" => step(list, None, true),
                    "end" => step(list, None, false),
                    _ => step(list, current, key == "down" || (key == "tab" && !m.shift)),
                };
                *(if in_sub { &mut self.menubar.sub_selected } else { &mut self.menubar.selected }) = next;
            }
            "right" if !in_sub && is_submenu(current) => self.menubar_activate(list, current.unwrap_or(0), false, cx),
            "left" | "right" => {
                if let Some(open) = open {
                    let n = MENUS.len();
                    self.menubar_open(if key == "right" { (open + 1) % n } else { (open + n - 1) % n }, true);
                }
            }
            "enter" | "space" => {
                if let Some(i) = current {
                    self.menubar_activate(list, i, in_sub, cx);
                }
            }
            k => {
                let mut chars = k.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    match &mnemonic_targets(list, c, current)[..] {
                        [] => {}
                        [i] => self.menubar_activate(list, *i, in_sub, cx),
                        // Shared mnemonic: the key goes from one entry to the next.
                        [i, ..] => *(if in_sub { &mut self.menubar.sub_selected } else { &mut self.menubar.selected }) = Some(*i),
                    }
                }
            }
        }
        true
    }

    /// Alt+F, Alt+E...: opens a menu, unless the key is bound to a command or the terminal has the focus
    /// (`terminal.integrated.allowMnemonics` is off).
    fn menubar_mnemonic(&mut self, key: &str, ctrl: bool, alt: bool, shift: bool, ks: &GpuiKeystroke) -> bool {
        if !alt || ctrl || shift || ks.modifiers.function {
            return false;
        }
        let Some(index) = menu_for_mnemonic(key) else { return false };
        if self.input_focus == InputFocus::Terminal && !self.quick_input_open {
            return false;
        }
        self.update_context_keys();
        let stroke = Keystroke { ctrl: false, shift: false, alt: true, meta: false, key: key.to_string() };
        if self.keybindings.has_pending_chord() || self.keybindings.is_bound(&stroke, &self.context_keys) {
            return false;
        }
        self.menubar_open(index, true);
        true
    }

    // ----------------------------------------------------------------------------------------------
    // Rendering
    // ----------------------------------------------------------------------------------------------

    /// The menu titles; the open menu hangs from its title, drawn above everything else.
    pub(crate) fn render_menubar(&self, title_fg: Rgba, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.menubar.is_open() {
            self.update_context_keys();
        }
        MENUS
            .iter()
            .enumerate()
            .map(|(index, (label, specs))| {
                let is_open = self.menubar.open == Some(index);
                let popup = is_open.then(|| {
                    let entries = self.menu_entries(specs);
                    div().absolute().left_0().top(px(24.0)).child(
                        deferred(anchored().snap_to_window_with_margin(px(4.0)).child(self.render_menu(&entries, cx))).with_priority(1),
                    )
                });
                div()
                    .id(("menubar-title", index))
                    .relative()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .text_size(px(13.0))
                    .text_color(title_fg)
                    .when(is_open, |d| d.bg(tca(0xFFFFFF1F)))
                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.menubar.open == Some(index) {
                                this.menubar_close();
                            } else {
                                this.menubar_open(index, false);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        // With a menu open, pointing at another title shows its menu.
                        if *hovered && this.menubar.open.is_some_and(|open| open != index) {
                            this.menubar_open(index, false);
                            cx.notify();
                        }
                    }))
                    .child(self.menu_label(label))
                    .children(popup)
                    .into_any_element()
            })
            .collect()
    }

    /// Empty part of the title bar (`titlebar-drag-region`): drags the window, and a double click maximizes or
    /// restores it. Windows does both itself for a `Drag` area; elsewhere the window manager is asked to.
    pub(crate) fn render_title_drag_area(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex_1()
            .min_w(px(24.0))
            .h_full()
            .window_control_area(WindowControlArea::Drag)
            // Not a click on the workbench behind it: that takes the focus and prevents the default action, which
            // is the drag.
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    if this.menubar.is_open() {
                        this.menubar_close();
                        cx.notify();
                    }
                    this.menubar.drag_armed = ev.click_count == 1;
                    if ev.click_count == 2 && cfg!(target_os = "macos") {
                        window.titlebar_double_click();
                    } else if ev.click_count == 2 && !cfg!(windows) {
                        window.zoom_window();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, _| {
                if std::mem::take(&mut this.menubar.drag_armed) && ev.pressed_button == Some(MouseButton::Left) {
                    window.start_window_move();
                }
            }))
    }

    /// The strip along the top edge that resizes the window. Windows has no frame there (the title bar is
    /// ours), and like the drag area it must not reach the workbench behind it.
    pub(crate) fn render_top_resize_edge(&self, window: &Window) -> Option<gpui::Div> {
        let resizable = cfg!(windows) && !window.is_maximized() && !window.is_fullscreen();
        resizable.then(|| div().absolute().top_0().left_0().right_0().h(px(4.0)).occlude())
    }

    /// The open context menu, at the mouse, drawn above everything else.
    pub(crate) fn render_context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (position, kind) = self.menubar.context?;
        self.update_context_keys();
        let entries = self.menu_entries(kind.specs());
        let menu = anchored().position(position).snap_to_window_with_margin(px(4.0)).child(self.render_menu(&entries, cx));
        Some(deferred(menu).with_priority(1).into_any_element())
    }

    /// Covers the window below the title bar (all of it for a context menu) while a menu is open: a click
    /// there only closes the menu.
    pub(crate) fn render_menubar_backdrop(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let top = if self.menubar.context.is_some() { 0.0 } else { vscode_layout::TITLE_BAR_HEIGHT_PX };
        self.menubar.is_open().then(|| {
            div()
                .absolute()
                .top(px(top))
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.menubar_close();
                    cx.stop_propagation();
                    cx.notify();
                }))
        })
    }

    fn menu_label(&self, label: &str) -> AnyElement {
        let (clean, at) = clean_label(label);
        match at.filter(|_| self.menubar.mnemonics) {
            Some(at) => {
                let len = clean[at..].chars().next().map_or(0, char::len_utf8);
                let underline = HighlightStyle {
                    underline: Some(UnderlineStyle { thickness: px(1.0), color: None, wavy: false }),
                    ..Default::default()
                };
                StyledText::new(clean).with_highlights([(at..at + len, underline)]).into_any_element()
            }
            None => SharedString::from(clean).into_any_element(),
        }
    }

    /// The open menu with, next to it, the submenu of its highlighted entry.
    fn render_menu(&self, entries: &[Entry], cx: &mut Context<Self>) -> gpui::Div {
        let selected = self.menubar.selected;
        let submenu = selected.filter(|_| self.menubar.sub_open).and_then(|i| match &entries.get(i)?.kind {
            Kind::Submenu(sub) => Some((entries[..i].iter().map(Entry::height).sum::<f32>(), sub)),
            _ => None,
        });
        div()
            .relative()
            .child(self.render_menu_panel(entries, selected, false, cx))
            .children(submenu.map(|(top, sub)| {
                div()
                    .absolute()
                    .left_full()
                    .top(px(top))
                    .child(self.render_menu_panel(sub, self.menubar.sub_selected, true, cx))
            }))
    }

    fn render_menu_panel(&self, entries: &[Entry], selected: Option<usize>, sub: bool, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .min_w(px(if sub { 200.0 } else { 250.0 }))
            .py(px(4.0))
            .font_family(UI_FONT)
            .text_size(px(13.0))
            .whitespace_nowrap()
            .bg(tk("menu.background", 0x1F1F1F))
            .border_1()
            .border_color(tk("menu.border", 0x454545))
            .rounded(px(4.0))
            .shadow_lg()
            .flex()
            .flex_col()
            .occlude()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(entries.iter().enumerate().map(|(i, e)| self.render_menu_row(i, e, selected == Some(i), sub, cx)))
    }

    fn render_menu_row(&self, index: usize, entry: &Entry, selected: bool, sub: bool, cx: &mut Context<Self>) -> AnyElement {
        if matches!(entry.kind, Kind::Separator) {
            return div()
                .my(px((SEPARATOR_PX - 1.0) / 2.0))
                .h(px(1.0))
                .flex_shrink_0()
                .bg(tk("menu.separatorBackground", 0x454545))
                .into_any_element();
        }
        let enabled = entry.enabled;
        let is_submenu = matches!(entry.kind, Kind::Submenu(_));
        let foreground = match (enabled, selected) {
            (false, _) => tk("disabledForeground", 0x6E6E6E),
            (true, true) => tk("menu.selectionForeground", 0xFFFFFF),
            (true, false) => tk("menu.foreground", 0xCCCCCC),
        };
        let detail = match (enabled, selected) {
            (true, false) => tk("descriptionForeground", 0x9D9D9D),
            _ => foreground,
        };
        div()
            .id((if sub { "menubar-sub-entry" } else { "menubar-entry" }, index))
            .h(px(ROW_PX))
            .mx(px(4.0))
            .pr(px(if is_submenu { 6.0 } else { 14.0 }))
            .rounded(px(4.0))
            .flex()
            .flex_row()
            .items_center()
            .text_color(foreground)
            .when(selected && enabled, |d| d.bg(tk("menu.selectionBackground", 0x0078D4)))
            .when(enabled, |d| d.cursor_pointer())
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if !*hovered || !this.menubar.is_open() {
                    return;
                }
                if sub {
                    this.menubar.sub_selected = enabled.then_some(index);
                } else if this.menubar.selected != Some(index) || this.menubar.sub_open != is_submenu {
                    this.menubar.selected = enabled.then_some(index);
                    this.menubar.sub_open = is_submenu;
                    this.menubar.sub_selected = None;
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    let entries = this.open_menu_entries();
                    let parent = this.menubar.selected.and_then(|i| entries.get(i));
                    match parent.map(|p| &p.kind) {
                        Some(Kind::Submenu(list)) if sub => this.menubar_activate(list, index, true, cx),
                        _ if !sub => this.menubar_activate(&entries, index, false, cx),
                        _ => {}
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(px(26.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .children(entry.checked.then(|| codicon(codicons::CHECK, 14.0))),
            )
            .child(div().flex_1().child(self.menu_label(&entry.label)))
            .child(if is_submenu {
                div().pl(px(24.0)).child(codicon(codicons::CHEVRON_RIGHT, 14.0))
            } else {
                div()
                    .pl(px(32.0))
                    .text_size(px(12.0))
                    .text_color(detail)
                    .child(SharedString::from(entry.shortcut.clone()))
            })
            .into_any_element()
    }
}

/// Menu whose title has the mnemonic `key`.
fn menu_for_mnemonic(key: &str) -> Option<usize> {
    let mut chars = key.chars();
    let (c, None) = (chars.next()?, chars.next()) else { return None };
    MENUS.iter().position(|(label, _)| mnemonic(label) == Some(c.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands(specs: &'static [Spec], out: &mut Vec<(&'static str, &'static str)>) {
        for s in specs {
            match s {
                Spec::Command { id, label, .. } => out.push((label, id)),
                Spec::Submenu(_, sub) => commands(sub, out),
                Spec::Separator | Spec::Recent(_) | Spec::Update => {}
            }
        }
    }

    #[test]
    fn mnemonics() {
        assert_eq!(clean_label("Save &&As..."), ("Save As...".into(), Some(5)));
        assert_eq!(clean_label("Replace in Files"), ("Replace in Files".into(), None));
        assert_eq!(mnemonic("Save A&&ll"), Some('l'));
        let titles: String = MENUS.iter().filter_map(|(l, _)| mnemonic(l)).collect();
        assert_eq!(titles, "fesvgrth");
        assert_eq!(menu_for_mnemonic("g"), Some(4));
        assert_eq!(menu_for_mnemonic("z"), None);
        assert_eq!(menu_for_mnemonic("f4"), None);
    }

    /// Every entry runs a command the workbench has (so no menu entry is dead), and no menu starts, ends or
    /// doubles up with a separator.
    #[test]
    fn every_entry_has_a_command() {
        let source = [
            include_str!("lib.rs"),
            include_str!("files_view.rs"),
            include_str!("menu_commands.rs"),
            include_str!("explorer_view.rs"),
            include_str!("view_options.rs"),
            include_str!("update_view.rs"),
        ]
        .concat();
        let contexts = [
            ("Explorer context", EXPLORER_CONTEXT),
            ("Editor context", EDITOR_CONTEXT),
            ("Tab context", TAB_CONTEXT),
            ("Manage", MANAGE),
        ];
        for (title, specs) in MENUS.iter().copied().chain(contexts) {
            let mut list = Vec::new();
            commands(specs, &mut list);
            assert!(!list.is_empty(), "{title} is empty");
            for (label, id) in list {
                // A match arm (`"id" =>`, `"id" | ...`) handles it.
                let handled = source.lines().any(|l| {
                    let l = l.trim_start();
                    l.contains(&format!("\"{id}\"")) && (l.contains("=>") || l.starts_with('|') || l.ends_with('|'))
                });
                assert!(handled, "{label} runs {id}, which no command handles");
            }
            let separators: Vec<bool> = specs.iter().map(|s| matches!(s, Spec::Separator)).collect();
            assert!(!separators.windows(2).any(|w| w[0] && w[1]), "{title}: double separator");
            assert!(!separators[0] && !separators[separators.len() - 1], "{title}: separator at the edge");
        }
    }

    #[test]
    fn arrow_keys_skip_separators_and_disabled_entries() {
        let entry = |enabled: bool| Entry {
            label: "x".into(),
            shortcut: String::new(),
            enabled,
            checked: false,
            kind: Kind::Action(Action::Command("x")),
        };
        let labelled = |label: &str| Entry { label: label.into(), ..entry(true) };
        let menu = vec![labelled("&&Last"), labelled("&&Back"), labelled("Go to &&Line")];
        assert_eq!(mnemonic_targets(&menu, 'b', Some(1)), [1]);
        assert_eq!(mnemonic_targets(&menu, 'l', None), [0, 2]);
        assert_eq!(mnemonic_targets(&menu, 'l', Some(0)), [2, 0]);
        assert_eq!(mnemonic_targets(&menu, 'l', Some(2)), [0, 2]);
        assert!(mnemonic_targets(&menu, 'z', None).is_empty());
        let list = vec![entry(false), entry(true), separator(), entry(false), entry(true)];
        assert_eq!(step(&list, None, true), Some(1));
        assert_eq!(step(&list, Some(1), true), Some(4));
        assert_eq!(step(&list, Some(4), true), Some(1), "wraps");
        assert_eq!(step(&list, None, false), Some(4));
        assert_eq!(step(&list, Some(1), false), Some(4), "wraps");
        assert_eq!(step(&[], None, true), None);
        assert_eq!(step(&[entry(false)], None, true), None);
    }
}
