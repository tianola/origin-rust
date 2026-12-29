//! Installed addons: account collection + device-local installs.
//!
//! A descriptor is kept as raw JSON (`transportUrl`, `manifest`,
//! `flags`, plus unknown fields like `transportName`) so an
//! `addonCollectionSet` round-trip never strips fields other clients
//! rely on. transportUrls can embed config secrets: they are never
//! logged, never shown in full in the UI, and the persisted list is
//! DPAPI-protected on Windows (session.rs).
//!
//! Sync safety (stremio-core's `addons_locked` lesson): a Set is a
//! whole-collection replace, so it only ever happens from a fresh,
//! successful Get in the same operation. If the Get fails, nothing is
//! pushed — the account collection cannot be wiped by a bad network.

use serde_json::{json, Value};

use crate::account::{ApiError, ApiTransport};
use crate::addon::{base_url, Manifest};
use crate::session;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AddonSource {
    /// From the Stremio account collection (synced).
    Account,
    /// Installed on this device only (signed-out installs, env seed).
    Local,
}

#[derive(Clone)]
pub struct InstalledAddon {
    /// Raw descriptor JSON, preserved verbatim.
    pub descriptor: Value,
    pub manifest: Manifest,
    pub source: AddonSource,
}

impl std::fmt::Debug for InstalledAddon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // transportUrl may embed secrets — name only.
        write!(
            f,
            "InstalledAddon {{ name: {:?}, source: {:?} }}",
            self.manifest.name, self.source
        )
    }
}

