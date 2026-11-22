//! Windows build settings for `sabicode.exe`.
//!
//! - Stack: the UI thread compiles TextMate grammars and runs `fancy-regex` matches, which recurse deeply for
//!   large grammars (Go, C++). Windows gives the main thread only 1 MB by default (Linux/macOS: 8 MB), which
//!   overflowed when opening a `.go` file; reserve 8 MB like the other platforms.
//! - Resources: the app icon (`resources/win32/sabicode.ico`, the torii without background, as the brand
//!   manual asks for the Windows taskbar) and a VERSIONINFO block, so Explorer and Task Manager show
//!   "SabiCode". The `.res` file is written here in Rust (no `rc.exe`, no C toolchain) and handed to
//!   `link.exe`, which accepts compiled resources as plain inputs. GPUI loads the window icon from
//!   resource id 1.

use std::path::{Path, PathBuf};

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    if target.contains("windows-msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let ico = manifest.join("../../resources/win32/sabicode.ico");
        println!("cargo:rerun-if-changed={}", ico.display());
        let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("sabicode.res");
        match write_res(&ico, &out) {
            Ok(()) => println!("cargo:rustc-link-arg-bins={}", out.display()),
            Err(e) => println!("cargo:warning=app icon not embedded: {e}"),
        }
    } else if target.contains("windows-gnu") {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
    }
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;

fn write_res(ico: &Path, out: &Path) -> Result<(), String> {
    let data = std::fs::read(ico).map_err(|e| format!("{}: {e}", ico.display()))?;
    let u16_at = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
    if data.len() < 6 || u16_at(2) != 1 {
        return Err("not an .ico file".into());
    }
    let count = u16_at(4) as usize;
    let mut res = Vec::new();
    // A .res file starts with an empty resource entry.
    entry(&mut res, 0, 0, &[], 0);
    let mut group = vec![0, 0, 1, 0];
    group.extend((count as u16).to_le_bytes());
    for i in 0..count {
        let e = 6 + 16 * i;
        let (size, offset) = (u32_at(e + 8) as usize, u32_at(e + 12) as usize);
        let image = data.get(offset..offset + size).ok_or("truncated .ico")?;
        let id = (i + 1) as u16;
        entry(&mut res, RT_ICON, id, image, 0x1010);
        // GRPICONDIRENTRY: the ICONDIRENTRY's first 12 bytes, then the RT_ICON id instead of the offset.
        group.extend(&data[e..e + 12]);
        group.extend(id.to_le_bytes());
    }
    entry(&mut res, RT_GROUP_ICON, 1, &group, 0x1030);
    entry(&mut res, RT_VERSION, 1, &version_info(), 0x0030);
    std::fs::write(out, res).map_err(|e| e.to_string())
}

/// Appends one resource: a 32-byte header with numeric type and name, then the data padded to 4 bytes.
fn entry(res: &mut Vec<u8>, ty: u16, name: u16, data: &[u8], flags: u16) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(ty.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(name.to_le_bytes());
    res.extend(0u32.to_le_bytes()); // DataVersion
    res.extend(flags.to_le_bytes());
    res.extend((if ty == 0 { 0u16 } else { 0x0409 }).to_le_bytes()); // LanguageId
    res.extend(0u32.to_le_bytes()); // Version
    res.extend(0u32.to_le_bytes()); // Characteristics
    res.extend(data);
    pad4(res);
}

fn pad4(b: &mut Vec<u8>) {
    while b.len() % 4 != 0 {
        b.push(0);
    }
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// A VERSIONINFO tree node: `wLength`, `wValueLength`, `wType`, key, value, children (all 4-byte aligned).
fn node(key: &str, text: bool, value: &[u8], value_len: u16, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend(value_len.to_le_bytes());
    b.extend((text as u16).to_le_bytes());
    b.extend(utf16z(key));
    pad4(&mut b);
    b.extend(value);
    for c in children {
        pad4(&mut b);
        b.extend(c);
    }
    let len = (b.len() as u16).to_le_bytes();
    b[..2].copy_from_slice(&len);
    b
}

fn version_info() -> Vec<u8> {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split(['.', '-']).map(|p| p.parse::<u32>().unwrap_or(0));
    let (major, minor, patch) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    let mut fixed = Vec::new();
    for v in [
        0xFEEF_04BD,
        0x0001_0000,
        (major << 16) | minor,
        patch << 16,
        (major << 16) | minor,
        patch << 16,
        0x3F,
        0,
        0x0004_0004, // VOS_NT_WINDOWS32
        1,           // VFT_APP
        0,
        0,
        0,
    ] {
        fixed.extend(u32::to_le_bytes(v));
    }
    let string = |k: &str, v: &str| node(k, true, &utf16z(v), (v.encode_utf16().count() + 1) as u16, &[]);
    let strings = node(
        "040904B0",
        true,
        &[],
        0,
        &[
            string("CompanyName", "SabiCode"),
            string("FileDescription", "SabiCode"),
            string("FileVersion", version),
            string("InternalName", "sabicode"),
            string("LegalCopyright", "SabiCode contributors. MIT License."),
            string("OriginalFilename", "sabicode.exe"),
            string("ProductName", "SabiCode"),
            string("ProductVersion", version),
        ],
    );
    let translation = node("Translation", false, &0x04B0_0409u32.to_le_bytes(), 4, &[]);
    node(
        "VS_VERSION_INFO",
        false,
        &fixed,
        fixed.len() as u16,
        &[
            node("StringFileInfo", true, &[], 0, &[strings]),
            node("VarFileInfo", true, &[], 0, &[translation]),
        ],
    )
}
