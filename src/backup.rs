//! Settings export / import (0.8.0, piece B).
//!
//! A backup file is meant to be shareable (move to a new PC, attach to
//! a support request), so it must never carry secrets. The app's
//! secret inventory, from reading `settings.rs` / `storage.rs` /
//! `session.rs` / `recommendations.rs` / `livetv.rs` / `addons.rs`:
//!
//! - `settings.json` itself holds no secrets: presentation mode, cache
//!   cap, download dir, language, update-check toggle. Those five
//!   fields are the exportable core.
//! - DPAPI-protected stores hold everything sensitive and are **never**
//!   exported: Stremio `authKey` (`session.bin`), addon collection
//!   with `transportUrl`s that embed config/debrid secrets
//!   (`addons.bin`), download URLs with tokens (`downloads.bin`),
//!   Xtream username/password + M3U URLs (`livetv.bin`), TMDB key and
//!   Trakt client secret / access + refresh tokens (`services.bin`).
//!   The Stremio password is never stored at all.
//! - Addons may be listed by name + manifest URL **only after**
//!   sanitisation: query string, fragment and userinfo are stripped,
//!   because that is where addon config secrets live. If stripping
//!   changed the URL, `config_omitted` is set so the importer can warn
//!   that the addon needs reconfiguring after reinstall.
//!
//! Import is hostile-input territory (a backup file can come from
//! anywhere): size-capped, schema- and version-checked, wrong types
//! rejected, and any secret-named field found anywhere in the file is
//! dropped and reported by name — never applied, never echoed with its
//! value. Unknown fields are ignored with a warning, so newer backups
//! degrade gracefully on older builds (within the same major schema).

use serde_json::{json, Map, Value};

use crate::settings::Settings;

pub const BACKUP_SCHEMA: &str = "origin-rust-backup";
pub const BACKUP_VERSION: u32 = 1;
/// Import size cap. A real backup is a few KB.
pub const MAX_BACKUP_BYTES: usize = 1024 * 1024;
pub const MAX_ADDONS: usize = 200;

/// Field names that must never appear in an export and are dropped on
/// import wherever they occur (compared case-insensitively, ignoring
/// `_`/`-`). Covers every secret the app stores today.
pub const SECRET_FIELD_NAMES: &[&str] = &[
    "authkey",
    "password",
    "passwd",
    "tmdbkey",
    "tmdbapikey",
    "traktclientid",
    "traktclientsecret",
    "traktaccesstoken",
    "traktrefreshtoken",
    "clientsecret",
    "accesstoken",
    "refreshtoken",
    "apikey",
    "token",
    "secret",
    "transporturl",
    "username",
    "xtreamusername",
    "xtreampassword",
    "session",
    "cookie",
    "authorization",
];

fn is_secret_field(key: &str) -> bool {
    let normalised: String = key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    SECRET_FIELD_NAMES.contains(&normalised.as_str())
}

/// One addon reference that is safe to put in a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonRef {
    pub name: String,
    /// Sanitised manifest URL: no query, fragment, or userinfo.
    pub manifest_url: String,
    /// True when sanitisation removed something (query/userinfo), so
    /// the addon will need its configuration re-entered after import.
    pub config_omitted: bool,
}

