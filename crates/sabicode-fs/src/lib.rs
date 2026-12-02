//! Native Filesystem Service (`src/vs/platform/files` & `src/vs/workbench/services/textfile`)
//! with BOM/encoding detection (`encoding_rs`), atomic file save, and workspace tree scanning.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

mod media;
mod trash;
pub use media::{
    AUDIO_EXTENSIONS, FileOpenKind, IMAGE_EXTENSIONS, ImageMeta, LARGE_FILE_BYTES, MediaMeta,
    MediaTrack, VIDEO_EXTENSIONS, ffmpeg_available, format_byte_size, is_audio_path,
    is_binary_bytes, is_image_path, is_media_path, is_video_path, probe_file, read_image_meta,
    read_media_meta, transcode_for_playback,
};
pub use trash::move_to_trash;

#[derive(Debug, Error)]
pub enum FsError {
    #[error("I/O error on '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Windows1252,
}

impl TextEncoding {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Windows1252 => "Windows 1252",
        }
    }

    pub const fn all() -> &'static [Self] {
        &[Self::Utf8, Self::Utf8Bom, Self::Utf16Le, Self::Utf16Be, Self::Windows1252]
    }
}

#[derive(Debug, Clone)]
pub struct DecodedTextFile {
    pub text: String,
    pub encoding: TextEncoding,
}

/// Reads and decodes a text file, automatically detecting UTF-8/UTF-16 BOMs.
pub fn read_text_file(path: impl AsRef<Path>) -> Result<DecodedTextFile, FsError> {
    let path = path.as_ref();
    let bytes = fs::read(path).map_err(|source| FsError::Io {
        path: path.display().to_string(),
        source,
    })?;

    if let Some((enc, bom_len)) = Encoding::for_bom(&bytes) {
        let payload = &bytes[bom_len..];
        let (cow, _) = enc.decode_without_bom_handling(payload);
        let text_enc = if enc == UTF_16LE {
            TextEncoding::Utf16Le
        } else if enc == UTF_16BE {
            TextEncoding::Utf16Be
        } else {
            TextEncoding::Utf8Bom
        };
        return Ok(DecodedTextFile {
            text: cow.into_owned(),
            encoding: text_enc,
        });
    }

    let (cow, _) = UTF_8.decode_without_bom_handling(&bytes);
    Ok(DecodedTextFile {
        text: cow.into_owned(),
        encoding: TextEncoding::Utf8,
    })
}

/// Reads and decodes a text file using an explicitly chosen [`TextEncoding`] (`Reopen with Encoding`).
pub fn read_text_file_with_encoding(
    path: impl AsRef<Path>,
    encoding: TextEncoding,
) -> Result<DecodedTextFile, FsError> {
    let path = path.as_ref();
    let bytes = fs::read(path).map_err(|source| FsError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let text = match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            let payload = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
            UTF_8.decode_without_bom_handling(payload).0.into_owned()
        }
        TextEncoding::Utf16Le => {
            let payload = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(&bytes);
            UTF_16LE.decode_without_bom_handling(payload).0.into_owned()
        }
        TextEncoding::Utf16Be => {
            let payload = bytes.strip_prefix(&[0xFE, 0xFF]).unwrap_or(&bytes);
            UTF_16BE.decode_without_bom_handling(payload).0.into_owned()
        }
        TextEncoding::Windows1252 => WINDOWS_1252.decode_without_bom_handling(&bytes).0.into_owned(),
    };
    Ok(DecodedTextFile { text, encoding })
}

