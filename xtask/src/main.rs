//! Build tooling (Phase 7): `cargo run -p xtask -- <command>`
//!
//! - `dist`: release build + portable package `dist/SabiCode-<version>-<target>/` (exe, `assets/`,
//!   `exthost-runtime/`, the declarative parts of the built-in extensions, SabiCode's own `extensions/`, and
//!   the platform icon from `resources/`) zipped next to it, plus the platform's installer: on Windows the
//!   User Installer `SabiCodeUserSetup-<arch>-<version>.exe` from `resources/win32/sabicode.iss` (Inno Setup 6,
//!   ported from VS Code's `build/win32/code.iss`; skipped locally when `ISCC.exe` is missing), on macOS a
//!   `.dmg` with `SabiCode.app`, on Linux a `.deb` (when `dpkg-deb` is installed).
//! - `bench [runs]`: release build, then launches SabiCode `runs` times with `SABICODE_BENCH=1` and reports
//!   time-to-first-frame and working set (median). `scripts/bench.ps1` compares against VS Code.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("workspace root").to_path_buf()
}

fn version() -> String {
    let toml = fs::read_to_string(root().join("Cargo.toml")).unwrap_or_default();
    toml.lines()
        .skip_while(|l| !l.starts_with("[workspace.package]"))
        .find_map(|l| l.strip_prefix("version = ").map(|v| v.trim_matches('"').to_string()))
        .unwrap_or_else(|| "0.0.0".into())
}

fn target() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "sabicode.exe" } else { "sabicode" }
}

fn cargo_build_release() -> Result<(), String> {
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "--release", "-p", "sabicode"])
        .current_dir(root())
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err("cargo build --release failed".into()) }
}

fn copy_dir(src: &Path, dst: &Path, keep: &dyn Fn(&Path) -> bool) -> std::io::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        if !keep(&path) {
            continue;
        }
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            bytes += copy_dir(&path, &to, keep)?;
        } else {
            fs::create_dir_all(dst)?;
            bytes += fs::copy(&path, &to)?;
        }
    }
    Ok(bytes)
}

/// Built-in extensions without their sources: manifests, NLS, grammars, themes, snippets, icons, fonts.
fn keep_extension_file(p: &Path) -> bool {
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if p.is_dir() {
        return !matches!(name.as_str(), "src" | "test" | "tests" | "build" | "node_modules" | ".vscode" | "out" | "media-src");
    }
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "json" | "tmlanguage" | "plist" | "code-snippets" | "ttf" | "woff" | "svg" | "png")
        && !name.starts_with("tsconfig")
        && name != "package-lock.json"
        && name != "cgmanifest.json"
}

