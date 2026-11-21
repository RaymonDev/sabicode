//! User-data locations, mirroring VS Code's `%APPDATA%\Code\User` layout
//! (`src/vs/platform/environment/common/environmentService.ts`).

use std::path::{Path, PathBuf};

/// `%APPDATA%\SabiCode\User` (Windows), `~/Library/Application Support/SabiCode/User` (macOS),
/// `$XDG_CONFIG_HOME/SabiCode/User` or `~/.config/SabiCode/User` (Linux).
/// `SABICODE_USER_DATA_DIR` overrides it (handy for tests and portable installs).
pub fn user_data_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("SABICODE_USER_DATA_DIR") {
        return Some(PathBuf::from(dir));
    }
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    Some(base.join("SabiCode").join("User"))
}

pub fn user_settings_path() -> Option<PathBuf> {
    user_data_dir().map(|d| d.join("settings.json"))
}

pub fn user_keybindings_path() -> Option<PathBuf> {
    user_data_dir().map(|d| d.join("keybindings.json"))
}

/// `<workspace>/.vscode/settings.json` (SabiCode reads VS Code workspace settings as-is).
pub fn workspace_settings_path(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".vscode").join("settings.json")
}

/// Creates `path` with `default_contents` if it does not exist yet (used by "Open Keyboard Shortcuts (JSON)").
pub fn ensure_file(path: &Path, default_contents: &str) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, default_contents)
}
