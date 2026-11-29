//! Moving files and folders to the system trash (VS Code's `files.enableTrash`, done there by Electron's
//! `shell.trashItem`): the Recycle Bin through `SHFileOperationW` on Windows, Finder on macOS, and the
//! freedesktop.org trash (`~/.local/share/Trash`) elsewhere.

use std::io;
use std::path::Path;

/// Moves `path` (a file or a whole folder) to the trash.
pub fn move_to_trash(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Err(io::Error::new(io::ErrorKind::NotFound, format!("{} does not exist", path.display())));
    }
    platform::move_to_trash(path)
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW,
    };

    pub fn move_to_trash(path: &Path) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        // A list of paths, each ending in NUL, the list ending in another NUL.
        let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
        from.extend([0, 0]);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: std::ptr::null_mut(),
            wFunc: FO_DELETE,
            pFrom: from.as_ptr(),
            pTo: std::ptr::null(),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as u16,
            fAnyOperationsAborted: 0,
            hNameMappings: std::ptr::null_mut(),
            lpszProgressTitle: std::ptr::null(),
        };
        // SAFETY: `op` is fully initialized and `from` outlives the call.
        let code = unsafe { SHFileOperationW(&mut op) };
        if code != 0 {
            return Err(io::Error::other(format!("could not move it to the Recycle Bin (error {code:#x})")));
        }
        if op.fAnyOperationsAborted != 0 {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "moving it to the Recycle Bin was cancelled"));
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::io;
    use std::path::Path;

    pub fn move_to_trash(path: &Path) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let quoted = path.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("tell application \"Finder\" to delete POSIX file \"{quoted}\"");
        let out = std::process::Command::new("osascript").args(["-e", &script]).output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()))
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::io;
    use std::path::{Path, PathBuf};

    /// The home trash of the freedesktop.org Trash specification: the item goes to `files/`, and
    /// `info/<name>.trashinfo` records where it came from and when.
    pub fn move_to_trash(path: &Path) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let data = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
            .ok_or_else(|| io::Error::other("no home folder"))?;
        let (files, info) = (data.join("Trash/files"), data.join("Trash/info"));
        std::fs::create_dir_all(&files)?;
        std::fs::create_dir_all(&info)?;
        let name = path.file_name().ok_or_else(|| io::Error::other("no file name"))?.to_string_lossy().into_owned();
        let mut candidate = name.clone();
        let mut n = 1;
        let info_file = loop {
            let info_file = info.join(format!("{candidate}.trashinfo"));
            // `create_new` reserves the name atomically.
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&info_file) {
                Ok(_) if !files.join(&candidate).exists() => break info_file,
                Ok(_) => {
                    let _ = std::fs::remove_file(&info_file);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            n += 1;
            candidate = format!("{name}.{n}");
        };
        let contents = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", url_encode(&path.to_string_lossy()), now());
        std::fs::write(&info_file, contents)?;
        if let Err(e) = std::fs::rename(&path, files.join(&candidate)) {
            let _ = std::fs::remove_file(&info_file);
            return Err(e);
        }
        Ok(())
    }

    fn url_encode(s: &str) -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }

    /// `YYYY-MM-DDThh:mm:ss` (UTC).
    fn now() -> String {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
        let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
        // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let day = doy - (153 * mp + 2) / 5 + 1;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = yoe + era * 400 + i64::from(month <= 2);
        format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}", rest / 3600, rest % 3600 / 60, rest % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_path_is_an_error() {
        let missing = std::env::temp_dir().join(format!("sabicode_trash_missing_{}", std::process::id()));
        assert_eq!(move_to_trash(&missing).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
