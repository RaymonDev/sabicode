<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/png/sabicode-lockup-dark.png">
    <img alt="SabiCode" src="docs/brand/png/sabicode-lockup.png" width="340">
  </picture>
</p>

<h3 align="center">Forged in Rust</h3>

<p align="center">
  A port of Visual Studio Code to Rust.<br>
  The VS Code workbench and extensions you know, without Electron, telemetry or AI.
</p>

<p align="center">
  <a href="https://github.com/RaymonDev/sabicode/actions/workflows/build.yml"><img alt="Build" src="https://img.shields.io/github/actions/workflow/status/RaymonDev/sabicode/build.yml?branch=main&style=flat-square&label=build&color=2D6E61"></a>
  <a href="https://github.com/RaymonDev/sabicode/releases"><img alt="Release" src="https://img.shields.io/github/v/release/RaymonDev/sabicode?include_prereleases&style=flat-square&color=A8431F"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/platforms-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux-6B6157?style=flat-square">
  <img alt="Written in Rust" src="https://img.shields.io/badge/written%20in-Rust-8E2A1F?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-2F4C7C?style=flat-square"></a>
</p>

<p align="center">
  <a href="#install">Download</a> ·
  <a href="#features">Features</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#coming-from-vs-code">Coming from VS Code</a> ·
  <a href="#build-from-source">Build</a> ·
  <a href="todo.md">Roadmap</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-sumi.png">
    <img alt="SabiCode with the Washi and Sumi themes" src="docs/images/screenshot-washi.png" width="900">
  </picture>
</p>

---

## About SabiCode

SabiCode is a code editor for Windows, macOS and Linux: a native port of VS Code (Code - OSS 1.148.0) to
Rust. Its subsystems are translated from the VS Code sources into an application built on
[GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), the GPU-accelerated UI framework
behind Zed. The workbench layout, the keybindings, the settings files, the color themes, the grammars and the extension API are the ones you
already know. What changes is what runs underneath:

- **No Chromium.** The interface is drawn by the GPU from Rust. One process instead of a browser.
- **No telemetry.** Nothing is collected and nothing is sent.
- **No AI.** No Copilot, no chat panels, no agents in the editor.
- **Your extensions still work.** Themes, grammars, snippets and keybindings are read natively; extensions
  with code run in a small Node.js host that speaks the `vscode` API.

## Benchmarks

Startup and memory against the VS Code it is derived from, on the same machine, the same workspace and
fresh, empty profiles for both.

| | SabiCode 0.1.0 | VS Code 1.147.0 | |
| --- | ---: | ---: | :-: |
| Time to window | **221 ms** | 460 ms | 2.1× faster |
| Private memory, whole process tree | **204 MB** | 1,603 MB | 7.9× less |
| Working set, whole process tree | **202 MB** | 2,190 MB | 10.8× less |
| Processes | **3** | 11 | |
| Installed size | **33 MB** | 1,165 MB | 35× smaller |

## Features

**Editor.** Rope-based buffer with multi-cursor editing (`Ctrl+D`, cursors above and below, `Alt+Click`,
all occurrences), find and replace with regular expressions, case preservation and find in selection
(`Ctrl+F`, `Ctrl+H`), auto-closing and surrounding brackets and quotes, bracket matching and bracket pair
colors, indent guides, Sticky Scroll, snippets with tab stops, column selection (`Shift+Alt+Drag`), word
moves, line operations (sort, join, change case, trim), line and block comments, auto-indent, folding,
Go to Line, Bracket and Change,
Go Back and Go Forward, word wrap (`Alt+Z`), horizontal scrolling, the font size and zoom (`Ctrl+=`,
`Ctrl+-`), split editor groups that share the file, breadcrumbs, quick diff in the gutter, a minimap colored
like the code, and dead keys, AltGr and input methods. A diff editor, side by side or inline, compares with
Git or with the file on disk and reverts or stages single changes. TextMate highlighting for every language
VS Code ships a grammar for, plus semantic highlighting from language servers. The status bar changes the
indentation, end of line, encoding and language of a file, and saving can format the file, trim trailing
whitespace and add a final newline.

**Files and windows.** New, open and save files and folders through the system dialogs, Open Recent
(`Ctrl+R`), Auto Save, several windows, and unsaved editors kept when the window closes (Hot Exit). A file
changed on disk under unsaved edits shows a notice with Overwrite, Compare and Revert.
The Explorer creates, renames, deletes (to the system trash), copies, cuts, pastes and drags files and
folders, and shows Git changes and problems on each row. Preview and pinned tabs, and tabs you can drag
between groups. Each folder reopens
with the editors it had, SabiCode starts in the folder you used last, and files opened from the file
manager go to the window that is already open.

