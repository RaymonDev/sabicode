//! VS Code Keybinding Engine with multi-key chord support (`Ctrl+K Ctrl+S`)
//! and `when`-clause filtering (`src/vs/platform/keybinding/common/keybindingResolver.ts`).

use crate::context_key::ContextKeyService;
use crate::jsonc::parse_jsonc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Keystroke {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub meta: bool,
    pub key: String,
}

impl Keystroke {
    pub fn parse(spec: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut meta = false;
        let mut main_key = None;

        // The `+` key itself: `ctrl++`, `+`.
        let spec = spec.trim();
        let modifiers = match spec.strip_suffix("++") {
            Some(rest) => {
                main_key = Some("+".to_owned());
                rest
            }
            None if spec == "+" => return Some(Self { ctrl, shift, alt, meta, key: "+".into() }),
            None => spec,
        };
        for token in modifiers.split('+') {
            let lower = token.trim().to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "ctrlcmd" | "cmd" => ctrl = true,
                "shift" => shift = true,
                "alt" | "opt" => alt = true,
                "win" | "meta" | "super" => meta = true,
                "" => continue,
                other => main_key = Some(other.to_owned()),
            }
        }

        Some(Self {
            ctrl,
            shift,
            alt,
            meta,
            key: main_key?,
        })
    }
}

