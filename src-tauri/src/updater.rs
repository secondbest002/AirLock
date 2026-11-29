use crate::snapshots;
use crate::state::AppState;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/secondbest002/AirLock/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
    pub asset_name: Option<String>,
    pub asset_download_url: Option<String>,
    pub portable_mode: bool,
}

fn parse_semver_tuple(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next()?.trim();
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    match (parse_semver_tuple(current), parse_semver_tuple(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

pub async fn check_for_updates(state: &AppState) -> Result<UpdateCheckResult, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let portable_mode = snapshots::is_portable_mode();

    let resp = state
        .http_client
        .get(LATEST_RELEASE_API)
        .timeout(Duration::from_secs(5))
        .header("User-Agent", format!("Airlock/{current_version}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Gagal menghubungi GitHub Releases: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub Releases API status {}", resp.status()));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Gagal mem-parsing respons GitHub Releases: {e}"))?;

    let latest_tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or(&current_version)
        .trim()
        .to_string();
    let latest_version = latest_tag
        .trim_start_matches('v')
        .trim_start_matches('V')
        .to_string();
    let release_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/secondbest002/AirLock/releases/latest")
        .to_string();

    let mut asset_name = None;
    let mut asset_download_url = None;
    if let Some(assets) = body.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let dl = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let matches_edition = if portable_mode {
                name.to_ascii_lowercase().ends_with("-portable.zip")
            } else {
                name.to_ascii_lowercase().ends_with("-setup.exe")
            };
            if matches_edition && !dl.is_empty() {
                asset_name = Some(name.to_string());
                asset_download_url = Some(dl.to_string());
                break;
            }
        }
    }

    let update_available = is_newer_semver(&current_version, &latest_version);

    Ok(UpdateCheckResult {
        current_version,
        latest_version,
        update_available,
        release_url,
        asset_name,
        asset_download_url,
        portable_mode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_newer_semver() {
        assert!(is_newer_semver("0.2.3", "v0.2.4"));
        assert!(is_newer_semver("0.2.3", "0.3.0"));
        assert!(is_newer_semver("0.2.3", "1.0.0"));
        assert!(!is_newer_semver("0.2.3", "v0.2.3"));
        assert!(!is_newer_semver("0.2.3", "0.2.2"));
        assert!(!is_newer_semver("0.3.0", "0.2.9"));
        assert!(!is_newer_semver("0.2.3", "invalid"));
    }
}
