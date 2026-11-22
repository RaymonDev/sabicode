//! Installed-extension management, ported from
//! `reference/vscode/src/vs/platform/extensionManagement/node/extensionManagementService.ts`
//! (`extractUserExtension`: extract `extension/` to a `.<uuid>` temp folder, then rename to
//! `<id>-<version>[-<targetPlatform>]`) and `common/extensionsProfileScannerService.ts` (`extensions.json`:
//! `[{ identifier, version, location, relativeLocation, metadata }]`).
//!
//! VS Code keeps the disabled list in global storage (`extensionsIdentifiers/disabled`); SabiCode keeps it
//! in the same `extensions.json` as `metadata.disabled` (unknown metadata keys are ignored by VS Code).

use crate::MarketplaceError;
use crate::gallery::GalleryExtension;
use crate::version::is_engine_compatible;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtensionIdentifier {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
}

/// One `extensions.json` entry (`IStoredProfileExtension`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct StoredExtension {
    identifier: ExtensionIdentifier,
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    location: Option<Value>,
    #[serde(default)]
    relative_location: Option<String>,
    #[serde(default)]
    metadata: Metadata,
}

/// Subset of VS Code's `Metadata` plus SabiCode's `disabled` / `gallery`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installed_timestamp: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publisher_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    /// Registry label the extension was installed from (`Open VSX`, `Marketplace`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gallery: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    disabled: bool,
    /// Keep VS Code's other metadata fields intact when rewriting the file.
    #[serde(flatten)]
    other: serde_json::Map<String, Value>,
}

/// Which `contributes` points an extension declares, and whether it needs the extension host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContributionSummary {
    pub themes: usize,
    pub icon_themes: usize,
    pub grammars: usize,
    pub languages: usize,
    pub snippets: usize,
    pub keybindings: usize,
    pub configuration: bool,
    pub commands: usize,
    /// Has `main` / `browser` code: only declarative parts work until the extension host (Phase 6).
    pub has_code: bool,
}

impl ContributionSummary {
    pub fn from_manifest(pkg: &Value) -> Self {
        let c = pkg.get("contributes");
        let count = |k: &str| c.and_then(|c| c.get(k)).and_then(Value::as_array).map_or(0, Vec::len);
        Self {
            themes: count("themes"),
            icon_themes: count("iconThemes"),
            grammars: count("grammars"),
            languages: count("languages"),
            snippets: count("snippets"),
            keybindings: count("keybindings"),
            configuration: c.and_then(|c| c.get("configuration")).is_some(),
            commands: count("commands"),
            has_code: pkg.get("main").is_some() || pkg.get("browser").is_some(),
        }
    }

    /// Human labels like VS Code's "Feature Contributions" tab (`Color Themes`, `Grammars`, ...).
    pub fn labels(&self) -> Vec<String> {
        let mut v = Vec::new();
        let mut add = |n: usize, one: &str| {
            if n > 0 {
                v.push(format!("{n} {one}{}", if n == 1 { "" } else { "s" }));
            }
        };
        add(self.themes, "Color Theme");
        add(self.icon_themes, "File Icon Theme");
        add(self.languages, "Language");
        add(self.grammars, "Grammar");
        add(self.snippets, "Snippet File");
        add(self.keybindings, "Keybinding");
        add(self.commands, "Command");
        if self.configuration {
            v.push("Settings".into());
        }
        v
    }
}

/// An installed user extension.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledExtension {
    pub id: String,
    pub publisher: String,
    pub name: String,
    pub display_name: String,
    pub publisher_display_name: String,
    pub description: String,
    pub version: String,
    pub engine: String,
    pub location: PathBuf,
    pub enabled: bool,
    pub gallery: Option<String>,
    pub icon: Option<PathBuf>,
    pub readme: Option<PathBuf>,
    pub contributes: ContributionSummary,
    /// The raw `package.json`.
    pub manifest: Value,
}