impl AddonRef {
    /// Build from a live (possibly secret-bearing) transport/manifest
    /// URL. Returns `None` for URLs that are not safe addon manifests
    /// at all (non-http(s), http off-localhost, traversal, controls).
    pub fn from_transport_url(name: &str, url: &str) -> Option<AddonRef> {
        let (manifest_url, config_omitted) = sanitize_manifest_url(url)?;
        Some(AddonRef {
            name: sanitize_name(name),
            manifest_url,
            config_omitted,
        })
    }
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Strip query/fragment/userinfo from a manifest URL and validate the
/// rest. Returns `(clean_url, removed_something)`.
pub fn sanitize_manifest_url(url: &str) -> Option<(String, bool)> {
    let url = url.trim();
    if url.is_empty()
        || url.len() > 4096
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let mut removed = false;
    let (authority_path, _fragment) = match rest.split_once('#') {
        Some((before, _)) => {
            removed = true;
            (before, ())
        }
        None => (rest, ()),
    };
    let (authority_path, _query) = match authority_path.split_once('?') {
        Some((before, _)) => {
            removed = true;
            (before, ())
        }
        None => (authority_path, ()),
    };
    let (authority, path) = match authority_path.find('/') {
        Some(i) => (&authority_path[..i], &authority_path[i..]),
        None => (authority_path, ""),
    };
    let host_port = match authority.rsplit_once('@') {
        Some((_userinfo, host)) => {
            removed = true;
            host
        }
        None => authority,
    };
    if host_port.is_empty() {
        return None;
    }
    let host = host_port
        .rsplit_once(':')
        .filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
        .map(|(h, _)| h)
        .unwrap_or(host_port);
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if bare_host.is_empty()
        || !bare_host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'))
    {
        return None;
    }
    if scheme == "http"
        && !matches!(
            bare_host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "::1"
        )
    {
        return None;
    }
    // Path: must be a manifest path without traversal. A bare host is
    // normalised to /manifest.json, matching the install flow.
    let path = if path.is_empty() || path == "/" {
        "/manifest.json".to_string()
    } else {
        path.trim_end_matches('/').to_string()
    };
    if path.split('/').any(|seg| seg == ".." || seg == ".")
        || path.contains('\\')
        || !path.ends_with("/manifest.json")
    {
        return None;
    }
    Some((format!("{scheme}://{host_port}{path}"), removed))
}

// ---- export -----------------------------------------------------------------

const PRESENT_MODES: &[&str] = &["auto", "pbo", "gdi", "angle", "swap"];

fn sanitized_settings(settings: &Settings) -> Value {
    let present = if PRESENT_MODES.contains(&settings.present_mode.as_str()) {
        settings.present_mode.as_str()
    } else {
        "auto"
    };
    let cache = if settings.cache_cap_gb.is_finite() {
        settings.cache_cap_gb.clamp(0.5, 1000.0)
    } else {
        20.0
    };
    let language = sanitize_language(&settings.language);
    // Download dir is a local path the user chose; it can contain
    // their Windows username. That is their own backup file, so it is
    // kept (it is the point of a backup) but control characters are
    // stripped. The crash bundle redacts it instead (crashbundle.rs).
    let download_dir: String = settings
        .download_dir
        .chars()
        .filter(|c| !c.is_control())
        .take(1024)
        .collect();
    json!({
        "present_mode": present,
        "cache_cap_gb": cache,
        "download_dir": download_dir,
        "language": language,
        "check_updates": settings.check_updates,
    })
}

fn sanitize_language(language: &str) -> String {
    let ok = (2..=12).contains(&language.len())
        && language
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'-');
    if ok {
        language.to_string()
    } else {
        "en".to_string()
    }
}

/// Build the backup document. `exported_at` is an ISO-8601 string the
/// caller supplies (`storage::now_iso()`), keeping this module pure.
/// `addons` must already be [`AddonRef`]s (sanitised by construction).
pub fn export_backup(settings: &Settings, addons: &[AddonRef], exported_at: &str) -> Value {
    let addon_values: Vec<Value> = addons
        .iter()
        .take(MAX_ADDONS)
        .map(|a| {
            json!({
                "name": a.name,
                "manifest_url": a.manifest_url,
                "config_omitted": a.config_omitted,
            })
        })
        .collect();
    json!({
        "schema": BACKUP_SCHEMA,
        "version": BACKUP_VERSION,
        "exported_at": exported_at,
        "app": "origin-rust",
        "settings": sanitized_settings(settings),
        "addons": addon_values,
        "excluded": "Secrets are never exported: Stremio authKey/password, \
                     TMDB key, Trakt credentials/tokens, Xtream login, \
                     addon transport URLs and download URLs stay on this PC.",
    })
}

/// Pretty-printed export, ready to write to a user-chosen file.
pub fn export_backup_json(settings: &Settings, addons: &[AddonRef], exported_at: &str) -> String {
    serde_json::to_string_pretty(&export_backup(settings, addons, exported_at))
        .unwrap_or_else(|_| "{}".to_string())
}

// ---- import -----------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ImportedBackup {
    pub settings: Settings,
    pub addons: Vec<AddonRef>,
    /// Names (never values) of secret fields found and dropped.
    pub dropped_secret_fields: Vec<String>,
    /// Non-fatal notes: unknown fields, clamped values, addons whose
    /// config was omitted, invalid addon entries skipped.
    pub warnings: Vec<String>,
}

