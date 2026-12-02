//! Integrated Terminal (`crates/sabicode-terminal`).
//!
//! Rust counterpart of `reference/vscode/src/vs/platform/terminal` (pty host) and
//! `src/vs/workbench/contrib/terminal` (xterm.js front-end):
//! - Real pseudo-terminals via `portable-pty` (ConPTY on Windows, `openpty` on Unix): the shell runs
//!   interactively, so prompts, `python`, `vim`, `htop`, `git commit` editors, Ctrl+C etc. all work.
//! - Full VT100/xterm screen emulation via `vt100` (cursor movement, alternate screen, scrollback,
//!   16/256/truecolor, bold/italic/inverse), rendered as styled rows.
//! - xterm-compatible key encoding (`encode_key`), including application-cursor mode and Ctrl/Alt combos.
//! - VS Code's Dark Modern ANSI palette (`terminalColorRegistry.ts`).

use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use sabicode_theme::Rgba;
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::Mutex;
use std::thread;

/// Port of `ansiColorMap` dark defaults from `reference/vscode/src/vs/workbench/contrib/terminal/common/terminalColorRegistry.ts`.
pub const VSCODE_DARK_ANSI_PALETTE: [Rgba; 16] = [
    Rgba::new(0x00, 0x00, 0x00, 0xFF), // 0: terminal.ansiBlack (#000000)
    Rgba::new(0xCD, 0x31, 0x31, 0xFF), // 1: terminal.ansiRed (#cd3131)
    Rgba::new(0x0D, 0xBC, 0x79, 0xFF), // 2: terminal.ansiGreen (#0DBC79)
    Rgba::new(0xE5, 0xE5, 0x10, 0xFF), // 3: terminal.ansiYellow (#e5e510)
    Rgba::new(0x24, 0x72, 0xC8, 0xFF), // 4: terminal.ansiBlue (#2472c8)
    Rgba::new(0xBC, 0x3F, 0xBC, 0xFF), // 5: terminal.ansiMagenta (#bc3fbc)
    Rgba::new(0x11, 0xA8, 0xCD, 0xFF), // 6: terminal.ansiCyan (#11a8cd)
    Rgba::new(0xE5, 0xE5, 0xE5, 0xFF), // 7: terminal.ansiWhite (#e5e5e5)
    Rgba::new(0x66, 0x66, 0x66, 0xFF), // 8: terminal.ansiBrightBlack (#666666)
    Rgba::new(0xF1, 0x4C, 0x4C, 0xFF), // 9: terminal.ansiBrightRed (#f14c4c)
    Rgba::new(0x23, 0xD1, 0x8B, 0xFF), // 10: terminal.ansiBrightGreen (#23d18b)
    Rgba::new(0xF5, 0xF5, 0x43, 0xFF), // 11: terminal.ansiBrightYellow (#f5f543)
    Rgba::new(0x3B, 0x8E, 0xEA, 0xFF), // 12: terminal.ansiBrightBlue (#3b8eea)
    Rgba::new(0xD6, 0x70, 0xD6, 0xFF), // 13: terminal.ansiBrightMagenta (#d670d6)
    Rgba::new(0x29, 0xB8, 0xDB, 0xFF), // 14: terminal.ansiBrightCyan (#29b8db)
    Rgba::new(0xE5, 0xE5, 0xE5, 0xFF), // 15: terminal.ansiBrightWhite (#e5e5e5)
];

pub const DEFAULT_TERMINAL_FG: Rgba = Rgba::new(0xCC, 0xCC, 0xCC, 0xFF);
pub const DEFAULT_TERMINAL_BG: Rgba = Rgba::new(0x18, 0x18, 0x18, 0xFF);

/// Scrollback rows kept per terminal (VS Code's `terminal.integrated.scrollback` default is 1000).
pub const SCROLLBACK_LINES: usize = 5000;

/// xterm 256-color palette: 0–15 theme colors, 16–231 the 6×6×6 cube, 232–255 the grayscale ramp
/// (same table as xterm.js, which VS Code's terminal uses).
pub fn xterm_256_color(n: u16) -> Rgba {
    match n {
        0..=15 => VSCODE_DARK_ANSI_PALETTE[n as usize],
        16..=231 => {
            let i = n - 16;
            let level = |v: u16| if v == 0 { 0 } else { (v * 40 + 55) as u8 };
            Rgba::new(level(i / 36), level((i / 6) % 6), level(i % 6), 0xFF)
        }
        232..=255 => {
            let g = (8 + (n - 232) * 10) as u8;
            Rgba::new(g, g, g, 0xFF)
        }
        _ => DEFAULT_TERMINAL_FG,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellProfile {
    PowerShell,
    PwshCore,
    CommandPrompt,
    GitBash,
    Wsl,
    PosixSh,
    Zsh,
    Fish,
}

fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(windows)]
fn git_bash_path() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\Program Files\Git\bin\bash.exe"),
        PathBuf::from(r"C:\Program Files (x86)\Git\bin\bash.exe"),
    ];
    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local).join(r"Programs\Git\bin\bash.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(git) = find_in_path("git.exe")
        && let Some(root) = git.parent().and_then(Path::parent)
    {
        let p = root.join(r"bin\bash.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

impl ShellProfile {
    pub fn default_for_os() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::PosixSh
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::PwshCore => "pwsh",
            Self::CommandPrompt => "cmd",
            Self::GitBash => "git-bash",
            Self::Wsl => "wsl",
            Self::PosixSh => "posix",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "powershell" => Some(Self::PowerShell),
            "pwsh" => Some(Self::PwshCore),
            "cmd" => Some(Self::CommandPrompt),
            "git-bash" => Some(Self::GitBash),
            "wsl" => Some(Self::Wsl),
            "posix" => Some(Self::PosixSh),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    /// Probes the host machine for installed shells (VS Code's Terminal Profile Picker).
    pub fn available_profiles() -> Vec<Self> {
        #[cfg(windows)]
        {
            let mut profiles = Vec::new();
            if find_in_path("pwsh.exe").is_some() {
                profiles.push(Self::PwshCore);
            }
            profiles.push(Self::PowerShell);
            profiles.push(Self::CommandPrompt);
            if git_bash_path().is_some() {
                profiles.push(Self::GitBash);
            }
            if find_in_path("wsl.exe").is_some() || Path::new(r"C:\Windows\System32\wsl.exe").is_file() {
                profiles.push(Self::Wsl);
            }
            profiles
        }
        #[cfg(not(windows))]
        {
            let mut profiles = vec![Self::PosixSh];
            if find_in_path("zsh").is_some() {
                profiles.push(Self::Zsh);
            }
            if find_in_path("fish").is_some() {
                profiles.push(Self::Fish);
            }
            profiles
        }
    }

    pub const fn short_name(self) -> &'static str {
        match self {
            Self::PowerShell | Self::PwshCore => "pwsh",
            Self::CommandPrompt => "cmd",
            Self::GitBash | Self::PosixSh => "bash",
            Self::Wsl => "wsl",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }

    /// The shell's process name, the default terminal title (`terminal.integrated.tabs.title: ${process}`):
    /// `powershell`, `pwsh`, `cmd`, `bash`, `wsl`, or the name of `$SHELL`.
    pub fn process_name(self) -> String {
        match self {
            Self::PowerShell => "powershell".into(),
            Self::PwshCore => "pwsh".into(),
            Self::CommandPrompt => "cmd".into(),
            Self::GitBash => "bash".into(),
            Self::Wsl => "wsl".into(),
            Self::Zsh => "zsh".into(),
            Self::Fish => "fish".into(),
            Self::PosixSh => std::env::var("SHELL")
                .ok()
                .and_then(|s| Path::new(&s).file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "bash".into()),
        }
    }

    pub const fn display_title(self) -> &'static str {
        match self {
            Self::PowerShell => "Windows PowerShell",
            Self::PwshCore => "PowerShell",
            Self::CommandPrompt => "Command Prompt",
            Self::GitBash => "Git Bash",
            Self::Wsl => "WSL",
            Self::PosixSh => "Default Shell",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }

    pub fn detail(self) -> String {
        match self {
            Self::PowerShell => "powershell.exe".into(),
            Self::PwshCore => find_in_path("pwsh.exe")
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "pwsh.exe".into()),
            Self::CommandPrompt => "cmd.exe".into(),
            Self::GitBash => {
                #[cfg(windows)]
                {
                    git_bash_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "bash.exe".into())
                }
                #[cfg(not(windows))]
                {
                    "bash".into()
                }
            }
            Self::Wsl => "wsl.exe".into(),
            Self::PosixSh => std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".into()),
            Self::Zsh => "zsh".into(),
            Self::Fish => "fish".into(),
        }
    }

    /// Shell executable + arguments (VS Code's default terminal profiles).
    fn command(self) -> CommandBuilder {
        match self {
            Self::PowerShell => {
                let mut c = CommandBuilder::new("powershell.exe");
                c.arg("-NoLogo");
                c
            }
            Self::PwshCore => {
                let mut c = CommandBuilder::new("pwsh.exe");
                c.arg("-NoLogo");
                c
            }
            Self::CommandPrompt => CommandBuilder::new("cmd.exe"),
            Self::GitBash => {
                #[cfg(windows)]
                let exe = git_bash_path()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "bash.exe".into());
                #[cfg(not(windows))]
                let exe = "/bin/bash".to_string();
                let mut c = CommandBuilder::new(exe);
                c.arg("--login");
                c.arg("-i");
                c
            }
            Self::Wsl => CommandBuilder::new("wsl.exe"),
            Self::PosixSh => {
                let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
                let mut c = CommandBuilder::new(shell);
                c.arg("-l");
                c
            }
            Self::Zsh => {
                let mut c = CommandBuilder::new("zsh");
                c.arg("-l");
                c
            }
            Self::Fish => {
                let mut c = CommandBuilder::new("fish");
                c.arg("-l");
                c
            }
        }
    }
}

