//! Generalized VS Code File Icon Theme loader (`fileIconThemeData.ts`).
//!
//! Supports both font-glyph themes (like built-in `vs-seti`) and SVG/PNG image-based icon themes
//! (like `vscode-modern-icons`, Material Icon Theme, Catppuccin Icons, and vscode-icons installed
//! from Open VSX / Marketplace), including `light` overrides, multi-segment extensions (`d.ts`),
//! folder icons (`folder`, `folderExpanded`, `folderNames`, `folderNamesExpanded`), and custom
//! `.ttf`/`.otf`/`.woff` fonts registered dynamically at runtime.

use crate::{Rgba, ThemeError};
use sabicode_core::parse_jsonc;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// One `contributes.iconThemes` entry discovered in built-in or user-installed extensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconThemeContribution {
    pub id: String,
    pub label: String,
    pub path: PathBuf,
}

/// A resolved icon ready to be painted in GPUI (either a font glyph or a resolved SVG/PNG image path).
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvedFileIcon {
    Glyph {
        font_family: String,
        glyph: String,
        color: Rgba,
        font_size_scale: f32,
    },
    Image {
        path: PathBuf,
    },
}

/// Custom font face declared in an icon theme's `"fonts"` array.
#[derive(Debug, Clone)]
pub struct IconThemeFont {
    pub id: String,
    pub family: String,
    pub path: PathBuf,
    pub size_scale: f32,
}

#[derive(Debug, Deserialize, Default)]
struct RawFontSrc {
    path: String,
}

