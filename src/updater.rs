use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

pub const DEFAULT_GITHUB_REPO: &str = "kellogx/maya-driver";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn update_repo() -> String {
    std::env::var("MAYA_DRIVER_UPDATE_REPO")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_GITHUB_REPO.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateCheckResult {
    pub status: String, // "up_to_date" | "update_available" | "not_published" | "error"
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_url: Option<String>,
    pub download_url: Option<String>,
    pub download_name: Option<String>,
    pub sha256_url: Option<String>,
    pub notes: Option<String>,
    pub message: String,
    pub repo: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Remove `<current_exe>.old` left behind by a previous self-update.
pub fn cleanup_old_binary() {
    if let Ok(exe_path) = std::env::current_exe() {
        let old_path = old_binary_path(&exe_path);
        if old_path.exists() {
            let _ = std::fs::remove_file(old_path);
        }
    }
}

fn old_binary_path(exe_path: &std::path::Path) -> PathBuf {
    let mut s = exe_path.as_os_str().to_os_string();
    s.push(".old");
    PathBuf::from(s)
}

fn http_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(15))
        .timeout_write(Duration::from_secs(10))
        .user_agent(&format!("maya-driver/{CURRENT_VERSION}"))
        .build()
}

pub fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(latest_tag: &str, current: &str) -> bool {
    match (parse_semver(latest_tag), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

pub fn extract_sha256_for_asset(sums_text: &str, asset_name: &str) -> Option<String> {
    let target = asset_name.to_lowercase();
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = match parts.next() {
            Some(h) if h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()) => h,
            _ => continue,
        };
        let filename = match parts.next() {
            Some(f) => f.trim_start_matches('*').trim_start_matches("./"),
            None => continue,
        };
        let base = std::path::Path::new(filename)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(filename)
            .to_lowercase();
        if base == target {
            return Some(hash.to_lowercase());
        }
    }
    None
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn check_for_update() -> UpdateCheckResult {
    let repo = update_repo();
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let current = format!("v{CURRENT_VERSION}");

    let resp = match http_agent()
        .get(&url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => {
            return UpdateCheckResult {
                status: "not_published".to_string(),
                current_version: current,
                latest_version: None,
                release_url: None,
                download_url: None,
                download_name: None,
                sha256_url: None,
                notes: None,
                message: "Repository not published yet (local build).".to_string(),
                repo,
            };
        }
        Err(e) => {
            return UpdateCheckResult {
                status: "error".to_string(),
                current_version: current,
                latest_version: None,
                release_url: None,
                download_url: None,
                download_name: None,
                sha256_url: None,
                notes: None,
                message: format!("Update check failed: {e}"),
                repo,
            };
        }
    };

    let release: GithubRelease = match resp.into_json() {
        Ok(rel) => rel,
        Err(e) => {
            return UpdateCheckResult {
                status: "error".to_string(),
                current_version: current,
                latest_version: None,
                release_url: None,
                download_url: None,
                download_name: None,
                sha256_url: None,
                notes: None,
                message: format!("Invalid release metadata: {e}"),
                repo,
            };
        }
    };

    let exe_asset = release.assets.iter().find(|a| {
        let lower = a.name.to_lowercase();
        lower.ends_with(".exe") && (lower.contains("maya_driver") || lower.contains("maya-driver"))
    });
    let sha_asset = release.assets.iter().find(|a| {
        let lower = a.name.to_lowercase();
        lower == "sha256sums.txt" || lower.ends_with("sha256sums.txt")
    });

    if is_newer_version(&release.tag_name, CURRENT_VERSION) {
        let msg = if exe_asset.is_some() && sha_asset.is_some() {
            format!("Update {} is available.", release.tag_name)
        } else {
            format!(
                "Release {} found, but binary or SHA256SUMS.txt asset is missing.",
                release.tag_name
            )
        };
        UpdateCheckResult {
            status: "update_available".to_string(),
            current_version: current,
            latest_version: Some(release.tag_name),
            release_url: Some(release.html_url),
            download_url: exe_asset.map(|a| a.browser_download_url.clone()),
            download_name: exe_asset.map(|a| a.name.clone()),
            sha256_url: sha_asset.map(|a| a.browser_download_url.clone()),
            notes: release.body,
            message: msg,
            repo,
        }
    } else {
        UpdateCheckResult {
            status: "up_to_date".to_string(),
            current_version: current,
            latest_version: Some(release.tag_name),
            release_url: Some(release.html_url),
            download_url: None,
            download_name: None,
            sha256_url: None,
            notes: None,
            message: "You are on the latest version.".to_string(),
            repo,
        }
    }
}

pub fn download_and_apply_update() -> Result<String, String> {
    let check = check_for_update();
    if check.status != "update_available" {
        return Err(check.message);
    }

    let latest_version = check
        .latest_version
        .ok_or_else(|| "Missing latest version tag".to_string())?;
    let download_url = check
        .download_url
        .ok_or_else(|| "Release is missing maya_driver.exe asset".to_string())?;
    let download_name = check
        .download_name
        .unwrap_or_else(|| "maya_driver.exe".to_string());
    let sha256_url = check
        .sha256_url
        .ok_or_else(|| "Release is missing SHA256SUMS.txt verification file".to_string())?;

    let agent = http_agent();

    // 1. Download SHA256SUMS.txt
    let sums_text = agent
        .get(&sha256_url)
        .call()
        .map_err(|e| format!("Failed to download SHA256SUMS.txt: {e}"))?
        .into_string()
        .map_err(|e| format!("Failed to read SHA256SUMS.txt: {e}"))?;

    let expected_hash = extract_sha256_for_asset(&sums_text, &download_name)
        .ok_or_else(|| format!("SHA-256 entry for {download_name} not found in SHA256SUMS.txt"))?;

    // 2. Download binary (capped at 50 MB for safety)
    let mut reader = agent
        .get(&download_url)
        .call()
        .map_err(|e| format!("Failed to download update binary: {e}"))?
        .into_reader()
        .take(50 * 1024 * 1024);

    let mut exe_bytes = Vec::new();
    reader
        .read_to_end(&mut exe_bytes)
        .map_err(|e| format!("Failed to read downloaded binary: {e}"))?;

    if exe_bytes.len() < 1024 {
        return Err("Downloaded binary is unexpectedly small".to_string());
    }

    // 3. Verify SHA-256 before touching disk
    let actual_hash = sha256_hex(&exe_bytes);
    if actual_hash != expected_hash {
        return Err(format!(
            "SHA-256 verification failed (expected {expected_hash}, got {actual_hash})"
        ));
    }

    // 4. Write verified binary to %TEMP%
    let temp_exe = std::env::temp_dir().join(format!("maya_driver_update_{latest_version}.exe"));
    std::fs::write(&temp_exe, &exe_bytes)
        .map_err(|e| format!("Failed to write temp update file: {e}"))?;

    // 5. Rename running exe -> .old and place verified binary at current_exe
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Failed to resolve current executable path: {e}"))?;
    let old_exe = old_binary_path(&current_exe);

    if old_exe.exists() {
        let _ = std::fs::remove_file(&old_exe);
    }

    std::fs::rename(&current_exe, &old_exe)
        .map_err(|e| format!("Failed to stage existing executable: {e}"))?;

    if let Err(e) = std::fs::copy(&temp_exe, &current_exe) {
        // Roll back immediately if copy fails
        let _ = std::fs::rename(&old_exe, &current_exe);
        let _ = std::fs::remove_file(&temp_exe);
        return Err(format!("Failed to install new executable: {e}"));
    }

    let _ = std::fs::remove_file(&temp_exe);

    // 6. Spawn updated binary with --update-wait so old instance releases mutex/port cleanly
    if let Err(e) = Command::new(&current_exe).arg("--update-wait").spawn() {
        let _ = std::fs::remove_file(&current_exe);
        let _ = std::fs::rename(&old_exe, &current_exe);
        return Err(format!("Failed to launch updated executable: {e}"));
    }

    Ok(latest_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_semver() {
        assert_eq!(parse_semver("v1.4.0"), Some((1, 4, 0)));
        assert_eq!(parse_semver("1.5.2"), Some((1, 5, 2)));
        assert_eq!(parse_semver("V2.0"), Some((2, 0, 0)));
        assert_eq!(parse_semver("v1.4.1-beta.1"), Some((1, 4, 1)));
        assert_eq!(parse_semver("invalid"), None);
    }

    #[test]
    fn test_is_newer_version() {
        assert!(is_newer_version("v1.4.1", "1.4.0"));
        assert!(is_newer_version("v2.0.0", "1.9.9"));
        assert!(!is_newer_version("v1.4.0", "1.4.0"));
        assert!(!is_newer_version("v1.3.9", "1.4.0"));
        assert!(!is_newer_version("bad-tag", "1.4.0"));
    }

    #[test]
    fn test_extract_sha256_for_asset() {
        let hash_a = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let hash_b = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
        let sums = format!(
            "# comment\n{hash_a}  maya_driver.exe\n{hash_b} *./other_file.zip\n"
        );
        assert_eq!(
            extract_sha256_for_asset(&sums, "maya_driver.exe"),
            Some(hash_a.to_string())
        );
        assert_eq!(
            extract_sha256_for_asset(&sums, "other_file.zip"),
            Some(hash_b.to_string())
        );
        assert_eq!(extract_sha256_for_asset(&sums, "missing.exe"), None);
    }
}
