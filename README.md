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
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-sumi.png">
    <img alt="SabiCode with the Washi and Sumi themes" src="docs/images/screenshot-washi.png" width="900">
  </picture>
</p>

---

## Why SabiCode

錆 *sabi* is Japanese for rust, the language SabiCode is written in. It is also half of *wabi-sabi*, the
aesthetic that finds beauty in simple, honest things and in the patina that use leaves on them. A *sabi*
object is not old: it has been used, and it is better for it.

SabiCode is a port of VS Code (Code - OSS 1.148.0) to Rust: its subsystems are translated from the VS Code
sources into a native application built on
[GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), the GPU-accelerated UI framework
behind Zed. The workbench layout, the keybindings, the settings files, the color themes, the grammars and the extension API are the ones you
already know. What changes is what runs underneath:

- **No Chromium.** The interface is drawn by the GPU from Rust. One process instead of a browser.
- **No telemetry.** Nothing is collected and nothing is sent.
- **No AI.** No Copilot, no chat panels, no agents in the editor.
- **Your extensions still work.** Themes, grammars, snippets and keybindings are read natively; extensions
  with code run in a small Node.js host that speaks the `vscode` API.

## Principles

Four ideas from Japanese aesthetics decide every design, product and engineering question.

| | Principle | In SabiCode |
| :-: | --- | --- |
| 簡素 | **Kanso** · keep only what is essential | The interface steps back so the code can lead. No decorative badges, counters that ask for nothing, or color that means nothing. |
| 渋い | **Shibui** · quiet beauty | Muted mineral pigments, never neon. One-pixel borders instead of shadows. No gradients, no celebration animations. |
| 錆 | **Sabi** · patina as proof of use | Memory safety and no garbage collector, so the editor starts as fast in five years as it does today. Reliability is the aesthetic. |
| 円相 | **Ensō** · the open circle | Open source and extensible. What is left open is completed by the community, through the same extensions VS Code uses. |

The palette has no invented colors: every tone is a traditional Japanese pigment born from oxidation.
Two themes ship with the editor, **Sumi** (墨, ink, the default) and **Washi** (和紙, paper).