#[derive(Debug, Deserialize, Default)]
struct RawFontDef {
    id: String,
    #[serde(default)]
    src: Vec<RawFontSrc>,
    #[serde(default)]
    size: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RawIconDef {
    #[serde(rename = "iconPath")]
    icon_path: Option<String>,
    #[serde(rename = "fontCharacter")]
    font_character: Option<String>,
    #[serde(rename = "fontColor")]
    font_color: Option<String>,
    #[serde(rename = "fontId")]
    font_id: Option<String>,
    #[serde(rename = "fontSize")]
    font_size: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
struct RawIconMapping {
    file: Option<String>,
    folder: Option<String>,
    #[serde(rename = "folderExpanded")]
    folder_expanded: Option<String>,
    #[serde(rename = "rootFolder")]
    root_folder: Option<String>,
    #[serde(rename = "rootFolderExpanded")]
    root_folder_expanded: Option<String>,
    #[serde(rename = "fileExtensions", default)]
    file_extensions: HashMap<String, String>,
    #[serde(rename = "fileNames", default)]
    file_names: HashMap<String, String>,
    #[serde(rename = "folderNames", default)]
    folder_names: HashMap<String, String>,
    #[serde(rename = "folderNamesExpanded", default)]
    folder_names_expanded: HashMap<String, String>,
    #[serde(rename = "languageIds", default)]
    language_ids: HashMap<String, String>,
}

#[derive(Debug, Deserialize, Default)]
struct RawFileIconTheme {
    #[serde(default)]
    fonts: Vec<RawFontDef>,
    #[serde(rename = "iconDefinitions", default)]
    icon_definitions: HashMap<String, RawIconDef>,
    #[serde(flatten)]
    base: RawIconMapping,
    #[serde(default)]
    light: Option<RawIconMapping>,
    #[serde(rename = "hidesExplorerArrows", default)]
    hides_explorer_arrows: bool,
}

#[derive(Debug, Clone, Default)]
struct IconMapping {
    file: Option<String>,
    folder: Option<String>,
    folder_expanded: Option<String>,
    root_folder: Option<String>,
    root_folder_expanded: Option<String>,
    file_extensions: HashMap<String, String>,
    file_names: HashMap<String, String>,
    folder_names: HashMap<String, String>,
    folder_names_expanded: HashMap<String, String>,
    language_ids: HashMap<String, String>,
}

impl IconMapping {
    fn from_raw(r: RawIconMapping) -> Self {
        let lower_map = |m: HashMap<String, String>| -> HashMap<String, String> {
            m.into_iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect()
        };
        Self {
            file: r.file,
            folder: r.folder,
            folder_expanded: r.folder_expanded,
            root_folder: r.root_folder,
            root_folder_expanded: r.root_folder_expanded,
            file_extensions: lower_map(r.file_extensions),
            file_names: lower_map(r.file_names),
            folder_names: lower_map(r.folder_names),
            folder_names_expanded: lower_map(r.folder_names_expanded),
            language_ids: lower_map(r.language_ids),
        }
    }
}

/// Active File Icon Theme (`workbench.iconTheme`).
#[derive(Debug, Clone, Default)]
pub struct FileIconTheme {
    pub id: String,
    pub label: String,
    pub hides_explorer_arrows: bool,
    pub fonts: Vec<IconThemeFont>,
    defs: HashMap<String, ResolvedFileIcon>,
    base: IconMapping,
    light: Option<IconMapping>,
    pub disabled: bool,
}

fn parse_size_scale(s: Option<&str>) -> f32 {
    let Some(s) = s.map(str::trim) else { return 1.0 };
    if let Some(pct) = s.strip_suffix('%')
        && let Ok(v) = pct.trim().parse::<f32>()
    {
        return (v / 100.0).clamp(0.5, 2.0);
    }
    1.0
}

fn parse_font_character(ch_str: &str) -> Option<String> {
    let trimmed = ch_str.trim();
    if let Some(hex) = trimmed.strip_prefix('\\') {
        u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
    } else if !trimmed.is_empty() {
        Some(trimmed.to_string())
    } else {
        None
    }
}

impl FileIconTheme {
    /// Returns a disabled theme (`workbench.iconTheme: null` / `"None"`).
    pub fn none() -> Self {
        Self {
            id: String::new(),
            label: "None".to_string(),
            disabled: true,
            ..Self::default()
        }
    }

    /// Loads any VS Code File Icon Theme JSON file (`vs-seti`, `vscode-modern-icons`, Material Icon Theme, etc.).
    pub fn load_from_file(id: impl Into<String>, label: impl Into<String>, path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let path = path.as_ref();
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
        let raw_text = fs::read_to_string(path).map_err(|e| ThemeError::Io(path.display().to_string(), e))?;
        let raw: RawFileIconTheme =
            parse_jsonc(&raw_text).map_err(|e| ThemeError::Json(path.display().to_string(), e))?;

        let id_str = id.into();
        let mut fonts = Vec::new();
        let mut font_by_id: HashMap<String, (String, f32)> = HashMap::new();
        for f in raw.fonts {
            // Pick a TTF/OTF/WOFF source path that GPUI/DirectWrite can load natively.
            let chosen = f
                .src
                .iter()
                .find(|s| {
                    let lo = s.path.to_ascii_lowercase();
                    lo.ends_with(".ttf") || lo.ends_with(".otf") || lo.ends_with(".woff")
                })
                .or_else(|| f.src.first());
            let Some(src) = chosen else { continue };
            let resolved_path = base_dir.join(&src.path);
            let family = if id_str.eq_ignore_ascii_case("vs-seti") || f.id == "seti" {
                "seti".to_string()
            } else {
                f.id.clone()
            };
            let scale = parse_size_scale(f.size.as_deref());
            font_by_id.insert(f.id.clone(), (family.clone(), scale));
            fonts.push(IconThemeFont {
                id: f.id,
                family,
                path: resolved_path,
                size_scale: scale,
            });
        }

        let default_font = fonts
            .first()
            .map(|f| (f.family.clone(), f.size_scale))
            .unwrap_or_else(|| ("seti".to_string(), 1.0));

        let mut defs = HashMap::with_capacity(raw.icon_definitions.len());
        for (def_id, def) in raw.icon_definitions {
            if let Some(rel) = def.icon_path.filter(|s| !s.trim().is_empty()) {
                let img_path = base_dir.join(rel);
                defs.insert(def_id, ResolvedFileIcon::Image { path: img_path });
            } else if let Some(ch_raw) = def.font_character
                && let Some(glyph) = parse_font_character(&ch_raw)
            {
                let (family, base_scale) = def
                    .font_id
                    .as_deref()
                    .and_then(|fid| font_by_id.get(fid).cloned())
                    .unwrap_or_else(|| default_font.clone());
                let scale = if def.font_size.is_some() {
                    parse_size_scale(def.font_size.as_deref())
                } else {
                    base_scale
                };
                let color = def
                    .font_color
                    .as_deref()
                    .and_then(Rgba::from_hex)
                    .unwrap_or(Rgba::new(0xCC, 0xCC, 0xCC, 0xFF));
                defs.insert(
                    def_id,
                    ResolvedFileIcon::Glyph {
                        font_family: family,
                        glyph,
                        color,
                        font_size_scale: scale,
                    },
                );
            }
        }

        Ok(Self {
            id: id_str,
            label: label.into(),
            hides_explorer_arrows: raw.hides_explorer_arrows,
            fonts,
            defs,
            base: IconMapping::from_raw(raw.base),
            light: raw.light.map(IconMapping::from_raw),
            disabled: false,
        })
    }

    /// Reads any `.ttf`/`.otf` font files declared by this icon theme so GPUI can register them.
    pub fn font_bytes_to_register(&self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for f in &self.fonts {
            // `seti.ttf` is already bundled & registered at startup.
            if f.family == "seti" {
                continue;
            }
            if let Ok(bytes) = fs::read(&f.path) {
                out.push(bytes);
            }
        }
        out
    }

    fn lookup_file_in<'a>(&'a self, map: &'a IconMapping, lower_name: &str, lang_id: Option<&str>) -> Option<&'a ResolvedFileIcon> {
        if let Some(id) = map.file_names.get(lower_name)
            && let Some(icon) = self.defs.get(id)
        {
            return Some(icon);
        }
        // Longest multi-segment extension match first (e.g. `foo.spec.ts` -> `spec.ts`, then `ts`).
        let mut search = lower_name;
        while let Some(dot) = search.find('.') {
            let ext = &search[dot + 1..];
            if !ext.is_empty()
                && let Some(id) = map.file_extensions.get(ext)
                && let Some(icon) = self.defs.get(id)
            {
                return Some(icon);
            }
            search = ext;
        }
        if let Some(lid) = lang_id
            && let Some(id) = map.language_ids.get(&lid.to_ascii_lowercase())
            && let Some(icon) = self.defs.get(id)
        {
            return Some(icon);
        }
        None
    }

    /// Resolves the icon for a file name + optional language id, honoring light-theme overrides.
    pub fn icon_for_file(&self, file_name: &str, lang_id: Option<&str>, is_light: bool) -> Option<ResolvedFileIcon> {
        if self.disabled {
            return None;
        }
        let lower_name = file_name.to_ascii_lowercase();
        if is_light
            && let Some(light) = &self.light
            && let Some(icon) = self.lookup_file_in(light, &lower_name, lang_id)
        {
            return Some(icon.clone());
        }
        if let Some(icon) = self.lookup_file_in(&self.base, &lower_name, lang_id) {
            return Some(icon.clone());
        }
        if is_light
            && let Some(id) = self.light.as_ref().and_then(|l| l.file.as_deref())
            && let Some(icon) = self.defs.get(id)
        {
            return Some(icon.clone());
        }
        if let Some(id) = self.base.file.as_deref()
            && let Some(icon) = self.defs.get(id)
        {
            return Some(icon.clone());
        }
        None
    }

    /// Resolves the folder icon for `folder_name` (`expanded` / `is_root`), or `None` if the theme
    /// does not define folder icons (e.g. Seti uses Codicon chevrons/folders instead).
    pub fn icon_for_folder(
        &self,
        folder_name: &str,
        expanded: bool,
        is_root: bool,
        is_light: bool,
    ) -> Option<ResolvedFileIcon> {
        if self.disabled {
            return None;
        }
        let lower = folder_name.to_ascii_lowercase();
        let try_map = |m: &IconMapping| -> Option<&ResolvedFileIcon> {
            if expanded
                && let Some(id) = m.folder_names_expanded.get(&lower)
                && let Some(icon) = self.defs.get(id)
            {
                return Some(icon);
            }
            if let Some(id) = m.folder_names.get(&lower)
                && let Some(icon) = self.defs.get(id)
            {
                return Some(icon);
            }
            let fallback_id = if is_root {
                if expanded {
                    m.root_folder_expanded.as_deref().or(m.folder_expanded.as_deref()).or(m.root_folder.as_deref()).or(m.folder.as_deref())
                } else {
                    m.root_folder.as_deref().or(m.folder.as_deref())
                }
            } else if expanded {
                m.folder_expanded.as_deref().or(m.folder.as_deref())
            } else {
                m.folder.as_deref()
            };
            fallback_id.and_then(|id| self.defs.get(id))
        };
        if is_light
            && let Some(light) = &self.light
            && let Some(icon) = try_map(light)
        {
            return Some(icon.clone());
        }
        try_map(&self.base).cloned()
    }
}

/// Lists every `contributes.iconThemes` entry across `roots` (built-in extensions + installed user extensions).
pub fn list_icon_themes_in(roots: &[PathBuf]) -> Vec<IconThemeContribution> {
    let mut out = Vec::new();
    for dir in roots {
        let Some(pkg) = sabicode_core::manifest::read_manifest(dir) else {
            continue;
        };
        let Some(themes) = pkg
            .get("contributes")
            .and_then(|c| c.get("iconThemes"))
            .and_then(|t| t.as_array())
        else {
            continue;
        };
        let nls = sabicode_core::manifest::read_nls(dir).unwrap_or_default();
        let localize = |v: &str| -> String {
            v.strip_prefix('%')
                .and_then(|k| k.strip_suffix('%'))
                .and_then(|k| nls.get(k))
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.get("message")?.as_str().map(str::to_string))
                })
                .unwrap_or_else(|| v.to_string())
        };
        for t in themes {
            let str_of = |k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let file = str_of("path");
            if file.is_empty() {
                continue;
            }
            let label = localize(&str_of("label"));
            let id = Some(str_of("id")).filter(|s| !s.is_empty()).unwrap_or_else(|| label.clone());
            out.push(IconThemeContribution {
                id,
                label,
                path: dir.join(file),
            });
        }
    }
    out
}

