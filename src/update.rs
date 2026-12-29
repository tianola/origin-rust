//! Auto-update (0.7.0): check GitHub Releases, download setup exe
//! (preferred) or portable zip, verify SHA-256 against the release
//! asset digest, prompt in UI, apply on restart. Never silent/forced.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

pub const RELEASES_URL: &str = "https://api.github.com/repos/tianola/origin-rust/releases/latest";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub digest: Option<String>,
}
impl ReleaseAsset {
    pub fn is_installer(&self) -> bool {
        self.name.ends_with("_windows_setup.exe")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UpdateInfo {
    pub latest: String,
    pub url: String,
    pub newer: bool,
    pub asset: Option<ReleaseAsset>,
}

pub fn parse_version(v: &str) -> (u64, u64, u64) {
    let v = v.trim().trim_start_matches('v');
    let mut parts = v.split(['.', '-', '+']);
    let n = |p: Option<&str>| p.and_then(|s| s.parse().ok()).unwrap_or(0);
    (n(parts.next()), n(parts.next()), n(parts.next()))
}
/// Startup check throttle: at most once per day, opt-out respected.
pub fn should_check_now(enabled: bool, last_check_epoch: i64, now_epoch: i64) -> bool {
    enabled && now_epoch - last_check_epoch >= 86_400
}
/// Prompt only for a strictly newer release.
pub fn should_prompt(latest: &str, current: &str, dismissed_version: &str) -> bool {
    is_newer(latest, current) && latest.trim_start_matches('v') != dismissed_version
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}
pub fn pick_asset(assets: &[ReleaseAsset]) -> Option<ReleaseAsset> {
    assets
        .iter()
        .find(|a| a.is_installer())
        .or_else(|| {
            assets
                .iter()
                .find(|a| a.name.ends_with("_windows_portable.zip"))
        })
        .cloned()
}
pub fn parse_release(json: &str, current: &str) -> Result<UpdateInfo, String> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|_| "GitHub answered something unreadable".to_string())?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or_else(|| "No published release yet".to_string())?;
    let url = v
        .get("html_url")
        .and_then(|u| u.as_str())
        .unwrap_or("https://github.com/tianola/origin-rust/releases")
        .to_string();
    let assets: Vec<ReleaseAsset> = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    Some(ReleaseAsset {
                        name: a.get("name")?.as_str()?.to_string(),
                        url: a.get("browser_download_url")?.as_str()?.to_string(),
                        size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
                        digest: a
                            .get("digest")
                            .and_then(|d| d.as_str())
                            .map(|d| d.to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(UpdateInfo {
        latest: tag.trim_start_matches('v').to_string(),
        url,
        newer: is_newer(tag, current),
        asset: pick_asset(&assets),
    })
}
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
/// Missing/malformed digest is a hard failure: never install
/// unverified bytes.
pub fn verify_digest(bytes: &[u8], digest: Option<&str>) -> Result<(), String> {
    let expected = digest
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| "Release asset has no SHA-256 digest — refusing to install".to_string())?;
    let actual = sha256_hex(bytes);
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "Downloaded file failed SHA-256 verification (expected {expected}, got {actual})"
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StagedUpdate {
    pub version: String,
    pub asset_path: PathBuf,
    pub installer: bool,
}
fn updates_dir() -> PathBuf {
    crate::storage::data_dir().join("updates")
}
pub fn download_and_stage(
    client: &reqwest::blocking::Client,
    info: &UpdateInfo,
) -> Result<StagedUpdate, String> {
    let asset = info
        .asset
        .as_ref()
        .ok_or_else(|| "This release has no Windows setup or portable zip".to_string())?;
    if asset.digest.is_none() {
        return Err("Release asset has no SHA-256 digest — refusing to install".into());
    }
    let bytes = client
        .get(&asset.url)
        .header("Accept", "application/octet-stream")
        .timeout(std::time::Duration::from_secs(600))
        .send()
        .map_err(|e| format!("Update download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Update download failed: {e}"))?
        .bytes()
        .map_err(|e| format!("Update download failed: {e}"))?;
    if asset.size > 0 && bytes.len() as u64 != asset.size {
        return Err(format!(
            "Update download incomplete ({} of {} bytes)",
            bytes.len(),
            asset.size
        ));
    }
    verify_digest(&bytes, asset.digest.as_deref())?;
    let dir = updates_dir().join(&info.latest);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file_name = Path::new(&asset.name)
        .file_name()
        .ok_or_else(|| "Bad asset name".to_string())?;
    let path = dir.join(file_name);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let staged = StagedUpdate {
        version: info.latest.clone(),
        asset_path: path,
        installer: asset.is_installer(),
    };
    let _ = crate::storage::save_json("pending-update.json", &staged);
    Ok(staged)
}
pub fn pending_update() -> Option<StagedUpdate> {
    crate::storage::load_json::<StagedUpdate>("pending-update.json")
        .filter(|s| s.asset_path.exists() && is_newer(&s.version, env!("CARGO_PKG_VERSION")))
}
pub fn clear_pending() {
    crate::storage::delete("pending-update.json");
}

const SWAP_FILES: &[&str] = &[
    "origin-rust.exe",
    "libmpv-2.dll",
    "libEGL.dll",
    "libGLESv2.dll",
    "README.md",
    "LICENSE",
];

pub fn extract_portable(zip_path: &Path, staging: &Path) -> Result<PathBuf, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(staging).map_err(|e| e.to_string())?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let dest = staging.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out).map_err(|e| e.to_string())?;
        }
    }
    if staging.join("origin-rust.exe").exists() {
        return Ok(staging.to_path_buf());
    }
    for entry in std::fs::read_dir(staging).map_err(|e| e.to_string())? {
        let p = entry.map_err(|e| e.to_string())?.path();
        if p.is_dir() && p.join("origin-rust.exe").exists() {
            return Ok(p);
        }
    }
    Err("Portable zip does not contain origin-rust.exe".into())
}