**Workbench.** The full menu bar (File to Help, with keyboard navigation and mnemonics), right-click menus
in the editor, the Explorer and the tabs, Explorer with Seti file icons, Quick Open (`Ctrl+P`), the Command
Palette (`Ctrl+Shift+P`), Go to Symbol in the editor and the workspace, workspace search and replace with
include and exclude patterns, a resizable sidebar, panel and editor groups, the Problems and Output
panels, the Outline, color theme picker, the Settings editor (`Ctrl+,`) with the settings of your
extensions, the Keyboard Shortcuts editor (`Ctrl+K Ctrl+S`), VS Code's keybindings, `settings.json` and
`keybindings.json`, notifications, and a notice when a newer build is out.

**Language intelligence.** A native LSP client: completion, hover, signature help, go to definition,
type definition, implementation and declaration, references, rename, code actions with the lightbulb,
formatting, document highlights, document symbols, inlay hints, code lens, semantic tokens, folding and
selection ranges, linked editing, inline completions, call and type hierarchy, and pull diagnostics.
`rust-analyzer`, `typescript-language-server`, `pyright`, `clangd` and `gopls` are used automatically
when they are on your `PATH`.

**Extensions.** Install from [Open VSX](https://open-vsx.org) (and optionally the Visual Studio
Marketplace). Color themes, grammars, snippets, keybindings and setting defaults are loaded natively.
Extensions with code run in a Node.js extension host: commands, language features, tree views, status bar
items, terminals, source control providers, webview panels and views, and custom editors.

**Source control and terminal.** Git staging, commits, amend, branches, stashes, pull, push, fetch and
sync, blame and file history, with diff markers in the editor. An integrated terminal on real
pseudo-terminals (ConPTY on Windows), with full VT100/xterm emulation, 256 and true colors, multiple
sessions and shell profiles, mouse selection and copy, find in the scrollback, and links to URLs and to
`file:line` locations (`Ctrl+Click`).

**Debugging and tasks.** A Debug Adapter Protocol client driven by `launch.json`: breakpoints, variables,
watch expressions, call stack, the debug toolbar and the Debug Console. Tasks from `tasks.json` and
detected npm and Cargo tasks, with VS Code's problem matchers feeding the Problems panel.

## Coming from VS Code

| | |
| --- | --- |
| **Carries over** | `settings.json` and `keybindings.json`, color themes, grammars, snippets, `.vscode/` workspace settings, `launch.json`, `tasks.json`, and extensions from Open VSX. The shortcuts and the layout are the same. |
| **Works differently** | The Settings editor lists the settings SabiCode applies and those of your extensions; the rest stay in `settings.json`. Zoom scales the editor and the terminal, not the whole window. Extensions come from Open VSX by default. Each window is its own process. |
| **Not there** | Settings Sync and accounts, Copilot and chat, notebooks, Remote Development (SSH, WSL, containers). |

To bring your settings and shortcuts along, copy `settings.json` and `keybindings.json` from VS Code's
`User` folder (`%APPDATA%\Code\User` on Windows, `~/Library/Application Support/Code/User` on macOS,
`~/.config/Code/User` on Linux) to SabiCode's (see [Configuration](#configuration)).

## Install

