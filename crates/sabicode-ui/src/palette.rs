//! Workbench palette: every color the UI paints comes from the active color theme.
//!
//! Views were ported from VS Code's CSS with Dark Modern's literal colors (`#CCCCCC`, `#2A2D2E`, ...). Instead
//! of threading the theme through every render helper, those literals are kept as *fallbacks* and resolved
//! through a theme key here: `tc(0xCCCCCC)` paints the theme's `foreground`, and only falls back to
//! `#CCCCCC` when the theme does not define the key. Dark Modern therefore renders exactly as before, while
//! SabiCode Sumi / Washi (and any VS Code theme) recolor the whole workbench. `tk(key, fallback)` names a key
//! explicitly where one literal means different things (white text on a button vs. emphasized text).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

use gpui::{Rgba, rgb, rgba};
use sabicode_theme::VsCodeTheme;

/// Dark Modern literal -> the theme color key it stands for. `sabicode.*` keys are SabiCode additions for
/// surfaces VS Code has no key for; themes without them keep the literal.
const KEYS: &[(u32, &str)] = &[
    (0xCCCCCC, "foreground"),
    (0x9D9D9D, "descriptionForeground"),
    (0xFFFFFF, "sabicode.strongForeground"),
    (0xE0E0E0, "sabicode.strongForeground"),
    (0xD4D4D4, "editor.foreground"),
    (0x2A2D2E, "list.hoverBackground"),
    (0x37373D, "list.inactiveSelectionBackground"),
    (0x04395E, "list.activeSelectionBackground"),
    (0x868686, "activityBar.inactiveForeground"),
    (0x0078D4, "focusBorder"),
    (0x026EC1, "button.hoverBackground"),
    (0x313131, "input.background"),
    (0x3C3C3C, "input.border"),
    (0x2B2B2B, "panel.border"),
    (0x202020, "editorWidget.background"),
    (0x252526, "editorSuggestWidget.background"),
    (0x454545, "editorWidget.border"),
    (0x6E7681, "editorLineNumber.foreground"),
    (0x6E6E6E, "disabledForeground"),
    (0x4D4D4D, "badge.background"),
    (0x616161, "badge.background"),
    (0xFFCC00, "editorLightBulb.foreground"),
    (0xCCA700, "editorWarning.foreground"),
    (0x3794FF, "editorInfo.foreground"),
    (0xE51400, "debugIcon.breakpointForeground"),
    (0x848484, "debugIcon.breakpointDisabledForeground"),
    (0x75BEFF, "debugIcon.continueForeground"),
    (0xC586C0, "debugTokenExpression.name"),
    (0xCE9178, "debugTokenExpression.string"),
    (0x4E94CE, "textLink.foreground"),
    (0xDCDCAA, "sabicode.functionForeground"),
    (0x4EC9B0, "sabicode.messageForeground"),
    (0xAEAFAD, "editorCursor.foreground"),
    (0x4B4B1F, "editor.stackFrameHighlightBackground"),
    (0x262626, "editor.lineHighlightBackground"),
    (0x3B3B3B, "sabicode.minimapLine"),
    (0x242424, "commandCenter.background"),
    (0x2A2A2A, "commandCenter.activeBackground"),
    (0x4B4B4B, "commandCenter.activeBorder"),
    (0x1F1F1F, "editor.background"),
    (0x181818, "sideBar.background"),
    // `rgba` literals (alpha in the low byte).
    (0xFFFFFF12, "toolbar.hoverBackground"),
    (0xFFFFFF14, "toolbar.hoverBackground"),
    (0xFFFFFF18, "toolbar.hoverBackground"),
    (0xFFFFFF1A, "toolbar.hoverBackground"),
    (0xFFFFFF1F, "toolbar.activeBackground"),
    (0x8080802B, "keybindingLabel.background"),
    (0x33333399, "keybindingLabel.border"),
    (0xCCCCCC99, "descriptionForeground"),
    (0x9E6A0366, "editor.findMatchHighlightBackground"),
];

#[derive(Default)]
struct Palette {
    /// Theme colors by key (`tk`).
    by_key: HashMap<String, Rgba>,
    /// Dark Modern literal -> theme color, resolved once per theme (`tc` / `tca` run hundreds of times a frame).
    by_literal: HashMap<u32, Rgba>,
}

