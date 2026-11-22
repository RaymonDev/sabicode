//! VS Code Gallery REST client (`POST {serviceUrl}/extensionquery`), with the filter / flag / sort values
//! of `reference/vscode/src/vs/platform/extensionManagement/common/extensionGalleryManifestService.ts`.
//! The same protocol is served by Open VSX (`/vscode/gallery`) and the Microsoft Marketplace.

use crate::MarketplaceError;
use serde_json::{Value, json};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

/// `FilterType` values.
mod filter {
    pub const TAG: u32 = 1;
    pub const CATEGORY: u32 = 5;
    pub const EXTENSION_NAME: u32 = 7;
    pub const TARGET: u32 = 8;
    pub const SEARCH_TEXT: u32 = 10;
    pub const EXCLUDE_WITH_FLAGS: u32 = 12;
}

/// `Flag` values.
mod flag {
    pub const INCLUDE_FILES: u32 = 0x2;
    pub const INCLUDE_CATEGORY_AND_TAGS: u32 = 0x4;
    pub const INCLUDE_VERSION_PROPERTIES: u32 = 0x10;
    pub const EXCLUDE_NON_VALIDATED: u32 = 0x20;
    pub const INCLUDE_ASSET_URI: u32 = 0x80;
    pub const INCLUDE_STATISTICS: u32 = 0x100;
    pub const INCLUDE_LATEST_VERSION_ONLY: u32 = 0x200;
    pub const UNPUBLISHED: u32 = 0x1000;
}

/// `SortBy` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Relevance = 0,
    LastUpdated = 1,
    Title = 2,
    InstallCount = 4,
    Rating = 12,
}

const ASSET_ICON: &str = "Microsoft.VisualStudio.Services.Icons.Default";
const ASSET_DETAILS: &str = "Microsoft.VisualStudio.Services.Content.Details";
const ASSET_CHANGELOG: &str = "Microsoft.VisualStudio.Services.Content.Changelog";
const ASSET_MANIFEST: &str = "Microsoft.VisualStudio.Code.Manifest";
const ASSET_VSIX: &str = "Microsoft.VisualStudio.Services.VSIXPackage";

/// One extension registry (`extensionsGallery` / `extensionsGalleryAlt` in `product.json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gallery {
    /// Display name (`Open VSX`, `Marketplace`).
    pub label: String,
    pub service_url: String,
    pub item_url: String,
}

impl Gallery {
    pub fn open_vsx() -> Self {
        Self {
            label: "Open VSX".into(),
            service_url: "https://open-vsx.org/vscode/gallery".into(),
            item_url: "https://open-vsx.org/vscode/item".into(),
        }
    }

    pub fn microsoft() -> Self {
        Self {
            label: "Marketplace".into(),
            service_url: "https://marketplace.visualstudio.com/_apis/public/gallery".into(),
            item_url: "https://marketplace.visualstudio.com/items".into(),
        }
    }
}

/// An extension as listed by a gallery (latest compatible version only).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GalleryExtension {
    pub publisher: String,
    pub name: String,
    pub display_name: String,
    pub publisher_display_name: String,
    pub description: String,
    pub version: String,
    pub last_updated: String,
    pub install_count: u64,
    pub rating: f64,
    pub rating_count: u64,
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    /// `engines.vscode` of this version (`Microsoft.VisualStudio.Code.Engine`).
    pub engine: String,
    pub is_preview: bool,
    pub repository: Option<String>,
    pub icon_url: Option<String>,
    pub readme_url: Option<String>,
    pub changelog_url: Option<String>,
    pub manifest_url: Option<String>,
    pub vsix_url: Option<String>,
    /// Gallery label this entry came from.
    pub gallery: String,
}

impl GalleryExtension {
    /// `publisher.name`, lowercase (VS Code identifiers are case-insensitive).
    pub fn id(&self) -> String {
        format!("{}.{}", self.publisher, self.name).to_ascii_lowercase()
    }
}

/// VS Code target platform of this build (`win32-x64`, `darwin-arm64`, `linux-x64`, ...).
pub fn target_platform() -> String {
    let os = match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "arm" => "armhf",
        other => other,
    };
    format!("{os}-{arch}")
}