/// Parse and validate a backup file's bytes. Nothing is applied by
/// this function: the caller shows the result and only then saves
/// `settings` / offers the addons for reinstall.
pub fn import_backup(bytes: &[u8]) -> Result<ImportedBackup, String> {
    if bytes.len() > MAX_BACKUP_BYTES {
        return Err(format!(
            "backup file is too large ({} bytes, limit {MAX_BACKUP_BYTES})",
            bytes.len()
        ));
    }
    let root: Value =
        serde_json::from_slice(bytes).map_err(|_| "backup file is not valid JSON".to_string())?;
    let obj = root
        .as_object()
        .ok_or_else(|| "backup file must be a JSON object".to_string())?;

    match obj.get("schema").and_then(Value::as_str) {
        Some(BACKUP_SCHEMA) => {}
        _ => return Err("not an Origin Rust backup file (schema mismatch)".into()),
    }
    let version = obj
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| "backup file has no numeric version".to_string())?;
    if version == 0 || version > BACKUP_VERSION as u64 {
        return Err(format!(
            "backup version {version} is not supported by this build (supports up to {BACKUP_VERSION})"
        ));
    }

    let mut dropped: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    collect_secret_fields(&root, &mut dropped);

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "schema" | "version" | "exported_at" | "app" | "settings" | "addons" | "excluded"
        ) && !is_secret_field(key)
        {
            warnings.push(format!("ignored unknown field: {key}"));
        }
    }

    let settings = import_settings(obj.get("settings"), &mut warnings)?;
    let addons = import_addons(obj.get("addons"), &mut warnings);

    dropped.sort();
    dropped.dedup();
    Ok(ImportedBackup {
        settings,
        addons,
        dropped_secret_fields: dropped,
        warnings,
    })
}

/// Walk the whole document collecting secret-named keys. Their values
/// are never read beyond this, never applied, never reported.
fn collect_secret_fields(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if is_secret_field(key) {
                    out.push(key.clone());
                } else {
                    collect_secret_fields(child, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_secret_fields(item, out);
            }
        }
        _ => {}
    }
}

fn import_settings(value: Option<&Value>, warnings: &mut Vec<String>) -> Result<Settings, String> {
    let mut settings = Settings::default();
    let Some(value) = value else {
        warnings.push("backup has no settings section; defaults used".into());
        return Ok(settings);
    };
    let obj: &Map<String, Value> = value
        .as_object()
        .ok_or_else(|| "backup settings section must be an object".to_string())?;

    for (key, v) in obj {
        match key.as_str() {
            "present_mode" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| "settings.present_mode must be a string".to_string())?;
                if PRESENT_MODES.contains(&s) {
                    settings.present_mode = s.to_string();
                } else {
                    warnings.push(format!("unknown present_mode {s:?} replaced with auto"));
                    settings.present_mode = "auto".into();
                }
            }
            "cache_cap_gb" => {
                let n = v
                    .as_f64()
                    .ok_or_else(|| "settings.cache_cap_gb must be a number".to_string())?;
                if !n.is_finite() {
                    return Err("settings.cache_cap_gb must be finite".into());
                }
                let clamped = n.clamp(0.5, 1000.0);
                if (clamped - n).abs() > f64::EPSILON {
                    warnings.push(format!("cache_cap_gb {n} clamped to {clamped}"));
                }
                settings.cache_cap_gb = clamped;
            }
            "download_dir" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| "settings.download_dir must be a string".to_string())?;
                if s.chars().any(|c| c.is_control()) || s.len() > 1024 {
                    return Err("settings.download_dir is invalid".into());
                }
                settings.download_dir = s.to_string();
            }
            "language" => {
                let s = v
                    .as_str()
                    .ok_or_else(|| "settings.language must be a string".to_string())?;
                let clean = sanitize_language(s);
                if clean != s {
                    warnings.push(format!("language {s:?} replaced with {clean:?}"));
                }
                settings.language = clean;
            }
            "check_updates" => {
                settings.check_updates = v
                    .as_bool()
                    .ok_or_else(|| "settings.check_updates must be true or false".to_string())?;
            }
            other if is_secret_field(other) => {
                // Already recorded by collect_secret_fields; drop.
            }
            other => warnings.push(format!("ignored unknown settings field: {other}")),
        }
    }
    Ok(settings)
}