fn zip_dir(dir: &Path, zip_path: &Path) -> Result<(), String> {
    let file = fs::File::create(zip_path).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let base = dir.parent().unwrap_or(dir);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            // Keep Unix permissions, so the Linux / macOS executable stays executable after unzipping.
            #[cfg(unix)]
            let opts = {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&p).map(|m| m.permissions().mode()).unwrap_or(0o644);
                opts.clone().unix_permissions(mode & 0o777)
            };
            zip.start_file(name, opts).map_err(|e| e.to_string())?;
            zip.write_all(&fs::read(&p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        }
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// File types the installer registers SabiCode for ("Open with", `associatewithfiles`), with the label of
/// their `<Label> Source File` description: the list of VS Code's `build/win32/code.iss`.
const FILE_ASSOCIATIONS: &[(&str, &str)] = &[

    ("ascx", "ASCX"), ("asp", "ASP"), ("aspx", "ASPX"), ("bash", "Bash"),
    ("bash_login", "Bash Login"), ("bash_logout", "Bash Logout"), ("bash_profile", "Bash Profile"), ("bashrc", "Bash RC"),
    ("bib", "BibTeX"), ("bowerrc", "Bower RC"), ("c++", "C++"), ("c", "C"),
    ("cc", "C++"), ("cfg", "Configuration"), ("cjs", "JavaScript"), ("clj", "Clojure"),
    ("cljs", "ClojureScript"), ("cljx", "CLJX"), ("clojure", "Clojure"), ("cls", "LaTeX"),
    ("code-workspace", "Code Workspace"), ("cmake", "CMake"), ("coffee", "CoffeeScript"), ("config", "Configuration"),
    ("containerfile", "Containerfile"), ("cpp", "C++"), ("cs", "C#"), ("cshtml", "CSHTML"),
    ("csproj", "C# Project"), ("css", "CSS"), ("csv", "Comma Separated Values"), ("csx", "C# Script"),
    ("ctp", "CakePHP Template"), ("cxx", "C++"), ("dart", "Dart"), ("diff", "Diff"),
    ("dockerfile", "Dockerfile"), ("dot", "Dot"), ("dtd", "Document Type Definition"), ("editorconfig", "Editor Config"),
    ("edn", "Extensible Data Notation"), ("erb", "Ruby"), ("eyaml", "Hiera Eyaml"), ("eyml", "Hiera Eyaml"),
    ("fs", "F#"), ("fsi", "F# Signature"), ("fsscript", "F# Script"), ("fsx", "F# Script"),
    ("gemspec", "Gemspec"), ("gitattributes", "Git Attributes"), ("gitconfig", "Git Config"), ("gitignore", "Git Ignore"),
    ("go", "Go"), ("gradle", "Gradle"), ("groovy", "Groovy"), ("h", "C Header"),
    ("handlebars", "Handlebars"), ("hbs", "Handlebars"), ("h++", "C++ Header"), ("hh", "C++ Header"),
    ("hpp", "C++ Header"), ("htm", "HTML"), ("html", "HTML"), ("hxx", "C++ Header"),
    ("ini", "INI"), ("ipynb", "Jupyter"), ("jade", "Jade"), ("jav", "Java"),
    ("java", "Java"), ("js", "JavaScript"), ("jsx", "JavaScript"), ("jscsrc", "JSCS RC"),
    ("jshintrc", "JSHint RC"), ("jshtm", "JavaScript HTML Template"), ("json", "JSON"), ("jsp", "Java Server Pages"),
    ("less", "LESS"), ("log", "Log file"), ("lua", "Lua"), ("m", "Objective C"),
    ("makefile", "Makefile"), ("markdown", "Markdown"), ("md", "Markdown"), ("mdoc", "MDoc"),
    ("mdown", "Markdown"), ("mdtext", "Markdown"), ("mdtxt", "Markdown"), ("mdwn", "Markdown"),
    ("mk", "Makefile"), ("mkd", "Markdown"), ("mkdn", "Markdown"), ("ml", "OCaml"),
    ("mli", "OCaml"), ("mjs", "JavaScript"), ("npmignore", "NPM Ignore"), ("php", "PHP"),
    ("phtml", "PHP HTML"), ("pl", "Perl"), ("pl6", "Perl 6"), ("plist", "Properties file"),
    ("pm", "Perl Module"), ("pm6", "Perl 6 Module"), ("pod", "Perl POD"), ("pp", "Perl"),
    ("profile", "Profile"), ("properties", "Properties"), ("ps1", "PowerShell"), ("psd1", "PowerShell Module Manifest"),
    ("psgi", "Perl CGI"), ("psm1", "PowerShell Module"), ("py", "Python"), ("pyi", "Python"),
    ("r", "R"), ("rb", "Ruby"), ("rhistory", "R History"), ("rprofile", "R Profile"),
    ("rs", "Rust"), ("rst", "Restructured Text"), ("rt", "Rich Text"), ("sass", "Sass"),
    ("scss", "Sass"), ("sh", "SH"), ("shtml", "SHTML"), ("sql", "SQL"),
    ("svg", "SVG"), ("t", "Perl"), ("tex", "LaTeX"), ("ts", "TypeScript"),
    ("toml", "Toml"), ("tsx", "TypeScript"), ("txt", "Text"), ("vb", "Visual Basic"),
    ("vue", "VUE"), ("wxi", "WiX Include"), ("wxl", "WiX Localization"), ("wxs", "WiX"),
    ("xaml", "XAML"), ("xhtml", "HTML"), ("xml", "XML"), ("yaml", "Yaml"),
    ("yml", "Yaml"), ("zsh", "ZSH"),
];

/// The `[Registry]` lines of the file associations, included by `resources/win32/sabicode.iss`
/// (`code.iss` writes the same seven values per type; the icon is SabiCode's own).
fn inno_associations() -> String {
    let mut out = String::new();
    for (ext, label) in FILE_ASSOCIATIONS {
        let progid = format!("{{#RegValueName}}.{ext}");
        let task = "Tasks: associatewithfiles";
        out.push_str(&format!(
            r#"Root: HKCU; Subkey: "Software\Classes\.{ext}\OpenWithProgids"; ValueType: none; ValueName: "{{#RegValueName}}"; Flags: deletevalue uninsdeletevalue; {task}
Root: HKCU; Subkey: "Software\Classes\.{ext}\OpenWithProgids"; ValueType: string; ValueName: "{progid}"; ValueData: ""; Flags: uninsdeletevalue; {task}
Root: HKCU; Subkey: "Software\Classes\{progid}"; ValueType: string; ValueName: ""; ValueData: "{{cm:SourceFile,{label}}}"; Flags: uninsdeletekey; {task}
Root: HKCU; Subkey: "Software\Classes\{progid}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{{app}}\{{#ExeBasename}}.exe,0"; {task}
Root: HKCU; Subkey: "Software\Classes\{progid}\shell\open"; ValueType: string; ValueName: "Icon"; ValueData: """{{app}}\{{#ExeBasename}}.exe"""; {task}
Root: HKCU; Subkey: "Software\Classes\{progid}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{{app}}\{{#ExeBasename}}.exe"" ""%1"""; {task}
"#
        ));
    }
    out
}

/// `bin\sabicode.cmd` (VS Code's `bin\code.cmd`): `sabicode [paths]` from any terminal once `bin` is on the
/// PATH. `start` returns right away instead of waiting for the window to close.
const WINDOWS_CLI_CMD: &str = "@echo off\r\nstart \"\" \"%~dp0..\\sabicode.exe\" %*\r\n";

/// Inno Setup 6's command-line compiler: `ISCC` from the environment, the PATH, or a default install folder.
fn find_iscc() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ISCC").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    find_on_path("ISCC.exe").or_else(|| {
        let dirs = [("ProgramFiles(x86)", ""), ("ProgramFiles", ""), ("LOCALAPPDATA", "Programs")];
        dirs.iter().find_map(|(var, sub)| {
            let p = PathBuf::from(std::env::var_os(var)?).join(sub).join("Inno Setup 6").join("ISCC.exe");
            p.is_file().then_some(p)
        })
    })
}