static COLORS: LazyLock<RwLock<Arc<Palette>>> = LazyLock::new(Default::default);

/// Installs `theme` as the palette `tc` / `tk` resolve against. Called whenever the color theme changes.
pub fn set_theme(theme: &VsCodeTheme) {
    let by_key: HashMap<String, Rgba> = theme
        .colors
        .iter()
        .map(|(k, c)| (k.clone(), rgba(c.to_u32())))
        .collect();
    let by_literal = KEYS
        .iter()
        .filter_map(|(hex, key)| by_key.get(*key).map(|c| (*hex, *c)))
        .collect();
    if let Ok(mut w) = COLORS.write() {
        *w = Arc::new(Palette { by_key, by_literal });
    }
}

fn lookup(key: &str) -> Option<Rgba> {
    COLORS.read().ok()?.by_key.get(key).copied()
}

fn lookup_literal(hex: u32) -> Option<Rgba> {
    COLORS.read().ok()?.by_literal.get(&hex).copied()
}

/// The theme color for `key`, or the `0xRRGGBB` fallback.
pub fn tk(key: &str, fallback: u32) -> Rgba {
    lookup(key).unwrap_or_else(|| rgb(fallback))
}

/// Theme color standing in for the Dark Modern literal `0xRRGGBB`.
pub fn tc(hex: u32) -> Rgba {
    lookup_literal(hex).unwrap_or_else(|| rgb(hex))
}

/// Theme color standing in for the Dark Modern literal `0xRRGGBBAA`.
pub fn tca(hex: u32) -> Rgba {
    lookup_literal(hex).unwrap_or_else(|| rgba(hex))
}

const ANSI_KEYS: [&str; 16] = [
    "terminal.ansiBlack", "terminal.ansiRed", "terminal.ansiGreen", "terminal.ansiYellow",
    "terminal.ansiBlue", "terminal.ansiMagenta", "terminal.ansiCyan", "terminal.ansiWhite",
    "terminal.ansiBrightBlack", "terminal.ansiBrightRed", "terminal.ansiBrightGreen", "terminal.ansiBrightYellow",
    "terminal.ansiBrightBlue", "terminal.ansiBrightMagenta", "terminal.ansiBrightCyan", "terminal.ansiBrightWhite",
];

/// The terminal emulator resolves colors against VS Code's dark ANSI palette; this maps those (and the
/// default foreground/background) to the theme's `terminal.*` colors, like xterm.js's theme does.
pub fn terminal_color(c: sabicode_theme::Rgba) -> sabicode_theme::Rgba {
    let key = if c == sabicode_terminal::DEFAULT_TERMINAL_FG {
        Some("terminal.foreground")
    } else if c == sabicode_terminal::DEFAULT_TERMINAL_BG {
        Some("terminal.background")
    } else {
        sabicode_terminal::VSCODE_DARK_ANSI_PALETTE.iter().position(|p| *p == c).map(|i| ANSI_KEYS[i])
    };
    key.and_then(lookup).map(to_theme_rgba).unwrap_or(c)
}

/// `terminalCursor.foreground` (block cursor background), xterm.js's `#AEAFAD` otherwise.
pub fn terminal_cursor() -> sabicode_theme::Rgba {
    lookup("terminalCursor.foreground")
        .map(to_theme_rgba)
        .unwrap_or(sabicode_theme::Rgba::new(0xAE, 0xAF, 0xAD, 0xFF))
}

fn to_theme_rgba(r: Rgba) -> sabicode_theme::Rgba {
    let u = |v: f32| (v * 255.0).round() as u8;
    sabicode_theme::Rgba::new(u(r.r), u(r.g), u(r.b), u(r.a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_fall_back_and_theme_keys_win() {
        set_theme(&VsCodeTheme::dark_modern_default());
        assert_eq!(tc(0x123456), rgb(0x123456));
        let mut theme = VsCodeTheme::dark_modern_default();
        theme.colors.insert("foreground".into(), sabicode_theme::Rgba::from_hex("#EDE6DA").unwrap());
        set_theme(&theme);
        assert_eq!(tc(0xCCCCCC), rgb(0xEDE6DA));
        assert_eq!(tk("foreground", 0), rgb(0xEDE6DA));
    }
}