Download the [latest release](https://github.com/RaymonDev/sabicode/releases/latest). It is rebuilt from
`main` on every push, so it is always the newest SabiCode; numbered versions (`v0.1.0`, …) stay on the
[Releases](https://github.com/RaymonDev/sabicode/releases) page as fixed snapshots.

| Platform | Package |
| --- | --- |
| Windows 10/11, x64 | `SabiCodeUserSetup-x64-<version>.exe` |
| macOS 11+, Apple silicon | `SabiCode-<version>-macos-aarch64.dmg` |
| Debian, Ubuntu and derivatives, x64 | `sabicode_<version>_amd64.deb` |
| Any Linux, x64 | `SabiCode-<version>-linux-x86_64.zip` with `install.sh` |

Linux packages are built on Ubuntu 24.04 (glibc 2.39).

### Windows

Run `SabiCodeUserSetup-x64-<version>.exe`. Like VS Code's User Installer, it installs SabiCode for your
account in `%LOCALAPPDATA%\Programs\SabiCode`, with no administrator rights, and adds a Start menu entry.
The setup lets you choose:

- a desktop icon;
- **Open with SabiCode** when you right-click a file, a folder, the empty space inside a folder or a drive
  in Explorer (on Windows 11 it is under **Show more options**, like other classic context-menu entries);
- SabiCode in **Open with** for the source file types VS Code registers;
- `sabicode` on your `PATH`, so `sabicode .` opens the current folder from any terminal (on by default).

To update, run the setup of the newer version: it replaces the installed one and keeps your settings. If
SabiCode is open, the setup offers to close it (unsaved editors come back through Hot Exit). Uninstalling
from *Settings → Apps* removes everything the setup added.

The builds are not code-signed yet, so SmartScreen may ask for confirmation: choose
**More info → Run anyway**.

### macOS

Open the `.dmg` and drag `SabiCode.app` onto `Applications`. The app is not notarized yet; on first launch
right-click it and choose **Open**, or clear the quarantine flag:

```sh
xattr -dr com.apple.quarantine /Applications/SabiCode.app
```

### Linux

**Debian, Ubuntu, Linux Mint, Pop!_OS…** Install the `.deb`; apt pulls in the libraries it needs:

```sh
sudo apt install ./sabicode_*_amd64.deb
```

**Any distribution.** Unzip the package and run its installer. It installs for your user only, with no
root needed:

```sh
unzip SabiCode-*-linux-x86_64.zip
./SabiCode-*-linux-x86_64/install.sh          # install or update
~/.local/share/sabicode/install.sh --uninstall  # remove
```

SabiCode needs the GTK 3 and WebKitGTK 4.1 libraries (`webkit2gtk4.1` on Fedora, `webkit2gtk-4.1` on
Arch); most desktops already have the rest.

Both ways add SabiCode to the application menu, put `sabicode` on your `PATH` and integrate with the file
manager:

| File manager | How to open a file or folder |
| --- | --- |
| Dolphin (KDE) | Right-click → **Open with SabiCode** |
| Nemo (Cinnamon) | Right-click → **Open with SabiCode** |
| Files / Nautilus (GNOME) | Right-click → **Open With…** → SabiCode, or **Scripts → Open with SabiCode** (zip install) |
| Thunar, PCManFM, others | Right-click → **Open With** → SabiCode |

### Optional tools

| Tool | Used for |
| --- | --- |
| [Git](https://git-scm.com) | Source control, branch status, quick diff |
| [Node.js](https://nodejs.org) 18+ | Extensions that contain code (themes and grammars do not need it) |
| Language servers | `rust-analyzer`, `typescript-language-server`, `pyright`, `clangd`, `gopls` |
| Debug adapters | `debugpy` for Python, `lldb-dap` for native code, or any adapter an extension contributes |

## Build from source

You need Rust 1.88 or newer (`rustup` stable) and Git. On Windows, the MSVC linker and the Windows SDK
(Visual Studio Build Tools); no C compiler is required. On macOS, the Xcode command line tools. On Linux,
the development packages:

```sh
sudo apt install pkg-config libssl-dev libgtk-3-dev libwebkit2gtk-4.1-dev libjavascriptcoregtk-4.1-dev \
  libsoup-3.0-dev libfontconfig1-dev libfreetype-dev libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libx11-xcb-dev libxcb1-dev libvulkan-dev
```

```sh
git clone https://github.com/RaymonDev/sabicode
cd sabicode
bash scripts/fetch-extensions.sh     # VS Code's built-in grammars, themes and icons (about 20 MB)
cargo run --release -- path/to/project
```

`scripts/fetch-extensions.sh` downloads only the `extensions/` folder of the VS Code commit SabiCode
tracks. To build the packages (on Windows the setup needs [Inno Setup 6](https://jrsoftware.org/isinfo.php);
without it only the portable zip is built):

```sh
cargo run -p xtask -- dist           # → dist/SabiCodeUserSetup-x64-<version>.exe, .dmg or .deb, and a portable zip
cargo test --workspace
```

## Configuration

SabiCode reads the same files as VS Code, in its own folders, so it never touches an existing VS Code
setup.

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Settings and keybindings | `%APPDATA%\SabiCode\User` | `~/Library/Application Support/SabiCode/User` | `~/.config/SabiCode/User` |
| Extensions | `%USERPROFILE%\.sabicode\extensions` | `~/.sabicode/extensions` | `~/.sabicode/extensions` |

Workspace settings in `.vscode/settings.json`, `launch.json` and `tasks.json` are read as they are. The
Settings editor (`Ctrl+,`) writes the same files and keeps their comments.

```jsonc
{
  "workbench.colorTheme": "SabiCode Sumi",   // or "SabiCode Washi", or any installed VS Code theme
  "editor.tabSize": 4,
  "editor.wordWrap": "on",
  "extensions.gallery.microsoft": false,     // Open VSX only
  "update.mode": "none"                      // never ask GitHub for a newer build
}
```

The Visual Studio Marketplace's terms of use limit it to Microsoft products. SabiCode can query it, but
Open VSX is the gallery it is built around.

| Environment variable | Effect |
| --- | --- |
| `SABICODE_USER_DATA_DIR` | Use another folder for settings, keybindings and state |
| `SABICODE_EXTENSIONS_DIR` | Use another folder for installed extensions |
| `SABICODE_BENCH=1` | Print startup phases and memory, then exit |
| `SABICODE_PERF_TRACE=1` | Print frame and background-work timings every 5 seconds |
| `SABICODE_LSP_TRACE=1` | Log every language-server message to stderr |
| `SABICODE_EXTHOST_TRACE=1` | Log every extension-host message to stderr |

## Architecture

A Cargo workspace of focused crates. Each one names the part of VS Code it rewrites.

| Crate | Responsibility |
| --- | --- |
| `sabicode` | The executable: settings, startup, platform setup |
| `sabicode-ui` | The GPUI workbench: every view, widget and panel, and the theme palette |
| `sabicode-core` | Commands, context keys, configuration, keybindings, JSONC, fuzzy scoring |
| `sabicode-buffer` | Rope text buffer, UTF-16 positions, undo and redo |
| `sabicode-editor` | Editor view model: cursors, selections, folding, find, decorations |
| `sabicode-syntax` | Language registry and a TextMate tokenizer for VS Code grammars |
| `sabicode-theme` | VS Code color themes, semantic token styling, Seti icons, Codicons |
| `sabicode-fs`, `sabicode-search` | File tree, encodings, file watching, Quick Open, search and replace |
| `sabicode-terminal`, `sabicode-git` | Pseudo-terminals and VT emulation; Git and quick diff |
| `sabicode-lsp`, `sabicode-dap`, `sabicode-tasks` | Language servers, debug adapters, tasks and problem matchers |
| `sabicode-marketplace` | Open VSX / Marketplace client, VSIX install, declarative contributions |
| `sabicode-exthost`, `sabicode-webview` | The Node.js extension host transport and extension webviews |

`exthost-runtime/` is the only JavaScript in the project: a thin shim that loads extensions and exposes
the `vscode` API. Decisions (activation, document selectors, which provider answers) are made in Rust.
[`map.md`](map.md) maps every subsystem to its source and to the VS Code code it ports;
[`docs/rust-rewrite-map.md`](docs/rust-rewrite-map.md) is the roadmap.

## Status and roadmap

SabiCode is young (0.1). It is used daily on Windows, which is the primary platform. The macOS and Linux
builds are produced by CI and see less use.

What is still missing before SabiCode can replace VS Code for everyday work is tracked in
[`todo.md`](todo.md). Further out: notebooks, extension webviews on Linux, semantic-token deltas, signed
and notarized packages, an `.AppImage`.

## FAQ

**Is SabiCode a fork of VS Code?** No, a port. VS Code's TypeScript is translated to Rust subsystem by
subsystem, following its sources; the only JavaScript left is the shim that runs extensions.

**Do my VS Code extensions work?** Themes, grammars, snippets and keybindings are read natively.
Extensions with code run in a Node.js host that implements the `vscode` API: commands, language features,
tree views, terminals, source control providers, webviews and custom editors are supported; notebooks and
proposed APIs are not yet.

**How is it different from Zed?** Zed is its own editor, with its own settings and extensions. SabiCode
keeps VS Code's workbench, settings and extensions, and draws them with Zed's UI framework, GPUI.

**Does SabiCode send any data?** No. There is no telemetry. It goes online from the Extensions view
(browsing, searching and installing from the gallery), to ask GitHub for the latest release (once after
startup and then every hour; `"update.mode": "none"` turns it off), and through the language servers,
debuggers and extensions you run.

**Why no AI?** SabiCode is an editor. Extensions can add what you want on top.

## Contributing

Issues and pull requests are welcome. A few rules keep the project what it is:

- **Rust first.** JavaScript is only for what must run inside the extension host.
- **Measure.** Changes on the startup or typing path come with numbers (`SABICODE_BENCH`,
  `SABICODE_PERF_TRACE`), memory included.

## License

SabiCode is released under the [MIT License](LICENSE). It is derived from
[Code - OSS](https://github.com/microsoft/vscode), © Microsoft Corporation, also MIT licensed.

SabiCode is not affiliated with or endorsed by Microsoft. "Visual Studio Code" and "VS Code" are
trademarks of Microsoft Corporation. Bundled fonts are licensed under the SIL Open Font License
(`assets/fonts/OFL-*.txt`); Codicons under CC BY 4.0; Seti file icons under the MIT License.

<p align="center"><br><img alt="" src="docs/brand/png/sabicode-torii-sin-fondo-64.png" width="32"></p>
