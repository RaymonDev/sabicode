//! GPUI-powered 1:1 VS Code Desktop Workbench UI (`crates/sabicode-ui`).
//! Ported directly from `reference/vscode/src/vs/workbench/browser/parts/{titlebar,activitybar,sidebar,editor,panel,statusbar}`,
//! `reference/vscode/src/vs/workbench/contrib/search/browser/media/searchview.css`,
//! `reference/vscode/src/vs/platform/quickinput/browser/media/quickInput.css`, and
//! `reference/vscode/src/vs/editor/contrib/find/browser/findWidget.css`:
//! - Uses `WindowOptions { titlebar: None, .. }` for a borderless custom 35px VS Code Titlebar + Windows caption controls
//! - Loads official `assets/fonts/codicon.ttf` (`"codicon"`) & `assets/fonts/seti.ttf` (`"seti"`) into GPUI's text system
//! - Renders authentic Codicon vector glyphs (`codiconsLibrary.ts`) and Seti file icons (`vs-seti-icon-theme.json`)
//! - Implements Phase 2 Search & Replace Viewlet (`searchview.css`), Quick Input (`Ctrl+P` / `Ctrl+Shift+P`, `quickInput.css`),
//!   In-Editor Find Widget (`Ctrl+F`, `findWidget.css`), Side-by-Side Split Editor Groups (`Ctrl+\`), and Empty Editor Watermark (the SabiCode torii letterpress)

use palette::{tc, tca, tk};
use gpui::{
    AnyElement, App, Application, AssetSource, Bounds, Context, FocusHandle, Focusable,
    Keystroke as GpuiKeystroke, MouseButton, Result as GpuiResult, ScrollWheelEvent, SharedString,
    UniformListScrollHandle, Window, WindowBounds, WindowOptions, canvas, div, prelude::*, px,
    rgb, rgba, size, svg, uniform_list,
};
use sabicode_buffer::TextEdit;
use sabicode_core::{
    CommandRegistry, ConfigTarget, ConfigurationService, ContextKeyService, KeybindingService,
    KeymatchResult, Keystroke as CoreKeystroke, paths, score_fuzzy, score_item_fuzzy,
};
use sabicode_lsp::{DiagnosticMarker, DiagnosticSeverity};
use sabicode_lsp::client::{LspEvent, LspManager, LspTextEdit};
use sabicode_editor::{EditorTab, SpecialTab, Squiggle};
use sabicode_fs::{TreeRow, build_visible_tree_rows};
use sabicode_git::{
    GitRepositoryState, git_commit, git_discard_file, git_show_head_file, git_stage_all,
    git_stage_file, git_unstage_all, git_unstage_file, query_repository_state,
};
use sabicode_lsp::{
    CompletionItem, HoverInfo, LspIntelligenceEngine, WorkspaceSymbol, extract_document_symbols,
};
use sabicode_search::{
    PatternInfo, QuickOpenFileMatch, TextSearchQuery, WorkspaceFileEntry, WorkspaceSearchResult,
    quick_open_files, replace_all_in_workspace,
};
use sabicode_syntax::SyntaxRegistry;
use sabicode_terminal::{ShellProfile, TerminalService};
use sabicode_theme::{FileIconTheme, Rgba, SetiIconTheme, VsCodeTheme, codicons, vscode_layout};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod debug_view;
mod diff_view;
mod explorer_view;
mod files_view;
mod git_actions;
mod ime;
mod markdown_preview;
mod media_view;
mod menu_commands;
mod menubar;
mod merge_view;
mod minimap_view;
mod nav_history;
mod palette;
pub mod perf;
mod tasks_view;
mod text_input;
mod editor_grid;
mod editor_mouse;
mod exthost_features;
mod lang_features;
mod lang_extra;
mod hierarchy_view;
mod layout_aux;
mod webview_view;
mod view_options;
mod update_view;
mod settings_editor;
mod keybindings_editor;
mod status_pickers;
mod timeline_view;
mod workspace_roots;
mod remote_view;
mod exthost_view;
mod extensions_view;

static CODICON_TTF: &[u8] = include_bytes!("../../../assets/fonts/codicon.ttf");
static SETI_TTF: &[u8] = include_bytes!("../../../assets/fonts/seti.ttf");
/// Brand typefaces (SIL OFL, `assets/fonts/OFL-*.txt`): IBM Plex Sans for the interface, IBM Plex Mono for code,
/// Shippori Mincho (subset to Latin + the brand kanji) for display headlines.
static BRAND_FONTS: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/IBMPlexSans-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-Medium.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexSans-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Regular.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-Medium.ttf"),
    include_bytes!("../../../assets/fonts/IBMPlexMono-SemiBold.ttf"),
    include_bytes!("../../../assets/fonts/ShipporiMincho-SemiBold.ttf"),
];
/// Brand type stacks (`sans`, `mono`, `display` in the brand manual).
pub(crate) const UI_FONT: &str = "IBM Plex Sans";
pub(crate) const MONO_FONT: &str = "IBM Plex Mono";
pub(crate) const DISPLAY_FONT: &str = "Shippori Mincho";

struct SabiAssets {
    base_dir: PathBuf,
}

impl AssetSource for SabiAssets {
    fn load(&self, path: &str) -> GpuiResult<Option<Cow<'static, [u8]>>> {
        let full = self.base_dir.join(path);
        match fs::read(full) {
            Ok(bytes) => Ok(Some(Cow::Owned(bytes))),
            Err(_) => Ok(None),
        }
    }

    fn list(&self, path: &str) -> GpuiResult<Vec<SharedString>> {
        let full = self.base_dir.join(path);
        let Ok(rd) = fs::read_dir(full) else {
            return Ok(Vec::new());
        };
        Ok(rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok().map(SharedString::from))
            .collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityView {
    Explorer,
    Search,
    SourceControl,
    RunAndDebug,
    Extensions,
    /// A view container contributed by an extension (`contributes.viewsContainers.activitybar`).
    Contributed(u16),
    /// Call / type hierarchy (VS Code's References view), shown once used.
    References,
}

impl ActivityView {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Explorer => "EXPLORER",
            Self::Search => "SEARCH",
            Self::SourceControl => "SOURCE CONTROL",
            Self::RunAndDebug => "RUN AND DEBUG",
            Self::Extensions => "EXTENSIONS: MARKETPLACE",
            Self::References => "REFERENCES",
            Self::Contributed(_) => "EXTENSION",
        }
    }

    pub const fn codicon(self) -> &'static str {
        match self {
            Self::Explorer => codicons::FILES,
            Self::Search => codicons::SEARCH,
            Self::SourceControl => codicons::SOURCE_CONTROL,
            Self::RunAndDebug => codicons::DEBUG_ALT,
            Self::Extensions | Self::Contributed(_) => codicons::EXTENSIONS,
            Self::References => codicons::REFERENCES,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTab {
    Problems,
    Output,
    DebugConsole,
    Terminal,
    Ports,
}

impl PanelTab {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Problems => "PROBLEMS",
            Self::Output => "OUTPUT",
            Self::DebugConsole => "DEBUG CONSOLE",
            Self::Terminal => "TERMINAL",
            Self::Ports => "PORTS",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SashKind {
    Sidebar,
    SecondarySidebar,
    Panel,
    Split,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SashDrag {
    pub kind: SashKind,
    pub start_pos: f32,
    pub start_val: f32,
}

/// Active tab drag-to-reorder, cross-group move, or edge-drop split state.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TabDrag {
    pub from_group: usize,
    pub from_idx: usize,
    pub over_group: Option<usize>,
    pub over_idx: Option<usize>,
    pub drop_zone: Option<(usize, editor_grid::DropZone)>,
    pub moved: bool,
}

enum SearchRow {
    File(usize),
    Match(usize, usize),
}

/// Identifies which text field currently receives typed characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputFocus {
    Editor,
    QuickInput,
    SearchQuery,
    SearchReplace,
    SearchInclude,
    SearchExclude,
    EditorFind,
    EditorReplace,
    ScmCommitMessage,
    Terminal,
    ExtensionsSearch,
    DebugConsole,
    DebugWatch,
    /// The Explorer's file tree (a list: arrows, F2, Delete).
    Explorer,
    /// The Explorer's New File / New Folder / Rename input.
    ExplorerInput,
    /// The Settings editor's search box.
    SettingsSearch,
    /// A number or text setting in the Settings editor.
    SettingsValue,
    /// The integrated terminal's Find bar.
    TerminalFind,
    /// The Keyboard Shortcuts editor's search box.
    KeybindingsSearch,
    /// The Keyboard Shortcuts editor's inline `when` input.
    KeybindingsWhen,
    /// The PORTS panel's inline port forwarding input (`3000` or `8080:3000`).
    PortForwardInput,
}

#[derive(Debug, Clone)]
pub struct PaletteCommandEntry {
    pub id: String,
    pub category: String,
    pub title: String,
    /// Label of the effective keybinding (from the `KeybindingService`, so user overrides show up).
    pub keybinding: String,
}

/// Commands implemented by the workbench: `(id, category, title)`. They are registered in the
/// `CommandRegistry` (the Command Palette's source); their shortcuts come from the `KeybindingService`
/// (VS Code defaults + the user's `keybindings.json`).
pub const WORKBENCH_COMMANDS: &[(&str, &str, &str)] = &[
    ("workbench.action.quickOpen", "Go", "Go to File..."),
    ("workbench.action.showCommands", "View", "Show All Commands"),
    ("workbench.action.gotoSymbol", "Go", "Go to Symbol in Editor..."),
    ("workbench.action.findInFiles", "Search", "Find in Files"),
    ("workbench.action.replaceInFiles", "Search", "Replace in Files"),
    ("workbench.view.explorer", "View", "Show Explorer"),
    ("workbench.view.scm", "View", "Show Source Control"),
    ("workbench.view.extensions", "View", "Show Extensions"),
    ("workbench.actions.view.problems", "View", "Focus Problems (Errors, Warnings, Infos)"),
    ("workbench.action.toggleSidebarVisibility", "View", "Toggle Primary Side Bar Visibility"),
    ("workbench.action.toggleAuxiliaryBar", "View", "Toggle Secondary Side Bar Visibility"),
    ("workbench.action.closeAuxiliaryBar", "View", "Hide Secondary Side Bar"),
    ("workbench.action.toggleZenMode", "View", "Toggle Zen Mode"),
    ("workbench.action.toggleCenteredLayout", "View", "Toggle Centered Layout"),
    ("timeline.refresh", "Timeline", "Refresh Timeline"),
    ("workbench.action.togglePanel", "View", "Toggle Panel Visibility"),
    ("workbench.action.splitEditor", "View", "Split Editor"),
    ("workbench.action.closeActiveEditor", "View", "Close Editor"),
    ("workbench.action.nextEditor", "View", "Open Next Editor"),
    ("workbench.action.previousEditor", "View", "Open Previous Editor"),
    ("workbench.action.files.save", "File", "Save"),
    ("workbench.action.files.saveAs", "File", "Save As..."),
    ("workbench.action.files.saveAll", "File", "Save All"),
    ("workbench.action.files.newUntitledFile", "File", "New Untitled Text File"),
    ("workbench.action.files.openFile", "File", "Open File..."),
    ("workbench.action.files.openFolder", "File", "Open Folder..."),
    ("workbench.action.openWorkspace", "File", "Open Workspace from File..."),
    ("workbench.action.addRootFolder", "Workspaces", "Add Folder to Workspace..."),
    ("workbench.action.removeRootFolder", "Workspaces", "Remove Folder from Workspace..."),
    ("workbench.action.saveWorkspaceAs", "File", "Save Workspace As..."),
    ("workbench.action.remote.showMenu", "Remote", "Open a Remote Window..."),
    ("workbench.action.remote.close", "Remote", "Close Remote Connection"),
    ("remote.tunnel.forwardInline", "Ports", "Forward a Port"),
    ("remote.tunnel.scan", "Ports", "Scan Listening Ports"),
    ("workbench.action.openRecent", "File", "Open Recent..."),
    ("workbench.action.newWindow", "", "New Window"),
    ("workbench.action.closeWindow", "", "Close Window"),
    ("workbench.action.quit", "File", "Exit"),
    ("workbench.action.files.revert", "File", "Revert File"),
    ("workbench.action.files.compareActiveFileWithSaved", "File", "Compare Active File with Saved"),
    ("workbench.action.toggleAutoSave", "File", "Toggle Auto Save"),
    ("workbench.action.terminal.copySelection", "Terminal", "Copy Selection"),
    ("workbench.action.clearRecentFiles", "File", "Clear Recently Opened..."),
    ("workbench.action.reopenClosedEditor", "View", "Reopen Closed Editor"),
    ("workbench.view.search", "View", "Show Search"),
    ("workbench.view.debug", "View", "Show Run and Debug"),
    ("workbench.action.output.toggleOutput", "View", "Toggle Output"),
    ("workbench.debug.action.toggleRepl", "View", "Debug Console"),
    ("workbench.action.toggleFullScreen", "View", "Toggle Full Screen"),
    ("editor.action.toggleWordWrap", "View", "Toggle Word Wrap"),
    ("workbench.action.zoomIn", "View", "Zoom In"),
    ("workbench.action.zoomOut", "View", "Zoom Out"),
    ("workbench.action.zoomReset", "View", "Reset Zoom"),
    ("editor.action.fontZoomIn", "", "Increase Editor Font Size"),
    ("editor.action.fontZoomOut", "", "Decrease Editor Font Size"),
    ("editor.action.fontZoomReset", "", "Reset Editor Font Size"),
    ("update.checkForUpdate", "", "Check for Updates..."),
    ("workbench.action.openSettings", "Preferences", "Open Settings (UI)"),
    ("workbench.action.openWorkspaceSettings", "Preferences", "Open Workspace Settings"),
    ("update.downloadUpdate", "", "Download Update"),
    ("workbench.action.toggleStatusbarVisibility", "View", "Toggle Status Bar Visibility"),
    ("workbench.action.editorLayoutSingle", "View", "Single Column Editor Layout"),
    ("workbench.action.editorLayoutTwoColumns", "View", "Two Columns Editor Layout"),
    ("workbench.action.editorLayoutTwoRows", "View", "Two Rows Editor Layout"),
    ("workbench.action.editorLayoutThreeColumns", "View", "Three Columns Editor Layout"),
    ("workbench.action.editorLayoutTwoByTwoGrid", "View", "2x2 Grid Editor Layout"),
    ("workbench.action.splitEditorDown", "View", "Split Editor Down"),
    ("workbench.action.splitEditorUp", "View", "Split Editor Up"),
    ("workbench.action.splitEditorLeft", "View", "Split Editor Left"),
    ("workbench.action.joinAllGroups", "View", "Join All Editor Groups"),
    ("workbench.action.focusFirstEditorGroup", "View", "Focus First Editor Group"),
    ("workbench.action.focusSecondEditorGroup", "View", "Focus Second Editor Group"),
    ("workbench.action.focusThirdEditorGroup", "View", "Focus Third Editor Group"),
    ("workbench.action.focusFourthEditorGroup", "View", "Focus Fourth Editor Group"),
    ("workbench.action.focusFifthEditorGroup", "View", "Focus Fifth Editor Group"),
    ("workbench.action.focusSixthEditorGroup", "View", "Focus Sixth Editor Group"),
    ("workbench.action.focusSeventhEditorGroup", "View", "Focus Seventh Editor Group"),
    ("workbench.action.focusEighthEditorGroup", "View", "Focus Eighth Editor Group"),
    ("workbench.action.focusNextGroup", "View", "Focus Next Editor Group"),
    ("workbench.action.focusPreviousGroup", "View", "Focus Previous Editor Group"),
    ("workbench.action.navigateBack", "Go", "Go Back"),
    ("workbench.action.navigateForward", "Go", "Go Forward"),
    ("workbench.action.navigateToLastEditLocation", "Go", "Go to Last Edit Location"),
    ("workbench.action.showAllSymbols", "Go", "Go to Symbol in Workspace..."),
    ("workbench.action.gotoLine", "Go", "Go to Line/Column..."),
    ("workbench.action.editor.nextChange", "Go", "Go to Next Change"),
    ("workbench.action.editor.previousChange", "Go", "Go to Previous Change"),
    ("workbench.action.selectTheme", "Preferences", "Color Theme"),
    ("workbench.action.selectIconTheme", "Preferences", "File Icon Theme"),
    ("markdown.showPreview", "Markdown", "Open Preview"),
    ("markdown.showPreviewToSide", "Markdown", "Open Preview to the Side"),
    ("markdown.showSource", "Markdown", "Show Source"),
    ("merge-conflict.next", "Merge Conflict", "Next Conflict"),
    ("merge-conflict.previous", "Merge Conflict", "Previous Conflict"),
    ("merge-conflict.accept.current", "Merge Conflict", "Accept Current"),
    ("merge-conflict.accept.incoming", "Merge Conflict", "Accept Incoming"),
    ("merge-conflict.accept.both", "Merge Conflict", "Accept Both"),
    ("merge-conflict.accept.all-current", "Merge Conflict", "Accept All Current"),
    ("merge-conflict.accept.all-incoming", "Merge Conflict", "Accept All Incoming"),
    ("merge-conflict.accept.all-both", "Merge Conflict", "Accept All Both"),
    ("merge.openOnConflict", "Merge Editor", "Open in Merge Editor"),
    ("imagePreview.zoomIn", "Image Preview", "Zoom In"),
    ("imagePreview.zoomOut", "Image Preview", "Zoom Out"),
    ("imagePreview.reopenAsText", "Image Preview", "Reopen as Text"),
    ("imagePreview.reopenAsPreview", "Image Preview", "Reopen as Image Preview"),
    ("editor.emmet.action.expandAbbreviation", "Emmet", "Expand Abbreviation"),
    ("editor.emmet.action.wrapWithAbbreviation", "Emmet", "Wrap with Abbreviation"),
    ("editor.emmet.action.balanceOut", "Emmet", "Balance (outward)"),
    ("editor.emmet.action.removeTag", "Emmet", "Remove Tag"),
    ("workbench.action.terminal.runActiveFile", "Terminal", "Run Active File In Active Terminal"),
    ("workbench.action.terminal.runSelectedText", "Terminal", "Run Selected Text In Active Terminal"),
    ("workbench.action.openDocumentationUrl", "Help", "Documentation"),
    ("update.showCurrentReleaseNotes", "Help", "Show Release Notes"),
    ("workbench.action.openIssueReporter", "Help", "Report Issue..."),
    ("workbench.action.openLicenseUrl", "Help", "View License"),
    ("workbench.action.showAboutDialog", "Help", "About"),
    ("workbench.action.terminal.new", "Terminal", "Create New Terminal"),
    ("workbench.action.terminal.split", "Terminal", "Split Terminal"),
    ("workbench.action.terminal.focusNextPane", "Terminal", "Focus Next Terminal in Terminal Group"),
    ("workbench.action.terminal.focusPreviousPane", "Terminal", "Focus Previous Terminal in Terminal Group"),
    ("workbench.action.terminal.newWithProfile", "Terminal", "Create New Terminal (With Profile)"),
    ("workbench.action.terminal.toggleTerminal", "Terminal", "Toggle Terminal"),
    ("workbench.action.terminal.kill", "Terminal", "Kill the Active Terminal Instance"),
    ("workbench.action.terminal.focusFind", "Terminal", "Focus Find"),
    ("workbench.action.terminal.hideFind", "Terminal", "Hide Find"),
    ("workbench.action.terminal.findNext", "Terminal", "Find Next"),
    ("workbench.action.terminal.findPrevious", "Terminal", "Find Previous"),
    ("workbench.action.openGlobalKeybindings", "Preferences", "Open Keyboard Shortcuts"),
    ("workbench.action.openGlobalKeybindingsFile", "Preferences", "Open Keyboard Shortcuts (JSON)"),
    ("workbench.action.openSettingsJson", "Preferences", "Open User Settings (JSON)"),
    ("workbench.action.openWorkspaceSettingsFile", "Preferences", "Open Workspace Settings (JSON)"),
    ("actions.find", "Edit", "Find"),
    ("undo", "Edit", "Undo"),
    ("redo", "Edit", "Redo"),
    ("editor.action.clipboardCopyAction", "Edit", "Copy"),
    ("editor.action.clipboardCutAction", "Edit", "Cut"),
    ("editor.action.clipboardPasteAction", "Edit", "Paste"),
    ("editor.action.selectAll", "Selection", "Select All"),
    ("editor.action.commentLine", "Edit", "Toggle Line Comment"),
    ("editor.action.addSelectionToNextFindMatch", "Selection", "Add Selection To Next Find Match"),
    ("editor.action.addSelectionToPreviousFindMatch", "Selection", "Add Selection to Previous Find Match"),
    ("editor.action.selectHighlights", "Selection", "Select All Occurrences of Find Match"),
    ("editor.action.insertCursorAbove", "Selection", "Add Cursor Above"),
    ("editor.action.insertCursorBelow", "Selection", "Add Cursor Below"),
    ("editor.action.insertCursorAtEndOfEachLineSelected", "Selection", "Add Cursors to Line Ends"),
    ("editor.action.copyLinesUpAction", "Editor", "Copy Line Up"),
    ("editor.action.copyLinesDownAction", "Editor", "Copy Line Down"),
    ("editor.action.moveLinesUpAction", "Editor", "Move Line Up"),
    ("editor.action.moveLinesDownAction", "Editor", "Move Line Down"),
    ("editor.action.deleteLines", "Editor", "Delete Line"),
    ("editor.action.insertLineAfter", "Editor", "Insert Line Below"),
    ("editor.action.insertLineBefore", "Editor", "Insert Line Above"),
    ("editor.action.indentLines", "Editor", "Indent Line"),
    ("editor.action.outdentLines", "Editor", "Outdent Line"),
    ("editor.action.changeIndentation", "Editor", "Change Indentation..."),
    ("editor.action.detectIndentation", "Editor", "Detect Indentation from Content"),
    ("editor.action.indentationToSpaces", "Editor", "Convert Indentation to Spaces"),
    ("editor.action.indentationToTabs", "Editor", "Convert Indentation to Tabs"),
    ("editor.action.trimTrailingWhitespace", "Editor", "Trim Trailing Whitespace"),
    ("editor.action.sortLinesAscending", "Editor", "Sort Lines Ascending"),
    ("editor.action.sortLinesDescending", "Editor", "Sort Lines Descending"),
    ("editor.action.joinLines", "Editor", "Join Lines"),
    ("editor.action.transformToUppercase", "Editor", "Transform to Uppercase"),
    ("editor.action.transformToLowercase", "Editor", "Transform to Lowercase"),
    ("editor.action.transformToTitlecase", "Editor", "Transform to Title Case"),
    ("workbench.action.editor.changeEOL", "File", "Change End of Line Sequence"),
    ("workbench.action.editor.changeEncoding", "File", "Change File Encoding"),
    ("workbench.action.editor.changeLanguageMode", "File", "Change Language Mode"),
    ("notifications.showList", "Notifications", "Show Notifications"),
    ("expandLineSelection", "Selection", "Expand Line Selection"),
    ("editor.action.duplicateSelection", "Editor", "Duplicate Selection"),
    ("editor.action.blockComment", "Edit", "Toggle Block Comment"),
    ("editor.action.startFindReplaceAction", "Edit", "Replace"),
    ("editor.action.nextMatchFindAction", "Edit", "Find Next"),
    ("editor.action.previousMatchFindAction", "Edit", "Find Previous"),
    ("editor.action.replaceOne", "Edit", "Replace Next Match"),
    ("editor.action.replaceAll", "Edit", "Replace All Matches"),
    ("editor.action.jumpToBracket", "Editor", "Go to Bracket"),
    ("editor.action.marker.prevInFiles", "Editor", "Go to Previous Problem in Files (Error, Warning, Info)"),
    ("editor.action.triggerSuggest", "Editor", "Trigger Suggest"),
    ("editor.action.showHover", "Editor", "Show or Focus Hover"),
    ("editor.action.revealDefinition", "Editor", "Go to Definition"),
    ("editor.action.rename", "Editor", "Rename Symbol"),
    ("editor.action.formatDocument", "Editor", "Format Document"),
    ("editor.action.marker.nextInFiles", "Editor", "Go to Next Problem in Files (Error, Warning, Info)"),
    ("editor.action.quickFix", "Editor", "Quick Fix..."),
    ("editor.action.triggerParameterHints", "Editor", "Trigger Parameter Hints"),
    ("editor.action.goToReferences", "Editor", "Go to References"),
    ("references-view.findReferences", "References", "Find All References"),
    ("editor.action.goToTypeDefinition", "Editor", "Go to Type Definition"),
    ("editor.action.goToImplementation", "Editor", "Go to Implementations"),
    ("editor.action.revealDeclaration", "Editor", "Go to Declaration"),
    ("editor.action.smartSelect.expand", "Selection", "Expand Selection"),
    ("editor.action.smartSelect.shrink", "Selection", "Shrink Selection"),
    ("editor.action.inlineSuggest.trigger", "Editor", "Trigger Inline Suggestion"),
    ("editor.showCallHierarchy", "Editor", "Peek Call Hierarchy"),
    ("editor.showIncomingCalls", "Editor", "Show Incoming Calls"),
    ("editor.showOutgoingCalls", "Editor", "Show Outgoing Calls"),
    ("editor.showTypeHierarchy", "Editor", "Peek Type Hierarchy"),
    ("editor.showSupertypes", "Editor", "Show Supertypes"),
    ("editor.showSubtypes", "Editor", "Show Subtypes"),
    ("workbench.action.reopenWithEditor", "View", "Reopen Editor With..."),
    ("git.commit", "Git", "Commit"),
    ("perfview.show", "Developer", "Startup Performance"),
    ("workbench.action.tasks.runTask", "Tasks", "Run Task"),
    ("workbench.action.tasks.build", "Tasks", "Run Build Task"),
    ("workbench.action.tasks.test", "Tasks", "Run Test Task"),
    ("workbench.action.tasks.reRunTask", "Tasks", "Rerun Last Task"),
    ("workbench.action.tasks.terminate", "Tasks", "Terminate Task"),
    ("workbench.action.tasks.configureTaskRunner", "Tasks", "Configure Task"),
    ("workbench.action.debug.start", "Debug", "Start Debugging"),
    ("workbench.action.debug.run", "Debug", "Run Without Debugging"),
    ("workbench.action.debug.stop", "Debug", "Stop"),
    ("workbench.action.debug.restart", "Debug", "Restart"),
    ("workbench.action.debug.pause", "Debug", "Pause"),
    ("workbench.action.debug.stepOver", "Debug", "Step Over"),
    ("workbench.action.debug.stepInto", "Debug", "Step Into"),
    ("workbench.action.debug.stepOut", "Debug", "Step Out"),
    ("editor.debug.action.toggleBreakpoint", "Debug", "Toggle Breakpoint"),
    ("workbench.debug.viewlet.action.removeAllBreakpoints", "Debug", "Remove All Breakpoints"),
    ("debug.addConfiguration", "Debug", "Add Configuration..."),
    ("workbench.action.debug.configure", "Debug", "Open launch.json"),
    ("workbench.action.debug.continue", "Debug", "Continue"),
    ("workbench.debug.viewlet.action.enableAllBreakpoints", "Debug", "Enable All Breakpoints"),
    ("workbench.debug.viewlet.action.disableAllBreakpoints", "Debug", "Disable All Breakpoints"),
    ("debug.installAdditionalDebuggers", "Debug", "Install Additional Debuggers..."),
    ("git.checkout", "Git", "Checkout to..."),
    ("git.branch", "Git", "Create Branch..."),
    ("git.pull", "Git", "Pull"),
    ("git.push", "Git", "Push"),
    ("git.fetch", "Git", "Fetch"),
    ("git.sync", "Git", "Sync"),
    ("git.commitAmend", "Git", "Commit Staged (Amend)"),
    ("git.stash", "Git", "Stash"),
    ("git.stashPop", "Git", "Pop Stash..."),
    ("git.viewFileHistory", "Git", "View File History"),
    ("git.blame.toggleEditorDecoration", "Git", "Toggle Git Blame Editor Decoration"),
    ("git.blame.toggleStatusBarItem", "Git", "Toggle Git Blame Status Bar Item"),
    ("editor.fold", "Edit", "Fold"),
    ("editor.unfold", "Edit", "Unfold"),
    ("editor.foldAll", "Edit", "Fold All"),
    ("editor.unfoldAll", "Edit", "Unfold All"),
    ("filesExplorer.copy", "File", "Copy"),
    ("filesExplorer.cut", "File", "Cut"),
    ("filesExplorer.paste", "File", "Paste"),
    ("workbench.action.pinEditor", "View", "Pin Editor"),
    ("workbench.action.unpinEditor", "View", "Unpin Editor"),
    ("workbench.action.keepEditor", "View", "Keep Editor"),
    ("workbench.action.moveEditorToNextGroup", "View", "Move Editor into Next Group"),
    ("workbench.action.moveEditorToPreviousGroup", "View", "Move Editor into Previous Group"),
    ("workbench.action.toggleStickyScroll", "View", "Toggle Editor Sticky Scroll"),
];

/// Commands that still reach the workbench while the terminal has focus; every other key goes to the
/// shell (VS Code's `terminal.integrated.commandsToSkipShell` defaults).
const COMMANDS_TO_SKIP_SHELL: &[&str] = &[
    "workbench.action.terminal.copyAndClearSelection",
    "workbench.action.files.newUntitledFile",
    "workbench.action.files.openFile",
    "workbench.action.files.openFolder",
    "workbench.action.files.saveAs",
    "workbench.action.files.saveAll",
    "workbench.action.newWindow",
    "workbench.action.closeWindow",
    "workbench.action.quickOpen",
    "workbench.action.showCommands",
    "workbench.action.togglePanel",
    "workbench.action.terminal.toggleTerminal",
    "workbench.action.terminal.new",
    "workbench.action.terminal.split",
    "workbench.action.terminal.focusNextPane",
    "workbench.action.terminal.focusPreviousPane",
    "workbench.action.terminal.newWithProfile",
    "workbench.action.terminal.copySelection",
    "workbench.action.terminal.paste",
    "workbench.action.terminal.focusFind",
    "workbench.action.terminal.hideFind",
    "workbench.action.terminal.findNext",
    "workbench.action.terminal.findPrevious",
    "workbench.action.toggleSidebarVisibility",
    "workbench.action.toggleAuxiliaryBar",
    "workbench.action.toggleZenMode",
    "workbench.view.explorer",
    "workbench.view.scm",
    "workbench.view.extensions",
    "workbench.action.findInFiles",
    "workbench.action.replaceInFiles",
    "workbench.actions.view.problems",
    "workbench.action.openGlobalKeybindings",
    "workbench.action.openSettingsJson",
    "workbench.action.nextEditor",
    "workbench.action.previousEditor",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickInputMode {
    /// Files (`Ctrl+P`), commands (`>`) or symbols (`@`), chosen by the query prefix.
    Default,
    /// `F2` Rename Symbol: the query is the new name.
    Rename,
    /// `window.showQuickPick` / `window.showInputBox` from an extension.
    Extension,
    /// `Tasks: Run Task` picker.
    Task,
    /// References / implementations list (VS Code's peek view).
    References,
    /// File > Open Recent.
    Recent,
    /// Preferences: Color Theme.
    Theme,
    /// Reusable Quick Pick (Indentation, EOL, Encoding, Language Mode, Git Branch/Stash/History, Terminal Profiles).
    Picker,
}

pub struct SabiWorkbench {
    focus_handle: FocusHandle,
    pub workspace_root: PathBuf,
    pub workspace_folders: Vec<sabicode_core::workspace::WorkspaceFolder>,
    pub workspace_file: Option<PathBuf>,
    pub expanded_dirs: HashSet<PathBuf>,
    pub tree_rows: Vec<TreeRow>,
    pub indexed_files: Vec<WorkspaceFileEntry>,
    pub syntax_registry: Arc<SyntaxRegistry>,
    /// Built-in languages and grammars as scanned at startup; extension reloads start from a copy.
    builtin_syntax: Arc<SyntaxRegistry>,
    pub theme: VsCodeTheme,
    /// Extension Store state (Phase 5): gallery search, installed extensions, details editor.
    pub ext: extensions_view::ExtensionsState,
    /// Extension host (Phase 6): commands, status bar items, output, notifications from extensions.
    pub xh: exthost_view::ExtHostState,
    pub files: files_view::FilesState,
    /// The Explorer's selection, its name input and its context menu's target.
    pub explorer: explorer_view::ExplorerState,
    /// Title bar menus, and the color themes of the theme picker.
    pub menubar: menubar::MenubarState,
    theme_pick: Vec<sabicode_theme::ColorThemeContribution>,
    /// Go Back / Go Forward.
    nav: nav_history::NavHistory,
    /// The window's scale factor (device pixels per logical pixel), updated every frame.
    scale_factor: f32,
    /// The window's width & height, updated every frame.
    viewport_width: f32,
    viewport_height: f32,
    /// User-resizable workbench layout geometry (`sash_drag` adjusts these smoothly).
    pub sidebar_width: f32,
    pub panel_height: f32,
    pub panel_maximized: bool,
    pub split_ratio: f32,
    sash_drag: Option<SashDrag>,
    /// Active editor tab drag-to-reorder / cross-group move.
    tab_drag: Option<TabDrag>,
    /// Measured editor canvas bounds for each group (used for accurate mouse hit-testing & word wrap).
    editor_bounds: [std::rc::Rc<std::cell::Cell<Bounds<gpui::Pixels>>>; 2],
    editor_row_width: std::rc::Rc<std::cell::Cell<f32>>,
    /// A mouse selection is being dragged in the terminal.
    terminal_selecting: bool,
    /// Integrated Terminal Find bar state (`Ctrl+F` in terminal).
    terminal_find_open: bool,
    terminal_find_query: String,
    terminal_find_case: bool,
    terminal_find_matches: Vec<sabicode_terminal::TerminalFindMatch>,
    terminal_find_idx: usize,
    /// A horizontal scrollbar drag: editor group, mouse x and scroll when it started, scroll per pixel.
    hscroll_drag: Option<(usize, f32, f32, f32)>,
    /// A vertical editor scrollbar drag in progress.
    vscroll_drag: Option<minimap_view::VScrollDrag>,
    /// A minimap slider drag in progress.
    minimap_drag: Option<minimap_view::MinimapDrag>,
    /// Scroll state for virtualized workspace search results (`uniform_list`).
    search_scroll: UniformListScrollHandle,
    /// Editor and terminal text sizes in this frame (`editor.fontSize`, `editor.lineHeight`, zoom).
    metrics: view_options::TextMetrics,
    /// Window zoom level and editor font zoom of this window.
    zoom: view_options::ZoomState,
    /// Checks for a newer release (`update.mode`).
    update: update_view::UpdateState,
    /// The Settings editor.
    settings_ui: settings_editor::SettingsEditorState,
    /// The Keyboard Shortcuts UI editor (`Ctrl+K Ctrl+S`).
    keybindings_ui: keybindings_editor::KeybindingsEditorState,
    /// Extension language features, tree views, terminals and source control (Phase 6, Tiers 2–3).
    pub xf: exthost_features::FeatureState,
    /// Debugging (Phase 7): breakpoints, the active debug session, Debug Console, watches.
    pub dbg: debug_view::DebugState,
    /// Tasks (Phase 7): running tasks, problem matchers, task problems.
    pub tasks: tasks_view::TaskState,
    /// Signature help, code actions, references, highlights, inlay hints, code lens.
    pub lang: lang_features::LangState,
    /// Extension webviews (panels in editor tabs, webview views in the sidebar).
    pub wv: webview_view::WebviewState,
    /// `workbench.colorTheme` value the current theme was loaded for.
    color_theme_setting: String,
    /// `workbench.iconTheme` value the current file icon theme was loaded for.
    icon_theme_setting: String,
    pub seti_icons: SetiIconTheme,
    /// Active generalized VS Code File Icon Theme (supports both font glyphs and SVG/PNG icon packs).
    pub file_icon_theme: FileIconTheme,
    /// Custom icon-theme `.ttf`/`.otf` font files queued for registration in GPUI's text system.
    pending_icon_fonts: Vec<Vec<u8>>,
    /// Newly opened Video/Audio media tab IDs awaiting webview creation on the next UI render.
    pending_media_webviews: Vec<u64>,
    /// Active mouse pan drag inside an Image Viewer tab.
    image_pan_drag: Option<media_view::ImagePanDrag>,
    pub active_activity: ActivityView,
    pub sidebar_visible: bool,
    pub secondary_sidebar_visible: bool,
    pub secondary_sidebar_width: f32,
    pub secondary_sidebar_view: layout_aux::SecondaryView,
    pub zen_mode: Option<layout_aux::ZenModeSnapshot>,
    pub zen_last_esc: Option<std::time::Instant>,
    pub centered_layout: bool,
    pub timeline: timeline_view::TimelineState,
    pub panel_visible: bool,
    pub active_panel_tab: PanelTab,
    pub tabs: Vec<EditorTab>,
    pub active_tab_idx: usize,
    /// Side-by-side split editor group (`reference/vscode/src/vs/workbench/browser/parts/editor/sideBySideEditor.ts`)
    pub split_tabs: Vec<EditorTab>,
    pub active_split_tab_idx: usize,
    pub split_editor_active: bool,
    pub editor_grid: editor_grid::GridNode,
    pub extra_groups: Vec<editor_grid::ExtraEditorGroup>,
    pub grid_sash_drag: Option<editor_grid::GridBranchSashDrag>,
    pub focused_group: usize,
    /// Active text input focus (`Editor`, `QuickInput`, `SearchQuery`, `SearchReplace`, `EditorFind`, `ScmCommitMessage`, `Terminal`)
    pub input_focus: InputFocus,
    /// Per-field caret & selection state for all non-editor text inputs.
    pub input_cursors: text_input::InputCursors,
    /// Active native OS IME / dead-key composition state.
    pub(crate) ime: ime::ImeState,
    /// Quick Input (`Ctrl+P` / `Ctrl+Shift+P`) state (`reference/vscode/src/vs/platform/quickinput/browser/quickInputController.ts`)
    pub quick_input_open: bool,
    pub quick_input_query: String,
    pub quick_input_selected_idx: usize,
    /// Workspace Search & Replace Viewlet state (`reference/vscode/src/vs/workbench/contrib/search/browser/searchView.ts`)
    pub search_pattern: PatternInfo,
    pub search_replace_text: String,
    pub search_replace_expanded: bool,
    pub search_include: String,
    pub search_exclude: String,
    pub search_details_open: bool,
    pub search_use_ignore: bool,
    pub search_error: Option<String>,
    search_generation: u64,
    search_cancel: Option<Arc<AtomicBool>>,
    pub search_in_flight: bool,
    pub search_results: WorkspaceSearchResult,
    /// Phase 3: Native Git & Source Control state (`reference/vscode/extensions/git/src/repository.ts`)
    pub git_state: GitRepositoryState,
    pub git_commit_message: String,
    pub(crate) git_ui: git_actions::GitUiState,
    /// Phase 3: Integrated Terminal Service (`reference/vscode/src/vs/workbench/contrib/terminal/`)
    pub terminal_service: TerminalService,
    /// Phase 4: Native LSP & Code Intelligence Engine (`reference/vscode/src/vs/editor/contrib/{suggest,hover,gotoSymbol}/`)
    pub lsp_engine: LspIntelligenceEngine,
    pub suggest_open: bool,
    pub suggest_items: Vec<CompletionItem>,
    pub suggest_selected_idx: usize,
    pub hover_info: Option<HoverInfo>,
    /// Anchor `(group_idx, line_idx, col_char)` when hover was triggered by mouse pause.
    hover_anchor: Option<(usize, usize, usize)>,
    /// Mouse-pause dwell state (300ms timer for automatic hover).
    hover_dwell: Option<editor_mouse::HoverDwell>,
    /// Active mouse drag in the code editor (char, word, or line granular selection).
    editor_drag: Option<editor_mouse::EditorDrag>,
    pub outline_expanded: bool,
    pub status_message: String,
    /// Discard is destructive (untracked files are deleted), so it needs a second click on the same item.
    pub pending_discard: Option<String>,
    /// Background workspace refresh (file index, symbol scan, git status) requested / in flight.
    refresh_requested: bool,
    git_refresh_requested: bool,
    refresh_generation: u64,
    git_generation: u64,
    /// True until the first background index finishes (shown in the status bar).
    pub indexing: bool,
    /// Phase 0 platform services, wired into keyboard dispatch and the Command Palette.
    pub commands: CommandRegistry,
    pub keybindings: KeybindingService,
    pub context_keys: ContextKeyService,
    pub config: Arc<ConfigurationService>,
    /// Language servers (rust-analyzer, typescript-language-server, pyright, clangd, gopls).
    pub lsp: LspManager,
    pub lsp_diagnostics: HashMap<PathBuf, Vec<DiagnosticMarker>>,
    lsp_synced: HashMap<PathBuf, u64>,
    pending_completion: Option<u64>,
    pending_hover: Option<u64>,
    pending_definition: Option<u64>,
    pending_format: Option<u64>,
    pending_rename: Option<u64>,
    completion_all: Vec<CompletionItem>,
    completion_incomplete: bool,
    completion_from_lsp: bool,
    pub quick_input_mode: QuickInputMode,
    /// The query is "selected" (rename box): the first typed character replaces it.
    pub quick_input_select_all: bool,
    /// Time of the last terminal output not yet followed by an Explorer/git refresh.
    terminal_dirty_since: Option<std::time::Instant>,
    /// Workspace file watcher; changes refresh the Explorer / index / git and reload unmodified editors.
    fs_watcher: Option<sabicode_fs::WorkspaceWatcher>,
    fs_dirty_since: Option<std::time::Instant>,
    /// Pending format-on-save `(request_id, tab_id, started_at)`.
    pending_format_save: Option<(u64, u64, std::time::Instant)>,
    /// Reusable Quick Pick state (`QuickInputMode::Picker`).
    pub(crate) picker: status_pickers::PickerState,
    /// Remote connections (SSH, WSL, Docker / Dev Containers) and Port Forwarding (`PORTS`).
    pub(crate) remote: remote_view::RemoteState,
    /// Notifications Center popover toggled by the Status Bar bell icon.
    pub(crate) notifications_open: bool,
    /// Command picked in the palette, run after the palette has closed.
    deferred_command: Option<String>,
}

impl Focusable for SabiWorkbench {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Hover / suggest documentation is markdown; until it is rendered as rich text, drop inline markers
/// (`**bold**`, `*em*`, `` `code` ``, `[text](url)` -> `text`) so it reads naturally.
fn strip_inline_markdown(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let chars: Vec<char> = md.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' | '_' if i + 1 < chars.len() && chars[i + 1] == chars[i] => i += 2,
            '*' | '`' => i += 1,
            '[' => {
                let close = chars[i..].iter().position(|c| *c == ']').map(|p| p + i);
                match close {
                    Some(c) if chars.get(c + 1) == Some(&'(') => {
                        out.extend(&chars[i + 1..c]);
                        i = chars[c..].iter().position(|ch| *ch == ')').map_or(chars.len(), |p| c + p + 1);
                    }
                    _ => {
                        out.push('[');
                        i += 1;
                    }
                }
            }
            '\\' if i + 1 < chars.len() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Codicon by name at 14px (debug glyphs).
fn debug_view_icon(name: &str) -> gpui::Div {
    div()
        .font_family("codicon")
        .text_size(px(14.0))
        .line_height(px(14.0))
        .child(SharedString::from(sabicode_theme::codicon_by_name(name).map(|c| c.to_string()).unwrap_or_default()))
}

/// Helper to render a Codicon glyph at `size_px` using the loaded `"codicon"` font.
fn codicon(glyph: &'static str, size_px: f32) -> gpui::Div {
    div()
        .font_family("codicon")
        .text_size(px(size_px))
        .line_height(px(size_px))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph)
}

/// Helper to render a Seti file icon glyph at `size_px` using the loaded `"seti"` font.
fn seti_glyph(glyph: String, color: Rgba, size_px: f32) -> gpui::Div {
    div()
        .font_family("seti")
        .text_size(px(size_px))
        .line_height(px(size_px))
        .text_color(rgba(color.to_u32()))
        .flex()
        .items_center()
        .justify_center()
        .child(SharedString::from(glyph))
}

const TERMINAL_PADDING_LEFT_PX: f32 = 20.0;
const TERMINAL_TABS_WIDTH_PX: f32 = 140.0;

/// A styled run of a terminal row, split around the cursor cell.
struct TerminalSegment {
    text: String,
    fg: Rgba,
    bg: Option<Rgba>,
    bold: bool,
    italic: bool,
    underline: bool,
    cursor_outline: bool,
}

/// Splits a terminal row into styled segments, drawing the cursor as a block (focused) or outline (unfocused)
/// like xterm.js does.
fn terminal_row_segments(line: &sabicode_terminal::TerminalLine, focused: bool) -> Vec<TerminalSegment> {
    let mut out = Vec::new();
    let cursor = line.cursor_col;
    let mut col = 0usize;
    for span in &line.spans {
        let chars: Vec<char> = span.text.chars().collect();
        let span_start = col;
        let span_end = col + chars.len();
        let mut push = |text: String, cursor_cell: bool| {
            if text.is_empty() {
                return;
            }
            let (fg, bg) = if cursor_cell && focused {
                (palette::terminal_color(sabicode_terminal::DEFAULT_TERMINAL_BG), Some(palette::terminal_cursor()))
            } else {
                (palette::terminal_color(span.fg), span.bg.map(palette::terminal_color))
            };
            out.push(TerminalSegment {
                text,
                fg,
                bg,
                bold: span.bold,
                italic: span.italic,
                underline: span.underline,
                cursor_outline: cursor_cell && !focused,
            });
        };
        match cursor {
            Some(c) if c >= span_start && c < span_end => {
                let rel = c - span_start;
                push(chars[..rel].iter().collect(), false);
                push(chars[rel].to_string(), true);
                push(chars[rel + 1..].iter().collect(), false);
            }
            _ => push(span.text.clone(), false),
        }
        col = span_end;
    }
    // Cursor after the last written cell (the usual case at a shell prompt).
    if let Some(c) = cursor
        && c >= col
    {
        if c > col {
            out.push(TerminalSegment {
                text: " ".repeat(c - col),
                fg: sabicode_terminal::DEFAULT_TERMINAL_FG,
                bg: None,
                bold: false,
                italic: false,
                underline: false,
                cursor_outline: false,
            });
        }
        out.push(TerminalSegment {
            text: " ".into(),
            fg: sabicode_terminal::DEFAULT_TERMINAL_BG,
            bg: focused.then_some(Rgba::new(0xAE, 0xAF, 0xAD, 0xFF)),
            bold: false,
            italic: false,
            underline: false,
            cursor_outline: !focused,
        });
    }
    out
}

impl SabiWorkbench {
    pub fn new(
        workspace_root: PathBuf,
        theme: VsCodeTheme,
        seti_icons: SetiIconTheme,
        syntax_registry: Arc<SyntaxRegistry>,
        config: Arc<ConfigurationService>,
        open_files: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        // GPUI shows the window when it creates it, just before building this view.
        perf::phase("window_shown");
        let initial_ws_file = open_files
            .iter()
            .find(|p| sabicode_core::workspace::is_code_workspace_file(p))
            .cloned();
        let mut expanded_dirs = HashSet::new();
        let crates_dir = workspace_root.join("crates");
        let sabicode_dir = crates_dir.join("sabicode");
        let sabicode_src = sabicode_dir.join("src");
        for d in [&crates_dir, &sabicode_dir, &sabicode_src] {
            if d.exists() {
                expanded_dirs.insert(d.clone());
            }
        }
        // Only the visible Explorer rows are read synchronously; indexing, the symbol scan and git
        // run on the background executor (see `spawn_workspace_refresh`).
        let tree_rows = build_visible_tree_rows(&workspace_root, &expanded_dirs);
        let indexed_files = Vec::new();

        let mut tabs = Vec::new();
        let mut split_tabs: Vec<EditorTab> = Vec::new();
        // Files from the command line, else the editors this workspace had open last time, else a few
        // likely entry points.
        let session = open_files
            .is_empty()
            .then(|| sabicode_core::session::Session::load(&workspace_root))
            .flatten();
        files_view::remember_folder(workspace_root.clone());
        let candidates = if !open_files.is_empty() {
            open_files.clone()
        } else if let Some(s) = session.as_ref().filter(|s| !s.tabs.is_empty() || !s.split_tabs.is_empty()) {
            s.tabs.iter().map(|t| t.path.clone()).collect()
        } else {
            vec![
                workspace_root.join("crates/sabicode/src/main.rs"),
                workspace_root.join("Cargo.toml"),
                workspace_root.join("README.md"),
            ]
        };
        let detect_indent = config.get_bool("editor.detectIndentation").unwrap_or(true);
        let auto_play = config.get_bool("mediaPreview.video.autoPlay").unwrap_or(false);
        let loop_video = config.get_bool("mediaPreview.video.loop").unwrap_or(false);
        let mut initial_media_tabs: Vec<u64> = Vec::new();
        for cand in candidates {
            if cand.exists() {
                if let Ok(mut tab) = EditorTab::open_file_smart(&cand, &syntax_registry, auto_play, loop_video) {
                    if tab.special.is_none() && !tab.large_file && detect_indent {
                        tab.apply_detected_indentation();
                    }
                    if matches!(tab.special, Some(SpecialTab::Media(_))) {
                        initial_media_tabs.push(tab.id);
                    }
                    tabs.push(tab);
                }
            }
        }
        let mut initial_active = 0;
        let mut initial_active_split = 0;
        let mut initial_split_open = false;
        let mut initial_focused_group = 0;
        let mut initial_sidebar_w = vscode_layout::DEFAULT_SIDEBAR_WIDTH_PX;
        let mut initial_panel_h = vscode_layout::DEFAULT_PANEL_HEIGHT_PX;
        let mut initial_split_ratio = 0.5f32;
        // Editors of the third and later groups (`(tabs, active index)`) and the saved grid shape.
        let mut extra_tabs: Vec<(Vec<EditorTab>, usize)> = Vec::new();
        let mut saved_grid: Option<sabicode_core::session::SessionGridNode> = None;
        if let Some(s) = &session {
            for tab in &mut tabs {
                if let Some(st) = s.tabs.iter().find(|st| Some(&st.path) == tab.file_path.as_ref()) {
                    tab.reveal_line_column(st.line, st.column);
                }
            }
            let active_path = s.tabs.get(s.active).map(|t| &t.path);
            initial_active = tabs.iter().position(|t| t.file_path.as_ref() == active_path).unwrap_or(0);
            if s.split_open {
                for st in &s.split_tabs {
                    if !st.path.exists() {
                        continue;
                    }
                    let mut tab = if let Some(shared) = tabs.iter().find(|t| t.file_path.as_ref() == Some(&st.path)) {
                        shared.share_view()
                    } else if let Ok(opened) = EditorTab::open_file(&st.path, &syntax_registry) {
                        opened
                    } else {
                        continue;
                    };
                    tab.reveal_line_column(st.line, st.column);
                    split_tabs.push(tab);
                }
                // The third and later groups; a file already open in a group shares its buffer.
                for sg in &s.extra_groups {
                    let mut list: Vec<EditorTab> = Vec::new();
                    for st in &sg.tabs {
                        if !st.path.exists() {
                            continue;
                        }
                        let shared = tabs
                            .iter()
                            .chain(split_tabs.iter())
                            .chain(extra_tabs.iter().flat_map(|(l, _)| l.iter()))
                            .find(|t| t.file_path.as_ref() == Some(&st.path))
                            .map(EditorTab::share_view);
                        let mut tab = match shared {
                            Some(tab) => tab,
                            None => match EditorTab::open_file(&st.path, &syntax_registry) {
                                Ok(tab) => tab,
                                Err(_) => continue,
                            },
                        };
                        tab.reveal_line_column(st.line, st.column);
                        list.push(tab);
                    }
                    let active_path = sg.tabs.get(sg.active).map(|t| &t.path);
                    let active = list.iter().position(|t| t.file_path.as_ref() == active_path).unwrap_or(0);
                    extra_tabs.push((list, active));
                }
                if !split_tabs.is_empty() || extra_tabs.iter().any(|(l, _)| !l.is_empty()) {
                    initial_split_open = true;
                    let active_sp = s.split_tabs.get(s.active_split).map(|t| &t.path);
                    initial_active_split = split_tabs.iter().position(|t| t.file_path.as_ref() == active_sp).unwrap_or(0);
                    initial_focused_group = s.focused_group;
                    saved_grid = s.grid.clone();
                }
            }
            if let Some(w) = s.sidebar_width {
                initial_sidebar_w = (w as f32).clamp(170.0, 600.0);
            }
            if let Some(h) = s.panel_height {
                initial_panel_h = (h as f32).clamp(100.0, 700.0);
            }
            if let Some(pct) = s.split_ratio_pct {
                initial_split_ratio = (pct as f32 / 1000.0).clamp(0.15, 0.85);
            }
        }
        // Restore Hot Exit dirty & untitled backups (`files.hotExit != "off"`), also when files were passed
        // on the command line: the backup tick rewrites the backups from the open editors, so a backup
        // not restored here would be deleted.
        let mut restored_untitled_max = 0usize;
        if config.get_str("files.hotExit").as_deref() != Some("off") {
            for (entry, backed_up) in sabicode_core::session::HotExitManifest::load_workspace(&workspace_root) {
                if let Some(path) = entry.file_path {
                    let existing = tabs
                        .iter_mut()
                        .chain(split_tabs.iter_mut())
                        .chain(extra_tabs.iter_mut().flat_map(|(l, _)| l.iter_mut()))
                        .find(|t| t.file_path.as_ref() == Some(&path));
                    if let Some(tab) = existing {
                        if tab.buffer.text() != backed_up {
                            let len = tab.buffer.len_chars();
                            tab.buffer.apply_edits(vec![TextEdit { range: 0..len, new_text: backed_up }]);
                            tab.reveal_line_column(entry.line, entry.column);
                        }
                    } else {
                        let mut tab = match EditorTab::open_file(&path, &syntax_registry) {
                            Ok(tab) => tab,
                            // The file is gone (or unreadable): keep the unsaved text in an editor for
                            // that path, like VS Code restoring a backup of a deleted file.
                            Err(_) => {
                                let title = path.file_name().map_or_else(|| entry.title.clone(), |n| n.to_string_lossy().into_owned());
                                let mut tab = EditorTab::new_untitled(title, "", syntax_registry.detect_language(&path));
                                tab.file_path = Some(path.clone());
                                tab.attach_syntax(&syntax_registry);
                                tab
                            }
                        };
                        if tab.buffer.text() != backed_up {
                            let len = tab.buffer.len_chars();
                            tab.buffer.apply_edits(vec![TextEdit { range: 0..len, new_text: backed_up }]);
                        }
                        tab.reveal_line_column(entry.line, entry.column);
                        if entry.group == 1 && initial_split_open {
                            split_tabs.push(tab);
                        } else if entry.group >= 2
                            && let Some((list, _)) = extra_tabs.get_mut(entry.group - 2)
                        {
                            list.push(tab);
                        } else {
                            tabs.push(tab);
                        }
                    }
                } else {
                    if let Some(num) = entry.title.strip_prefix("Untitled-").and_then(|s| s.parse::<usize>().ok()) {
                        restored_untitled_max = restored_untitled_max.max(num);
                    }
                    let lang = syntax_registry.language_by_id(&entry.language_id);
                    let mut tab = EditorTab::new_untitled(entry.title, "", lang);
                    tab.attach_syntax(&syntax_registry);
                    if !backed_up.is_empty() {
                        tab.buffer.apply_edits(vec![TextEdit { range: 0..0, new_text: backed_up }]);
                    }
                    tab.reveal_line_column(entry.line, entry.column);
                    if entry.group == 1 && initial_split_open {
                        split_tabs.push(tab);
                    } else if entry.group >= 2
                        && let Some((list, _)) = extra_tabs.get_mut(entry.group - 2)
                    {
                        list.push(tab);
                    } else {
                        tabs.push(tab);
                    }
                }
            }
        }
        // The editor grid: the saved one when it matches the restored groups, else two columns (with the
        // editors of later groups in the second). Groups left empty are removed after `wb` is built.
        let extra_open = extra_tabs.iter().any(|(l, _)| !l.is_empty());
        initial_split_open |= extra_open;
        let initial_grid = if !initial_split_open {
            extra_tabs.clear();
            editor_grid::GridNode::Leaf { group_idx: 0 }
        } else if let Some(grid) = saved_grid
            .as_ref()
            .and_then(|g| editor_grid::GridNode::from_session(g, 2 + extra_tabs.len()))
        {
            grid
        } else {
            for (list, _) in extra_tabs.drain(..) {
                split_tabs.extend(list);
            }
            editor_grid::GridNode::Branch {
                orientation: editor_grid::SplitOrientation::Horizontal,
                children: vec![
                    (editor_grid::GridNode::Leaf { group_idx: 0 }, initial_split_ratio),
                    (editor_grid::GridNode::Leaf { group_idx: 1 }, (1.0 - initial_split_ratio).max(0.15)),
                ],
            }
        };
        // Nothing to restore: the editor area shows the watermark (Open Folder, Open Recent, ...).

        // The Search viewlet starts empty, like VS Code (no workspace-wide search at startup).
        let initial_pattern = PatternInfo::new("");
        let search_results = WorkspaceSearchResult::default();
        let git_state = GitRepositoryState::default();
        let terminal_service = TerminalService::new(&workspace_root);
        let lsp_engine = LspIntelligenceEngine {
            workspace_symbols: Vec::new(),
            diagnostics: Vec::new(),
        };

        // Phase 0 services: commands for the palette, keybindings (defaults + user keybindings.json),
        // context keys for `when` clauses.
        let commands = CommandRegistry::new();
        for &(id, category, title) in WORKBENCH_COMMANDS {
            commands.register_workbench_command(id, title, category);
        }
        let keybindings = KeybindingService::new();
        let mut startup_messages: Vec<String> = Vec::new();
        if let Some(path) = paths::user_keybindings_path()
            && let Ok(raw) = fs::read_to_string(&path)
            && let Err(e) = keybindings.load_jsonc(&raw)
        {
            startup_messages.push(format!("keybindings.json: {e}"));
        }
        let context_keys = ContextKeyService::new();
        let lsp = LspManager::new(&workspace_root);

        // Pump background work (terminal output, language servers, extension host, debug adapter, tasks, file
        // watcher, webviews) into the view so it never blocks the UI thread. It ticks at ~30 fps while anything
        // is happening and for `PUMP_LINGER` after the last frame (debounces such as hover / inlay requests are
        // shorter than that); an idle editor sleeps until a worker thread signals new output
        // (`sabicode_core::wake`) or `PUMP_IDLE_TICK` passes, instead of waking 30 times a second.
        const PUMP_TICK: std::time::Duration = std::time::Duration::from_millis(33);
        const PUMP_LINGER: std::time::Duration = std::time::Duration::from_secs(3);
        const PUMP_IDLE_TICK: std::time::Duration = std::time::Duration::from_millis(500);
        let (wake_tx, mut wake_rx) = futures::channel::mpsc::unbounded::<()>();
        sabicode_core::wake::set_waker(move || {
            let _ = wake_tx.unbounded_send(());
        });
        cx.spawn(async move |this, cx| {
            let mut busy_until = std::time::Instant::now() + PUMP_LINGER;
            loop {
                let now = std::time::Instant::now();
                if now < busy_until || perf::since_render() < PUMP_LINGER {
                    cx.background_executor().timer(PUMP_TICK).await;
                } else {
                    let timer = std::pin::pin!(cx.background_executor().timer(PUMP_IDLE_TICK));
                    let woken = std::pin::pin!(futures::StreamExt::next(&mut wake_rx));
                    futures::future::select(woken, timer).await;
                }
                sabicode_core::wake::take();
                while wake_rx.try_recv().is_ok() {}
                // Webviews are created between updates: creating a WebView2 runs a nested message loop.
                if let Ok(Some((parent, pending))) = this.update(cx, |wb: &mut SabiWorkbench, _| wb.webview_take_pending()) {
                    busy_until = std::time::Instant::now() + PUMP_LINGER;
                    for p in pending {
                        match sabicode_webview::build(p, &parent) {
                            Ok((handle, webview)) => {
                                let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                                    wb.wv.host.borrow_mut().attach(handle, webview);
                                    cx.notify();
                                });
                            }
                            Err(e) => {
                                let _ = this.update(cx, |wb: &mut SabiWorkbench, _| {
                                    wb.status_message = format!("Could not create a webview: {e}");
                                });
                            }
                        }
                    }
                }
                let alive = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                    let _span = perf::span(false);
                    wb.wv.host.borrow_mut().end_frame();
                    let (changed, _) = wb.terminal_service.poll_all();
                    // Commands run in the terminal may create/delete/modify files (`cargo new`, `git checkout`):
                    // refresh the Explorer, index and git once the terminal has been quiet for a moment.
                    let now = std::time::Instant::now();
                    if changed {
                        wb.terminal_dirty_since = Some(now);
                    } else if wb
                        .terminal_dirty_since
                        .is_some_and(|t| now.duration_since(t) > std::time::Duration::from_millis(800))
                    {
                        wb.terminal_dirty_since = None;
                        wb.refresh_tree();
                    }
                    let fs_changed = wb.handle_fs_events(now) | wb.exthost_pump(cx) | wb.debug_pump() | wb.tasks_pump() | wb.lang_pump() | wb.webview_events(cx) | wb.remote_auto_detect_ports_tick();
                    let lsp_events = wb.lsp.poll();
                    let lsp_changed = !lsp_events.is_empty() || fs_changed;
                    if lsp_changed {
                        wb.handle_lsp_events(lsp_events);
                    }
                    wb.lsp_sync_all();
                    wb.files_session_tick();
                    wb.files_hot_exit_tick();
                    wb.files_autosave_tick();
                    wb.files_instance_tick(cx);
                    if wb.update_tick() {
                        cx.notify();
                    }
                    if wb.refresh_requested {
                        wb.spawn_workspace_refresh(cx);
                    } else if wb.git_refresh_requested {
                        wb.spawn_git_refresh(cx);
                    }
                    let hover_changed = wb.hover_dwell_tick() | wb.format_on_save_timeout_tick();
                    // Keep painting while the TextMate tokenizer is still catching up on visible lines.
                    let tokenizing = wb.tabs.iter().chain(wb.split_tabs.iter()).chain(wb.extra_groups.iter().flat_map(|g| g.tabs.iter())).any(|t| t.tokenization_pending());
                    if changed || tokenizing || lsp_changed || hover_changed {
                        cx.notify();
                    }
                    // Work in flight that is timed rather than signalled keeps the pump at full rate.
                    changed
                        || tokenizing
                        || lsp_changed
                        || hover_changed
                        || wb.hover_dwell.is_some_and(|d| !d.triggered)
                        || wb.terminal_dirty_since.is_some()
                        || wb.fs_dirty_since.is_some()
                        || wb.refresh_requested
                        || wb.git_refresh_requested
                        || !wb.tasks.running.is_empty()
                        || wb.dbg.session.is_some()
                        || !wb.wv.pending_custom.is_empty()
                        || wb.lang.x.inline_due.is_some()
                });
                match alive {
                    Err(_) => break,
                    Ok(true) => busy_until = std::time::Instant::now() + PUMP_LINGER,
                    Ok(false) => {}
                }
            }
        })
        .detach();

        let workspace_root_for_watch = workspace_root.clone();
        let initial_auto_forward_ports = config.get_bool("remote.autoForwardPorts").unwrap_or(true);
        palette::set_theme(&theme);
        perf::phase("workbench_init");
        let initial_ws_folders = vec![sabicode_core::workspace::WorkspaceFolder::from_path(
            workspace_root.clone(),
        )];
        let mut wb = Self {
            focus_handle: cx.focus_handle(),
            workspace_root,
            workspace_folders: initial_ws_folders,
            workspace_file: None,
            expanded_dirs,
            tree_rows,
            indexed_files,
            builtin_syntax: Arc::clone(&syntax_registry),
            syntax_registry,
            color_theme_setting: config.get_str("workbench.colorTheme").unwrap_or_else(|| sabicode_theme::DEFAULT_COLOR_THEME.into()),
            icon_theme_setting: String::new(),
            theme,
            seti_icons,
            file_icon_theme: FileIconTheme::default(),
            pending_icon_fonts: Vec::new(),
            pending_media_webviews: Vec::new(),
            image_pan_drag: None,
            active_activity: ActivityView::Explorer,
            sidebar_visible: true,
            secondary_sidebar_visible: false,
            secondary_sidebar_width: vscode_layout::DEFAULT_SIDEBAR_WIDTH_PX,
            secondary_sidebar_view: layout_aux::SecondaryView::Outline,
            zen_mode: None,
            zen_last_esc: None,
            centered_layout: false,
            timeline: timeline_view::TimelineState::default(),
            panel_visible: true,
            active_panel_tab: PanelTab::Terminal,
            tabs,
            active_tab_idx: initial_active,
            split_tabs,
            active_split_tab_idx: initial_active_split,
            split_editor_active: initial_split_open,
            editor_grid: initial_grid,
            extra_groups: extra_tabs
                .into_iter()
                .map(|(tabs, active)| {
                    let mut g = editor_grid::ExtraEditorGroup::new(tabs);
                    g.active_idx = active;
                    g
                })
                .collect(),
            grid_sash_drag: None,
            focused_group: initial_focused_group,
            input_focus: InputFocus::Editor,
            input_cursors: text_input::InputCursors::default(),
            ime: ime::ImeState::default(),
            quick_input_open: false,
            quick_input_query: String::new(),
            quick_input_selected_idx: 0,
            search_pattern: initial_pattern,
            search_replace_text: String::new(),
            search_replace_expanded: true,
            search_include: String::new(),
            search_exclude: String::new(),
            search_details_open: false,
            search_use_ignore: true,
            search_error: None,
            search_generation: 0,
            search_cancel: None,
            search_in_flight: false,
            search_results,
            git_state,
            git_commit_message: String::new(),
            git_ui: Default::default(),
            terminal_service,
            lsp_engine,
            suggest_open: false,
            suggest_items: Vec::new(),
            suggest_selected_idx: 0,
            hover_info: None,
            hover_anchor: None,
            hover_dwell: None,
            editor_drag: None,
            outline_expanded: true,
            status_message: startup_messages.join("  "),
            pending_discard: None,
            refresh_requested: true,
            git_refresh_requested: false,
            refresh_generation: 0,
            git_generation: 0,
            indexing: true,
            commands,
            keybindings,
            context_keys,
            config,
            lsp,
            lsp_diagnostics: HashMap::new(),
            lsp_synced: HashMap::new(),
            pending_completion: None,
            pending_hover: None,
            pending_definition: None,
            pending_format: None,
            pending_rename: None,
            completion_all: Vec::new(),
            completion_incomplete: false,
            completion_from_lsp: false,
            quick_input_mode: QuickInputMode::Default,
            terminal_dirty_since: None,
            fs_watcher: sabicode_fs::WorkspaceWatcher::new(&workspace_root_for_watch),
            fs_dirty_since: None,
            pending_format_save: None,
            picker: Default::default(),
            remote: remote_view::RemoteState {
                auto_forward: initial_auto_forward_ports,
                ..Default::default()
            },
            notifications_open: false,
            deferred_command: None,
            ext: Default::default(),
            xh: Default::default(),
            files: Default::default(),
            explorer: Default::default(),
            menubar: Default::default(),
            theme_pick: Vec::new(),
            nav: Default::default(),
            scale_factor: 1.0,
            viewport_width: 1360.0,
            viewport_height: 860.0,
            sidebar_width: initial_sidebar_w,
            panel_height: initial_panel_h,
            panel_maximized: false,
            split_ratio: initial_split_ratio,
            sash_drag: None,
            tab_drag: None,
            editor_bounds: [
                std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
                std::rc::Rc::new(std::cell::Cell::new(Bounds::default())),
            ],
            editor_row_width: std::rc::Rc::new(std::cell::Cell::new(0.0)),
            hscroll_drag: None,
            vscroll_drag: None,
            search_scroll: UniformListScrollHandle::new(),
            metrics: view_options::TextMetrics::default(),
            zoom: view_options::ZoomState::default(),
            update: update_view::UpdateState::default(),
            settings_ui: settings_editor::SettingsEditorState::default(),
            keybindings_ui: keybindings_editor::KeybindingsEditorState::default(),
            terminal_selecting: false,
            terminal_find_open: false,
            terminal_find_query: String::new(),
            terminal_find_case: false,
            terminal_find_matches: Vec::new(),
            terminal_find_idx: 0,
            minimap_drag: None,
            xf: Default::default(),
            dbg: Default::default(),
            tasks: Default::default(),
            lang: Default::default(),
            quick_input_select_all: false,
            wv: Default::default(),
        };
        wb.files.untitled = restored_untitled_max;
        wb.pending_media_webviews = initial_media_tabs;
        // Groups whose editors are gone (deleted files, untitled editors without a backup) are not restored.
        for g in (0..wb.group_count()).rev() {
            if wb.group_count() > 1 && wb.group_tabs(g).is_empty() {
                wb.remove_empty_group(g);
            }
        }
        wb.sync_grid_flags();
        // If launched with a `.code-workspace` file, load its multi-root folders & settings automatically.
        if let Some(ws_path) = initial_ws_file {
            wb.open_code_workspace_file(&ws_path);
        }
        // Installed extensions: themes, grammars, snippets, keybindings and setting defaults.
        perf::phase("workbench_fields");
        wb.reload_extension_contributions();
        perf::phase("contributions");
        wb.debug_init();
        wb
    }

    /// Re-indexes the workspace (files, heuristic symbols), git status and quick-diff HEAD texts on the
    /// background executor, then applies the result on the UI thread. Stale results are discarded.
    fn spawn_workspace_refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_requested = false;
        self.git_refresh_requested = false;
        self.refresh_generation += 1;
        self.git_generation += 1;
        let (generation, git_generation) = (self.refresh_generation, self.git_generation);
        let root = self.workspace_root.clone();
        let root_pairs = self.workspace_root_pairs();
        let open_paths: Vec<PathBuf> = self
            .all_tabs()
            .filter_map(|t| t.file_path.clone())
            .collect();
        cx.spawn(async move |this, cx| {
            let (files, engine, git, heads) = cx
                .background_executor()
                .spawn(async move {
                    let files = sabicode_search::index_workspace_roots(&root_pairs, 3000, true);
                    let engine = LspIntelligenceEngine::new(&root, &files);
                    let mut git = query_repository_state(&root);
                    // Aggregate Git working-tree/staged changes from secondary roots in multi-root workspaces.
                    for (extra_root, _) in root_pairs.iter().skip(1) {
                        let extra_git = query_repository_state(extra_root);
                        if extra_git.is_git_repo {
                            git.is_git_repo = true;
                            for c in extra_git.staged_changes {
                                if !git.staged_changes.iter().any(|x| x.path == c.path) {
                                    git.staged_changes.push(c);
                                }
                            }
                            for c in extra_git.working_tree_changes {
                                if !git.working_tree_changes.iter().any(|x| x.path == c.path) {
                                    git.working_tree_changes.push(c);
                                }
                            }
                        }
                    }
                    let heads: Vec<(PathBuf, Option<String>)> = open_paths
                        .into_iter()
                        .map(|p| {
                            let r = root_pairs
                                .iter()
                                .find(|(rp, _)| p.starts_with(rp))
                                .map(|(rp, _)| rp.as_path())
                                .unwrap_or(root.as_path());
                            let h = git_show_head_file(r, &p);
                            (p, h)
                        })
                        .collect();
                    (files, engine, git, heads)
                })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if wb.refresh_generation != generation {
                    return;
                }
                wb.indexed_files = files;
                wb.xh_activate("workspaceContains");
                let diagnostics = std::mem::take(&mut wb.lsp_engine.diagnostics);
                wb.lsp_engine = engine;
                // Language-server diagnostics are owned by the LSP client, not the heuristic scan.
                if wb.lsp_engine.diagnostics.is_empty() {
                    wb.lsp_engine.diagnostics = diagnostics;
                } else {
                    wb.explorer.decorations.invalidate_diagnostics();
                }
                if wb.git_generation == git_generation {
                    wb.apply_git_state(git);
                }
                for (path, head) in heads {
                    for tab in wb.tabs.iter_mut().chain(wb.split_tabs.iter_mut()).chain(wb.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                        if tab.file_path.as_deref() == Some(path.as_path()) {
                            tab.git_head_text = head.clone();
                        }
                    }
                }
                wb.indexing = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Runs `git status` on the background executor (after stage / unstage / commit / save).
    fn spawn_git_refresh(&mut self, cx: &mut Context<Self>) {
        self.git_refresh_requested = false;
        self.git_generation += 1;
        let generation = self.git_generation;
        let root = self.workspace_root.clone();
        cx.spawn(async move |this, cx| {
            let git = cx
                .background_executor()
                .spawn(async move { query_repository_state(&root) })
                .await;
            let _ = this.update(cx, |wb: &mut SabiWorkbench, cx| {
                if wb.git_generation == generation {
                    wb.apply_git_state(git);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_git_state(&mut self, mut git: GitRepositoryState) {
        git.staged_expanded = self.git_state.staged_expanded || !self.git_state.is_git_repo;
        git.changes_expanded = self.git_state.changes_expanded || !self.git_state.is_git_repo;
        self.git_state = git;
        self.explorer.decorations.invalidate_git();
    }

    /// Surfaces git command failures in the status bar instead of silently dropping them.
    fn report_git(&mut self, action: &str, res: Result<(), String>) {
        if let Err(e) = res {
            self.status_message = format!("Git {action} failed: {e}");
        }
    }

    /// Reloads open tabs for `paths` from disk in place (preserving shared buffers across splits),
    /// skipping tabs with unsaved edits. Returns the titles of dirty tabs left untouched.
    fn reload_clean_tabs(&mut self, paths: &[PathBuf]) -> Vec<String> {
        let mut skipped = Vec::new();
        let mut reloaded_paths: HashSet<PathBuf> = HashSet::new();
        for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
            if tab.diff.as_ref().is_some_and(|d| d.modified_readonly) || tab.is_non_text_special() {
                continue;
            }
            let Some(p) = tab.file_path.clone() else { continue };
            if !paths.iter().any(|x| x == &p) {
                continue;
            }
            if tab.is_dirty() {
                if !skipped.contains(&tab.title) {
                    skipped.push(tab.title.clone());
                }
                continue;
            }
            if !reloaded_paths.contains(&p)
                && let Ok(decoded) = sabicode_fs::read_text_file(&p)
            {
                tab.buffer.replace_all_text(&decoded.text);
                tab.encoding = decoded.encoding;
                reloaded_paths.insert(p.clone());
            }
            if reloaded_paths.contains(&p) {
                tab.disk_stamp = sabicode_editor::read_disk_stamp(&p);
                tab.disk_conflict = None;
                tab.clamp_cursors();
            }
        }
        skipped
    }

    fn dirty_open_paths(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
            .filter(|t| t.is_dirty())
            .filter_map(|t| t.file_path.clone())
            .collect()
    }

    /// Two-step discard (VS Code shows a modal confirmation before discarding).
    pub fn request_discard(&mut self, rel: String, status: sabicode_git::GitFileStatus, full_path: PathBuf) {
        if self.pending_discard.as_deref() != Some(rel.as_str()) {
            let what = if status == sabicode_git::GitFileStatus::Untracked {
                "DELETE the untracked file"
            } else {
                "discard all changes in"
            };
            self.status_message = format!("Click discard again to {what} '{rel}' (this cannot be undone)");
            self.pending_discard = Some(rel);
            return;
        }
        self.pending_discard = None;
        let res = git_discard_file(&self.workspace_root, &rel, status);
        let ok = res.is_ok();
        self.report_git("discard", res);
        if ok {
            self.status_message = format!("Discarded changes in '{rel}'");
            // Refresh open editors of this file so they don't show stale content.
            for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                if tab.file_path.as_deref() == Some(full_path.as_path()) && !tab.is_dirty() {
                    tab.git_head_text = git_show_head_file(&self.workspace_root, &full_path);
                }
            }
            self.reload_clean_tabs(&[full_path]);
        }
        self.refresh_tree();
    }

    /// Refreshes the visible Explorer rows now and schedules a background re-index + git refresh.
    /// Applies file watcher events: reloads open editors without unsaved changes whose file changed on disk
    /// (VS Code's `TextFileEditorModel` auto-reload), and after 300ms of quiet refreshes the Explorer,
    /// the Quick Open index and git. Returns true if something visible changed.
    fn handle_fs_events(&mut self, now: std::time::Instant) -> bool {
        let Some(w) = &self.fs_watcher else { return false };
        let changed = w.drain();
        let mut visible = false;
        if !changed.is_empty() {
            self.fs_dirty_since = Some(now);
            let git_meta = changed.iter().any(|p| p.components().any(|c| c.as_os_str() == ".git"));
            if git_meta {
                self.git_refresh_requested = true;
            }
            // Notify running language servers (`workspace/didChangeWatchedFiles`) for non-.git events.
            let lsp_changes: Vec<(PathBuf, u8)> = changed
                .iter()
                .filter(|p| !p.components().any(|c| c.as_os_str() == ".git"))
                .map(|p| (p.clone(), if p.exists() { 2 } else { 3 }))
                .collect();
            self.lsp.did_change_watched_files(&lsp_changes);
            let mut reloaded_clean: HashSet<PathBuf> = HashSet::new();
            let mut conflicts: Vec<(PathBuf, Option<sabicode_editor::DiskConflict>)> = Vec::new();
            for tab in self.tabs.iter_mut().chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut())) {
                if tab.diff.as_ref().is_some_and(|d| d.modified_readonly) || tab.is_non_text_special() {
                    continue;
                }
                let Some(path) = tab.file_path.clone() else { continue };
                if !changed.contains(&path) {
                    continue;
                }
                if tab.buffer.is_dirty() {
                    if !path.exists() {
                        if tab.disk_conflict != Some(sabicode_editor::DiskConflict::Deleted) {
                            conflicts.push((path, Some(sabicode_editor::DiskConflict::Deleted)));
                            visible = true;
                        }
                    } else {
                        let now_stamp = sabicode_editor::read_disk_stamp(&path);
                        if now_stamp != tab.disk_stamp
                            && sabicode_fs::read_text_file(&path).is_ok_and(|d| d.text != tab.buffer.text())
                            && tab.disk_conflict != Some(sabicode_editor::DiskConflict::Modified)
                        {
                            conflicts.push((path, Some(sabicode_editor::DiskConflict::Modified)));
                            visible = true;
                        }
                    }
                    continue;
                }
                if !reloaded_clean.contains(&path)
                    && let Ok(decoded) = sabicode_fs::read_text_file(&path)
                    && decoded.text != tab.buffer.text()
                {
                    tab.buffer.replace_all_text(&decoded.text);
                    tab.encoding = decoded.encoding;
                    reloaded_clean.insert(path.clone());
                    visible = true;
                }
                tab.disk_stamp = sabicode_editor::read_disk_stamp(&path);
                tab.disk_conflict = None;
                tab.clamp_cursors();
            }
            for (path, conflict) in conflicts {
                self.set_disk_conflict_for_path(&path, conflict);
            }
        } else if self
            .fs_dirty_since
            .is_some_and(|t| now.duration_since(t) > std::time::Duration::from_millis(300))
        {
            self.fs_dirty_since = None;
            self.refresh_tree();
            self.refresh_requested = true;
            visible = true;
        }
        visible
    }

    pub fn refresh_tree(&mut self) {
        self.rebuild_explorer_tree_rows();
        self.refresh_requested = true;
    }

    /// Schedules a background `git status` (applied within one poll tick, ~33 ms).
    pub fn refresh_git_state(&mut self) {
        self.git_refresh_requested = true;
    }

    pub fn toggle_dir(&mut self, dir_path: &Path) {
        if !self.expanded_dirs.remove(dir_path) {
            self.expanded_dirs.insert(dir_path.to_path_buf());
        }
        self.rebuild_explorer_tree_rows();
    }

    pub fn active_tab(&self) -> Option<&EditorTab> {
        let g = self.focused_group;
        let idx = self.group_active_idx(g);
        self.group_tabs(g).get(idx).or_else(|| self.tabs.get(self.active_tab_idx))
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut EditorTab> {
        let g = self.focused_group;
        let idx = self.group_active_idx(g);
        match g {
            0 => self.tabs.get_mut(idx),
            1 if self.split_editor_active => self.split_tabs.get_mut(idx),
            n if n >= 2 && n - 2 < self.extra_groups.len() => self.extra_groups[n - 2].tabs.get_mut(idx),
            _ => self.tabs.get_mut(self.active_tab_idx),
        }
    }

    /// Returns the workspace folder root containing `path`, falling back to `self.workspace_root`.
    pub(crate) fn repo_root_for_path(&self, path: &Path) -> PathBuf {
        self.workspace_root_for_path(path)
    }

    /// Pushes `tab` into the currently focused editor group and makes it active.
    pub(crate) fn push_editor_tab_in_focused_group(&mut self, tab: EditorTab) {
        self.leave_custom_editors();
        let g = if self.focused_group < self.group_count() {
            self.focused_group
        } else {
            0
        };
        if let Some(tabs) = self.group_tabs_mut(g) {
            tabs.push(tab);
            let new_idx = tabs.len() - 1;
            self.set_group_active_idx(g, new_idx);
        }
        self.input_focus = InputFocus::Editor;
    }

    pub fn open_or_focus_file(&mut self, path: &Path) {
        self.open_or_focus_file_with_preview(path, false);
    }

    /// Opens or focuses `path`. When `preview` is true (`workbench.editor.enablePreview`), reuses an
    /// existing unmodified preview tab in the target group instead of accumulating tabs.
    pub fn open_or_focus_file_with_preview(&mut self, path: &Path, preview: bool) {
        self.leave_custom_editors();
        if self.custom_editor_open(path) {
            return;
        }
        let target_group = if self.focused_group < self.group_count() {
            self.focused_group
        } else {
            0
        };
        let is_primary_file_tab = |t: &EditorTab| {
            t.diff.is_none()
                && !matches!(
                    t.special,
                    Some(
                        SpecialTab::MarkdownPreview { .. }
                            | SpecialTab::ImageDiff(_)
                            | SpecialTab::MergeEditor(_)
                    )
                )
                && t.file_path.as_deref() == Some(path)
        };
        let existing_idx = self.group_tabs(target_group).iter().position(is_primary_file_tab);
        if let Some(idx) = existing_idx {
            self.set_group_active_idx(target_group, idx);
            if !preview
                && let Some(tabs) = self.group_tabs_mut(target_group)
                && let Some(t) = tabs.get_mut(idx)
            {
                t.preview = false;
            }
            self.maybe_auto_reveal_active_file(path);
            return;
        }

        let shared_live = self
            .all_tabs()
            .find(|t| {
                t.file_path.as_deref() == Some(path)
                    && t.special.is_none()
                    && !t.diff.as_ref().is_some_and(|d| d.modified_readonly)
            })
            .map(|found| {
                let mut shared = found.share_view();
                if found.diff.is_some()
                    && let Some(name) = path.file_name().and_then(|n| n.to_str())
                {
                    shared.title = name.to_string();
                }
                shared
            });

        let auto_play = self.config.get_bool("mediaPreview.video.autoPlay").unwrap_or(false);
        let loop_video = self.config.get_bool("mediaPreview.video.loop").unwrap_or(false);
        let new_tab = if let Some(shared) = shared_live {
            Some(shared)
        } else if let Ok(mut tab) =
            EditorTab::open_file_smart(path, &self.syntax_registry, auto_play, loop_video)
        {
            if tab.special.is_none() && !tab.large_file {
                if self.config.get_bool("editor.detectIndentation").unwrap_or(true) {
                    tab.apply_detected_indentation();
                }
                let root = self.repo_root_for_path(path);
                tab.git_head_text = git_show_head_file(&root, path);
            }
            Some(tab)
        } else {
            None
        };
        let Some(mut tab) = new_tab else {
            return;
        };
        let queued_media_id = matches!(tab.special, Some(SpecialTab::Media(_))).then_some(tab.id);
        tab.preview = preview;

        // If opening in preview mode, replace any existing unmodified unpinned preview tab in the target group.
        let mut replaced_path: Option<(PathBuf, String)> = None;
        if let Some(tabs) = self.group_tabs_mut(target_group) {
            if preview
                && let Some(pidx) = tabs
                    .iter()
                    .position(|t| t.preview && !t.pinned && !t.is_dirty() && t.webview.is_none())
            {
                let old = std::mem::replace(&mut tabs[pidx], tab);
                if let Some(p) = old.file_path {
                    replaced_path = Some((p, old.language.id));
                }
                self.set_group_active_idx(target_group, pidx);
            } else {
                tabs.push(tab);
                let new_idx = tabs.len() - 1;
                self.set_group_active_idx(target_group, new_idx);
            }
        }
        if let Some((old_p, old_lang)) = replaced_path
            && !self.all_tabs().any(|t| t.file_path.as_ref() == Some(&old_p))
        {
            self.lsp.did_close(&old_p, &old_lang);
            self.lsp_synced.remove(&old_p);
        }
        if let Some(id) = queued_media_id {
            self.pending_media_webviews.push(id);
        }
        self.maybe_auto_reveal_active_file(path);
    }

    /// Handles files/folders dropped from the OS file manager onto the editor area.
    /// Files are opened directly (respecting Image Viewer, Media Player, Binary Guard & Large File Mode).
    pub(crate) fn drop_external_paths_into_editor(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let mut opened = 0usize;
        let mut dirs = 0usize;
        for p in paths {
            if p.is_file() {
                self.open_or_focus_file(p);
                opened += 1;
            } else if p.is_dir() {
                dirs += 1;
            }
        }
        if opened > 0 {
            self.input_focus = InputFocus::Editor;
            if opened > 1 {
                self.status_message = format!("Opened {opened} dropped files.");
            }
        } else if dirs > 0 {
            self.status_message = "Drop folders onto Explorer to copy them into the workspace.".into();
        }
    }

    /// Pins or unpins the tab in any group, keeping pinned tabs grouped at the start of the tab strip.
    pub(crate) fn set_tab_pinned(&mut self, group_idx: usize, tab_idx: usize, pinned: bool) {
        let active_cur = self.group_active_idx(group_idx);
        let Some(list) = self.group_tabs_mut(group_idx) else {
            return;
        };
        if tab_idx >= list.len() || list[tab_idx].pinned == pinned {
            return;
        }
        let active_id = list.get(active_cur).map(|t| t.id);
        let mut tab = list.remove(tab_idx);
        tab.pinned = pinned;
        if pinned {
            tab.preview = false;
        }
        let insert_at = list.iter().filter(|t| t.pinned).count();
        list.insert(insert_at, tab);
        if let Some(aid) = active_id
            && let Some(pos) = list.iter().position(|t| t.id == aid)
        {
            self.set_group_active_idx(group_idx, pos);
        }
    }

    /// `moveEditorToNextGroup` / `moveEditorToPreviousGroup` (`editorCommands.ts` `moveActiveEditor`): moves the
    /// active editor to the next or previous group in grid order; with no next group, splits one off to the right.
    fn move_active_tab_between_groups(&mut self, to_right: bool) {
        let src = self.focused_group;
        let idx = self.group_active_idx(src);
        if idx >= self.group_tabs(src).len() {
            return;
        }
        let order = self.editor_grid.leaf_order();
        let pos = order.iter().position(|&g| g == src).unwrap_or(0);
        let target = if to_right {
            order.get(pos + 1).copied()
        } else {
            pos.checked_sub(1).and_then(|p| order.get(p).copied())
        };
        match target {
            Some(to) => {
                let end = self.group_tabs(to).len();
                self.move_tab_to_group(src, idx, to, end);
            }
            None if to_right => self.drop_tab_to_split_edge(src, idx, src, editor_grid::GroupDirection::Right),
            None => {}
        }
    }

    /// Completes a drag-to-reorder, cross-group tab move, or editor edge-drop split (`editorDropTarget.ts`).
    pub(crate) fn finish_tab_drag(&mut self) {
        let Some(drag) = self.tab_drag.take() else { return };
        if !drag.moved {
            return;
        }
        // 1. Dropped onto an editor group's Left/Right/Top/Bottom edge -> create a new split group there!
        if let Some((target_group, editor_grid::DropZone::Split(dir))) = drag.drop_zone {
            self.drop_tab_to_split_edge(drag.from_group, drag.from_idx, target_group, dir);
            return;
        }
        // 2. Dropped onto the center of another editor group -> move tab into that group.
        let (to_group, raw_to_idx) = if let Some((target_group, editor_grid::DropZone::Center)) = drag.drop_zone {
            (target_group, self.group_tabs(target_group).len())
        } else if let (Some(g), Some(i)) = (drag.over_group, drag.over_idx) {
            (g, i)
        } else {
            return;
        };

        if drag.from_group == to_group {
            let active_cur = self.group_active_idx(to_group);
            let Some(list) = self.group_tabs_mut(to_group) else { return };
            if drag.from_idx >= list.len() {
                return;
            }
            let active_id = list.get(active_cur).map(|t| t.id);
            let tab = list.remove(drag.from_idx);
            let pinned_count = list.iter().filter(|t| t.pinned).count();
            let mut target = if raw_to_idx > drag.from_idx {
                raw_to_idx.saturating_sub(1)
            } else {
                raw_to_idx
            };
            target = if tab.pinned {
                target.min(pinned_count)
            } else {
                target.clamp(pinned_count, list.len())
            };
            list.insert(target, tab);
            if let Some(aid) = active_id
                && let Some(pos) = list.iter().position(|t| t.id == aid)
            {
                self.set_group_active_idx(to_group, pos);
            }
        } else {
            self.move_tab_to_group(drag.from_group, drag.from_idx, to_group, raw_to_idx);
        }
    }

    /// Moves tab `from_idx` of `from_group` to position `raw_to_idx` of another group (kept inside or after
    /// its pinned prefix) and focuses it; a source group left empty is closed.
    fn move_tab_to_group(&mut self, from_group: usize, from_idx: usize, to_group: usize, raw_to_idx: usize) {
        if from_group == to_group || to_group >= self.group_count() {
            return;
        }
        let Some(src) = self.group_tabs_mut(from_group) else { return };
        if from_idx >= src.len() {
            return;
        }
        let mut tab = src.remove(from_idx);
        let src_empty = src.is_empty();
        let src_len = src.len();
        if !src_empty {
            let cur = self.group_active_idx(from_group);
            if cur >= src_len {
                self.set_group_active_idx(from_group, src_len - 1);
            }
        }
        tab.preview = false;
        if let Some(dst) = self.group_tabs_mut(to_group) {
            let pinned_count = dst.iter().filter(|t| t.pinned).count();
            let target = if tab.pinned {
                raw_to_idx.min(pinned_count)
            } else {
                raw_to_idx.clamp(pinned_count, dst.len())
            };
            dst.insert(target, tab);
            self.set_group_active_idx(to_group, target);
            self.focused_group = to_group;
        }
        if src_empty && self.editor_grid.leaf_count() > 1 {
            let dest_after = if from_group < to_group { to_group - 1 } else { to_group };
            self.remove_empty_group(from_group);
            self.focused_group = dest_after;
        }
        self.input_focus = InputFocus::Editor;
    }

    pub fn open_file_at_location(&mut self, path: &Path, line_0based: usize, col_0based: usize) {
        self.open_or_focus_file(path);
        if let Some(tab) = self.active_tab_mut() {
            tab.reveal_line_column(line_0based, col_0based);
        }
        self.input_focus = InputFocus::Editor;
    }

    pub fn close_tab(&mut self, idx: usize) {
        self.close_tab_in_group(0, idx);
    }

    pub fn close_split_tab(&mut self, idx: usize) {
        self.close_tab_in_group(1, idx);
    }

    pub fn split_editor_right(&mut self) {
        self.split_editor_in_direction(editor_grid::GroupDirection::Right);
    }

    /// Renders single-line input text with a live caret and selection highlight when focused.
    pub(crate) fn render_text_input(&self, focus: InputFocus, text: &str, placeholder: &str, focused: bool) -> gpui::Div {
        let cursor = self.input_cursors.get(focus, text);
        text_input::render_single_line(
            text,
            placeholder,
            focused,
            cursor,
            self.c("input.foreground", 0xCCCCCC),
            self.c("input.placeholderForeground", 0x868686),
            self.c("editor.selectionBackground", 0x264F78),
            self.c("editorCursor.foreground", 0xAEAFAD),
        )
    }

    /// Renders multi-line input text (SCM commit message) with live caret and selection highlight.
    pub(crate) fn render_multiline_input(&self, focus: InputFocus, text: &str, placeholder: &str, focused: bool) -> gpui::Div {
        let cursor = self.input_cursors.get(focus, text);
        text_input::render_multiline(
            text,
            placeholder,
            focused,
            cursor,
            self.c("input.foreground", 0xCCCCCC),
            self.c("input.placeholderForeground", 0x868686),
            self.c("editor.selectionBackground", 0x264F78),
            self.c("editorCursor.foreground", 0xAEAFAD),
        )
    }

    /// Runs workspace text search off the UI thread, cancelling any prior in-flight search.
    pub fn run_workspace_search(&mut self, cx: &mut Context<Self>) {
        if let Some(prev) = self.search_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        if self.search_pattern.pattern.trim().is_empty() {
            self.search_results = WorkspaceSearchResult::default();
            self.search_error = None;
            self.search_in_flight = false;
            return;
        }
        let mut query = TextSearchQuery::new(self.search_pattern.clone());
        query.use_ignore_files = self.search_use_ignore;
        if !self.search_include.trim().is_empty() {
            query.include_pattern = Some(self.search_include.clone());
        }
        if !self.search_exclude.trim().is_empty() {
            query.exclude_pattern = Some(self.search_exclude.clone());
        }
        let root_pairs = self.workspace_root_pairs();
        let files = self.indexed_files.clone();
        let use_ignore = self.search_use_ignore;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = Some(Arc::clone(&cancel));
        self.search_in_flight = true;
        self.search_error = None;

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let files_to_search = if use_ignore && !files.is_empty() {
                        files
                    } else {
                        sabicode_search::index_workspace_roots(&root_pairs, 20_000, use_ignore)
                    };
                    sabicode_search::search_workspace_roots_cancellable(
                        &root_pairs,
                        &files_to_search,
                        &query,
                        &cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |wb, cx| {
                if wb.search_generation != generation {
                    return;
                }
                wb.search_in_flight = false;
                wb.search_cancel = None;
                match result {
                    Ok(res) => {
                        wb.search_results = res;
                        wb.search_error = None;
                    }
                    Err(err) => {
                        wb.search_results = WorkspaceSearchResult::default();
                        wb.search_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn run_workspace_replace_all(&mut self, cx: &mut Context<Self>) {
        if self.search_results.file_matches.is_empty() {
            return;
        }
        // Never rewrite a file on disk underneath an editor with unsaved edits: those edits would be
        // lost on reload or clobber the replacement on the next save.
        let dirty = self.dirty_open_paths();
        let (targets, skipped): (Vec<_>, Vec<_>) = self
            .search_results
            .file_matches
            .iter()
            .cloned()
            .partition(|fm| !dirty.iter().any(|d| d == &fm.path));
        match replace_all_in_workspace(&targets, &self.search_pattern, &self.search_replace_text) {
            Ok((replaced, files_mod)) => {
                let changed: Vec<PathBuf> = targets.iter().map(|fm| fm.path.clone()).collect();
                self.reload_clean_tabs(&changed);
                self.status_message = format!(
                    "Replaced {replaced} occurrences across {files_mod} files with '{}'",
                    self.search_replace_text
                );
                if !skipped.is_empty() {
                    let names: Vec<&str> = skipped.iter().map(|fm| fm.file_name.as_str()).collect();
                    self.status_message.push_str(&format!(
                        " — skipped {} file(s) with unsaved changes: {}",
                        skipped.len(),
                        names.join(", ")
                    ));
                }
                self.run_workspace_search(cx);
            }
            Err(e) => self.status_message = format!("Replace failed: {e}"),
        }
    }

    pub fn open_quick_input(&mut self, command_mode: bool) {
        self.quick_input_open = true;
        self.quick_input_mode = QuickInputMode::Default;
        self.quick_input_query = if command_mode {
            ">".to_string()
        } else {
            String::new()
        };
        self.quick_input_select_all = false;
        self.input_cursors.set_end(InputFocus::QuickInput, &self.quick_input_query);
        self.quick_input_selected_idx = 0;
        self.input_focus = InputFocus::QuickInput;
    }

    pub fn filtered_palette_commands(&self) -> Vec<(PaletteCommandEntry, i32)> {
        let q = self
            .quick_input_query
            .trim_start()
            .strip_prefix('>')
            .unwrap_or(&self.quick_input_query)
            .trim();
        let entries = self.commands.list_commands().into_iter().filter_map(|d| {
            let title = d.title?;
            Some(PaletteCommandEntry {
                keybinding: self.keybindings.label_for_command(&d.id).unwrap_or_default(),
                category: d.category.unwrap_or_default(),
                title,
                id: d.id,
            })
        });
        if q.is_empty() {
            // Sorted by what the list shows, "Category: Title" (`CommandsQuickAccessProvider`).
            let label = |c: &PaletteCommandEntry| {
                if c.category.is_empty() { c.title.to_lowercase() } else { format!("{}: {}", c.category, c.title).to_lowercase() }
            };
            let mut all: Vec<(String, PaletteCommandEntry)> = entries.map(|c| (label(&c), c)).collect();
            all.sort_by(|a, b| a.0.cmp(&b.0));
            return all.into_iter().map(|(_, c)| (c, 1)).collect();
        }
        let mut out: Vec<(PaletteCommandEntry, i32)> = entries
            .filter_map(|cmd| {
                let full_label = if cmd.category.is_empty() { cmd.title.clone() } else { format!("{}: {}", cmd.category, cmd.title) };
                let sc = score_item_fuzzy(&full_label, Some(&cmd.id), None, q, true);
                (sc.score > 0).then_some((cmd, sc.score))
            })
            .collect();
        out.sort_by(|a, b| b.1.cmp(&a.1));
        out
    }

    pub fn filtered_quick_open_files(&self) -> Vec<QuickOpenFileMatch> {
        quick_open_files(&self.indexed_files, &self.quick_input_query, 80)
    }

    /// Extracts all document symbols (`fn`, `struct`, `enum`, `trait`, `const`) from the active editor tab for Outline & `@` Quick Open.
    pub fn active_document_symbols(&self) -> Vec<WorkspaceSymbol> {
        if let Some(syms) = self.lang_document_symbols() {
            return syms;
        }
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let path = tab
            .file_path
            .as_deref()
            .unwrap_or_else(|| Path::new(&tab.title));
        let rel = path
            .strip_prefix(&self.workspace_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        extract_document_symbols(path, &rel, &tab.buffer.text())
    }

    pub fn filtered_document_symbols(&self) -> Vec<WorkspaceSymbol> {
        let q = self
            .quick_input_query
            .trim_start()
            .strip_prefix('@')
            .unwrap_or(&self.quick_input_query)
            .trim();
        let syms = self.active_document_symbols();
        if q.is_empty() {
            return syms;
        }
        let mut ranked: Vec<(WorkspaceSymbol, i32)> = syms
            .into_iter()
            .filter_map(|s| {
                let sc = score_item_fuzzy(&s.name, Some(&s.signature), None, q, true);
                if sc.score > 0 {
                    Some((s, sc.score))
                } else {
                    None
                }
            })
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        ranked.into_iter().map(|(s, _)| s).collect()
    }

    // ------------------------------------------------------------------------------------------
    // Language features: language servers when installed, heuristic engine as a fallback.
    // ------------------------------------------------------------------------------------------

    /// Sends `didOpen` / `didChange` for every open file whose buffer changed since the last sync.
    pub fn lsp_sync_all(&mut self) {
        let todo: Vec<(PathBuf, String, u64)> = self
            .tabs
            .iter()
            .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
            .filter_map(|t| {
                if !t.is_plain_text_editor() && t.diff.is_none() {
                    return None;
                }
                if t.diff.as_ref().is_some_and(|d| d.modified_readonly) || t.large_file {
                    return None;
                }
                let p = t.file_path.as_ref()?;
                let v = t.buffer.version();
                (self.lsp_synced.get(p) != Some(&v)).then(|| (p.clone(), t.language.id.clone(), v))
            })
            .collect();
        for (path, lang, version) in todo {
            self.lsp_synced.insert(path.clone(), version);
            if !self.lsp.supports(&lang) {
                continue;
            }
            let text = self
                .tabs
                .iter()
                .chain(self.split_tabs.iter()).chain(self.extra_groups.iter().flat_map(|g| g.tabs.iter()))
                .find(|t| !t.diff.as_ref().is_some_and(|d| d.modified_readonly) && t.file_path.as_deref() == Some(path.as_path()))
                .map(|t| t.buffer.text());
            if let Some(text) = text {
                self.lsp.sync_document(&path, &lang, version as i64, &text);
            }
            if let Some(reason) = self.lsp.take_unavailable_reason(&lang) {
                self.status_message = reason;
            }
        }
    }

    /// `(path, language, caret position)` of the active editor if a language server handles it.
    fn active_lsp_target(&mut self) -> Option<(PathBuf, String, (usize, usize))> {
        let tab = self.active_tab()?;
        let path = tab.file_path.clone()?;
        let lang = tab.language.id.clone();
        let pos = tab.primary_lsp_position();
        self.lsp.supports(&lang).then_some((path, lang, pos))
    }

    /// Opens the Suggest widget (`Ctrl+Space`, trigger characters, or quick suggestions while typing).
    pub fn trigger_suggest(&mut self, trigger: Option<char>) {
        self.xh_request_completion(trigger);
        if let Some((path, lang, (line, col))) = self.active_lsp_target() {
            self.lsp_sync_all();
            if let Some(client) = self.lsp.client_for(&lang) {
                self.pending_completion = Some(client.completion(&path, line, col, trigger));
                return;
            }
        }
        // Fallback: workspace symbols + words of the document (VS Code's word-based suggestions).
        let Some(tab) = self.active_tab() else {
            return;
        };
        let (prefix, _) = tab.prefix_at_primary_cursor();
        let text = tab.buffer.text();
        self.completion_all = self.lsp_engine.compute_completions(&prefix, &text, 50);
        if let Some(emmet_item) = self.emmet_completion_item() {
            self.completion_all.insert(0, emmet_item);
        }
        self.completion_all.extend(self.snippet_completion_items());
        self.completion_all.extend(self.xf.completion_items.clone());
        self.completion_incomplete = false;
        self.completion_from_lsp = false;
        self.refilter_suggestions();
    }

    /// Filters and ranks the last completion result by the word prefix at the caret (client-side, like VS Code).
    fn refilter_suggestions(&mut self) {
        let prefix = self
            .active_tab()
            .map(|t| t.prefix_at_primary_cursor().0)
            .unwrap_or_default();
        let mut scored: Vec<(i32, CompletionItem)> = self
            .completion_all
            .iter()
            .filter_map(|item| {
                if prefix.is_empty() {
                    return Some((item.score, item.clone()));
                }
                let key = item.filter_text.as_deref().unwrap_or(&item.label);
                let s = score_fuzzy(key, &prefix, true).score;
                (s > 0).then(|| (s + item.score, item.clone()))
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.sort_text.cmp(&b.1.sort_text))
                .then_with(|| a.1.label.len().cmp(&b.1.label.len()))
        });
        self.suggest_items = scored.into_iter().take(50).map(|(_, i)| i).collect();
        self.suggest_open = !self.suggest_items.is_empty();
        self.suggest_selected_idx = 0;
    }

    fn emmet_config(&self) -> (HashMap<String, String>, Vec<String>) {
        let mut inc = HashMap::new();
        if let Some(serde_json::Value::Object(map)) = self.config.get("emmet.includeLanguages") {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    inc.insert(k, s.to_string());
                }
            }
        }
        let exc = match self.config.get("emmet.excludeLanguages") {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect(),
            _ => vec!["markdown".to_string()],
        };
        (inc, exc)
    }

    fn emmet_completion_item(&self) -> Option<CompletionItem> {
        if self.config.get_str("emmet.showExpandedAbbreviation").as_deref() == Some("never") {
            return None;
        }
        let tab = self.active_tab()?;
        let (inc, exc) = self.emmet_config();
        let (start_char, exp) = tab.emmet_expansion_at_cursor(&inc, &exc)?;
        // `defaultCompletionProvider.ts`: nothing on a line that starts with `//`, and in JS/TS files `this.x`
        // or brackets without `=` (`a[i]`) are code, not abbreviations.
        let rope = tab.buffer.rope();
        let line_start = rope.line_to_char(rope.char_to_line(start_char));
        if rope.chars_at(line_start).take(start_char - line_start).skip_while(|c| c.is_whitespace()).take(2).eq("//".chars()) {
            return None;
        }
        let abbr = exp.abbreviation.as_str();
        let brackets_without_eq =
            abbr.match_indices('[').any(|(i, _)| abbr[i + 1..].split_once(']').is_some_and(|(inner, _)| !inner.contains('=')));
        if matches!(tab.language.id.as_str(), "javascript" | "javascriptreact" | "typescript" | "typescriptreact")
            && (abbr.starts_with("this.") || brackets_without_eq)
        {
            return None;
        }
        let start_pos = tab.buffer.char_to_position(start_char);
        let end_pos = tab.buffer.char_to_position(tab.primary_cursor().head.min(tab.buffer.len_chars()));
        Some(CompletionItem {
            label: exp.abbreviation.clone(),
            insert_text: exp.preview.clone(),
            kind: sabicode_lsp::SymbolKind::Snippet,
            detail: "Emmet Abbreviation".into(),
            documentation: exp.preview,
            score: 10_000,
            sort_text: Some(format!("0000_{}", exp.abbreviation)),
            filter_text: Some(exp.abbreviation),
            text_edit: Some(sabicode_lsp::client::LspTextEdit {
                start: (start_pos.line, start_pos.character_utf16),
                end: (end_pos.line, end_pos.character_utf16),
                new_text: String::new(),
            }),
            additional_edits: Vec::new(),
            caret_offset: None,
            snippet_source: Some(exp.snippet),
        })
    }

    pub(crate) fn emmet_expand_active(&mut self) -> bool {
        let (inc, exc) = self.emmet_config();
        let expanded = self
            .active_tab_mut()
            .is_some_and(|t| t.is_plain_text_editor() && t.try_expand_emmet(&inc, &exc));
        if expanded {
            self.suggest_open = false;
            self.lsp_sync_all();
        }
        expanded
    }

    pub(crate) fn emmet_wrap_active(&mut self, abbr: &str) {
        let (inc, exc) = self.emmet_config();
        if let Some(tab) = self.active_tab_mut().filter(|t| t.is_plain_text_editor()) {
            if tab.emmet_wrap_with_abbreviation(abbr, &inc, &exc) {
                self.lsp_sync_all();
            } else {
                self.status_message = format!("Invalid Emmet abbreviation: '{abbr}'.");
            }
        }
    }

    pub fn accept_suggest_selection(&mut self) {
        let Some(item) = self.suggest_items.get(self.suggest_selected_idx).cloned() else {
            self.suggest_open = false;
            return;
        };
        self.suggest_open = false;
        self.pending_completion = None;
        if let Some(tab) = self.active_tab_mut() {
            let start = match &item.text_edit {
                Some(e) => tab.lsp_position_to_char(e.start),
                None => tab.prefix_at_primary_cursor().1.start,
            };
            let additional: Vec<TextEdit> = item
                .additional_edits
                .iter()
                .map(|e| TextEdit {
                    range: tab.lsp_position_to_char(e.start)..tab.lsp_position_to_char(e.end),
                    new_text: e.new_text.clone(),
                })
                .collect();
            if let Some(raw_snip) = &item.snippet_source {
                tab.insert_snippet(start, raw_snip, additional);
            } else {
                tab.apply_completion(start, &item.insert_text, item.caret_offset, additional);
            }
        }
    }

    /// `F12` Go to Definition.
    pub fn trigger_go_to_definition(&mut self) {
        if self.active_lsp_target().is_none() && self.xh_request_definition() {
            return;
        }
        if let Some((path, lang, (line, col))) = self.active_lsp_target() {
            self.lsp_sync_all();
            if let Some(client) = self.lsp.client_for(&lang) {
                self.pending_definition = Some(client.definition(&path, line, col));
                return;
            }
        }
        let word = self
            .active_tab()
            .and_then(|t| t.word_at_primary_cursor().map(|(w, _)| w));
        let Some(symbol_name) = word else {
            self.status_message = "No symbol under cursor".to_string();
            return;
        };
        if let Some(def) = self.lsp_engine.find_definition(&symbol_name).cloned() {
            self.open_file_at_location(&def.file_path, def.line, def.column);
        } else {
            self.status_message = format!("No definition found for '{symbol_name}'");
        }
    }

    /// Hover documentation (`Ctrl+K Ctrl+I` / `Alt+H`); toggles off if already shown.
    pub fn trigger_hover(&mut self) {
        if self.hover_info.is_some() {
            self.hover_info = None;
            return;
        }
        self.xh_request_hover();
        let word = self
            .active_tab()
            .and_then(|t| t.word_at_primary_cursor().map(|(w, _)| w))
            .unwrap_or_default();
        if let Some((path, lang, (line, col))) = self.active_lsp_target() {
            self.lsp_sync_all();
            if let Some(client) = self.lsp.client_for(&lang) {
                self.pending_hover = Some(client.hover(&path, line, col, &word));
                return;
            }
        }
        if !word.is_empty() {
            self.hover_info = self.lsp_engine.compute_hover(&word);
            if self.hover_info.is_none() {
                self.status_message = format!("No hover info for '{word}'");
            }
        }
    }

    /// `Shift+Alt+F` Format Document (language server formatting provider).
    pub fn format_document(&mut self) {
        if self.xh_prefers_extension_formatter() && self.xh_request_formatting() {
            return;
        }
        let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4) as u32;
        let insert_spaces = self.config.get_bool("editor.insertSpaces").unwrap_or(true);
        match self.active_lsp_target() {
            Some((path, lang, _)) => {
                self.lsp_sync_all();
                if let Some(c) = self.lsp.client_for(&lang) {
                    self.pending_format = Some(c.formatting(&path, tab_size, insert_spaces));
                }
            }
            None => self.status_message = "There is no formatter for this file type installed.".into(),
        }
    }

    /// `F2` Rename Symbol: asks for the new name in the Quick Input box.
    pub fn start_rename(&mut self) {
        if self.active_lsp_target().is_none() && !self.lang_has_ext("rename") {
            self.status_message = "Rename requires a language server for this file type.".into();
            return;
        }
        let Some((word, _)) = self.active_tab().and_then(|t| t.word_at_primary_cursor()) else {
            self.status_message = "No symbol at the cursor to rename.".into();
            return;
        };
        self.quick_input_open = true;
        self.quick_input_mode = QuickInputMode::Rename;
        self.quick_input_query = word;
        self.quick_input_select_all = true;
        self.input_cursors.select_all(InputFocus::QuickInput, &self.quick_input_query);
        self.quick_input_selected_idx = 0;
        self.input_focus = InputFocus::QuickInput;
    }

    fn commit_rename(&mut self) {
        let new_name = self.quick_input_query.trim().to_string();
        self.quick_input_open = false;
        self.quick_input_mode = QuickInputMode::Default;
        self.input_focus = InputFocus::Editor;
        if new_name.is_empty() {
            return;
        }
        if let Some((path, lang, (line, col))) = self.active_lsp_target() {
            self.lsp_sync_all();
            if let Some(c) = self.lsp.client_for(&lang) {
                self.pending_rename = Some(c.rename(&path, line, col, &new_name));
                return;
            }
        }
        self.lang_ext_rename(&new_name);
    }

    /// Diagnostic squiggles for the document at `path` (hints are not underlined, like VS Code's default).
    fn squiggles_for(&self, path: Option<&Path>) -> Vec<Squiggle> {
        let Some(path) = path else {
            return Vec::new();
        };
        self.lsp_engine
            .diagnostics
            .iter()
            .filter(|d| d.file_path == path)
            .filter_map(|d| {
                let (key, fallback) = match d.severity {
                    DiagnosticSeverity::Error => ("editorError.foreground", Rgba::new(0xF1, 0x4C, 0x4C, 0xFF)),
                    DiagnosticSeverity::Warning => ("editorWarning.foreground", Rgba::new(0xCC, 0xA7, 0x00, 0xFF)),
                    DiagnosticSeverity::Info => ("editorInfo.foreground", Rgba::new(0x37, 0x94, 0xFF, 0xFF)),
                    DiagnosticSeverity::Hint => return None,
                };
                Some(Squiggle {
                    start: sabicode_buffer::Position::new(d.line, d.column),
                    end: sabicode_buffer::Position::new(d.end_line, d.end_column),
                    color: self.theme.color_or(key, fallback),
                })
            })
            .collect()
    }

    /// `F8` / `Shift+F8`: Go to Next / Previous Problem in Files.
    pub(crate) fn goto_problem(&mut self, forward: bool) {
        let mut all = self.lsp_engine.diagnostics.clone();
        if all.is_empty() {
            self.status_message = "No problems have been detected in the workspace.".into();
            return;
        }
        all.sort_by(|a, b| (&a.file_path, a.line, a.column).cmp(&(&b.file_path, b.line, b.column)));
        let cur = self
            .active_tab()
            .and_then(|t| t.file_path.clone().map(|p| (p, t.primary_lsp_position())));
        let next = cur
            .and_then(|(p, (l, c))| {
                let at = |d: &&DiagnosticMarker| (&d.file_path, d.line, d.column).cmp(&(&p, l, c));
                if forward { all.iter().find(|d| at(d).is_gt()) } else { all.iter().rev().find(|d| at(d).is_lt()) }.cloned()
            })
            .unwrap_or_else(|| if forward { all[0].clone() } else { all[all.len() - 1].clone() });
        self.status_message = format!("{}: {}", next.file_name, next.message);
        self.open_file_at_location(&next.file_path, next.line, next.column);
    }

    /// Applies results arriving from language servers.
    fn handle_lsp_events(&mut self, events: Vec<LspEvent>) {
        let mut diagnostics_changed = false;
        for ev in events {
            if self.lang_lsp_event(&ev) {
                continue;
            }
            match ev {
                LspEvent::Diagnostics { path, items } => {
                    if items.is_empty() {
                        self.lsp_diagnostics.remove(&path);
                    } else {
                        self.lsp_diagnostics.insert(path, items);
                    }
                    diagnostics_changed = true;
                }
                LspEvent::Completion { request, items, is_incomplete } if self.pending_completion == Some(request) => {
                    self.pending_completion = None;
                    self.completion_all = items;
                    self.completion_all.extend(self.snippet_completion_items());
                    self.completion_all.extend(self.xf.completion_items.clone());
                    self.completion_incomplete = is_incomplete;
                    self.completion_from_lsp = true;
                    if self.input_focus == InputFocus::Editor {
                        self.refilter_suggestions();
                    }
                }
                LspEvent::Hover { request, info } if self.pending_hover == Some(request) => {
                    self.pending_hover = None;
                    match info {
                        Some(h) => self.hover_info = Some(h),
                        None => self.status_message = "No hover information.".into(),
                    }
                }
                LspEvent::Definition { request, locations } if self.pending_definition == Some(request) => {
                    self.pending_definition = None;
                    match locations.into_iter().next() {
                        Some((p, l, c)) => self.open_file_at_location(&p, l, c),
                        None => self.status_message = "No definition found.".into(),
                    }
                }
                LspEvent::Edits { request, path, edits } if self.pending_format == Some(request) => {
                    self.pending_format = None;
                    let n = edits.len();
                    if let Some(tab) = self
                        .tabs
                        .iter_mut()
                        .chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut()))
                        .find(|t| !t.diff.as_ref().is_some_and(|d| d.modified_readonly) && t.file_path.as_deref() == Some(path.as_path()))
                    {
                        tab.apply_position_edits(edits.into_iter().map(|e| (e.start, e.end, e.new_text)).collect());
                    }
                    if let Some((req, tab_id, _)) = self.pending_format_save.take()
                        && req == request
                    {
                        self.write_tab_now(tab_id);
                    } else {
                        self.status_message = if n == 0 {
                            "Document is already formatted.".into()
                        } else {
                            format!("Formatted document ({n} edits).")
                        };
                    }
                }
                LspEvent::WorkspaceEdit { request, changes } if self.pending_rename == Some(request) => {
                    self.pending_rename = None;
                    self.apply_workspace_edit(changes);
                }
                LspEvent::Error { request, message } => {
                    if let Some((req, tab_id, _)) = self.pending_format_save.take()
                        && req == request
                    {
                        self.pending_format = None;
                        self.write_tab_now(tab_id);
                        continue;
                    }
                    let ours = [
                        &mut self.pending_completion,
                        &mut self.pending_hover,
                        &mut self.pending_definition,
                        &mut self.pending_format,
                        &mut self.pending_rename,
                    ];
                    for slot in ours {
                        if *slot == Some(request) {
                            *slot = None;
                            self.status_message = message.clone();
                        }
                    }
                }
                _ => {}
            }
        }
        if diagnostics_changed {
            self.rebuild_diagnostics();
        }
    }

    /// Applies a rename's `WorkspaceEdit`: open documents are edited in their buffers (undoable, unsaved,
    /// like VS Code); other files are edited on disk, preserving their encoding.
    fn apply_workspace_edit(&mut self, changes: Vec<(PathBuf, Vec<LspTextEdit>)>) {
        let mut files = 0;
        let mut total = 0;
        for (path, edits) in changes {
            if edits.is_empty() {
                continue;
            }
            files += 1;
            total += edits.len();
            let converted: Vec<((usize, usize), (usize, usize), String)> =
                edits.into_iter().map(|e| (e.start, e.end, e.new_text)).collect();
            if let Some(tab) = self
                .tabs
                .iter_mut()
                .chain(self.split_tabs.iter_mut()).chain(self.extra_groups.iter_mut().flat_map(|g| g.tabs.iter_mut()))
                .find(|t| t.file_path.as_deref() == Some(path.as_path()))
            {
                tab.apply_position_edits(converted);
                continue;
            }
            match sabicode_fs::read_text_file(&path) {
                Ok(decoded) => {
                    let mut tmp = EditorTab::new_untitled("", &decoded.text, self.syntax_registry.detect_language(&path));
                    tmp.apply_position_edits(converted);
                    if let Err(e) = sabicode_fs::write_text_file_atomic(&path, &tmp.buffer.text(), decoded.encoding) {
                        self.status_message = format!("Rename failed for {}: {e}", path.display());
                        return;
                    }
                }
                Err(e) => {
                    self.status_message = format!("Rename failed for {}: {e}", path.display());
                    return;
                }
            }
        }
        self.status_message = format!("Rename: {total} edits in {files} file(s).");
        self.refresh_tree();
    }

    // ------------------------------------------------------------------------------------------
    // Commands
    // ------------------------------------------------------------------------------------------

    fn save_active_tab(&mut self) {
        if self.custom_save_active() {
            return;
        }
        if self.maybe_start_format_on_save() {
            return;
        }
        self.write_active_tab_now();
    }

    pub(crate) fn write_tab_now(&mut self, tab_id: u64) {
        let saved_active = (self.focused_group, self.active_tab_idx, self.active_split_tab_idx);
        if self.activate_tab_by_id(tab_id) {
            self.write_active_tab_now();
            (self.focused_group, self.active_tab_idx, self.active_split_tab_idx) = saved_active;
        }
    }

    fn write_active_tab_now(&mut self) {
        let cfg = Arc::clone(&self.config);
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.diff.as_ref().is_some_and(|d| d.modified_readonly)
            || tab.is_non_text_special()
            || matches!(tab.special, Some(SpecialTab::MarkdownPreview { .. }))
        {
            return;
        }
        Self::apply_save_participants_to_tab(&cfg, tab, false);
        match tab.save() {
            Ok(true) => {
                let title = tab.title.clone();
                let path = tab.file_path.clone();
                let lang = tab.language.id.clone();
                let text = tab.buffer.text();
                self.status_message = format!("Saved {title}");
                if let Some(p) = path {
                    self.record_local_history(&p, &text, "File Saved");
                    self.sync_saved_file_to_remote(&p, &text);
                    self.invalidate_blame_for(&p);
                    self.sync_disk_stamp_for_path(&p);
                    self.lsp_sync_all();
                    self.lsp.did_save(&p, &lang, &text);
                    self.reload_settings_if_needed(&p, &text);
                }
                self.refresh_git_state();
            }
            Ok(false) => self.status_message = "Untitled files cannot be saved yet.".into(),
            Err(e) => self.status_message = format!("Failed to save: {e}"),
        }
    }

    /// Saving `keybindings.json` / `settings.json` applies them immediately, like VS Code.
    fn reload_settings_if_needed(&mut self, path: &Path, text: &str) {
        if paths::user_keybindings_path().as_deref() == Some(path) {
            self.keybindings.reset_to_defaults();
            self.status_message = match self.keybindings.load_jsonc(text) {
                Ok(()) => "Keyboard shortcuts reloaded.".into(),
                Err(e) => format!("keybindings.json: {e}"),
            };
        } else if paths::user_settings_path().as_deref() == Some(path) {
            self.status_message = match self.config.load_jsonc(ConfigTarget::User, text) {
                Ok(()) => "User settings reloaded.".into(),
                Err(e) => format!("settings.json: {e}"),
            };
        } else if path == paths::workspace_settings_path(&self.workspace_root) {
            self.status_message = match self.config.load_jsonc(ConfigTarget::Workspace, text) {
                Ok(()) => "Workspace settings reloaded.".into(),
                Err(e) => format!(".vscode/settings.json: {e}"),
            };
        } else {
            return;
        }
        self.apply_color_theme_setting();
        self.apply_icon_theme_setting();
        self.exthost_config_changed();
    }

    /// Returns `true` when the active color theme has a light editor background (used for
    /// `light` icon overrides inside VS Code file icon themes).
    pub(crate) fn is_light_color_theme(&self) -> bool {
        let bg = self.c("editor.background", 0x1F1F1F);
        0.299 * bg.r + 0.587 * bg.g + 0.114 * bg.b > 0.5
    }

    /// Renders a file icon using the active `FileIconTheme` (supports font-glyph packs like `vs-seti`,
    /// SVG/PNG packs like `vscode-modern-icons` / Material Icon Theme, and `"None"`).
    pub(crate) fn render_file_icon(
        &self,
        file_name: &str,
        lang_id: Option<&str>,
        size_px: f32,
    ) -> gpui::AnyElement {
        if self.file_icon_theme.disabled {
            return div().into_any_element();
        }
        let is_light = self.is_light_color_theme();
        match self.file_icon_theme.icon_for_file(file_name, lang_id, is_light) {
            Some(sabicode_theme::ResolvedFileIcon::Image { path }) => {
                let px_sz = (size_px - 2.0).max(12.0);
                gpui::img(path)
                    .w(px(px_sz))
                    .h(px(px_sz))
                    .flex_shrink_0()
                    .into_any_element()
            }
            Some(sabicode_theme::ResolvedFileIcon::Glyph {
                font_family,
                glyph,
                color,
                font_size_scale,
            }) => {
                div()
                    .font_family(SharedString::from(font_family))
                    .text_size(px(size_px * font_size_scale))
                    .line_height(px(size_px))
                    .text_color(rgba(color.to_u32()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(SharedString::from(glyph))
                    .into_any_element()
            }
            None => {
                let icon = self.seti_icons.icon_for_file(file_name, lang_id);
                seti_glyph(icon.glyph, icon.color, size_px).into_any_element()
            }
        }
    }

    /// Renders a folder icon when the active `FileIconTheme` defines folder icons (e.g. `vscode-modern-icons`
    /// or Material Icon Theme); returns `None` for minimal themes like `vs-seti` so the Explorer uses its
    /// standard folder chevron.
    pub(crate) fn render_folder_icon(
        &self,
        folder_name: &str,
        expanded: bool,
        is_root: bool,
        size_px: f32,
    ) -> Option<gpui::AnyElement> {
        if self.file_icon_theme.disabled {
            return None;
        }
        let is_light = self.is_light_color_theme();
        match self
            .file_icon_theme
            .icon_for_folder(folder_name, expanded, is_root, is_light)?
        {
            sabicode_theme::ResolvedFileIcon::Image { path } => {
                let px_sz = (size_px - 2.0).max(12.0);
                Some(
                    gpui::img(path)
                        .w(px(px_sz))
                        .h(px(px_sz))
                        .flex_shrink_0()
                        .into_any_element(),
                )
            }
            sabicode_theme::ResolvedFileIcon::Glyph {
                font_family,
                glyph,
                color,
                font_size_scale,
            } => {
                Some(
                    div()
                        .font_family(SharedString::from(font_family))
                        .text_size(px(size_px * font_size_scale))
                        .line_height(px(size_px))
                        .text_color(rgba(color.to_u32()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(SharedString::from(glyph))
                        .into_any_element(),
                )
            }
        }
    }

    /// Lists all discovered file icon themes across built-in and enabled user extensions.
    pub fn available_icon_themes(&self) -> Vec<sabicode_theme::IconThemeContribution> {
        if self.ext.roots.is_empty() {
            sabicode_theme::list_icon_themes_in(&sabicode_theme::builtin_extension_roots())
        } else {
            sabicode_theme::list_icon_themes_in(&self.ext.roots)
        }
    }

    /// Applies `workbench.iconTheme` dynamically (supports font-glyph packs, SVG/PNG packs, and `null`/`"none"`).
    pub(crate) fn apply_icon_theme_setting(&mut self) {
        let wanted = match self.config.get("workbench.iconTheme") {
            Some(serde_json::Value::Null) => "none".to_string(),
            Some(serde_json::Value::String(s)) if s.trim().is_empty() || s.eq_ignore_ascii_case("none") => {
                "none".to_string()
            }
            Some(serde_json::Value::String(s)) => s,
            _ => sabicode_theme::DEFAULT_ICON_THEME.to_string(),
        };
        if wanted == self.icon_theme_setting {
            return;
        }
        self.icon_theme_setting = wanted.clone();
        if wanted == "none" {
            self.file_icon_theme = FileIconTheme::none();
            self.status_message = "File icon theme: None".into();
            return;
        }
        let themes = self.available_icon_themes();
        match sabicode_theme::find_icon_theme_in(&themes, &wanted) {
            Some(found) => match FileIconTheme::load_from_file(found.id.clone(), found.label.clone(), &found.path) {
                Ok(theme) => {
                    let fonts = theme.font_bytes_to_register();
                    self.pending_icon_fonts.extend(fonts);
                    self.file_icon_theme = theme;
                    self.status_message = format!("File icon theme: {}", found.label);
                }
                Err(e) => {
                    self.file_icon_theme = FileIconTheme::default();
                    self.status_message = format!("Could not load icon theme '{wanted}': {e}");
                }
            },
            None => {
                self.file_icon_theme = FileIconTheme::default();
            }
        }
    }

    /// Persists `workbench.iconTheme` to user `settings.json` and applies it immediately.
    pub(crate) fn set_file_icon_theme(&mut self, theme_id: &str) {
        let val = if theme_id == "none" {
            serde_json::Value::Null
        } else {
            serde_json::json!(theme_id)
        };
        if self.write_user_setting("workbench.iconTheme", val) {
            self.icon_theme_setting.clear();
            self.apply_icon_theme_setting();
        }
    }

    /// Opens the Quick Pick to select `workbench.iconTheme` (`Preferences: File Icon Theme`).
    pub(crate) fn open_icon_theme_picker(&mut self) {
        let cur = if self.file_icon_theme.disabled {
            "none".to_string()
        } else if !self.file_icon_theme.id.is_empty() {
            self.file_icon_theme.id.clone()
        } else {
            self.icon_theme_setting.clone()
        };
        let mut items = vec![status_pickers::PickerItem {
            id: "none".into(),
            label: "None".into(),
            description: "Disable file icons".into(),
            active: cur == "none",
        }];
        for t in self.available_icon_themes() {
            let active = t.id == cur;
            items.push(status_pickers::PickerItem {
                id: t.id.clone(),
                label: t.label,
                description: t.id,
                active,
            });
        }
        self.open_picker(
            status_pickers::PickerKind::IconTheme,
            "Select File Icon Theme",
            items,
            None,
        );
    }

    /// Switches the color theme when `workbench.colorTheme` changed (VS Code applies it without a restart).
    /// Every color is read from `self.theme` at render time, and tokenization caches are keyed by theme name.
    fn apply_color_theme_setting(&mut self) {
        let wanted = self
            .config
            .get_str("workbench.colorTheme")
            .unwrap_or_else(|| sabicode_theme::DEFAULT_COLOR_THEME.into());
        if wanted == self.color_theme_setting {
            return;
        }
        self.color_theme_setting = wanted.clone();
        let themes = if self.ext.roots.is_empty() {
            sabicode_theme::list_color_themes_in(&sabicode_theme::builtin_extension_roots())
        } else {
            self.available_color_themes()
        };
        match sabicode_theme::find_theme_in(&themes, &wanted) {
            Some(found) => match VsCodeTheme::load_from_file(&found.path) {
                Ok(theme) => {
                    self.theme = theme;
                    palette::set_theme(&self.theme);
                    self.status_message = format!("Color theme: {}", found.label);
                }
                Err(e) => self.status_message = format!("Could not load color theme '{wanted}': {e}"),
            },
            // Like VS Code: an unknown theme (e.g. its extension was disabled or uninstalled) falls back to the default.
            None => {
                self.theme = VsCodeTheme::sabicode_sumi();
                palette::set_theme(&self.theme);
                self.status_message = format!("Color theme '{wanted}' not found. Using SabiCode Sumi.");
            }
        }
    }

    fn open_settings_file(&mut self, path: Option<PathBuf>, template: &str) {
        let Some(path) = path else {
            self.status_message = "Could not determine the user data folder.".into();
            return;
        };
        if let Err(e) = paths::ensure_file(&path, template) {
            self.status_message = format!("Could not create {}: {e}", path.display());
            return;
        }
        self.open_or_focus_file(&path);
        self.input_focus = InputFocus::Editor;
    }

    fn quick_input_item_count(&self) -> usize {
        let q = self.quick_input_query.trim_start();
        if self.quick_input_mode == QuickInputMode::Rename {
            0
        } else if self.quick_input_mode == QuickInputMode::Extension {
            self.exthost_pick_items().len()
        } else if self.quick_input_mode == QuickInputMode::References {
            self.lang_refs_filtered().len()
        } else if self.quick_input_mode == QuickInputMode::Task {
            self.tasks_filtered().len()
        } else if self.quick_input_mode == QuickInputMode::Recent {
            self.recent_count()
        } else if self.quick_input_mode == QuickInputMode::Theme {
            self.themes_filtered().len()
        } else if self.quick_input_mode == QuickInputMode::Picker {
            self.filtered_picker_items().len()
        } else if q.starts_with(':') {
            1
        } else if q.starts_with('#') {
            self.filtered_workspace_symbols().len()
        } else if q.starts_with('>') {
            self.filtered_palette_commands().len()
        } else if q.starts_with('@') {
            self.filtered_document_symbols().len()
        } else {
            self.filtered_quick_open_files().len()
        }
    }

    fn show_terminal(&mut self) {
        self.panel_visible = true;
        self.active_panel_tab = PanelTab::Terminal;
        self.terminal_service.ensure_terminal(&self.workspace_root);
        self.input_focus = InputFocus::Terminal;
    }

    /// Kept for UI call sites (watermark links, palette rows): runs a command by id.
    pub fn execute_palette_command(&mut self, cmd_id: &str, cx: &mut Context<Self>) {
        self.execute_command(cmd_id, None, cx);
    }

    /// Executes a command by id: workbench commands are handled here; anything else is looked up in the
    /// `CommandRegistry` (commands contributed with a handler, e.g. by extensions).
    pub fn execute_command(&mut self, id: &str, args: Option<serde_json::Value>, cx: &mut Context<Self>) {
        // Clipboard and Select All act on the quick input's text while it is open (from their keys; from the
        // palette itself they run after it closed, as a deferred command).
        let keeps_quick_input = matches!(
            id,
            "workbench.action.quickOpenSelectNext"
                | "workbench.action.quickOpenSelectPrevious"
                | "workbench.action.acceptSelectedQuickOpenItem"
                | "editor.action.clipboardPasteAction"
                | "editor.action.clipboardCopyAction"
                | "editor.action.clipboardCutAction"
                | "editor.action.selectAll"
        );
        if !keeps_quick_input && self.quick_input_open {
            self.quick_input_open = false;
            self.quick_input_mode = QuickInputMode::Default;
            if self.input_focus == InputFocus::QuickInput {
                self.input_focus = InputFocus::Editor;
            }
        }
        // Image, media, binary, Markdown preview and merge editor tabs show no editable text (VS Code opens
        // them in custom editors): text commands would edit a hidden buffer or the source file behind them.
        if self.input_focus == InputFocus::Editor
            && (id.starts_with("editor.action.") || matches!(id, "undo" | "redo"))
            && self.active_tab().is_some_and(|t| t.special.is_some())
        {
            return;
        }
        // New / open / save / close: files_view.rs.
        if self.files_command(id, cx) {
            return;
        }
        // Commands of the menu bar: menu_commands.rs.
        if self.menu_command(id, cx) {
            return;
        }
        // Zoom and word wrap: view_options.rs.
        if self.view_option_command(id) {
            return;
        }
        // Check for updates: update_view.rs.
        if self.update_command(id) {
            return;
        }
        // File tree: explorer_view.rs.
        if self.explorer_command(id, cx) {
            return;
        }
        // Git workflow: git_actions.rs.
        if self.git_command(id, cx) {
            return;
        }
        // Git merge conflict actions & 3-Way Merge Editor: merge_view.rs.
        if self.merge_conflict_command(id) {
            return;
        }
        match id {
            "workbench.action.selectIconTheme" => self.open_icon_theme_picker(),
            "markdown.showPreview" => self.open_markdown_preview(false),
            "markdown.showPreviewToSide" => self.open_markdown_preview(true),
            "markdown.showSource" => {
                if let Some(tab_id) = self.active_tab().map(|t| t.id) {
                    self.open_markdown_source(tab_id);
                }
            }
            "imagePreview.zoomIn" => {
                if let Some(tab_id) = self
                    .active_tab()
                    .filter(|t| matches!(t.special, Some(SpecialTab::Image(_))))
                    .map(|t| t.id)
                {
                    self.adjust_image_zoom(tab_id, Some(1.25), None);
                }
            }
            "imagePreview.zoomOut" => {
                if let Some(tab_id) = self
                    .active_tab()
                    .filter(|t| matches!(t.special, Some(SpecialTab::Image(_))))
                    .map(|t| t.id)
                {
                    self.adjust_image_zoom(tab_id, Some(0.8), None);
                }
            }
            "imagePreview.reopenAsText" => {
                if let Some(tab_id) = self.active_tab().map(|t| t.id) {
                    self.reopen_tab_as_text(tab_id);
                }
            }
            "imagePreview.reopenAsPreview" => self.reopen_active_svg_as_image(),
            "editor.emmet.action.expandAbbreviation" => {
                if !self.emmet_expand_active() {
                    self.status_message = "No Emmet abbreviation at cursor.".into();
                }
            }
            "editor.emmet.action.wrapWithAbbreviation" => {
                let examples = vec![
                    status_pickers::PickerItem {
                        id: "div".into(),
                        label: "div".into(),
                        description: "Wrap in <div>...</div>".into(),
                        active: false,
                    },
                    status_pickers::PickerItem {
                        id: "section.container".into(),
                        label: "section.container".into(),
                        description: "Wrap in <section class=\"container\">...".into(),
                        active: false,
                    },
                    status_pickers::PickerItem {
                        id: "a[href=\"#\"]".into(),
                        label: "a[href=\"#\"]".into(),
                        description: "Wrap in <a href=\"#\">...</a>".into(),
                        active: false,
                    },
                ];
                self.open_picker(
                    status_pickers::PickerKind::EmmetWrap,
                    "Enter Emmet abbreviation to wrap selection (e.g. div.card>p)",
                    examples,
                    Some("Wrap with".to_string()),
                );
            }
            "editor.emmet.action.balanceOut" => {
                if let Some(tab) = self.active_tab_mut().filter(|t| t.is_plain_text_editor()) {
                    tab.emmet_balance_outward();
                }
            }
            "editor.emmet.action.removeTag" => {
                if let Some(tab) = self.active_tab_mut().filter(|t| t.is_plain_text_editor())
                    && tab.emmet_remove_tag()
                {
                    self.lsp_sync_all();
                }
            }
            // Quick input
            "workbench.action.quickOpen" => self.open_quick_input(false),
            "workbench.action.showCommands" => self.open_quick_input(true),
            "workbench.action.gotoSymbol" => {
                self.quick_input_open = true;
                self.quick_input_mode = QuickInputMode::Default;
                self.quick_input_query = "@".to_string();
                self.quick_input_selected_idx = 0;
                self.input_focus = InputFocus::QuickInput;
            }
            "perfview.show" => {
                self.status_message = perf::report();
                self.xh.active_output = Some("SabiCode".into());
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::Output;
            }
            "workbench.action.tasks.runTask" => self.tasks_pick(None),
            "workbench.action.tasks.build" => self.tasks_run_group(sabicode_tasks::TaskGroup::Build),
            "workbench.action.tasks.test" => self.tasks_run_group(sabicode_tasks::TaskGroup::Test),
            "workbench.action.tasks.reRunTask" => match self.tasks.last.clone() {
                Some(t) => self.tasks_run(t),
                None => self.tasks_pick(None),
            },
            "workbench.action.tasks.terminate" => self.tasks_terminate(),
            "workbench.action.tasks.configureTaskRunner" => self.tasks_configure(),
            "workbench.action.debug.start" => self.debug_start(false),
            "workbench.action.debug.run" => self.debug_start(true),
            "workbench.action.debug.stop" => self.debug_stop(),
            "workbench.action.debug.restart" => self.debug_restart(),
            "workbench.action.debug.pause" => self.debug_step("pause"),
            "workbench.action.debug.stepOver" => self.debug_step("over"),
            "workbench.action.debug.stepInto" => self.debug_step("into"),
            "workbench.action.debug.stepOut" => self.debug_step("out"),
            "editor.debug.action.toggleBreakpoint" => self.toggle_breakpoint_at_cursor(),
            "debug.addConfiguration" => self.open_launch_json(),
            "workbench.action.closeQuickOpen" => {
                if self.quick_input_mode == QuickInputMode::Extension {
                    self.exthost_cancel_quick();
                }
                self.quick_input_mode = QuickInputMode::Default;
                self.input_focus = InputFocus::Editor;
            }
            "workbench.action.quickOpenSelectNext" => {
                if self.quick_input_selected_idx + 1 < self.quick_input_item_count() {
                    self.quick_input_selected_idx += 1;
                }
            }
            "workbench.action.quickOpenSelectPrevious" => {
                self.quick_input_selected_idx = self.quick_input_selected_idx.saturating_sub(1);
            }
            "workbench.action.acceptSelectedQuickOpenItem" => self.accept_quick_input_selection(cx),
            // Focus / widgets
            "workbench.action.focusActiveEditorGroup" => {
                self.input_focus = InputFocus::Editor;
                self.suggest_open = false;
            }
            "hideSuggestWidget" => {
                self.suggest_open = false;
                self.pending_completion = None;
            }
            "selectNextSuggestion" => {
                let n = self.suggest_items.len().max(1);
                self.suggest_selected_idx = (self.suggest_selected_idx + 1) % n;
            }
            "selectPrevSuggestion" => {
                let n = self.suggest_items.len().max(1);
                self.suggest_selected_idx = (self.suggest_selected_idx + n - 1) % n;
            }
            "acceptSelectedSuggestion" => self.accept_suggest_selection(),
            "editor.action.hideHover" => self.hover_info = None,
            "closeFindWidget" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.find_open = false;
                    tab.replace_open = false;
                }
                self.input_focus = InputFocus::Editor;
            }
            "actions.find" => {
                let mut seeded = None;
                if let Some(tab) = self.active_tab_mut() {
                    tab.seed_find_from_selection();
                    tab.find_open = true;
                    seeded = Some(tab.find_query.clone());
                }
                if let Some(q) = seeded {
                    self.input_focus = InputFocus::EditorFind;
                    self.input_cursors.select_all(InputFocus::EditorFind, &q);
                }
            }
            "editor.action.nextMatchFindAction" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.find_next();
                }
            }
            // Editing
            "undo" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.undo();
                }
            }
            "redo" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.redo();
                }
            }
            "editor.action.addSelectionToNextFindMatch" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.add_cursor_next_occurrence();
                }
            }
            "editor.action.commentLine" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.toggle_line_comment();
                }
            }
            "editor.fold" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.fold_at_cursor();
                }
            }
            "editor.unfold" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.unfold_at_cursor();
                }
            }
            "editor.foldAll" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.fold_all();
                }
            }
            "editor.unfoldAll" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.unfold_all();
                }
            }
            "editor.action.selectAll" => {
                if !self.select_all_in_focused_input()
                    && let Some(tab) = self.active_tab_mut()
                {
                    let len = tab.buffer.len_chars();
                    tab.cursors = vec![sabicode_editor::Cursor { anchor: 0, head: len }];
                }
            }
            "editor.action.clipboardCopyAction" => {
                if self.active_text_input_focus().is_some() {
                    if let Some(text) = self.copy_from_focused_input() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    }
                } else {
                    let terminal = (self.input_focus == InputFocus::Terminal)
                        .then(|| self.terminal_service.active_session().and_then(|s| s.selection_text()))
                        .flatten();
                    if let Some(text) = terminal.or_else(|| self.active_tab().map(|t| t.selection_text_for_clipboard())) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    }
                }
            }
            "editor.action.clipboardCutAction" => {
                if self.active_text_input_focus().is_some() {
                    if let Some(text) = self.cut_from_focused_input(cx) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    }
                } else {
                    if let Some(text) = self.active_tab().map(|t| t.selection_text_for_clipboard()) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    }
                    if let Some(tab) = self.active_tab_mut() {
                        tab.cut_selection();
                    }
                }
            }
            "editor.action.clipboardPasteAction" => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                    && !self.paste_into_focused_input(&text, cx)
                    && let Some(tab) = self.active_tab_mut()
                {
                    tab.insert_text(&text);
                }
            }
            // Language features
            "editor.action.triggerSuggest" => self.trigger_suggest(None),
            "editor.action.showHover" => self.trigger_hover(),
            "editor.action.revealDefinition" => self.trigger_go_to_definition(),
            "editor.action.rename" => self.start_rename(),
            "editor.action.formatDocument" => self.format_document(),
            "editor.action.marker.nextInFiles" => self.goto_problem(true),
            "editor.action.quickFix" | "editor.action.refactor" | "editor.action.sourceAction" => self.lang_quick_fix(),
            "editor.action.triggerParameterHints" => self.lang_request_signature(1, None),
            "closeParameterHints" => self.lang.sig = None,
            "showNextParameterHint" => self.lang_cycle_signature(1),
            "showPrevParameterHint" => self.lang_cycle_signature(-1),
            "editor.action.goToReferences" | "references-view.findReferences" | "editor.action.referenceSearch.trigger" => {
                self.lang_navigate(lang_features::NavKind::References)
            }
            "editor.action.goToTypeDefinition" => self.lang_navigate(lang_features::NavKind::TypeDefinition),
            "editor.action.goToImplementation" => self.lang_navigate(lang_features::NavKind::Implementation),
            "editor.action.revealDeclaration" => self.lang_navigate(lang_features::NavKind::Declaration),
            "selectNextCodeAction" => self.lang_menu_move(1),
            "selectPrevCodeAction" => self.lang_menu_move(-1),
            "acceptSelectedCodeAction" => self.lang_apply_action(self.lang.menu_selected),
            "hideCodeActionWidget" => self.lang.menu_open = false,
            "editor.action.smartSelect.expand" => self.extra_smart_select(true),
            "editor.action.smartSelect.shrink" => self.extra_smart_select(false),
            "editor.action.inlineSuggest.commit" => self.extra_inline_commit(),
            "editor.action.inlineSuggest.hide" => self.extra_inline_hide(),
            "editor.action.inlineSuggest.showNext" => self.extra_inline_cycle(1),
            "editor.action.inlineSuggest.showPrevious" => self.extra_inline_cycle(-1),
            "editor.action.inlineSuggest.trigger" => self.extra_request_inline(true),
            "editor.showCallHierarchy" | "editor.showIncomingCalls" | "references-view.showCallHierarchy" => {
                self.hierarchy_start(hierarchy_view::HierKind::CallIncoming)
            }
            "editor.showOutgoingCalls" => self.hierarchy_start(hierarchy_view::HierKind::CallOutgoing),
            "editor.showTypeHierarchy" | "editor.showSupertypes" | "references-view.showTypeHierarchy" => {
                self.hierarchy_start(hierarchy_view::HierKind::TypeSuper)
            }
            "editor.showSubtypes" => self.hierarchy_start(hierarchy_view::HierKind::TypeSub),
            "workbench.action.reopenWithEditor" => self.custom_reopen_with(),
            // Views
            "workbench.actions.view.problems" => {
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::Problems;
            }
            "workbench.action.findInFiles" => {
                self.active_activity = ActivityView::Search;
                self.sidebar_visible = true;
                self.input_focus = InputFocus::SearchQuery;
            }
            "workbench.action.replaceInFiles" => {
                self.active_activity = ActivityView::Search;
                self.sidebar_visible = true;
                self.search_replace_expanded = true;
                self.input_focus = InputFocus::SearchReplace;
            }
            "workbench.view.scm" => {
                self.active_activity = ActivityView::SourceControl;
                self.sidebar_visible = true;
                self.refresh_git_state();
                self.input_focus = InputFocus::ScmCommitMessage;
            }
            "workbench.view.explorer" => {
                self.active_activity = ActivityView::Explorer;
                self.sidebar_visible = true;
            }
            "workbench.view.extensions" => {
                self.active_activity = ActivityView::Extensions;
                self.sidebar_visible = true;
                self.input_focus = InputFocus::ExtensionsSearch;
            }
            "workbench.action.toggleSidebarVisibility" => self.sidebar_visible = !self.sidebar_visible,
            "workbench.action.toggleAuxiliaryBar" => self.toggle_secondary_sidebar(),
            "workbench.action.closeAuxiliaryBar" => self.secondary_sidebar_visible = false,
            "workbench.action.toggleZenMode" => self.toggle_zen_mode(cx),
            "workbench.action.toggleCenteredLayout" => self.centered_layout = !self.centered_layout,
            "timeline.refresh" => self.refresh_timeline_for_active(cx),
            "workbench.action.openWorkspace" => self.prompt_open_workspace_file(cx),
            "workbench.action.addRootFolder" => self.prompt_add_folder_to_workspace(cx),
            "workbench.action.removeRootFolder" => self.prompt_remove_folder_from_workspace(),
            "workbench.action.saveWorkspaceAs" => self.prompt_save_workspace_as(cx),
            "workbench.action.remote.showMenu" => self.open_remote_menu(),
            "workbench.action.remote.close" => self.close_remote_connection(),
            "remote.tunnel.forwardInline" => self.open_forward_port_input(),
            "remote.tunnel.scan" => self.scan_listening_ports(cx),
            "workbench.action.togglePanel" => {
                self.panel_visible = !self.panel_visible;
                if self.panel_visible && self.active_panel_tab == PanelTab::Terminal {
                    self.show_terminal();
                } else if !self.panel_visible && self.input_focus == InputFocus::Terminal {
                    self.input_focus = InputFocus::Editor;
                }
            }
            // Terminal
            "workbench.action.terminal.new" => {
                // Not `show_terminal`: its `ensure_terminal` would open a second, local shell when none is open.
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::Terminal;
                self.input_focus = InputFocus::Terminal;
                let root = self.workspace_root.clone();
                match self.remote_terminal_launch() {
                    Some(launch) => self.terminal_service.create_custom_terminal(launch, root),
                    None => self.terminal_service.create_terminal(ShellProfile::default_for_os(), root),
                };
            }
            "workbench.action.terminal.newWithProfile" => {
                self.open_terminal_profile_picker();
            }
            "workbench.action.terminal.split" => {
                self.panel_visible = true;
                self.active_panel_tab = PanelTab::Terminal;
                let cwd = self
                    .terminal_service
                    .active_session()
                    .map(|s| s.cwd.clone())
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| self.workspace_root.clone());
                let launch = self.remote_terminal_launch();
                self.terminal_service
                    .split_active_terminal(ShellProfile::default_for_os(), launch, cwd);
                self.input_focus = InputFocus::Terminal;
            }
            "workbench.action.terminal.focusNextPane" => {
                if self.terminal_service.focus_next_pane() {
                    self.input_focus = InputFocus::Terminal;
                }
            }
            "workbench.action.terminal.focusPreviousPane" => {
                if self.terminal_service.focus_prev_pane() {
                    self.input_focus = InputFocus::Terminal;
                }
            }
            "workbench.action.terminal.focusFind" => {
                self.show_terminal();
                if let Some(sel) = self.terminal_service.active_session().and_then(|s| s.selection_text())
                    && !sel.contains('\n')
                    && !sel.trim().is_empty()
                {
                    self.terminal_find_query = sel;
                }
                self.terminal_find_open = true;
                self.input_focus = InputFocus::TerminalFind;
                self.input_cursors.select_all(InputFocus::TerminalFind, &self.terminal_find_query);
                self.refresh_terminal_find(true);
            }
            "workbench.action.terminal.hideFind" => {
                self.terminal_find_open = false;
                self.terminal_find_matches.clear();
                self.terminal_find_idx = 0;
                self.input_focus = InputFocus::Terminal;
            }
            "workbench.action.terminal.findNext" => self.terminal_find_step(1),
            "workbench.action.terminal.findPrevious" => self.terminal_find_step(-1),
            "workbench.action.terminal.toggleTerminal" => {
                if self.panel_visible && self.active_panel_tab == PanelTab::Terminal && self.input_focus == InputFocus::Terminal {
                    self.panel_visible = false;
                    self.input_focus = InputFocus::Editor;
                } else {
                    self.show_terminal();
                }
            }
            "workbench.action.terminal.kill" => self.terminal_service.kill_active_terminal(),
            "workbench.action.terminal.paste" => {
                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text())
                    && let Some(s) = self.terminal_service.active_session_mut()
                {
                    s.paste(&text);
                }
            }
            "workbench.action.terminal.copySelection" | "workbench.action.terminal.copyAndClearSelection" => {
                if let Some(s) = self.terminal_service.active_session_mut()
                    && let Some(text) = s.selection_text()
                {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    if id == "workbench.action.terminal.copyAndClearSelection" {
                        s.clear_selection();
                    }
                }
            }
            // Editors & files
            "workbench.action.splitEditor" => self.split_editor_right(),
            "workbench.action.pinEditor" => {
                let g = self.focused_group_or_first();
                let i = self.group_active_idx(g);
                self.set_tab_pinned(g, i, true);
            }
            "workbench.action.unpinEditor" => {
                let g = self.focused_group_or_first();
                let i = self.group_active_idx(g);
                self.set_tab_pinned(g, i, false);
            }
            "workbench.action.keepEditor" => {
                if let Some(tab) = self.active_tab_mut() {
                    tab.preview = false;
                }
            }
            "workbench.action.moveEditorToNextGroup" => self.move_active_tab_between_groups(true),
            "workbench.action.moveEditorToPreviousGroup" => self.move_active_tab_between_groups(false),
            "workbench.action.toggleStickyScroll" => {
                let cur = self.config.get_bool("editor.stickyScroll.enabled").unwrap_or(true);
                self.write_user_setting("editor.stickyScroll.enabled", serde_json::json!(!cur));
            }
            "workbench.action.nextEditor" | "workbench.action.previousEditor" => {
                let forward = id == "workbench.action.nextEditor";
                let g = self.focused_group;
                let len = self.group_tabs(g).len();
                if len > 0 {
                    let cur = self.group_active_idx(g);
                    self.set_group_active_idx(g, if forward { (cur + 1) % len } else { (cur + len - 1) % len });
                    if let Some(p) = self.active_tab().and_then(|t| t.file_path.clone()) {
                        self.maybe_auto_reveal_active_file(&p);
                    }
                }
            }
            // Preferences
            "workbench.action.openGlobalKeybindings" => self.keybindings_open(),
            "workbench.action.openGlobalKeybindingsFile" => {
                self.leave_custom_editors();
                self.open_settings_file(
                    paths::user_keybindings_path(),
                    "// Place your key bindings in this file to override the defaults\n[\n]\n",
                );
            }
            "workbench.action.openSettingsJson" => {
                self.leave_custom_editors();
                self.open_settings_file(paths::user_settings_path(), "{\n}\n");
            }
            // The Settings editor (settings_editor.rs); extensions pass a search query.
            "workbench.action.openSettings" | "workbench.action.openSettings2" => {
                let query = args.as_ref().and_then(|a| a.as_str().or_else(|| a.get("query").and_then(|q| q.as_str()))).map(str::to_string);
                self.settings_open(query, Some(settings_editor::SettingsScope::User));
            }
            "workbench.action.openWorkspaceSettings" => self.settings_open(None, Some(settings_editor::SettingsScope::Workspace)),
            "settings.action.search" => self.input_focus = InputFocus::SettingsSearch,
            "settings.action.clearSearchResults" => self.settings_ui.query.clear(),
            "workbench.action.openWorkspaceSettingsFile" => {
                self.leave_custom_editors();
                let p = paths::workspace_settings_path(&self.workspace_root);
                self.open_settings_file(Some(p), "{\n}\n");
            }
            "git.commit" => self.commit_staged_git_changes(),
            other if self.is_extension_command(other) => self.run_extension_command(other, args),
            other => {
                if let Err(e) = self.commands.execute(other, args.unwrap_or(serde_json::Value::Null)) {
                    self.status_message = e.to_string();
                }
            }
        }
    }

    pub fn accept_quick_input_selection(&mut self, cx: &mut Context<Self>) {
        if self.quick_input_mode == QuickInputMode::Picker {
            self.accept_picker_selection(cx);
            return;
        }
        if self.quick_input_mode == QuickInputMode::References {
            self.lang_accept_ref();
            return;
        }
        if self.quick_input_mode == QuickInputMode::Task {
            self.tasks_accept_pick();
            return;
        }
        if self.quick_input_mode == QuickInputMode::Recent {
            self.recent_accept();
            return;
        }
        if self.quick_input_mode == QuickInputMode::Theme {
            self.accept_theme();
            return;
        }
        if self.quick_input_mode == QuickInputMode::Extension {
            self.exthost_accept_quick();
            return;
        }
        if self.quick_input_mode == QuickInputMode::Rename {
            self.commit_rename();
            return;
        }
        let trimmed = self.quick_input_query.trim_start().to_string();
        if trimmed.starts_with('>') {
            let cmds = self.filtered_palette_commands();
            if let Some((cmd, _)) = cmds.get(self.quick_input_selected_idx) {
                let id = cmd.id.clone();
                self.quick_input_open = false;
                self.input_focus = InputFocus::Editor;
                self.deferred_command = Some(id);
            }
        } else if trimmed.starts_with('@') {
            let syms = self.filtered_document_symbols();
            if let Some(sym) = syms.get(self.quick_input_selected_idx) {
                let line = sym.line;
                let col = sym.column;
                self.quick_input_open = false;
                self.input_focus = InputFocus::Editor;
                if let Some(tab) = self.active_tab_mut() {
                    tab.reveal_line_column(line, col);
                }
            }
        } else if trimmed.starts_with(':') {
            self.accept_goto_line();
        } else if trimmed.starts_with('#') {
            self.accept_workspace_symbol();
        } else {
            let files = self.filtered_quick_open_files();
            if let Some(fm) = files.get(self.quick_input_selected_idx) {
                let path = fm.entry.path.clone();
                self.quick_input_open = false;
                self.input_focus = InputFocus::Editor;
                self.open_or_focus_file(&path);
            }
        }
    }

    /// Context keys for `when` clauses (`src/vs/workbench/common/contextkeys.ts` names).
    fn update_context_keys(&self) {
        let ck = &self.context_keys;
        let has_tab = self.active_tab().is_some();
        let editor_text_focus = has_tab && !self.quick_input_open && self.input_focus == InputFocus::Editor;
        let editor_focus = has_tab
            && !self.quick_input_open
            && matches!(self.input_focus, InputFocus::Editor | InputFocus::EditorFind | InputFocus::EditorReplace);
        ck.set_bool("editorTextFocus", editor_text_focus);
        ck.set_bool("editorFocus", editor_focus);
        ck.set_bool("inQuickOpen", self.quick_input_open);
        ck.set_bool("suggestWidgetVisible", self.suggest_open && editor_text_focus);
        ck.set_bool("editorHoverVisible", self.hover_info.is_some());
        ck.set_bool("parameterHintsVisible", self.lang.sig.is_some() && editor_text_focus);
        ck.set_bool("parameterHintsMultipleSignatures", self.lang.sig.as_ref().is_some_and(|h| h.signatures.len() > 1));
        ck.set_bool("codeActionMenuVisible", self.lang.menu_open && editor_text_focus);
        ck.set_bool("inlineSuggestionVisible", editor_text_focus && self.extra_ghost_visible());
        ck.set_bool(
            "inSnippetMode",
            editor_text_focus && self.active_tab().is_some_and(EditorTab::has_active_snippet),
        );
        ck.set_bool("findWidgetVisible", self.active_tab().is_some_and(|t| t.find_open));
        ck.set_bool("findInputFocussed", self.input_focus == InputFocus::EditorFind);
        ck.set_bool("replaceInputFocussed", self.input_focus == InputFocus::EditorReplace && !self.quick_input_open);
        ck.set_bool("terminalFocus", self.input_focus == InputFocus::Terminal && !self.quick_input_open);
        ck.set_bool(
            "terminalFindVisible",
            self.terminal_find_open && self.panel_visible && self.active_panel_tab == PanelTab::Terminal,
        );
        ck.set_bool(
            "terminalFindFocused",
            self.input_focus == InputFocus::TerminalFind && !self.quick_input_open,
        );
        ck.set_bool(
            "terminalTextSelected",
            self.input_focus == InputFocus::Terminal
                && !self.quick_input_open
                && self.terminal_service.active_session().is_some_and(|s| s.selection_range().is_some()),
        );
        ck.set_bool("autoSaveEnabled", self.auto_save_mode() != "off");
        ck.set_bool("scmInputFocus", self.input_focus == InputFocus::ScmCommitMessage);
        ck.set_bool(
            "searchInputBoxFocus",
            matches!(
                self.input_focus,
                InputFocus::SearchQuery | InputFocus::SearchReplace | InputFocus::SearchInclude | InputFocus::SearchExclude
            ),
        );
        ck.set_bool(
            "inputFocus",
            self.quick_input_open || !matches!(self.input_focus, InputFocus::Editor | InputFocus::Terminal | InputFocus::Explorer),
        );
        let explorer_focus = self.input_focus == InputFocus::Explorer && !self.quick_input_open;
        ck.set_bool("filesExplorerFocus", explorer_focus);
        ck.set_bool("listFocus", explorer_focus);
        ck.set_bool("explorerEditing", self.input_focus == InputFocus::ExplorerInput && !self.quick_input_open);
        ck.set_bool("explorerResourceIsRoot", self.explorer.context_resource.as_ref() == Some(&self.workspace_root));
        ck.set_bool("explorerClipboardAvailable", self.explorer.clipboard.is_some());
        ck.set_bool("sideBarVisible", self.sidebar_visible);
        ck.set_bool("auxiliaryBarVisible", self.secondary_sidebar_visible);
        ck.set_bool("inZenMode", self.is_zen_mode());
        ck.set_bool("centeredLayout", self.is_centered_editor_layout());
        ck.set_bool("panelVisible", self.panel_visible);
        ck.set_bool("statusBarVisible", self.status_bar_visible());
        ck.set_bool("isFullscreen", self.menubar.fullscreen);
        ck.set_bool("editorIsOpen", has_tab);
        let text_tab = self.active_tab().filter(|t| t.webview.is_none());
        ck.set_bool("canToggleWordWrap", text_tab.is_some());
        ck.set_bool("editorWordWrap", text_tab.is_some_and(|t| t.wrap.is_some()));
        let in_settings = self.settings_ui.active && self.focused_group == 0;
        ck.set_bool("inSettingsEditor", in_settings);
        ck.set_bool("inSettingsSearch", in_settings && self.input_focus == InputFocus::SettingsSearch && !self.quick_input_open);
        let active_editor = match self.active_tab() {
            _ if in_settings => "workbench.editor.settings2",
            _ if self.ext.details_active && self.ext.details.is_some() && self.focused_group == 0 => "workbench.editor.extension",
            Some(t) if t.webview.is_some() => "WebviewEditor",
            Some(_) => menubar::TEXT_EDITOR,
            None => "",
        };
        ck.set_str("activeEditor", active_editor);
        ck.set_bool("activeEditorHasFile", self.active_tab().is_some_and(|t| t.file_path.is_some()));
        ck.set_bool("activeEditorIsPinned", self.active_tab().is_some_and(|t| t.pinned));
        ck.set_bool("activeEditorIsPreview", self.active_tab().is_some_and(|t| t.preview));
        ck.set_bool(
            "activeEditorCanRevert",
            self.active_tab().is_some_and(|t| t.file_path.is_some() && t.webview.is_none() && t.is_dirty()),
        );
        ck.set_bool("dirtyWorkingCopies", self.all_tabs().any(EditorTab::is_dirty));
        ck.set_bool("multipleEditorGroups", self.split_editor_active);
        ck.set_bool("canReopenClosedEditor", self.files.has_closed());
        ck.set_bool("recentlyOpened", self.files.has_menu_recent());
        ck.set_bool("canNavigateBack", self.nav.can_go_back());
        ck.set_bool("canNavigateForward", self.nav.can_go_forward());
        ck.set_bool("canNavigateToLastEditLocation", self.nav.has_last_edit());
        ck.set_bool("taskRunning", !self.tasks.running.is_empty());
        ck.set_bool("breakpointsExist", !self.dbg.breakpoints.is_empty());
        ck.set_bool("inDebugMode", self.dbg.session.is_some());
        ck.set("debugState", sabicode_core::ContextValue::String(self.debug_state_label().to_string()));
        if let Some(tab) = self.active_tab() {
            ck.set_str("editorLangId", tab.language.id.clone());
            let path = tab.file_path.as_deref();
            ck.set_str(
                "resourceExtname",
                path.and_then(|p| p.extension())
                    .map(|e| format!(".{}", e.to_string_lossy()))
                    .unwrap_or_default(),
            );
            ck.set_str(
                "resourceFilename",
                path.and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
        }
    }

    /// Keyboard entry point: every key is resolved through the `KeybindingService` (defaults + user
    /// `keybindings.json`, `when` clauses evaluated against the `ContextKeyService`); non-printable
    /// editing/navigation keys are handled here (`returns true` -> `stop_propagation`), while unbound
    /// printable, Space, AltGr, dead-key, and CJK IME keys return `false` so the OS input method
    /// delivers the resolved text to `EntityInputHandler` (`ime.rs`).
    pub fn handle_keystroke(&mut self, ks: &GpuiKeystroke, cx: &mut Context<Self>) -> bool {
        let ctrl = ks.modifiers.control || ks.modifiers.platform;
        let alt = ks.modifiers.alt;
        let (key, shift) = if ctrl || alt {
            physical_digit_key(ks.key.to_ascii_lowercase(), ks.modifiers.shift)
        } else {
            (ks.key.to_ascii_lowercase(), ks.modifiers.shift)
        };
        if matches!(
            key.as_str(),
            "" | "shift" | "control" | "alt" | "platform" | "function" | "capslock"
        ) {
            return false;
        }
        // Usually done before (the root's key handler), except for keys coming from a webview.
        if self.menubar_key(ks, cx) {
            return true;
        }
        self.update_context_keys();
        let pending_label = self.keybindings.pending_chord_label();
        let was_pending = self.keybindings.has_pending_chord();
        let stroke = CoreKeystroke {
            ctrl,
            shift,
            alt,
            meta: false,
            key: key.clone(),
        };
        if self.keybindings_ui.active && self.keybindings_ui.recording.is_some() {
            return self.keybindings_handle_record_key(stroke);
        }
        let in_terminal = self.input_focus == InputFocus::Terminal && !self.quick_input_open;
        match self.keybindings.dispatch(stroke.clone(), &self.context_keys) {
            KeymatchResult::Matched { command, args } => {
                if !in_terminal || COMMANDS_TO_SKIP_SHELL.contains(&command.as_str()) {
                    if was_pending {
                        self.status_message.clear();
                    }
                    self.clear_ime_mark();
                    self.execute_command(&command, args, cx);
                    self.run_deferred_command(cx);
                    self.lsp_sync_all();
                    return true;
                }
            }
            KeymatchResult::PendingChord => {
                self.status_message = format!(
                    "({}) was pressed. Waiting for second key of chord...",
                    self.keybindings.pending_chord_label()
                );
                return true;
            }
            KeymatchResult::NoMatch => {
                if was_pending {
                    self.status_message = format!(
                        "The key combination ({}, {}) is not a command.",
                        pending_label,
                        stroke.label()
                    );
                    return true;
                }
            }
        }
        let editor_typing = self.input_focus == InputFocus::Editor && !self.quick_input_open;
        let handled = self.handle_text_input(&key, ks.key_char.as_deref(), ctrl, alt, shift, cx);
        if handled {
            if editor_typing {
                self.lang.menu_open = false;
                self.lang_after_input(None);
            }
            if std::mem::take(&mut self.ext.search_requested) {
                self.ext_search(key != "enter", cx);
            }
            self.run_deferred_command(cx);
            self.lsp_sync_all();
        }
        handled
    }

    /// Commands chosen in the palette run after the palette closes (they may reopen quick input).
    fn run_deferred_command(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.deferred_command.take() {
            self.execute_command(&id, None, cx);
        }
    }

    fn is_text_nav_or_edit_key(key: &str) -> bool {
        matches!(
            key,
            "backspace" | "delete" | "left" | "right" | "up" | "down" | "home" | "end"
        )
    }

    fn is_terminal_special_key(key: &str, ctrl: bool) -> bool {
        matches!(
            key,
            "enter"
                | "backspace"
                | "tab"
                | "escape"
                | "up"
                | "down"
                | "left"
                | "right"
                | "home"
                | "end"
                | "insert"
                | "delete"
                | "pageup"
                | "pagedown"
        ) || (key == "space" && ctrl)
            || (key.len() >= 2 && key.starts_with('f') && key[1..].parse::<u8>().is_ok())
    }

    /// Unbound keys: handles non-printable editing/navigation/control keys and returns `true` to
    /// stop propagation. Returns `false` for printable/Space/AltGr/dead/IME keys so the OS input
    /// method delivers composed Unicode text to `EntityInputHandler` (`ime.rs`).
    fn handle_text_input(&mut self, key: &str, key_char: Option<&str>, ctrl: bool, alt: bool, shift: bool, cx: &mut Context<Self>) -> bool {
        use text_input::{TextCursor, TextEditOutcome};
        // The Settings or Keyboard Shortcuts editor covers Group 0: typing goes to its search box.
        if self.settings_ui.active && self.focused_group == 0 && self.input_focus == InputFocus::Editor && !self.quick_input_open {
            self.input_focus = InputFocus::SettingsSearch;
        } else if self.keybindings_ui.active && self.focused_group == 0 && self.input_focus == InputFocus::Editor && !self.quick_input_open {
            self.input_focus = InputFocus::KeybindingsSearch;
        }
        if self.quick_input_open || self.input_focus == InputFocus::QuickInput {
            if !Self::is_text_nav_or_edit_key(key) {
                return (ctrl && !alt) || (!cfg!(target_os = "macos") && alt && !ctrl);
            }
            if std::mem::take(&mut self.quick_input_select_all) {
                self.input_cursors.select_all(InputFocus::QuickInput, &self.quick_input_query);
            }
            let cur = self.input_cursors.get_mut(InputFocus::QuickInput, &self.quick_input_query);
            if text_input::apply_key(&mut self.quick_input_query, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                self.quick_input_selected_idx = 0;
            }
            return true;
        }
        // Unbound Ctrl+<key> (not AltGr) or non-macOS Alt+<key> never produces printable text.
        let non_text_shortcut = (ctrl && !alt) || (!cfg!(target_os = "macos") && alt && !ctrl);
        match self.input_focus {
            InputFocus::SettingsSearch => match key {
                "escape" => {
                    self.clear_ime_mark();
                    self.settings_ui.query.clear();
                    self.input_cursors.set_end(InputFocus::SettingsSearch, "");
                    self.settings_ui.scroll.scroll_to_item(0);
                    true
                }
                "enter" => true,
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::SettingsSearch, &self.settings_ui.query);
                    if text_input::apply_key(&mut self.settings_ui.query, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.settings_ui.scroll.scroll_to_item(0);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::SettingsValue => match key {
                "enter" | "tab" => {
                    self.clear_ime_mark();
                    self.settings_commit_edit();
                    self.input_focus = InputFocus::SettingsSearch;
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.settings_ui.editing = None;
                    self.input_focus = InputFocus::SettingsSearch;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    if let Some((_, text)) = self.settings_ui.editing.as_mut() {
                        let cur = self.input_cursors.get_mut(InputFocus::SettingsValue, text);
                        text_input::apply_key(text, cur, key, None, ctrl, shift, false);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::SearchQuery => match key {
                "enter" => {
                    self.run_workspace_search(cx);
                    true
                }
                "tab" => {
                    self.clear_ime_mark();
                    self.search_replace_expanded = true;
                    self.input_focus = InputFocus::SearchReplace;
                    self.input_cursors.select_all(InputFocus::SearchReplace, &self.search_replace_text);
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::SearchQuery, &self.search_pattern.pattern);
                    if text_input::apply_key(&mut self.search_pattern.pattern, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.run_workspace_search(cx);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::SearchReplace => match key {
                "enter" => {
                    self.run_workspace_replace_all(cx);
                    true
                }
                "tab" => {
                    self.clear_ime_mark();
                    if self.search_details_open {
                        self.input_focus = InputFocus::SearchInclude;
                        self.input_cursors.select_all(InputFocus::SearchInclude, &self.search_include);
                    } else {
                        self.input_focus = InputFocus::SearchQuery;
                        self.input_cursors.select_all(InputFocus::SearchQuery, &self.search_pattern.pattern);
                    }
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::SearchReplace, &self.search_replace_text);
                    text_input::apply_key(&mut self.search_replace_text, cur, key, None, ctrl, shift, false);
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::SearchInclude => match key {
                "enter" => {
                    self.run_workspace_search(cx);
                    true
                }
                "tab" => {
                    self.clear_ime_mark();
                    self.input_focus = InputFocus::SearchExclude;
                    self.input_cursors.select_all(InputFocus::SearchExclude, &self.search_exclude);
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::SearchInclude, &self.search_include);
                    if text_input::apply_key(&mut self.search_include, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.run_workspace_search(cx);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::SearchExclude => match key {
                "enter" => {
                    self.run_workspace_search(cx);
                    true
                }
                "tab" => {
                    self.clear_ime_mark();
                    self.input_focus = InputFocus::SearchQuery;
                    self.input_cursors.select_all(InputFocus::SearchQuery, &self.search_pattern.pattern);
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::SearchExclude, &self.search_exclude);
                    if text_input::apply_key(&mut self.search_exclude, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.run_workspace_search(cx);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::EditorFind => {
                if key == "tab" {
                    self.clear_ime_mark();
                    let switch = self.active_tab().filter(|t| t.replace_open).map(|t| t.replace_text.clone());
                    if let Some(rep) = switch {
                        self.input_focus = InputFocus::EditorReplace;
                        self.input_cursors.select_all(InputFocus::EditorReplace, &rep);
                    }
                    return true;
                }
                if !Self::is_text_nav_or_edit_key(key) {
                    return non_text_shortcut;
                }
                let mut cur = self
                    .active_tab()
                    .map(|t| self.input_cursors.get(InputFocus::EditorFind, &t.find_query))
                    .unwrap_or_default();
                if let Some(tab) = self.active_tab_mut() {
                    let out = text_input::apply_key(&mut tab.find_query, &mut cur, key, None, ctrl, shift, false);
                    if out == TextEditOutcome::Changed {
                        tab.find_select_nearest();
                    }
                }
                self.input_cursors.set(InputFocus::EditorFind, cur);
                true
            }
            InputFocus::EditorReplace => {
                if key == "tab" {
                    self.clear_ime_mark();
                    let q = self.active_tab().map(|t| t.find_query.clone()).unwrap_or_default();
                    self.input_focus = InputFocus::EditorFind;
                    self.input_cursors.select_all(InputFocus::EditorFind, &q);
                    return true;
                }
                if !Self::is_text_nav_or_edit_key(key) {
                    return non_text_shortcut;
                }
                let mut cur = self
                    .active_tab()
                    .map(|t| self.input_cursors.get(InputFocus::EditorReplace, &t.replace_text))
                    .unwrap_or_default();
                if let Some(tab) = self.active_tab_mut() {
                    text_input::apply_key(&mut tab.replace_text, &mut cur, key, None, ctrl, shift, false);
                }
                self.input_cursors.set(InputFocus::EditorReplace, cur);
                true
            }
            InputFocus::DebugConsole => match key {
                "enter" => {
                    self.clear_ime_mark();
                    self.debug_console_submit();
                    self.input_cursors.set_end(InputFocus::DebugConsole, &self.dbg.console_input);
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::DebugConsole, &self.dbg.console_input);
                    text_input::apply_key(&mut self.dbg.console_input, cur, key, None, ctrl, shift, false);
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::DebugWatch => match key {
                "enter" => {
                    self.clear_ime_mark();
                    self.debug_add_watch();
                    self.input_cursors.set_end(InputFocus::DebugWatch, &self.dbg.watch_input);
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.dbg.watch_input.clear();
                    self.input_cursors.set_end(InputFocus::DebugWatch, "");
                    self.input_focus = InputFocus::Editor;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::DebugWatch, &self.dbg.watch_input);
                    text_input::apply_key(&mut self.dbg.watch_input, cur, key, None, ctrl, shift, false);
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::PortForwardInput => match key {
                "enter" => {
                    self.clear_ime_mark();
                    self.submit_forward_port_input();
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.remote.port_input.clear();
                    self.remote.port_input_open = false;
                    self.input_cursors.set_end(InputFocus::PortForwardInput, "");
                    self.input_focus = InputFocus::Editor;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::PortForwardInput, &self.remote.port_input);
                    text_input::apply_key(&mut self.remote.port_input, cur, key, None, ctrl, shift, false);
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::ExtensionsSearch => match key {
                "enter" => {
                    self.ext.search_requested = true;
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.ext.query.clear();
                    self.input_cursors.set_end(InputFocus::ExtensionsSearch, "");
                    self.ext.search_requested = true;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::ExtensionsSearch, &self.ext.query);
                    if text_input::apply_key(&mut self.ext.query, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.ext.search_requested = true;
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::ScmCommitMessage => {
                // Ctrl+Enter is bound to `git.commit`; plain Enter inserts a newline for multi-line messages.
                if key == "enter" || Self::is_text_nav_or_edit_key(key) {
                    let cur = self.input_cursors.get_mut(InputFocus::ScmCommitMessage, &self.git_commit_message);
                    text_input::apply_key(&mut self.git_commit_message, cur, key, None, ctrl, shift, true);
                    true
                } else {
                    non_text_shortcut
                }
            }
            InputFocus::KeybindingsSearch => match key {
                "escape" => {
                    self.clear_ime_mark();
                    self.keybindings_ui.query.clear();
                    self.input_cursors.set_end(InputFocus::KeybindingsSearch, "");
                    self.keybindings_ui.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    true
                }
                "enter" => true,
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::KeybindingsSearch, &self.keybindings_ui.query);
                    if text_input::apply_key(&mut self.keybindings_ui.query, cur, key, None, ctrl, shift, false)
                        == TextEditOutcome::Changed
                    {
                        self.keybindings_ui.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::KeybindingsWhen => match key {
                "enter" => {
                    self.clear_ime_mark();
                    self.keybindings_commit_when();
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.keybindings_ui.editing_when = None;
                    self.input_focus = InputFocus::KeybindingsSearch;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    if let Some(ew) = self.keybindings_ui.editing_when.as_mut() {
                        let cur = self.input_cursors.get_mut(InputFocus::KeybindingsWhen, &ew.text);
                        text_input::apply_key(&mut ew.text, cur, key, None, ctrl, shift, false);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::TerminalFind => match key {
                "enter" => {
                    self.terminal_find_step(if shift { -1 } else { 1 });
                    true
                }
                "escape" => {
                    self.clear_ime_mark();
                    self.terminal_find_open = false;
                    self.terminal_find_matches.clear();
                    self.terminal_find_idx = 0;
                    self.input_focus = InputFocus::Terminal;
                    true
                }
                _ if Self::is_text_nav_or_edit_key(key) => {
                    let cur = self.input_cursors.get_mut(InputFocus::TerminalFind, &self.terminal_find_query);
                    if text_input::apply_key(&mut self.terminal_find_query, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        self.refresh_terminal_find(true);
                    }
                    true
                }
                _ => non_text_shortcut,
            },
            InputFocus::Terminal => {
                // Send special keys, Ctrl+<key>, and Alt+<key> directly as VT sequences; let printable,
                // Space, AltGr (ctrl && alt), dead keys, and IME flow through `EntityInputHandler`.
                if Self::is_terminal_special_key(key, ctrl) || (ctrl && !alt) || (alt && !ctrl) {
                    self.terminal_service.ensure_terminal(&self.workspace_root);
                    if let Some(s) = self.terminal_service.active_session_mut() {
                        s.send_key(key, key_char, ctrl, alt, shift);
                    }
                    true
                } else {
                    false
                }
            }
            InputFocus::ExplorerInput => {
                if key == "enter" {
                    self.clear_ime_mark();
                    self.explorer_commit();
                    return true;
                }
                if !Self::is_text_nav_or_edit_key(key) {
                    return non_text_shortcut;
                }
                if let Some(edit) = self.explorer.edit.as_mut() {
                    // Sync initial byte-range stem selection (from rename) into TextCursor on first edit.
                    if let Some(r) = edit.selection.take() {
                        let start_c = edit.text[..r.start.min(edit.text.len())].chars().count();
                        let end_c = edit.text[..r.end.min(edit.text.len())].chars().count();
                        self.input_cursors.set(InputFocus::ExplorerInput, TextCursor { anchor: start_c, head: end_c });
                    }
                    let cur = self.input_cursors.get_mut(InputFocus::ExplorerInput, &edit.text);
                    if text_input::apply_key(&mut edit.text, cur, key, None, ctrl, shift, false) == TextEditOutcome::Changed {
                        edit.error = None;
                    }
                }
                true
            }
            InputFocus::QuickInput | InputFocus::Explorer => true,
            InputFocus::Editor => {
                if key == "escape" && self.handle_zen_escape(cx) {
                    return true;
                }
                if self.handle_editor_input(key, ctrl, alt, shift) {
                    true
                } else {
                    non_text_shortcut
                }
            }
        }
    }

    fn handle_editor_input(&mut self, key: &str, ctrl: bool, alt: bool, shift: bool) -> bool {
        if self.active_tab().is_some_and(|t| t.webview.is_some() || t.special.is_some()) {
            return false;
        }
        // Read-only staged diff views allow keyboard scrolling only.
        if self
            .active_tab()
            .is_some_and(|t| t.diff.as_ref().is_some_and(|d| d.modified_readonly))
        {
            if let Some(tab) = self.active_tab_mut()
                && let Some(d) = tab.diff.as_mut()
            {
                let page = tab.visible_line_count.saturating_sub(2).max(1);
                match key {
                    "up" => d.scroll_row = d.scroll_row.saturating_sub(1),
                    "down" => d.scroll_row = d.scroll_row.saturating_add(1),
                    "pageup" => d.scroll_row = d.scroll_row.saturating_sub(page),
                    "pagedown" => d.scroll_row = d.scroll_row.saturating_add(page),
                    _ => {}
                }
            }
            return true;
        }
        // Linked editing (e.g. HTML tag pairs): the edit is mirrored into the other ranges.
        if matches!(key, "backspace" | "delete") && !ctrl && self.extra_linked_edit(key, None) {
            return true;
        }
        let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4) as usize;
        let insert_spaces = self.config.get_bool("editor.insertSpaces").unwrap_or(true);
        let Some(tab) = self.active_tab_mut() else {
            return false;
        };
        tab.tab_size = tab_size.max(1);
        tab.insert_spaces = insert_spaces;
        match key {
            "backspace" => {
                tab.backspace();
                if self.suggest_open {
                    self.refilter_suggestions();
                }
                true
            }
            "enter" => {
                tab.insert_newline_auto_indent();
                self.suggest_open = false;
                true
            }
            "delete" => {
                tab.delete_forward();
                if self.suggest_open {
                    self.refilter_suggestions();
                }
                true
            }
            "left" | "right" | "up" | "down" if shift => {
                tab.extend_selection(key);
                self.suggest_open = false;
                true
            }
            "left" => {
                tab.move_left();
                self.suggest_open = false;
                true
            }
            "right" => {
                tab.move_right();
                self.suggest_open = false;
                true
            }
            "up" => {
                tab.move_up();
                true
            }
            "down" => {
                tab.move_down();
                true
            }
            "home" | "end" if ctrl => {
                tab.move_document_edge(key == "end", shift);
                self.suggest_open = false;
                true
            }
            "home" => {
                tab.move_home(shift);
                self.suggest_open = false;
                true
            }
            "end" => {
                tab.move_end(shift);
                self.suggest_open = false;
                true
            }
            "pageup" | "pagedown" => {
                tab.move_page(key == "pagedown", shift);
                self.suggest_open = false;
                true
            }
            "tab" => {
                let try_emmet = !shift
                    && !ctrl
                    && !alt
                    && self.config.get_bool("emmet.triggerExpansionOnTab").unwrap_or(false);
                if try_emmet {
                    let (inc, exc) = self.emmet_config();
                    if let Some(t) = self.active_tab_mut()
                        && t.is_plain_text_editor()
                        && t.try_expand_emmet(&inc, &exc)
                    {
                        self.suggest_open = false;
                        self.lsp_sync_all();
                        return true;
                    }
                }
                if let Some(tab) = self.active_tab_mut() {
                    tab.tab_indent();
                }
                true
            }
            _ => false,
        }
    }

    /// Runs `editor.quickSuggestions` and trigger-character completions after text is typed or
    /// committed via `EntityInputHandler` (`ime.rs`).
    pub(crate) fn after_editor_typed(&mut self, text: &str) {
        let Some((prefix_len, lang)) = self
            .active_tab()
            .map(|t| (t.prefix_at_primary_cursor().0.chars().count(), t.language.id.clone()))
        else {
            return;
        };
        let last = text.chars().last();
        let lsp_active = self.active_lsp_target().is_some();
        let mut triggers: Vec<char> = if lsp_active {
            self.lsp.client_for(&lang).map(|c| c.trigger_characters()).unwrap_or_default()
        } else {
            Vec::new()
        };
        triggers.extend(self.xh_completion_triggers());
        let lsp_active = lsp_active || self.xh_has_completion();
        match last {
            Some(c) if c.is_alphanumeric() || c == '_' => {
                if self.suggest_open || self.pending_completion.is_some() {
                    if self.completion_from_lsp && self.completion_incomplete {
                        self.trigger_suggest(None);
                    } else {
                        self.refilter_suggestions();
                    }
                } else if (lsp_active && prefix_len >= 1) || prefix_len >= 3 {
                    // `editor.quickSuggestions`: suggest while typing.
                    self.trigger_suggest(None);
                }
            }
            Some(c) if triggers.contains(&c) => self.trigger_suggest(Some(c)),
            _ => {
                self.suggest_open = false;
                self.pending_completion = None;
            }
        }
    }

    pub fn commit_staged_git_changes(&mut self) {
        let msg = self.git_commit_message.trim().to_string();
        if msg.is_empty() {
            self.status_message = "Please enter a commit message".to_string();
            return;
        }
        match git_commit(&self.workspace_root, &msg) {
            Ok(summary) => {
                self.git_commit_message.clear();
                self.status_message = summary;
                self.refresh_git_state();
            }
            Err(err) => {
                self.status_message = format!("Git commit error: {err}");
            }
        }
    }

    /// `brand/<name>.svg`, or its `-dark` variant on a dark theme (brand manual: `-dark` on a dark `surface`).
    fn brand_asset(&self, name: &str) -> SharedString {
        let dark = self
            .theme
            .colors
            .get("editor.background")
            .map(|c| {
                let v = c.to_u32();
                let (r, g, b) = ((v >> 24) & 0xFF, (v >> 16) & 0xFF, (v >> 8) & 0xFF);
                r * 299 + g * 587 + b * 114 < 128_000
            })
            .unwrap_or(true);
        format!("brand/{name}{}.svg", if dark { "-dark" } else { "" }).into()
    }

    fn c(&self, key: &str, fallback_hex: u32) -> gpui::Rgba {
        self.theme
            .colors
            .get(key)
            .copied()
            .map(|c: Rgba| rgba(c.to_u32()))
            .unwrap_or_else(|| rgb(fallback_hex))
    }

    /// Renders the Search & Replace Viewlet (`reference/vscode/src/vs/workbench/contrib/search/browser/media/searchview.css`).
    fn render_search_viewlet(&self, cx: &mut Context<Self>) -> gpui::Div {
        let act_border = self.c("focusBorder", 0x0078D4);
        let input_bg = self.c("input.background", 0x313131);
        let input_border = self.c("input.border", 0x3C3C3C);
        let opt_active_bg = self.c("inputOption.activeBackground", 0x2489DB);
        let opt_active_border = self.c("inputOption.activeBorder", 0x2488DB);
        let opt_active_fg = self.c("inputOption.activeForeground", 0xFFFFFF);
        let error_border = self.c("inputValidation.errorBorder", 0xBE1100);
        let error_bg = self.c("inputValidation.errorBackground", 0x5A1D1D);
        let error_fg = self.c("inputValidation.errorForeground", 0xF48771);
        let muted_fg = self.c("descriptionForeground", 0x9D9D9D);
        let query_focused = self.input_focus == InputFocus::SearchQuery;
        let replace_focused = self.input_focus == InputFocus::SearchReplace;
        let include_focused = self.input_focus == InputFocus::SearchInclude;
        let exclude_focused = self.input_focus == InputFocus::SearchExclude;

        let pat = self.search_pattern.clone();
        let rep_text = self.search_replace_text.clone();
        let rep_expanded = self.search_replace_expanded;
        let details_open = self.search_details_open;
        let use_ignore = self.search_use_ignore;
        let inc_text = self.search_include.clone();
        let exc_text = self.search_exclude.clone();
        let search_err = self.search_error.clone();
        let in_flight = self.search_in_flight;
        let total_matches = self.search_results.total_matches;
        let file_count = self.search_results.file_matches.len();

        let toggle_icon = |icon: &'static str, active: bool| {
            div()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(if active { opt_active_border } else { tca(0x00000000) })
                .bg(if active { opt_active_bg } else { tca(0x00000000) })
                .text_color(if active { opt_active_fg } else { tc(0xCCCCCC) })
                .flex()
                .items_center()
                .justify_center()
                .hover(move |s| s.bg(if active { opt_active_bg } else { tca(0xFFFFFF14) }).cursor_pointer())
                .child(codicon(icon, 14.0))
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            // `.search-widgets-container` (margin: 0 12px 0 2px, padding-bottom: 6px)
            .child(
                div()
                    .pl(px(4.0))
                    .pr(px(12.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(2.0))
                    // `.toggle-replace-button` (18px wide vertical button on the left)
                    .child(
                        div()
                            .w(px(18.0))
                            .h(if rep_expanded { px(58.0) } else { px(26.0) })
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child(codicon(
                                if rep_expanded {
                                    codicons::CHEVRON_DOWN
                                } else {
                                    codicons::CHEVRON_RIGHT
                                },
                                16.0,
                            ))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.search_replace_expanded = !this.search_replace_expanded;
                                    cx.notify();
                                }),
                            ),
                    )
                    // Search + Replace Input Container
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            // Search Input Box (26px height, inline Match Case / Whole Word / Regex buttons)
                            .child(
                                div()
                                    .h(px(26.0))
                                    .w_full()
                                    .px(px(6.0))
                                    .bg(input_bg)
                                    .border_1()
                                    .border_color(if search_err.is_some() {
                                        error_border
                                    } else if query_focused {
                                        act_border
                                    } else {
                                        input_border
                                    })
                                    .rounded(px(2.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .cursor_text()
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.input_focus = InputFocus::SearchQuery;
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .text_size(px(13.0))
                                            .child(self.render_text_input(
                                                InputFocus::SearchQuery,
                                                &pat.pattern,
                                                "Search",
                                                query_focused,
                                            )),
                                    )
                                    // Inline Option Toggles (`Aa`, `ab`, `.*`)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(2.0))
                                            .child(
                                                toggle_icon(codicons::CASE_SENSITIVE, pat.is_case_sensitive).on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.search_pattern.is_case_sensitive = !this.search_pattern.is_case_sensitive;
                                                        this.run_workspace_search(cx);
                                                        cx.notify();
                                                    }),
                                                ),
                                            )
                                            .child(
                                                toggle_icon(codicons::WHOLE_WORD, pat.is_word_match).on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.search_pattern.is_word_match = !this.search_pattern.is_word_match;
                                                        this.run_workspace_search(cx);
                                                        cx.notify();
                                                    }),
                                                ),
                                            )
                                            .child(
                                                toggle_icon(codicons::REGEX, pat.is_reg_exp).on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.search_pattern.is_reg_exp = !this.search_pattern.is_reg_exp;
                                                        this.run_workspace_search(cx);
                                                        cx.notify();
                                                    }),
                                                ),
                                            ),
                                    ),
                            )
                            // Replace Input Box (with Preserve Case) + Replace All Button
                            .children(rep_expanded.then(|| {
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .h(px(26.0))
                                            .px(px(6.0))
                                            .bg(input_bg)
                                            .border_1()
                                            .border_color(if replace_focused { act_border } else { input_border })
                                            .rounded(px(2.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .cursor_text()
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.input_focus = InputFocus::SearchReplace;
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .overflow_hidden()
                                                    .text_size(px(13.0))
                                                    .child(self.render_text_input(
                                                        InputFocus::SearchReplace,
                                                        &rep_text,
                                                        "Replace",
                                                        replace_focused,
                                                    )),
                                            )
                                            .child(
                                                toggle_icon(codicons::PRESERVE_CASE, pat.preserve_case).on_mouse_up(
                                                    MouseButton::Left,
                                                    cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.search_pattern.preserve_case = !this.search_pattern.preserve_case;
                                                        cx.notify();
                                                    }),
                                                ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded(px(2.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                            .child(codicon(codicons::REPLACE_ALL, 16.0))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.run_workspace_replace_all(cx);
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                            })),
                    ),
            )
            // Toggle Search Details (`...`) + `files to include` / `files to exclude`
            .child(
                div()
                    .pl(px(24.0))
                    .pr(px(12.0))
                    .pb(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .child(
                                div()
                                    .w(px(22.0))
                                    .h(px(16.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(if details_open { tc(0xFFFFFF) } else { muted_fg })
                                    .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                    .child(codicon(codicons::ELLIPSIS, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.search_details_open = !this.search_details_open;
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    )
                    .children(details_open.then(|| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(div().text_size(px(11.0)).text_color(muted_fg).child("files to include"))
                            .child(
                                div()
                                    .h(px(24.0))
                                    .w_full()
                                    .px(px(6.0))
                                    .bg(input_bg)
                                    .border_1()
                                    .border_color(if include_focused { act_border } else { input_border })
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .cursor_text()
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.input_focus = InputFocus::SearchInclude;
                                            cx.notify();
                                        }),
                                    )
                                    .child(self.render_text_input(
                                        InputFocus::SearchInclude,
                                        &inc_text,
                                        "e.g. *.rs, src/**, !tests/**",
                                        include_focused,
                                    )),
                            )
                            .child(div().text_size(px(11.0)).text_color(muted_fg).child("files to exclude"))
                            .child(
                                div()
                                    .h(px(24.0))
                                    .w_full()
                                    .px(px(6.0))
                                    .bg(input_bg)
                                    .border_1()
                                    .border_color(if exclude_focused { act_border } else { input_border })
                                    .rounded(px(2.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(12.0))
                                    .cursor_text()
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.input_focus = InputFocus::SearchExclude;
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        div().flex_1().min_w(px(0.0)).overflow_hidden().child(self.render_text_input(
                                            InputFocus::SearchExclude,
                                            &exc_text,
                                            "e.g. target/**, *.min.js",
                                            exclude_focused,
                                        )),
                                    )
                                    .child(
                                        toggle_icon(codicons::EXCLUDE, use_ignore).on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.search_use_ignore = !this.search_use_ignore;
                                                this.run_workspace_search(cx);
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                    }))
                    .children(search_err.map(|err| {
                        div()
                            .px(px(6.0))
                            .py(px(4.0))
                            .rounded(px(2.0))
                            .bg(error_bg)
                            .border_1()
                            .border_color(error_border)
                            .text_size(px(11.0))
                            .text_color(error_fg)
                            .child(SharedString::from(err.lines().next().unwrap_or("Search error").to_string()))
                    })),
            )
            // `.messages` Result Count Summary (`padding: 0 22px 8px`)
            .child(
                div()
                    .px(px(20.0))
                    .pb(px(6.0))
                    .text_size(px(12.0))
                    .text_color(tca(0xCCCCCC99))
                    .child(if in_flight {
                        "Searching...".to_string()
                    } else if pat.pattern.trim().is_empty() {
                        String::new()
                    } else {
                        format!("{total_matches} results in {file_count} files")
                    }),
            )
            // `.results` Virtualized tree of FileSearchMatch & LineSearchMatch rows (no row cap!)
            .child({
                let row_count = self.search_result_row_count();
                div().flex_1().min_h(px(0.0)).w_full().flex().flex_col().child(
                    uniform_list(
                        "search-results",
                        row_count,
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| this.render_search_rows(range, cx)),
                    )
                    .track_scroll(self.search_scroll.clone())
                    .flex_1(),
                )
            })
    }

    fn search_result_rows(&self) -> Vec<SearchRow> {
        let mut out = Vec::new();
        for (f_idx, fm) in self.search_results.file_matches.iter().enumerate() {
            out.push(SearchRow::File(f_idx));
            if fm.expanded {
                for m_idx in 0..fm.matches.len() {
                    out.push(SearchRow::Match(f_idx, m_idx));
                }
            }
        }
        out
    }

    fn search_result_row_count(&self) -> usize {
        self.search_results
            .file_matches
            .iter()
            .map(|fm| 1 + if fm.expanded { fm.matches.len() } else { 0 })
            .sum()
    }

    fn render_search_rows(&mut self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = self.search_result_rows();
        rows[range.start.min(rows.len())..range.end.min(rows.len())]
            .iter()
            .filter_map(|row| match *row {
                SearchRow::File(f_idx) => {
                    let fm = self.search_results.file_matches.get(f_idx)?;
                    let match_count = fm.matches.len();
                    let expanded = fm.expanded;
                    let file_icon = self.render_file_icon(&fm.file_name, None, 18.0);
                    Some(
                        div()
                            .h(px(22.0))
                            .w_full()
                            .pl(px(10.0))
                            .pr(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(slot) = this.search_results.file_matches.get_mut(f_idx) {
                                        slot.expanded = !slot.expanded;
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(codicon(
                                        if expanded { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_RIGHT },
                                        16.0,
                                    ))
                                    .child(file_icon)
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_color(tc(0xCCCCCC))
                                            .child(SharedString::from(fm.file_name.clone())),
                                    )
                                    .children((!fm.dir_display.is_empty()).then(|| {
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(tc(0x868686))
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(SharedString::from(fm.dir_display.clone()))
                                    })),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.0))
                                    .h(px(16.0))
                                    .rounded(px(2.0))
                                    .bg(tc(0x4D4D4D))
                                    .text_color(tk("badge.foreground", 0xFFFFFF))
                                    .text_size(px(10.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(format!("{match_count}")),
                            )
                            .into_any_element(),
                    )
                }
                SearchRow::Match(f_idx, m_idx) => {
                    let fm = self.search_results.file_matches.get(f_idx)?;
                    let lm = fm.matches.get(m_idx)?;
                    let target_path = fm.path.clone();
                    let target_line = lm.line_number;
                    let target_col = lm.column_start;
                    Some(
                        div()
                            .h(px(22.0))
                            .w_full()
                            .pl(px(34.0))
                            .pr(px(10.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_file_at_location(&target_path, target_line, target_col);
                                    cx.notify();
                                }),
                            )
                            .child(div().text_color(tc(0xCCCCCC)).child(SharedString::from(lm.preview_before.clone())))
                            .child(
                                div()
                                    .bg(self.c("editor.findMatchHighlightBackground", 0x9E6A0366))
                                    .text_color(tc(0xFFFFFF))
                                    .child(SharedString::from(lm.preview_match.clone())),
                            )
                            .child(div().text_color(tc(0x9D9D9D)).child(SharedString::from(lm.preview_after.clone())))
                            .into_any_element(),
                    )
                }
            })
            .collect()
    }

    /// Renders an Editor Group (`group_idx == 0` primary, `group_idx == 1` split right).
    /// When `tabs` in the group is empty, renders the Empty Editor Group Watermark: the SabiCode letterpress + `.watermark-entry` shortcuts (`editorgroupview.css`).
    pub(crate) fn render_editor_group(&self, group_idx: usize, cx: &mut Context<Self>) -> gpui::Div {
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let tab_active_bg = self.c("tab.activeBackground", 0x1F1F1F);
        let tab_active_fg = self.c("tab.activeForeground", 0xFFFFFF);
        let tab_active_top = self.c("tab.activeBorderTop", 0x0078D4);
        let tab_inactive_bg = self.c("tab.inactiveBackground", 0x181818);
        let tab_inactive_fg = self.c("tab.inactiveForeground", 0x9D9D9D);

        let group_tabs = self.group_tabs(group_idx);
        let active_idx = self.group_active_idx(group_idx);
        let is_group_focused = self.focused_group == group_idx;

        if group_tabs.is_empty() {
            // Empty Editor Group Watermark (`editorgroupview.css` lines 83-230)
            return div()
                .flex_1()
                .h_full()
                .bg(ed_bg)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(24.0))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focused_group = group_idx;
                        this.input_focus = InputFocus::Editor;
                        cx.notify();
                    }),
                )
                // SabiCode letterpress: the one-ink torii in the theme's border tone, and the brand motto
                // in the display face (brand manual: the logo, never decoration).
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(16.0))
                        .child(svg().path("brand/sabicode-mark-mono.svg").w(px(160.0)).h(px(126.0)).text_color(tk("sabicode.letterpress", 0x3A332B)))
                        .child(
                            div()
                                .font_family(DISPLAY_FONT)
                                .text_size(px(20.0))
                                .text_color(tc(0x9D9D9D))
                                .child("Forged in Rust"),
                        ),
                )
                .child(
                    div()
                        .w(px(280.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .children(
                            [
                                (
                                    "Show All Commands",
                                    "Ctrl+Shift+P",
                                    "workbench.action.showCommands",
                                ),
                                ("Go to File", "Ctrl+P", "workbench.action.quickOpen"),
                                ("Open Folder", "Ctrl+K Ctrl+O", "workbench.action.files.openFolder"),
                                ("Open Recent", "Ctrl+R", "workbench.action.openRecent"),
                                ("Find in Files", "Ctrl+Shift+F", "workbench.action.findInFiles"),
                                ("Toggle Panel", "Ctrl+J", "workbench.action.togglePanel"),
                            ]
                            .into_iter()
                            .map(|(label, kb, cmd_id)| {
                                div()
                                    .h(px(28.0))
                                    .px(px(8.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(13.0))
                                    .text_color(tc(0xCCCCCC))
                                    .hover(|s| s.bg(tca(0xFFFFFF12)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.execute_palette_command(cmd_id, cx);
                                            cx.notify();
                                        }),
                                    )
                                    .child(label)
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(2.0))
                                            .bg(tca(0x8080802B))
                                            .border_1()
                                            .border_color(tca(0x33333399))
                                            .text_size(px(11.0))
                                            .text_color(tc(0x9D9D9D))
                                            .child(kb),
                                    )
                            }),
                        ),
                );
        }

        let cur_tab = group_tabs
            .get(active_idx)
            .unwrap_or_else(|| &group_tabs[0]);
        let group_len = group_tabs.len();
        let tab_drag = self.tab_drag;
        let focus_border = self.c("focusBorder", 0x0078D4);
        let tab_bar = div()
            .h(px(self.metrics.ui(vscode_layout::EDITOR_TAB_HEIGHT_PX)))
            .w_full()
            .bg(tab_inactive_bg)
            .border_b_1()
            .border_color(border_col)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id(("tab-strip", group_idx))
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .flex()
                    .flex_row()
                    .overflow_x_scroll()
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                        if ev.pressed_button == Some(MouseButton::Left)
                            && let Some(d) = this.tab_drag.as_mut()
                        {
                            d.moved = true;
                            d.over_group = Some(group_idx);
                            d.over_idx = Some(group_len);
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.tab_drag.is_some_and(|d| d.moved) {
                                this.finish_tab_drag();
                                cx.notify();
                            } else {
                                this.tab_drag = None;
                            }
                        }),
                    )
                    .children(
                        group_tabs.iter().enumerate().map(|(idx, tab)| {
                            let is_active = idx == active_idx;
                            let dirty = tab.is_dirty() && !tab.diff.as_ref().is_some_and(|d| d.modified_readonly);
                            let is_diff = tab.diff.is_some()
                                || matches!(tab.special, Some(SpecialTab::ImageDiff(_)));
                            let is_merge = matches!(tab.special, Some(SpecialTab::MergeEditor(_)));
                            let is_md_preview =
                                matches!(tab.special, Some(SpecialTab::MarkdownPreview { .. }));
                            let is_pinned = tab.pinned;
                            let is_preview = tab.preview;
                            let drop_before = tab_drag.is_some_and(|d| {
                                d.moved && d.over_group == Some(group_idx) && d.over_idx == Some(idx)
                            });
                            let tab_icon_el = if is_diff {
                                div().text_color(tab_active_top).child(codicon(codicons::DIFF, 14.0)).into_any_element()
                            } else if is_merge {
                                div().text_color(tc(0x40C8AE)).child(codicon(codicons::GIT_BRANCH, 14.0)).into_any_element()
                            } else if is_md_preview {
                                div().text_color(tab_active_top).child(codicon(codicons::PREVIEW, 14.0)).into_any_element()
                            } else {
                                self.render_file_icon(&tab.title, Some(&tab.language.id), 18.0)
                            };
                            let tab_title = SharedString::from(tab.title.clone());

                            div()
                                .flex_shrink_0()
                                .h_full()
                                .px(px(10.0))
                                .bg(if is_active {
                                    tab_active_bg
                                } else {
                                    tab_inactive_bg
                                })
                                .text_color(if is_active {
                                    tab_active_fg
                                } else {
                                    tab_inactive_fg
                                })
                                .border_t_1()
                                .border_color(if is_active && is_group_focused {
                                    tab_active_top
                                } else {
                                    tab_inactive_bg
                                })
                                .border_r_1()
                                .border_color(border_col)
                                .when(drop_before, |d| d.border_l_2().border_color(focus_border))
                                .cursor_pointer()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, _| {
                                        this.tab_drag = Some(TabDrag {
                                            from_group: group_idx,
                                            from_idx: idx,
                                            over_group: Some(group_idx),
                                            over_idx: Some(idx),
                                            drop_zone: None,
                                            moved: false,
                                        });
                                    }),
                                )
                                .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                                    if ev.pressed_button == Some(MouseButton::Left)
                                        && let Some(d) = this.tab_drag.as_mut()
                                        && (d.from_group != group_idx || d.from_idx != idx)
                                    {
                                        d.moved = true;
                                        d.over_group = Some(group_idx);
                                        d.over_idx = Some(idx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                        this.focused_group = group_idx;
                                        this.set_group_active_idx(group_idx, idx);
                                        this.explorer.context_resource = None;
                                        this.open_context_menu(menubar::ContextMenuKind::Tab, ev.position);
                                        cx.notify();
                                    }),
                                )
                                .on_mouse_up(
                                    MouseButton::Middle,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(id) = this.group_tabs(group_idx).get(idx).map(|t| t.id) {
                                            this.files_request_close_tab(id, cx);
                                        }
                                        cx.notify();
                                    }),
                                )
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(13.0))
                                .child(tab_icon_el)
                                .child(div().when(is_preview, |d| d.italic()).child(tab_title))
                                .child(
                                    div()
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                        .child(codicon(
                                            if is_pinned && dirty {
                                                codicons::PINNED_DIRTY
                                            } else if is_pinned {
                                                codicons::PINNED
                                            } else if dirty {
                                                codicons::CIRCLE_FILLED
                                            } else {
                                                codicons::CLOSE
                                            },
                                            14.0,
                                        ))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_mouse_up(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                // Not also a click on the tab (it would select the closed index).
                                                cx.stop_propagation();
                                                this.tab_drag = None;
                                                if is_pinned {
                                                    this.set_tab_pinned(group_idx, idx, false);
                                                } else if let Some(id) = this.group_tabs(group_idx).get(idx).map(|t| t.id) {
                                                    this.files_request_close_tab(id, cx);
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                )
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &gpui::MouseUpEvent, _, cx| {
                                        cx.stop_propagation();
                                        if this.tab_drag.is_some_and(|d| d.moved) {
                                            this.finish_tab_drag();
                                            cx.notify();
                                            return;
                                        }
                                        this.tab_drag = None;
                                        this.focused_group = group_idx;
                                        this.input_focus = InputFocus::Editor;
                                        this.set_group_active_idx(group_idx, idx);
                                        if ev.click_count >= 2
                                            && let Some(tabs) = this.group_tabs_mut(group_idx)
                                            && let Some(t) = tabs.get_mut(idx)
                                        {
                                            t.preview = false;
                                        }
                                        if let Some(p) = this.active_tab().and_then(|t| t.file_path.clone()) {
                                            this.maybe_auto_reveal_active_file(&p);
                                        }
                                        cx.notify();
                                    }),
                                )
                        }),
                    )
                    // The Settings editor, open behind the text editors.
                    .children((group_idx == 0 && self.settings_ui.open).then(|| {
                        div()
                            .flex_shrink_0()
                            .h_full()
                            .px(px(10.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .bg(tab_inactive_bg)
                            .text_color(tab_inactive_fg)
                            .text_size(px(13.0))
                            .border_t_1()
                            .border_color(tab_inactive_bg)
                            .border_r_1()
                            .border_color(border_col)
                            .cursor_pointer()
                            .on_mouse_up(
                                MouseButton::Middle,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.settings_close();
                                    cx.notify();
                                }),
                            )
                            .child(codicon(codicons::SETTINGS_GEAR, 14.0))
                            .child("Settings")
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.settings_close();
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.settings_open(None, None);
                                    cx.notify();
                                }),
                            )
                    }))
                    // The Keyboard Shortcuts UI editor tab, when open behind text editors.
                    .children((group_idx == 0 && self.keybindings_ui.open).then(|| {
                        div()
                            .flex_shrink_0()
                            .h_full()
                            .px(px(10.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .bg(tab_inactive_bg)
                            .text_color(tab_inactive_fg)
                            .text_size(px(13.0))
                            .border_t_1()
                            .border_color(tab_inactive_bg)
                            .border_r_1()
                            .border_color(border_col)
                            .cursor_pointer()
                            .on_mouse_up(
                                MouseButton::Middle,
                                cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.keybindings_close();
                                    cx.notify();
                                }),
                            )
                            .child(codicon(codicons::KEYBOARD, 14.0))
                            .child("Keyboard Shortcuts")
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.keybindings_close();
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.keybindings_open();
                                    cx.notify();
                                }),
                            )
                    })),
            )
            // Right Editor Group Actions (Markdown Preview / SVG Preview / Split Editor Right + More Actions)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .pr(px(10.0))
                    .text_color(tc(0xCCCCCC))
                    .children(
                        (markdown_preview::is_markdown_tab(cur_tab) && cur_tab.special.is_none()).then(|| {
                            div()
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                .child(codicon(codicons::PREVIEW, 16.0))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        this.open_markdown_preview(true);
                                        cx.notify();
                                    }),
                                )
                        }),
                    )
                    .children(
                        (cur_tab.special.is_none()
                            && cur_tab
                                .file_path
                                .as_deref()
                                .is_some_and(sabicode_fs::is_image_path))
                        .then(|| {
                            div()
                                .px(px(6.0))
                                .h(px(22.0))
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                .child("Image")
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.focused_group = group_idx;
                                        this.reopen_active_svg_as_image();
                                        cx.notify();
                                    }),
                                )
                        }),
                    )
                    .child(
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child(codicon(codicons::SPLIT_HORIZONTAL, 16.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.split_editor_right();
                                    cx.notify();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                            .child(codicon(codicons::ELLIPSIS, 16.0)),
                    ),
            );

        // 2-Way Diff Editor tab: render directly beneath the tab bar (skipping single-pane layout).
        if cur_tab.diff.is_some() {
            return div()
                .flex_1()
                .h_full()
                .relative()
                .flex()
                .flex_col()
                .bg(ed_bg)
                .overflow_hidden()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focused_group = group_idx;
                        cx.notify();
                    }),
                )
                .child(tab_bar)
                .child(self.render_diff_editor(group_idx, cur_tab, cx));
        }

        // Specialized non-plain-text tabs: Image Viewer, Git Image Diff, Video/Audio Player,
        // Binary Guard, Rendered Markdown Preview, and 3-Way Git Merge Editor.
        if let Some(special) = &cur_tab.special {
            let body: gpui::Div = match special {
                SpecialTab::Image(_) => self.render_image_viewer(group_idx, cur_tab, cx),
                SpecialTab::ImageDiff(_) => self.render_image_diff(cur_tab, cx),
                SpecialTab::Binary { .. } => self.render_binary_guard(cur_tab, cx),
                SpecialTab::MarkdownPreview { .. } => self.render_markdown_preview(group_idx, cur_tab, cx),
                SpecialTab::MergeEditor(_) => self.render_merge_editor(group_idx, cur_tab, cx),
                SpecialTab::Media(_) => {
                    if cfg!(target_os = "linux") {
                        self.render_media_fallback(cur_tab, cx)
                    } else if let Some(h) = cur_tab.webview {
                        if !self.quick_input_open && !self.menubar.is_open() {
                            div().flex_1().min_h(px(0.0)).w_full().bg(ed_bg).child(self.webview_slot(h))
                        } else {
                            div().flex_1().min_h(px(0.0)).w_full().bg(ed_bg)
                        }
                    } else {
                        self.render_media_fallback(cur_tab, cx)
                    }
                }
            };
            return div()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .relative()
                .flex()
                .flex_col()
                .bg(ed_bg)
                .overflow_hidden()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.focused_group = group_idx;
                        cx.notify();
                    }),
                )
                .child(tab_bar)
                .child(body);
        }

        let breadcrumb_segments: Vec<String> = cur_tab
            .file_path
            .as_ref()
            .and_then(|p| p.strip_prefix(&self.workspace_root).ok())
            .map(|p| {
                p.components()
                    .map(|comp| comp.as_os_str().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_else(|| vec![cur_tab.title.clone()]);
        let squiggles = self.squiggles_for(cur_tab.file_path.as_deref());
        let (lang_hl, lang_inlays) = self.lang_decorations(cur_tab);
        let semantic = self.extra_semantic_decorations(cur_tab);
        let ghost_rows = if is_group_focused { self.extra_ghost_rows(cur_tab) } else { None };
        let ghost_fg = self.c("editorGhostText.foreground", 0x8C8C8C);
        let visible_lines = cur_tab.visible_lines_with(
            &self.theme,
            sabicode_editor::Decorations { squiggles: &squiggles, highlights: &lang_hl, inlays: &lang_inlays, foregrounds: &semantic },
        );
        let merge_conflicts = cur_tab.merge_conflicts();
        let conflict_starts: HashMap<usize, usize> = merge_conflicts
            .iter()
            .enumerate()
            .map(|(i, c)| (c.start_line, i))
            .collect();
        let lens_lines = self.lang_lenses_by_line(cur_tab);
        let caret_line = cur_tab.primary_lsp_position().0;
        let inline_blame = if is_group_focused && cur_tab.diff.is_none() && !cur_tab.is_dirty() {
            self.cached_inline_blame(cur_tab.file_path.as_deref(), caret_line)
        } else {
            None
        };
        let blame_fg = self.c("editorCodeLens.foreground", 0x6E7681);
        let bulb = if is_group_focused { self.lang_lightbulb(cur_tab, caret_line) } else { None };
        let sel_bg = self.c("editor.selectionBackground", 0x264F78);
        let caret_col = self.c("editorCursor.foreground", 0xAEAFAD);
        let bracket_bg = self.c("editorBracketMatch.background", 0x0064001A);
        let bracket_border = self.c("editorBracketMatch.border", 0x888888);
        let find_cur_bg = self.c("editor.findMatchBackground", 0x515C6A);
        let find_cur_border = self.c("editor.findMatchBorder", 0xD18616);
        let find_other_bg = self.c("editor.findMatchHighlightBackground", 0xEA5C0055);
        let guide_col = self.c("editorIndentGuide.background1", 0x404040);
        let active_guide_col = self.c("editorIndentGuide.activeBackground1", 0x707070);
        let m = self.metrics;
        let (lh, cw, gutter) = (m.line_height, m.char_width, m.gutter_width);
        // The caret is drawn a little shorter than the line, like at 14px (16px in a 22px line).
        let caret_h = (m.font_size * 16.0 / 14.0).round();
        let caret_top = ((lh - caret_h) / 2.0 - 1.5).max(0.0);
        // Horizontal scrolling (`scrollLeft`): the caret is revealed when it moved, the range is the widest
        // row on screen.
        let text_width = self.editor_text_width_for(group_idx);
        let wraps_in_view = cur_tab.wrap.is_some_and(|w| w.column as f32 * cw <= text_width);
        let content_width = if wraps_in_view {
            text_width
        } else {
            visible_lines
                .iter()
                .map(|l| l.row_indent + l.segments.iter().map(|s| s.text.chars().count()).sum::<usize>())
                .max()
                .unwrap_or(0) as f32
                * cw
                + cw * 2.0
        };
        if cur_tab.take_horizontal_reveal() {
            let x = cur_tab.row_of_char(cur_tab.primary_cursor().head).2 as f32 * cw;
            let left = cur_tab.scroll_left.get();
            if x < left {
                cur_tab.scroll_left.set((x - cw * 4.0).max(0.0));
            } else if x + cw * 2.0 > left + text_width {
                cur_tab.scroll_left.set(x + cw * 4.0 - text_width);
            }
        }
        let max_scroll_left = (content_width - text_width).max(cur_tab.scroll_left.get()).max(0.0);
        let scroll_left = cur_tab.scroll_left.get();
        let find_bar_height = menu_commands::find_bar_height(cur_tab);
        let find_widget = cur_tab.find_open.then(|| self.render_find_widget(group_idx, cur_tab, cx));

        // Breakpoints and the current stack frame of this editor (glyph margin decorations).
        let cur_path = cur_tab.file_path.clone();
        let bp_lines: HashMap<usize, (bool, bool)> = cur_path
            .as_deref()
            .map(|p| {
                let active = self.dbg.session.is_some();
                self.dbg.breakpoints.for_file(p).iter().map(|b| (b.line, (b.enabled, b.verified || !active))).collect()
            })
            .unwrap_or_default();
        let stop_line = self.dbg.stopped_at.as_ref().filter(|(p, _)| Some(p) == cur_path.as_ref()).map(|(_, l)| *l);

        // Suggest widget anchor (`SuggestWidget` is placed below the word start, above it if it would not fit).
        let sticky_lines = if self.config.get_bool("editor.stickyScroll.enabled").unwrap_or(true) {
            cur_tab.sticky_scroll_lines(&self.theme, 5, None)
        } else {
            Vec::new()
        };
        let sticky_h = sticky_lines.len() as f32 * lh;
        let suggest_pos = {
            let head = cur_tab.primary_cursor().head;
            let word_len = cur_tab.prefix_at_primary_cursor().0.chars().count();
            // The caret's row on screen, counting the code lens rows drawn above lines.
            let (c_line, c_row, _) = cur_tab.row_of_char(head);
            let row_idx = visible_lines
                .iter()
                .position(|l| l.line_index == c_line && l.wrap_row == c_row)
                .unwrap_or(if c_line < cur_tab.scroll_top_line { 0 } else { visible_lines.len() });
            let lens_above = visible_lines
                .iter()
                .take(row_idx + 1)
                .filter(|l| l.wrap_row == 0 && lens_lines.contains_key(&l.line_index))
                .count();
            let row = (row_idx + lens_above) as f32;
            let top_of_code = vscode_layout::EDITOR_TAB_HEIGHT_PX
                + find_bar_height
                + sticky_h
                + 2.0;
            let line_top = top_of_code + row * lh;
            let rows = self.suggest_items.len().min(12) as f32;
            let widget_h = rows * 24.0 + 8.0 + 30.0;
            let visible_h = cur_tab.visible_line_count as f32 * lh;
            let below = line_top + lh;
            let top = if below + widget_h > top_of_code + visible_h && line_top - widget_h > top_of_code {
                line_top - widget_h
            } else {
                below
            };
            let col = cur_tab.row_of_char(head.saturating_sub(word_len)).2 as f32;
            // Gutter, minus the icon column so the label lines up with the typed word.
            let left = (gutter + col * cw - 30.0 - cur_tab.scroll_left.get()).max(4.0);
            (top, left, line_top)
        };
        let sticky_bg = self.c("editorStickyScroll.background", 0x1F1F1F);
        let sticky_hover = self.c("editorStickyScrollHover.background", 0x2A2D2E);
        let sticky_border = self.c("editorStickyScroll.border", 0x2B2B2B);
        let sticky_gutter_fg = self.c("editorLineNumber.foreground", 0x6E7681);

        div()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .relative()
            .flex()
            .flex_col()
            .bg(ed_bg)
            .overflow_hidden()
            .children((group_idx == 1).then(|| {
                div().w(px(1.0)).h(px(0.0)) // marker
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.focused_group = group_idx;
                    cx.notify();
                }),
            )
            // 35px Editor Tab Bar (multieditortabscontrol.css — hidden in Zen Mode when `zenMode.showTabs == "none"`).
            .children((!self.zen_hides_tabs()).then_some(tab_bar))
            // 22px Breadcrumbs Bar (breadcrumbscontrol.css) + In-Editor Find Widget (`findWidget.css`)
            .child(
                div()
                    .h(px(find_bar_height))
                    .w_full()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .bg(ed_bg)
                    .px(px(16.0))
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .text_size(px(12.0))
                    .text_color(tc(0x9D9D9D))
                    .child(
                        div()
                            .h(px(find_bar_height))
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .children(
                            breadcrumb_segments.iter().enumerate().map(|(i, seg)| {
                                let is_last = i + 1 == breadcrumb_segments.len();
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children((i > 0).then(|| codicon(codicons::CHEVRON_RIGHT, 14.0)))
                                    .children(
                                        is_last.then(|| {
                                            self.render_file_icon(
                                                &cur_tab.title,
                                                Some(&cur_tab.language.id),
                                                16.0,
                                            )
                                        }),
                                    )
                                    .child(SharedString::from(seg.clone()))
                            }),
                        ),
                    ),
            )
            // External disk conflict banner (when the file changed or disappeared on disk while dirty).
            .children(cur_tab.disk_conflict.map(|conflict| {
                let tab_id = cur_tab.id;
                let conflict_path = cur_tab.file_path.clone();
                let warn_bg = self.c("inputValidation.warningBackground", 0x352A05);
                let warn_border = self.c("inputValidation.warningBorder", 0xB89500);
                let fg = self.c("editor.foreground", 0xCCCCCC);
                let btn_bg = self.c("button.background", 0x0078D4);
                let btn_fg = self.c("button.foreground", 0xFFFFFF);
                let sec_bg = self.c("button.secondaryBackground", 0x3A3D41);
                let sec_fg = self.c("button.secondaryForeground", 0xFFFFFF);
                let msg = match conflict {
                    sabicode_editor::DiskConflict::Modified => "The file changed on disk since you started editing.",
                    sabicode_editor::DiskConflict::Deleted => "This file was deleted from disk.",
                };
                div()
                    .h(px(30.0))
                    .w_full()
                    .px(px(12.0))
                    .bg(warn_bg)
                    .border_b_1()
                    .border_color(warn_border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.0))
                    .text_color(fg)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().text_color(warn_border).child(codicon(codicons::WARNING, 14.0)))
                            .child(msg),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .px(px(8.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .bg(btn_bg)
                                    .text_color(btn_fg)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.cursor_pointer())
                                    .child(if conflict == sabicode_editor::DiskConflict::Modified { "Overwrite" } else { "Save to Recreate" })
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.force_save_tab(tab_id);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            .children((conflict == sabicode_editor::DiskConflict::Modified).then(|| {
                                div()
                                    .px(px(8.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .bg(sec_bg)
                                    .text_color(sec_fg)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.cursor_pointer())
                                    .child("Compare")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.focused_group = group_idx;
                                            this.compare_active_file_with_saved();
                                            cx.notify();
                                        }),
                                    )
                            }))
                            .child(if conflict == sabicode_editor::DiskConflict::Modified {
                                div()
                                    .px(px(8.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .bg(sec_bg)
                                    .text_color(sec_fg)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.cursor_pointer())
                                    .child("Revert")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.focused_group = group_idx;
                                            this.files_revert();
                                            cx.notify();
                                        }),
                                    )
                            } else {
                                div()
                                    .px(px(8.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .bg(sec_bg)
                                    .text_color(sec_fg)
                                    .flex()
                                    .items_center()
                                    .hover(|s| s.cursor_pointer())
                                    .child("Dismiss")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(p) = &conflict_path {
                                                this.set_disk_conflict_for_path(p, None);
                                            }
                                            cx.notify();
                                        }),
                                    )
                            }),
                    )
            }))
            // Large File Mode banner (>20 MB: disables TextMate, bracket AST, folding, minimap).
            .children(
                (cur_tab.large_file && !cur_tab.large_file_banner_dismissed)
                    .then(|| self.render_large_file_banner(cur_tab, cx)),
            )
            // Code Editor Surface ("Consolas" 14px, 19px line height) + Minimap + Vertical Scrollbar.
            // Sticky Scroll lives inside the left code column so it never shifts the Minimap or
            // scrollbar vertically as enclosing scopes appear/disappear while scrolling.
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .font_family(MONO_FONT)
                    .text_size(px(m.font_size))
                    .relative()
                    .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                        this.focused_group = group_idx;
                        let delta = ev.delta.pixel_delta(px(lh));
                        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                        // Shift turns the wheel sideways; a sideways swipe scrolls sideways.
                        let sideways = if ev.modifiers.shift { if dx != 0.0 { dx } else { dy } } else if dx.abs() > dy.abs() { dx } else { 0.0 };
                        let Some(tab) = this.active_tab_mut() else { return };
                        if sideways != 0.0 {
                            tab.scroll_left.set((tab.scroll_left.get() - sideways).clamp(0.0, max_scroll_left));
                        } else if dy != 0.0 {
                            tab.scroll_lines(if dy < 0.0 { 3 } else { -3 });
                        } else {
                            return;
                        }
                        cx.notify();
                    }))
                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                        let Some((group, start_x, start_scroll, per_px)) = this.hscroll_drag.filter(|d| d.0 == group_idx) else { return };
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.hscroll_drag = None;
                            return;
                        }
                        this.focused_group = group;
                        if let Some(tab) = this.active_tab_mut() {
                            let x = f32::from(ev.position.x);
                            tab.scroll_left.set((start_scroll + (x - start_x) * per_px).clamp(0.0, max_scroll_left));
                            cx.notify();
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| this.hscroll_drag = None),
                    )
                    // Zero-cost bounds probe so mouse hit-testing, word wrap, edge-drop split, and minimap height match real GPUI layout.
                    .child({
                        let slot = self.group_bounds_slot(group_idx);
                        canvas(
                            move |bounds: Bounds<gpui::Pixels>, _, _| slot.set(bounds),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full()
                    })
                    // Code column: `min_w(0)` + `overflow_hidden()` guarantees long code lines never expand
                    // this flex item and shove the Minimap / vertical scrollbar off the right edge.
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            // Sticky Scroll pinned scope headers (`editor.stickyScroll.enabled`)
                            .children((!sticky_lines.is_empty()).then(|| {
                                div()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .flex_shrink_0()
                                    .bg(sticky_bg)
                                    .border_b_1()
                                    .border_color(sticky_border)
                                    .font_family(MONO_FONT)
                                    .text_size(px(m.font_size))
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .children(sticky_lines.into_iter().map(|sl| {
                                        let target_line = sl.line_index;
                                        div()
                                            .h(px(lh))
                                            .w_full()
                                            .min_w(px(0.0))
                                            .overflow_hidden()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .hover(move |s| s.bg(sticky_hover).cursor_pointer())
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.focused_group = group_idx;
                                                    this.input_focus = InputFocus::Editor;
                                                    if let Some(tab) = this.active_tab_mut() {
                                                        tab.reveal_line_column(target_line, 0);
                                                        tab.scroll_to_line(target_line);
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .w(px(gutter))
                                                    .flex_shrink_0()
                                                    .pr(px(16.0))
                                                    .flex()
                                                    .justify_end()
                                                    .text_color(sticky_gutter_fg)
                                                    .child(SharedString::from(sl.line_number.to_string())),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .children(sl.spans.into_iter().map(|sp| {
                                                        div()
                                                            .text_color(rgba(sp.color.to_u32()))
                                                            .when(sp.italic, |d| d.italic())
                                                            .when(sp.bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                                                            .child(SharedString::from(sp.text))
                                                    })),
                                            )
                                    }))
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .min_h(px(0.0))
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .py(px(2.0))
                                    .children(visible_lines.iter().map(|vline| {
                                let line_idx = vline.line_index;
                                let wrap_row = vline.wrap_row;
                                // The line number, the glyph margin, folding and code lens go with a line's first row.
                                let first_row = wrap_row == 0;
                                let conflict_actions = conflict_starts
                                    .get(&line_idx)
                                    .filter(|_| first_row)
                                    .map(|&c_idx| {
                                        self.render_merge_conflict_actions_row(
                                            group_idx,
                                            cur_tab.id,
                                            c_idx,
                                            &merge_conflicts[c_idx],
                                            cx,
                                        )
                                    });
                                let lens_row = lens_lines.get(&line_idx).filter(|_| first_row).map(|l| self.render_lens_row(cur_tab, line_idx, l, cx));
                                let bulb_here = bulb.filter(|_| line_idx == caret_line && first_row);
                                let bp = bp_lines.get(&(line_idx + 1)).copied().filter(|_| first_row);
                                let is_stop_line = stop_line == Some(line_idx + 1);
                                let row_bg = if is_stop_line {
                                    // `editor.stackFrameHighlightBackground` (#ffff0033 on the editor background).
                                    tc(0x4B4B1F)
                                } else if let Some(ck) = sabicode_editor::conflict_line_kind(&merge_conflicts, line_idx) {
                                    self.merge_conflict_line_bg(ck)
                                } else if vline.is_active_line && is_group_focused {
                                    tc(0x262626)
                                } else {
                                    ed_bg
                                };
                                let bp_path = cur_path.clone();
                                let num_fg = if vline.is_active_line && is_group_focused {
                                    tc(0xCCCCCC)
                                } else {
                                    tc(0x6E7681)
                                };

                                let row = div()
                                    .h(px(lh))
                                    .w_full()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .bg(row_bg)
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .cursor_text()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                            this.editor_mouse_down(group_idx, (line_idx, wrap_row), ev, window);
                                            cx.notify();
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, window, cx| {
                                        if this.editor_mouse_drag(group_idx, (line_idx, wrap_row), ev, window)
                                            || this.editor_mouse_hover_move(group_idx, (line_idx, wrap_row), ev, window)
                                        {
                                            cx.notify();
                                        }
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                            this.editor_context_menu(group_idx, (line_idx, wrap_row), ev, window);
                                            cx.notify();
                                        }),
                                    )
                                    // Line Number, Codicon Fold Chevron & 3px Quick Diff Gutter Bar
                                    .child(
                                        div()
                                            .w(px(gutter))
                                            .flex_shrink_0()
                                            .relative()
                                            .pr(px(6.0))
                                            // Glyph margin: breakpoint dot / current stack frame arrow; click toggles a breakpoint.
                                            .child(
                                                div()
                                                    .absolute()
                                                    .left(px(0.0))
                                                    .top(px(0.0))
                                                    .w(px(18.0))
                                                    .h(px(lh))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .children(bp.map(|(enabled, verified)| {
                                                        div().size(px(10.0)).rounded(px(5.0)).bg(if enabled && verified { tc(0xE51400) } else { tc(0x848484) })
                                                    }))
                                                    .children((is_stop_line && first_row).then(|| {
                                                        div().absolute().left(px(2.0)).top(px(1.0)).text_color(tc(0xFFCC00)).child(debug_view_icon("debug-stackframe"))
                                                    }))
                                                    // Lightbulb (`lightBulbWidget.ts`, gutter variant): opens the Quick Fix menu.
                                                    .children(bulb_here.filter(|_| bp.is_none() && !is_stop_line).map(|autofix| {
                                                        div()
                                                            .text_color(if autofix { tc(0x75BEFF) } else { tc(0xFFCC00) })
                                                            .child(debug_view_icon(if autofix { "lightbulb-autofix" } else { "lightbulb" }))
                                                            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                this.lang_quick_fix();
                                                                cx.notify();
                                                            }))
                                                    }))
                                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        if let Some(p) = bp_path.as_ref().filter(|_| first_row) {
                                                            this.toggle_breakpoint(p, line_idx + 1);
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                                            )
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_end()
                                            .gap(px(4.0))
                                            .text_size(px(m.font_size - 1.0))
                                            .text_color(num_fg)
                                            .child(if first_row && !self.zen_hides_line_numbers() {
                                                format!("{:>3}", vline.line_number)
                                            } else {
                                                String::new()
                                            })
                                            .child(if vline.is_fold_start && first_row {
                                                codicon(
                                                    if vline.is_folded {
                                                        codicons::CHEVRON_RIGHT
                                                    } else {
                                                        codicons::CHEVRON_DOWN
                                                    },
                                                    14.0,
                                                )
                                            } else {
                                                div().w(px(14.0))
                                            })
                                            .child(if let Some(diff_kind) = vline.gutter_diff {
                                                div()
                                                    .w(px(3.0))
                                                    .h(px(lh))
                                                    .bg(match diff_kind {
                                                        sabicode_git::GutterDiffKind::Added => tk("editorGutter.addedBackground", 0x2EA043),
                                                        sabicode_git::GutterDiffKind::Modified => tk("editorGutter.modifiedBackground", 0x0078D4),
                                                        sabicode_git::GutterDiffKind::DeletedBelow => tk("editorGutter.deletedBackground", 0xF85149),
                                                    })
                                            } else {
                                                div().w(px(3.0)).h(px(lh))
                                            })
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.focused_group = group_idx;
                                                    if let Some(tab) = this.active_tab_mut().filter(|_| first_row) {
                                                        tab.toggle_fold_at_line(line_idx);
                                                        cx.notify();
                                                    }
                                                }),
                                            ),
                                    )
                                    // Highlighted code: segments split at carets, selections and diagnostic squiggles,
                                    // shifted by the horizontal scroll and clipped at the gutter.
                                    .child(
                                        div().flex_1().min_w(px(0.0)).h_full().relative().flex().flex_row().overflow_hidden().child(
                                        div()
                                            .flex_shrink_0()
                                            .relative()
                                            .ml(px(vline.row_indent as f32 * cw - scroll_left))
                                            .h_full()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .whitespace_nowrap()
                                            .children(vline.indent_guides.iter().map(|&(col, active)| {
                                                div()
                                                    .absolute()
                                                    .left(px(col as f32 * cw))
                                                    .top_0()
                                                    .w(px(1.0))
                                                    .h_full()
                                                    .bg(if active { active_guide_col } else { guide_col })
                                            }))
                                            .children(vline.segments.iter().map(|seg| {
                                                let caret = (seg.caret_before && is_group_focused).then(|| {
                                                    div()
                                                        .absolute()
                                                        .left(px(-1.0))
                                                        .top(px(caret_top))
                                                        .w(px(2.0))
                                                        .h(px(caret_h))
                                                        .bg(caret_col)
                                                });
                                                div()
                                                    .relative()
                                                    .h_full()
                                                    .flex()
                                                    .items_center()
                                                    .text_color(rgba(seg.color.to_u32()))
                                                    .when(seg.italic, |d| d.italic())
                                                    .when(seg.bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                                                    .when_some(seg.background, |d, c| d.bg(rgba(c.to_u32())))
                                                    .when_some(seg.find_match, |d, is_cur| {
                                                        if is_cur {
                                                            d.bg(find_cur_bg).border_1().border_color(find_cur_border)
                                                        } else {
                                                            d.bg(find_other_bg)
                                                        }
                                                    })
                                                    .when(seg.bracket_match && !seg.selected, |d| {
                                                        d.bg(bracket_bg).border_1().border_color(bracket_border)
                                                    })
                                                    .when(seg.inlay, |d| d.rounded(px(2.0)))
                                                    .when(seg.selected, |d| d.bg(sel_bg))
                                                    .when(seg.ime_marked, |d| d.underline())
                                                    .when_some(seg.squiggle, |d, c| {
                                                        d.text_decoration_1()
                                                            .text_decoration_wavy()
                                                            .text_decoration_color(rgba(c.to_u32()))
                                                    })
                                                    .child(SharedString::from(seg.text.clone()))
                                                    .children(caret)
                                            }))
                                            // Selected line break (VS Code paints a char-wide block after the text).
                                            .children(vline.eol_selected.then(|| div().w(px(cw * 0.92)).h_full().bg(sel_bg)))
                                            .children((vline.caret_at_end && is_group_focused).then(|| {
                                                div().w(px(2.0)).h(px(caret_h)).ml(px(-1.0)).bg(caret_col)
                                            }))
                                            // Subtle end-of-line inline Git blame on the active cursor line.
                                            .children(
                                                (vline.is_active_line && vline.last_row && is_group_focused)
                                                    .then(|| inline_blame.clone())
                                                    .flatten()
                                                    .map(|blame_text| {
                                                        div()
                                                            .ml(px(28.0))
                                                            .font_family(UI_FONT)
                                                            .text_size(px((m.font_size - 2.0).max(10.0)))
                                                            .italic()
                                                            .text_color(blame_fg)
                                                            .child(SharedString::from(blame_text))
                                                    }),
                                            ),
                                        ),
                                    );
                                // Multi-line ghost text continues below the caret line.
                                let ghost = ghost_rows.as_ref().filter(|(l, _)| *l == line_idx && vline.last_row).map(|(_, lines)| {
                                    lines
                                        .iter()
                                        .map(|l| {
                                            div()
                                                .h(px(lh))
                                                .w_full()
                                                .min_w(px(0.0))
                                                .pl(px(gutter))
                                                .flex()
                                                .items_center()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_color(ghost_fg)
                                                .child(div().flex_shrink_0().ml(px(-scroll_left)).child(SharedString::from(l.replace('\t', "    "))))
                                        })
                                        .collect::<Vec<_>>()
                                });
                                div()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .children(conflict_actions)
                                    .children(lens_row)
                                    .child(row)
                                    .children(ghost.into_iter().flatten())
                            })),
                            ),
                    )
                    // Minimap (`minimap.ts`, blocks mode), controlled by `editor.minimap.enabled` (disabled in Large File Mode).
                    .children((self.minimap_enabled() && !cur_tab.large_file).then(|| self.render_minimap(group_idx, cur_tab, cx)))
                    // 10px Vertical Editor Scrollbar with overview ruler ticks.
                    .child(self.render_editor_vscrollbar(group_idx, cur_tab, cx))
                    // Floating bottom-right `Open in Merge Editor` action button when Git merge conflicts are present.
                    .children((!merge_conflicts.is_empty()).then(|| {
                        let n_conf = merge_conflicts.len();
                        let btn_bg = self.c("button.background", 0x0078D4);
                        let btn_fg = self.c("button.foreground", 0xFFFFFF);
                        div()
                            .absolute()
                            .right(px(22.0))
                            .bottom(px(18.0))
                            .px(px(12.0))
                            .h(px(28.0))
                            .rounded(px(4.0))
                            .bg(btn_bg)
                            .text_color(btn_fg)
                            .font_family(UI_FONT)
                            .text_size(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .hover(|s| s.cursor_pointer())
                            .child(codicon(codicons::GIT_MERGE, 14.0))
                            .child(format!(
                                "Open in Merge Editor ({n_conf} conflict{})",
                                if n_conf == 1 { "" } else { "s" }
                            ))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.focused_group = group_idx;
                                    this.open_merge_editor();
                                    cx.notify();
                                }),
                            )
                    }))
                    .children((content_width > text_width + 1.0).then(|| {
                        let thumb_width = (text_width * text_width / content_width).max(20.0);
                        let travel = (text_width - thumb_width).max(1.0);
                        let thumb_left = scroll_left / max_scroll_left.max(1.0) * travel;
                        let per_px = max_scroll_left / travel;
                        let dragging = self.hscroll_drag.is_some_and(|d| d.0 == group_idx);
                        let slider = self.c("scrollbarSlider.background", 0x424242);
                        let slider_hover = self.c("scrollbarSlider.hoverBackground", 0x4F4F4F);
                        let slider_active = self.c("scrollbarSlider.activeBackground", 0x5A5A5A);
                        div()
                            .absolute()
                            .left(px(gutter))
                            .bottom_0()
                            .w(px(text_width))
                            .h(px(10.0))
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(thumb_left))
                                    .w(px(thumb_width))
                                    .h_full()
                                    .bg(if dragging { slider_active } else { slider })
                                    .hover(move |s| s.bg(slider_hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.focused_group = group_idx;
                                            this.hscroll_drag = Some((group_idx, f32::from(ev.position.x), scroll_left, per_px));
                                            cx.notify();
                                        }),
                                    ),
                            )
                    }))
                    // Floating In-Editor Find & Replace Widget (top-right inside editor canvas).
                    .children(find_widget),
            )
            // Phase 4: Floating Suggest / Autocomplete Widget (`suggest.css` - width: 430px, `#202020` bg, `1px solid #454545` border)
            .children((self.suggest_open && is_group_focused).then(|| {
                let items = self.suggest_items.clone();
                let sel_idx = self.suggest_selected_idx;
                let first_vis = (sel_idx + 1).saturating_sub(12);
                let selected_doc = items
                    .get(sel_idx)
                    .map(|it| it.documentation.clone())
                    .unwrap_or_default();
                div()
                    .absolute()
                    .top(px(suggest_pos.0))
                    .left(px(suggest_pos.1))
                    .w(px(430.0))
                    .bg(tc(0x202020))
                    .border_1()
                    .border_color(tc(0x454545))
                    .rounded(px(4.0))
                    .p(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .children(items.into_iter().enumerate().skip(first_vis).take(12).map(|(idx, item)| {
                        let is_sel = idx == sel_idx;
                        let icon_col = item.kind.icon_color();
                        div()
                            .h(px(22.0))
                            .w_full()
                            .px(px(8.0))
                            .rounded(px(2.0))
                            .bg(if is_sel {
                                tc(0x04395E)
                            } else {
                                tc(0x202020)
                            })
                            .text_color(if is_sel {
                                tc(0xFFFFFF)
                            } else {
                                tc(0xCCCCCC)
                            })
                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_size(px(13.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.suggest_selected_idx = idx;
                                    this.accept_suggest_selection();
                                    cx.notify();
                                }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_color(rgba(icon_col.to_u32()))
                                            .child(codicon(item.kind.codicon(), 16.0)),
                                    )
                                    .child(SharedString::from(item.label)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(if is_sel {
                                        tc(0xCCCCCC)
                                    } else {
                                        tc(0x868686)
                                    })
                                    .child(SharedString::from(item.detail)),
                            )
                    }))
                    .children((!selected_doc.is_empty()).then(|| {
                        div()
                            .w_full()
                            .px(px(8.0))
                            .pt(px(4.0))
                            .border_t_1()
                            .border_color(tc(0x313131))
                            .text_size(px(11.0))
                            .text_color(tc(0x9D9D9D))
                            .child(SharedString::from(selected_doc))
                    }))
            }))
            // Phase 4: Floating Hover Documentation Card (`hover.css` - width: 460px, `#202020` bg, `1px solid #454545` border)
            .children(
                self.hover_info
                    .clone()
                    .filter(|_| self.hover_anchor.map_or(is_group_focused, |(hg, _, _)| hg == group_idx))
                    .map(|hover| {
                        let def_target = hover.target_path.clone();
                        let def_line = hover.target_line;
                        let def_col = hover.target_col;
                        // Position near the mouse-hovered symbol if triggered by dwell, else near the caret.
                        let (hover_top, hover_left) = if let Some((_, hl, hc)) = self.hover_anchor.filter(|(hg, _, _)| *hg == group_idx) {
                            let row_idx = visible_lines
                                .iter()
                                .position(|l| l.line_index == hl)
                                .unwrap_or(0);
                            let lens_above = visible_lines
                                .iter()
                                .take(row_idx + 1)
                                .filter(|l| l.wrap_row == 0 && lens_lines.contains_key(&l.line_index))
                                .count();
                            let top_of_code = vscode_layout::EDITOR_TAB_HEIGHT_PX + find_bar_height + sticky_h + 2.0;
                            let line_top = top_of_code + (row_idx + lens_above) as f32 * lh;
                            let top = (line_top + lh).min((cur_tab.visible_line_count.saturating_sub(5)) as f32 * lh);
                            let left = (gutter + hc as f32 * cw - scroll_left).clamp(gutter, (gutter + text_width - 460.0).max(gutter));
                            (top, left)
                        } else {
                            (suggest_pos.0, suggest_pos.1 + 30.0)
                        };
                        div()
                            .absolute()
                            .top(px(hover_top))
                            .left(px(hover_left))
                            .w(px(460.0))
                            .bg(tc(0x202020))
                            .border_1()
                            .border_color(tc(0x454545))
                            .rounded(px(4.0))
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            // Signature Code Block (omitted when the hover is plain documentation)
                            .when(!hover.signature.trim().is_empty(), |d| d.child(
                                div()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .border_b_1()
                                    .border_color(tc(0x313131))
                                    .font_family(MONO_FONT)
                                    .text_size(px(13.0))
                                    .text_color(tc(0xDCDCAA))
                                    .child(SharedString::from(hover.signature)),
                            ))
                            // Documentation Body
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(tc(0xCCCCCC))
                                    .child(SharedString::from(strip_inline_markdown(&hover.doc_comment))),
                            )
                            // Hover Status Bar (`editorHoverWidget.statusBarBackground` `#252526`)
                            .child(
                                div()
                                    .h(px(24.0))
                                    .px(px(10.0))
                                    .bg(tc(0x252526))
                                    .border_t_1()
                                    .border_color(tc(0x313131))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(tc(0x9D9D9D))
                                    .child(format!("Defined in {}", hover.defined_in))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(10.0))
                                            .children(def_target.map(|p| {
                                                div()
                                                    .text_color(tc(0x3794FF))
                                                    .hover(|s| s.cursor_pointer())
                                                    .child("Go to Definition (F12)")
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, _, cx| {
                                                            this.hover_info = None;
                                                            this.open_file_at_location(
                                                                &p, def_line, def_col,
                                                            );
                                                            cx.notify();
                                                        }),
                                                    )
                                            }))
                                            .child(
                                                div()
                                                    .hover(|s| s.cursor_pointer())
                                                    .child(codicon(codicons::CLOSE, 12.0))
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.hover_info = None;
                                                            cx.notify();
                                                        }),
                                                    ),
                                            ),
                                    ),
                            )
                    }),
            )
            // A webview panel covers the editor area below the tab bar.
            .children(cur_tab.webview.filter(|_| !self.quick_input_open && !self.menubar.is_open()).map(|h| {
                div()
                    .absolute()
                    .top(px(vscode_layout::EDITOR_TAB_HEIGHT_PX))
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .bg(ed_bg)
                    .child(self.webview_slot(h))
            }))
            // Parameter hints (above the caret line) and the Quick Fix menu (below it).
            .children(if is_group_focused && !self.suggest_open { self.render_signature_help(suggest_pos.2, suggest_pos.1 + 22.0, cx) } else { None })
            .children(if is_group_focused { self.render_code_action_menu(suggest_pos.2 + lh, suggest_pos.1 + 22.0, cx) } else { None })
    }

    /// Renders the Floating Quick Input Modal (`reference/vscode/src/vs/platform/quickinput/browser/media/quickInput.css`).
    fn render_quick_input_modal(&self, cx: &mut Context<Self>) -> gpui::Div {
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let quick_bg = self.c("quickInput.background", 0x222222);
        let widget_border = self.c("widget.border", 0x313131);
        let trimmed_q = self.quick_input_query.trim_start();
        let is_cmd = trimmed_q.starts_with('>');
        let is_sym = trimmed_q.starts_with('@');
        let selected_idx = self.quick_input_selected_idx;
        let query_str = self.quick_input_query.clone();

        let list_rows: Vec<gpui::Div> = if self.quick_input_mode == QuickInputMode::Picker {
            self.render_picker_rows(cx)
        } else if let Some(rows) = self.render_menu_pick_rows(cx) {
            rows
        } else if self.quick_input_mode == QuickInputMode::References {
            self.render_ref_rows(cx)
        } else if self.quick_input_mode == QuickInputMode::Recent {
            self.render_recent_rows(cx)
        } else if self.quick_input_mode == QuickInputMode::Task {
            let first = (selected_idx + 1).saturating_sub(14);
            self.tasks_filtered()
                .into_iter()
                .enumerate()
                .skip(first)
                .take(14)
                .map(|(idx, (_, t))| {
                    let is_sel = idx == selected_idx;
                    div()
                        .h(px(22.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(2.0))
                        .bg(if is_sel { tc(0x04395E) } else { quick_bg })
                        .text_color(if is_sel { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.0))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.quick_input_selected_idx = idx;
                                this.tasks_accept_pick();
                                cx.notify();
                            }),
                        )
                        .child(div().flex().flex_row().items_center().gap(px(6.0)).child(debug_view_icon("tools")).child(SharedString::from(t.label.clone())))
                        .child(div().text_size(px(11.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(match t.group {
                            Some(sabicode_tasks::TaskGroup::Build) => format!("{} · build", t.source),
                            Some(sabicode_tasks::TaskGroup::Test) => format!("{} · test", t.source),
                            None => t.source.clone(),
                        })))
                })
                .collect()
        } else if self.quick_input_mode == QuickInputMode::Extension {
            match &self.xh.quick {
                Some(exthost_view::ExtQuickInput::Input { prompt, password, .. }) => vec![div()
                    .h(px(22.0))
                    .w_full()
                    .px(px(10.0))
                    .text_size(px(12.0))
                    .text_color(tc(0x9D9D9D))
                    .flex()
                    .items_center()
                    .child(SharedString::from(format!(
                        "{}{}  (Press 'Enter' to confirm or 'Escape' to cancel)",
                        prompt,
                        if *password { " [hidden]" } else { "" }
                    )))],
                _ => {
                    let placeholder = match &self.xh.quick {
                        Some(exthost_view::ExtQuickInput::Pick { placeholder, .. }) => placeholder.clone(),
                        _ => String::new(),
                    };
                    let mut rows: Vec<gpui::Div> = Vec::new();
                    if !placeholder.is_empty() {
                        rows.push(div().h(px(22.0)).px(px(10.0)).text_size(px(12.0)).text_color(tc(0x9D9D9D)).flex().items_center().child(SharedString::from(placeholder)));
                    }
                    let first = (selected_idx + 1).saturating_sub(14);
                    rows.extend(self.exthost_pick_items().into_iter().enumerate().skip(first).take(14).map(|(idx, (_, label, desc))| {
                        let is_sel = idx == selected_idx;
                        div()
                            .h(px(22.0))
                            .w_full()
                            .px(px(10.0))
                            .rounded(px(2.0))
                            .bg(if is_sel { tc(0x04395E) } else { quick_bg })
                            .text_color(if is_sel { tc(0xFFFFFF) } else { tc(0xCCCCCC) })
                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(px(13.0))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.quick_input_selected_idx = idx;
                                    this.exthost_accept_quick();
                                    cx.notify();
                                }),
                            )
                            .child(Self::render_icon_label(&label))
                            .child(div().text_size(px(12.0)).text_color(tc(0x9D9D9D)).child(SharedString::from(desc)))
                    }));
                    rows
                }
            }
        } else if self.quick_input_mode == QuickInputMode::Rename {
            vec![div()
                .h(px(22.0))
                .w_full()
                .px(px(10.0))
                .text_size(px(12.0))
                .text_color(tc(0x9D9D9D))
                .flex()
                .items_center()
                .child("Rename symbol: type the new name, press Enter to rename or Escape to cancel")]
        } else if is_cmd {
            let first = (selected_idx + 1).saturating_sub(14);
            self.filtered_palette_commands()
                .into_iter()
                .enumerate()
                .skip(first)
                .take(14)
                .map(|(idx, (cmd, _))| {
                    let is_sel = idx == selected_idx;
                    let cmd_id = cmd.id.clone();
                    div()
                        .h(px(22.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(2.0))
                        .bg(if is_sel {
                            tc(0x04395E)
                        } else {
                            quick_bg
                        })
                        .text_color(if is_sel {
                            tc(0xFFFFFF)
                        } else {
                            tc(0xCCCCCC)
                        })
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.0))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.execute_palette_command(&cmd_id, cx);
                                cx.notify();
                            }),
                        )
                        .child(if cmd.category.is_empty() { cmd.title.clone() } else { format!("{}: {}", cmd.category, cmd.title) })
                        .children((!cmd.keybinding.is_empty()).then(|| render_keybinding(&cmd.keybinding)))
                })
                .collect()
        } else if is_sym {
            let first = (selected_idx + 1).saturating_sub(14);
            self.filtered_document_symbols()
                .into_iter()
                .enumerate()
                .skip(first)
                .take(14)
                .map(|(idx, sym)| {
                    let is_sel = idx == selected_idx;
                    let icon_col = sym.kind.icon_color();
                    let target_line = sym.line;
                    let target_col = sym.column;
                    div()
                        .h(px(22.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(2.0))
                        .bg(if is_sel {
                            tc(0x04395E)
                        } else {
                            quick_bg
                        })
                        .text_color(if is_sel {
                            tc(0xFFFFFF)
                        } else {
                            tc(0xCCCCCC)
                        })
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.0))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.quick_input_open = false;
                                this.input_focus = InputFocus::Editor;
                                if let Some(tab) = this.active_tab_mut() {
                                    tab.reveal_line_column(target_line, target_col);
                                }
                                cx.notify();
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_color(rgba(icon_col.to_u32()))
                                        .child(codicon(sym.kind.codicon(), 16.0)),
                                )
                                .child(SharedString::from(sym.name)),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(tc(0x868686))
                                .child(format!("Ln {}", sym.line + 1)),
                        )
                })
                .collect()
        } else {
            let first = (selected_idx + 1).saturating_sub(14);
            self.filtered_quick_open_files()
                .into_iter()
                .enumerate()
                .skip(first)
                .take(14)
                .map(|(idx, fm)| {
                    let is_sel = idx == selected_idx;
                    let file_icon = self.render_file_icon(&fm.entry.file_name, None, 18.0);
                    let path_to_open = fm.entry.path.clone();
                    div()
                        .h(px(22.0))
                        .w_full()
                        .px(px(10.0))
                        .rounded(px(2.0))
                        .bg(if is_sel {
                            tc(0x04395E)
                        } else {
                            quick_bg
                        })
                        .text_color(if is_sel {
                            tc(0xFFFFFF)
                        } else {
                            tc(0xCCCCCC)
                        })
                        .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(13.0))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.quick_input_open = false;
                                this.input_focus = InputFocus::Editor;
                                this.open_or_focus_file(&path_to_open);
                                cx.notify();
                            }),
                        )
                        .child(file_icon)
                        .child(SharedString::from(fm.entry.file_name))
                        .children((!fm.entry.dir_display.is_empty()).then(|| {
                            div()
                                .text_size(px(11.0))
                                .text_color(tc(0x868686))
                                .child(SharedString::from(fm.entry.dir_display))
                        }))
                })
                .collect()
        };

        // Top-centered `.quick-input-widget` (`width: 600px`, `top: 35px`, `#222222` bg, `1px solid #313131` border)
        div()
            .absolute()
            .top(px(vscode_layout::QUICK_INPUT_TOP_PX))
            .left(px(0.0))
            .right(px(0.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(vscode_layout::QUICK_INPUT_WIDTH_PX))
                    .bg(quick_bg)
                    .border_1()
                    .border_color(widget_border)
                    .rounded(px(8.0))
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    // `.quick-input-header` Input Box
                    .child(
                        div()
                            .h(px(26.0))
                            .w_full()
                            .px(px(8.0))
                            .bg(tc(0x313131))
                            .border_1()
                            .border_color(act_border)
                            .rounded(px(2.0))
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .text_color(if query_str.is_empty() {
                                tc(0x868686)
                            } else {
                                tc(0xFFFFFF)
                            })
                            .child({
                                let placeholder = match self.quick_input_mode {
                                    QuickInputMode::Picker => self.picker.placeholder.clone(),
                                    QuickInputMode::Task => "Select the task to run".to_string(),
                                    QuickInputMode::Theme => "Select Color Theme".to_string(),
                                    QuickInputMode::Recent => "Open a recent folder (replaces this window) or file".to_string(),
                                    QuickInputMode::References => format!("{} — type to filter, Enter to open", self.lang.refs_title),
                                    _ => "Search files by name (append '>' for commands)".to_string(),
                                };
                                div().flex_1().min_w(px(0.0)).overflow_hidden().child(
                                    self.render_text_input(InputFocus::QuickInput, &query_str, &placeholder, true),
                                )
                            }),
                    )
                    // `.quick-input-list`
                    .child(
                        div()
                            .id("quick-input-list")
                            .w_full()
                            .max_h(px(330.0))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(list_rows),
                    ),
            )
    }

    /// Renders the Source Control Viewlet (`reference/vscode/src/vs/workbench/contrib/scm/browser/media/scm.css`
    /// and `reference/vscode/extensions/git/src/repository.ts`).
    fn render_scm_viewlet(&self, cx: &mut Context<Self>) -> gpui::Div {
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let input_bg = self.c("input.background", 0x313131);
        let input_border = self.c("input.border", 0x3C3C3C);
        let commit_focused = self.input_focus == InputFocus::ScmCommitMessage;
        let commit_msg = self.git_commit_message.clone();
        let staged = self.git_state.staged_changes.clone();
        let changes = self.git_state.working_tree_changes.clone();
        let staged_exp = self.git_state.staged_expanded;
        let changes_exp = self.git_state.changes_expanded;

        div()
            .flex_1()
            .flex()
            .flex_col()
            .overflow_hidden()
            // `.scm-input` & `.button-container` (`padding: 0 12px 8px 12px`)
            .child(
                div()
                    .px(px(12.0))
                    .pb(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    // `.scm-editor` Commit Message Input Box (grows cleanly for multi-line messages)
                    .child(
                        div()
                            .min_h(px(28.0))
                            .max_h(px(84.0))
                            .w_full()
                            .px(px(8.0))
                            .py(px(4.0))
                            .bg(input_bg)
                            .border_1()
                            .border_color(if commit_focused {
                                act_border
                            } else {
                                input_border
                            })
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .overflow_hidden()
                            .text_size(px(13.0))
                            .cursor_text()
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.input_focus = InputFocus::ScmCommitMessage;
                                    cx.notify();
                                }),
                            )
                            .child(self.render_multiline_input(
                                InputFocus::ScmCommitMessage,
                                &commit_msg,
                                "Message (Ctrl+Enter to commit)",
                                commit_focused,
                            )),
                    )
                    // `.button-container` Primary `#0078D4` Commit Action Button
                    .child(
                        div()
                            .h(px(28.0))
                            .w_full()
                            .bg(tk("button.background", 0x0078D4))
                            .hover(|s| s.bg(tc(0x026EC1)).cursor_pointer())
                            .rounded(px(4.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .text_size(px(13.0))
                            .text_color(tk("button.foreground", 0xFFFFFF))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.commit_staged_git_changes();
                                    cx.notify();
                                }),
                            )
                            .child(codicon(codicons::CHECK, 16.0))
                            .child("Commit"),
                    )
                    // Secondary Git actions row (Amend, Pull, Push, Stash, Pop)
                    .child({
                        let sec_bg = self.c("button.secondaryBackground", 0x2B2B2B);
                        let sec_fg = self.c("button.secondaryForeground", 0xCCCCCC);
                        let border_c = self.c("sideBar.border", 0x313131);
                        let git_btn = |label: &'static str, cmd: &'static str, cx: &mut Context<Self>| {
                            div()
                                .flex_1()
                                .h(px(22.0))
                                .rounded(px(2.0))
                                .bg(sec_bg)
                                .border_1()
                                .border_color(border_c)
                                .text_color(sec_fg)
                                .text_size(px(11.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                .child(label)
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.git_command(cmd, cx);
                                        cx.notify();
                                    }),
                                )
                        };
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(git_btn("Amend", "git.commitAmend", cx))
                            .child(git_btn("Pull", "git.pull", cx))
                            .child(git_btn("Push", "git.push", cx))
                            .child(git_btn("Stash", "git.stash", cx))
                            .child(git_btn("Pop", "git.stashPop", cx))
                    }),
            )
            // Resource Groups (`STAGED CHANGES` + `CHANGES`); extension source controls follow right below.
            .child(
                div()
                    .id("scm-changes-list")
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    // 1. STAGED CHANGES Group (shown when staged changes exist)
                    .children((!staged.is_empty()).then(|| {
                        let staged_count = staged.len();
                        div()
                            .flex()
                            .flex_col()
                            // `.resource-group` Header Row (`22px` height)
                            .child(
                                div()
                                    .h(px(22.0))
                                    .w_full()
                                    .px(px(8.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(tc(0xCCCCCC))
                                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.git_state.staged_expanded =
                                                !this.git_state.staged_expanded;
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(codicon(
                                                if staged_exp {
                                                    codicons::CHEVRON_DOWN
                                                } else {
                                                    codicons::CHEVRON_RIGHT
                                                },
                                                16.0,
                                            ))
                                            .child("STAGED CHANGES"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            // Unstage All (`-`) button
                                            .child(
                                                div()
                                                    .w(px(18.0))
                                                    .h(px(18.0))
                                                    .rounded(px(2.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                                    .child(codicon(codicons::REMOVE, 14.0))
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            let res =
                                                                git_unstage_all(&this.workspace_root);
                                                            this.report_git("unstage", res);
                                                            this.refresh_git_state();
                                                            cx.notify();
                                                        }),
                                                    ),
                                            )
                                            // Circular Count Badge (`#4D4D4D`)
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .h(px(16.0))
                                                    .rounded(px(2.0))
                                                    .bg(tc(0x4D4D4D))
                                                    .text_color(tk("badge.foreground", 0xFFFFFF))
                                                    .text_size(px(10.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(format!("{staged_count}")),
                                            ),
                                    ),
                            )
                            // Staged File Rows
                            .children(staged_exp.then(|| {
                                div().flex().flex_col().children(
                                    staged.into_iter().map(|item| {
                                        let file_icon = self.render_file_icon(&item.file_name, None, 18.0);
                                        let st_col = item.status.color();
                                        let st_letter = item.status.status_letter();
                                        let open_path = item.path.clone();
                                        let open_file_path = item.path.clone();
                                        let rel_for_diff = item.relative_path.clone();
                                        let rel_for_unstage = item.relative_path.clone();

                                        div()
                                            .h(px(22.0))
                                            .w_full()
                                            .pl(px(22.0))
                                            .pr(px(10.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_git_diff(&open_path, rel_for_diff.clone(), true);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .overflow_hidden()
                                                    .child(file_icon)
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(rgba(st_col.to_u32()))
                                                            .child(SharedString::from(
                                                                item.file_name,
                                                            )),
                                                    )
                                                    .children(
                                                        (!item.dir_display.is_empty()).then(|| {
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(tc(0x868686))
                                                                .child(SharedString::from(
                                                                    item.dir_display,
                                                                ))
                                                        }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    // Open File button
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .h(px(18.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::GO_TO_FILE, 14.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.open_or_focus_file(&open_file_path);
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            ),
                                                    )
                                                    // Unstage (`-`) button
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .h(px(18.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::REMOVE, 14.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        let res = git_unstage_file(
                                                                            &this.workspace_root,
                                                                            &rel_for_unstage,
                                                                        );
                                                                        this.report_git("unstage", res);
                                                                        this.refresh_git_state();
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            ),
                                                    )
                                                    // Status Letter (`M`, `A`, `D`, `R`)
                                                    .child(
                                                        div()
                                                            .w(px(14.0))
                                                            .text_size(px(12.0))
                                                            .text_color(rgba(st_col.to_u32()))
                                                            .flex()
                                                            .justify_center()
                                                            .child(st_letter),
                                                    ),
                                            )
                                    }),
                                )
                            }))
                    }))
                    // 2. CHANGES Working Tree Group
                    .child({
                        let changes_count = changes.len();
                        div()
                            .flex()
                            .flex_col()
                            // `.resource-group` Header Row (`22px` height)
                            .child(
                                div()
                                    .h(px(22.0))
                                    .w_full()
                                    .px(px(8.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(tc(0xCCCCCC))
                                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.git_state.changes_expanded =
                                                !this.git_state.changes_expanded;
                                            cx.notify();
                                        }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(codicon(
                                                if changes_exp {
                                                    codicons::CHEVRON_DOWN
                                                } else {
                                                    codicons::CHEVRON_RIGHT
                                                },
                                                16.0,
                                            ))
                                            .child("CHANGES"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(6.0))
                                            // Stage All (`+`) button
                                            .child(
                                                div()
                                                    .w(px(18.0))
                                                    .h(px(18.0))
                                                    .rounded(px(2.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                                    .child(codicon(codicons::ADD, 14.0))
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            let res =
                                                                git_stage_all(&this.workspace_root);
                                                            this.report_git("stage", res);
                                                            this.refresh_git_state();
                                                            cx.notify();
                                                        }),
                                                    ),
                                            )
                                            // Circular Count Badge (`#4D4D4D`)
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .h(px(16.0))
                                                    .rounded(px(2.0))
                                                    .bg(tc(0x4D4D4D))
                                                    .text_color(tk("badge.foreground", 0xFFFFFF))
                                                    .text_size(px(10.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(format!("{changes_count}")),
                                            ),
                                    ),
                            )
                            // Working Tree Change Rows
                            .children(changes_exp.then(|| {
                                div().flex().flex_col().children(
                                    changes.into_iter().map(|item| {
                                        let file_icon = self.render_file_icon(&item.file_name, None, 18.0);
                                        let st_col = item.status.color();
                                        let st_letter = item.status.status_letter();
                                        let st_kind = item.status;
                                        let open_path = item.path.clone();
                                        let open_file_path = item.path.clone();
                                        let rel_for_diff = item.relative_path.clone();
                                        let rel_for_stage = item.relative_path.clone();
                                        let rel_for_discard = item.relative_path.clone();
                                        let full_for_discard = item.path.clone();

                                        div()
                                            .h(px(22.0))
                                            .w_full()
                                            .pl(px(22.0))
                                            .pr(px(10.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_git_diff(&open_path, rel_for_diff.clone(), false);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .overflow_hidden()
                                                    .child(file_icon)
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(rgba(st_col.to_u32()))
                                                            .child(SharedString::from(
                                                                item.file_name,
                                                            )),
                                                    )
                                                    .children(
                                                        (!item.dir_display.is_empty()).then(|| {
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(tc(0x868686))
                                                                .child(SharedString::from(
                                                                    item.dir_display,
                                                                ))
                                                        }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    // Open File button
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .h(px(18.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::GO_TO_FILE, 14.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.open_or_focus_file(&open_file_path);
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            ),
                                                    )
                                                    // Discard Changes (`\u{eae2}`) button
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .h(px(18.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(
                                                                codicons::DISCARD,
                                                                14.0,
                                                            ))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.request_discard(
                                                                            rel_for_discard.clone(),
                                                                            st_kind,
                                                                            full_for_discard.clone(),
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            ),
                                                    )
                                                    // Stage File (`+`) button
                                                    .child(
                                                        div()
                                                            .w(px(18.0))
                                                            .h(px(18.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::ADD, 14.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        let res = git_stage_file(
                                                                            &this.workspace_root,
                                                                            &rel_for_stage,
                                                                        );
                                                                        this.report_git("stage", res);
                                                                        this.refresh_git_state();
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            ),
                                                    )
                                                    // Status Letter (`M` #E2C08D, `U` #73C991, `D` #C74E39)
                                                    .child(
                                                        div()
                                                            .w(px(14.0))
                                                            .text_size(px(12.0))
                                                            .text_color(rgba(st_col.to_u32()))
                                                            .flex()
                                                            .justify_center()
                                                            .child(st_letter),
                                                    ),
                                            )
                                    }),
                                )
                            }))
                    }),
            )
    }

    /// Re-runs scrollback search for the active terminal and optionally jumps to the newest match.
    pub(crate) fn refresh_terminal_find(&mut self, reveal: bool) {
        let query = self.terminal_find_query.clone();
        let case_sensitive = self.terminal_find_case;
        if query.is_empty() {
            self.terminal_find_matches.clear();
            self.terminal_find_idx = 0;
            return;
        }
        let matches = self
            .terminal_service
            .active_session_mut()
            .map(|s| s.find_in_scrollback(&query, case_sensitive))
            .unwrap_or_default();
        self.terminal_find_matches = matches;
        if self.terminal_find_matches.is_empty() {
            self.terminal_find_idx = 0;
        } else {
            // Start from the newest match (closest to the bottom live screen), like VS Code's terminal find.
            self.terminal_find_idx = self.terminal_find_matches.len() - 1;
            if reveal && let Some(s) = self.terminal_service.active_session_mut() {
                s.reveal_find_match(&self.terminal_find_matches[self.terminal_find_idx]);
            }
        }
    }

    fn terminal_find_step(&mut self, delta: isize) {
        if self.terminal_find_matches.is_empty() {
            self.refresh_terminal_find(true);
            return;
        }
        let len = self.terminal_find_matches.len() as isize;
        self.terminal_find_idx = (self.terminal_find_idx as isize + delta).rem_euclid(len) as usize;
        if let Some(s) = self.terminal_service.active_session_mut() {
            s.reveal_find_match(&self.terminal_find_matches[self.terminal_find_idx]);
        }
    }

    /// Resolves and opens a Ctrl+Clicked link (URL or `file:line[:col]`) from the integrated terminal.
    fn open_terminal_link(&mut self, link: sabicode_terminal::TerminalLink) {
        match link.kind {
            sabicode_terminal::TerminalLinkKind::Url(url) => {
                webview_view::open_external(&url);
                self.status_message = format!("Opened {url}");
            }
            sabicode_terminal::TerminalLinkKind::File { path, line, col } => {
                let raw = std::path::PathBuf::from(&path);
                let session_cwd = self
                    .terminal_service
                    .active_session()
                    .map(|s| s.cwd.clone())
                    .unwrap_or_else(|| self.workspace_root.clone());
                let resolved = if raw.is_absolute() && raw.is_file() {
                    Some(raw)
                } else {
                    let trimmed = path.trim_start_matches("./").trim_start_matches(".\\");
                    let candidates = [
                        session_cwd.join(&path),
                        self.workspace_root.join(&path),
                        session_cwd.join(trimmed),
                        self.workspace_root.join(trimmed),
                    ];
                    candidates.into_iter().find(|p| p.is_file())
                };
                if let Some(target) = resolved {
                    self.open_file_at_location(&target, line.saturating_sub(1), col.saturating_sub(1));
                    self.input_focus = InputFocus::Editor;
                } else {
                    self.status_message = format!("Could not resolve terminal link: {path}");
                }
            }
        }
    }

    /// Renders the Interactive Integrated Terminal Panel (`reference/vscode/src/vs/workbench/contrib/terminal/browser/media/terminal.css`),
    /// supporting side-by-side split terminal panes within a terminal group (`terminalGroup.ts`).
    fn render_terminal_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let term_focused = self.input_focus == InputFocus::Terminal;
        let find_focused = self.input_focus == InputFocus::TerminalFind;
        let active_session_idx = self.terminal_service.active_idx;
        let group_panes = self.terminal_service.active_group_indices();
        let multi_pane = group_panes.len() > 1;
        let session_tree = self.terminal_service.session_group_tree();
        let (row_h, cell_w, term_font) = (
            self.metrics.terminal_row_height,
            self.metrics.terminal_cell_width,
            self.metrics.terminal_font_size,
        );
        let find_match_bg = rgba(0xEA5C0066);
        let find_active_bg = rgba(0x515C6ACC);
        let selection_bg = {
            let c = self
                .theme
                .colors
                .get("terminal.selectionBackground")
                .or_else(|| self.theme.colors.get("editor.selectionBackground"));
            // Drawn over the text: always see-through.
            c.map_or(rgba(0x264F7899), |c| rgba((c.to_u32() & 0xFFFF_FF00) | u32::from(c.a.min(0x99))))
        };

        let pane_elements: Vec<gpui::Div> = group_panes
            .iter()
            .enumerate()
            .filter_map(|(pane_pos, &pane_idx)| {
                let session = self.terminal_service.sessions.get(pane_idx)?;
                let is_active_pane = pane_idx == active_session_idx;
                let rows = session.render_lines();
                let (rows_count, cols_count) = session.size();
                let screen_origin = std::rc::Rc::new(std::cell::Cell::new((0.0f32, 0.0f32)));

                let mut selection_rects: Vec<(f32, f32, f32)> = Vec::new();
                if let Some(((r0, c0), (r1, c1))) = session.selection_range() {
                    for row in r0..=r1 {
                        let from = if row == r0 { c0 } else { 0 };
                        let to = if row == r1 { c1 } else { cols_count };
                        if to > from {
                            let x = TERMINAL_PADDING_LEFT_PX + f32::from(from) * cell_w;
                            let y = 4.0 + f32::from(row) * row_h;
                            selection_rects.push((x, y, f32::from(to - from) * cell_w));
                        }
                    }
                }

                let mut find_rects: Vec<(f32, f32, f32, bool)> = Vec::new();
                if is_active_pane && self.terminal_find_open {
                    for (idx, m) in self.terminal_find_matches.iter().enumerate() {
                        if let Some(vis_row) = session.visible_row_for_match(m) {
                            let x = TERMINAL_PADDING_LEFT_PX + m.col_start as f32 * cell_w;
                            let y = 4.0 + vis_row as f32 * row_h;
                            let w = (m.col_end.saturating_sub(m.col_start)).max(1) as f32 * cell_w;
                            find_rects.push((x, y, w, idx == self.terminal_find_idx));
                        }
                    }
                }

                Some(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .relative()
                        .when(pane_pos > 0, |d| d.border_l_1().border_color(border_col))
                        .when(multi_pane, |d| {
                            d.border_t_2().border_color(if is_active_pane && term_focused {
                                act_border
                            } else {
                                rgba(0x00000000)
                            })
                        })
                        .pl(px(TERMINAL_PADDING_LEFT_PX))
                        .pr(px(12.0))
                        .py(px(4.0))
                        .font_family(MONO_FONT)
                        .text_size(px(term_font))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .cursor_text()
                        .child({
                            let origin = std::rc::Rc::clone(&screen_origin);
                            gpui::canvas(
                                move |bounds: gpui::Bounds<gpui::Pixels>, _, _| {
                                    origin.set((f32::from(bounds.origin.x), f32::from(bounds.origin.y)))
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full()
                        })
                        .children(find_rects.into_iter().map(|(x, y, w, is_active)| {
                            div()
                                .absolute()
                                .left(px(x))
                                .top(px(y))
                                .w(px(w))
                                .h(px(row_h))
                                .bg(if is_active { find_active_bg } else { find_match_bg })
                        }))
                        .children(selection_rects.into_iter().map(|(x, y, w)| {
                            div()
                                .absolute()
                                .left(px(x))
                                .top(px(y))
                                .w(px(w))
                                .h(px(row_h))
                                .bg(selection_bg)
                        }))
                        .on_scroll_wheel(cx.listener(move |this, ev: &ScrollWheelEvent, _, cx| {
                            cx.stop_propagation();
                            let dy = ev.delta.pixel_delta(px(row_h)).y;
                            let lines = if dy > px(0.0) { 3 } else { -3 };
                            if let Some(s) = this.terminal_service.sessions.get_mut(pane_idx) {
                                s.scroll(lines);
                                cx.notify();
                            }
                        }))
                        .on_mouse_down(MouseButton::Left, {
                            let origin = std::rc::Rc::clone(&screen_origin);
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                                this.terminal_service.active_idx = pane_idx;
                                let (row, col, cell) = terminal_cell_at(
                                    origin.get(),
                                    ev.position,
                                    rows_count,
                                    cols_count,
                                    (cell_w, row_h),
                                );
                                if (ev.modifiers.control || ev.modifiers.platform)
                                    && let Some(link) = this
                                        .terminal_service
                                        .sessions
                                        .get(pane_idx)
                                        .and_then(|s| s.link_at(row, cell))
                                {
                                    cx.stop_propagation();
                                    this.terminal_selecting = false;
                                    this.open_terminal_link(link);
                                    cx.notify();
                                    return;
                                }
                                this.input_focus = InputFocus::Terminal;
                                let Some(s) = this.terminal_service.sessions.get_mut(pane_idx) else {
                                    return;
                                };
                                match ev.click_count {
                                    1 if ev.modifiers.shift && s.selection_anchor().is_some() => {
                                        let anchor = s.selection_anchor().unwrap_or((row, col));
                                        s.set_selection(anchor, (row, col));
                                    }
                                    1 => s.set_selection((row, col), (row, col)),
                                    2 => s.select_word(row, cell),
                                    _ => s.select_line(row),
                                }
                                this.terminal_selecting = ev.click_count == 1;
                                cx.notify();
                            })
                        })
                        .on_mouse_move({
                            let origin = std::rc::Rc::clone(&screen_origin);
                            cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                                if !this.terminal_selecting
                                    || ev.pressed_button != Some(MouseButton::Left)
                                    || this.terminal_service.active_idx != pane_idx
                                {
                                    if ev.pressed_button != Some(MouseButton::Left) {
                                        this.terminal_selecting = false;
                                    }
                                    return;
                                }
                                let (row, col, _) = terminal_cell_at(
                                    origin.get(),
                                    ev.position,
                                    rows_count,
                                    cols_count,
                                    (cell_w, row_h),
                                );
                                if let Some(s) = this.terminal_service.sessions.get_mut(pane_idx)
                                    && let Some(anchor) = s.selection_anchor()
                                {
                                    s.set_selection(anchor, (row, col));
                                    cx.notify();
                                }
                            })
                        })
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _, _, _| this.terminal_selecting = false),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, _, _, cx| {
                                if !cfg!(windows) {
                                    return;
                                }
                                this.terminal_service.active_idx = pane_idx;
                                this.show_terminal();
                                let Some(s) = this.terminal_service.sessions.get_mut(pane_idx) else {
                                    return;
                                };
                                match s.selection_text() {
                                    Some(text) => {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                        s.clear_selection();
                                    }
                                    None => {
                                        if let Some(text) =
                                            cx.read_from_clipboard().and_then(|c| c.text())
                                        {
                                            s.paste(&text);
                                        }
                                    }
                                }
                                cx.notify();
                            }),
                        )
                        .children(rows.into_iter().map(move |tline| {
                            let segments = terminal_row_segments(&tline, term_focused && is_active_pane);
                            div()
                                .h(px(row_h))
                                .flex()
                                .flex_row()
                                .items_center()
                                .whitespace_nowrap()
                                .children(segments.into_iter().map(|seg| {
                                    div()
                                        .text_color(rgba(seg.fg.to_u32()))
                                        .when_some(seg.bg, |d, bg| d.bg(rgba(bg.to_u32())))
                                        .when(seg.bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                                        .when(seg.italic, |d| d.italic())
                                        .when(seg.underline, |d| d.underline())
                                        .when(seg.cursor_outline, |d| {
                                            d.border_1().border_color(tc(0xAEAFAD))
                                        })
                                        .child(SharedString::from(seg.text))
                                }))
                        })),
                )
            })
            .collect();

        div()
            .flex_1()
            .w_full()
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseUpEvent, _, cx| {
                    if !(ev.modifiers.control || ev.modifiers.platform) && this.input_focus != InputFocus::TerminalFind {
                        this.show_terminal();
                        cx.notify();
                    }
                }),
            )
            // Side-by-side terminal pane container + floating Terminal Find overlay.
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .relative()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .children(pane_elements)
                    // Floating top-right Terminal Find widget (`Ctrl+F` in terminal)
                    .children(self.terminal_find_open.then(|| {
                        let widget_bg = self.c("editorWidget.background", 0x202020);
                        let widget_border = self.c("editorWidget.border", 0x454545);
                        let input_bg = self.c("input.background", 0x313131);
                        let input_border = if find_focused {
                            self.c("focusBorder", 0x0078D4)
                        } else {
                            self.c("input.border", 0x3C3C3C)
                        };
                        let fg = self.c("editor.foreground", 0xCCCCCC);
                        let muted = self.c("descriptionForeground", 0x9D9D9D);
                        let total = self.terminal_find_matches.len();
                        let count_label = if self.terminal_find_query.is_empty() {
                            String::new()
                        } else if total == 0 {
                            "No results".to_string()
                        } else {
                            format!("{} of {total}", self.terminal_find_idx + 1)
                        };
                        let case_active = self.terminal_find_case;
                        div()
                            .absolute()
                            .top(px(4.0))
                            .right(px(12.0))
                            .h(px(30.0))
                            .px(px(6.0))
                            .bg(widget_bg)
                            .border_1()
                            .border_color(widget_border)
                            .rounded(px(2.0))
                            .font_family(UI_FONT)
                            .text_size(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                            .on_mouse_up(MouseButton::Left, cx.listener(|_, _, _, cx| cx.stop_propagation()))
                            .child(
                                div()
                                    .w(px(180.0))
                                    .h(px(22.0))
                                    .px(px(6.0))
                                    .bg(input_bg)
                                    .border_1()
                                    .border_color(input_border)
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .cursor_text()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.input_focus = InputFocus::TerminalFind;
                                            cx.notify();
                                        }),
                                    )
                                    .child(self.render_text_input(
                                        InputFocus::TerminalFind,
                                        &self.terminal_find_query,
                                        "Find",
                                        find_focused,
                                    )),
                            )
                            // Match Case (`Aa`) toggle
                            .child(
                                div()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(2.0))
                                    .border_1()
                                    .border_color(if case_active { act_border } else { tca(0x00000000) })
                                    .bg(if case_active { tca(0x0078D433) } else { tca(0x00000000) })
                                    .text_color(if case_active { tc(0xFFFFFF) } else { fg })
                                    .text_size(px(11.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child("Aa")
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.terminal_find_case = !this.terminal_find_case;
                                            this.refresh_terminal_find(true);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            // Match count
                            .children((!count_label.is_empty()).then(|| {
                                div()
                                    .min_w(px(54.0))
                                    .px(px(4.0))
                                    .text_size(px(11.0))
                                    .text_color(if total == 0 { tc(0xF14C4C) } else { muted })
                                    .child(SharedString::from(count_label))
                            }))
                            // Previous Match
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(fg)
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::ARROW_UP, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.terminal_find_step(-1);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            // Next Match
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(fg)
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::ARROW_DOWN, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.terminal_find_step(1);
                                            cx.notify();
                                        }),
                                    ),
                            )
                            // Close Find
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(2.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(fg)
                                    .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                    .child(codicon(codicons::CLOSE, 14.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.terminal_find_open = false;
                                            this.terminal_find_matches.clear();
                                            this.terminal_find_idx = 0;
                                            this.input_focus = InputFocus::Terminal;
                                            cx.notify();
                                        }),
                                    ),
                            )
                    })),
            )
            // Right-hand terminal tabs list (`terminalTabsList.ts`, shown with more than one terminal): groups
            // split panes with tree connectors (`┌`/`├`/`└`), shows process name and kill action.
            .children((session_tree.len() > 1).then(|| {
                let rows_data: Vec<(usize, usize, usize, String, bool)> = session_tree
                    .into_iter()
                    .filter_map(|(s_idx, pos, glen)| {
                        let s = self.terminal_service.sessions.get(s_idx)?;
                        Some((s_idx, pos, glen, s.title.clone(), s.is_running()))
                    })
                    .collect();
                div()
                    .w(px(TERMINAL_TABS_WIDTH_PX))
                    .h_full()
                    .border_l_1()
                    .border_color(border_col)
                    .flex()
                    .flex_col()
                    .py(px(2.0))
                    .children(rows_data.into_iter().map(|(s_idx, pos, glen, title, running)| {
                        let is_sel = s_idx == active_session_idx;
                        let row_group = SharedString::from(format!("terminal-tab-{s_idx}"));
                        let fg = if is_sel { tc(0xFFFFFF) } else { tc(0xCCCCCC) };
                        let connector = if glen > 1 {
                            if pos == 0 {
                                Some("┌")
                            } else if pos + 1 == glen {
                                Some("└")
                            } else {
                                Some("├")
                            }
                        } else {
                            None
                        };
                        div()
                            .id(("terminal-tab", s_idx))
                            .group(row_group.clone())
                            .h(px(22.0))
                            .w_full()
                            .pl(px(if glen > 1 { 6.0 } else { 8.0 }))
                            .pr(px(4.0))
                            .border_l_2()
                            .border_color(if is_sel { act_border } else { rgba(0x00000000) })
                            .bg(if is_sel { tc(0x37373D) } else { rgba(0x00000000) })
                            .hover(|s| s.bg(tc(0x2A2D2E)))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .text_color(fg)
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.terminal_service.active_idx = s_idx;
                                    this.input_focus = InputFocus::Terminal;
                                    cx.notify();
                                }),
                            )
                            .children(connector.map(|c| {
                                div()
                                    .font_family(MONO_FONT)
                                    .text_size(px(11.0))
                                    .text_color(tc(0x868686))
                                    .child(c)
                            }))
                            .child(codicon(codicons::TERMINAL, 14.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(SharedString::from(if running { title } else { format!("{title} (exited)") })),
                            )
                            .child(
                                div()
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .flex_shrink_0()
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    // Text colors are fixed before the hover is known; visibility is decided at paint time.
                                    .when(!is_sel, |d| d.invisible().group_hover(row_group, |s| s.visible()))
                                    .hover(|s| s.bg(tca(0xFFFFFF18)))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            // Not also a click on the row.
                                            cx.stop_propagation();
                                            this.terminal_service.kill_terminal(s_idx);
                                            cx.notify();
                                        }),
                                    )
                                    .child(codicon(codicons::TRASH, 14.0)),
                            )
                    }))
            }))
    }

    /// Renders the Problems Panel (`reference/vscode/src/vs/workbench/contrib/markers/browser/media/markers.css`).
    fn render_problems_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let diagnostics = self.lsp_engine.diagnostics.clone();
        if diagnostics.is_empty() {
            return div()
                .flex_1()
                .w_full()
                .px(px(20.0))
                .py(px(10.0))
                .text_size(px(13.0))
                .text_color(tc(0x9D9D9D))
                .child("No problems have been detected in the workspace.");
        }

        div().flex_1().min_h(px(0.0)).w_full().flex().flex_col().child(
        div()
            .id("problems-list")
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .py(px(4.0))
            .children(diagnostics.into_iter().map(|diag| {
                let sev_col = diag.severity.color();
                let sev_icon = diag.severity.codicon();
                let target_path = diag.file_path.clone();
                let target_line = diag.line;
                let target_col = diag.column;
                // VS Code's default single-line mode: a multi-line message (rustc's "...\nnot found in this
                // scope") is joined on one row instead of overflowing into the next one.
                let message = diag.message.split_whitespace().collect::<Vec<_>>().join(" ");

                div()
                    .h(px(22.0))
                    .flex_shrink_0()
                    .w_full()
                    .px(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(13.0))
                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.open_file_at_location(&target_path, target_line, target_col);
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(rgba(sev_col.to_u32()))
                                    .child(codicon(sev_icon, 14.0)),
                            )
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_color(tc(0xCCCCCC))
                                    .child(SharedString::from(message)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(tc(0x868686))
                                    .child(format!("{} [Ln {}, Col {}]", diag.source, diag.line + 1, diag.column + 1)),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .text_color(tc(0x9D9D9D))
                            .child(SharedString::from(diag.relative_path)),
                    )
            })),
        )
    }
}

impl Render for SabiWorkbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _span = perf::span(true);
        let _first = perf::first_render();
        perf::note_render();
        self.webview_begin_frame(window);
        if !self.pending_icon_fonts.is_empty() {
            let fonts: Vec<std::borrow::Cow<'static, [u8]>> = self
                .pending_icon_fonts
                .drain(..)
                .map(std::borrow::Cow::Owned)
                .collect();
            let _ = cx.text_system().add_fonts(fonts);
        }
        if !self.pending_media_webviews.is_empty() {
            let queued = std::mem::take(&mut self.pending_media_webviews);
            for id in queued {
                self.ensure_media_tab_webview(id, cx);
            }
        }
        self.sync_markdown_previews_from_active();
        self.sync_timeline_if_visible(cx);
        self.menubar.fullscreen = window.is_fullscreen();
        self.scale_factor = window.scale_factor();
        self.viewport_width = f32::from(window.viewport_size().width);
        self.viewport_height = f32::from(window.viewport_size().height);
        self.nav_tick();
        if perf::first_frame().is_none() {
            perf::mark_frame();
            self.output_append("SabiCode", &format!("[perf] {}\n", perf::report()));
            if perf::bench_mode() {
                // Let the first paint land and startup work settle, then report and quit.
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                    println!("{}", perf::report());
                    let _ = cx.update(|cx| cx.quit());
                })
                .detach();
            }
        }
        self.update_text_metrics(window);
        self.settings_prepare();
        let tab_size = self.config.get_u64("editor.tabSize").unwrap_or(4).max(1) as usize;
        let insert_spaces = self.config.get_bool("editor.insertSpaces").unwrap_or(true);
        let render_ws = sabicode_editor::RenderWhitespace::from_setting(
            &self.config.get_str("editor.renderWhitespace").unwrap_or_else(|| "selection".into()),
        );
        let bracket_colorization = self
            .config
            .get_bool("editor.bracketPairColorization.enabled")
            .unwrap_or(true);
        let title_h = self.metrics.ui(vscode_layout::TITLE_BAR_HEIGHT_PX);
        let tab_h = self.metrics.ui(vscode_layout::EDITOR_TAB_HEIGHT_PX);
        let act_w = self.metrics.ui(vscode_layout::ACTIVITY_BAR_WIDTH_PX);
        let status_h = if self.status_bar_visible() { self.metrics.ui(vscode_layout::STATUS_BAR_HEIGHT_PX) } else { 0.0 };
        let effective_panel_h = if !self.panel_visible {
            0.0
        } else if self.panel_maximized {
            (self.viewport_height - title_h - status_h - 2.0).max(100.0)
        } else {
            self.panel_height.clamp(100.0, (self.viewport_height - 140.0).max(160.0))
        };
        // Rows that fit the editor area (title bar, tabs, breadcrumbs, status bar and the panel around it).
        let chrome = title_h
            + tab_h
            + vscode_layout::BREADCRUMBS_HEIGHT_PX
            + status_h
            + effective_panel_h;
        let rows = ((self.viewport_height - chrome) / self.metrics.line_height).floor().max(1.0) as usize;
        for t in self.all_tabs_mut() {
            t.tab_size = t.tab_size_override.unwrap_or(tab_size);
            t.insert_spaces = t.insert_spaces_override.unwrap_or(insert_spaces);
            t.render_whitespace = render_ws;
            t.bracket_pair_colorization = bracket_colorization;
            t.visible_line_count = rows;
            t.clamp_cursors();
        }
        self.update_word_wrap();
        if self.panel_visible && self.active_panel_tab == PanelTab::Terminal {
            self.terminal_service.ensure_terminal(&self.workspace_root);
            let mut width = self.viewport_width - (if self.zen_hides_activity_bar() { 0.0 } else { act_w }) - TERMINAL_PADDING_LEFT_PX - 12.0;
            if self.sidebar_visible {
                width -= self.sidebar_width + 4.0;
            }
            if self.secondary_sidebar_visible {
                width -= self.secondary_sidebar_width + 4.0;
            }
            if self.terminal_service.sessions.len() > 1 {
                width -= TERMINAL_TABS_WIDTH_PX;
            }
            // Panel minus its 35px title row and vertical padding.
            let height = (effective_panel_h - 35.0 - 8.0).max(20.0);
            let cols = (width / self.metrics.terminal_cell_width).floor().max(20.0) as u16;
            let rows = (height / self.metrics.terminal_row_height).floor().max(2.0) as u16;
            if (rows, cols) != (self.terminal_service.rows, self.terminal_service.cols) {
                self.terminal_service.resize_all(rows, cols);
            }
        }
        let title_bg = self.c("titleBar.activeBackground", 0x181818);
        let title_fg = self.c("titleBar.activeForeground", 0xCCCCCC);
        let border_col = self.c("sideBar.border", 0x2B2B2B);
        let act_bg = self.c("activityBar.background", 0x181818);
        let act_fg = self.c("activityBar.foreground", 0xD7D7D7);
        let act_inactive_fg = self.c("activityBar.inactiveForeground", 0x868686);
        let act_border = self.c("activityBar.activeBorder", 0x0078D4);
        let side_bg = self.c("sideBar.background", 0x181818);
        let side_fg = self.c("sideBar.foreground", 0xCCCCCC);
        let ed_bg = self.c("editor.background", 0x1F1F1F);
        let ed_fg = self.c("editor.foreground", 0xCCCCCC);
        let panel_bg = self.c("panel.background", 0x181818);
        let status_bg = if self.dbg.session.is_some() {
            self.c("statusBar.debuggingBackground", 0xCC6633)
        } else {
            self.c("statusBar.background", 0x181818)
        };
        let status_fg = self.c("statusBar.foreground", 0xCCCCCC);
        let remote_bg = self.c("statusBarItem.remoteBackground", 0x0078D4);
        let remote_fg = self.c("statusBarItem.remoteForeground", 0xFFFFFF);

        let ws_name = self.workspace_display_name();

        let active_special_status = self.active_tab().and_then(|tab| match &tab.special {
            Some(SpecialTab::Image(st)) => {
                let dims = match (st.meta.width, st.meta.height) {
                    (Some(w), Some(h)) => format!("{w} × {h}"),
                    _ => String::new(),
                };
                let size = sabicode_fs::format_byte_size(st.meta.byte_len);
                let fmt = if st.meta.is_animated {
                    format!("{} (Animated)", st.meta.format)
                } else {
                    st.meta.format.clone()
                };
                let zoom = if st.zoom <= 0.0 {
                    "Fit".to_string()
                } else {
                    format!("{}%", (st.zoom * 100.0).round() as i32)
                };
                Some((tab.id, dims, size, fmt, Some(zoom)))
            }
            Some(SpecialTab::Media(m)) => {
                let dims = match (m.media_width.or(m.meta.width), m.media_height.or(m.meta.height)) {
                    (Some(w), Some(h)) => format!("{w} × {h}"),
                    _ => String::new(),
                };
                let size = sabicode_fs::format_byte_size(m.meta.byte_len);
                let dur_secs = m
                    .duration_secs
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map(|d| d.round() as u64)
                    .or(m.meta.duration_secs);
                let label = if let Some(secs) = dur_secs {
                    format!("{} · {}:{:02}", m.meta.container, secs / 60, secs % 60)
                } else {
                    m.meta.container.clone()
                };
                Some((tab.id, dims, size, label, None))
            }
            Some(SpecialTab::Binary { byte_len }) => Some((
                tab.id,
                String::new(),
                sabicode_fs::format_byte_size(*byte_len),
                "Binary".to_string(),
                None,
            )),
            _ => None,
        });

        let (ln, col, lang_name, encoding_label, eol_label, cursor_count, active_insert_spaces, active_tab_size) =
            if let Some(tab) = self.active_tab() {
                let (l, c) = tab.primary_position_1based();
                (
                    l,
                    c,
                    tab.language.name.clone(),
                    tab.encoding.label(),
                    match tab.buffer.line_ending() {
                        sabicode_buffer::LineEnding::Lf => "LF",
                        sabicode_buffer::LineEnding::CrLf => "CRLF",
                    },
                    tab.cursors.len(),
                    tab.insert_spaces,
                    tab.tab_size,
                )
            } else {
                (1, 1, "Plain Text".into(), "UTF-8", "LF", 1, insert_spaces, tab_size)
            };

        let mut activities = vec![
            ActivityView::Explorer,
            ActivityView::Search,
            ActivityView::SourceControl,
            ActivityView::RunAndDebug,
            ActivityView::Extensions,
        ];
        activities.extend((0..self.xf.containers.len()).map(|i| ActivityView::Contributed(i as u16)));
        if self.lang.hier.kind.is_some() {
            activities.push(ActivityView::References);
        }

        let panel_tabs = [
            PanelTab::Problems,
            PanelTab::Output,
            PanelTab::DebugConsole,
            PanelTab::Terminal,
            PanelTab::Ports,
        ];

        let sidebar_toggle_icon = if self.sidebar_visible {
            codicons::LAYOUT_SIDEBAR_LEFT
        } else {
            codicons::LAYOUT_SIDEBAR_LEFT_OFF
        };
        let panel_toggle_icon = if self.panel_visible {
            codicons::LAYOUT_PANEL
        } else {
            codicons::LAYOUT_PANEL_OFF
        };

        let editor_grid_el = self.render_editor_grid(cx);
        let quick_input_modal = self
            .quick_input_open
            .then(|| self.render_quick_input_modal(cx));

        let active_blame_label = self.ensure_active_blame_and_label(cx);
        let sash_hover = self.c("sash.hoverBorder", 0x0078D4);
        let problems_count = self.lsp_engine.diagnostics.len();

        div()
            .track_focus(&self.focus_handle(cx))
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.webview_blur();
                this.explorer_mouse_down_anywhere(window, cx);
            }))
            // Global drag tracking for layout sashes, minimap slider, and editor scrollbars.
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                if ev.pressed_button != Some(MouseButton::Left) {
                    let cleared = this.sash_drag.take().is_some()
                        | this.grid_sash_drag.take().is_some()
                        | this.minimap_drag.take().is_some()
                        | this.vscroll_drag.take().is_some()
                        | this.hscroll_drag.take().is_some()
                        | this.editor_drag.take().is_some()
                        | this.tab_drag.take().is_some()
                        | this.image_pan_drag.take().is_some()
                        | this.explorer.drag_source.take().is_some()
                        | this.explorer.drag_over.take().is_some();
                    this.explorer.drag_moved = false;
                    if cleared {
                        cx.notify();
                    }
                    return;
                }
                if let Some(gdrag) = this.grid_sash_drag.clone() {
                    let cur = match gdrag.orientation {
                        editor_grid::SplitOrientation::Horizontal => f32::from(ev.position.x),
                        editor_grid::SplitOrientation::Vertical => f32::from(ev.position.y),
                    };
                    let delta_frac = (cur - gdrag.start_pos) / gdrag.branch_extent.max(200.0);
                    this.editor_grid.resize_branch_pair(
                        &gdrag.path,
                        gdrag.split_after,
                        gdrag.start_a,
                        gdrag.start_b,
                        delta_frac,
                    );
                    if let Some((_, wa, _)) = this.editor_grid.branch_pair_weights(&[], 0) {
                        this.split_ratio = wa;
                    }
                    cx.notify();
                    return;
                }
                if let Some(drag) = this.sash_drag {
                    match drag.kind {
                        SashKind::Sidebar => {
                            let max_w = (this.viewport_width - 260.0).max(200.0);
                            this.sidebar_width = (drag.start_val + (f32::from(ev.position.x) - drag.start_pos)).clamp(170.0, max_w);
                        }
                        SashKind::SecondarySidebar => {
                            let max_w = (this.viewport_width - 260.0).max(200.0);
                            this.secondary_sidebar_width = (drag.start_val - (f32::from(ev.position.x) - drag.start_pos)).clamp(170.0, max_w);
                        }
                        SashKind::Panel => {
                            let max_h = (this.viewport_height - 140.0).max(160.0);
                            this.panel_height = (drag.start_val - (f32::from(ev.position.y) - drag.start_pos)).clamp(100.0, max_h);
                        }
                        SashKind::Split => {
                            let w = this.editor_row_width.get().max(200.0);
                            this.split_ratio = (drag.start_val + (f32::from(ev.position.x) - drag.start_pos) / w).clamp(0.15, 0.85);
                        }
                    }
                    cx.notify();
                    return;
                }
                if let Some(drag) = this.minimap_drag {
                    if drag.rows_per_line > 0.0 {
                        let y = f32::from(ev.position.y) - drag.origin_y;
                        let lines = (y - drag.start_y) / drag.row_px / drag.rows_per_line;
                        let target = (drag.start_scroll as f32 + lines).round().max(0.0) as usize;
                        this.focused_group = drag.group;
                        if let Some(tab) = this.active_tab_mut()
                            && tab.scroll_top_line != target
                        {
                            tab.scroll_to_line(target);
                            cx.notify();
                        }
                    }
                    return;
                }
                if let Some(drag) = this.vscroll_drag
                    && drag.lines_per_px > 0.0
                {
                    let dy = f32::from(ev.position.y) - drag.start_y;
                    let target = (drag.start_scroll as f32 + dy * drag.lines_per_px).round().max(0.0) as usize;
                    this.focused_group = drag.group;
                    if let Some(tab) = this.active_tab_mut()
                        && tab.scroll_top_line != target
                    {
                        tab.scroll_to_line(target);
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let cleared = this.sash_drag.take().is_some()
                        | this.grid_sash_drag.take().is_some()
                        | this.minimap_drag.take().is_some()
                        | this.vscroll_drag.take().is_some()
                        | this.hscroll_drag.take().is_some()
                        | this.editor_drag.take().is_some()
                        | this.tab_drag.take().is_some()
                        | this.image_pan_drag.take().is_some()
                        | this.explorer.drag_source.take().is_some()
                        | this.explorer.drag_over.take().is_some();
                    this.explorer.drag_moved = false;
                    if cleared {
                        cx.notify();
                    }
                }),
            )
            // All keyboard input routes here first; commands, chords, menu keys, and non-printable
            // edit/navigation keys stop propagation, while unbound printable/AltGr/dead/IME keys
            // propagate to the OS input method (`EntityInputHandler` in `ime.rs`).
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                if this.handle_keystroke(&ev.keystroke, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .font_family(UI_FONT)
            .text_size(px(13.0))
            .bg(ed_bg)
            .text_color(ed_fg)
            .border_1()
            .border_color(border_col)
            // Register native OS IME / dead-key / AltGr `EntityInputHandler` during paint.
            .child({
                let focus_handle = self.focus_handle(cx);
                let entity = cx.entity().clone();
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus_handle,
                            gpui::ElementInputHandler::new(bounds, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full()
            })
            // ====================================================================
            // 1. VS CODE 35px CUSTOM TITLEBAR (titlebarpart.css + menubarControl.css)
            // ====================================================================
            .child(
                div()
                    .h(px(title_h))
                    .w_full()
                    .bg(title_bg)
                    .text_color(title_fg)
                    .text_size(px(self.metrics.ui(12.0)))
                    .border_b_1()
                    .border_color(border_col)
                    .flex()
                    .flex_row()
                    .items_center()
                    .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                        if this.menubar.is_open() {
                            this.menubar_close();
                            cx.notify();
                        }
                    }))
                    // Left: 35x35 VS Code App Icon + Menubar
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .h_full()
                            .child(
                                div()
                                    .w(px(35.0))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(gpui::img(self.brand_asset("sabicode-mark")).w(px(18.0)).h(px(14.0))),
                            )
                            .children(self.render_menubar(title_fg, cx)),
                    )
                    .child(self.render_title_drag_area(cx))
                    // Center: Navigation Arrows + 38vw Command Center Search Pill (clicking opens Quick Input!).
                    // It gives way in a narrow window, so the menus, the caption buttons and the drag areas stay.
                    .child(
                        div()
                            .flex_shrink()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .children(
                                [
                                    (codicons::ARROW_LEFT, "workbench.action.navigateBack", self.nav.can_go_back()),
                                    (codicons::ARROW_RIGHT, "workbench.action.navigateForward", self.nav.can_go_forward()),
                                ]
                                .into_iter()
                                .map(|(icon, command, enabled)| {
                                    div()
                                        .w(px(22.0))
                                        .h(px(22.0))
                                        .rounded(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(if enabled { title_fg } else { tc(0x6E6E6E) })
                                        .when(enabled, |d| {
                                            d.hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer()).on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.execute_command(command, None, cx);
                                                    cx.notify();
                                                }),
                                            )
                                        })
                                        .child(codicon(icon, 16.0))
                                }),
                            )
                            .child(
                                div()
                                    .w(px(420.0))
                                    .flex_shrink()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .h(px(22.0))
                                    .bg(tc(0x242424))
                                    .border_1()
                                    .border_color(tc(0x3C3C3C))
                                    .rounded(px(4.0))
                                    .hover(|s| {
                                        s.bg(tc(0x2A2A2A))
                                            .border_color(tc(0x4B4B4B))
                                            .cursor_pointer()
                                    })
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(title_fg)
                                    .child(
                                        div()
                                            .text_color(tc(0x9D9D9D))
                                            .child(codicon(codicons::SEARCH, 14.0)),
                                    )
                                    .child(SharedString::from(ws_name.clone()))
                                    // After `flex`, which sets the display mode too.
                                    .when(window.viewport_size().width < px(900.0), |d| d.hidden())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.open_quick_input(false);
                                            cx.notify();
                                        }),
                                    ),
                            ),
                    )
                    .child(self.render_title_drag_area(cx))
                    // Right: Layout Toggle Toolbar + 138px Windows Caption Controls (3 x 46px)
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .h_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(2.0))
                                    .pr(px(8.0))
                                    .child(
                                        div()
                                            .w(px(26.0))
                                            .h(px(22.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                            .child(codicon(sidebar_toggle_icon, 16.0))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.sidebar_visible = !this.sidebar_visible;
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(26.0))
                                            .h(px(22.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                            .child(codicon(panel_toggle_icon, 16.0))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.panel_visible = !this.panel_visible;
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(26.0))
                                            .h(px(22.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                            .child(codicon(
                                                if self.secondary_sidebar_visible {
                                                    codicons::LAYOUT_SIDEBAR_RIGHT
                                                } else {
                                                    codicons::LAYOUT_SIDEBAR_RIGHT_OFF
                                                },
                                                16.0,
                                            ))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.toggle_secondary_sidebar();
                                                    cx.notify();
                                                }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(26.0))
                                            .h(px(22.0))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF14)).cursor_pointer())
                                            .child(codicon(codicons::LAYOUT, 16.0)),
                                    ),
                            )
                            // Windows 46px x 35px Minimize / Maximize / Close controls
                            .child(
                                div()
                                    .w(px(vscode_layout::WINDOW_CONTROL_WIDTH_PX))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF1A)))
                                    .child(codicon(codicons::CHROME_MINIMIZE, 16.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|_, _, window, _| {
                                            window.minimize_window();
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(vscode_layout::WINDOW_CONTROL_WIDTH_PX))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(tca(0xFFFFFF1A)))
                                    .child(codicon(
                                        if window.is_maximized() { codicons::CHROME_RESTORE } else { codicons::CHROME_MAXIMIZE },
                                        16.0,
                                    ))
                                    // Windows maximizes or restores by itself (and shows the snap layouts).
                                    .occlude()
                                    .window_control_area(gpui::WindowControlArea::Max)
                                    .on_any_mouse_down(cx.listener(|this, _, _, cx| {
                                        this.menubar_close();
                                        cx.notify();
                                    }))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|_, _, window, _| {
                                            if !cfg!(windows) {
                                                window.zoom_window();
                                            }
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(vscode_layout::WINDOW_CONTROL_WIDTH_PX))
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(rgb(0xE81123)).text_color(rgb(0xFFFFFF)))
                                    .child(codicon(codicons::CHROME_CLOSE, 16.0))
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| this.files_close_window(cx)),
                                    ),
                            ),
                    ),
            )
            // ====================================================================
            // 2. MAIN WORKBENCH BODY (Activity Bar + Sidebar + Editor Groups & Panel)
            // ====================================================================
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    // ------------------------------------------------------------
                    // 2a. 48px Activity Bar (activitybarpart.css + activityaction.css; hidden in Zen Mode)
                    // ------------------------------------------------------------
                    .children((!self.zen_hides_activity_bar()).then(|| {
                        div()
                            .w(px(act_w))
                            .h_full()
                            .bg(act_bg)
                            .border_r_1()
                            .border_color(border_col)
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child({
                                let scm_badge_count = self.git_state.total_changes_count();
                                let icon_px = self.metrics.ui(24.0);
                                div().flex().flex_col().children(activities.into_iter().map(
                                    |act| {
                                        let is_active =
                                            self.active_activity == act && self.sidebar_visible;
                                        let show_badge = act == ActivityView::SourceControl
                                            && scm_badge_count > 0;
                                        div()
                                            .relative()
                                            .w(px(act_w))
                                            .h(px(act_w))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .border_l_2()
                                            .border_color(if is_active {
                                                act_border
                                            } else {
                                                act_bg
                                            })
                                            .text_color(if is_active {
                                                act_fg
                                            } else {
                                                act_inactive_fg
                                            })
                                            .hover(|s| s.text_color(act_fg).cursor_pointer())
                                            .child(self.activity_icon(act, icon_px))
                                            .children(show_badge.then(|| {
                                                div()
                                                    .absolute()
                                                    .bottom(px(6.0))
                                                    .right(px(6.0))
                                                    .px(px(4.0))
                                                    .h(px(15.0))
                                                    .rounded(px(2.0))
                                                    .bg(tk("button.background", 0x0078D4))
                                                    .text_color(tk("button.foreground", 0xFFFFFF))
                                                    .text_size(px(9.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(format!("{scm_badge_count}"))
                                            }))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    if this.active_activity == act {
                                                        this.sidebar_visible =
                                                            !this.sidebar_visible;
                                                    } else {
                                                        this.active_activity = act;
                                                        this.sidebar_visible = true;
                                                        if act == ActivityView::Search {
                                                            this.input_focus =
                                                                InputFocus::SearchQuery;
                                                        } else if act == ActivityView::SourceControl
                                                        {
                                                            this.refresh_git_state();
                                                            this.input_focus =
                                                                InputFocus::ScmCommitMessage;
                                                        }
                                                    }
                                                    cx.notify();
                                                }),
                                            )
                                    },
                                ))
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    // No Accounts entry: SabiCode has no sign-in or Settings Sync to offer
                                    // (VS Code lets users hide it too).
                                    .child(
                                        div()
                                            .relative()
                                            .w(px(vscode_layout::ACTIVITY_BAR_WIDTH_PX))
                                            .h(px(48.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(act_inactive_fg)
                                            .hover(|s| s.text_color(act_fg).cursor_pointer())
                                            .child(codicon(codicons::SETTINGS_GEAR, 24.0))
                                            .children(self.update_available().then(|| {
                                                div()
                                                    .absolute()
                                                    .top(px(24.0))
                                                    .left(px(26.0))
                                                    .min_w(px(16.0))
                                                    .h(px(16.0))
                                                    .px(px(4.0))
                                                    .rounded(px(8.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .bg(tk("activityBarBadge.background", 0x0078D4))
                                                    .text_color(tk("activityBarBadge.foreground", 0xFFFFFF))
                                                    .text_size(px(9.0))
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .child("1")
                                            }))
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, ev: &gpui::MouseUpEvent, _, cx| {
                                                    let at = gpui::point(px(vscode_layout::ACTIVITY_BAR_WIDTH_PX), ev.position.y);
                                                    this.open_context_menu(menubar::ContextMenuKind::Manage, at);
                                                    cx.notify();
                                                }),
                                            ),
                                    ),
                            )
                    }))
                    // ------------------------------------------------------------
                    // 2b. 260px Primary Sidebar (Explorer / Search / Source Control / Extensions)
                    // ------------------------------------------------------------
                    .children(self.sidebar_visible.then(|| {
                        let active_view = self.active_activity;
                        let search_viewlet = (active_view == ActivityView::Search)
                            .then(|| self.render_search_viewlet(cx));
                        let view_title = self.activity_title(active_view);
                        let scm_viewlet = (active_view == ActivityView::SourceControl)
                            .then(|| self.render_scm_viewlet(cx).children(self.render_ext_scm(cx)));
                        let contributed_view = match active_view {
                            ActivityView::Contributed(i) => self.xf.containers.get(i as usize).map(|c| c.views.clone()),
                            _ => None,
                        }
                        .map(|v| self.render_view_sections(v, cx));
                        let explorer_ext_views = (active_view == ActivityView::Explorer && !self.xf.explorer_views.is_empty()).then(|| {
                            let v = self.xf.explorer_views.clone();
                            self.render_view_sections(v, cx)
                        });
                        let debug_viewlet = match active_view {
                            ActivityView::RunAndDebug => Some(self.render_debug_viewlet(cx)),
                            ActivityView::References => Some(self.render_hierarchy_viewlet(cx).into_any_element()),
                            _ => None,
                        };
                        let ext_viewlet = (active_view == ActivityView::Extensions)
                            .then(|| self.render_extensions_viewlet(cx));

                        div()
                            .w(px(self.sidebar_width))
                            .flex_shrink_0()
                            .h_full()
                            .bg(side_bg)
                            .text_color(side_fg)
                            .border_r_1()
                            .border_color(border_col)
                            .flex()
                            .flex_col()
                            // 35px Viewlet Title Header
                            .child(
                                div()
                                    .h(px(35.0))
                                    .pl(px(20.0))
                                    .pr(px(12.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(11.0))
                                    .text_color(tc(0xCCCCCC))
                                    .child(SharedString::from(view_title))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .children(
                                                (active_view == ActivityView::Search
                                                    || active_view == ActivityView::SourceControl)
                                                    .then(|| {
                                                        div()
                                                            .w(px(22.0))
                                                            .h(px(22.0))
                                                            .rounded(px(4.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF14))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::REFRESH, 16.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        if active_view
                                                                            == ActivityView::Search
                                                                        {
                                                                            this.run_workspace_search(cx);
                                                                        } else {
                                                                            this.refresh_git_state();
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .w(px(22.0))
                                                    .h(px(22.0))
                                                    .rounded(px(4.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .hover(|s| {
                                                        s.bg(tca(0xFFFFFF14)).cursor_pointer()
                                                    })
                                                    .child(codicon(codicons::ELLIPSIS, 16.0)),
                                            ),
                                    ),
                            )
                            .child(if let Some(sv) = search_viewlet {
                                sv
                            } else if let Some(scmv) = scm_viewlet {
                                scmv
                            } else if let Some(dv) = debug_viewlet {
                                div().flex_1().min_h(px(0.0)).flex().flex_col().child(dv)
                            } else if let Some(cv) = contributed_view {
                                div().flex_1().min_h(px(0.0)).flex().flex_col().child(cv)
                            } else if let Some(ev) = ext_viewlet {
                                div().flex_1().min_h(px(0.0)).flex().flex_col().child(ev)
                            } else {
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    // 22px Workspace Section Header with Explorer Action Icons
                                    .child(
                                        div()
                                            .h(px(22.0))
                                            .px(px(4.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .text_size(px(11.0))
                                            .text_color(tc(0xCCCCCC))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .child(codicon(codicons::CHEVRON_DOWN, 16.0))
                                                    .child(ws_name.to_uppercase()),
                                            )
                                            .child(self.render_explorer_actions(cx)),
                                    )
                                    // The file tree (explorer_view.rs).
                                    .child(self.render_explorer_tree(cx))
                                    // Views contributed to the Explorer by extensions (`contributes.views.explorer`).
                                    .children(explorer_ext_views.map(|e| div().max_h(px(260.0)).flex().flex_col().child(e)))
                                    // Bottom Explorer Panes (Interactive OUTLINE + TIMELINE)
                                    .child({
                                        let outline_exp = self.outline_expanded;
                                        let doc_symbols = if outline_exp {
                                            self.active_document_symbols()
                                        } else {
                                            Vec::new()
                                        };
                                        div()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .h(px(22.0))
                                                    .px(px(4.0))
                                                    .border_t_1()
                                                    .border_color(border_col)
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .text_size(px(11.0))
                                                    .text_color(tc(0xCCCCCC))
                                                    .hover(|s| {
                                                        s.bg(tc(0x2A2D2E)).cursor_pointer()
                                                    })
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.outline_expanded =
                                                                !this.outline_expanded;
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(codicon(
                                                        if outline_exp {
                                                            codicons::CHEVRON_DOWN
                                                        } else {
                                                            codicons::CHEVRON_RIGHT
                                                        },
                                                        16.0,
                                                    ))
                                                    .child("OUTLINE"),
                                            )
                                            .children(outline_exp.then(|| {
                                                div()
                                                    .id("outline-list")
                                                    .max_h(px(160.0))
                                                    .flex()
                                                    .flex_col()
                                                    .overflow_y_scroll()
                                                    .children(doc_symbols.into_iter().map(
                                                        |sym| {
                                                            let icon_col = sym.kind.icon_color();
                                                            let target_line = sym.line;
                                                            let target_col = sym.column;
                                                            div()
                                                                .h(px(22.0))
                                                                .w_full()
                                                                .pl(px(18.0))
                                                                .pr(px(8.0))
                                                                .flex()
                                                                .flex_row()
                                                                .items_center()
                                                                .gap(px(6.0))
                                                                .text_size(px(12.0))
                                                                .text_color(tc(0xCCCCCC))
                                                                .hover(|s| {
                                                                    s.bg(tc(0x2A2D2E))
                                                                        .cursor_pointer()
                                                                })
                                                                .on_mouse_up(
                                                                    MouseButton::Left,
                                                                    cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            if let Some(tab) = this
                                                                                .active_tab_mut()
                                                                            {
                                                                                tab.reveal_line_column(
                                                                                    target_line,
                                                                                    target_col,
                                                                                );
                                                                            }
                                                                            this.input_focus =
                                                                                InputFocus::Editor;
                                                                            cx.notify();
                                                                        },
                                                                    ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_color(rgba(
                                                                            icon_col.to_u32(),
                                                                        ))
                                                                        .child(codicon(
                                                                            sym.kind.codicon(),
                                                                            14.0,
                                                                        )),
                                                                )
                                                                .child(SharedString::from(sym.name))
                                                        },
                                                    ))
                                            }))
                                    })
                                    .child({
                                        let timeline_exp = self.timeline.expanded;
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .h(px(22.0))
                                                    .px(px(4.0))
                                                    .border_t_1()
                                                    .border_color(border_col)
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .text_size(px(11.0))
                                                    .text_color(tc(0xCCCCCC))
                                                    .hover(|s| s.bg(tc(0x2A2D2E)).cursor_pointer())
                                                    .on_mouse_up(
                                                        MouseButton::Left,
                                                        cx.listener(|this, _, _, cx| {
                                                            this.timeline.expanded = !this.timeline.expanded;
                                                            if this.timeline.expanded {
                                                                this.refresh_timeline_for_active(cx);
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                                    .child(codicon(
                                                        if timeline_exp {
                                                            codicons::CHEVRON_DOWN
                                                        } else {
                                                            codicons::CHEVRON_RIGHT
                                                        },
                                                        16.0,
                                                    ))
                                                    .child("TIMELINE"),
                                            )
                                            .children(timeline_exp.then(|| {
                                                div()
                                                    .h(px(180.0))
                                                    .w_full()
                                                    .flex()
                                                    .flex_col()
                                                    .overflow_hidden()
                                                    .child(self.render_timeline_body(cx))
                                            }))
                                    })
                            })
                    }))
                    // Vertical resize sash between Sidebar and Editor area
                    .children(self.sidebar_visible.then(|| {
                        let active = self.sash_drag.is_some_and(|d| d.kind == SashKind::Sidebar);
                        div()
                            .w(px(4.0))
                            .ml(px(-2.0))
                            .mr(px(-2.0))
                            .h_full()
                            .flex_shrink_0()
                            .cursor_col_resize()
                            .bg(if active { sash_hover } else { tca(0x00000000) })
                            .hover(move |s| s.bg(sash_hover))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.sash_drag = Some(SashDrag {
                                        kind: SashKind::Sidebar,
                                        start_pos: f32::from(ev.position.x),
                                        start_val: this.sidebar_width,
                                    });
                                    cx.notify();
                                }),
                            )
                    }))
                    // ------------------------------------------------------------
                    // 2c. Editor Group(s) + Collapsible Bottom Panel
                    // ------------------------------------------------------------
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .bg(ed_bg)
                            .overflow_hidden()
                            // Recursive Flexible Editor Grid (hidden while bottom panel is maximized)
                            .children((!(self.panel_visible && self.panel_maximized)).then(|| {
                                let row_w_slot = std::rc::Rc::clone(&self.editor_row_width);
                                let centered = self.is_centered_editor_layout();
                                div()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .w_full()
                                    .when(centered, |d| d.px(px(((self.viewport_width - 960.0) / 2.0).max(0.0))))
                                    .relative()
                                    .flex()
                                    .flex_row()
                                    .overflow_hidden()
                                    .drag_over::<gpui::ExternalPaths>(move |s, _, _, _| {
                                        s.border_2().border_color(act_border)
                                    })
                                    .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, _, cx| {
                                        this.drop_external_paths_into_editor(paths.paths());
                                        cx.notify();
                                    }))
                                    .child(
                                        canvas(
                                            move |bounds: Bounds<gpui::Pixels>, _, _| row_w_slot.set(f32::from(bounds.size.width)),
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .size_full(),
                                    )
                                    .child(editor_grid_el)
                            }))
                            // Horizontal resize sash above Bottom Panel
                            .children((self.panel_visible && !self.panel_maximized).then(|| {
                                let active = self.sash_drag.is_some_and(|d| d.kind == SashKind::Panel);
                                div()
                                    .h(px(4.0))
                                    .mt(px(-2.0))
                                    .mb(px(-2.0))
                                    .w_full()
                                    .flex_shrink_0()
                                    .cursor_row_resize()
                                    .bg(if active { sash_hover } else { tca(0x00000000) })
                                    .hover(move |s| s.bg(sash_hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            this.sash_drag = Some(SashDrag {
                                                kind: SashKind::Panel,
                                                start_pos: f32::from(ev.position.y),
                                                start_val: this.panel_height,
                                            });
                                            cx.notify();
                                        }),
                                    )
                            }))
                            // Collapsible Bottom Panel (PROBLEMS / OUTPUT / DEBUG CONSOLE / TERMINAL / PORTS)
                            .children(self.panel_visible.then(|| {
                                let cur_panel = self.active_panel_tab;
                                let panel_max = self.panel_maximized;
                                let panel_body = match cur_panel {
                                    PanelTab::Problems => self.render_problems_panel(cx),
                                    PanelTab::Terminal => self.render_terminal_panel(cx),
                                    PanelTab::Output => self.render_output_panel(cx),
                                    PanelTab::DebugConsole => self.render_debug_console(cx),
                                    PanelTab::Ports => self.render_ports_panel(cx),
                                };
                                let active_shell_title = self
                                    .terminal_service
                                    .active_session()
                                    .map(|s| s.title.clone())
                                    .unwrap_or_else(|| "pwsh".to_string());
                                let panel_container = if panel_max {
                                    div().flex_1().min_h(px(0.0))
                                } else {
                                    div().h(px(effective_panel_h)).flex_shrink_0()
                                };
                                panel_container
                                    .w_full()
                                    .bg(panel_bg)
                                    .border_t_1()
                                    .border_color(border_col)
                                    .flex()
                                    .flex_col()
                                    // 35px Panel Header Bar
                                    .child(
                                        div()
                                            .h(px(35.0))
                                            .w_full()
                                            .px(px(16.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(20.0))
                                                    .text_size(px(11.0))
                                                    .children(panel_tabs.into_iter().map(|pt| {
                                                        let active = pt == cur_panel;
                                                        let ports_count = self.remote.tunnels.ports.len();
                                                        let badge_num = match pt {
                                                            PanelTab::Problems if problems_count > 0 => Some(problems_count),
                                                            PanelTab::Ports if ports_count > 0 => Some(ports_count),
                                                            _ => None,
                                                        };
                                                        div()
                                                            .h_full()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap(px(5.0))
                                                            .border_b_1()
                                                            .border_color(if active {
                                                                act_border
                                                            } else {
                                                                panel_bg
                                                            })
                                                            .text_color(if active {
                                                                tc(0xFFFFFF)
                                                            } else {
                                                                tc(0x9D9D9D)
                                                            })
                                                            .hover(|s| {
                                                                s.text_color(tc(0xFFFFFF))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(pt.label())
                                                            .children(badge_num.map(|n| {
                                                                div()
                                                                    .px(px(5.0))
                                                                    .h(px(15.0))
                                                                    .rounded(px(2.0))
                                                                    .bg(self.c("badge.background", 0x4D4D4D))
                                                                    .text_color(self.c("badge.foreground", 0xFFFFFF))
                                                                    .text_size(px(10.0))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .child(format!("{n}"))
                                                            }))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.active_panel_tab = pt;
                                                                        if pt == PanelTab::Terminal
                                                                        {
                                                                            this.input_focus =
                                                                                InputFocus::Terminal;
                                                                        }
                                                                        cx.notify();
                                                                    },
                                                                ),
                                                            )
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .text_size(px(12.0))
                                                    .text_color(tc(0xCCCCCC))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .gap(px(4.0))
                                                            .child(codicon(
                                                                codicons::TERMINAL,
                                                                14.0,
                                                            ))
                                                            .child(SharedString::from(
                                                                active_shell_title,
                                                            )),
                                                    )
                                                    // `+` Create New Terminal + `⌄` Profile Picker dropdown
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_row()
                                                            .items_center()
                                                            .child(
                                                                div()
                                                                    .w(px(20.0))
                                                                    .h(px(20.0))
                                                                    .rounded(px(2.0))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .hover(|s| {
                                                                        s.bg(tca(0xFFFFFF18))
                                                                            .cursor_pointer()
                                                                    })
                                                                    .child(codicon(codicons::ADD, 16.0))
                                                                    .on_mouse_up(
                                                                        MouseButton::Left,
                                                                        cx.listener(|this, _, _, cx| {
                                                                            this.terminal_service
                                                                                .create_terminal(
                                                                                    ShellProfile::default_for_os(),
                                                                                    this.workspace_root
                                                                                        .clone(),
                                                                                );
                                                                            this.input_focus =
                                                                                InputFocus::Terminal;
                                                                            cx.notify();
                                                                        }),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .w(px(16.0))
                                                                    .h(px(20.0))
                                                                    .rounded(px(2.0))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .hover(|s| {
                                                                        s.bg(tca(0xFFFFFF18))
                                                                            .cursor_pointer()
                                                                    })
                                                                    .child(codicon(codicons::CHEVRON_DOWN, 14.0))
                                                                    .on_mouse_up(
                                                                        MouseButton::Left,
                                                                        cx.listener(|this, _, _, cx| {
                                                                            this.open_terminal_profile_picker();
                                                                            cx.notify();
                                                                        }),
                                                                    ),
                                                            ),
                                                    )
                                                    // Split Terminal button (`workbench.action.terminal.split`)
                                                    .child(
                                                        div()
                                                            .w(px(20.0))
                                                            .h(px(20.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::SPLIT_HORIZONTAL, 16.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, _, cx| {
                                                                    this.execute_command("workbench.action.terminal.split", None, cx);
                                                                    cx.notify();
                                                                }),
                                                            ),
                                                    )
                                                    // Trash Kill Active Terminal button
                                                    .child(
                                                        div()
                                                            .w(px(20.0))
                                                            .h(px(20.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| {
                                                                s.bg(tca(0xFFFFFF18))
                                                                    .cursor_pointer()
                                                            })
                                                            .child(codicon(codicons::TRASH, 16.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, _, cx| {
                                                                    this.terminal_service.kill_active_terminal();
                                                                    cx.notify();
                                                                }),
                                                            ),
                                                    )
                                                    // Maximize / Restore Panel Height button
                                                    .child(
                                                        div()
                                                            .w(px(20.0))
                                                            .h(px(20.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                                            .child(codicon(
                                                                if panel_max { codicons::CHEVRON_DOWN } else { codicons::CHEVRON_UP },
                                                                16.0,
                                                            ))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, _, cx| {
                                                                    this.panel_maximized = !this.panel_maximized;
                                                                    cx.notify();
                                                                }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(20.0))
                                                            .h(px(20.0))
                                                            .rounded(px(2.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .hover(|s| s.bg(tca(0xFFFFFF18)).cursor_pointer())
                                                            .child(codicon(codicons::CLOSE, 16.0))
                                                            .on_mouse_up(
                                                                MouseButton::Left,
                                                                cx.listener(|this, _, _, cx| {
                                                                    this.panel_visible = false;
                                                                    this.panel_maximized = false;
                                                                    cx.notify();
                                                                }),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    // Interactive Terminal / Problems / Output Panel Body
                                    .child(panel_body)
                            })),
                    )
                    // ------------------------------------------------------------
                    // 2d. Right-hand Secondary Side Bar (`auxiliaryBarPart.ts`)
                    // ------------------------------------------------------------
                    .children(self.render_secondary_sidebar(cx)),
            )
            // ====================================================================
            // 3. VS CODE 22px STATUS BAR (statusbarpart.css)
            // ====================================================================
            .children(self.status_bar_visible().then(|| {
                div()
                    .h(px(status_h))
                    .w_full()
                    .bg(status_bg)
                    .text_color(status_fg)
                    .border_t_1()
                    .border_color(border_col)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .text_size(px(self.metrics.ui(12.0)))
                    // Left Status Bar Items (34px blue Remote indicator + Branch + Sync + Errors/Warnings)
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .child({
                                let remote_lbl = self.remote.authority.status_bar_label();
                                let remote_btn = if let Some(lbl) = remote_lbl {
                                    div()
                                        .px(px(10.0))
                                        .gap(px(5.0))
                                        .child(codicon(codicons::REMOTE, 14.0))
                                        .child(SharedString::from(lbl))
                                } else {
                                    div()
                                        .w(px(34.0))
                                        .justify_center()
                                        .child(codicon(codicons::REMOTE, 14.0))
                                };
                                remote_btn
                                    .h_full()
                                    .bg(remote_bg)
                                    .text_color(remote_fg)
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .hover(|s| s.opacity(0.9).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.open_remote_menu();
                                            cx.notify();
                                        }),
                                    )
                            })
                            .child(
                                div()
                                    .h_full()
                                    .px(px(8.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.open_git_branch_picker();
                                            cx.notify();
                                        }),
                                    )
                                    .child(codicon(codicons::SOURCE_CONTROL, 14.0))
                                    .child(if self.git_state.branch_name.is_empty() {
                                        SharedString::from("main")
                                    } else if self.git_state.total_changes_count() > 0 {
                                        SharedString::from(format!(
                                            "{}*",
                                            self.git_state.branch_name
                                        ))
                                    } else {
                                        SharedString::from(self.git_state.branch_name.clone())
                                    }),
                            )
                            .child({
                                let syncing = self.git_ui.syncing;
                                let (behind, ahead) = (self.git_state.behind, self.git_state.ahead);
                                let sync_text = if syncing {
                                    "Syncing...".to_string()
                                } else if self.git_state.has_upstream {
                                    format!("{behind}↓ {ahead}↑")
                                } else {
                                    String::new()
                                };
                                div()
                                    .h_full()
                                    .px(px(6.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.git_command("git.sync", cx);
                                            cx.notify();
                                        }),
                                    )
                                    .child(codicon(codicons::SYNC, 14.0))
                                    .children((!sync_text.is_empty()).then(|| SharedString::from(sync_text)))
                            })
                            .child({
                                let (err_cnt, warn_cnt) =
                                    self.lsp_engine.error_and_warning_counts();
                                div()
                                    .h_full()
                                    .px(px(8.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.panel_visible = true;
                                            this.active_panel_tab = PanelTab::Problems;
                                            cx.notify();
                                        }),
                                    )
                                    .child(codicon(codicons::ERROR, 14.0))
                                    .child(format!("{err_cnt}"))
                                    .child(codicon(codicons::WARNING, 14.0))
                                    .child(format!("{warn_cnt}"))
                            })
                            .children(self.lsp.status_summary().map(|s| {
                                div()
                                    .px(px(8.0))
                                    .text_color(tc(0xCCCCCC))
                                    .child(SharedString::from(s))
                            }))
                            .children(active_blame_label.map(|label| {
                                div()
                                    .h_full()
                                    .px(px(8.0))
                                    .flex()
                                    .items_center()
                                    .text_color(self.c("descriptionForeground", 0x9D9D9D))
                                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.open_git_file_history_picker();
                                            cx.notify();
                                        }),
                                    )
                                    .child(SharedString::from(label))
                            }))
                            .children(self.render_ext_status_items(false, cx))
                            .children((!self.status_message.is_empty()).then(|| {
                                div()
                                    .px(px(8.0))
                                    .text_color(tc(0x4EC9B0))
                                    .child(SharedString::from(self.status_message.clone()))
                            })),
                    )
                    // Right Status Bar Items (Image/Media metadata OR Text Ln/Col, Spaces, Encoding, EOL, Language, Bell)
                    .child(
                        div()
                            .h_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .pr(px(8.0))
                            .children(self.render_ext_status_items(true, cx))
                            .children(active_special_status.as_ref().map(|(tab_id, dims, size, fmt, zoom_opt)| {
                                let tab_id = *tab_id;
                                div()
                                    .h_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .children((!dims.is_empty()).then(|| {
                                        div().h_full().px(px(8.0)).flex().items_center().child(SharedString::from(dims.clone()))
                                    }))
                                    .child(div().h_full().px(px(8.0)).flex().items_center().child(SharedString::from(size.clone())))
                                    .child(div().h_full().px(px(8.0)).flex().items_center().child(SharedString::from(fmt.clone())))
                                    .children(zoom_opt.as_ref().map(|zoom| {
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, _, cx| {
                                                    this.open_image_zoom_picker(tab_id);
                                                    cx.notify();
                                                }),
                                            )
                                            .child(SharedString::from(zoom.clone()))
                                    }))
                            }))
                            .children(active_special_status.is_none().then(|| {
                                div()
                                    .h_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .child(
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_quick_input_with(":");
                                                    cx.notify();
                                                }),
                                            )
                                            .child(if cursor_count > 1 {
                                                format!("Ln {ln}, Col {col} ({cursor_count} cursors)")
                                            } else {
                                                format!("Ln {ln}, Col {col}")
                                            }),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_indentation_picker();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(if active_insert_spaces {
                                                format!("Spaces: {active_tab_size}")
                                            } else {
                                                format!("Tab Size: {active_tab_size}")
                                            }),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_encoding_picker();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(encoding_label),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_eol_picker();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(eol_label),
                                    )
                                    .child(
                                        div()
                                            .h_full()
                                            .px(px(8.0))
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(4.0))
                                            .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                            .on_mouse_up(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.open_language_picker();
                                                    cx.notify();
                                                }),
                                            )
                                            .child(codicon(codicons::CODE, 14.0))
                                            .child(SharedString::from(lang_name)),
                                    )
                            }))
                            .child({
                                let n_count = self.xh.notifications.len();
                                div()
                                    .h_full()
                                    .px(px(8.0))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(4.0))
                                    .hover(|s| s.bg(tca(0xFFFFFF1F)).cursor_pointer())
                                    .on_mouse_up(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _, cx| {
                                            this.notifications_open = !this.notifications_open;
                                            cx.notify();
                                        }),
                                    )
                                    .child(codicon(codicons::BELL, 14.0))
                                    .children((n_count > 0).then(|| div().text_size(px(11.0)).child(format!("{n_count}"))))
                            }),
                    )
            }))
            // ====================================================================
            // 4. FLOATING QUICK INPUT MODAL (`Ctrl+P` / `Ctrl+Shift+P` / Command Center)
            // ====================================================================
            .children(quick_input_modal)
            .children(self.render_menubar_backdrop(cx))
            .children(self.render_context_menu(cx))
            .children(self.render_top_resize_edge(window))
            .children(if self.notifications_open {
                self.render_notifications_center(cx)
            } else {
                self.render_notifications(cx)
            })
            .children(self.render_debug_toolbar(cx))
    }
}

/// 1360 x 860, or what fits the primary display. GPUI reports the whole display, not its work area, so a
/// margin on every side leaves room for the taskbar, dock or menu bar.
fn initial_bounds(cx: &App) -> Bounds<gpui::Pixels> {
    const MARGIN: f32 = 60.0;
    let mut window = size(px(1360.0), px(860.0));
    if let Some(display) = cx.primary_display() {
        let room = display.bounds().size;
        window.width = window.width.min(room.width - px(2.0 * MARGIN)).max(px(640.0));
        window.height = window.height.min(room.height - px(2.0 * MARGIN)).max(px(480.0));
    }
    Bounds::centered(None, window, cx)
}

/// GPUI on Windows reports Shift+digit as the shifted character without Shift (`Ctrl+Shift+5` arrives as
/// `ctrl+%` on US and Spanish layouts). VS Code binds the physical key (`ctrl+shift+5`, `ctrl+shift+1`), so a
/// character typed as Shift plus a digit key on the current layout is mapped back to that digit with Shift.
#[cfg(windows)]
fn physical_digit_key(key: String, shift: bool) -> (String, bool) {
    let mut chars = key.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && !ch.is_ascii_alphanumeric()
        && let Ok(unit) = u16::try_from(u32::from(ch))
    {
        // Low byte: virtual key; high byte: 1 = Shift, 2 = Ctrl, 4 = Alt (-1 when the layout has no such key).
        let scan = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW(unit) } as u16;
        let (vk, mods) = ((scan & 0xFF) as u8, scan >> 8);
        if scan != u16::MAX && mods == 1 && vk.is_ascii_digit() {
            return ((vk as char).to_string(), true);
        }
    }
    (key, shift)
}

#[cfg(not(windows))]
fn physical_digit_key(key: String, shift: bool) -> (String, bool) {
    (key, shift)
}

/// The terminal cell under `position`: `(row, column boundary, column)`. The boundary is the nearest gap
/// between cells (where a drag starts or ends), the column the cell itself (for double clicks).
fn terminal_cell_at(origin: (f32, f32), position: gpui::Point<gpui::Pixels>, rows: u16, cols: u16, (cell_w, row_h): (f32, f32)) -> (u16, u16, u16) {
    let x = (f32::from(position.x) - origin.0 - TERMINAL_PADDING_LEFT_PX) / cell_w;
    let y = (f32::from(position.y) - origin.1 - 4.0) / row_h;
    let row = (y.max(0.0) as u16).min(rows.saturating_sub(1));
    let boundary = (x.round().max(0.0) as u16).min(cols);
    let cell = (x.max(0.0) as u16).min(cols.saturating_sub(1));
    (row, boundary, cell)
}

/// `Ctrl+K Ctrl+S` -> `[["Ctrl", "K"], ["Ctrl", "S"]]` (a `+` key stays a key: `Ctrl++`).
fn keybinding_parts(label: &str) -> Vec<Vec<String>> {
    label
        .split(' ')
        .filter(|chord| !chord.is_empty())
        .map(|chord| {
            let mut keys: Vec<String> = Vec::new();
            let mut rest = chord;
            while !rest.is_empty() {
                match rest.find('+') {
                    Some(0) => {
                        keys.push("+".into());
                        rest = rest[1..].strip_prefix('+').unwrap_or(&rest[1..]);
                    }
                    Some(i) => {
                        keys.push(rest[..i].to_string());
                        rest = &rest[i + 1..];
                    }
                    None => {
                        keys.push(rest.to_string());
                        rest = "";
                    }
                }
            }
            keys
        })
        .collect()
}

/// A keybinding as keycaps (`KeybindingLabel`, `keybindingLabel.css`): one per key, `+` between keys, a gap
/// between chords.
pub(crate) fn render_keybinding(label: &str) -> gpui::Div {
    let keycap = |key: String| {
        div()
            .min_w(px(12.0))
            .px(px(5.0))
            .py(px(3.0))
            .mx(px(2.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(tca(0x33333399))
            .bg(tca(0x8080802B))
            .flex()
            .justify_center()
            .child(SharedString::from(key))
    };
    div()
        .flex()
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .text_size(px(11.0))
        // 10 px lines + 3 px padding + borders: 18 px keycaps in a 22 px row.
        .line_height(px(10.0))
        .text_color(tc(0xCCCCCC))
        .children(keybinding_parts(label).into_iter().enumerate().map(|(i, chord)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .when(i > 0, |d| d.ml(px(6.0)))
                .children(chord.into_iter().enumerate().flat_map(|(k, key)| {
                    let separator = (k > 0).then(|| div().child("+"));
                    separator.into_iter().chain(std::iter::once(keycap(key)))
                }))
        }))
}

/// Launches the borderless native GPUI SabiCode Desktop Workbench window with official VS Code Codicon & Seti fonts.
/// What `main` prepares for the workbench: settings, the built-in languages and grammars, the color theme
/// and the file icon theme.
pub struct StartupData {
    pub theme: VsCodeTheme,
    pub seti_icons: SetiIconTheme,
    pub syntax_registry: Arc<SyntaxRegistry>,
    pub config: Arc<ConfigurationService>,
    /// Files passed on the command line; they replace the default editors.
    pub open_files: Vec<PathBuf>,
}

/// Runs the workbench. `startup` is called once GPUI's platform is up (creating it takes ~150 ms of GPU,
/// window and font setup), so `main` can prepare the startup data on another thread meanwhile.
pub fn run_workbench_app(workspace_root: PathBuf, startup: impl FnOnce() -> StartupData + 'static) {
    // Assets ship with SabiCode, not with the opened workspace: look next to the executable first
    // (packaged builds), then fall back to the source tree (`cargo run`).
    let assets_base = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("assets")))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets")));
    Application::new()
        .with_assets(SabiAssets {
            base_dir: assets_base,
        })
        .run(move |cx: &mut App| {
            // Register official VS Code `codicon.ttf` and `seti.ttf` fonts in DirectWrite
            let mut fonts = vec![Cow::Borrowed(CODICON_TTF), Cow::Borrowed(SETI_TTF)];
            fonts.extend(BRAND_FONTS.iter().map(|f| Cow::Borrowed(*f)));
            perf::phase("app");
            let _ = cx.text_system().add_fonts(fonts);
            perf::phase("fonts");
            let StartupData { theme, seti_icons, syntax_registry, config, open_files } = startup();
            perf::phase("startup_data");

            let bounds = initial_bounds(cx);
            let ws = workspace_root.clone();
            let th = theme.clone();
            let si = seti_icons.clone();
            let sr = Arc::clone(&syntax_registry);
            let cfg = Arc::clone(&config);

            let window = cx
                .open_window(
                    WindowOptions {
                        // Borderless custom VS Code titlebar (no duplicate OS titlebar!)
                        titlebar: None,
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(|cx| SabiWorkbench::new(ws, th, si, sr, cfg, open_files, cx)),
                )
                .expect("open SabiCode GPUI window");
            perf::phase("window");

            // Closing the last window (close button, Alt+F4, taskbar) ends SabiCode.
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            window
                .update(cx, |view, window, cx| {
                    view.files.window = Some(window.window_handle());
                    // Files opened from outside while this window runs come here (single instance).
                    let (tx, rx) = std::sync::mpsc::channel();
                    let tx = sabicode_core::wake::WakingSender(tx);
                    // Opening the port and writing the entry happen off the startup path.
                    let (registered_tx, registered_rx) = std::sync::mpsc::channel();
                    let root = view.workspace_root.clone();
                    std::thread::spawn(move || {
                        let registration = sabicode_core::instance::register(&root, move |request| {
                            let _ = tx.send(request);
                        });
                        let _ = registered_tx.send(registration.ok());
                    });
                    view.files.instance_pending = Some(registered_rx);
                    view.files.instance_rx = Some(rx);
                    view.update_start();
                    // GPUI does not drop the workbench on quit: the entry goes now.
                    cx.on_app_quit(|view, _| {
                        view.files.instance = None;
                        async {}
                    })
                    .detach();
                    cx.observe_window_activation(window, |view, window, _| view.files_window_activation(window.is_window_active()))
                        .detach();
                    let workbench = cx.weak_entity();
                    window.on_window_should_close(cx, move |_, cx| {
                        workbench.update(cx, |wb, cx| wb.files_should_close(cx)).unwrap_or(true)
                    });
                    window.focus(&view.focus_handle(cx));
                    cx.activate(true);
                })
                .ok();
        });
}

#[cfg(test)]
mod tests {
    use super::keybinding_parts;

    #[test]
    fn keybinding_labels_split_into_keys_and_chords() {
        let v = |parts: &[&[&str]]| parts.iter().map(|c| c.iter().map(|k| k.to_string()).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(keybinding_parts("Ctrl+Shift+P"), v(&[&["Ctrl", "Shift", "P"]]));
        assert_eq!(keybinding_parts("Ctrl+K Ctrl+S"), v(&[&["Ctrl", "K"], &["Ctrl", "S"]]));
        assert_eq!(keybinding_parts("F5"), v(&[&["F5"]]));
        assert_eq!(keybinding_parts("Ctrl++"), v(&[&["Ctrl", "+"]]));
        assert!(keybinding_parts("").is_empty());
    }
}