/// Clickable link resolved from a terminal row (Ctrl+Click in the integrated terminal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalLinkKind {
    Url(String),
    /// 1-based `line` and `col` matching compiler / stack-trace output.
    File { path: String, line: usize, col: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLink {
    pub kind: TerminalLinkKind,
    /// Character column range on the visible row.
    pub col_start: usize,
    pub col_end: usize,
}

/// A search match inside the terminal's scrollback + live screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalFindMatch {
    /// Distance in rows from the bottom of the live screen (`0` = last live row).
    pub rows_from_bottom: usize,
    /// Character column range within the row.
    pub col_start: usize,
    pub col_end: usize,
}

fn is_url_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '"' | '\'' | '<' | '>' | '`' | '{' | '}')
}

fn trim_url_trailing(s: &str) -> &str {
    let mut end = s.len();
    let bytes = s.as_bytes();
    while end > 0 {
        let ch = bytes[end - 1] as char;
        let strip = match ch {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => s[..end].bytes().filter(|&b| b == b')').count() > s[..end].bytes().filter(|&b| b == b'(').count(),
            ']' => s[..end].bytes().filter(|&b| b == b']').count() > s[..end].bytes().filter(|&b| b == b'[').count(),
            _ => false,
        };
        if strip {
            end -= 1;
        } else {
            break;
        }
    }
    &s[..end]
}

fn looks_like_file_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with("http://") || path.starts_with("https://") {
        return false;
    }
    if path.contains('/') || path.contains('\\') {
        return true;
    }
    if let Some((_, ext)) = path.rsplit_once('.') {
        !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric())
    } else {
        false
    }
}

/// Parses `path:line`, `path:line:col`, or `path(line,col)` / `path(line)`.
fn parse_file_location_token(token: &str) -> Option<(String, usize, usize)> {
    // 1. TypeScript / MSBuild: `src/app.ts(42,10)` or `src\foo.cs(12)`
    if token.ends_with(')')
        && let Some(open) = token.rfind('(')
    {
        let path_part = &token[..open];
        let inner = &token[open + 1..token.len() - 1];
        if looks_like_file_path(path_part) {
            let mut parts = inner.split(',');
            if let Some(l) = parts.next().and_then(|s| s.trim().parse::<usize>().ok())
                && l > 0
            {
                let c = parts.next().and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(1).max(1);
                if parts.next().is_none() {
                    return Some((path_part.to_string(), l, c));
                }
            }
        }
    }

    // 2. Cargo / Rust / GCC / Go / ESLint: `crates/sabicode-ui/src/lib.rs:440:12` or `C:\src\main.rs:10`
    // Split trailing numeric `:N` segments while preserving Windows `C:` drive letters.
    let mut base = token;
    let mut nums: Vec<usize> = Vec::new();
    while nums.len() < 2 {
        let Some(colon) = base.rfind(':') else { break };
        // Never split a Windows drive prefix like `C:`.
        if colon == 1 && base.as_bytes()[0].is_ascii_alphabetic() {
            break;
        }
        let tail = &base[colon + 1..];
        if let Ok(n) = tail.parse::<usize>()
            && n > 0
        {
            nums.push(n);
            base = &base[..colon];
        } else {
            break;
        }
    }
    if !nums.is_empty() && looks_like_file_path(base) {
        let (line, col) = if nums.len() == 2 {
            (nums[1], nums[0])
        } else {
            (nums[0], 1)
        };
        return Some((base.to_string(), line, col));
    }
    None
}

/// Detects a clickable URL or `file:line[:col]` link under character column `col` on a terminal row.
pub fn detect_terminal_link(row_text: &str, col: usize) -> Option<TerminalLink> {
    let char_starts: Vec<(usize, char)> = row_text.char_indices().collect();
    if col >= char_starts.len() {
        return None;
    }

    // 1. Python traceback: `File "path/to/file.py", line 42`
    if let Some(pos) = row_text.find("File \"") {
        let after_quote = pos + 6;
        if let Some(end_quote_rel) = row_text[after_quote..].find('"') {
            let path = &row_text[after_quote..after_quote + end_quote_rel];
            let after_path = after_quote + end_quote_rel + 1;
            if let Some(rest) = row_text[after_path..].strip_prefix(", line ") {
                let digits_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if digits_len > 0
                    && let Ok(line) = rest[..digits_len].parse::<usize>()
                    && line > 0
                {
                    let byte_start = after_quote;
                    let byte_end = after_path + ", line ".len() + digits_len;
                    let col_start = row_text[..byte_start].chars().count();
                    let col_end = row_text[..byte_end].chars().count();
                    if col >= col_start && col < col_end {
                        return Some(TerminalLink {
                            kind: TerminalLinkKind::File {
                                path: path.to_string(),
                                line,
                                col: 1,
                            },
                            col_start,
                            col_end,
                        });
                    }
                }
            }
        }
    }

    // 2. HTTP / HTTPS URLs
    let mut search_from = 0usize;
    while search_from < row_text.len() {
        let next_http = row_text[search_from..].find("http://").map(|i| search_from + i);
        let next_https = row_text[search_from..].find("https://").map(|i| search_from + i);
        let Some(start_b) = (match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }) else {
            break;
        };
        let mut end_b = start_b;
        for (rel, ch) in row_text[start_b..].char_indices() {
            if !is_url_char(ch) {
                break;
            }
            end_b = start_b + rel + ch.len_utf8();
        }
        let trimmed = trim_url_trailing(&row_text[start_b..end_b]);
        let trimmed_end_b = start_b + trimmed.len();
        let col_start = row_text[..start_b].chars().count();
        let col_end = row_text[..trimmed_end_b].chars().count();
        if col >= col_start && col < col_end && trimmed.len() > 8 {
            return Some(TerminalLink {
                kind: TerminalLinkKind::Url(trimmed.to_string()),
                col_start,
                col_end,
            });
        }
        search_from = end_b.max(start_b + 1);
    }

    // 3. Token-based file:line[:col] / file(line,col) detection
    let mut tok_start = col;
    while tok_start > 0 && !char_starts[tok_start - 1].1.is_whitespace() {
        tok_start -= 1;
    }
    let mut tok_end = col;
    while tok_end < char_starts.len() && !char_starts[tok_end].1.is_whitespace() {
        tok_end += 1;
    }
    // Strip wrapping punctuation around the token while preserving `(line,col)` at the end.
    while tok_start < tok_end && matches!(char_starts[tok_start].1, '(' | '[' | '<' | '\'' | '"' | '`' | '{') {
        tok_start += 1;
    }
    while tok_end > tok_start {
        let last = char_starts[tok_end - 1].1;
        let strip = matches!(last, ',' | ';' | '\'' | '"' | '`' | ']' | '>' | '}' | ':')
            || (last == ')' && {
                let slice_s = char_starts[tok_start].0;
                let slice_e = if tok_end < char_starts.len() { char_starts[tok_end].0 } else { row_text.len() };
                let s = &row_text[slice_s..slice_e];
                s.bytes().filter(|&b| b == b')').count() > s.bytes().filter(|&b| b == b'(').count()
            });
        if strip {
            tok_end -= 1;
        } else {
            break;
        }
    }
    if tok_start < tok_end && col >= tok_start && col < tok_end {
        let start_b = char_starts[tok_start].0;
        let end_b = if tok_end < char_starts.len() { char_starts[tok_end].0 } else { row_text.len() };
        let token = &row_text[start_b..end_b];
        if let Some((path, line, c)) = parse_file_location_token(token) {
            return Some(TerminalLink {
                kind: TerminalLinkKind::File { path, line, col: c },
                col_start: tok_start,
                col_end: tok_end,
            });
        }
    }
    None
}

