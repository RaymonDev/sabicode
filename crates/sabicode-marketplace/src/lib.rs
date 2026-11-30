//! Dual-registry Extension Store (Phase 5), ported from
//! `reference/vscode/src/vs/platform/extensionManagement/`:
//! - [`gallery`]: Gallery REST client for Open VSX + Microsoft Marketplace (`extensionGalleryService.ts`).
//! - [`version`]: `engines.vscode` compatibility (`extensions/common/extensionValidator.ts`).
//! - [`install`]: VSIX install / uninstall / enablement and `extensions.json` (`node/extensionManagementService.ts`).

pub mod contributions;
pub mod gallery;
pub mod install;
pub mod readme;
pub mod update;
pub mod version;

pub use gallery::{Gallery, GalleryClient, GalleryExtension, SearchResults, SortBy, target_platform};
pub use contributions::{Snippet, SnippetRegistry, configuration_defaults, keybinding_rules};
pub use install::{ContributionSummary, ExtensionsStore, InstalledExtension, default_extensions_dir};
pub use readme::{ReadmeBlock, parse_readme};
pub use version::{PRODUCT_VERSION, compare_versions, is_engine_compatible};

#[derive(Debug, thiserror::Error)]
pub enum MarketplaceError {
    #[error("network error: {0}")]
    Network(String),
    #[error("invalid VSIX: {0}")]
    InvalidVsix(String),
    #[error("'{id}' requires VS Code {engine}, but SabiCode is compatible with VS Code {product}")]
    Incompatible { id: String, engine: String, product: String },
    #[error("'{0}' is not installed")]
    NotInstalled(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The galleries enabled by settings: Open VSX always; the Microsoft Marketplace unless
/// `extensions.gallery.microsoft` is `false` (its terms restrict use to Microsoft's own products).
pub fn configured_galleries(microsoft_enabled: bool) -> Vec<Gallery> {
    let mut v = vec![Gallery::open_vsx()];
    if microsoft_enabled {
        v.push(Gallery::microsoft());
    }
    v
}

/// Downloads and installs a gallery extension (VSIX), verifying `engines.vscode` first when the gallery
/// reported it (the manifest inside the VSIX is checked again by [`ExtensionsStore::install_vsix`]).
pub fn install_from_gallery(
    client: &GalleryClient,
    store: &ExtensionsStore,
    ext: &GalleryExtension,
) -> Result<InstalledExtension, MarketplaceError> {
    if !is_engine_compatible(&ext.engine) {
        return Err(MarketplaceError::Incompatible {
            id: ext.id(),
            engine: ext.engine.clone(),
            product: PRODUCT_VERSION.into(),
        });
    }
    let url = ext
        .vsix_url
        .as_deref()
        .ok_or_else(|| MarketplaceError::InvalidVsix(format!("{} has no VSIX download", ext.id())))?;
    let bytes = client.download(url)?;
    store.install_vsix(&bytes, Some(ext))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Live: search Open VSX for a small theme, install it, check the files (skipped when offline).
    #[test]
    fn test_live_install_from_open_vsx() {
        let client = GalleryClient::new(vec![Gallery::open_vsx()]).unwrap();
        let Some(ext) = client.get("dracula-theme.theme-dracula") else {
            eprintln!("offline; skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("sabicode_live_install_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ExtensionsStore::new(&dir);
        let installed = install_from_gallery(&client, &store, &ext).expect("install");
        assert_eq!(installed.id, "dracula-theme.theme-dracula");
        assert!(installed.contributes.themes >= 1, "{:?}", installed.contributes);
        assert!(installed.location.join("package.json").is_file());
        assert_eq!(installed.gallery.as_deref(), Some("Open VSX"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