| Token | Pigment | Use |
| --- | --- | --- |
| ![](https://img.shields.io/badge/-%20%20%20%20-E07445?style=flat-square) `sabi` | Iron rust | Cursor, focus, the primary action. Used sparingly. |
| ![](https://img.shields.io/badge/-%20%20%20%20-72B8A6?style=flat-square) `rokusho` | Copper verdigris | Strings, success, added lines |
| ![](https://img.shields.io/badge/-%20%20%20%20-D9A848?style=flat-square) `odo` | Yellow ochre | Numbers, constants, warnings |
| ![](https://img.shields.io/badge/-%20%20%20%20-8FA8D6?style=flat-square) `konjo` | Prussian blue | Functions, links |
| ![](https://img.shields.io/badge/-%20%20%20%20-F08C7C?style=flat-square) `bengara` | Red iron oxide | Errors, deleted lines |
| ![](https://img.shields.io/badge/-%20%20%20%20-D492AE?style=flat-square) `ebicha` | Maroon | Types, lifetimes |

Type is set in [IBM Plex Sans](https://fonts.google.com/specimen/IBM+Plex+Sans) for the interface,
[IBM Plex Mono](https://fonts.google.com/specimen/IBM+Plex+Mono) for code and
[Shippori Mincho](https://fonts.google.com/specimen/Shippori+Mincho) for display.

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
| Download | **10.8 MB** zip | | |

```mermaid
%%{init: {"themeVariables": {"xyChart": {"plotColorPalette": "#E07445"}}}}%%
xychart-beta
    title "Private memory after startup (MB, lower is better)"
    x-axis ["SabiCode", "VS Code"]
    y-axis "MB" 0 --> 1700
    bar [204, 1603]
```

<details>
<summary><b>Method</b></summary>

- Intel Core i7-13620H, 32 GB RAM, Windows 11 Pro, on AC power. Release build of SabiCode; VS Code
  1.147.0 (user setup).
- Each editor is launched 7 times with fresh user-data and extensions folders, on the same workspace.
  Reported values are medians.
- Both editors are started the way a shortcut starts them (through the shell). *Time to window* is
  measured from outside, from the moment Windows creates the process until it has a visible top-level
  window. Memory is summed over the whole process tree 5 seconds later (VS Code: main, GPU, renderer,
  extension host and utility processes; SabiCode: the editor and its integrated terminal's shell).
- Inside SabiCode the window appears about 150 ms after `main` starts and the first frame is drawn about
  20 ms later. Most of that time is the GPU device, the window and the system font collection; settings,
  grammars and themes are read on another thread meanwhile. An idle editor sleeps until something
  happens instead of polling.

Run it yourself on Windows (VS Code must be installed):

```powershell
pwsh scripts/bench.ps1 -Runs 7
```

`SABICODE_BENCH=1` makes SabiCode print its own startup phases and exit, and
`SABICODE_PERF_TRACE=1` prints frame and background-work timings every 5 seconds.
</details>

## Features

**Editor.** Rope-based buffer with multi-cursor editing (`Ctrl+D`), auto-indent, comment toggling, folding, find and replace, split editor groups, minimap, breadcrumbs, quick
diff in the gutter and the empty-editor watermark. TextMate highlighting for every language VS Code ships
a grammar for, plus semantic highlighting from language servers.

**Workbench.** Explorer with Seti file icons, Quick Open (`Ctrl+P`), the Command Palette
(`Ctrl+Shift+P`), workspace search and replace, the Problems and Output panels, the Outline, and VS Code's
keybindings, `settings.json` and `keybindings.json`.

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

**Source control and terminal.** Git staging, commits and branch status from the Source Control view,
with diff markers in the editor. An integrated terminal on real pseudo-terminals (ConPTY on Windows),
with full VT100/xterm emulation, 256 and true colors and multiple sessions.

**Debugging and tasks.** A Debug Adapter Protocol client driven by `launch.json`: breakpoints, variables,
watch expressions, call stack, the debug toolbar and the Debug Console. Tasks from `tasks.json` and
detected npm and Cargo tasks, with VS Code's problem matchers feeding the Problems panel.

## Install

Numbered versions are published on the [Releases](https://github.com/RaymonDev/sabicode/releases) page.
The latest build of `main` is always available as the
[Nightly](https://github.com/RaymonDev/sabicode/releases/tag/nightly) pre-release, replaced on every push;
it may be unstable.

| Platform | Package |
| --- | --- |
| Windows 10/11, x64 | `SabiCode-<version>-windows-x86_64.zip`, or the `.msi` per-user installer |
| macOS 11+, Apple silicon | `SabiCode-<version>-macos-aarch64.zip` containing `SabiCode.app` |
| Linux, x64 | `SabiCode-<version>-linux-x86_64.zip` (built on Ubuntu 24.04, glibc 2.39) |

### Windows

Unzip anywhere and run `sabicode.exe`, or run the `.msi` to install for your user with a Start menu
entry. The builds are not code-signed yet, so SmartScreen may ask for confirmation: choose
**More info → Run anyway**.

### macOS

Unzip and move `SabiCode.app` to `/Applications`. The app is not notarized yet; on first launch
right-click it and choose **Open**, or clear the quarantine flag:

```sh
xattr -dr com.apple.quarantine /Applications/SabiCode.app
```

### Linux

SabiCode needs the GTK 3 and WebKitGTK 4.1 runtime libraries (`libwebkit2gtk-4.1-0` on Debian and
Ubuntu, `webkit2gtk4.1` on Fedora, `webkit2gtk-4.1` on Arch). Most desktops already have the rest.

```sh
unzip SabiCode-*-linux-x86_64.zip -d ~/.local/share
~/.local/share/SabiCode-*-linux-x86_64/sabicode ~/code/my-project
```

To add it to your application menu, copy `sabicode.desktop` to `~/.local/share/applications`, point its
`Exec=` line at the binary and copy `sabicode.png` to `~/.local/share/icons`.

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
tracks. To build the portable package (and, on Windows, the WiX installer source):

```sh
cargo run -p xtask -- dist           # → dist/SabiCode-<version>-<os>-<arch>.zip
cargo test --workspace
```

## Configuration

SabiCode reads the same files as VS Code, in its own folders, so it never touches an existing VS Code
setup.

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Settings and keybindings | `%APPDATA%\SabiCode\User` | `~/Library/Application Support/SabiCode/User` | `~/.config/SabiCode/User` |
| Extensions | `%USERPROFILE%\.sabicode\extensions` | `~/.sabicode/extensions` | `~/.sabicode/extensions` |

Workspace settings in `.vscode/settings.json`, `launch.json` and `tasks.json` are read as they are.

```jsonc
{
  "workbench.colorTheme": "SabiCode Sumi",   // or "SabiCode Washi", or any installed VS Code theme
  "editor.tabSize": 4,
  "extensions.gallery.microsoft": false      // Open VSX only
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

## Status

SabiCode is young (0.1). It is used daily on Windows, which is the primary platform. The macOS and Linux
builds are produced by CI and see less use.

Known gaps: notebooks; extension webviews on Linux; semantic-token deltas; signed and notarized
packages; `.dmg` and `.AppImage` installers.

## Contributing

Issues and pull requests are welcome. A few rules keep the project what it is:

- **Port, don't guess.** Behavior is translated from the VS Code sources it replaces, not rewritten from
  memory. Cite the file you ported.
- **Rust first.** JavaScript is only for what must run inside the extension host.
- **Measure.** Changes on the startup or typing path come with numbers (`SABICODE_BENCH`,
  `SABICODE_PERF_TRACE`), memory included.
- **Follow the brand.** Colors come from theme keys, never literals; copy is calm, direct and free of
  exclamation marks.

## License

SabiCode is released under the [MIT License](LICENSE). It is derived from
[Code - OSS](https://github.com/microsoft/vscode), © Microsoft Corporation, also MIT licensed.

SabiCode is not affiliated with or endorsed by Microsoft. "Visual Studio Code" and "VS Code" are
trademarks of Microsoft Corporation. Bundled fonts are licensed under the SIL Open Font License
(`assets/fonts/OFL-*.txt`); Codicons under CC BY 4.0; Seti file icons under the MIT License.

<p align="center"><br><img alt="" src="docs/brand/png/sabicode-torii-sin-fondo-64.png" width="32"></p>