/// Atomically writes text to disk via a sibling temporary file + rename so crashes never corrupt user files.
pub fn write_text_file_atomic(
    path: impl AsRef<Path>,
    text: &str,
    encoding: TextEncoding,
) -> Result<(), FsError> {
    let path = path.as_ref();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.sabicode-tmp"));

    let mut out_bytes: Vec<u8> = Vec::with_capacity(text.len() + 3);
    match encoding {
        TextEncoding::Utf8 => out_bytes.extend_from_slice(text.as_bytes()),
        TextEncoding::Utf8Bom => {
            out_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
            out_bytes.extend_from_slice(text.as_bytes());
        }
        TextEncoding::Utf16Le => {
            out_bytes.extend_from_slice(&[0xFF, 0xFE]);
            for cu in text.encode_utf16() {
                out_bytes.extend_from_slice(&cu.to_le_bytes());
            }
        }
        TextEncoding::Utf16Be => {
            out_bytes.extend_from_slice(&[0xFE, 0xFF]);
            for cu in text.encode_utf16() {
                out_bytes.extend_from_slice(&cu.to_be_bytes());
            }
        }
        TextEncoding::Windows1252 => {
            let (encoded, _, _) = WINDOWS_1252.encode(text);
            out_bytes.extend_from_slice(&encoded);
        }
    }

    let write_tmp = || -> std::io::Result<()> {
        let mut f = fs::File::create(&tmp_path)?;
        f.write_all(&out_bytes)?;
        f.sync_all()
    };
    if let Err(source) = write_tmp() {
        // Don't leave a half-written `.name.sabicode-tmp` behind (e.g. disk full).
        let _ = fs::remove_file(&tmp_path);
        return Err(FsError::Io {
            path: tmp_path.display().to_string(),
            source,
        });
    }

    if let Err(source) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(FsError::Io {
            path: path.display().to_string(),
            source,
        });
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// Lists immediate directory entries sorted VS Code Explorer style (directories first, then case-insensitive alphabetical).
pub fn list_directory_sorted(dir: impl AsRef<Path>) -> Result<Vec<FileEntry>, FsError> {
    let dir = dir.as_ref();
    let rd = fs::read_dir(dir).map_err(|source| FsError::Io {
        path: dir.display().to_string(),
        source,
    })?;

    let mut entries = Vec::new();
    for item in rd.flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if name == ".git" || name.ends_with(".sabicode-tmp") {
            continue;
        }
        let is_dir = item.file_type().map(|t| t.is_dir()).unwrap_or(false);
        entries.push(FileEntry { name, path, is_dir });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    Ok(entries)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TreeRow {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub depth: usize,
}

/// Flattens the visible Explorer directory tree based on `expanded_dirs`, matching VS Code's virtualized tree rows.
pub fn build_visible_tree_rows(
    root: impl AsRef<Path>,
    expanded_dirs: &HashSet<PathBuf>,
) -> Vec<TreeRow> {
    let mut out = Vec::new();
    collect_tree_rows(root.as_ref(), expanded_dirs, 0, &mut out);
    out
}

/// Multi-root Explorer tree builder (`explorerViewer.ts`).
/// When `roots.len() <= 1`, delegates to [`build_visible_tree_rows`] (no redundant root row);
/// when `roots.len() > 1`, renders each workspace root folder as a collapsible depth-0 header row.
pub fn build_multi_root_tree_rows(
    roots: &[(PathBuf, String)],
    expanded_dirs: &HashSet<PathBuf>,
) -> Vec<TreeRow> {
    if roots.len() == 1 {
        return build_visible_tree_rows(&roots[0].0, expanded_dirs);
    }
    let mut out = Vec::new();
    for (root_path, root_name) in roots {
        let is_expanded = expanded_dirs.contains(root_path);
        out.push(TreeRow {
            name: root_name.clone(),
            path: root_path.clone(),
            is_dir: true,
            is_expanded,
            depth: 0,
        });
        if is_expanded {
            collect_tree_rows(root_path, expanded_dirs, 1, &mut out);
        }
    }
    out
}

fn collect_tree_rows(
    dir: &Path,
    expanded_dirs: &HashSet<PathBuf>,
    depth: usize,
    out: &mut Vec<TreeRow>,
) {
    let Ok(entries) = list_directory_sorted(dir) else {
        return;
    };
    for entry in entries {
        let is_expanded = entry.is_dir && expanded_dirs.contains(&entry.path);
        let entry_path = entry.path.clone();
        let is_dir = entry.is_dir;
        out.push(TreeRow {
            name: entry.name,
            path: entry.path,
            is_dir,
            is_expanded,
            depth,
        });
        if is_dir && is_expanded {
            collect_tree_rows(&entry_path, expanded_dirs, depth + 1, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn test_atomic_write_and_bom_read() {
        let tmp = env::temp_dir().join("sabicode_fs_test_utf8bom.txt");
        write_text_file_atomic(&tmp, "Hello SabiCode 🦀", TextEncoding::Utf8Bom).unwrap();
        let decoded = read_text_file(&tmp).unwrap();
        assert_eq!(decoded.encoding, TextEncoding::Utf8Bom);
        assert_eq!(decoded.text, "Hello SabiCode 🦀");
        let _ = fs::remove_file(&tmp);
    }
}

/// Recursive workspace file watcher (VS Code's `ParcelWatcher` / `files.watcherExclude`), built on `notify`
/// (ReadDirectoryChangesW / inotify / FSEvents). Events are collected on notify's thread and drained by the UI.
pub struct WorkspaceWatcher {
    _watcher: notify::RecommendedWatcher,
    rx: std::sync::mpsc::Receiver<PathBuf>,
}

/// Paths whose changes never matter to the workbench: VCS internals (except `HEAD` / `index`, which drive
/// the Source Control view), dependency and build output folders (`files.watcherExclude` defaults + `target`).
pub fn is_watch_excluded(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return true;
    };
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    match parts.first().map(String::as_str) {
        Some(".git") => !(parts.len() == 2 && (parts[1] == "HEAD" || parts[1] == "index")),
        Some("target") => parts.len() > 1,
        _ => parts.iter().any(|p| p == "node_modules" || p == ".hg"),
    }
}

impl WorkspaceWatcher {
    pub fn new(root: &Path) -> Option<Self> {
        use notify::Watcher;
        let (tx, rx) = std::sync::mpsc::channel();
        let root_owned = root.to_path_buf();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res {
                if matches!(ev.kind, notify::EventKind::Access(_)) {
                    return;
                }
                let mut any = false;
                for p in ev.paths {
                    if !is_watch_excluded(&root_owned, &p) {
                        any |= tx.send(p).is_ok();
                    }
                }
                if any {
                    sabicode_core::wake::wake();
                }
            }
        })
        .ok()?;
        watcher.watch(root, notify::RecursiveMode::Recursive).ok()?;
        Some(Self { _watcher: watcher, rx })
    }

    /// Changed paths since the last call (deduplicated).
    pub fn drain(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.rx.try_iter().collect();
        out.sort();
        out.dedup();
        out
    }
}

#[cfg(test)]
mod watcher_tests {
    use super::*;

    #[test]
    fn test_watcher_reports_new_files_and_excludes_noise() {
        let root = std::env::temp_dir().join(format!("sabicode_watch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("target/debug")).unwrap();
        assert!(is_watch_excluded(&root, &root.join(".git/objects/ab/cd")));
        assert!(!is_watch_excluded(&root, &root.join(".git/HEAD")));
        assert!(is_watch_excluded(&root, &root.join("target/debug/x.o")));
        assert!(!is_watch_excluded(&root, &root.join("src/main.rs")));

        let w = WorkspaceWatcher::new(&root).expect("watcher");
        std::fs::write(root.join("new.txt"), "hi").unwrap();
        std::fs::write(root.join("target/debug/noise.o"), "x").unwrap();
        let mut seen = Vec::new();
        for _ in 0..50 {
            seen.extend(w.drain());
            if seen.iter().any(|p| p.ends_with("new.txt")) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(seen.iter().any(|p| p.ends_with("new.txt")), "{seen:?}");
        assert!(!seen.iter().any(|p| p.ends_with("noise.o")), "{seen:?}");
        drop(w);
        let _ = std::fs::remove_dir_all(&root);
    }
}