fn import_addons(value: Option<&Value>, warnings: &mut Vec<String>) -> Vec<AddonRef> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        warnings.push("addons section is not a list; ignored".into());
        return Vec::new();
    };
    if items.len() > MAX_ADDONS {
        warnings.push(format!("addon list truncated to {MAX_ADDONS} entries"));
    }
    let mut out = Vec::new();
    for item in items.iter().take(MAX_ADDONS) {
        let Some(obj) = item.as_object() else {
            warnings.push("skipped a non-object addon entry".into());
            continue;
        };
        let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
        // Only manifest_url is honoured. A transportUrl (or any other
        // secret field) in the file was already recorded as dropped
        // and is never used as an install source.
        let Some(url) = obj.get("manifest_url").and_then(Value::as_str) else {
            warnings.push("skipped an addon entry without manifest_url".into());
            continue;
        };
        match sanitize_manifest_url(url) {
            Some((clean, removed)) => {
                let declared_omitted = obj
                    .get("config_omitted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                out.push(AddonRef {
                    name: sanitize_name(name),
                    manifest_url: clean,
                    config_omitted: declared_omitted || removed,
                });
            }
            None => warnings.push("skipped an addon with an invalid manifest URL".into()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_settings() -> Settings {
        Settings {
            present_mode: "pbo".into(),
            cache_cap_gb: 50.0,
            download_dir: r"D:\Downloads\Origin".into(),
            language: "el".into(),
            check_updates: false,
            ..Settings::default()
        }
    }

    #[test]
    fn round_trip_settings_and_addons() {
        let addons = vec![AddonRef::from_transport_url(
            "Cinemeta",
            "https://v3-cinemeta.strem.io/manifest.json",
        )
        .unwrap()];
        let text = export_backup_json(&sample_settings(), &addons, "2026-12-29T18:00:00.000Z");
        let imported = import_backup(text.as_bytes()).unwrap();
        assert_eq!(imported.settings.present_mode, "pbo");
        assert_eq!(imported.settings.cache_cap_gb, 50.0);
        assert_eq!(imported.settings.download_dir, r"D:\Downloads\Origin");
        assert_eq!(imported.settings.language, "el");
        assert!(!imported.settings.check_updates);
        assert_eq!(imported.addons.len(), 1);
        assert_eq!(
            imported.addons[0].manifest_url,
            "https://v3-cinemeta.strem.io/manifest.json"
        );
        assert!(!imported.addons[0].config_omitted);
        assert!(imported.dropped_secret_fields.is_empty());
    }

    #[test]
    fn export_never_contains_secrets() {
        // A configured addon transport URL: token in query, userinfo.
        let addon = AddonRef::from_transport_url(
            "Configured Addon",
            "https://user:hunter2@addon.example.com/cfg123/manifest.json?token=SECRET-TOKEN-VALUE&debrid=KEY",
        )
        .unwrap();
        assert!(addon.config_omitted);
        assert_eq!(
            addon.manifest_url,
            "https://addon.example.com/cfg123/manifest.json"
        );
        let text = export_backup_json(&sample_settings(), &[addon], "2026-12-29T00:00:00Z");
        for secret in ["SECRET-TOKEN-VALUE", "hunter2", "debrid=KEY"] {
            assert!(!text.contains(secret), "export leaked {secret}");
        }
    }

    #[test]
    fn hostile_import_secret_fields_dropped_and_reported() {
        let hostile = json!({
            "schema": BACKUP_SCHEMA,
            "version": 1,
            "authKey": "STOLEN-AUTHKEY",
            "settings": {
                "present_mode": "gdi",
                "language": "en",
                "password": "hunter2",
                "tmdb_key": "TMDBSECRET",
                "trakt_access_token": "TRAKTSECRET"
            },
            "addons": [{
                "name": "Evil",
                "manifest_url": "https://a.example.com/manifest.json?token=QUERYSECRET",
                "transportUrl": "https://a.example.com/SECRET/manifest.json"
            }],
            "services": {"trakt_client_secret": "CLIENTSECRET"}
        });
        let imported = import_backup(hostile.to_string().as_bytes()).unwrap();
        assert_eq!(imported.settings.present_mode, "gdi");
        for field in [
            "authKey",
            "password",
            "tmdb_key",
            "trakt_access_token",
            "transportUrl",
            "trakt_client_secret",
        ] {
            assert!(
                imported.dropped_secret_fields.iter().any(|f| f == field),
                "missing dropped field {field}: {:?}",
                imported.dropped_secret_fields
            );
        }
        // The addon survived only in sanitised form.
        assert_eq!(imported.addons.len(), 1);
        assert_eq!(
            imported.addons[0].manifest_url,
            "https://a.example.com/manifest.json"
        );
        assert!(imported.addons[0].config_omitted);
        // Re-exporting the import cannot resurrect any secret value.
        let text = export_backup_json(&imported.settings, &imported.addons, "2026-12-29T00:00:00Z");
        for secret in [
            "STOLEN-AUTHKEY",
            "hunter2",
            "TMDBSECRET",
            "TRAKTSECRET",
            "QUERYSECRET",
            "CLIENTSECRET",
        ] {
            assert!(!text.contains(secret), "re-export leaked {secret}");
        }
    }

    #[test]
    fn import_rejects_oversized_wrong_schema_and_future_version() {
        let huge = vec![b' '; MAX_BACKUP_BYTES + 1];
        assert!(import_backup(&huge).unwrap_err().contains("too large"));
        assert!(import_backup(b"not json").is_err());
        assert!(import_backup(b"[1,2,3]").is_err());
        assert!(import_backup(br#"{"schema":"other","version":1}"#).is_err());
        assert!(import_backup(
            json!({"schema": BACKUP_SCHEMA, "version": 99})
                .to_string()
                .as_bytes()
        )
        .unwrap_err()
        .contains("not supported"));
        assert!(import_backup(json!({"schema": BACKUP_SCHEMA}).to_string().as_bytes()).is_err());
    }

    #[test]
    fn import_rejects_wrong_types() {
        for settings in [
            json!({"present_mode": 42}),
            json!({"cache_cap_gb": "lots"}),
            json!({"check_updates": "yes"}),
            json!({"download_dir": ["C:\\"]}),
            json!({"language": true}),
        ] {
            let doc = json!({"schema": BACKUP_SCHEMA, "version": 1, "settings": settings});
            assert!(
                import_backup(doc.to_string().as_bytes()).is_err(),
                "wrong-typed settings must be rejected: {settings}"
            );
        }
        let doc = json!({"schema": BACKUP_SCHEMA, "version": 1, "settings": "nope"});
        assert!(import_backup(doc.to_string().as_bytes()).is_err());
    }

    #[test]
    fn import_clamps_and_warns_instead_of_trusting() {
        let doc = json!({
            "schema": BACKUP_SCHEMA, "version": 1,
            "future_field": {"x": 1},
            "settings": {
                "present_mode": "quantum",
                "cache_cap_gb": 1e12,
                "language": "ENGLISH!!",
                "unknown_knob": 7
            },
            "addons": [
                {"name": "Bad", "manifest_url": "javascript:alert(1)"},
                {"name": "Traversal", "manifest_url": "https://a.example.com/../manifest.json"},
                {"name": "PlainHttp", "manifest_url": "http://a.example.com/manifest.json"},
                "not-an-object",
                {"name": "Good", "manifest_url": "https://good.example.com/manifest.json"}
            ]
        });
        let imported = import_backup(doc.to_string().as_bytes()).unwrap();
        assert_eq!(imported.settings.present_mode, "auto");
        assert_eq!(imported.settings.cache_cap_gb, 1000.0);
        assert_eq!(imported.settings.language, "en");
        assert_eq!(imported.addons.len(), 1);
        assert_eq!(imported.addons[0].name, "Good");
        assert!(imported.warnings.len() >= 5, "{:?}", imported.warnings);
    }

    #[test]
    fn sanitize_manifest_url_cases() {
        assert_eq!(
            sanitize_manifest_url("https://a.example.com/manifest.json"),
            Some(("https://a.example.com/manifest.json".into(), false))
        );
        assert_eq!(
            sanitize_manifest_url("https://a.example.com"),
            Some(("https://a.example.com/manifest.json".into(), false))
        );
        assert_eq!(
            sanitize_manifest_url("http://localhost:7000/manifest.json?x=1"),
            Some(("http://localhost:7000/manifest.json".into(), true))
        );
        for bad in [
            "file:///etc/passwd",
            "https://a.example.com/../manifest.json",
            "https://a.example.com/notmanifest.json",
            "http://a.example.com/manifest.json",
            "https://exa mple.com/manifest.json",
            "",
        ] {
            assert_eq!(sanitize_manifest_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn export_sanitizes_settings_values() {
        let settings = Settings {
            present_mode: "bogus".into(),
            cache_cap_gb: f64::NAN,
            download_dir: "C:\\ok\u{0007}bell".into(),
            language: "EL".into(),
            check_updates: true,
            ..Settings::default()
        };
        let doc = export_backup(&settings, &[], "2026-12-29T00:00:00Z");
        assert_eq!(doc["settings"]["present_mode"], "auto");
        assert_eq!(doc["settings"]["cache_cap_gb"], 20.0);
        assert_eq!(doc["settings"]["language"], "en");
        assert!(!doc["settings"]["download_dir"]
            .as_str()
            .unwrap()
            .contains('\u{0007}'));
    }
}