pub fn find_icon_theme_in(themes: &[IconThemeContribution], wanted: &str) -> Option<IconThemeContribution> {
    let wanted = wanted.trim();
    themes
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(wanted) || t.label.eq_ignore_ascii_case(wanted))
        .cloned()
}

pub const DEFAULT_ICON_THEME: &str = "vs-seti";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin_extension_roots;

    #[test]
    fn loads_both_seti_glyph_theme_and_modern_svg_icon_theme() {
        let roots = builtin_extension_roots();
        let themes = list_icon_themes_in(&roots);
        assert!(
            themes.iter().any(|t| t.id == "vs-seti"),
            "expected built-in vs-seti in {themes:?}"
        );
        assert!(
            themes.iter().any(|t| t.id == "vscode-modern-icons"),
            "expected built-in vscode-modern-icons in {themes:?}"
        );

        // 1) Seti font-glyph theme
        let seti_c = find_icon_theme_in(&themes, "vs-seti").unwrap();
        let seti = FileIconTheme::load_from_file(&seti_c.id, &seti_c.label, &seti_c.path).unwrap();
        let rs_icon = seti.icon_for_file("main.rs", Some("rust"), false).unwrap();
        assert!(matches!(rs_icon, ResolvedFileIcon::Glyph { .. }));

        // 2) Modern Icons SVG image theme
        let mod_c = find_icon_theme_in(&themes, "vscode-modern-icons").unwrap();
        let modern = FileIconTheme::load_from_file(&mod_c.id, &mod_c.label, &mod_c.path).unwrap();
        let rs_svg = modern.icon_for_file("lib.rs", Some("rust"), false).unwrap();
        match rs_svg {
            ResolvedFileIcon::Image { path } => assert!(path.is_file(), "missing icon file {path:?}"),
            other => panic!("expected SVG image icon, got {other:?}"),
        }
        let folder = modern.icon_for_folder("src", false, false, false).unwrap();
        assert!(matches!(folder, ResolvedFileIcon::Image { path } if path.is_file()));
        let folder_open = modern.icon_for_folder("src", true, false, false).unwrap();
        assert!(matches!(folder_open, ResolvedFileIcon::Image { path } if path.is_file()));
    }

    #[test]
    fn resolves_multi_segment_extensions_and_disabled_none_theme() {
        let dir = std::env::temp_dir().join(format!("sabicode_icon_theme_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let json = r#"{
            "iconDefinitions": {
                "_ts": { "iconPath": "./ts.svg" },
                "_dts": { "iconPath": "./dts.svg" },
                "_default": { "iconPath": "./file.svg" }
            },
            "file": "_default",
            "fileExtensions": {
                "ts": "_ts",
                "d.ts": "_dts"
            }
        }"#;
        let path = dir.join("theme.json");
        fs::write(&path, json).unwrap();
        let theme = FileIconTheme::load_from_file("test", "Test", &path).unwrap();
        assert!(matches!(
            theme.icon_for_file("types.d.ts", None, false),
            Some(ResolvedFileIcon::Image { path }) if path.ends_with("dts.svg")
        ));
        assert!(matches!(
            theme.icon_for_file("app.ts", None, false),
            Some(ResolvedFileIcon::Image { path }) if path.ends_with("ts.svg")
        ));
        let none = FileIconTheme::none();
        assert!(none.icon_for_file("app.ts", None, false).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