/// Builds `dist/SabiCodeUserSetup-<arch>-<version>.exe` from `resources/win32/sabicode.iss`.
fn windows_installer(iscc: &Path, stage: &Path, out: &Path, version: &str) -> Result<PathBuf, String> {
    let arch = if std::env::consts::ARCH == "aarch64" { "arm64" } else { "x64" };
    let base = format!("SabiCodeUserSetup-{arch}-{version}");
    let assoc = out.join("sabicode-associations.iss");
    fs::write(&assoc, inno_associations()).map_err(|e| e.to_string())?;
    let raw_version: String = version.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let root = root();
    let status = Command::new(iscc)
        .arg("/Q")
        .arg(format!("/DVersion={version}"))
        .arg(format!("/DRawVersion={raw_version}"))
        .arg(format!("/DArch={arch}"))
        .arg(format!("/DSourceDir={}", stage.display()))
        .arg(format!("/DRepoDir={}", root.display()))
        .arg(format!("/DOutputDir={}", out.display()))
        .arg(format!("/DOutputBaseFilename={base}"))
        .arg(format!("/DAssociationsFile={}", assoc.display()))
        .arg(root.join("resources/win32/sabicode.iss"))
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("Inno Setup failed to build the installer".into());
    }
    Ok(out.join(format!("{base}.exe")))
}
fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

