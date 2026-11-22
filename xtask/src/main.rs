//! Build tooling (Phase 7): `cargo run -p xtask -- <command>`
//!
//! - `dist`: release build + portable package `dist/SabiCode-<version>-<target>/` (exe, `assets/`,
//!   `exthost-runtime/`, the declarative parts of the built-in extensions, SabiCode's own `extensions/`, and
//!   the platform icon from `resources/`) zipped next to it. On Windows, writes `dist/sabicode.wxs` and, if
//!   the WiX v4+ CLI (`wix`) is installed, builds an `.msi` from it (icon: `resources/win32/sabicode-installer.ico`).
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

/// WiX v4 source: per-user install under `%LOCALAPPDATA%\Programs\SabiCode` with a Start menu shortcut.
fn wix_source(stage: &Path, version: &str, icon: &Path) -> String {
    fn component_tree(dir: &Path, stage: &Path, id: &mut usize, out: &mut String, indent: usize) {
        let pad = " ".repeat(indent);
        let mut entries: Vec<_> = fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        entries.sort();
        for p in entries {
            let name = p.file_name().unwrap().to_string_lossy().replace('&', "&amp;");
            if p.is_dir() {
                *id += 1;
                out.push_str(&format!("{pad}<Directory Id=\"d{id}\" Name=\"{name}\">\n"));
                component_tree(&p, stage, id, out, indent + 2);
                out.push_str(&format!("{pad}</Directory>\n"));
            } else {
                *id += 1;
                let src = p.strip_prefix(stage).unwrap().to_string_lossy();
                out.push_str(&format!("{pad}<Component Id=\"c{id}\" Guid=\"*\"><File Id=\"f{id}\" Source=\"$(var.Stage)\\{src}\" /></Component>\n"));
            }
        }
    }
    let mut tree = String::new();
    let mut id = 0;
    component_tree(stage, stage, &mut id, &mut tree, 8);
    let icon = icon.display();
    format!(
        r#"<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">
  <Package Name="SabiCode" Manufacturer="SabiCode Contributors" Version="{version}" UpgradeCode="6f3d1c52-8a4b-4c1e-9d2f-5a7b0e9c3d11" Scope="perUser">
    <MajorUpgrade DowngradeErrorMessage="A newer version of SabiCode is already installed." />
    <MediaTemplate EmbedCab="yes" />
    <Icon Id="SabiCodeIcon" SourceFile="{icon}" />
    <Property Id="ARPPRODUCTICON" Value="SabiCodeIcon" />
    <StandardDirectory Id="LocalAppDataFolder">
      <Directory Id="ProgramsDir" Name="Programs">
        <Directory Id="INSTALLFOLDER" Name="SabiCode">
{tree}        </Directory>
      </Directory>
    </StandardDirectory>
    <StandardDirectory Id="ProgramMenuFolder">
      <Component Id="StartMenuShortcut" Guid="*">
        <Shortcut Id="SabiCodeShortcut" Name="SabiCode" Description="An editor that ages well." Target="[INSTALLFOLDER]sabicode.exe" WorkingDirectory="INSTALLFOLDER" Icon="SabiCodeIcon" />
        <RegistryValue Root="HKCU" Key="Software\SabiCode" Name="installed" Type="integer" Value="1" KeyPath="yes" />
      </Component>
    </StandardDirectory>
    <Feature Id="Main">
      <ComponentGroupRef Id="AppFiles" />
      <ComponentRef Id="StartMenuShortcut" />
    </Feature>
  </Package>
  <Fragment>
    <ComponentGroup Id="AppFiles" Directory="INSTALLFOLDER" />
  </Fragment>
</Wix>
"#
    )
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
        fs::write(stage.join("sabicode.desktop"), LINUX_DESKTOP_ENTRY).map_err(|e| e.to_string())?;
    }
    println!("staged {} (built-in extensions: {:.1} MB)", stage.display(), ext_bytes as f64 / 1_048_576.0);

    // macOS: the portable folder becomes `SabiCode.app/Contents/MacOS` (assets stay next to the executable,
    // where SabiCode looks for them) with the icon and `Info.plist` around it.
    let packaged = if cfg!(target_os = "macos") { mac_app_bundle(&stage, &out, &version)? } else { stage.clone() };
    let zip_path = out.join(format!("{name}.zip"));
    zip_dir(&packaged, &zip_path)?;
    let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    println!("portable zip: {} ({:.1} MB)", zip_path.display(), size as f64 / 1_048_576.0);

    if cfg!(windows) {
        let wxs = out.join("sabicode.wxs");
        fs::write(&wxs, wix_source(&stage, &version, &root.join("resources/win32/sabicode-installer.ico"))).map_err(|e| e.to_string())?;
        match find_on_path("wix.exe") {
            Some(wix) => {
                let msi = out.join(format!("{name}.msi"));
                let status = Command::new(wix)
                    .args(["build", &wxs.to_string_lossy(), "-d", &format!("Stage={}", stage.display()), "-o", &msi.to_string_lossy()])
                    .status()
                    .map_err(|e| e.to_string())?;
                if status.success() {
                    println!("installer: {}", msi.display());
                } else {
                    return Err("wix build failed".into());
                }
            }
            None => println!("msi: skipped (install the WiX toolset: `dotnet tool install --global wix`); source written to {}", wxs.display()),
        }
    } else {
        println!("installers: .dmg / .AppImage / .deb need platform tools; use the portable zip on this platform");
    }
    Ok(())
}

const LINUX_DESKTOP_ENTRY: &str = "[Desktop Entry]
Type=Application
Name=SabiCode
GenericName=Code Editor
Comment=An editor that ages well.
Exec=sabicode %F
Icon=sabicode
Terminal=false
Categories=Development;TextEditor;IDE;
MimeType=text/plain;inode/directory;
StartupWMClass=sabicode
";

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
