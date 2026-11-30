//! Update check (`IUpdateService.checkForUpdates`), against SabiCode's releases on GitHub.
//!
//! VS Code asks its update server for the build after its own commit. SabiCode's CI publishes every push to
//! `main` as the repository's Latest release, tagged `build-<run number>`, and numbered versions as
//! `v<version>`. A build made by CI knows its run number (`GITHUB_RUN_NUMBER` when it was compiled), so the
//! check is one request for the Latest release and a comparison. Builds made from source have no run
//! number and do not check (VS Code's development builds have no update URL either).
//!
//! The request carries no identifying data: a generic `User-Agent` (GitHub requires one) and nothing else.

use std::cmp::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::version::compare_versions;

/// The repository's Latest release (GitHub REST API).
const LATEST_RELEASE_API: &str = "https://api.github.com/repos/RaymonDev/sabicode/releases/latest";
/// The Releases page, for builds that cannot check.
pub const RELEASES_PAGE: &str = "https://github.com/RaymonDev/sabicode/releases/latest";

/// What this build is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildInfo {
    /// The CI run that built it (`build-<run number>`); `None` for builds made from source.
    pub run_number: Option<u64>,
    /// `CARGO_PKG_VERSION` (numbered releases are tagged `v<version>`).
    pub version: &'static str,
}

impl BuildInfo {
    pub fn current() -> Self {
        Self {
            run_number: option_env!("SABICODE_BUILD_NUMBER").or(option_env!("GITHUB_RUN_NUMBER")).and_then(|n| n.trim().parse().ok()),
            version: env!("CARGO_PKG_VERSION"),
        }
    }

    /// Builds made by CI can tell whether a release is newer.
    pub fn can_check(&self) -> bool {
        self.run_number.is_some()
    }
}

/// A newer release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub tag: String,
    pub title: String,
    /// The release's page, with its packages.
    pub url: String,
}

/// Whether the release tagged `tag` is newer than `build`.
pub fn is_newer(tag: &str, build: &BuildInfo) -> bool {
    if let Some(n) = tag.strip_prefix("build-").and_then(|n| n.parse::<u64>().ok()) {
        return build.run_number.is_some_and(|own| n > own);
    }
    if let Some(v) = tag.strip_prefix('v').filter(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
        return compare_versions(v, build.version) == Ordering::Greater;
    }
    false
}

/// The update in a GitHub release JSON, if it is newer than `build`.
pub fn update_from_release(release: &Value, build: &BuildInfo) -> Option<AvailableUpdate> {
    let tag = release.get("tag_name")?.as_str()?;
    if !is_newer(tag, build) {
        return None;
    }
    Some(AvailableUpdate {
        tag: tag.to_string(),
        title: release.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(tag).to_string(),
        url: release.get("html_url").and_then(Value::as_str).unwrap_or(RELEASES_PAGE).to_string(),
    })
}

/// Asks GitHub for the Latest release (blocking; run it off the UI thread).
pub fn check(build: &BuildInfo) -> Result<Option<AvailableUpdate>, String> {
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let agent = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("SabiCode/", env!("CARGO_PKG_VERSION")))
        .build();
    let response = agent
        .get(LATEST_RELEASE_API)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(404, _) => "the releases are not public".to_string(),
            ureq::Error::Status(code, _) => format!("GitHub answered {code}"),
            other => other.to_string(),
        })?;
    let release: Value = response.into_json().map_err(|e| e.to_string())?;
    Ok(update_from_release(&release, build))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CI_BUILD: BuildInfo = BuildInfo { run_number: Some(40), version: "0.1.0" };

    #[test]
    fn newer_builds_and_versions() {
        assert!(is_newer("build-41", &CI_BUILD));
        assert!(!is_newer("build-40", &CI_BUILD));
        assert!(!is_newer("build-39", &CI_BUILD));
        assert!(is_newer("v0.2.0", &CI_BUILD));
        assert!(!is_newer("v0.1.0", &CI_BUILD));
        assert!(!is_newer("nightly", &CI_BUILD));
        let source = BuildInfo { run_number: None, version: "0.1.0" };
        assert!(!is_newer("build-41", &source) && !source.can_check());
    }

    #[test]
    fn release_json() {
        let release = json!({ "tag_name": "build-52", "name": "SabiCode 0.1.0 (build 1a2b3c4)", "html_url": "https://github.com/RaymonDev/sabicode/releases/tag/build-52" });
        let update = update_from_release(&release, &CI_BUILD).unwrap();
        assert_eq!(update.tag, "build-52");
        assert_eq!(update.title, "SabiCode 0.1.0 (build 1a2b3c4)");
        assert!(update.url.ends_with("/tag/build-52"));
        assert_eq!(update_from_release(&json!({ "tag_name": "build-40" }), &CI_BUILD), None);
    }
}