fn dist() -> Result<(), String> {
    cargo_build_release()?;
    let root = root();
    let version = version();
    let name = format!("SabiCode-{version}-{}", target());
    let out = root.join("dist");
    let stage = out.join(&name);
    let _ = fs::remove_dir_all(&stage);
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

    fs::copy(root.join("target/release").join(exe_name()), stage.join(exe_name())).map_err(|e| format!("copy exe: {e}"))?;
    let all = |_: &Path| true;
    copy_dir(&root.join("assets"), &stage.join("assets"), &all).map_err(|e| e.to_string())?;
    copy_dir(&root.join("exthost-runtime"), &stage.join("exthost-runtime"), &|p: &Path| p.extension().is_none_or(|e| e != "py"))
        .map_err(|e| e.to_string())?;
    let ext_src = root.join("reference/vscode/extensions");
    let ext_bytes = if ext_src.is_dir() {
        copy_dir(&ext_src, &stage.join("extensions"), &keep_extension_file).map_err(|e| e.to_string())?
    } else {
        eprintln!("warning: reference/vscode/extensions not found; packaging without built-in extensions");
        0
    };
    // SabiCode's own built-in extensions (the Sumi / Washi color themes) merge into the same folder.
    let ext_bytes = ext_bytes + copy_dir(&root.join("extensions"), &stage.join("extensions"), &all).map_err(|e| e.to_string())?;
    // Platform icon and launcher (Windows embeds the icon in the exe instead).
    if cfg!(target_os = "linux") {
        fs::copy(root.join("resources/linux/sabicode.png"), stage.join("sabicode.png")).map_err(|e| format!("copy icon: {e}"))?;
        fs::write(stage.join("sabicode.desktop"), linux_desktop_entry("sabicode")).map_err(|e| e.to_string())?;
        fs::write(stage.join("install.sh"), LINUX_INSTALL_SH).map_err(|e| e.to_string())?;
        set_executable(&stage.join("install.sh"))?;
    }
    if cfg!(windows) {
        fs::create_dir_all(stage.join("bin")).map_err(|e| e.to_string())?;
        fs::write(stage.join("bin/sabicode.cmd"), WINDOWS_CLI_CMD).map_err(|e| e.to_string())?;
    }
    println!("staged {} (built-in extensions: {:.1} MB)", stage.display(), ext_bytes as f64 / 1_048_576.0);

    // macOS: the portable folder becomes `SabiCode.app/Contents/MacOS` (assets stay next to the executable,
    // where SabiCode looks for them) with the icon and `Info.plist` around it.
    let packaged = if cfg!(target_os = "macos") { mac_app_bundle(&stage, &out, &version)? } else { stage.clone() };
    let zip_path = out.join(format!("{name}.zip"));
    zip_dir(&packaged, &zip_path)?;
    let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    println!("portable zip: {} ({:.1} MB)", zip_path.display(), size as f64 / 1_048_576.0);

    // The installers. A CI build without the tool fails, so a release never goes out without its installer.
    let on_ci = std::env::var_os("CI").is_some();
    if cfg!(windows) {
        match find_iscc() {
            Some(iscc) => println!("installer: {}", windows_installer(&iscc, &stage, &out, &version)?.display()),
            None if on_ci => return Err("Inno Setup 6 (ISCC.exe) not found".into()),
            None => println!("installer: skipped (install Inno Setup 6, e.g. `winget install JRSoftware.InnoSetup`, or set ISCC)"),
        }
    } else if cfg!(target_os = "macos") {
        println!("disk image: {}", mac_dmg(&packaged, &out, &name)?.display());
    } else if cfg!(target_os = "linux") {
        match find_on_path("dpkg-deb") {
            Some(dpkg) => println!("deb: {}", linux_deb(&dpkg, &stage, &out, &version)?.display()),
            None => println!("deb: skipped (dpkg-deb not found); use the zip and its install.sh"),
        }
    }
    Ok(())
}

/// `chmod 755` (no-op on Windows, where the bit does not exist).
fn set_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    let _ = path;
    Ok(())
}