/// Terminal output → plain lines for problem matching, like VS Code's task `LineDecoder` (lines end at
/// `\r\n`, `\r` or `\n`) + `removeAnsiEscapeCodes`. ConPTY repaints with cursor-positioning sequences
/// instead of newlines, so `CSI … H` / `f` / `E` also end a line.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    let newline = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    while let Some(c) = it.next() {
        match c {
            '\x1b' => match it.next() {
                Some('[') => {
                    for n in it.by_ref() {
                        if ('@'..='~').contains(&n) {
                            if matches!(n, 'H' | 'f' | 'E') {
                                newline(&mut out);
                            }
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(n) = it.next() {
                        if n == '\x07' {
                            break;
                        }
                        if n == '\x1b' && it.peek() == Some(&'\\') {
                            it.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {
                if it.peek() != Some(&'\n') {
                    newline(&mut out);
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod strip_tests {
    use super::strip_ansi;

    #[test]
    fn test_progress_bar_and_cursor_moves_end_lines() {
        let raw = "    Building [      ] 0/1: x(bin)\r\x1b[Kerror[E0425]: oops\r\n --> src\\main.rs:3:25\r\n  not found\x1b[19;1HFor more\x1b[31m!\x1b[0m\n";
        assert_eq!(strip_ansi(raw), "    Building [      ] 0/1: x(bin)\nerror[E0425]: oops\n --> src\\main.rs:3:25\n  not found\nFor more!\n");
    }
}

/// Launch options of an extension-created terminal (`TerminalOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomLaunch {
    pub name: Option<String>,
    /// `shellPath`; `None` = the default shell.
    pub program: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalSpan {
    pub text: String,
    pub fg: Rgba,
    /// `None` = default terminal background.
    pub bg: Option<Rgba>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLine {
    pub spans: Vec<TerminalSpan>,
    /// Column of the cursor if it is on this row and visible (for drawing the caret).
    pub cursor_col: Option<usize>,
}

impl TerminalLine {
    pub fn plain(text: impl Into<String>, fg: Rgba) -> Self {
        Self {
            spans: vec![TerminalSpan {
                text: text.into(),
                fg,
                bg: None,
                bold: false,
                italic: false,
                underline: false,
            }],
            cursor_col: None,
        }
    }

    pub fn from_ansi(raw: &str) -> Self {
        Self {
            spans: parse_ansi_line(raw),
            cursor_col: None,
        }
    }

    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}

/// Parses a single line containing ANSI SGR escapes (`\x1b[...m`) into styled spans.
/// Used for non-PTY output such as the Output panel / task logs.
pub fn parse_ansi_line(raw: &str) -> Vec<TerminalSpan> {
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(1).expect("1 > 0"),
        NonZeroU16::new(raw.chars().count().clamp(1, u16::MAX as usize) as u16).expect("> 0"),
        0,
    );
    parser.process(raw.replace(['\r', '\n'], "").as_bytes());
    let line = row_spans(parser.screen(), 0, None);
    if line.spans.is_empty() {
        TerminalLine::plain("", DEFAULT_TERMINAL_FG).spans
    } else {
        line.spans
    }
}

fn vt_color(c: vt100::Color, default: Option<Rgba>) -> Option<Rgba> {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => Some(xterm_256_color(u16::from(i))),
        vt100::Color::Rgb(r, g, b) => Some(Rgba::new(r, g, b, 0xFF)),
    }
}

/// Converts one screen row into styled spans (trailing blank cells trimmed, cursor column reported).
fn row_spans(screen: &vt100::Screen, row: u16, cursor: Option<(u16, u16)>) -> TerminalLine {
    let (_, cols) = screen.size();
    let cols = cols.get();
    let mut spans: Vec<TerminalSpan> = Vec::new();
    // Last column with visible content or a non-default background, so trailing padding isn't rendered.
    let mut last_used = 0;
    for col in 0..cols {
        if let Some(cell) = screen.cell(row, col)
            && (cell.has_contents() || cell.bgcolor() != vt100::Color::Default || cell.inverse())
        {
            last_used = col + 1;
        }
    }
    let cursor_col = cursor.and_then(|(r, c)| (r == row).then_some(c));
    let limit = last_used.max(cursor_col.map_or(0, |c| c + 1)).min(cols);
    let mut col = 0;
    while col < limit {
        let Some(cell) = screen.cell(row, col) else { break };
        col += 1;
        if cell.is_wide_continuation() {
            continue;
        }
        let mut fg = vt_color(cell.fgcolor(), Some(DEFAULT_TERMINAL_FG)).unwrap_or(DEFAULT_TERMINAL_FG);
        let mut bg = vt_color(cell.bgcolor(), None);
        // xterm.js `drawBoldTextInBrightColors` (VS Code default): bold + ANSI 0-7 -> bright variant.
        if cell.bold()
            && let vt100::Color::Idx(i) = cell.fgcolor()
            && i < 8
        {
            fg = VSCODE_DARK_ANSI_PALETTE[usize::from(i) + 8];
        }
        if cell.inverse() {
            let new_bg = Some(fg);
            fg = bg.unwrap_or(DEFAULT_TERMINAL_BG);
            bg = new_bg;
        }
        let text = if cell.has_contents() { cell.contents() } else { " " };
        let (bold, italic, underline) = (cell.bold(), cell.italic(), cell.underline());
        if let Some(last) = spans.last_mut()
            && last.fg == fg
            && last.bg == bg
            && last.bold == bold
            && last.italic == italic
            && last.underline == underline
        {
            last.text.push_str(text);
            continue;
        }
        spans.push(TerminalSpan {
            text: text.to_string(),
            fg,
            bg,
            bold,
            italic,
            underline,
        });
    }
    TerminalLine {
        spans,
        cursor_col: cursor_col.map(usize::from),
    }
}

/// Encodes a key press the way xterm does, for writing to the PTY. `key` uses GPUI/VS Code key names
/// (`enter`, `up`, `f5`, `a`, ...); `key_char` is the produced text (with Shift applied), if any.
/// Returns `None` for keys that produce no input (bare modifiers).
pub fn encode_key(
    key: &str,
    key_char: Option<&str>,
    ctrl: bool,
    alt: bool,
    shift: bool,
    application_cursor: bool,
) -> Option<Vec<u8>> {
    // xterm modifier parameter: 1 + shift(1) + alt(2) + ctrl(4)
    let modifier = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let csi_letter = |letter: char| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[1;{modifier}{letter}").into_bytes()
        } else if application_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let csi_tilde = |code: u8| -> Vec<u8> {
        if modifier > 1 {
            format!("\x1b[{code};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let bytes = match key {
        "enter" => {
            if alt {
                b"\x1b\r".to_vec()
            } else {
                b"\r".to_vec()
            }
        }
        "backspace" => {
            let b = if ctrl { 0x08 } else { 0x7f };
            if alt { vec![0x1b, b] } else { vec![b] }
        }
        "tab" => {
            if shift {
                b"\x1b[Z".to_vec()
            } else {
                b"\t".to_vec()
            }
        }
        "escape" => b"\x1b".to_vec(),
        "space" if ctrl => vec![0x00],
        "up" => csi_letter('A'),
        "down" => csi_letter('B'),
        "right" => csi_letter('C'),
        "left" => csi_letter('D'),
        "home" => csi_letter('H'),
        "end" => csi_letter('F'),
        "insert" => csi_tilde(2),
        "delete" => csi_tilde(3),
        "pageup" => csi_tilde(5),
        "pagedown" => csi_tilde(6),
        "f1" | "f2" | "f3" | "f4" => {
            let letter = ['P', 'Q', 'R', 'S'][usize::from(key.as_bytes()[1] - b'1')];
            if modifier > 1 {
                format!("\x1b[1;{modifier}{letter}").into_bytes()
            } else {
                format!("\x1bO{letter}").into_bytes()
            }
        }
        k if k.len() >= 2 && k.starts_with('f') && k[1..].parse::<u8>().is_ok() => {
            let n: u8 = k[1..].parse().ok()?;
            let code = match n {
                5 => 15,
                6 => 17,
                7 => 18,
                8 => 19,
                9 => 20,
                10 => 21,
                11 => 23,
                12 => 24,
                _ => return None,
            };
            csi_tilde(code)
        }
        _ => {
            if ctrl {
                // Ctrl+letter -> C0 control code; a few punctuation keys map like xterm.
                let k = key.chars().next()?;
                let code = match k.to_ascii_lowercase() {
                    c @ 'a'..='z' => c as u8 - b'a' + 1,
                    '@' | '2' | ' ' => 0x00,
                    '[' | '3' => 0x1b,
                    '\\' | '4' => 0x1c,
                    ']' | '5' => 0x1d,
                    '^' | '6' => 0x1e,
                    '_' | '-' | '7' | '/' => 0x1f,
                    '8' => 0x7f,
                    _ => return None,
                };
                if alt { vec![0x1b, code] } else { vec![code] }
            } else {
                let text = key_char.filter(|t| !t.is_empty())?;
                let mut v = Vec::with_capacity(text.len() + 1);
                if alt {
                    v.push(0x1b);
                }
                v.extend_from_slice(text.as_bytes());
                v
            }
        }
    };
    Some(bytes)
}

/// Answers terminal queries the way xterm does. ConPTY in particular sends a Device Status Report
/// (`ESC[6n`) at startup and blocks until the terminal replies with the cursor position.
#[derive(Default)]
struct TermCallbacks {
    replies: Vec<u8>,
    title: Option<String>,
}

impl vt100::Callbacks for TermCallbacks {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            // DSR: cursor position report.
            (None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                self.replies
                    .extend_from_slice(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
            }
            // DSR: operating status -> OK.
            (None, 'n', 5) => self.replies.extend_from_slice(b"\x1b[0n"),
            // Primary device attributes: VT100 with advanced video option.
            (None, 'c', 0) => self.replies.extend_from_slice(b"\x1b[?1;2c"),
            // Secondary device attributes.
            (Some(b'>'), 'c', 0) => self.replies.extend_from_slice(b"\x1b[>0;276;0c"),
            _ => {}
        }
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = Some(String::from_utf8_lossy(title).into_owned());
    }
}

/// The running pseudo-terminal behind a session.
struct Pty {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn portable_pty::Child + Send + Sync>>,
    output: Mutex<Receiver<Vec<u8>>>,
}

impl Drop for Pty {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
        }
    }
}

pub struct TerminalSession {
    pub id: usize,
    pub profile: ShellProfile,
    pub title: String,
    pub cwd: PathBuf,
    parser: vt100::Parser<TermCallbacks>,
    pty: Option<Pty>,
    rows: u16,
    cols: u16,
    /// Exit code once the shell process has exited.
    pub exit_code: Option<u32>,
    /// Error shown instead of a terminal when the shell could not be started.
    pub spawn_error: Option<String>,
    /// Custom program / name / env for extension-created terminals.
    launch: Option<CustomLaunch>,
    /// Plain-text copy of the output (ANSI stripped) for task problem matchers; `None` = not captured.
    pub capture: Option<String>,
    /// Mouse selection on the visible screen: anchor and head as `(row, column)` cell boundaries. New
    /// output, input, scrolling and resizing clear it (the cells it covered no longer hold that text).
    selection: Option<((u16, u16), (u16, u16))>,
}

/// `terminal.integrated.wordSeparators`: characters that end a word for double-click selection.
const WORD_SEPARATORS: &str = " ()[]{}',\"`\u{2500}\u{2018}\u{2019}\u{201C}\u{201D}|";

impl TerminalSession {
    pub fn new(id: usize, profile: ShellProfile, cwd: PathBuf) -> Self {
        Self::with_size(id, profile, cwd, 24, 100)
    }

    pub fn with_size(id: usize, profile: ShellProfile, cwd: PathBuf, rows: u16, cols: u16) -> Self {
        Self::with_launch(id, profile, cwd, rows, cols, None)
    }

    /// Like [`Self::with_size`], optionally running a specific program (`vscode.window.createTerminal`
    /// with `shellPath` / `shellArgs` / `env`) instead of the profile's shell.
    pub fn with_launch(id: usize, profile: ShellProfile, cwd: PathBuf, rows: u16, cols: u16, launch: Option<CustomLaunch>) -> Self {
        let rows = rows.max(2);
        let cols = cols.max(10);
        let mut session = Self {
            id,
            profile,
            title: profile.process_name(),
            cwd,
            parser: vt100::Parser::new_with_callbacks(
                NonZeroU16::new(rows).expect("rows > 0"),
                NonZeroU16::new(cols).expect("cols > 0"),
                SCROLLBACK_LINES,
                TermCallbacks::default(),
            ),
            pty: None,
            rows,
            cols,
            exit_code: None,
            spawn_error: None,
            launch,
            capture: None,
            selection: None,
        };
        if let Some(name) = session.launch.as_ref().and_then(|l| l.name.clone()) {
            session.title = name;
        }
        if let Err(e) = session.spawn() {
            session.spawn_error = Some(e.to_string());
            let msg = format!("\x1b[31mThe terminal process failed to launch: {e}\x1b[0m\r\n");
            session.parser.process(msg.as_bytes());
        }
        session
    }

    fn spawn(&mut self) -> anyhow_like::Result<()> {
        // Child processes inherit the "ignore Ctrl+C" console flag. If whoever launched SabiCode set it
        // (shells, IDEs and cargo often do), Ctrl+C would never reach programs in the terminal.
        #[cfg(windows)]
        // SAFETY: plain Win32 call with a null handler; it only toggles this process's Ctrl+C flag.
        unsafe {
            windows_sys::Win32::System::Console::SetConsoleCtrlHandler(None, 0);
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: self.rows,
                cols: self.cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(anyhow_like::err)?;
        let mut cmd = match self.launch.as_ref().and_then(|l| l.program.as_ref().map(|p| (p, &l.args))) {
            Some((program, args)) => {
                let mut c = CommandBuilder::new(program);
                c.args(args);
                c
            }
            None => self.profile.command(),
        };
        if let Some(l) = &self.launch {
            for (k, v) in &l.env {
                cmd.env(k, v);
            }
        }
        cmd.cwd(&self.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "sabicode");
        let child = pair.slave.spawn_command(cmd).map_err(anyhow_like::err)?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(anyhow_like::err)?;
        let writer = pair.master.take_writer().map_err(anyhow_like::err)?;

        let (tx, rx) = channel();
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                        sabicode_core::wake::wake();
                    }
                }
            }
            // The shell exited: let the workbench notice now, not on its next idle tick.
            sabicode_core::wake::wake();
        });

        self.pty = Some(Pty {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            output: Mutex::new(rx),
        });
        Ok(())
    }

    /// Writes text to the screen only (not to the process), e.g. VS Code's
    /// "Terminal will be reused by tasks, press any key to close it." after a task.
    pub fn print_local(&mut self, text: &str) {
        self.parser.process(text.replace('\n', "\r\n").as_bytes());
    }

    /// The custom launch the terminal was started with (`None` for a shell profile).
    pub fn launch(&self) -> Option<&CustomLaunch> {
        self.launch.as_ref()
    }

    pub fn is_running(&self) -> bool {
        self.pty.is_some() && self.exit_code.is_none()
    }

    /// Sends raw bytes (encoded keys, pasted text) to the shell.
    pub fn write(&mut self, bytes: &[u8]) {
        // Typing jumps back to the live screen, like xterm.js.
        if self.parser.screen().scrollback() != 0 {
            self.parser.screen_mut().set_scrollback(0);
        }
        self.write_raw(bytes);
    }

    fn write_raw(&mut self, bytes: &[u8]) {
        if let Some(pty) = &self.pty
            && let Ok(mut w) = pty.writer.lock()
        {
            let _ = w.write_all(bytes);
            let _ = w.flush();
        }
    }

    /// Pastes text, honouring bracketed-paste mode (so shells don't execute multi-line pastes line by line).
    pub fn paste(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        self.selection = None;
        if self.parser.screen().bracketed_paste() {
            let mut v = b"\x1b[200~".to_vec();
            v.extend_from_slice(normalized.as_bytes());
            v.extend_from_slice(b"\x1b[201~");
            self.write(&v);
        } else {
            self.write(normalized.as_bytes());
        }
    }

    /// Selects from `anchor` to `head` (`(row, column)` cell boundaries on the visible screen).
    pub fn set_selection(&mut self, anchor: (u16, u16), head: (u16, u16)) {
        self.selection = Some((anchor, head));
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    /// The selection's anchor (where the mouse went down).
    pub fn selection_anchor(&self) -> Option<(u16, u16)> {
        self.selection.map(|(anchor, _)| anchor)
    }

    /// The selection as ordered `(start, end)`, `None` when nothing is selected.
    pub fn selection_range(&self) -> Option<((u16, u16), (u16, u16))> {
        let (a, b) = self.selection?;
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        (start != end).then_some((start, end))
    }

    /// The selected text: each line without its trailing blanks, lines joined by `\n`.
    pub fn selection_text(&self) -> Option<String> {
        let ((r0, c0), (r1, c1)) = self.selection_range()?;
        let text = self.parser.screen().contents_between(r0, c0, r1, c1);
        let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        (!text.is_empty()).then_some(text)
    }

    /// Double click: the word under `(row, col)`, or the run of separators there.
    pub fn select_word(&mut self, row: u16, col: u16) {
        let Some(line) = self.row_chars(row) else { return };
        let col = usize::from(col).min(line.len().saturating_sub(1));
        let Some(&ch) = line.get(col) else { return };
        let separator = |c: char| WORD_SEPARATORS.contains(c);
        let same = |c: char| separator(c) == separator(ch) && (c == ' ') == (ch == ' ');
        let start = (0..=col).rev().take_while(|&i| same(line[i])).last().unwrap_or(col);
        let end = (col..line.len()).take_while(|&i| same(line[i])).last().unwrap_or(col) + 1;
        self.selection = Some(((row, start as u16), (row, end as u16)));
    }

    /// Triple click: the whole row.
    pub fn select_line(&mut self, row: u16) {
        self.selection = Some(((row, 0), (row, self.cols)));
    }

    /// The cells of visible row `row` as characters (blank cells as spaces).
    fn row_chars(&self, row: u16) -> Option<Vec<char>> {
        let screen = self.parser.screen();
        let text = screen.rows(0, self.cols).nth(usize::from(row))?;
        let mut chars: Vec<char> = text.chars().collect();
        chars.resize(usize::from(self.cols), ' ');
        Some(chars)
    }

    /// Plain text of visible row `row` (trailing blanks stripped; column indices match cell columns).
    pub fn row_text(&self, row: u16) -> String {
        self.parser
            .screen()
            .rows(0, self.cols)
            .nth(usize::from(row))
            .unwrap_or_default()
    }

    /// Detects a clickable link (URL or `file:line[:col]`) under cell `(row, col)` on the visible screen.
    pub fn link_at(&self, row: u16, col: u16) -> Option<TerminalLink> {
        let text = self.row_text(row);
        detect_terminal_link(&text, usize::from(col))
    }

    /// Encodes and sends a key press. Returns false if the key produces no input.
    pub fn send_key(&mut self, key: &str, key_char: Option<&str>, ctrl: bool, alt: bool, shift: bool) -> bool {
        self.selection = None;
        let app_cursor = self.parser.screen().application_cursor();
        match encode_key(key, key_char, ctrl, alt, shift, app_cursor) {
            Some(bytes) => {
                self.write(&bytes);
                true
            }
            None => false,
        }
    }

    /// Sends Ctrl+C (SIGINT / console control event) to the foreground program.
    pub fn interrupt(&mut self) {
        self.write(&[0x03]);
    }

    /// Resizes the PTY and the emulated screen (called when the panel size changes).
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(2);
        let cols = cols.max(10);
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        self.selection = None;
        self.parser.set_size(
            NonZeroU16::new(rows).expect("rows > 0"),
            NonZeroU16::new(cols).expect("cols > 0"),
        );
        if let Some(pty) = &self.pty
            && let Ok(m) = pty.master.lock()
        {
            let _ = m.resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            });
        }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.rows, self.cols)
    }

    /// Scrolls the view into the scrollback (`delta > 0` = towards older output).
    pub fn scroll(&mut self, delta: isize) {
        let current = self.parser.screen().scrollback() as isize;
        let next = (current + delta).max(0) as usize;
        self.parser.screen_mut().set_scrollback(next);
        self.selection = None;
    }

    pub fn scrollback_offset(&self) -> usize {
        self.parser.screen().scrollback()
    }

    /// Jumps directly to a scrollback offset (`0` = live bottom).
    pub fn scroll_to_offset(&mut self, offset: usize) {
        self.parser.screen_mut().set_scrollback(offset);
        self.selection = None;
    }

    /// Maps a [`TerminalFindMatch`] to its current visible row (`0..rows`) if scrolled into view.
    pub fn visible_row_for_match(&self, m: &TerminalFindMatch) -> Option<usize> {
        let rows = usize::from(self.rows);
        let sb = self.parser.screen().scrollback();
        if m.rows_from_bottom >= sb && m.rows_from_bottom < sb + rows {
            Some(rows - 1 - (m.rows_from_bottom - sb))
        } else {
            None
        }
    }

    /// Scrolls the terminal so `m` is centered in the visible viewport.
    pub fn reveal_find_match(&mut self, m: &TerminalFindMatch) {
        let half = usize::from(self.rows) / 2;
        self.scroll_to_offset(m.rows_from_bottom.saturating_sub(half));
    }

    /// Searches all scrollback + live rows for `query`, returning matches ordered oldest -> newest.
    pub fn find_in_scrollback(&mut self, query: &str, case_sensitive: bool) -> Vec<TerminalFindMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        let needle: Vec<char> = if case_sensitive {
            query.chars().collect()
        } else {
            query.chars().flat_map(char::to_lowercase).collect()
        };
        if needle.is_empty() {
            return Vec::new();
        }
        let rows = usize::from(self.rows);
        let cols = self.cols;
        let orig_sb = self.parser.screen().scrollback();

        // Discover actual scrollback depth by clamping `usize::MAX`.
        self.parser.screen_mut().set_scrollback(usize::MAX);
        let max_sb = self.parser.screen().scrollback();
        let total_lines = max_sb + rows;

        let mut matches = Vec::new();
        let mut top = 0usize;
        while top < total_lines {
            let (sb, skip) = if top <= max_sb {
                (max_sb - top, 0)
            } else {
                (0, top - max_sb)
            };
            self.parser.screen_mut().set_scrollback(sb);
            for (r, line) in self.parser.screen().rows(0, cols).enumerate().skip(skip) {
                let abs_row = (max_sb - sb) + r;
                if abs_row >= total_lines {
                    break;
                }
                let rows_from_bottom = (total_lines - 1) - abs_row;
                let hay: Vec<char> = line.chars().collect();
                if hay.len() < needle.len() {
                    continue;
                }
                let hay_cmp: Vec<char> = if case_sensitive {
                    hay.clone()
                } else {
                    hay.iter()
                        .map(|c| c.to_lowercase().next().unwrap_or(*c))
                        .collect()
                };
                let mut col = 0usize;
                while col + needle.len() <= hay_cmp.len() {
                    if hay_cmp[col..col + needle.len()] == needle[..] {
                        matches.push(TerminalFindMatch {
                            rows_from_bottom,
                            col_start: col,
                            col_end: col + needle.len(),
                        });
                        col += needle.len();
                    } else {
                        col += 1;
                    }
                }
            }
            top += rows;
        }
        self.parser.screen_mut().set_scrollback(orig_sb);
        matches
    }

    /// Drains PTY output into the emulator. Returns `(changed, exited_now)`.
    pub fn poll_output(&mut self) -> (bool, bool) {
        let Some(pty) = &self.pty else {
            return (false, false);
        };
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        let mut disconnected = false;
        if let Ok(rx) = pty.output.lock() {
            loop {
                match rx.try_recv() {
                    Ok(bytes) => chunks.push(bytes),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        let mut exited_now = false;
        if self.exit_code.is_none()
            && let Ok(mut child) = pty.child.lock()
            && let Ok(Some(status)) = child.try_wait()
        {
            self.exit_code = Some(status.exit_code());
            exited_now = true;
        }
        let changed = !chunks.is_empty() || exited_now;
        if changed {
            self.selection = None;
        }
        let keep_scroll = self.parser.screen().scrollback();
        for c in chunks {
            if let Some(cap) = &mut self.capture {
                cap.push_str(&strip_ansi(&String::from_utf8_lossy(&c)));
            }
            self.parser.process(&c);
        }
        let replies = std::mem::take(&mut self.parser.callbacks_mut().replies);
        if !replies.is_empty() {
            self.write_raw(&replies);
        }
        // A name given by an extension (`createTerminal({ name })`) is kept, like VS Code's fixed titles.
        let fixed_name = self.launch.as_ref().is_some_and(|l| l.name.is_some());
        if let Some(t) = self.parser.callbacks_mut().title.take()
            && !fixed_name
            && let Some(name) = process_title(&t)
        {
            self.title = name;
        }
        if keep_scroll != 0 {
            self.parser.screen_mut().set_scrollback(keep_scroll);
        }
        if exited_now || (disconnected && self.exit_code.is_none()) {
            let code = self.exit_code.unwrap_or(0);
            self.exit_code.get_or_insert(code);
            let msg = format!(
                "\r\n\x1b[90mThe terminal process terminated with exit code: {code}.\x1b[0m\r\n"
            );
            self.parser.process(msg.as_bytes());
            return (true, true);
        }
        (changed, exited_now)
    }

    /// Current visible rows (taking the scrollback offset into account), styled, with the caret position.
    pub fn render_lines(&self) -> Vec<TerminalLine> {
        let screen = self.parser.screen();
        let (rows, _) = screen.size();
        let cursor = (!screen.hide_cursor() && screen.scrollback() == 0 && self.is_running())
            .then(|| screen.cursor_position());
        (0..rows.get()).map(|r| row_spans(screen, r, cursor)).collect()
    }

    /// Whole screen as plain text (for tests and "copy all").
    pub fn screen_text(&self) -> String {
        self.parser.screen().contents()
    }

    /// Kills the shell process.
    pub fn kill(&mut self) {
        if let Some(pty) = &self.pty
            && let Ok(mut c) = pty.child.lock()
        {
            let _ = c.kill();
        }
    }
}

/// The terminal title for a title the process set (`TerminalInstance._setTitle` with
/// `TitleEventSource.Process`). On Windows ConPTY reports the console title, usually the program's path:
/// the file name without extension is kept (`C:\...\powershell.exe` -> `powershell`). Elsewhere the
/// shell's own titles (`user@host: ~/dir`) are not the process, so only a path is taken (its file name).
fn process_title(title: &str) -> Option<String> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    if cfg!(windows) {
        let name = title.rsplit(['\\', '/']).next().unwrap_or(title);
        let stem = match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.contains(' ') => stem,
            _ => name,
        };
        return Some(stem.to_string());
    }
    title.starts_with('/').then(|| title.rsplit('/').next().unwrap_or(title).to_string()).filter(|n| !n.is_empty())
}

