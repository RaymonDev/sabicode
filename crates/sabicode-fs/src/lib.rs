//! Native Filesystem Service (`src/vs/platform/files` & `src/vs/workbench/services/textfile`)
//! with BOM/encoding detection (`encoding_rs`), atomic file save, and workspace tree scanning.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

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
}

impl TextEncoding {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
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