/// `~/.sabicode/extensions` (`SABICODE_EXTENSIONS_DIR` overrides it), like VS Code's `~/.vscode/extensions`.
pub fn default_extensions_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SABICODE_EXTENSIONS_DIR") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".sabicode").join("extensions"))
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => dir_size(&e.path()),
                    _ => e.metadata().map(|m| m.len()).unwrap_or(0),
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Finds a file in `dir` by case-insensitive name (`README.md`, `readme.md`).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// Reads `package.json` from an extension folder into an [`InstalledExtension`].
pub fn read_extension(location: &Path, enabled: bool, gallery: Option<String>) -> Option<InstalledExtension> {
    let raw = std::fs::read_to_string(location.join("package.json")).ok()?;
    let pkg: Value = sabicode_core::parse_jsonc(&raw).ok()?;
    let s = |k: &str| pkg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (publisher, name) = (s("publisher"), s("name"));
    if name.is_empty() {
        return None;
    }
    let nls = load_nls(location);
    let display = localize(&s("displayName"), &nls);
    Some(InstalledExtension {
        id: format!("{publisher}.{name}").to_ascii_lowercase(),
        display_name: if display.is_empty() { name.clone() } else { display },
        publisher_display_name: publisher.clone(),
        description: localize(&s("description"), &nls),
        version: s("version"),
        engine: pkg.pointer("/engines/vscode").and_then(Value::as_str).unwrap_or("").to_string(),
        icon: pkg
            .get("icon")
            .and_then(Value::as_str)
            .map(|i| location.join(i))
            .filter(|p| p.is_file()),
        readme: find_ci(location, "README.md"),
        contributes: ContributionSummary::from_manifest(&pkg),
        location: location.to_path_buf(),
        enabled,
        gallery,
        publisher,
        name,
        manifest: pkg,
    })
}

/// `package.nls.json` of an extension folder (for `%placeholder%` strings).
pub fn load_nls(location: &Path) -> serde_json::Map<String, Value> {
    std::fs::read_to_string(location.join("package.nls.json"))
        .ok()
        .and_then(|t| sabicode_core::parse_jsonc::<serde_json::Map<String, Value>>(&t).ok())
        .unwrap_or_default()
}

/// Resolves a `%key%` placeholder from `package.nls.json` (string or `{ message }` form).
pub fn localize(v: &str, nls: &serde_json::Map<String, Value>) -> String {
    v.strip_prefix('%')
        .and_then(|k| k.strip_suffix('%'))
        .and_then(|k| nls.get(k))
        .and_then(|m| m.as_str().map(str::to_string).or_else(|| m.get("message")?.as_str().map(str::to_string)))
        .unwrap_or_else(|| v.to_string())
}

/// The user extensions folder and its `extensions.json`.
#[derive(Debug, Clone)]
pub struct ExtensionsStore {
    pub root: PathBuf,
}