/// Tiny error helper so `portable-pty`'s `anyhow` errors convert without depending on `anyhow`.
mod anyhow_like {
    pub type Result<T> = std::result::Result<T, String>;
    pub fn err(e: impl std::fmt::Display) -> String {
        e.to_string()
    }
}

pub struct TerminalService {
    pub sessions: Vec<TerminalSession>,
    /// Terminal groups (`terminalGroup.ts`): each group lists the session `id`s of side-by-side split panes.
    pub groups: Vec<Vec<usize>>,
    pub active_idx: usize,
    next_id: usize,
    /// Size used for new terminals (kept in sync with the panel by the UI).
    pub rows: u16,
    pub cols: u16,
}

impl TerminalService {
    /// Creates the service. The first terminal is spawned lazily (when the panel is first shown or a
    /// terminal is requested), so startup never waits on launching a shell.
    pub fn new(_workspace_root: &Path) -> Self {
        Self {
            sessions: Vec::new(),
            groups: Vec::new(),
            active_idx: 0,
            next_id: 1,
            rows: 10,
            cols: 120,
        }
    }

    /// Creates a terminal with a custom name / program (extension terminals). Returns its index.
    pub fn create_custom_terminal(&mut self, launch: CustomLaunch, cwd: PathBuf) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.sessions.push(TerminalSession::with_launch(
            id,
            ShellProfile::default_for_os(),
            cwd,
            self.rows,
            self.cols,
            Some(launch),
        ));
        self.groups.push(vec![id]);
        self.active_idx = self.sessions.len() - 1;
        self.active_idx
    }

    pub fn create_terminal(&mut self, profile: ShellProfile, cwd: PathBuf) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.sessions
            .push(TerminalSession::with_size(id, profile, cwd, self.rows, self.cols));
        self.groups.push(vec![id]);
        self.active_idx = self.sessions.len() - 1;
        self.active_idx
    }

    /// Splits the currently active terminal side-by-side within its terminal group (`workbench.action.terminal.split`).
    /// `launch` is the shell of a remote window (`None`: `profile`).
    pub fn split_active_terminal(&mut self, profile: ShellProfile, launch: Option<CustomLaunch>, cwd: PathBuf) -> usize {
        if self.sessions.is_empty() {
            return match launch {
                Some(l) => self.create_custom_terminal(l, cwd),
                None => self.create_terminal(profile, cwd),
            };
        }
        let active_id = self.sessions[self.active_idx].id;
        let id = self.next_id;
        self.next_id += 1;
        let group_idx = self
            .groups
            .iter()
            .position(|g| g.contains(&active_id))
            .unwrap_or_else(|| {
                self.groups.push(vec![active_id]);
                self.groups.len() - 1
            });
        let pos_in_group = self.groups[group_idx]
            .iter()
            .position(|&gid| gid == active_id)
            .map(|p| p + 1)
            .unwrap_or(self.groups[group_idx].len());
        self.groups[group_idx].insert(pos_in_group, id);
        let pane_count = self.groups[group_idx].len().max(1) as u16;
        let pane_cols = (self.cols / pane_count).max(16);
        self.sessions
            .push(TerminalSession::with_launch(id, profile, cwd, self.rows, pane_cols, launch));
        self.active_idx = self.sessions.len() - 1;
        self.resize_group(group_idx);
        self.active_idx
    }

    /// Returns the session indices belonging to the currently active terminal group (left to right).
    pub fn active_group_indices(&self) -> Vec<usize> {
        let Some(active) = self.sessions.get(self.active_idx) else {
            return Vec::new();
        };
        let active_id = active.id;
        if let Some(group) = self.groups.iter().find(|g| g.contains(&active_id)) {
            let idxs: Vec<usize> = group
                .iter()
                .filter_map(|&gid| self.sessions.iter().position(|s| s.id == gid))
                .collect();
            if !idxs.is_empty() {
                return idxs;
            }
        }
        vec![self.active_idx]
    }

    /// Focuses the next split pane within the active terminal group (`Alt+Right`).
    pub fn focus_next_pane(&mut self) -> bool {
        let panes = self.active_group_indices();
        if panes.len() <= 1 {
            return false;
        }
        if let Some(pos) = panes.iter().position(|&i| i == self.active_idx) {
            self.active_idx = panes[(pos + 1) % panes.len()];
            return true;
        }
        false
    }

    /// Focuses the previous split pane within the active terminal group (`Alt+Left`).
    pub fn focus_prev_pane(&mut self) -> bool {
        let panes = self.active_group_indices();
        if panes.len() <= 1 {
            return false;
        }
        if let Some(pos) = panes.iter().position(|&i| i == self.active_idx) {
            self.active_idx = panes[(pos + panes.len() - 1) % panes.len()];
            return true;
        }
        false
    }

    /// Flattened `(session_idx, pane_pos_in_group, group_len)` list in terminal-tabs display order.
    pub fn session_group_tree(&self) -> Vec<(usize, usize, usize)> {
        let mut out = Vec::with_capacity(self.sessions.len());
        let mut seen = Vec::with_capacity(self.sessions.len());
        for group in &self.groups {
            let live: Vec<usize> = group
                .iter()
                .filter_map(|&gid| self.sessions.iter().position(|s| s.id == gid))
                .collect();
            let len = live.len();
            for (pos, idx) in live.into_iter().enumerate() {
                out.push((idx, pos, len));
                seen.push(idx);
            }
        }
        for idx in 0..self.sessions.len() {
            if !seen.contains(&idx) {
                out.push((idx, 0, 1));
            }
        }
        out
    }

    fn resize_group(&mut self, group_idx: usize) {
        let Some(ids) = self.groups.get(group_idx).cloned() else {
            return;
        };
        let count = ids.len().max(1) as u16;
        let pane_cols = (self.cols / count).max(16);
        for gid in ids {
            if let Some(s) = self.sessions.iter_mut().find(|s| s.id == gid) {
                s.resize(self.rows, pane_cols);
            }
        }
    }

    /// Makes sure at least one terminal exists (VS Code creates one when the terminal panel opens).
    pub fn ensure_terminal(&mut self, cwd: &Path) {
        if self.sessions.is_empty() {
            self.create_terminal(ShellProfile::default_for_os(), cwd.to_path_buf());
        }
    }

    pub fn kill_active_terminal(&mut self) {
        self.kill_terminal(self.active_idx);
    }

    /// Ends and removes terminal `index`; prefers focusing a sibling pane in the same split group.
    pub fn kill_terminal(&mut self, index: usize) {
        if index < self.sessions.len() {
            let mut s = self.sessions.remove(index);
            let killed_id = s.id;
            s.kill();
            let mut sibling_id = None;
            let mut affected_group = None;
            for (gi, g) in self.groups.iter_mut().enumerate() {
                if let Some(pos) = g.iter().position(|&id| id == killed_id) {
                    g.remove(pos);
                    if !g.is_empty() {
                        sibling_id = Some(g[pos.min(g.len() - 1)]);
                        affected_group = Some(gi);
                    }
                    break;
                }
            }
            self.groups.retain(|g| !g.is_empty());
            if let Some(gi) = affected_group
                && gi < self.groups.len()
            {
                self.resize_group(gi);
            }
            if index == self.active_idx {
                if let Some(sid) = sibling_id
                    && let Some(new_idx) = self.sessions.iter().position(|s| s.id == sid)
                {
                    self.active_idx = new_idx;
                } else if self.active_idx >= self.sessions.len() {
                    self.active_idx = self.sessions.len().saturating_sub(1);
                }
            } else if index < self.active_idx {
                self.active_idx -= 1;
            }
        }
        if self.active_idx >= self.sessions.len() {
            self.active_idx = self.sessions.len().saturating_sub(1);
        }
    }

    pub fn active_session(&self) -> Option<&TerminalSession> {
        self.sessions.get(self.active_idx)
    }

    pub fn active_session_mut(&mut self) -> Option<&mut TerminalSession> {
        self.sessions.get_mut(self.active_idx)
    }

    /// Resizes every terminal to the panel's character grid (dividing columns across split panes in each group).
    pub fn resize_all(&mut self, rows: u16, cols: u16) {
        self.rows = rows;
        self.cols = cols;
        if self.groups.is_empty() {
            for s in &mut self.sessions {
                s.resize(rows, cols);
            }
            return;
        }
        for gi in 0..self.groups.len() {
            self.resize_group(gi);
        }
    }

    /// Pumps PTY output for every session. Returns `(changed, any_process_exited)`.
    pub fn poll_all(&mut self) -> (bool, bool) {
        let mut changed = false;
        let mut finished = false;
        for s in &mut self.sessions {
            let (c, f) = s.poll_output();
            changed |= c;
            finished |= f;
        }
        (changed, finished)
    }
}

