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
use crate::addon::{base_url, CatalogDef, Manifest};
use crate::session;

/// One installed addon as a search provider: base URL (config query
/// preserved), display name, and only its searchable catalogs.
/// Handed to `net::fetch_search_addons`; Cinemeta is added by the
/// caller via `net::cinemeta_search_source()` when wanted.
#[derive(Clone)]
pub struct SearchSource {
    pub base: String,
    pub name: String,
    pub catalogs: Vec<CatalogDef>,
}

impl std::fmt::Debug for SearchSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // base may embed config secrets — name + catalog count only.
        write!(
            f,
            "SearchSource {{ name: {:?}, catalogs: {} }}",
            self.name,
            self.catalogs.len()
        )
    }
}

/// One installed addon as a meta provider, already filtered by
/// `Manifest::serves_for("meta", type, id)`. Ordered as installed;
/// `net::fetch_meta_from` tries them in order, Cinemeta last.
#[derive(Clone)]
pub struct MetaSource {
    pub base: String,
    pub name: String,
}

impl std::fmt::Debug for MetaSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MetaSource {{ name: {:?} }}", self.name)
    }
}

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
    /// Host only, for display — never the full (possibly secret)
    /// URL, and never any userinfo embedded in it.
    pub fn host_label(&self) -> String {
        host_of(self.transport_url())
    }

    /// Parse one account/local descriptor. A broken entry (manifest
    /// missing, no id/name, no usable transportUrl) returns None and
    /// is skipped by collection loading — one bad addon in the
    /// account must never take the rest down with it. The raw
    /// descriptor (flags official/protected, unknown fields) is kept
    /// verbatim for round-trips. Prefer
    /// `from_descriptor_reason` where the UI can show why an addon
    /// was dropped; silent drops are how a configured stream addon
    /// vanished from the picker with no explanation.
    pub fn from_descriptor(descriptor: Value, source: AddonSource) -> Option<Self> {
        Self::from_descriptor_reason(descriptor, source).ok()
    }

    /// `from_descriptor` with the drop reason: addon name (or host
    /// when the manifest has no usable name) + cause. The reason
    /// NEVER contains the transportUrl or its config segment/query —
    /// those can embed secrets — so it is safe to show in the UI
    /// and to log.
    pub fn from_descriptor_reason(descriptor: Value, source: AddonSource) -> Result<Self, String> {
        let label = descriptor_label(&descriptor);
        // Manifest may be an object, a JSON string, or (local
        // installs) the descriptor itself carrying id/name/resources.
        let manifest_value = match descriptor.get("manifest") {
            Some(Value::String(text)) => serde_json::from_str::<Value>(text)
                .map_err(|_| format!("{label}: its manifest is not readable JSON"))?,
            Some(v) => v.clone(),
            None if descriptor.get("id").is_some() && descriptor.get("name").is_some() => {
                descriptor.clone()
            }
            None => return Err(format!("{label}: no manifest in its account entry")),
        };
        // Lenient field-by-field parse: an odd catalog/hint/version
        // field must not drop a configured stream addon.
        let manifest = Manifest::from_value_lenient(&manifest_value)
            .ok_or_else(|| format!("{label}: its manifest is not a JSON object"))?;
        if manifest.id.trim().is_empty() {
            return Err(format!("{label}: its manifest has no id"));
        }
        if manifest.name.trim().is_empty() {
            return Err(format!("{label}: its manifest has no name"));
        }
        let transport = descriptor
            .get("transportUrl")
            .and_then(|v| v.as_str())
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .ok_or_else(|| format!("{}: no transport URL in its account entry", manifest.name))?;
        let scheme_ok = transport
            .split("://")
            .next()
            .map(|scheme| {
                scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
            })
            .unwrap_or(false)
            && transport.contains("://");
        if !scheme_ok {
            return Err(format!(
                "{}: its transport URL is not http(s)",
                manifest.name
            ));
        }
        Ok(InstalledAddon {
            descriptor,
            manifest,
            source,
        })
    }

    /// This addon as a search provider, if it has searchable catalogs.
    pub fn search_source(&self) -> Option<SearchSource> {
        let catalogs = self.manifest.search_catalogs();
        if catalogs.is_empty() {
            return None;
        }
        Some(SearchSource {
            base: self.base(),
            name: self.manifest.name.clone(),
            catalogs,
        })
    }

    /// Descriptor for a fresh local install from a fetched manifest.
    pub fn from_manifest(transport_url: &str, manifest_raw: Value) -> Result<Self, String> {
        let manifest = Manifest::from_value_lenient(&manifest_raw)
            .ok_or_else(|| "manifest: not a JSON object".to_string())?;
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

/// Host part of a URL for display: scheme, userinfo, path, query
/// and fragment all stripped (config secrets live in those parts).
fn host_of(url: &str) -> String {
    let after = url.split("://").nth(1).unwrap_or(url);
    let authority = after.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    authority.to_string()
}

/// Display label for a descriptor that may not parse: manifest name
/// when readable, else host, else a generic label. Never the
/// transportUrl itself.
fn descriptor_label(descriptor: &Value) -> String {
    if let Some(name) = descriptor
        .get("manifest")
        .and_then(|m| m.get("name"))
        .and_then(|n| match n {
            Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
    {
        return name;
    }
    if let Some(name) = descriptor.get("name").and_then(|n| n.as_str()) {
        if !name.trim().is_empty() {
            return name.trim().to_string();
        }
    }
    let host = descriptor
        .get("transportUrl")
        .and_then(|v| v.as_str())
        .map(host_of)
        .unwrap_or_default();
    if host.is_empty() {
        "an addon".to_string()
    } else {
        host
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

    /// Why installed addons that DECLARE `resource` will not be
    /// queried for this title (type/id-prefix mismatch), one
    /// "Name: reason" line each. The picker shows these next to
    /// stream errors so a configured addon filtered out for this
    /// title is explained, never silently absent. Addons that do
    /// not declare the resource at all are not listed (every
    /// catalog addon would otherwise noise up the stream picker);
    /// descriptor-level drops are reported by
    /// `apply_account_collection` instead.
    pub fn filter_notes(&self, resource: &str, type_: &str, id: &str) -> Vec<String> {
        self.installed
            .iter()
            .filter(|a| a.manifest.serves(resource))
            .filter_map(|a| {
                a.manifest
                    .exclusion_reason(resource, type_, id)
                    .map(|reason| format!("{}: {reason}", a.manifest.name))
            })
            .collect()
    }

    /// Every installed addon that can answer search, in installed
    /// (account) order. Includes Cinemeta when it is in the account
    /// collection; callers add `net::cinemeta_search_source()` for
    /// the signed-out case — duplicates are de-duped downstream.
    pub fn search_sources(&self) -> Vec<SearchSource> {
        self.installed
            .iter()
            .filter_map(|a| a.search_source())
            .collect()
    }

    /// Installed addons serving meta for this title, in installed
    /// order, de-duped by base URL. Cinemeta fallback is appended
    /// by `net::fetch_meta_from`, not here.
    pub fn meta_sources(&self, type_: &str, id: &str) -> Vec<MetaSource> {
        let mut out: Vec<MetaSource> = Vec::new();
        for addon in self.sources_for("meta", type_, id) {
            let base = addon.base();
            if out.iter().any(|s| s.base == base) {
                continue;
            }
            out.push(MetaSource {
                base,
                name: addon.manifest.name.clone(),
            });
        }
        out
    }

    /// Replace account-sourced entries with the freshly fetched
    /// collection; local-only installs survive (labelled local).
    ///
    /// Returns one human reason per dropped descriptor (addon name
    /// or host + cause, never a transportUrl/config) so the UI can
    /// say why an account addon is missing instead of silently
    /// omitting it. Callers that cannot show reasons yet may ignore
    /// the return value.
    pub fn apply_account_collection(&mut self, descriptors: Vec<Value>) -> Vec<String> {
        let mut dropped: Vec<String> = Vec::new();
        let mut next: Vec<InstalledAddon> = Vec::new();
        for descriptor in descriptors {
            match InstalledAddon::from_descriptor_reason(descriptor, AddonSource::Account) {
                Ok(addon) => next.push(addon),
                Err(reason) => dropped.push(reason),
            }
        }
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
        dropped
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
                        match InstalledAddon::from_descriptor_reason(
                            row.get("descriptor")?.clone(),
                            source,
                        ) {
                            Ok(addon) => Some(addon),
                            Err(reason) => {
                                // Name/host + cause only, never a URL.
                                eprintln!("[origin] saved addon dropped: {reason}");
                                None
                            }
                        }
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

    fn rich_descriptor(url: &str) -> Value {
        json!({
            "transportUrl": url,
            "transportName": "https",
            "manifest": {
                "id": "com.example.rich", "name": "Rich Addon", "version": "2.0.0",
                "resources": ["catalog",
                              {"name": "meta", "types": ["movie", "anime"],
                               "idPrefixes": ["tt", "rich:"]},
                              "stream"],
                "types": ["movie", "anime"], "idPrefixes": ["tt", "rich:"],
                "behaviorHints": {"configurable": true},
                "catalogs": [
                    {"type": "movie", "id": "top", "name": "Top",
                     "extraSupported": ["search", "skip"]},
                    {"type": "anime", "id": "search", "name": "Anime Search",
                     "extra": [{"name": "search", "isRequired": true}]},
                    {"type": "movie", "id": "genre-only", "name": "Genre",
                     "extra": [{"name": "genre", "isRequired": true},
                               {"name": "search"}]}
                ]
            },
            "flags": {"official": true, "protected": true}
        })
    }

    #[test]
    fn configured_addon_sources_keep_config() {
        // Config in both path and query (the shape configured
        // account addons actually arrive in).
        let addon = InstalledAddon::from_descriptor(
            rich_descriptor("https://a.example/eyJjb25maWciOjF9/manifest.json?token=sekret"),
            AddonSource::Account,
        )
        .unwrap();
        assert_eq!(
            addon.base(),
            "https://a.example/eyJjb25maWciOjF9?token=sekret"
        );
        assert!(addon.is_official() && addon.is_protected());
        assert!(addon.manifest.behavior_hints.configurable);
        assert!(!format!("{addon:?}").contains("sekret"));

        let mut addons = Addons::default();
        addons.installed.push(addon);
        let search = addons.search_sources();
        assert_eq!(search.len(), 1);
        assert_eq!(
            search[0]
                .catalogs
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
            ["top", "search"],
            "required-genre catalog is not bare-searchable"
        );
        assert!(!format!("{search:?}").contains("sekret"));

        let meta = addons.meta_sources("anime", "rich:42");
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].name, "Rich Addon");
        assert!(addons.meta_sources("series", "tt0903747").is_empty());
        assert!(addons.meta_sources("movie", "kitsu:1").is_empty());
    }

    #[test]
    fn broken_descriptors_skipped_good_ones_kept() {
        let mut addons = Addons::default();
        let dropped = addons.apply_account_collection(vec![
            // Config secret in the path: the drop reason must name
            // the addon/host only, never the config segment.
            json!({"transportUrl": "https://bad.example/SECRET-CONFIG/manifest.json",
                   "manifest": {"id": {"odd": true}, "name": "Broken types"}}),
            json!({"transportUrl": "https://bad2.example/manifest.json",
                   "manifest": {"resources": ["stream"]}}),
            json!({"manifest": {"id": "x", "name": "No transport"}}),
            json!({"transportUrl": "ftp://bad3.example/manifest.json",
                   "manifest": {"id": "x", "name": "Bad scheme"}}),
            rich_descriptor("https://a.example/manifest.json"),
            descriptor("https://v3-cinemeta.strem.io/manifest.json", json!({})),
        ]);
        assert_eq!(addons.installed.len(), 2);
        // Every drop is explained, none leaks a transportUrl/config.
        assert_eq!(dropped.len(), 4, "{dropped:?}");
        assert!(dropped.iter().all(|r| !r.contains("SECRET-CONFIG")));
        assert!(dropped.iter().all(|r| !r.contains("manifest.json")));
        assert!(dropped[0].contains("Broken types"), "{dropped:?}");
        assert!(dropped.iter().any(|r| r.contains("No transport")));
        assert!(dropped.iter().any(|r| r.contains("Bad scheme")));
        assert_eq!(addons.installed[0].manifest.name, "Rich Addon");
        // official/protected + unknown fields survive the round-trip.
        assert!(addons.installed[0].is_official());
        assert!(addons.installed[0].is_protected());
        assert_eq!(addons.installed[0].descriptor["transportName"], "https");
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
    /// The live bug shape: AIOMetadata (catalog/meta) loaded from
    /// the account, AIOStreams (configured stream aggregator) did
    /// not reach the picker. Both descriptors must install, and
    /// AIOStreams must be a stream source for tt/tmdb/kitsu titles
    /// with its config segment preserved in the base URL.
    #[test]
    fn aiostreams_and_aiometadata_descriptors_install_and_serve() {
        let aiometadata = json!({
            "transportUrl": "https://aiometadata.example/fake-config/manifest.json",
            "transportName": "https",
            "manifest": {
                "id": "com.aiometadata.example", "name": "AIOMetadata",
                "version": "1.0.0",
                "resources": ["catalog",
                              {"name": "meta", "types": ["movie", "series", "anime"],
                               "idPrefixes": ["tt", "tmdb:", "kitsu:"]}],
                "types": ["movie", "series", "anime"],
                "idPrefixes": ["tt", "tmdb:", "kitsu:"],
                "behaviorHints": {"configurable": true, "configurationRequired": false},
                "catalogs": [{"type": "movie", "id": "top", "name": "Top",
                              "extraSupported": ["search", "skip"]}]
            },
            "flags": {"official": false, "protected": false}
        });
        let aiostreams = json!({
            "transportUrl": "https://aiostreams.example/eyJmYWtlIjoiY29uZmlnIn0%3D/manifest.json",
            "transportName": "https",
            "manifest": {
                "id": "com.aiostreams.example", "name": "AIOStreams",
                "version": 2,
                "resources": [{"name": "stream",
                               "types": ["movie", "series", "anime"],
                               "idPrefixes": ["tt", "tmdb:", "kitsu:", "mal:"]},
                              null, {"junk": true}],
                "types": ["movie", "series", "anime"],
                "idPrefixes": ["tt", "tmdb:", "kitsu:", "mal:"],
                "behaviorHints": {"configurable": true, "configurationRequired": false},
                "catalogs": [{"type": "movie", "id": 7, "extra": "search"}],
                "unknownField": {"keep": true}
            },
            "flags": {"official": false, "protected": false}
        });
        let mut addons = Addons::default();
        let dropped = addons.apply_account_collection(vec![aiometadata, aiostreams]);
        assert!(dropped.is_empty(), "nothing dropped: {dropped:?}");
        assert_eq!(addons.installed.len(), 2);

        let streams = addons.sources_for("stream", "movie", "tt1160419");
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].manifest.name, "AIOStreams");
        assert_eq!(
            streams[0].base(),
            "https://aiostreams.example/eyJmYWtlIjoiY29uZmlnIn0%3D"
        );
        assert_eq!(
            crate::addon::stream_url(&streams[0].base(), "movie", "tt1160419"),
            "https://aiostreams.example/eyJmYWtlIjoiY29uZmlnIn0%3D/stream/movie/tt1160419.json"
        );
        assert_eq!(addons.sources_for("stream", "anime", "kitsu:123").len(), 1);
        assert_eq!(addons.sources_for("meta", "movie", "tt1160419").len(), 1);

        // A title AIOStreams is not configured for is explained,
        // and AIOMetadata (no stream resource) stays out of the notes.
        let notes = addons.filter_notes("stream", "movie", "imdb:tt1160419");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].starts_with("AIOStreams:"), "{notes:?}");
        assert!(!notes[0].contains("eyJmYWtl"), "no config in notes");
        assert!(addons
            .filter_notes("stream", "movie", "tt1160419")
            .is_empty());
    }

    #[test]
    fn host_label_never_leaks_userinfo_or_config() {
        let addon = InstalledAddon::from_descriptor(
            descriptor(
                "https://user:pass@a.example/SECRET-CONFIG/manifest.json?token=sekret",
                json!({}),
            ),
            AddonSource::Account,
        )
        .unwrap();
        assert_eq!(addon.host_label(), "a.example");
    }
}