/// Builds `dist/sabicode_<version>_<arch>.deb`: the app in /opt/sabicode, `sabicode` in /usr/bin, the
/// desktop entry and icon, and the KDE / Cinnamon "Open with SabiCode" file manager actions.
fn linux_deb(dpkg: &Path, stage: &Path, out: &Path, version: &str) -> Result<PathBuf, String> {
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    };
    let pkg = out.join("deb-root");
    let _ = fs::remove_dir_all(&pkg);
    let all = |_: &Path| true;
    copy_dir(stage, &pkg.join("opt/sabicode"), &all).map_err(|e| e.to_string())?;
    for d in ["DEBIAN", "usr/bin", "usr/share/applications", "usr/share/icons/hicolor/512x512/apps", "usr/share/kio/servicemenus", "usr/share/nemo/actions"] {
        fs::create_dir_all(pkg.join(d)).map_err(|e| e.to_string())?;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("/opt/sabicode/sabicode", pkg.join("usr/bin/sabicode")).map_err(|e| e.to_string())?;
    let exe = "/opt/sabicode/sabicode";
    fs::write(pkg.join("usr/share/applications/sabicode.desktop"), linux_desktop_entry(exe)).map_err(|e| e.to_string())?;
    fs::copy(stage.join("sabicode.png"), pkg.join("usr/share/icons/hicolor/512x512/apps/sabicode.png")).map_err(|e| e.to_string())?;
    let kde = pkg.join("usr/share/kio/servicemenus/sabicode-open.desktop");
    fs::write(&kde, format!("[Desktop Entry]\nType=Service\nMimeType=all/all;\nActions=open\nX-KDE-ServiceTypes=KonqPopupMenu/Plugin\nX-KDE-Priority=TopLevel\n\n[Desktop Action open]\nName=Open with SabiCode\nIcon=sabicode\nExec={exe} %F\n"))
        .map_err(|e| e.to_string())?;
    set_executable(&kde)?;
    fs::write(
        pkg.join("usr/share/nemo/actions/sabicode.nemo_action"),
        format!("[Nemo Action]\nName=Open with SabiCode\nComment=Open in SabiCode\nExec={exe} %F\nIcon-Name=sabicode\nSelection=notnone\nExtensions=any;\n"),
    )
    .map_err(|e| e.to_string())?;
    let size_kb = dir_size(&pkg) / 1024;
    fs::write(
        pkg.join("DEBIAN/control"),
        format!(
            "Package: sabicode\nVersion: {version}\nArchitecture: {arch}\nMaintainer: SabiCode contributors\nInstalled-Size: {size_kb}\n\
             Depends: libgtk-3-0t64 | libgtk-3-0, libwebkit2gtk-4.1-0, libxkbcommon-x11-0, libssl3t64 | libssl3\n\
             Recommends: git\nSection: devel\nPriority: optional\nHomepage: https://github.com/RaymonDev/sabicode\n\
             Description: A port of Visual Studio Code to Rust\n The VS Code workbench and extensions, without Electron, telemetry or AI.\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    let deb = out.join(format!("sabicode_{version}_{arch}.deb"));
    let status = Command::new(dpkg)
        .args(["--root-owner-group", "--build"])
        .arg(&pkg)
        .arg(&deb)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&pkg);
    if status.success() { Ok(deb) } else { Err("dpkg-deb failed".into()) }
}

fn dir_size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => dir_size(&e.path()),
                    Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                    _ => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

/// The application menu entry; `MimeType` puts SabiCode under "Open With" for folders and text files.
fn linux_desktop_entry(exec: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=SabiCode\nGenericName=Code Editor\nComment=Forged in Rust\n\
         Exec={exec} %F\nIcon=sabicode\nTerminal=false\nCategories=Development;TextEditor;IDE;\n\
         Keywords=code;editor;vscode;rust;\nMimeType=text/plain;inode/directory;\nStartupWMClass=sabicode\n"
    )
}

/// `install.sh` in the Linux package: per-user install with menu entry and file manager integration.
const LINUX_INSTALL_SH: &str = r##"#!/bin/sh
# Installs SabiCode for the current user (no root needed):
#   ./install.sh               install or update
#   ./install.sh --uninstall   remove it
# The app goes to ~/.local/share/sabicode, `sabicode` to ~/.local/bin, and SabiCode is registered with the
# desktop (application menu, "Open With") and file managers ("Open with SabiCode").
set -eu
SRC=$(cd "$(dirname "$0")" && pwd)
DATA=${XDG_DATA_HOME:-$HOME/.local/share}
APP=$DATA/sabicode
BIN=$HOME/.local/bin
EXE=$APP/sabicode
NAUTILUS_SCRIPT="$DATA/nautilus/scripts/Open with SabiCode"

