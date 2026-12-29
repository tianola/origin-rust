//! Phase 4: auto-update check — notify only, never silent install.
//! Queries the GitHub releases API for tianola/origin-rust and
//! compares semver. The user downloads/installs manually.

pub const RELEASES_URL: &str =
    "https://api.github.com/repos/tianola/origin-rust/releases/latest";

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateInfo {
    pub latest: String,
    pub url: String,
    pub newer: bool,
}

pub fn parse_version(v: &str) -> (u64, u64, u64) {
    let v = v.trim().trim_start_matches('v');
    let mut parts = v.split(['.', '-', '+']);
    let n = |p: Option<&str>| p.and_then(|s| s.parse().ok()).unwrap_or(0);
    (n(parts.next()), n(parts.next()), n(parts.next()))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}

pub fn parse_release(json: &str, current: &str) -> Result<UpdateInfo, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "GitHub answered something unreadable".to_string())?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "No published release yet".to_string())?;
    let url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .unwrap_or("https://github.com/tianola/origin-rust/releases")
        .to_string();
    Ok(UpdateInfo {
        latest: tag.trim_start_matches('v').to_string(),
        url,
        newer: is_newer(tag, current),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compare() {
        assert!(is_newer("v0.6.0", "0.5.0"));
        assert!(is_newer("0.5.1", "0.5.0"));
        assert!(!is_newer("v0.5.0", "0.5.0"));
        assert!(!is_newer("v0.4.9", "0.5.0"));
        let info = parse_release(
            r#"{"tag_name":"v0.6.0","html_url":"https://github.com/tianola/origin-rust/releases/tag/v0.6.0"}"#,
            "0.5.0",
        )
        .unwrap();
        assert!(info.newer);
        assert_eq!(info.latest, "0.6.0");
    }
}
