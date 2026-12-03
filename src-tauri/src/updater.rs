use crate::snapshots;
use crate::state::AppState;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use subtle::ConstantTimeEq;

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
    pub checksums_download_url: Option<String>,
    pub portable_mode: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateDownloadResult {
    pub asset_name: String,
    pub saved_path: String,
    pub sha256_hex: String,
    pub verified: bool,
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
    let mut checksums_download_url = None;
    if let Some(assets) = body.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let dl = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if dl.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("SHA256SUMS.txt") {
                checksums_download_url = Some(dl.to_string());
                continue;
            }
            let matches_edition = if portable_mode {
                name.to_ascii_lowercase().ends_with("-portable.zip")
            } else {
                name.to_ascii_lowercase().ends_with("-setup.exe")
            };
            if matches_edition && asset_name.is_none() {
                asset_name = Some(name.to_string());
                asset_download_url = Some(dl.to_string());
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
        checksums_download_url,
        portable_mode,
    })
}

pub fn is_allowed_github_download_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    matches!(
        parsed.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("github.com")
            | Some("objects.githubusercontent.com")
            | Some("release-assets.githubusercontent.com")
    )
}

pub fn parse_sha256sums_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.trim();
    if target.is_empty() {
        return None;
    }
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?.trim();
        let raw_file = parts.next()?.trim().trim_start_matches('*');
        let file_name = raw_file
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(raw_file);
        if file_name.eq_ignore_ascii_case(target)
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn verify_bytes_sha256_ct(bytes: &[u8], expected_hex: &str) -> (bool, String) {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let actual_hex = format!("{:x}", hasher.finalize());
    let expected_norm = expected_hex.trim().to_ascii_lowercase();
    let matched = actual_hex.len() == expected_norm.len()
        && bool::from(actual_hex.as_bytes().ct_eq(expected_norm.as_bytes()));
    (matched, actual_hex)
}

fn updates_staging_dir() -> PathBuf {
    std::env::temp_dir().join("airlock-updates")
}

pub async fn download_and_verify_update(
    state: &AppState,
    asset_name: &str,
    asset_url: &str,
    checksums_url: &str,
    portable_mode: bool,
) -> Result<UpdateDownloadResult, String> {
    let safe_name = std::path::Path::new(asset_name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && !n.contains(".."))
        .ok_or_else(|| "Nama aset rilis tidak valid.".to_string())?
        .to_string();

    if !is_allowed_github_download_url(asset_url) || !is_allowed_github_download_url(checksums_url)
    {
        return Err(
            "URL unduhan ditolak: hanya host resmi GitHub Releases (HTTPS) yang diizinkan."
                .to_string(),
        );
    }

    let current_version = env!("CARGO_PKG_VERSION");
    let sums_resp = state
        .http_client
        .get(checksums_url)
        .timeout(Duration::from_secs(20))
        .header("User-Agent", format!("Airlock/{current_version}"))
        .send()
        .await
        .map_err(|e| format!("Gagal mengunduh SHA256SUMS.txt: {e}"))?;
    if !sums_resp.status().is_success() {
        return Err(format!(
            "Gagal mengunduh SHA256SUMS.txt (HTTP {}).",
            sums_resp.status()
        ));
    }
    let sums_text = sums_resp
        .text()
        .await
        .map_err(|e| format!("Gagal membaca isi SHA256SUMS.txt: {e}"))?;
    let expected_hash = parse_sha256sums_for_asset(&sums_text, &safe_name).ok_or_else(|| {
        format!(
            "Entri checksum SHA-256 untuk '{safe_name}' tidak ditemukan di SHA256SUMS.txt (unduhan dibatalkan demi keamanan)."
        )
    })?;

    let asset_resp = state
        .http_client
        .get(asset_url)
        .timeout(Duration::from_secs(180))
        .header("User-Agent", format!("Airlock/{current_version}"))
        .send()
        .await
        .map_err(|e| format!("Gagal mengunduh aset rilis: {e}"))?;
    if !asset_resp.status().is_success() {
        return Err(format!(
            "Gagal mengunduh aset rilis (HTTP {}).",
            asset_resp.status()
        ));
    }
    let bytes = asset_resp
        .bytes()
        .await
        .map_err(|e| format!("Gagal membaca stream biner aset rilis: {e}"))?;

    let dir = updates_staging_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Gagal membuat folder staging update: {e}"))?;
    let part_path = dir.join(format!("{safe_name}.part"));
    std::fs::write(&part_path, &bytes)
        .map_err(|e| format!("Gagal menyimpan file staging update: {e}"))?;

    let (verified, actual_hex) = verify_bytes_sha256_ct(&bytes, &expected_hash);
    if !verified {
        let _ = std::fs::remove_file(&part_path);
        return Err(format!(
            "Verifikasi SHA-256 GAGAL untuk '{safe_name}' (diharapkan {expected_hash}, didapat {actual_hex}). File staging telah dihapus."
        ));
    }

    let final_path = dir.join(&safe_name);
    if std::fs::rename(&part_path, &final_path).is_err() {
        std::fs::copy(&part_path, &final_path)
            .map_err(|e| format!("Gagal memindahkan file update terverifikasi: {e}"))?;
        let _ = std::fs::remove_file(&part_path);
    }

    Ok(UpdateDownloadResult {
        asset_name: safe_name,
        saved_path: final_path.display().to_string(),
        sha256_hex: actual_hex,
        verified: true,
        portable_mode,
    })
}