impl Drop for TerminalService {
    fn drop(&mut self) {
        for s in &mut self.sessions {
            s.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// A session without a process, fed by hand.
    fn offline(text: &str) -> TerminalSession {
        let mut s = TerminalSession {
            id: 1,
            profile: ShellProfile::default_for_os(),
            title: String::new(),
            cwd: PathBuf::new(),
            parser: vt100::Parser::new_with_callbacks(NonZeroU16::new(4).unwrap(), NonZeroU16::new(20).unwrap(), 0, TermCallbacks::default()),
            pty: None,
            rows: 4,
            cols: 20,
            exit_code: None,
            spawn_error: None,
            launch: None,
            capture: None,
            selection: None,
        };
        s.parser.process(text.as_bytes());
        s
    }

    #[test]
    fn selection_words_lines_and_text() {
        let mut s = offline("ls -la (src)\r\nsecond line   \r\nthird");
        assert_eq!(s.selection_text(), None);
        s.select_word(0, 1);
        assert_eq!(s.selection_text().as_deref(), Some("ls"));
        // Brackets end a word.
        s.select_word(0, 9);
        assert_eq!(s.selection_text().as_deref(), Some("src"));
        s.select_line(1);
        assert_eq!(s.selection_text().as_deref(), Some("second line"), "trailing blanks are dropped");
        // Dragged backwards, across lines.
        s.set_selection((2, 3), (0, 3));
        assert_eq!(s.selection_range(), Some(((0, 3), (2, 3))));
        assert_eq!(s.selection_text().as_deref(), Some("-la (src)\nsecond line\nthi"));
        // An empty selection is no selection; new input clears it.
        s.set_selection((1, 2), (1, 2));
        assert_eq!(s.selection_range(), None);
        s.set_selection((1, 0), (1, 6));
        s.send_key("a", Some("a"), false, false, false);
        assert_eq!(s.selection_range(), None);
    }

    fn wait_for(session: &mut TerminalSession, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            session.poll_output();
            if session.screen_text().contains(needle) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn test_parse_ansi_sgr_colors_and_bold() {
        let spans = parse_ansi_line("\x1b[1;32mFinished\x1b[0m `dev` profile in 1.20s");
        assert_eq!(spans[0].text, "Finished");
        assert!(spans[0].bold);
        assert_eq!(spans[0].fg, VSCODE_DARK_ANSI_PALETTE[10]); // bold green -> bright green (#23d18b)
        assert_eq!(spans[1].text, " `dev` profile in 1.20s");
        assert!(!spans[1].bold);
        assert_eq!(spans[1].fg, DEFAULT_TERMINAL_FG);
    }

    #[test]
    fn test_xterm_256_palette() {
        assert_eq!(xterm_256_color(1), VSCODE_DARK_ANSI_PALETTE[1]);
        assert_eq!(xterm_256_color(196), Rgba::new(0xFF, 0x00, 0x00, 0xFF));
        assert_eq!(xterm_256_color(244), Rgba::new(0x80, 0x80, 0x80, 0xFF));
        let spans = parse_ansi_line("\x1b[38;5;208mwarn");
        assert_eq!(spans[0].fg, Rgba::new(0xFF, 0x87, 0x00, 0xFF));
    }

    #[test]
    fn test_key_encoding_matches_xterm() {
        assert_eq!(encode_key("enter", None, false, false, false, false).unwrap(), b"\r");
        assert_eq!(encode_key("c", Some("c"), true, false, false, false).unwrap(), vec![0x03]);
        assert_eq!(encode_key("up", None, false, false, false, false).unwrap(), b"\x1b[A");
        assert_eq!(encode_key("up", None, false, false, false, true).unwrap(), b"\x1bOA");
        assert_eq!(encode_key("right", None, true, false, false, false).unwrap(), b"\x1b[1;5C");
        assert_eq!(encode_key("delete", None, false, false, false, false).unwrap(), b"\x1b[3~");
        assert_eq!(encode_key("f5", None, false, false, false, false).unwrap(), b"\x1b[15~");
        assert_eq!(encode_key("a", Some("A"), false, false, true, false).unwrap(), b"A");
        assert_eq!(encode_key("x", Some("x"), false, true, false, false).unwrap(), b"\x1bx");
        assert!(encode_key("shift", None, false, false, true, false).is_none());
    }

    #[test]
    fn test_vt_screen_handles_cursor_movement_and_colors() {
        let mut p = vt100::Parser::new(NonZeroU16::new(3).unwrap(), NonZeroU16::new(20).unwrap(), 0);
        // Write, move the cursor back, overwrite (what progress bars / prompts do).
        p.process(b"hello world\r\x1b[31mHELLO\x1b[0m");
        let line = row_spans(p.screen(), 0, None);
        assert_eq!(line.text(), "HELLO world");
        assert_eq!(line.spans[0].fg, VSCODE_DARK_ANSI_PALETTE[1]);
    }

    #[test]
    fn test_interactive_pty_shell_round_trip_and_ctrl_c() {
        let cwd = std::env::current_dir().unwrap();
        let mut s = TerminalSession::with_size(1, ShellProfile::default_for_os(), cwd, 24, 120);
        assert!(s.spawn_error.is_none(), "{:?}", s.spawn_error);
        // Type a command character by character, like a user.
        for ch in "echo sabicode_pty_ok".chars() {
            let t = ch.to_string();
            s.send_key(&t, Some(&t), false, false, false);
        }
        s.send_key("enter", None, false, false, false);
        assert!(wait_for(&mut s, "sabicode_pty_ok", Duration::from_secs(30)), "{}", s.screen_text());

        // An interactive program that waits for input is interruptible with Ctrl+C.
        let sleeper = if cfg!(windows) { "Start-Sleep -Seconds 60" } else { "sleep 60" };
        s.write(sleeper.as_bytes());
        s.send_key("enter", None, false, false, false);
        thread::sleep(Duration::from_millis(1500));
        s.poll_output();
        s.send_key("c", Some("c"), true, false, false);
        // Ctrl+C flushes type-ahead input (normal console behaviour), so wait for the prompt to return.
        thread::sleep(Duration::from_millis(1500));
        s.poll_output();
        s.write(b"echo after_interrupt\r");
        assert!(wait_for(&mut s, "after_interrupt", Duration::from_secs(30)), "{}", s.screen_text());
        assert!(s.is_running());
        s.kill();
    }

    #[test]
    fn process_titles() {
        if cfg!(windows) {
            assert_eq!(process_title(r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe").as_deref(), Some("powershell"));
            assert_eq!(process_title("Administrator: Windows PowerShell").as_deref(), Some("Administrator: Windows PowerShell"));
            assert_eq!(process_title(r"C:\Program Files\nodejs\node.exe").as_deref(), Some("node"));
        } else {
            assert_eq!(process_title("/usr/bin/zsh").as_deref(), Some("zsh"));
            assert_eq!(process_title("me@host: ~/src").as_deref(), None);
        }
        assert_eq!(process_title("  "), None);
    }

    #[test]
    fn detect_terminal_links_urls_and_compiler_locations() {
        let rust_line = "  --> crates/sabicode-ui/src/lib.rs:440:12";
        let link = detect_terminal_link(rust_line, 10).expect("rust file:line:col");
        assert_eq!(
            link.kind,
            TerminalLinkKind::File {
                path: "crates/sabicode-ui/src/lib.rs".into(),
                line: 440,
                col: 12,
            }
        );

        let win_line = r"error at C:\Users\dev\app\main.rs:88";
        let wlink = detect_terminal_link(win_line, 18).expect("windows drive file:line");
        assert_eq!(
            wlink.kind,
            TerminalLinkKind::File {
                path: r"C:\Users\dev\app\main.rs".into(),
                line: 88,
                col: 1,
            }
        );

        let ts_line = "src/app.ts(42,10): error TS2304";
        let tlink = detect_terminal_link(ts_line, 4).expect("typescript file(line,col)");
        assert_eq!(
            tlink.kind,
            TerminalLinkKind::File {
                path: "src/app.ts".into(),
                line: 42,
                col: 10,
            }
        );

        let py_line = r#"  File "scripts/build.py", line 19, in main"#;
        let plink = detect_terminal_link(py_line, 12).expect("python traceback");
        assert_eq!(
            plink.kind,
            TerminalLinkKind::File {
                path: "scripts/build.py".into(),
                line: 19,
                col: 1,
            }
        );

        let url_line = "Listening on https://localhost:3000/api/v1.";
        let ulink = detect_terminal_link(url_line, 20).expect("https url");
        assert_eq!(ulink.kind, TerminalLinkKind::Url("https://localhost:3000/api/v1".into()));

        assert_eq!(detect_terminal_link("plain text without links", 5), None);
    }

    #[test]
    fn scrollback_find_spans_history_and_maps_visible_rows() {
        let mut s = TerminalSession {
            id: 1,
            profile: ShellProfile::default_for_os(),
            title: String::new(),
            cwd: PathBuf::new(),
            parser: vt100::Parser::new_with_callbacks(
                NonZeroU16::new(4).unwrap(),
                NonZeroU16::new(30).unwrap(),
                50,
                TermCallbacks::default(),
            ),
            pty: None,
            rows: 4,
            cols: 30,
            exit_code: None,
            spawn_error: None,
            launch: None,
            capture: None,
            selection: None,
        };
        // Feed 10 lines into a 4-row screen so lines 0..6 are in scrollback.
        for i in 0..10 {
            let line = if i % 3 == 0 {
                format!("line {i}: NEEDLE here\r\n")
            } else {
                format!("line {i}: quiet\r\n")
            };
            s.parser.process(line.as_bytes());
        }
        let matches = s.find_in_scrollback("needle", false);
        assert_eq!(matches.len(), 4, "lines 0, 3, 6, 9 should match");
        assert_eq!(s.find_in_scrollback("needle", true).len(), 0);
        // Reveal the oldest match (line 0) and confirm it maps to a visible row.
        s.reveal_find_match(&matches[0]);
        let vis_row = s.visible_row_for_match(&matches[0]).expect("oldest match visible after reveal");
        assert!(s.row_text(vis_row as u16).contains("line 0: NEEDLE"));
    }

    #[test]
    fn available_profiles_returns_at_least_default() {
        let profiles = ShellProfile::available_profiles();
        assert!(!profiles.is_empty());
        for p in profiles {
            assert_eq!(ShellProfile::from_id(p.id()), Some(p));
        }
    }

    #[test]
    fn terminal_groups_split_focus_resize_and_kill_preserve_siblings() {
        let mut svc = TerminalService::new(Path::new("."));
        svc.rows = 12;
        svc.cols = 100;
        let mk = |id: usize| TerminalSession {
            id,
            profile: ShellProfile::default_for_os(),
            title: format!("t{id}"),
            cwd: PathBuf::new(),
            parser: vt100::Parser::new_with_callbacks(
                NonZeroU16::new(12).unwrap(),
                NonZeroU16::new(100).unwrap(),
                20,
                TermCallbacks::default(),
            ),
            pty: None,
            rows: 12,
            cols: 100,
            exit_code: None,
            spawn_error: None,
            launch: None,
            capture: None,
            selection: None,
        };
        svc.sessions.push(mk(1));
        svc.groups.push(vec![1]);
        svc.sessions.push(mk(2));
        svc.groups[0].push(2);
        svc.sessions.push(mk(3));
        svc.groups.push(vec![3]);
        svc.active_idx = 0;

        svc.resize_all(12, 100);
        assert_eq!(svc.sessions[0].size(), (12, 50));
        assert_eq!(svc.sessions[1].size(), (12, 50));
        assert_eq!(svc.sessions[2].size(), (12, 100));

        assert_eq!(svc.active_group_indices(), vec![0, 1]);
        assert!(svc.focus_next_pane());
        assert_eq!(svc.active_idx, 1);
        assert!(svc.focus_prev_pane());
        assert_eq!(svc.active_idx, 0);

        let tree = svc.session_group_tree();
        assert_eq!(tree, vec![(0, 0, 2), (1, 1, 2), (2, 0, 1)]);

        svc.kill_terminal(0);
        assert_eq!(svc.sessions.len(), 2);
        assert_eq!(svc.active_idx, 0); // sibling id=2 is now at idx 0
        assert_eq!(svc.sessions[0].size(), (12, 100));
    }
}