/// Splits VS Code search syntax: `@category:"Themes" dracula` -> categories + free text.
fn parse_search(text: &str) -> (String, Vec<String>, Vec<String>) {
    let mut free = Vec::new();
    let mut categories = Vec::new();
    let mut tags = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (token, tail) = if let Some(r) = rest.strip_prefix("@category:\"").or_else(|| rest.strip_prefix("@tag:\"")) {
            let is_cat = rest.starts_with("@category");
            let end = r.find('"').unwrap_or(r.len());
            if is_cat {
                categories.push(r[..end].to_string());
            } else {
                tags.push(r[..end].to_string());
            }
            ("", r.get(end + 1..).unwrap_or(""))
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            (&rest[..end], &rest[end..])
        };
        if let Some(c) = token.strip_prefix("@category:") {
            categories.push(c.to_string());
        } else if let Some(t) = token.strip_prefix("@tag:") {
            tags.push(t.to_string());
        } else if !token.is_empty() {
            free.push(token);
        }
        rest = tail.trim_start();
    }
    (free.join(" "), categories, tags)
}

fn query_payload(text: &str, sort: SortBy, page_size: usize) -> Value {
    let (free, categories, tags) = parse_search(text);
    let mut criteria = vec![
        json!({ "filterType": filter::TARGET, "value": "Microsoft.VisualStudio.Code" }),
        json!({ "filterType": filter::EXCLUDE_WITH_FLAGS, "value": flag::UNPUBLISHED.to_string() }),
    ];
    if !free.is_empty() {
        criteria.push(json!({ "filterType": filter::SEARCH_TEXT, "value": free }));
    }
    for c in categories {
        criteria.push(json!({ "filterType": filter::CATEGORY, "value": c }));
    }
    for t in tags {
        criteria.push(json!({ "filterType": filter::TAG, "value": t }));
    }
    by_criteria(criteria, sort, page_size)
}

fn by_criteria(criteria: Vec<Value>, sort: SortBy, page_size: usize) -> Value {
    let flags = flag::INCLUDE_LATEST_VERSION_ONLY
        | flag::INCLUDE_ASSET_URI
        | flag::INCLUDE_CATEGORY_AND_TAGS
        | flag::INCLUDE_FILES
        | flag::INCLUDE_STATISTICS
        | flag::INCLUDE_VERSION_PROPERTIES
        | flag::EXCLUDE_NON_VALIDATED;
    json!({
        "filters": [{
            "criteria": criteria,
            "pageNumber": 1,
            "pageSize": page_size,
            "sortBy": sort as u32,
            "sortOrder": 0
        }],
        "assetTypes": [],
        "flags": flags
    })
}

/// Picks the version for this platform: platform-specific builds (e.g. rust-analyzer's `win32-x64`)
/// come first, then universal ones.
fn pick_version(versions: &[Value]) -> Option<&Value> {
    let platform = target_platform();
    let tp = |v: &Value| v.get("targetPlatform").and_then(Value::as_str).map(str::to_string);
    versions
        .iter()
        .find(|v| tp(v).as_deref() == Some(platform.as_str()))
        .or_else(|| versions.iter().find(|v| matches!(tp(v).as_deref(), None | Some("universal") | Some("undefined"))))
        .or_else(|| versions.first())
}

pub(crate) fn parse_extension(raw: &Value, gallery: &str) -> Option<GalleryExtension> {
    let s = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or("").to_string();
    let publisher = raw.get("publisher")?;
    let version = pick_version(raw.get("versions")?.as_array()?)?;
    let property = |key: &str| -> Option<String> {
        version
            .get("properties")?
            .as_array()?
            .iter()
            .find(|p| p.get("key").and_then(Value::as_str) == Some(key))
            .and_then(|p| p.get("value").and_then(Value::as_str))
            .map(str::to_string)
    };
    let asset = |ty: &str| -> Option<String> {
        let from_files = version.get("files").and_then(Value::as_array).and_then(|files| {
            files
                .iter()
                .find(|f| f.get("assetType").and_then(Value::as_str) == Some(ty))
                .and_then(|f| f.get("source").and_then(Value::as_str))
                .map(str::to_string)
        });
        from_files.or_else(|| {
            version
                .get("assetUri")
                .and_then(Value::as_str)
                .map(|base| format!("{base}/{ty}"))
        })
    };
    let stat = |name: &str| -> f64 {
        raw.get("statistics")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find(|st| st.get("statisticName").and_then(Value::as_str) == Some(name)))
            .and_then(|st| st.get("value").and_then(Value::as_f64))
            .unwrap_or(0.0)
    };
    let strings = |key: &str| -> Vec<String> {
        raw.get(key)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    let mut vsix_url = asset(ASSET_VSIX);
    if let (Some(url), Some(tp)) = (&mut vsix_url, version.get("targetPlatform").and_then(Value::as_str))
        && !url.contains("targetPlatform=")
        && url.contains("marketplace.visualstudio.com")
    {
        url.push_str(&format!("?targetPlatform={tp}"));
    }
    let flags = s(raw.get("flags"));
    Some(GalleryExtension {
        publisher: s(publisher.get("publisherName")),
        name: s(raw.get("extensionName")),
        display_name: Some(s(raw.get("displayName")))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| s(raw.get("extensionName"))),
        publisher_display_name: s(publisher.get("displayName")),
        description: s(raw.get("shortDescription")),
        version: s(version.get("version")),
        last_updated: s(version.get("lastUpdated")),
        install_count: stat("install") as u64,
        rating: stat("averagerating"),
        rating_count: stat("ratingcount") as u64,
        categories: strings("categories"),
        tags: strings("tags"),
        engine: property("Microsoft.VisualStudio.Code.Engine").unwrap_or_default(),
        is_preview: flags.contains("preview"),
        repository: property("Microsoft.VisualStudio.Services.Links.Source").filter(|r| !r.is_empty()),
        icon_url: asset(ASSET_ICON),
        readme_url: asset(ASSET_DETAILS),
        changelog_url: asset(ASSET_CHANGELOG),
        manifest_url: asset(ASSET_MANIFEST),
        vsix_url,
        gallery: gallery.to_string(),
    })
}

