//! `engines.vscode` compatibility, ported from
//! `reference/vscode/src/vs/platform/extensions/common/extensionValidator.ts` (`parseVersion`,
//! `normalizeVersion`, `isValidVersion`), without the product-date (`-yyyymmdd`) check.

/// The VS Code version SabiCode is API-compatible with.
pub const PRODUCT_VERSION: &str = "1.148.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Normalized {
    major: u64,
    major_must_equal: bool,
    minor: u64,
    minor_must_equal: bool,
    patch: u64,
    patch_must_equal: bool,
    is_minimum: bool,
}

/// `^1.2.3`, `>=1.2.3`, `1.x.x`, `1.2.3-insider`, `*`.
fn parse(version: &str) -> Option<Normalized> {
    let v = version.trim();
    if v == "*" {
        return Some(Normalized {
            major: 0,
            major_must_equal: false,
            minor: 0,
            minor_must_equal: false,
            patch: 0,
            patch_must_equal: false,
            is_minimum: false,
        });
    }
    let (caret, gte, rest) = if let Some(r) = v.strip_prefix('^') {
        (true, false, r)
    } else if let Some(r) = v.strip_prefix(">=") {
        (false, true, r)
    } else {
        (false, false, v)
    };
    // Drop a `-prerelease` suffix after the patch component.
    let mut parts = rest.splitn(3, '.');
    let (maj, min, pat) = (parts.next()?, parts.next()?, parts.next()?);
    let pat = pat.split('-').next()?;
    let component = |s: &str| -> Option<(u64, bool)> {
        if s == "x" {
            Some((0, false))
        } else if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
            Some((s.parse().ok()?, true))
        } else {
            None
        }
    };
    let (major, major_must_equal) = component(maj)?;
    let (minor, mut minor_must_equal) = component(min)?;
    let (patch, mut patch_must_equal) = component(pat)?;
    if caret {
        if major == 0 {
            patch_must_equal = false;
        } else {
            minor_must_equal = false;
            patch_must_equal = false;
        }
    }
    Some(Normalized {
        major,
        major_must_equal,
        minor,
        minor_must_equal,
        patch,
        patch_must_equal,
        is_minimum: gte,
    })
}

/// Whether product `version` (e.g. `1.148.0`) satisfies an extension's `engines.vscode` range.
pub fn is_valid_version(version: &str, desired: &str) -> bool {
    let (Some(v), Some(d)) = (parse(version), parse(desired)) else {
        return false;
    };
    let (mut dmaj, mut dmin, mut dpat) = (d.major, d.minor, d.patch);
    let (mut maj_eq, mut min_eq, mut pat_eq) = (d.major_must_equal, d.minor_must_equal, d.patch_must_equal);

    if d.is_minimum {
        return (v.major, v.minor, v.patch) >= (d.major, d.minor, d.patch);
    }
    // Anything < 1.0.0 is compatible with >= 1.0.0, except exact matches.
    if v.major == 1 && dmaj == 0 && (!maj_eq || !min_eq || !pat_eq) {
        (dmaj, dmin, dpat) = (1, 0, 0);
        (maj_eq, min_eq, pat_eq) = (true, false, false);
    }
    if v.major != dmaj {
        return v.major > dmaj && !maj_eq;
    }
    if v.minor != dmin {
        return v.minor > dmin && !min_eq;
    }
    if v.patch != dpat {
        return v.patch > dpat && !pat_eq;
    }
    true
}

/// `engines.vscode` check against SabiCode's [`PRODUCT_VERSION`]. A missing engine is accepted.
pub fn is_engine_compatible(engine: &str) -> bool {
    engine.trim().is_empty() || is_valid_version(PRODUCT_VERSION, engine)
}

/// Orders `a` vs `b` as dotted numeric versions (`1.10.0` > `1.9.3`); non-numeric parts compare as 0.
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |s: &str| -> Vec<u64> {
        s.split(['.', '-'])
            .take(3)
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    key(a).cmp(&key(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_ranges_like_vscode() {
        assert!(is_valid_version("1.148.0", "^1.60.0"));
        assert!(is_valid_version("1.148.0", ">=1.148.0"));
        assert!(!is_valid_version("1.148.0", "^1.149.0"));
        assert!(!is_valid_version("1.148.0", ">=1.200.0"));
        assert!(is_valid_version("1.148.0", "*"));
        assert!(is_valid_version("1.148.0", "1.x.x"));
        assert!(!is_valid_version("1.148.0", "1.147.0"));
        assert!(is_valid_version("1.148.0", "^1.148.0-insider"));
        assert!(is_valid_version("1.148.0", "^0.10.0"), "pre-1.0 ranges are accepted");
        assert!(!is_valid_version("1.148.0", "^2.0.0"));
        assert!(!is_valid_version("1.148.0", "garbage"));
        assert!(is_engine_compatible(""));
        assert_eq!(compare_versions("1.10.0", "1.9.3"), std::cmp::Ordering::Greater);
    }
}