impl ExtensionsStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn manifest_path(&self) -> PathBuf {
        self.root.join("extensions.json")
    }

    fn read_entries(&self) -> Vec<StoredExtension> {
        std::fs::read_to_string(self.manifest_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn write_entries(&self, entries: &[StoredExtension]) -> Result<(), MarketplaceError> {
        std::fs::create_dir_all(&self.root)?;
        let tmp = self.root.join("extensions.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(entries).unwrap_or_else(|_| "[]".into()))?;
        std::fs::rename(&tmp, self.manifest_path())?;
        Ok(())
    }

    fn entry_location(&self, e: &StoredExtension) -> Option<PathBuf> {
        e.relative_location.as_ref().map(|r| self.root.join(r))
    }

    /// Installed user extensions (entries whose folder still exists).
    pub fn list(&self) -> Vec<InstalledExtension> {
        let mut out: Vec<InstalledExtension> = self
            .read_entries()
            .iter()
            .filter_map(|e| read_extension(&self.entry_location(e)?, !e.metadata.disabled, e.metadata.gallery.clone()))
            .collect();
        out.sort_by(|a, b| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()));
        out
    }

    /// Enabled extension folders (for contribution scanning).
    pub fn enabled_locations(&self) -> Vec<PathBuf> {
        self.list().into_iter().filter(|e| e.enabled).map(|e| e.location).collect()
    }

    pub fn get(&self, id: &str) -> Option<InstalledExtension> {
        self.list().into_iter().find(|e| e.id.eq_ignore_ascii_case(id))
    }

    /// Installs a `.vsix` (zip with an `extension/` folder). Replaces any installed version of the same id.
    /// Rejects packages whose `engines.vscode` does not accept this product version.
    pub fn install_vsix(&self, vsix: &[u8], source: Option<&GalleryExtension>) -> Result<InstalledExtension, MarketplaceError> {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(vsix)).map_err(|e| MarketplaceError::InvalidVsix(e.to_string()))?;

        // Validate the manifest before touching the disk.
        let pkg: Value = {
            let mut f = zip
                .by_name("extension/package.json")
                .map_err(|_| MarketplaceError::InvalidVsix("missing extension/package.json".into()))?;
            let mut s = String::new();
            f.read_to_string(&mut s)?;
            sabicode_core::parse_jsonc(&s).map_err(|e| MarketplaceError::InvalidVsix(format!("package.json: {e}")))?
        };
        let field = |k: &str| pkg.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let (publisher, name, version) = (field("publisher"), field("name"), field("version"));
        if publisher.is_empty() || name.is_empty() || version.is_empty() {
            return Err(MarketplaceError::InvalidVsix("package.json needs publisher, name and version".into()));
        }
        let engine = pkg.pointer("/engines/vscode").and_then(Value::as_str).unwrap_or("").to_string();
        if !is_engine_compatible(&engine) {
            return Err(MarketplaceError::Incompatible {
                id: format!("{publisher}.{name}"),
                engine,
                product: crate::version::PRODUCT_VERSION.into(),
            });
        }
        let id = format!("{publisher}.{name}").to_ascii_lowercase();
        let target_platform = source
            .and_then(|s| s.vsix_url.as_deref())
            .and_then(|u| u.split("targetPlatform=").nth(1))
            .map(str::to_string);
        // `ExtensionKey.toString()`.
        let folder = match &target_platform {
            Some(tp) => format!("{id}-{version}-{tp}"),
            None => format!("{id}-{version}"),
        };

        std::fs::create_dir_all(&self.root)?;
        let temp = self.root.join(format!(".{}-{}", id, now_millis()));
        let result = (|| -> Result<(), MarketplaceError> {
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i).map_err(|e| MarketplaceError::InvalidVsix(e.to_string()))?;
                // `enclosed_name` rejects absolute paths and `..` (zip-slip).
                let Some(rel) = entry.enclosed_name() else { continue };
                let Ok(inner) = rel.strip_prefix("extension") else { continue };
                // `enclosed_name` only keeps paths inside the *archive* root: `extension/../x` passes it but
                // would escape the extension folder once `extension/` is stripped.
                let escapes = inner
                    .components()
                    .any(|c| !matches!(c, std::path::Component::Normal(_)));
                if inner.as_os_str().is_empty() || escapes {
                    continue;
                }
                let out = temp.join(inner);
                if entry.is_dir() {
                    std::fs::create_dir_all(&out)?;
                } else {
                    if let Some(parent) = out.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let mut f = std::fs::File::create(&out)?;
                    std::io::copy(&mut entry, &mut f)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(e);
        }

        // Remove previous versions of this extension, then move the new one into place.
        let mut entries = self.read_entries();
        let previous: Vec<StoredExtension> = entries.iter().filter(|e| e.identifier.id.eq_ignore_ascii_case(&id)).cloned().collect();
        entries.retain(|e| !e.identifier.id.eq_ignore_ascii_case(&id));
        for p in &previous {
            if let Some(loc) = self.entry_location(p) {
                let _ = std::fs::remove_dir_all(loc);
            }
        }
        let location = self.root.join(&folder);
        if location.exists() {
            let _ = std::fs::remove_dir_all(&location);
        }
        if let Err(e) = std::fs::rename(&temp, &location) {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(e.into());
        }

        let was_disabled = previous.iter().any(|p| p.metadata.disabled);
        entries.push(StoredExtension {
            identifier: ExtensionIdentifier { id: id.clone(), uuid: None },
            version: version.clone(),
            location: None,
            relative_location: Some(folder),
            metadata: Metadata {
                installed_timestamp: Some(now_millis()),
                source: Some(if source.is_some() { "gallery" } else { "vsix" }.into()),
                publisher_display_name: source.map(|s| s.publisher_display_name.clone()),
                target_platform,
                size: Some(dir_size(&location)),
                gallery: source.map(|s| s.gallery.clone()),
                disabled: was_disabled,
                other: Default::default(),
            },
        });
        self.write_entries(&entries)?;
        read_extension(&location, !was_disabled, source.map(|s| s.gallery.clone()))
            .ok_or_else(|| MarketplaceError::InvalidVsix("installed extension has no readable package.json".into()))
    }

    /// Uninstalls `id` (folder + `extensions.json` entry).
    pub fn uninstall(&self, id: &str) -> Result<(), MarketplaceError> {
        let mut entries = self.read_entries();
        let Some(pos) = entries.iter().position(|e| e.identifier.id.eq_ignore_ascii_case(id)) else {
            return Err(MarketplaceError::NotInstalled(id.into()));
        };
        let entry = entries.remove(pos);
        self.write_entries(&entries)?;
        if let Some(loc) = self.entry_location(&entry) {
            // VS Code renames to `<folder>.vsctmp` first so a locked file never leaves a half-deleted extension.
            let trash = loc.with_extension("vsctmp");
            if std::fs::rename(&loc, &trash).is_ok() {
                let _ = std::fs::remove_dir_all(&trash);
            } else {
                let _ = std::fs::remove_dir_all(&loc);
            }
        }
        Ok(())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), MarketplaceError> {
        let mut entries = self.read_entries();
        let Some(e) = entries.iter_mut().find(|e| e.identifier.id.eq_ignore_ascii_case(id)) else {
            return Err(MarketplaceError::NotInstalled(id.into()));
        };
        e.metadata.disabled = !enabled;
        self.write_entries(&entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn vsix(engine: &str, version: &str) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut z = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            z.start_file("extension.vsixmanifest", opts).unwrap();
            z.write_all(b"<xml/>").unwrap();
            z.start_file("extension/package.json", opts).unwrap();
            write!(
                z,
                r#"{{ "publisher": "Acme", "name": "night-theme", "displayName": "%dn%", "version": "{version}",
                     "engines": {{ "vscode": "{engine}" }},
                     "contributes": {{ "themes": [{{ "label": "Night", "uiTheme": "vs-dark", "path": "./themes/night.json" }}] }} }}"#
            )
            .unwrap();
            z.start_file("extension/package.nls.json", opts).unwrap();
            z.write_all(br#"{ "dn": "Night Theme" }"#).unwrap();
            z.start_file("extension/themes/night.json", opts).unwrap();
            z.write_all(br##"{ "name": "Night", "colors": { "editor.background": "#000010" } }"##).unwrap();
            z.start_file("extension/../evil.txt", opts).unwrap();
            z.write_all(b"zip slip").unwrap();
            z.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn test_install_update_disable_uninstall() {
        let dir = std::env::temp_dir().join(format!("sabicode_ext_store_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ExtensionsStore::new(dir.join("extensions"));

        let incompatible = store.install_vsix(&vsix("^9.0.0", "1.0.0"), None);
        assert!(matches!(incompatible, Err(MarketplaceError::Incompatible { .. })));

        let ext = store.install_vsix(&vsix("^1.80.0", "1.0.0"), None).unwrap();
        assert_eq!(ext.id, "acme.night-theme");
        assert_eq!(ext.display_name, "Night Theme");
        assert_eq!(ext.contributes.themes, 1);
        assert!(ext.location.ends_with("acme.night-theme-1.0.0"));
        assert!(ext.location.join("themes/night.json").is_file());
        assert!(!dir.join("evil.txt").exists() && !dir.join("extensions/evil.txt").exists(), "zip-slip blocked");

        store.set_enabled("Acme.Night-Theme", false).unwrap();
        assert!(!store.get("acme.night-theme").unwrap().enabled);
        assert!(store.enabled_locations().is_empty());

        // Update keeps the disabled state and removes the old folder.
        let v2 = store.install_vsix(&vsix("^1.80.0", "1.1.0"), None).unwrap();
        assert_eq!(v2.version, "1.1.0");
        assert!(!v2.enabled);
        assert!(!dir.join("extensions/acme.night-theme-1.0.0").exists());
        assert_eq!(store.list().len(), 1);

        let raw = std::fs::read_to_string(dir.join("extensions/extensions.json")).unwrap();
        assert!(raw.contains("\"relativeLocation\": \"acme.night-theme-1.1.0\""), "{raw}");

        store.uninstall("acme.night-theme").unwrap();
        assert!(store.list().is_empty());
        assert!(!dir.join("extensions/acme.night-theme-1.1.0").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
