//! Local persistence: data directory, atomic JSON files, timestamps.
//!
//! Data dir (never the cache dir): `ORIGIN_DATA_DIR` override, else
//! `%LOCALAPPDATA%\OriginRust\data` on Windows,
//! `$XDG_DATA_HOME/origin-rust` / `~/.local/share/origin-rust` elsewhere.
//! Writes are atomic (tmp + rename); a corrupt file is renamed to `.bak`
//! and treated as absent — never a panic, never a silent overwrite.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("ORIGIN_DATA_DIR") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        if let Some(p) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(p).join("OriginRust").join("data");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(p) = std::env::var_os("XDG_DATA_HOME") {
            return PathBuf::from(p).join("origin-rust");
        }
        if let Some(p) = std::env::var_os("HOME") {
            return PathBuf::from(p)
                .join(".local")
                .join("share")
                .join("origin-rust");
        }
    }
    PathBuf::from(".origin-data")
}

fn ensure_dir() -> PathBuf {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Atomic write: tmp file in the same directory, then rename over.
pub fn save_bytes(name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let dir = ensure_dir();
    let tmp = dir.join(format!("{name}.tmp"));
    std::fs::write(&tmp, bytes)?;
    restrict_permissions(&tmp);
    std::fs::rename(&tmp, dir.join(name))?;
    Ok(())
}

pub fn load_bytes(name: &str) -> Option<Vec<u8>> {
    std::fs::read(data_dir().join(name)).ok()
}

pub fn delete(name: &str) {
    let _ = std::fs::remove_file(data_dir().join(name));
}

pub fn save_json<T: serde::Serialize>(name: &str, value: &T) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    save_bytes(name, text.as_bytes()).map_err(|e| e.to_string())
}

/// Load JSON; corrupt content is moved aside to `<name>.bak` and `None`
/// is returned so the app starts clean instead of crashing.
pub fn load_json<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    let bytes = load_bytes(name)?;
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(_) => {
            let dir = data_dir();
            let _ = std::fs::rename(dir.join(name), dir.join(format!("{name}.bak")));
            None
        }
    }
}

/// Owner-only permissions on non-Windows (0600). On Windows the DPAPI
/// blob is the protection for secrets; plain files hold no secrets.
#[cfg(not(windows))]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}
#[cfg(windows)]
fn restrict_permissions(_path: &std::path::Path) {}

pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// ISO-8601 UTC with milliseconds, e.g. `2026-12-29T10:00:00.000Z`
/// (the format stremio-core writes for `_mtime` / `lastWatched`).
pub fn iso_from_epoch_ms(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let millis = ms.rem_euclid(1000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (h, mi, s) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    // civil-from-days (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{millis:03}Z")
}

pub fn now_iso() -> String {
    iso_from_epoch_ms(now_epoch_ms())
}

/// Parse an ISO-8601 timestamp (`...Z` or with offset) to epoch ms.
/// Returns 0 for anything unparseable (treated as oldest in merges).
pub fn epoch_ms_from_iso(s: &str) -> i64 {
    let b = s.as_bytes();
    if b.len() < 19 {
        return 0;
    }
    let num = |a: usize, n: usize| -> Option<i64> { s.get(a..a + n)?.parse().ok() };
    let (Some(year), Some(month), Some(day), Some(h), Some(mi), Some(sec)) = (
        num(0, 4),
        num(5, 2),
        num(8, 2),
        num(11, 2),
        num(14, 2),
        num(17, 2),
    ) else {
        return 0;
    };
    let mut millis: i64 = 0;
    if b.get(19) == Some(&b'.') {
        let frac: String = s[20..].chars().take_while(|c| c.is_ascii_digit()).collect();
        if !frac.is_empty() {
            let padded = format!("{frac:0<3}");
            millis = padded[..3].parse().unwrap_or(0);
        }
    }
    // days-from-civil
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut ms = ((days * 86_400 + h * 3600 + mi * 60 + sec) * 1000) + millis;
    // timezone offset ±HH:MM after the time part
    if let Some(pos) = s.rfind(['+', '-']) {
        if pos > 10 {
            if let (Some(oh), Some(om)) = (
                s.get(pos + 1..pos + 3).and_then(|v| v.parse::<i64>().ok()),
                s.get(pos + 4..pos + 6).and_then(|v| v.parse::<i64>().ok()),
            ) {
                let off = (oh * 3600 + om * 60) * 1000;
                if s.as_bytes()[pos] == b'+' {
                    ms -= off;
                } else {
                    ms += off;
                }
            }
        }
    }
    ms
}

#[cfg(test)]
pub static TEST_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trip() {
        for ms in [0i64, 1_767_000_000_123, 1_735_689_600_000, 951_782_400_000] {
            assert_eq!(epoch_ms_from_iso(&iso_from_epoch_ms(ms)), ms, "ms={ms}");
        }
        assert_eq!(iso_from_epoch_ms(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            epoch_ms_from_iso("2026-12-29T12:00:00.000+02:00"),
            epoch_ms_from_iso("2026-12-29T10:00:00.000Z")
        );
        assert_eq!(epoch_ms_from_iso("garbage"), 0);
    }

    #[test]
    fn atomic_json_round_trip_and_corrupt_backup() {
        let _guard = TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("origin-storage-test-{}", std::process::id()));
        std::env::set_var("ORIGIN_DATA_DIR", &dir);
        save_json("t.json", &serde_json::json!({"a": 1})).unwrap();
        let v: serde_json::Value = load_json("t.json").unwrap();
        assert_eq!(v["a"], 1);
        std::fs::write(dir.join("t.json"), b"{not json").unwrap();
        let none: Option<serde_json::Value> = load_json("t.json");
        assert!(none.is_none());
        assert!(dir.join("t.json.bak").exists());
        std::env::remove_var("ORIGIN_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