refresh() {
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$DATA/applications" || true
  command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" || true
}

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$BIN/sabicode" "$DATA/applications/sabicode.desktop" "$DATA/icons/hicolor/512x512/apps/sabicode.png" \
    "$DATA/kio/servicemenus/sabicode-open.desktop" "$DATA/nemo/actions/sabicode.nemo_action" "$NAUTILUS_SCRIPT"
  rm -rf "$APP"
  refresh
  echo "SabiCode was removed."
  exit 0
fi

if [ "$SRC" != "$APP" ]; then
  rm -rf "$APP"
  mkdir -p "$APP"
  cp -R "$SRC/." "$APP/"
fi
mkdir -p "$BIN" "$DATA/applications" "$DATA/icons/hicolor/512x512/apps" "$DATA/kio/servicemenus" \
  "$DATA/nemo/actions" "$DATA/nautilus/scripts"
ln -sf "$EXE" "$BIN/sabicode"
cp "$APP/sabicode.png" "$DATA/icons/hicolor/512x512/apps/sabicode.png"
sed "s|^Exec=.*|Exec=\"$EXE\" %F|" "$APP/sabicode.desktop" > "$DATA/applications/sabicode.desktop"

# "Open with SabiCode" in file managers: KDE Dolphin and Cinnamon Nemo get a menu entry, GNOME Files a
# script (right-click > Scripts). Every desktop also offers SabiCode under "Open With" for folders and
# text files.
cat > "$DATA/kio/servicemenus/sabicode-open.desktop" <<EOF
[Desktop Entry]
Type=Service
MimeType=all/all;
Actions=open
X-KDE-ServiceTypes=KonqPopupMenu/Plugin
X-KDE-Priority=TopLevel

[Desktop Action open]
Name=Open with SabiCode
Icon=sabicode
Exec="$EXE" %F
EOF
chmod +x "$DATA/kio/servicemenus/sabicode-open.desktop"
cat > "$DATA/nemo/actions/sabicode.nemo_action" <<EOF
[Nemo Action]
Name=Open with SabiCode
Comment=Open in SabiCode
Exec="$EXE" %F
Icon-Name=sabicode
Selection=notnone
Extensions=any;
EOF
cat > "$NAUTILUS_SCRIPT" <<EOF
#!/bin/sh
[ \$# -gt 0 ] || set -- "\$PWD"
exec "$EXE" "\$@"
EOF
chmod +x "$NAUTILUS_SCRIPT"
refresh

echo "SabiCode is installed. Open it from the application menu or run: sabicode [folder]"
case ":$PATH:" in
  *":$BIN:"*) ;;
  *) echo "Note: $BIN is not on your PATH; add it to run 'sabicode' from a terminal." ;;
esac
"##;

/// Wraps the staged folder into `dist/SabiCode.app` and returns the bundle's path.
fn mac_app_bundle(stage: &Path, out: &Path, version: &str) -> Result<PathBuf, String> {
    let app = out.join("SabiCode.app");
    let _ = fs::remove_dir_all(&app);
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("Resources")).map_err(|e| e.to_string())?;
    fs::rename(stage, contents.join("MacOS")).map_err(|e| format!("bundle: {e}"))?;
    fs::copy(root().join("resources/darwin/sabicode.icns"), contents.join("Resources/sabicode.icns"))
        .map_err(|e| format!("copy icon: {e}"))?;
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>SabiCode</string>
  <key>CFBundleDisplayName</key><string>SabiCode</string>
  <key>CFBundleIdentifier</key><string>dev.sabicode.SabiCode</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleExecutable</key><string>sabicode</string>
  <key>CFBundleIconFile</key><string>sabicode</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
"#
    );
    fs::write(contents.join("Info.plist"), plist).map_err(|e| e.to_string())?;
    Ok(app)
}