/// Results of a multi-registry search.
#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    pub extensions: Vec<GalleryExtension>,
    /// `(gallery label, error)` for registries that failed; the others still return results.
    pub errors: Vec<(String, String)>,
}

/// HTTP client for one or more galleries.
#[derive(Clone)]
pub struct GalleryClient {
    agent: ureq::Agent,
    pub galleries: Vec<Gallery>,
}

impl GalleryClient {
    pub fn new(galleries: Vec<Gallery>) -> Result<Self, MarketplaceError> {
        let tls = native_tls::TlsConnector::new().map_err(|e| MarketplaceError::Network(e.to_string()))?;
        let agent = ureq::AgentBuilder::new()
            .tls_connector(Arc::new(tls))
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .user_agent(concat!("SabiCode/", env!("CARGO_PKG_VERSION")))
            .build();
        Ok(Self { agent, galleries })
    }

    fn post_query(&self, gallery: &Gallery, payload: &Value) -> Result<Vec<GalleryExtension>, MarketplaceError> {
        let url = format!("{}/extensionquery", gallery.service_url.trim_end_matches('/'));
        let resp = self
            .agent
            .post(&url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json;api-version=3.0-preview.1")
            .send_json(payload.clone())
            .map_err(|e| MarketplaceError::Network(format!("{}: {e}", gallery.label)))?;
        let body: Value = resp.into_json().map_err(|e| MarketplaceError::Network(e.to_string()))?;
        Ok(body
            .get("results")
            .and_then(Value::as_array)
            .and_then(|r| r.first())
            .and_then(|r| r.get("extensions"))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|e| parse_extension(e, &gallery.label)).collect())
            .unwrap_or_default())
    }

    /// Searches one gallery. Empty text lists the most popular extensions.
    pub fn query(&self, gallery: &Gallery, text: &str, sort: SortBy, page_size: usize) -> Result<Vec<GalleryExtension>, MarketplaceError> {
        self.post_query(gallery, &query_payload(text, sort, page_size))
    }

    /// Searches every gallery concurrently and merges the results: deduplicated by `publisher.name`
    /// (case-insensitive), earlier galleries win, ordered by each gallery's ranking interleaved.
    pub fn search(&self, text: &str, sort: SortBy, page_size: usize) -> SearchResults {
        let per_gallery: Vec<Result<Vec<GalleryExtension>, MarketplaceError>> = std::thread::scope(|scope| {
            let handles: Vec<_> = self
                .galleries
                .iter()
                .map(|g| scope.spawn(move || self.query(g, text, sort, page_size)))
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err(MarketplaceError::Network("query thread panicked".into()))))
                .collect()
        });
        let mut out = SearchResults::default();
        let mut lists = Vec::new();
        for (g, r) in self.galleries.iter().zip(per_gallery) {
            match r {
                Ok(list) => lists.push(list),
                Err(e) => out.errors.push((g.label.clone(), e.to_string())),
            }
        }
        let mut seen = std::collections::HashSet::new();
        let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
        for i in 0..longest {
            for list in &lists {
                if let Some(e) = list.get(i)
                    && seen.insert(e.id())
                {
                    out.extensions.push(e.clone());
                }
            }
        }
        if sort == SortBy::InstallCount {
            out.extensions.sort_by(|a, b| b.install_count.cmp(&a.install_count));
        }
        out
    }

    /// Looks up one extension by `publisher.name` in each gallery, in order.
    pub fn get(&self, id: &str) -> Option<GalleryExtension> {
        let payload = by_criteria(
            vec![
                json!({ "filterType": filter::TARGET, "value": "Microsoft.VisualStudio.Code" }),
                json!({ "filterType": filter::EXTENSION_NAME, "value": id }),
            ],
            SortBy::Relevance,
            1,
        );
        self.galleries
            .iter()
            .find_map(|g| self.post_query(g, &payload).ok()?.into_iter().find(|e| e.id() == id.to_ascii_lowercase()))
    }

    /// Downloads a file (VSIX, icon) into memory, up to 512 MB.
    pub fn download(&self, url: &str) -> Result<Vec<u8>, MarketplaceError> {
        let resp = self
            .agent
            .get(url)
            .call()
            .map_err(|e| MarketplaceError::Network(format!("{url}: {e}")))?;
        let mut bytes = Vec::new();
        resp.into_reader()
            .take(512 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .map_err(|e| MarketplaceError::Network(e.to_string()))?;
        Ok(bytes)
    }

    /// Downloads a text asset (README, CHANGELOG).
    pub fn fetch_text(&self, url: &str) -> Result<String, MarketplaceError> {
        Ok(String::from_utf8_lossy(&self.download(url)?).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_search_syntax_and_payload() {
        let (free, cats, tags) = parse_search("@category:\"Programming Languages\" rust @tag:lsp fast");
        assert_eq!(free, "rust fast");
        assert_eq!(cats, ["Programming Languages"]);
        assert_eq!(tags, ["lsp"]);
        let p = query_payload("dracula", SortBy::Relevance, 20);
        assert_eq!(p["flags"], 950);
        let crit = p["filters"][0]["criteria"].as_array().unwrap();
        assert!(crit.iter().any(|c| c["filterType"] == 10 && c["value"] == "dracula"));
        assert!(crit.iter().any(|c| c["filterType"] == 8));
    }

    #[test]
    fn test_parse_extension_picks_platform_version() {
        let raw = json!({
            "extensionName": "rust-analyzer", "displayName": "rust-analyzer", "shortDescription": "Rust",
            "flags": "validated, public",
            "publisher": { "publisherName": "rust-lang", "displayName": "The Rust Programming Language" },
            "statistics": [{ "statisticName": "install", "value": 1234.0 }],
            "versions": [
                { "version": "0.3.1", "targetPlatform": "alpine-x64", "assetUri": "https://x/a" },
                { "version": "0.3.1", "targetPlatform": target_platform(), "assetUri": "https://marketplace.visualstudio.com/b",
                  "files": [{ "assetType": ASSET_VSIX, "source": "https://marketplace.visualstudio.com/b/vsix" }],
                  "properties": [{ "key": "Microsoft.VisualStudio.Code.Engine", "value": "^1.93.0" }] }
            ]
        });
        let e = parse_extension(&raw, "Marketplace").unwrap();
        assert_eq!(e.id(), "rust-lang.rust-analyzer");
        assert_eq!(e.engine, "^1.93.0");
        assert_eq!(e.install_count, 1234);
        assert!(e.vsix_url.unwrap().ends_with(&format!("?targetPlatform={}", target_platform())));
        assert_eq!(e.icon_url.as_deref(), Some("https://marketplace.visualstudio.com/b/Microsoft.VisualStudio.Services.Icons.Default"));
    }

    /// Live query against both registries (skipped when offline).
    #[test]
    fn test_live_dual_registry_search() {
        let client = GalleryClient::new(vec![Gallery::open_vsx(), Gallery::microsoft()]).unwrap();
        let res = client.search("dracula theme", SortBy::Relevance, 10);
        if res.extensions.is_empty() {
            eprintln!("offline? {:?}", res.errors);
            return;
        }
        let ids: Vec<String> = res.extensions.iter().map(GalleryExtension::id).collect();
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "deduplicated by id");
        assert!(res.extensions.iter().all(|e| e.vsix_url.is_some() && !e.version.is_empty()));
        eprintln!("{} results; galleries: {:?}", ids.len(), res.extensions.iter().map(|e| e.gallery.as_str()).collect::<std::collections::BTreeSet<_>>());
    }
}