/// Swap staged files into install_dir with rollback via `.bak`.
pub fn swap_portable_files(staged_dir: &Path, install_dir: &Path) -> Result<(), String> {
    for name in SWAP_FILES {
        if !staged_dir.join(name).exists() {
            return Err(format!("Staged update is missing {name} — nothing changed"));
        }
    }
    let mut backed_up: Vec<&str> = Vec::new();
    let rollback = |backed_up: &[&str]| {
        for name in backed_up {
            let bak = install_dir.join(format!("{name}.bak"));
            let cur = install_dir.join(name);
            let _ = std::fs::remove_file(&cur);
            let _ = std::fs::rename(&bak, &cur);
        }
    };
    for name in SWAP_FILES {
        let cur = install_dir.join(name);
        if cur.exists() {
            let bak = install_dir.join(format!("{name}.bak"));
            let _ = std::fs::remove_file(&bak);
            if let Err(e) = std::fs::rename(&cur, &bak) {
                rollback(&backed_up);
                return Err(format!("Could not back up {name}: {e} — rolled back"));
            }
            backed_up.push(name);
        }
    }
    for name in SWAP_FILES {
        if let Err(e) = std::fs::copy(staged_dir.join(name), install_dir.join(name)) {
            rollback(&backed_up);
            return Err(format!("Could not install {name}: {e} — rolled back"));
        }
    }
    for sub in ["assets/fonts", "licenses"] {
        let src = staged_dir.join(sub);
        if src.is_dir() {
            let dst = install_dir.join(sub);
            let _ = std::fs::create_dir_all(&dst);
            if let Ok(entries) = std::fs::read_dir(&src) {
                for entry in entries.flatten() {
                    let _ = std::fs::copy(entry.path(), dst.join(entry.file_name()));
                }
            }
        }
    }
    Ok(())
}
pub fn cleanup_backups(install_dir: &Path) {
    for name in SWAP_FILES {
        let _ = std::fs::remove_file(install_dir.join(format!("{name}.bak")));
    }
}
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}
/// Apply staged update + restart. Explicit user confirmation only.
pub fn apply_and_restart(staged: &StagedUpdate) -> Result<(), String> {
    if staged.installer {
        std::process::Command::new(&staged.asset_path)
            .arg("/S")
            .spawn()
            .map_err(|e| format!("Could not start the installer: {e}"))?;
        clear_pending();
        std::process::exit(0);
    }
    let staging = updates_dir().join(format!("{}-extracted", staged.version));
    let staged_dir = extract_portable(&staged.asset_path, &staging)?;
    let install_dir = exe_dir();
    swap_portable_files(&staged_dir, &install_dir)?;
    clear_pending();
    std::process::Command::new(install_dir.join("origin-rust.exe"))
        .spawn()
        .map_err(|e| format!("Update installed but relaunch failed: {e}"))?;
    std::process::exit(0);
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
        assert!(!is_newer("v0.6.0", "0.6.0"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("v0.9.0", "0.8.0"), "0.8 -> 0.9 prompts");
        assert!(should_prompt("v0.9.0", "0.8.0", ""));
        assert!(!should_prompt("v0.9.0", "0.8.0", "0.9.0"));
        assert!(!should_check_now(false, 0, 999_999_999));
        assert!(should_check_now(true, 0, 999_999_999));
        assert!(!should_check_now(true, 1000, 1000 + 3600));
    }
    #[test]
    fn parse_release_picks_setup_over_zip() {
        let json = r#"{"tag_name":"v0.7.0","html_url":"https://example/r","assets":[
          {"name":"origin-rust_0.7.0_windows_portable.zip","browser_download_url":"https://example/z.zip","size":10,"digest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
          {"name":"origin-rust_0.7.0_windows_setup.exe","browser_download_url":"https://example/s.exe","size":20,"digest":"sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}]}"#;
        let info = parse_release(json, "0.6.0").unwrap();
        assert!(info.newer && info.latest == "0.7.0");
        let asset = info.asset.unwrap();
        assert!(asset.is_installer() && asset.size == 20);
    }
    #[test]
    fn parse_release_up_to_date() {
        let info = parse_release(
            r#"{"tag_name":"v0.6.0","html_url":"https://example/r","assets":[]}"#,
            "0.6.0",
        )
        .unwrap();
        assert!(!info.newer && info.asset.is_none());
    }
    #[test]
    fn digest_verification() {
        let good = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify_digest(b"abc", Some(good)).is_ok());
        assert!(verify_digest(b"abd", Some(good)).is_err());
        assert!(verify_digest(b"abc", None).is_err());
        assert!(verify_digest(b"abc", Some("sha256:xyz")).is_err());
    }
    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("origin-update-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn portable_swap_and_rollback() {
        let install = temp_dir("install");
        let staged = temp_dir("staged");
        for name in SWAP_FILES {
            std::fs::write(install.join(name), format!("old {name}")).unwrap();
            std::fs::write(staged.join(name), format!("new {name}")).unwrap();
        }
        swap_portable_files(&staged, &install).unwrap();
        for name in SWAP_FILES {
            assert_eq!(
                std::fs::read_to_string(install.join(name)).unwrap(),
                format!("new {name}")
            );
            assert!(install.join(format!("{name}.bak")).exists());
        }
        cleanup_backups(&install);
        assert!(!install.join("origin-rust.exe.bak").exists());
        std::fs::remove_file(staged.join("libmpv-2.dll")).unwrap();
        assert!(swap_portable_files(&staged, &install).is_err());
        assert_eq!(
            std::fs::read_to_string(install.join("origin-rust.exe")).unwrap(),
            "new origin-rust.exe"
        );
        let _ = std::fs::remove_dir_all(&install);
        let _ = std::fs::remove_dir_all(&staged);
    }
    #[test]
    fn extract_portable_zip_layout() {
        use std::io::Write;
        let dir = temp_dir("zip");
        let zip_path = dir.join("origin-rust_0.7.0_windows_portable.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            writer
                .start_file("origin-rust_0.7.0_windows_portable/origin-rust.exe", opts)
                .unwrap();
            writer.write_all(b"MZ fake exe").unwrap();
            writer.start_file("../evil.txt", opts).unwrap();
            writer.write_all(b"evil").unwrap();
            writer.finish().unwrap();
        }
        let root = extract_portable(&zip_path, &dir.join("staging")).unwrap();
        assert!(root.join("origin-rust.exe").exists());
        assert!(!dir.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