/// `dist/<name>.dmg`: a compressed disk image with `SabiCode.app` next to a link to `/Applications`, so
/// installing is dragging one onto the other.
fn mac_dmg(app: &Path, out: &Path, name: &str) -> Result<PathBuf, String> {
    let volume = out.join("dmg");
    let _ = fs::remove_dir_all(&volume);
    fs::create_dir_all(&volume).map_err(|e| e.to_string())?;
    // `ditto` keeps the bundle's permissions, symlinks and extended attributes.
    let copied = Command::new("ditto").arg(app).arg(volume.join("SabiCode.app")).status().map_err(|e| e.to_string())?;
    if !copied.success() {
        return Err("ditto failed to copy SabiCode.app".into());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", volume.join("Applications")).map_err(|e| e.to_string())?;
    let dmg = out.join(format!("{name}.dmg"));
    let _ = fs::remove_file(&dmg);
    let status = Command::new("hdiutil")
        .args(["create", "-volname", "SabiCode", "-fs", "HFS+", "-format", "UDZO", "-ov", "-srcfolder"])
        .arg(&volume)
        .arg(&dmg)
        .status()
        .map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&volume);
    if status.success() { Ok(dmg) } else { Err("hdiutil failed to create the disk image".into()) }
}

fn bench(runs: usize) -> Result<(), String> {
    cargo_build_release()?;
    let exe = root().join("target/release").join(exe_name());
    let mut frames = Vec::new();
    let mut mems = Vec::new();
    for i in 0..runs {
        // stdout goes to a file, not a pipe: children SabiCode spawns (git, language servers) inherit the
        // handle on Windows and would keep a pipe open after the app exits.
        let report = std::env::temp_dir().join(format!("sabicode-bench-{}.txt", std::process::id()));
        let file = fs::File::create(&report).map_err(|e| e.to_string())?;
        let status = Command::new(&exe)
            .arg(root())
            .env("SABICODE_BENCH", "1")
            .stdout(file)
            .stdin(std::process::Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        let text = fs::read_to_string(&report).unwrap_or_default();
        let _ = fs::remove_file(&report);
        let line = text.lines().find(|l| l.starts_with("first_frame_ms=")).ok_or_else(|| format!("run {i}: no report ({status})"))?;
        let get = |k: &str| line.split_whitespace().find_map(|kv| kv.strip_prefix(k)).and_then(|v| v.parse::<f64>().ok());
        if let (Some(f), Some(m)) = (get("first_frame_ms="), get("working_set_mb=")) {
            println!("run {}: first frame {f:.0} ms, working set {m:.1} MB", i + 1);
            frames.push(f);
            mems.push(m);
        }
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v.get(v.len() / 2).copied().unwrap_or(0.0)
    };
    println!("median: first frame {:.0} ms, working set {:.1} MB ({} runs)", median(&mut frames), median(&mut mems), frames.len());
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("dist") => dist(),
        Some("bench") => bench(args.get(1).and_then(|n| n.parse().ok()).unwrap_or(5)),
        _ => Err("usage: cargo run -p xtask -- <dist | bench [runs]>".into()),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn association_lines_match_code_iss() {
        let lines = inno_associations();
        assert_eq!(lines.lines().count(), FILE_ASSOCIATIONS.len() * 6);
        assert!(lines.contains(
            r#"Root: HKCU; Subkey: "Software\Classes\.rs\OpenWithProgids"; ValueType: string; ValueName: "{#RegValueName}.rs"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associatewithfiles"#
        ));
        assert!(lines.contains(
            r#"Root: HKCU; Subkey: "Software\Classes\{#RegValueName}.rs\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#ExeBasename}.exe"" ""%1"""; Tasks: associatewithfiles"#
        ));
        assert!(lines.contains(r#"ValueData: "{cm:SourceFile,Rust}""#));
        // A label is an argument of `{cm:SourceFile,...}`: a comma or a brace would break it.
        assert!(FILE_ASSOCIATIONS.iter().all(|(e, l)| !e.is_empty() && !l.contains([',', '{', '}', '"'])));
    }

    #[test]
    fn windows_cli_starts_the_exe_next_to_bin() {
        assert_eq!(WINDOWS_CLI_CMD, "@echo off\r\nstart \"\" \"%~dp0..\\sabicode.exe\" %*\r\n");
    }
}