pub fn launch_verified_update(saved_path: &str, portable_mode: bool) -> Result<String, String> {
    let staging = updates_staging_dir()
        .canonicalize()
        .map_err(|e| format!("Folder staging update tidak ditemukan: {e}"))?;
    let target = PathBuf::from(saved_path.trim())
        .canonicalize()
        .map_err(|e| format!("File update tidak ditemukan: {e}"))?;
    if !target.starts_with(&staging) || !target.is_file() {
        return Err("Path file update berada di luar folder staging terverifikasi.".to_string());
    }
    let raw = target.display().to_string();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();

    #[cfg(target_os = "windows")]
    {
        if portable_mode {
            std::process::Command::new("explorer.exe")
                .arg(format!("/select,{clean}"))
                .spawn()
                .map_err(|e| format!("Gagal membuka folder update: {e}"))?;
            return Ok(format!("Membuka folder update untuk {clean}."));
        }
        std::process::Command::new(&clean)
            .spawn()
            .map_err(|e| format!("Gagal menjalankan installer: {e}"))?;
        Ok(format!("Menjalankan installer {clean}."))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = portable_mode;
        Ok(format!("File update terverifikasi tersedia di {clean}."))
    }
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

    #[test]
    fn test_parse_sha256sums_and_ct_verify() {
        let payload = b"airlock-release-binary-payload";
        let (ok, hex) = verify_bytes_sha256_ct(
            payload,
            &format!("{:x}", Sha256::digest(payload)),
        );
        assert!(ok);

        let sums = format!(
            "# checksums\n{hex}  AirLock_0.3.4_x64-setup.exe\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef *AirLock_0.3.4-portable.zip\n"
        );
        assert_eq!(
            parse_sha256sums_for_asset(&sums, "AirLock_0.3.4_x64-setup.exe").as_deref(),
            Some(hex.as_str())
        );
        assert!(parse_sha256sums_for_asset(&sums, "AirLock_0.3.4-portable.zip").is_some());
        assert!(parse_sha256sums_for_asset(&sums, "missing.exe").is_none());

        let (bad, _) = verify_bytes_sha256_ct(b"tampered", &hex);
        assert!(!bad);
    }

    #[test]
    fn test_is_allowed_github_download_url() {
        assert!(is_allowed_github_download_url(
            "https://github.com/secondbest002/AirLock/releases/download/v0.3.4/SHA256SUMS.txt"
        ));
        assert!(is_allowed_github_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset/foo"
        ));
        assert!(!is_allowed_github_download_url(
            "http://github.com/secondbest002/AirLock/releases/download/v0.3.4/SHA256SUMS.txt"
        ));
        assert!(!is_allowed_github_download_url(
            "https://evil.example.com/SHA256SUMS.txt"
        ));
    }
}