impl InstalledAddon {
    pub fn transport_url(&self) -> &str {
        self.descriptor
            .get("transportUrl")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    }
    pub fn base(&self) -> String {
        base_url(self.transport_url())
    }
    pub fn is_protected(&self) -> bool {
        self.descriptor
            .get("flags")
            .and_then(|f| f.get("protected"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    pub fn is_official(&self) -> bool {
        self.descriptor
            .get("flags")
            .and_then(|f| f.get("official"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    }
    /// Host only, for display — never the full (possibly secret) URL.
    pub fn host_label(&self) -> String {
        let url = self.transport_url();
        let after = url.split("://").nth(1).unwrap_or(url);
        after.split(['/', '?']).next().unwrap_or("").to_string()
    }

    pub fn from_descriptor(descriptor: Value, source: AddonSource) -> Option<Self> {
        let manifest_value = descriptor.get("manifest")?.clone();
        let manifest: Manifest = serde_json::from_value(manifest_value).ok()?;
        if descriptor
            .get("transportUrl")
            .and_then(|v| v.as_str())
            .is_none()
        {
            return None;
        }
        Some(InstalledAddon {
            descriptor,
            manifest,
            source,
        })
    }

    /// Descriptor for a fresh local install from a fetched manifest.
    pub fn from_manifest(transport_url: &str, manifest_raw: Value) -> Result<Self, String> {
        let manifest: Manifest =
            serde_json::from_value(manifest_raw.clone()).map_err(|e| format!("manifest: {e}"))?;
        manifest.validate()?;
        let descriptor = json!({
            "transportUrl": transport_url,
            "manifest": manifest_raw,
            "flags": {"official": false, "protected": false}
        });
        Ok(InstalledAddon {
            descriptor,
            manifest,
            source: AddonSource::Local,
        })
    }
}

/// Validate a pasted install URL before any network call.
pub fn validate_install_url(url: &str) -> Result<String, String> {
    let u = url.trim();
    if u.is_empty() {
        return Err("Paste an addon manifest URL first.".into());
    }
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return Err("Addon URL must start with https:// (or http:// for local addons).".into());
    }
    if u.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Addon URL contains spaces — paste the whole URL as one line.".into());
    }
    // Normalise to the manifest URL form used as transportUrl identity.
    let base = base_url(u);
    let (path, query) = match base.split_once('?') {
        Some((p, q)) => (p.to_string(), format!("?{q}")),
        None => (base, String::new()),
    };
    if path.trim_end_matches('/').ends_with("://")
        || !path.contains('.') && !path.contains("localhost")
    {
        return Err("That does not look like an addon host URL.".into());
    }
    Ok(format!("{path}/manifest.json{query}"))
}

#[derive(Debug, Default)]
pub struct Addons {
    pub installed: Vec<InstalledAddon>,
}

impl Addons {
    pub fn contains_transport(&self, transport_url: &str) -> bool {
        self.installed
            .iter()
            .any(|a| a.transport_url() == transport_url)
    }

    /// Addons that serve `resource` for this title (capability filter).
    pub fn sources_for(&self, resource: &str, type_: &str, id: &str) -> Vec<&InstalledAddon> {
        self.installed
            .iter()
            .filter(|a| a.manifest.serves_for(resource, type_, id))
            .collect()
    }

    /// Replace account-sourced entries with the freshly fetched
    /// collection; local-only installs survive (labelled local).
    pub fn apply_account_collection(&mut self, descriptors: Vec<Value>) {
        let mut next: Vec<InstalledAddon> = descriptors
            .into_iter()
            .filter_map(|d| InstalledAddon::from_descriptor(d, AddonSource::Account))
            .collect();
        for local in self
            .installed
            .iter()
            .filter(|a| a.source == AddonSource::Local)
        {
            if !next
                .iter()
                .any(|a| a.transport_url() == local.transport_url())
            {
                next.push(local.clone());
            }
        }
        self.installed = next;
    }

    pub fn remove_local(&mut self, transport_url: &str) {
        self.installed
            .retain(|a| a.transport_url() != transport_url);
    }

    pub fn drop_account_entries(&mut self) {
        self.installed.retain(|a| a.source == AddonSource::Local);
    }

    // ---- persistence (DPAPI-protected: transportUrls are secrets) ----

    pub fn save(&self) {
        let doc = json!({
            "version": 1,
            "addons": self.installed.iter().map(|a| json!({
                "descriptor": a.descriptor,
                "source": if a.source == AddonSource::Account { "account" } else { "local" },
            })).collect::<Vec<_>>(),
        });
        if let Ok(bytes) = serde_json::to_vec(&doc) {
            let _ = session::save_protected("addons.bin", &bytes);
        }
    }

    pub fn load() -> Addons {
        let Some(bytes) = session::load_protected("addons.bin") else {
            return Addons::default();
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            return Addons::default();
        };
        let installed = doc
            .get("addons")
            .and_then(|v| v.as_array())
            .map(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let source =
                            if row.get("source").and_then(|v| v.as_str()) == Some("account") {
                                AddonSource::Account
                            } else {
                                AddonSource::Local
                            };
                        InstalledAddon::from_descriptor(row.get("descriptor")?.clone(), source)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Addons { installed }
    }
}

// ---- account collection sync (worker-thread side) ----

pub fn addon_collection_get<T: ApiTransport>(
    t: &T,
    auth_key: &str,
) -> Result<Vec<Value>, ApiError> {
    let result = t.post(
        "addonCollectionGet",
        &json!({"type": "AddonCollectionGet", "authKey": auth_key, "update": true}),
    )?;
    Ok(result
        .get("addons")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

fn addon_collection_set<T: ApiTransport>(
    t: &T,
    auth_key: &str,
    descriptors: &[Value],
) -> Result<(), ApiError> {
    t.post(
        "addonCollectionSet",
        &json!({"type": "AddonCollectionSet", "authKey": auth_key, "addons": descriptors}),
    )?;
    Ok(())
}

/// Install into the account collection safely: fresh Get -> append if
/// absent -> Set -> Get read-back. **Never Sets after a failed Get.**
/// Returns the resulting collection.
pub fn account_install<T: ApiTransport>(
    t: &T,
    auth_key: &str,
    descriptor: Value,
) -> Result<Vec<Value>, ApiError> {
    let mut collection = addon_collection_get(t, auth_key)?;
    let url = descriptor
        .get("transportUrl")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if collection
        .iter()
        .any(|d| d.get("transportUrl").and_then(|v| v.as_str()) == Some(url.as_str()))
    {
        return Ok(collection);
    }
    collection.push(descriptor);
    addon_collection_set(t, auth_key, &collection)?;
    addon_collection_get(t, auth_key)
}

/// Remove from the account collection with the same safety rules.
pub fn account_remove<T: ApiTransport>(
    t: &T,
    auth_key: &str,
    transport_url: &str,
) -> Result<Vec<Value>, ApiError> {
    let collection = addon_collection_get(t, auth_key)?;
    let next: Vec<Value> = collection
        .into_iter()
        .filter(|d| d.get("transportUrl").and_then(|v| v.as_str()) != Some(transport_url))
        .collect();
    addon_collection_set(t, auth_key, &next)?;
    addon_collection_get(t, auth_key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::mock::MockTransport;

    fn descriptor(url: &str, extra: Value) -> Value {
        let mut d = json!({
            "transportUrl": url,
            "transportName": "https",
            "manifest": {"id": "com.example.x", "name": "Example", "version": "1.0.0",
                         "resources": ["stream"], "types": ["movie"], "catalogs": []},
            "flags": {"official": false, "protected": false}
        });
        if let (Some(obj), Some(extra)) = (d.as_object_mut(), extra.as_object()) {
            for (k, v) in extra {
                obj.insert(k.clone(), v.clone());
            }
        }
        d
    }

    #[test]
    fn install_url_validation() {
        assert_eq!(
            validate_install_url("https://a.example/cfg").unwrap(),
            "https://a.example/cfg/manifest.json"
        );
        assert_eq!(
            validate_install_url("https://a.example/manifest.json?token=x").unwrap(),
            "https://a.example/manifest.json?token=x"
        );
        assert!(validate_install_url("").is_err());
        assert!(validate_install_url("ftp://a.example").is_err());
        assert!(validate_install_url("https://a.example/has space").is_err());
        assert!(validate_install_url("notaurl").is_err());
    }

    #[test]
    fn manifest_validation_rejects_unidentifiable() {
        assert!(InstalledAddon::from_manifest(
            "https://a.example/manifest.json",
            json!({"id": "", "name": "x", "resources": ["stream"]})
        )
        .is_err());
        let ok = InstalledAddon::from_manifest(
            "https://a.example/cfg/manifest.json?token=sekret",
            json!({"id": "com.example.x", "name": "Example", "version": "2.0.0",
                   "resources": ["stream", "subtitles"], "types": ["movie", "series"]}),
        )
        .unwrap();
        assert_eq!(ok.host_label(), "a.example");
        assert!(
            !format!("{ok:?}").contains("sekret"),
            "debug must not leak transportUrl"
        );
    }

    #[test]
    fn never_sets_after_failed_get() {
        let mock = MockTransport::new(vec![(
            "addonCollectionGet",
            Err(ApiError::Transport("offline".into())),
        )]);
        let res = account_install(
            &mock,
            "key",
            descriptor("https://a.example/manifest.json", json!({})),
        );
        assert!(res.is_err());
        assert_eq!(
            mock.calls.borrow().as_slice(),
            ["addonCollectionGet"],
            "a failed Get must never be followed by a whole-collection Set"
        );
    }

    #[test]
    fn install_preserves_unknown_descriptor_fields() {
        let existing = descriptor(
            "https://v3-cinemeta.strem.io/manifest.json",
            json!({"futureField": {"keep": [1, 2]}}),
        );
        let mock = MockTransport::new(vec![
            (
                "addonCollectionGet",
                Ok(json!({"addons": [existing.clone()], "lastModified": "2026-12-29T00:00:00Z"})),
            ),
            ("addonCollectionSet", Ok(json!({"success": true}))),
            (
                "addonCollectionGet",
                Ok(json!({"addons": [existing.clone(),
                descriptor("https://a.example/manifest.json", json!({}))]})),
            ),
        ]);
        let collection = account_install(
            &mock,
            "key",
            descriptor("https://a.example/manifest.json", json!({})),
        )
        .unwrap();
        assert_eq!(collection.len(), 2);
        assert_eq!(collection[0]["futureField"]["keep"], json!([1, 2]));
        assert_eq!(collection[0]["transportName"], "https");
        assert_eq!(
            mock.calls.borrow().as_slice(),
            [
                "addonCollectionGet",
                "addonCollectionSet",
                "addonCollectionGet"
            ]
        );
    }

    #[test]
    fn apply_collection_keeps_local_only() {
        let mut addons = Addons::default();
        addons.installed.push(
            InstalledAddon::from_descriptor(
                descriptor("https://local.example/manifest.json", json!({})),
                AddonSource::Local,
            )
            .unwrap(),
        );
        addons.apply_account_collection(vec![descriptor(
            "https://v3-cinemeta.strem.io/manifest.json",
            json!({}),
        )]);
        assert_eq!(addons.installed.len(), 2);
        assert_eq!(addons.installed[1].source, AddonSource::Local);
    }
}