impl Keystroke {
    /// User-facing label, e.g. `Ctrl+Shift+P`, `F12`, ``Ctrl+` ``.
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        if self.meta {
            parts.push("Win".into());
        }
        let key = match self.key.as_str() {
            k if k.len() == 1 => k.to_ascii_uppercase(),
            "pageup" => "PageUp".into(),
            "pagedown" => "PageDown".into(),
            k => {
                let mut c = k.chars();
                c.next()
                    .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                    .unwrap_or_default()
            }
        };
        parts.push(key);
        parts.join("+")
    }

    /// Canonical lowercase specification suitable for `keybindings.json` (e.g. `"ctrl+shift+p"`).
    pub fn spec(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.shift {
            parts.push("shift");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.meta {
            parts.push("meta");
        }
        parts.push(self.key.as_str());
        parts.join("+")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChord(pub Vec<Keystroke>);

impl KeyChord {
    pub fn label(&self) -> String {
        self.0.iter().map(Keystroke::label).collect::<Vec<_>>().join(" ")
    }

    pub fn spec(&self) -> String {
        self.0.iter().map(Keystroke::spec).collect::<Vec<_>>().join(" ")
    }

    pub fn parse(spec: &str) -> Option<Self> {
        let strokes: Option<Vec<Keystroke>> = spec
            .split_whitespace()
            .map(Keystroke::parse)
            .collect();
        let strokes = strokes?;
        if strokes.is_empty() {
            None
        } else {
            Some(Self(strokes))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeybindingRule {
    pub key: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymatchResult {
    Matched { command: String, args: Option<Value> },
    PendingChord,
    NoMatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveKeybinding {
    pub key: String,
    pub key_spec: String,
    pub command: String,
    pub when: Option<String>,
    pub is_user: bool,
}

struct CompiledRule {
    chord: KeyChord,
    command: String,
    when: Option<String>,
    args: Option<Value>,
    /// Added from a user `keybindings.json` (vs. the built-in defaults).
    user: bool,
}

pub struct KeybindingService {
    rules: RwLock<Vec<CompiledRule>>,
    pending: RwLock<Vec<Keystroke>>,
    loading_defaults: std::sync::atomic::AtomicBool,
}

impl Default for KeybindingService {
    fn default() -> Self {
        Self::new()
    }
}

impl KeybindingService {
    pub fn new() -> Self {
        let svc = Self {
            rules: RwLock::new(Vec::new()),
            pending: RwLock::new(Vec::new()),
            loading_defaults: std::sync::atomic::AtomicBool::new(false),
        };
        svc.register_defaults();
        svc
    }

    /// VS Code's default keymap (Windows/Linux keys) for every command SabiCode implements, with the same
    /// command IDs and `when` clauses so user `keybindings.json` files written for VS Code work unchanged.
    /// Later rules take precedence, so generic fallbacks come first.
    pub const DEFAULT_KEYBINDINGS: &'static [(&'static str, &'static str, Option<&'static str>)] = &[
        // Escape: generic fallback first, context-specific variants after (later wins).
        ("escape", "workbench.action.focusActiveEditorGroup", None),
        ("escape", "closeFindWidget", Some("editorFocus && findWidgetVisible")),
        ("escape", "editor.action.hideHover", Some("editorHoverVisible")),
        ("escape", "workbench.action.closeQuickOpen", Some("inQuickOpen")),
        ("escape", "hideSuggestWidget", Some("suggestWidgetVisible")),
        // Files & editors
        ("ctrl+s", "workbench.action.files.save", None),
        ("ctrl+shift+s", "workbench.action.files.saveAs", None),
        ("ctrl+k s", "workbench.action.files.saveAll", None),
        ("ctrl+n", "workbench.action.files.newUntitledFile", None),
        ("ctrl+shift+n", "workbench.action.newWindow", None),
        ("ctrl+o", "workbench.action.files.openFile", None),
        ("ctrl+k ctrl+o", "workbench.action.files.openFolder", None),
        ("ctrl+r", "workbench.action.openRecent", None),
        ("ctrl+shift+w", "workbench.action.closeWindow", None),
        ("ctrl+shift+t", "workbench.action.reopenClosedEditor", None),
        ("ctrl+w", "workbench.action.closeActiveEditor", None),
        ("ctrl+f4", "workbench.action.closeActiveEditor", None),
        ("ctrl+\\", "workbench.action.splitEditor", None),
        ("ctrl+k ctrl+\\", "workbench.action.splitEditorDown", None),
        ("ctrl+tab", "workbench.action.nextEditor", None),
        ("ctrl+pagedown", "workbench.action.nextEditor", None),
        ("ctrl+pageup", "workbench.action.previousEditor", None),
        ("ctrl+1", "workbench.action.focusFirstEditorGroup", None),
        ("ctrl+2", "workbench.action.focusSecondEditorGroup", None),
        ("ctrl+3", "workbench.action.focusThirdEditorGroup", None),
        ("ctrl+4", "workbench.action.focusFourthEditorGroup", None),
        ("ctrl+5", "workbench.action.focusFifthEditorGroup", None),
        ("ctrl+6", "workbench.action.focusSixthEditorGroup", None),
        ("ctrl+7", "workbench.action.focusSeventhEditorGroup", None),
        ("ctrl+8", "workbench.action.focusEighthEditorGroup", None),
        // Navigation
        ("alt+left", "workbench.action.terminal.focusPreviousPane", Some("terminalFocus")),
        ("alt+right", "workbench.action.terminal.focusNextPane", Some("terminalFocus")),
        ("alt+left", "workbench.action.navigateBack", Some("!terminalFocus")),
        ("alt+right", "workbench.action.navigateForward", Some("!terminalFocus")),
        ("ctrl+k ctrl+q", "workbench.action.navigateToLastEditLocation", None),
        ("ctrl+g", "workbench.action.gotoLine", None),
        ("ctrl+t", "workbench.action.showAllSymbols", None),
        ("shift+f8", "editor.action.marker.prevInFiles", Some("editorFocus")),
        ("alt+f5", "workbench.action.editor.nextChange", Some("editorTextFocus")),
        ("shift+alt+f5", "workbench.action.editor.previousChange", Some("editorTextFocus")),
        // Quick input
        ("ctrl+p", "workbench.action.quickOpen", None),
        ("ctrl+e", "workbench.action.quickOpen", None),
        ("ctrl+shift+p", "workbench.action.showCommands", None),
        ("f1", "workbench.action.showCommands", None),
        ("ctrl+shift+o", "workbench.action.gotoSymbol", None),
        ("down", "workbench.action.quickOpenSelectNext", Some("inQuickOpen")),
        ("up", "workbench.action.quickOpenSelectPrevious", Some("inQuickOpen")),
        ("enter", "workbench.action.acceptSelectedQuickOpenItem", Some("inQuickOpen")),
        // Views & layout
        ("ctrl+shift+e", "workbench.view.explorer", None),
        ("ctrl+shift+f", "workbench.action.findInFiles", None),
        ("ctrl+shift+h", "workbench.action.replaceInFiles", None),
        ("ctrl+shift+g", "workbench.view.scm", None),
        ("ctrl+shift+x", "workbench.view.extensions", None),
        ("ctrl+shift+d", "workbench.view.debug", None),
        ("ctrl+shift+u", "workbench.action.output.toggleOutput", None),
        ("ctrl+shift+y", "workbench.debug.action.toggleRepl", None),
        ("f11", "workbench.action.toggleFullScreen", None),
        ("alt+z", "editor.action.toggleWordWrap", None),
        // GPUI reports Shift+= as `+` and Shift+- as `_`, without Shift; the numpad keys as `+` and `-`.
        ("ctrl+=", "workbench.action.zoomIn", None),
        ("ctrl++", "workbench.action.zoomIn", None),
        ("ctrl+-", "workbench.action.zoomOut", None),
        ("ctrl+_", "workbench.action.zoomOut", None),
        ("ctrl+numpad0", "workbench.action.zoomReset", None),
        ("ctrl+shift+m", "workbench.actions.view.problems", None),
        ("ctrl+b", "workbench.action.toggleSidebarVisibility", None),
        ("ctrl+alt+b", "workbench.action.toggleAuxiliaryBar", None),
        ("ctrl+k z", "workbench.action.toggleZenMode", None),
        ("ctrl+j", "workbench.action.togglePanel", None),
        ("ctrl+`", "workbench.action.terminal.toggleTerminal", None),
        ("ctrl+shift+`", "workbench.action.terminal.new", None),
        ("ctrl+shift+5", "workbench.action.terminal.split", Some("terminalFocus")),
        ("ctrl+k ctrl+s", "workbench.action.openGlobalKeybindings", None),
        ("ctrl+,", "workbench.action.openSettings", None),
        ("ctrl+f", "settings.action.search", Some("inSettingsEditor")),
        ("escape", "settings.action.clearSearchResults", Some("inSettingsSearch")),
        ("ctrl+k ctrl+t", "workbench.action.selectTheme", None),
        // Editor
        ("ctrl+f", "actions.find", Some("editorFocus")),
        ("f3", "editor.action.nextMatchFindAction", Some("editorFocus")),
        ("enter", "editor.action.nextMatchFindAction", Some("findInputFocussed")),
        ("shift+f3", "editor.action.previousMatchFindAction", Some("editorFocus")),
        ("shift+enter", "editor.action.previousMatchFindAction", Some("findInputFocussed")),
        ("ctrl+h", "editor.action.startFindReplaceAction", Some("editorFocus")),
        ("enter", "editor.action.replaceOne", Some("replaceInputFocussed")),
        ("ctrl+shift+1", "editor.action.replaceOne", Some("editorFocus && findWidgetVisible")),
        ("ctrl+alt+enter", "editor.action.replaceAll", Some("editorFocus && findWidgetVisible")),
        ("alt+c", "toggleFindCaseSensitive", Some("editorFocus && findWidgetVisible")),
        ("alt+w", "toggleFindWholeWord", Some("editorFocus && findWidgetVisible")),
        ("alt+r", "toggleFindRegex", Some("editorFocus && findWidgetVisible")),
        ("alt+l", "toggleFindInSelection", Some("editorFocus && findWidgetVisible")),
        ("alt+p", "togglePreserveCase", Some("editorFocus && findWidgetVisible")),
        ("alt+c", "toggleSearchCaseSensitive", Some("searchInputBoxFocus")),
        ("alt+w", "toggleSearchWholeWord", Some("searchInputBoxFocus")),
        ("alt+r", "toggleSearchRegex", Some("searchInputBoxFocus")),
        ("alt+p", "toggleSearchPreserveCase", Some("searchInputBoxFocus")),
        // Lines and cursors (`linesOperations.ts`, `multicursor.ts`, `comment.ts`, `bracketMatching.ts`)
        ("ctrl+left", "cursorWordLeft", Some("editorTextFocus")),
        ("ctrl+right", "cursorWordRight", Some("editorTextFocus")),
        ("ctrl+shift+left", "cursorWordLeftSelect", Some("editorTextFocus")),
        ("ctrl+shift+right", "cursorWordRightSelect", Some("editorTextFocus")),
        ("ctrl+backspace", "deleteWordLeft", Some("editorTextFocus")),
        ("ctrl+delete", "deleteWordRight", Some("editorTextFocus")),
        ("ctrl+]", "editor.action.indentLines", Some("editorTextFocus")),
        ("ctrl+[", "editor.action.outdentLines", Some("editorTextFocus")),
        ("ctrl+shift+[", "editor.fold", Some("editorTextFocus")),
        ("ctrl+shift+]", "editor.unfold", Some("editorTextFocus")),
        ("ctrl+k ctrl+0", "editor.foldAll", Some("editorTextFocus")),
        ("ctrl+k ctrl+j", "editor.unfoldAll", Some("editorTextFocus")),
        ("tab", "jumpToNextSnippetPlaceholder", Some("editorTextFocus && inSnippetMode && !suggestWidgetVisible")),
        ("shift+tab", "jumpToPrevSnippetPlaceholder", Some("editorTextFocus && inSnippetMode && !suggestWidgetVisible")),
        ("escape", "leaveSnippet", Some("editorTextFocus && inSnippetMode && !suggestWidgetVisible")),
        ("shift+tab", "outdent", Some("editorTextFocus && !inSnippetMode")),
        ("ctrl+shift+k", "editor.action.deleteLines", Some("editorTextFocus")),
        ("ctrl+enter", "editor.action.insertLineAfter", Some("editorTextFocus")),
        ("ctrl+shift+enter", "editor.action.insertLineBefore", Some("editorTextFocus")),
        ("ctrl+l", "expandLineSelection", Some("editorTextFocus")),
        ("shift+alt+up", "editor.action.copyLinesUpAction", Some("editorTextFocus")),
        ("shift+alt+down", "editor.action.copyLinesDownAction", Some("editorTextFocus")),
        ("alt+up", "editor.action.moveLinesUpAction", Some("editorTextFocus")),
        ("alt+down", "editor.action.moveLinesDownAction", Some("editorTextFocus")),
        ("ctrl+alt+up", "editor.action.insertCursorAbove", Some("editorTextFocus")),
        ("ctrl+alt+down", "editor.action.insertCursorBelow", Some("editorTextFocus")),
        ("shift+alt+i", "editor.action.insertCursorAtEndOfEachLineSelected", Some("editorTextFocus")),
        ("ctrl+shift+l", "editor.action.selectHighlights", Some("editorFocus")),
        ("ctrl+f2", "editor.action.changeAll", Some("editorTextFocus")),
        ("shift+alt+a", "editor.action.blockComment", Some("editorTextFocus")),
        ("ctrl+shift+\\", "editor.action.jumpToBracket", Some("editorTextFocus")),
        ("ctrl+a", "editor.action.selectAll", Some("editorTextFocus")),
        ("ctrl+a", "editor.action.selectAll", Some("inputFocus")),
        ("ctrl+c", "editor.action.clipboardCopyAction", Some("editorTextFocus")),
        ("ctrl+c", "editor.action.clipboardCopyAction", Some("inputFocus")),
        ("ctrl+insert", "editor.action.clipboardCopyAction", Some("editorTextFocus")),
        ("ctrl+x", "editor.action.clipboardCutAction", Some("editorTextFocus")),
        ("ctrl+x", "editor.action.clipboardCutAction", Some("inputFocus")),
        ("shift+delete", "editor.action.clipboardCutAction", Some("editorTextFocus")),
        ("ctrl+v", "editor.action.clipboardPasteAction", Some("editorTextFocus")),
        ("shift+insert", "editor.action.clipboardPasteAction", Some("editorTextFocus")),
        ("ctrl+v", "editor.action.clipboardPasteAction", Some("inputFocus")),
        ("shift+insert", "editor.action.clipboardPasteAction", Some("inputFocus")),
        ("ctrl+z", "undo", Some("editorTextFocus")),
        ("ctrl+y", "redo", Some("editorTextFocus")),
        ("ctrl+shift+z", "redo", Some("editorTextFocus")),
        ("ctrl+d", "editor.action.addSelectionToNextFindMatch", Some("editorFocus")),
        ("ctrl+/", "editor.action.commentLine", Some("editorTextFocus")),
        ("ctrl+space", "editor.action.triggerSuggest", Some("editorTextFocus")),
        ("ctrl+i", "editor.action.triggerSuggest", Some("editorTextFocus")),
        ("f12", "editor.action.revealDefinition", Some("editorTextFocus")),
        ("ctrl+k ctrl+i", "editor.action.showHover", Some("editorTextFocus")),
        ("alt+h", "editor.action.showHover", Some("editorTextFocus")),
        ("f2", "editor.action.rename", Some("editorTextFocus")),
        ("shift+alt+f", "editor.action.formatDocument", Some("editorTextFocus")),
        ("f8", "editor.action.marker.nextInFiles", Some("editorFocus")),
        // Explorer (`fileActions.contribution.ts`, `listCommands.ts`)
        ("f2", "renameFile", Some("filesExplorerFocus && !inputFocus")),
        ("delete", "moveFileToTrash", Some("filesExplorerFocus && !inputFocus")),
        ("shift+delete", "deleteFile", Some("filesExplorerFocus && !inputFocus")),
        ("ctrl+c", "filesExplorer.copy", Some("filesExplorerFocus && !inputFocus")),
        ("ctrl+x", "filesExplorer.cut", Some("filesExplorerFocus && !inputFocus")),
        ("ctrl+v", "filesExplorer.paste", Some("filesExplorerFocus && !inputFocus")),
        ("ctrl+k shift+enter", "workbench.action.pinEditor", None),
        ("ctrl+k enter", "workbench.action.keepEditor", None),
        ("shift+alt+r", "revealFileInOS", Some("!editorFocus")),
        ("shift+alt+c", "copyFilePath", Some("!editorFocus")),
        ("ctrl+shift+alt+c", "copyRelativeFilePath", Some("!editorFocus")),
        ("down", "list.focusDown", Some("listFocus && !inputFocus")),
        ("up", "list.focusUp", Some("listFocus && !inputFocus")),
        ("left", "list.collapse", Some("listFocus && !inputFocus")),
        ("right", "list.expand", Some("listFocus && !inputFocus")),
        ("enter", "list.select", Some("listFocus && !inputFocus")),
        ("enter", "sabicode.explorer.acceptEdit", Some("explorerEditing")),
        ("escape", "sabicode.explorer.cancelEdit", Some("explorerEditing")),
        // Tasks
        ("ctrl+shift+b", "workbench.action.tasks.build", None),
        // Debug
        ("f5", "workbench.action.debug.start", None),
        ("ctrl+f5", "workbench.action.debug.run", None),
        ("shift+f5", "workbench.action.debug.stop", Some("inDebugMode")),
        ("ctrl+shift+f5", "workbench.action.debug.restart", Some("inDebugMode")),
        ("f6", "workbench.action.debug.pause", Some("inDebugMode")),
        ("f10", "workbench.action.debug.stepOver", Some("inDebugMode")),
        ("f11", "workbench.action.debug.stepInto", Some("inDebugMode")),
        ("shift+f11", "workbench.action.debug.stepOut", Some("inDebugMode")),
        ("f9", "editor.debug.action.toggleBreakpoint", Some("editorTextFocus")),
        // Parameter hints, code actions, references (`parameterHints.ts`, `codeActionContributions.ts`, `goToCommands.ts`)
        ("ctrl+shift+space", "editor.action.triggerParameterHints", Some("editorTextFocus")),
        ("escape", "closeParameterHints", Some("editorFocus && parameterHintsVisible")),
        ("alt+down", "showNextParameterHint", Some("editorFocus && parameterHintsVisible && parameterHintsMultipleSignatures")),
        ("alt+up", "showPrevParameterHint", Some("editorFocus && parameterHintsVisible && parameterHintsMultipleSignatures")),
        ("ctrl+.", "editor.action.quickFix", Some("editorTextFocus")),
        ("ctrl+shift+r", "editor.action.refactor", Some("editorTextFocus")),
        ("shift+f12", "editor.action.goToReferences", Some("editorTextFocus")),
        ("shift+alt+f12", "references-view.findReferences", Some("editorTextFocus")),
        ("ctrl+f12", "editor.action.goToImplementation", Some("editorTextFocus")),
        ("down", "selectNextCodeAction", Some("codeActionMenuVisible")),
        ("up", "selectPrevCodeAction", Some("codeActionMenuVisible")),
        ("enter", "acceptSelectedCodeAction", Some("codeActionMenuVisible")),
        ("escape", "hideCodeActionWidget", Some("codeActionMenuVisible")),
        // Smart select, inline suggestions, call hierarchy (`smartSelect.ts`, `inlineCompletions`, `callHierarchy.contribution.ts`)
        ("shift+alt+right", "editor.action.smartSelect.expand", Some("editorTextFocus")),
        ("shift+alt+left", "editor.action.smartSelect.shrink", Some("editorTextFocus")),
        ("tab", "editor.action.inlineSuggest.commit", Some("inlineSuggestionVisible && !suggestWidgetVisible")),
        ("escape", "editor.action.inlineSuggest.hide", Some("inlineSuggestionVisible && !suggestWidgetVisible")),
        ("alt+]", "editor.action.inlineSuggest.showNext", Some("inlineSuggestionVisible")),
        ("alt+[", "editor.action.inlineSuggest.showPrevious", Some("inlineSuggestionVisible")),
        ("alt+\\", "editor.action.inlineSuggest.trigger", Some("editorTextFocus")),
        ("shift+alt+h", "editor.showCallHierarchy", Some("editorTextFocus")),
        // Suggest widget
        ("down", "selectNextSuggestion", Some("suggestWidgetVisible")),
        ("up", "selectPrevSuggestion", Some("suggestWidgetVisible")),
        ("tab", "acceptSelectedSuggestion", Some("suggestWidgetVisible")),
        ("enter", "acceptSelectedSuggestion", Some("suggestWidgetVisible")),
        // Source control
        ("ctrl+enter", "git.commit", Some("scmInputFocus")),
        // Markdown preview (`extensions/markdown-language-features`)
        ("ctrl+shift+v", "markdown.showPreview", Some("!terminalFocus")),
        ("ctrl+k v", "markdown.showPreviewToSide", None),
        // Terminal
        ("ctrl+shift+c", "workbench.action.terminal.copySelection", Some("terminalFocus")),
        // Ctrl+C copies while there is a selection and interrupts otherwise (`terminalTextSelectedInFocused`).
        ("ctrl+c", "workbench.action.terminal.copyAndClearSelection", Some("terminalFocus && terminalTextSelected")),
        ("ctrl+shift+v", "workbench.action.terminal.paste", Some("terminalFocus")),
        ("ctrl+v", "workbench.action.terminal.paste", Some("terminalFocus")),
        ("ctrl+f", "workbench.action.terminal.focusFind", Some("terminalFocus || terminalFindFocused")),
        ("escape", "workbench.action.terminal.hideFind", Some("terminalFindVisible && (terminalFocus || terminalFindFocused)")),
        ("f3", "workbench.action.terminal.findNext", Some("terminalFindVisible && (terminalFocus || terminalFindFocused)")),
        ("shift+f3", "workbench.action.terminal.findPrevious", Some("terminalFindVisible && (terminalFocus || terminalFindFocused)")),
    ];

    fn register_defaults(&self) {
        self.loading_defaults.store(true, std::sync::atomic::Ordering::Relaxed);
        for &(key, cmd, when) in Self::DEFAULT_KEYBINDINGS {
            self.add_rule(KeybindingRule {
                key: key.into(),
                command: cmd.into(),
                when: when.map(Into::into),
                args: None,
            });
        }
        self.loading_defaults.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    /// Display label of the primary binding for `command`, e.g. `"Ctrl+K Ctrl+S"`: the most recent user
    /// binding if any, otherwise the first default (like VS Code's palette, which shows Ctrl+Shift+P, not F1).
    pub fn label_for_command(&self, command: &str) -> Option<String> {
        let rules = self.rules.read();
        rules
            .iter()
            .rev()
            .find(|r| r.user && r.command == command)
            .or_else(|| rules.iter().find(|r| !r.user && r.command == command))
            .map(|r| r.chord.label())
    }

    /// Snapshot of all effective keybindings (defaults + extensions + user overrides, after `-cmd` removals).
    pub fn effective_rules(&self) -> Vec<EffectiveKeybinding> {
        self.rules
            .read()
            .iter()
            .map(|r| EffectiveKeybinding {
                key: r.chord.label(),
                key_spec: r.chord.spec(),
                command: r.command.clone(),
                when: r.when.clone(),
                is_user: r.user,
            })
            .collect()
    }

    /// Whether pressing `stroke` now would run a command or start a chord.
    pub fn is_bound(&self, stroke: &Keystroke, ctx: &ContextKeyService) -> bool {
        self.rules.read().iter().any(|r| r.chord.0.first() == Some(stroke) && ctx.matches(r.when.as_deref()))
    }

    /// True while the first stroke(s) of a multi-stroke chord have been pressed.
    pub fn has_pending_chord(&self) -> bool {
        !self.pending.read().is_empty()
    }

    /// Label of the strokes pressed so far in a pending chord (for the status bar).
    pub fn pending_chord_label(&self) -> String {
        KeyChord(self.pending.read().clone()).label()
    }

    pub fn cancel_pending_chord(&self) {
        self.pending.write().clear();
    }

    /// Drops all user rules and re-registers the defaults (used before reloading `keybindings.json`).
    pub fn reset_to_defaults(&self) {
        self.rules.write().clear();
        self.pending.write().clear();
        self.register_defaults();
    }

    pub fn add_rule(&self, rule: KeybindingRule) {
        // Removal rule (`"command": "-foo"`): like VS Code's `KeybindingResolver.handleRemovals`, it only removes
        // the default binding matching the given key (and `when`, if specified), not every binding of the command.
        if let Some(negative_cmd) = rule.command.strip_prefix('-') {
            let key_filter = KeyChord::parse(&rule.key);
            let when_filter = rule.when.as_deref().map(str::trim).filter(|w| !w.is_empty());
            self.rules.write().retain(|r| {
                let same_cmd = r.command == negative_cmd;
                let key_matches = key_filter.as_ref().is_none_or(|k| *k == r.chord);
                let when_matches =
                    when_filter.is_none_or(|w| r.when.as_deref().map(str::trim) == Some(w));
                !(same_cmd && key_matches && when_matches)
            });
            return;
        }
        if let Some(chord) = KeyChord::parse(&rule.key) {
            let user = !self.loading_defaults.load(std::sync::atomic::Ordering::Relaxed);
            self.rules.write().push(CompiledRule {
                chord,
                command: rule.command,
                when: rule.when,
                args: rule.args,
                user,
            });
        }
    }

    /// Adds extension-contributed rules (`contributes.keybindings`). They rank like defaults: after the
    /// built-ins and before user `keybindings.json` rules (`KeybindingWeight.ExternalExtension`).
    pub fn add_extension_rules(&self, rules: impl IntoIterator<Item = KeybindingRule>) {
        use std::sync::atomic::Ordering;
        let was = self.loading_defaults.swap(true, Ordering::Relaxed);
        for r in rules {
            self.add_rule(r);
        }
        self.loading_defaults.store(was, Ordering::Relaxed);
    }

    pub fn load_jsonc(&self, jsonc_str: &str) -> Result<(), serde_json::Error> {
        let rules: Vec<KeybindingRule> = parse_jsonc(jsonc_str)?;
        for r in rules {
            self.add_rule(r);
        }
        Ok(())
    }

    pub fn dispatch(&self, stroke: Keystroke, ctx: &ContextKeyService) -> KeymatchResult {
        let mut pending = self.pending.write();
        pending.push(stroke);

        let rules = self.rules.read();
        let mut exact_match: Option<(&CompiledRule, usize)> = None;
        let mut has_prefix = false;

        // Later rules override earlier rules (VS Code precedence). Keys are compared first so `when`
        // clauses are only evaluated for the handful of rules bound to this key.
        for (idx, rule) in rules.iter().enumerate() {
            let exact = rule.chord.0 == *pending;
            let prefix = !exact
                && rule.chord.0.len() > pending.len()
                && rule.chord.0[..pending.len()] == *pending;
            if !(exact || prefix) || !ctx.matches(rule.when.as_deref()) {
                continue;
            }
            if exact {
                exact_match = Some((rule, idx));
            } else {
                has_prefix = true;
            }
        }

        if let Some((matched, _)) = exact_match {
            let res = KeymatchResult::Matched {
                command: matched.command.clone(),
                args: matched.args.clone(),
            };
            pending.clear();
            return res;
        }

        if has_prefix {
            return KeymatchResult::PendingChord;
        }

        pending.clear();
        KeymatchResult::NoMatch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_and_chord_keybindings() {
        let kb = KeybindingService::new();
        let ctx = ContextKeyService::new();
        ctx.set_bool("editorTextFocus", true);

        // Single keystroke
        let save = kb.dispatch(Keystroke::parse("Ctrl+S").unwrap(), &ctx);
        assert_eq!(
            save,
            KeymatchResult::Matched {
                command: "workbench.action.files.save".into(),
                args: None
            }
        );

        // Multi-key chord: Ctrl+K -> PendingChord -> Ctrl+S -> Matched
        let step1 = kb.dispatch(Keystroke::parse("Ctrl+K").unwrap(), &ctx);
        assert_eq!(step1, KeymatchResult::PendingChord);

        let step2 = kb.dispatch(Keystroke::parse("Ctrl+S").unwrap(), &ctx);
        assert_eq!(
            step2,
            KeymatchResult::Matched {
                command: "workbench.action.openGlobalKeybindings".into(),
                args: None
            }
        );
    }

    #[test]
    fn test_plus_key_and_zoom_bindings() {
        let plus = Keystroke::parse("ctrl++").unwrap();
        assert_eq!((plus.ctrl, plus.key.as_str()), (true, "+"));
        assert_eq!(Keystroke::parse("+").unwrap().key, "+");
        assert_eq!(Keystroke::parse("ctrl+shift+=").unwrap().key, "=");
        let kb = KeybindingService::new();
        let ctx = ContextKeyService::new();
        for (key, command) in [("ctrl++", "workbench.action.zoomIn"), ("ctrl+=", "workbench.action.zoomIn"), ("ctrl+-", "workbench.action.zoomOut"), ("alt+z", "editor.action.toggleWordWrap")] {
            assert_eq!(kb.dispatch(Keystroke::parse(key).unwrap(), &ctx), KeymatchResult::Matched { command: command.into(), args: None }, "{key}");
        }
    }

    #[test]
    fn test_when_clauses_pick_context_specific_command_and_labels() {
        let kb = KeybindingService::new();
        let ctx = ContextKeyService::new();
        let esc = || Keystroke::parse("escape").unwrap();
        assert_eq!(
            kb.dispatch(esc(), &ctx),
            KeymatchResult::Matched { command: "workbench.action.focusActiveEditorGroup".into(), args: None }
        );
        ctx.set_bool("suggestWidgetVisible", true);
        assert_eq!(
            kb.dispatch(esc(), &ctx),
            KeymatchResult::Matched { command: "hideSuggestWidget".into(), args: None }
        );
        assert_eq!(kb.label_for_command("workbench.action.showCommands").as_deref(), Some("Ctrl+Shift+P"));
        assert_eq!(kb.label_for_command("workbench.action.openGlobalKeybindings").as_deref(), Some("Ctrl+K Ctrl+S"));
        // `is_bound` looks without starting a chord.
        assert!(kb.is_bound(&Keystroke::parse("ctrl+k").unwrap(), &ctx));
        assert!(!kb.is_bound(&Keystroke::parse("alt+f").unwrap(), &ctx));
        assert!(!kb.has_pending_chord());
        kb.load_jsonc(r#"[{ "key": "f1", "command": "workbench.action.quickOpen" }]"#).unwrap();
        assert_eq!(kb.label_for_command("workbench.action.quickOpen").as_deref(), Some("F1"));
    }

    #[test]
    fn test_removal_rule_only_removes_matching_key() {
        let kb = KeybindingService::new();
        let ctx = ContextKeyService::new();
        kb.load_jsonc(
            r#"[
                { "key": "ctrl+alt+s", "command": "workbench.action.files.save" },
                { "key": "ctrl+s", "command": "-workbench.action.files.save" },
            ]"#,
        )
        .unwrap();
        assert_eq!(kb.dispatch(Keystroke::parse("ctrl+s").unwrap(), &ctx), KeymatchResult::NoMatch);
        assert_eq!(
            kb.dispatch(Keystroke::parse("ctrl+alt+s").unwrap(), &ctx),
            KeymatchResult::Matched { command: "workbench.action.files.save".into(), args: None }
        );
        let eff = kb.effective_rules();
        assert!(eff.iter().any(|r| r.command == "workbench.action.files.save" && r.is_user && r.key_spec == "ctrl+alt+s"));
        assert!(!eff.iter().any(|r| r.command == "workbench.action.files.save" && r.key_spec == "ctrl+s"));
        let chord = KeyChord::parse("ctrl+k ctrl+s").unwrap();
        assert_eq!(KeyChord::parse(&chord.spec()), Some(chord));
    }
}
