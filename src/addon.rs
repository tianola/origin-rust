//! Stremio addon protocol: manifest / catalog / meta / stream documents.
//!
//! An addon is an HTTP service. Given its base URL (the manifest URL without
//! the trailing `/manifest.json`), the resources live at:
//!   {base}/manifest.json
//!   {base}/catalog/{type}/{id}.json            (+ /{extra}.json)
//!   {base}/meta/{type}/{id}.json
//!   {base}/stream/{type}/{id}.json
//!   {base}/subtitles/{type}/{id}.json
//!
//! This module only models and parses those documents; fetching lives in
//! `net.rs`. It is deliberately tolerant: real addons (Cinemeta included)
//! return numbers as strings, `genre` vs `genres`, missing fields, and so on.

use serde::{Deserialize, Serialize};

/// Split a URL into (path part, query part incl. leading `?`).
/// Configured addons embed config/secrets in the path *or* query:
/// `https://a.example/cfg/manifest.json?token=x` must keep `?token=x`
/// on every resource URL, after the resource path.
fn split_query(url: &str) -> (&str, &str) {
    match url.find('?') {
        Some(i) => (&url[..i], &url[i..]),
        None => (url, ""),
    }
}

/// Normalise an addon URL the user pasted (with or without `/manifest.json`)
/// into the base URL used to build resource URLs. A query string is
/// preserved (query-configured addons break without it). The config
/// segment itself is never decoded or re-encoded: configured addons
/// (AIOStreams-style `https://host/{config}/manifest.json`) embed
/// dots, base64 and `%2F`-style escapes there, and any rewriting
/// breaks the config. A `#fragment` is dropped (never sent to a
/// server, and it would otherwise swallow the resource path), and
/// the scheme is lower-cased (`HTTPS://…` from an account collection
/// is the same addon).
pub fn base_url(url: &str) -> String {
    let url = url.trim();
    let url = url.split('#').next().unwrap_or(url);
    let (path, query) = split_query(url);
    let path = path.trim_end_matches('/');
    // Only the final `/manifest.json` segment is stripped — a config
    // segment that merely contains dots is left untouched.
    let path = match path.rfind('/') {
        Some(i) if path[i + 1..].eq_ignore_ascii_case("manifest.json") => &path[..i],
        _ => path,
    };
    let path = path.trim_end_matches('/');
    let path = match path.split_once("://") {
        Some((scheme, rest)) => format!("{}://{rest}", scheme.to_ascii_lowercase()),
        None => path.to_string(),
    };
    format!("{path}{query}")
}

/// Percent-encode one URL path segment (type / id / catalog id).
/// `:` stays raw — Stremio ids are `tt…:1:2`, `kitsu:123`,
/// `tmdb:movie:1` and addons route on the raw colon. Characters
/// that would break the URL structure (space, `?`, `#`, `/`, …)
/// are encoded so an odd id cannot truncate or split the path.
fn segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Join a resource path onto an addon base, keeping any query string
/// after the resource path: `…/x?a=b` + `/stream/…` -> `…/x/stream/…?a=b`.
fn join(base: &str, resource_path: &str) -> String {
    let base = base_url(base);
    let (path, query) = split_query(&base);
    format!("{path}{resource_path}{query}")
}

pub fn manifest_url(base: &str) -> String {
    join(base, "/manifest.json")
}

pub fn subtitles_url(base: &str, type_: &str, id: &str) -> String {
    join(
        base,
        &format!("/subtitles/{}/{}.json", segment(type_), segment(id)),
    )
}

pub fn catalog_url(base: &str, type_: &str, id: &str, extra: Option<&str>) -> String {
    // `extra` arrives already encoded by the caller (`search=…%20…`,
    // `genre=Action&skip=100`) and is passed through verbatim.
    match extra {
        Some(extra) if !extra.is_empty() => join(
            base,
            &format!("/catalog/{}/{}/{extra}.json", segment(type_), segment(id)),
        ),
        _ => join(
            base,
            &format!("/catalog/{}/{}.json", segment(type_), segment(id)),
        ),
    }
}

pub fn meta_url(base: &str, type_: &str, id: &str) -> String {
    join(
        base,
        &format!("/meta/{}/{}.json", segment(type_), segment(id)),
    )
}

pub fn stream_url(base: &str, type_: &str, id: &str) -> String {
    join(
        base,
        &format!("/stream/{}/{}.json", segment(type_), segment(id)),
    )
}

// ---- lenient scalar parsing -------------------------------------------
// Real manifests/streams send numbers as strings, strings as numbers,
// booleans as "true", nulls where objects belong, and unknown extra
// fields everywhere. None of that may kill a whole addon: every field
// below parses leniently, and list fields skip bad entries instead of
// failing the document. (AIOStreams vanished from the picker while
// AIOMetadata loaded — one strict field anywhere in its manifest or
// stream answer was enough to drop the whole addon silently.)

/// String field that also accepts numbers/booleans; anything else
/// (null, object, array) becomes empty.
fn de_lenient_string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_string(&serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// Optional string field, same leniency; empty string means None.
fn de_lenient_opt_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_string(&serde_json::Value::deserialize(d)?).filter(|s| !s.is_empty()))
}

/// Boolean field that also accepts "true"/"1"/1.
fn de_lenient_bool<'de, D>(d: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_bool(&serde_json::Value::deserialize(d)?))
}

/// Optional integer that also accepts "3" and 3.0.
fn de_lenient_i64<'de, D>(d: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_i64(&serde_json::Value::deserialize(d)?))
}

/// Optional unsigned integer that also accepts "12345" and 12345.0.
fn de_lenient_u64<'de, D>(d: D) -> Result<Option<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_u64(&serde_json::Value::deserialize(d)?))
}

fn value_to_string(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(match n.as_i64() {
            Some(i) => i.to_string(),
            None => match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f.abs() < 9.0e15 => format!("{}", f as i64),
                _ => n.to_string(),
            },
        }),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn value_to_bool(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::String(s) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
        }
        serde_json::Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        _ => false,
    }
}

fn value_to_i64(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .ok()
            .or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

fn value_to_u64(v: &serde_json::Value) -> Option<u64> {
    match v {
        serde_json::Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        serde_json::Value::String(s) => s.trim().parse::<u64>().ok().or_else(|| {
            s.trim()
                .parse::<f64>()
                .ok()
                .filter(|f| *f >= 0.0)
                .map(|f| f as u64)
        }),
        _ => None,
    }
}

/// String list from any of: null, "movie", 42, ["movie", 42, null].
/// Bad entries are skipped, never fatal.
fn value_to_string_vec(v: &serde_json::Value) -> Vec<String> {
    match v {
        serde_json::Value::Array(items) => items.iter().filter_map(value_to_string).collect(),
        serde_json::Value::Null => Vec::new(),
        other => value_to_string(other).into_iter().collect(),
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Manifest {
    // id/name default + lenient so a broken manifest parses far
    // enough for validate() to reject it with a human reason instead
    // of a serde error; descriptor loading skips manifests without
    // id+name (and now reports why).
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub name: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub version: String,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "de_resources")]
    pub resources: Vec<ResourceDef>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub types: Vec<String>,
    #[serde(default, deserialize_with = "de_catalogs")]
    pub catalogs: Vec<CatalogDef>,
    #[serde(default, rename = "idPrefixes", deserialize_with = "de_string_or_vec")]
    pub id_prefixes: Vec<String>,
    #[serde(
        default,
        rename = "behaviorHints",
        alias = "behavior_hints",
        deserialize_with = "de_manifest_hints"
    )]
    pub behavior_hints: ManifestHints,
}

/// `resources` in the wild: null, "stream", {"name": "stream", …},
/// ["stream", {"name": "meta", …}, null, 42]. Bad entries are
/// skipped; the good ones (the stream resource!) survive.
fn de_resources<'de, D>(d: D) -> Result<Vec<ResourceDef>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(resources_from_value(&serde_json::Value::deserialize(d)?))
}

fn resources_from_value(v: &serde_json::Value) -> Vec<ResourceDef> {
    match v {
        serde_json::Value::Array(items) => items.iter().filter_map(resource_from_value).collect(),
        serde_json::Value::Object(map) if !map.contains_key("name") => {
            // Map spelling: {"stream": {"types": […]}, "meta": null}.
            map.iter()
                .filter_map(|(name, spec)| {
                    let mut spec = spec.clone();
                    if let Some(obj) = spec.as_object_mut() {
                        obj.entry("name".to_string())
                            .or_insert_with(|| serde_json::Value::String(name.clone()));
                        resource_from_value(&spec)
                    } else {
                        Some(ResourceDef::Simple(name.clone()))
                    }
                })
                .collect()
        }
        other => resource_from_value(other).into_iter().collect(),
    }
}

fn resource_from_value(v: &serde_json::Value) -> Option<ResourceDef> {
    match v {
        serde_json::Value::String(s) if !s.trim().is_empty() => {
            Some(ResourceDef::Simple(s.trim().to_string()))
        }
        serde_json::Value::Object(map) => {
            let name = map
                .get("name")
                .and_then(value_to_string)
                .unwrap_or_default();
            if name.trim().is_empty() {
                return None;
            }
            Some(ResourceDef::Detailed {
                name: name.trim().to_string(),
                types: map
                    .get("types")
                    .map(value_to_string_vec)
                    .unwrap_or_default(),
                id_prefixes: map
                    .get("idPrefixes")
                    .or_else(|| map.get("id_prefixes"))
                    .map(value_to_string_vec)
                    .unwrap_or_default(),
            })
        }
        _ => None,
    }
}

/// One odd catalog must not kill a stream addon: catalogs parse
/// entry-by-entry, non-object entries are skipped.
fn de_catalogs<'de, D>(d: D) -> Result<Vec<CatalogDef>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(catalogs_from_value(&serde_json::Value::deserialize(d)?))
}

fn catalogs_from_value(v: &serde_json::Value) -> Vec<CatalogDef> {
    match v {
        serde_json::Value::Array(items) => items.iter().filter_map(catalog_from_value).collect(),
        other => catalog_from_value(other).into_iter().collect(),
    }
}

fn catalog_from_value(v: &serde_json::Value) -> Option<CatalogDef> {
    let map = v.as_object()?;
    let get_string = |key: &str| map.get(key).and_then(value_to_string).unwrap_or_default();
    Some(CatalogDef {
        id: get_string("id"),
        type_: get_string("type"),
        name: get_string("name"),
        extra: map.get("extra").map(extras_from_value).unwrap_or_default(),
        extra_supported: map
            .get("extraSupported")
            .or_else(|| map.get("extra_supported"))
            .map(extras_from_value)
            .unwrap_or_default(),
    })
}

fn extras_from_value(v: &serde_json::Value) -> Vec<CatalogExtra> {
    match v {
        serde_json::Value::Array(items) => items.iter().filter_map(extra_from_value).collect(),
        other => extra_from_value(other).into_iter().collect(),
    }
}

fn extra_from_value(v: &serde_json::Value) -> Option<CatalogExtra> {
    match v {
        serde_json::Value::String(s) if !s.trim().is_empty() => Some(CatalogExtra {
            name: s.trim().to_string(),
            options: Vec::new(),
            is_required: false,
        }),
        serde_json::Value::Object(map) => {
            let name = map
                .get("name")
                .and_then(value_to_string)
                .unwrap_or_default();
            if name.trim().is_empty() {
                return None;
            }
            Some(CatalogExtra {
                name: name.trim().to_string(),
                options: map
                    .get("options")
                    .map(value_to_string_vec)
                    .unwrap_or_default(),
                is_required: map
                    .get("isRequired")
                    .or_else(|| map.get("is_required"))
                    .map(value_to_bool)
                    .unwrap_or(false),
            })
        }
        _ => None,
    }
}

fn de_manifest_hints<'de, D>(d: D) -> Result<ManifestHints, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(hints_from_value(&serde_json::Value::deserialize(d)?))
}

fn hints_from_value(v: &serde_json::Value) -> ManifestHints {
    let Some(map) = v.as_object() else {
        return ManifestHints::default();
    };
    let flag = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| map.get(*k))
            .map(value_to_bool)
            .unwrap_or(false)
    };
    ManifestHints {
        configurable: flag(&["configurable"]),
        configuration_required: flag(&["configurationRequired", "configuration_required"]),
        p2p: flag(&["p2p"]),
        adult: flag(&["adult"]),
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ManifestHints {
    #[serde(default, deserialize_with = "de_lenient_bool")]
    pub configurable: bool,
    #[serde(
        default,
        rename = "configurationRequired",
        alias = "configuration_required",
        deserialize_with = "de_lenient_bool"
    )]
    pub configuration_required: bool,
    #[serde(default, deserialize_with = "de_lenient_bool")]
    pub p2p: bool,
    #[serde(default, deserialize_with = "de_lenient_bool")]
    pub adult: bool,
}

/// Type equality for resource matching: case-insensitive, with
/// `series`/`tv`/`show` treated as one type (addons and meta
/// providers disagree on the spelling). `anime` stays distinct —
/// an anime-only stream resource must not be queried for movies,
/// and the exclusion reason says so when it is skipped.
fn type_matches(declared: &str, requested: &str) -> bool {
    let norm = |t: &str| match t.trim().to_ascii_lowercase().as_str() {
        "tv" | "show" | "series" => "series".to_string(),
        other => other.to_string(),
    };
    norm(declared) == norm(requested)
}

/// The prefix shape of an id for display: "tt…" / "tmdb:…" — enough
/// to explain a prefix mismatch, never the full id.
fn id_shape(id: &str) -> String {
    match id.find(':') {
        Some(i) => format!("{}:", &id[..i]),
        None => {
            let head: String = id.chars().take(2).collect();
            format!("{head}…")
        }
    }
}

impl Manifest {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        match serde_json::from_str::<Self>(json) {
            Ok(m) => Ok(m),
            Err(e) => {
                // Field-by-field fallback: an unrelated odd field
                // (a catalog with a numeric id, a hint with the
                // wrong type, …) must never take a stream addon
                // down. Only non-JSON / non-object input is an error.
                let value: serde_json::Value = serde_json::from_str(json).map_err(|_| e)?;
                Self::from_value_lenient(&value)
                    .ok_or_else(|| serde::de::Error::custom("manifest is not a JSON object"))
            }
        }
    }

    /// Build a manifest from raw JSON field-by-field, tolerating
    /// wrong types in any single field. None only when the value is
    /// not an object at all. Descriptor loading uses this so one odd
    /// catalog/hint field cannot silently drop a configured addon.
    pub fn from_value_lenient(v: &serde_json::Value) -> Option<Self> {
        let map = v.as_object()?;
        let get_string = |key: &str| map.get(key).and_then(value_to_string).unwrap_or_default();
        let get_opt = |key: &str| {
            map.get(key)
                .and_then(value_to_string)
                .filter(|s| !s.is_empty())
        };
        Some(Manifest {
            id: get_string("id"),
            name: get_string("name"),
            version: get_string("version"),
            description: get_opt("description"),
            logo: get_opt("logo"),
            resources: map
                .get("resources")
                .map(resources_from_value)
                .unwrap_or_default(),
            types: map
                .get("types")
                .map(value_to_string_vec)
                .unwrap_or_default(),
            catalogs: map
                .get("catalogs")
                .map(catalogs_from_value)
                .unwrap_or_default(),
            id_prefixes: map
                .get("idPrefixes")
                .or_else(|| map.get("id_prefixes"))
                .map(value_to_string_vec)
                .unwrap_or_default(),
            behavior_hints: map
                .get("behaviorHints")
                .or_else(|| map.get("behavior_hints"))
                .map(hints_from_value)
                .unwrap_or_default(),
        })
    }

    /// Does this addon serve `resource` ("catalog" | "meta" | "stream" | ...)?
    /// Resource names match case-insensitively. An addon that omits
    /// `resources` but declares catalogs serves "catalog" — that is
    /// how several catalog-only addons ship.
    pub fn serves(&self, resource: &str) -> bool {
        if resource.eq_ignore_ascii_case("catalog")
            && self.resources.is_empty()
            && !self.catalogs.is_empty()
        {
            return true;
        }
        self.resources
            .iter()
            .any(|r| r.name().trim().eq_ignore_ascii_case(resource))
    }

    /// Full matching rule: resource declared, type matches, and the
    /// id starts with one of the declared idPrefixes.
    ///
    /// Semantics that used to drop configured stream addons:
    /// - A detailed resource with empty/missing `types` or
    ///   `idPrefixes` means **all** types / all ids — it does NOT
    ///   fall back to the manifest-level lists (an AIOStreams-style
    ///   `{"name":"stream","types":[],"idPrefixes":[]}` next to
    ///   manifest types [movie, series] must still answer anime /
    ///   tmdb: titles).
    /// - A simple `"stream"` resource uses the manifest-level
    ///   types/idPrefixes; empty there also means all.
    /// - Type and prefix matching is case-insensitive
    ///   ("Movie" / "TT" / "Stream" all match), and `series`/`tv`
    ///   are the same type under two spellings.
    pub fn serves_for(&self, resource: &str, type_: &str, id: &str) -> bool {
        self.exclusion_reason(resource, type_, id).is_none()
    }

    /// Why this addon will NOT be queried for (resource, type, id),
    /// or None when it will. The picker shows this instead of
    /// silently omitting an installed addon. Never contains the
    /// full id — only its prefix shape.
    pub fn exclusion_reason(&self, resource: &str, type_: &str, id: &str) -> Option<String> {
        // Catalogs-without-resources spelling.
        if resource.eq_ignore_ascii_case("catalog")
            && self.resources.is_empty()
            && !self.catalogs.is_empty()
        {
            let type_ok = self.catalogs.iter().any(|c| type_matches(&c.type_, type_));
            return if type_ok {
                None
            } else {
                Some(format!("its catalogs are not for type \"{type_}\""))
            };
        }
        let mut reasons: Vec<String> = Vec::new();
        let mut declared = false;
        for r in &self.resources {
            if !r.name().trim().eq_ignore_ascii_case(resource) {
                continue;
            }
            declared = true;
            let (types, prefixes): (&[String], &[String]) = match r {
                ResourceDef::Simple(_) => (&self.types, &self.id_prefixes),
                ResourceDef::Detailed {
                    types, id_prefixes, ..
                } => (types, id_prefixes),
            };
            let type_ok = types.is_empty() || types.iter().any(|t| type_matches(t, type_));
            let prefix_ok = prefixes.is_empty()
                || prefixes.iter().any(|p| {
                    id.get(..p.len())
                        .map(|head| head.eq_ignore_ascii_case(p))
                        .unwrap_or(false)
                });
            if type_ok && prefix_ok {
                return None;
            }
            if !type_ok {
                reasons.push(format!(
                    "its {resource} resource is for types [{}], not \"{type_}\"",
                    types.join(", ")
                ));
            } else {
                reasons.push(format!(
                    "its {resource} resource does not accept \"{}\" ids (accepts: {})",
                    id_shape(id),
                    prefixes.join(", ")
                ));
            }
        }
        if declared {
            // Prefer a prefix reason over a type reason when several
            // entries declare the resource: it is the more specific
            // "configured for other id sources" explanation.
            reasons.sort_by_key(|r| !r.contains("does not accept"));
            return reasons.into_iter().next();
        }
        let declared_names: Vec<&str> = self.resource_names();
        Some(if declared_names.is_empty() {
            format!("it declares no {resource} resource")
        } else {
            format!(
                "it declares no {resource} resource (declares: {})",
                declared_names.join(", ")
            )
        })
    }

    /// Install-time validation: a manifest we cannot identify or query
    /// is rejected with a human reason, never half-installed.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("manifest has no id".into());
        }
        if self.name.trim().is_empty() {
            return Err("manifest has no name".into());
        }
        if self.resources.is_empty() && self.catalogs.is_empty() {
            return Err("manifest declares no resources or catalogs".into());
        }
        Ok(())
    }

    pub fn resource_names(&self) -> Vec<&str> {
        self.resources.iter().map(|r| r.name()).collect()
    }

    /// Catalogs that can actually be queried (non-empty type + id).
    /// Broken entries are dropped here, never queried.
    pub fn valid_catalogs(&self) -> Vec<&CatalogDef> {
        self.catalogs
            .iter()
            .filter(|c| !c.id.trim().is_empty() && !c.type_.trim().is_empty())
            .collect()
    }

    /// Catalogs usable for search: declare the `search` extra (in
    /// `extra` or `extraSupported`) and require no other extra, so a
    /// bare `search=…` request is well-formed.
    pub fn search_catalogs(&self) -> Vec<CatalogDef> {
        if !self.serves("catalog") {
            return Vec::new();
        }
        self.valid_catalogs()
            .into_iter()
            .filter(|c| c.is_searchable())
            .cloned()
            .collect()
    }

    /// Catalogs usable as Home rows: fetchable with no extra props
    /// at all (no required search/genre/…).
    pub fn home_catalogs(&self) -> Vec<CatalogDef> {
        if !self.serves("catalog") {
            return Vec::new();
        }
        self.valid_catalogs()
            .into_iter()
            .filter(|c| c.is_home_ok())
            .cloned()
            .collect()
    }
}

/// A manifest resource is either `"stream"` or
/// `{"name": "stream", "types": [...], "idPrefixes": [...]}`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum ResourceDef {
    Simple(String),
    Detailed {
        #[serde(default, deserialize_with = "de_lenient_string")]
        name: String,
        #[serde(default, deserialize_with = "de_string_or_vec")]
        types: Vec<String>,
        #[serde(default, rename = "idPrefixes", deserialize_with = "de_string_or_vec")]
        id_prefixes: Vec<String>,
    },
}

impl ResourceDef {
    pub fn name(&self) -> &str {
        match self {
            ResourceDef::Simple(s) => s,
            ResourceDef::Detailed { name, .. } => name,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CatalogDef {
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub id: String,
    #[serde(default, rename = "type", deserialize_with = "de_lenient_string")]
    pub type_: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub name: String,
    /// Extras the catalog accepts; entries with `isRequired` must be
    /// supplied or the request is malformed.
    #[serde(default, deserialize_with = "de_catalog_extras")]
    pub extra: Vec<CatalogExtra>,
    /// Extras the catalog supports but never requires (the other
    /// spelling real addons use, e.g. `"extraSupported": ["search"]`).
    #[serde(
        default,
        rename = "extraSupported",
        deserialize_with = "de_catalog_extras",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub extra_supported: Vec<CatalogExtra>,
}

fn de_catalog_extras<'de, D>(d: D) -> Result<Vec<CatalogExtra>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // null / "search" / {"name": "search"} / mixed arrays with junk.
    Ok(extras_from_value(&serde_json::Value::deserialize(d)?))
}

impl CatalogDef {
    /// Does this catalog accept the named extra ("search", "genre",
    /// "skip", …), via either `extra` or `extraSupported`?
    pub fn supports_extra(&self, name: &str) -> bool {
        self.extra
            .iter()
            .chain(self.extra_supported.iter())
            .any(|e| e.name == name)
    }

    /// Names of extras that must be supplied. Only `extra` entries
    /// can be required; `extraSupported` is optional by definition.
    pub fn required_extras(&self) -> Vec<&str> {
        self.extra
            .iter()
            .filter(|e| e.is_required)
            .map(|e| e.name.as_str())
            .collect()
    }

    /// Searchable with a bare `search=…` extra: declares search and
    /// requires nothing else.
    pub fn is_searchable(&self) -> bool {
        self.supports_extra("search") && self.required_extras().iter().all(|n| *n == "search")
    }

    /// Fetchable with no extra props (Home row material).
    pub fn is_home_ok(&self) -> bool {
        self.required_extras().is_empty()
    }

    pub fn genre_options(&self) -> Vec<String> {
        self.extra
            .iter()
            .chain(self.extra_supported.iter())
            .find(|e| e.name == "genre")
            .map(|e| e.options.clone())
            .unwrap_or_default()
    }

    /// Catalog display name, falling back to its id.
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            &self.id
        } else {
            &self.name
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CatalogExtra {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, rename = "isRequired", skip_serializing_if = "is_false")]
    pub is_required: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// An extra is either `"search"` or
/// `{"name": "genre", "options": [...], "isRequired": true}`.
/// Options arrive as strings or numbers (year catalogs) — both kept
/// as strings; `isRequired` also arrives as "true".
impl<'de> Deserialize<'de> for CatalogExtra {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let v = serde_json::Value::deserialize(d)?;
        Ok(extra_from_value(&v).unwrap_or(CatalogExtra {
            name: String::new(),
            options: Vec::new(),
            is_required: false,
        }))
    }
}

/// Parse a value that addons send as either a JSON string or a JSON
/// number (year / rating / runtime); anything else becomes None.
fn de_string_or_number<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    de_lenient_opt_string(d)
}

/// String-or-list field: null, "movie", ["movie", 42, null] all parse;
/// bad entries are skipped instead of failing the document.
fn de_string_or_vec<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(value_to_string_vec(&serde_json::Value::deserialize(d)?))
}

/// One title: a catalog entry (`metas[]`) or a full meta document. Catalog
/// entries are a subset; the same struct covers both.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Meta {
    // Defaulted + lenient: one odd entry must not fail a whole
    // catalog; CatalogResponse::parse drops empty-id entries.
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub id: String,
    #[serde(rename = "type", default, deserialize_with = "de_lenient_string")]
    pub type_: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub name: String,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub poster: Option<String>,
    #[serde(
        default,
        rename = "posterShape",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub poster_shape: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub background: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub logo: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "de_string_or_number")]
    pub year: Option<String>,
    #[serde(
        default,
        rename = "releaseInfo",
        deserialize_with = "de_string_or_number"
    )]
    pub release_info: Option<String>,
    #[serde(
        default,
        rename = "imdbRating",
        deserialize_with = "de_string_or_number"
    )]
    pub imdb_rating: Option<String>,
    #[serde(default, deserialize_with = "de_string_or_number")]
    pub runtime: Option<String>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub genres: Vec<String>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub genre: Vec<String>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub cast: Vec<String>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub director: Vec<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub country: Option<String>,
    #[serde(default, deserialize_with = "de_videos")]
    pub videos: Vec<Video>,
    #[serde(default, rename = "trailerStreams", deserialize_with = "de_trailers")]
    pub trailer_streams: Vec<TrailerStream>,
}

/// Entry list that tolerates null and skips non-object entries:
/// one malformed episode/trailer/stream/meta never kills the rest.
fn de_entry_list<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(entry_list_from_value::<T>(&v))
}

fn entry_list_from_value<T: serde::de::DeserializeOwned>(v: &serde_json::Value) -> Vec<T> {
    match v {
        serde_json::Value::Array(items) => items
            .iter()
            .filter(|item| item.is_object())
            .filter_map(|item| serde_json::from_value::<T>(item.clone()).ok())
            .collect(),
        serde_json::Value::Object(_) => serde_json::from_value::<T>(v.clone())
            .map(|one| vec![one])
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn de_videos<'de, D>(d: D) -> Result<Vec<Video>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    de_entry_list(d)
}

fn de_trailers<'de, D>(d: D) -> Result<Vec<TrailerStream>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    de_entry_list(d)
}

impl Meta {
    pub fn genres(&self) -> &[String] {
        if !self.genres.is_empty() {
            &self.genres
        } else {
            &self.genre
        }
    }
    pub fn year_label(&self) -> Option<&str> {
        self.release_info
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.year.as_deref())
    }
    /// "155 min" -> "2h 35min"; anything unrecognised is returned as-is.
    pub fn runtime_label(&self) -> Option<String> {
        let r = self.runtime.as_deref()?.trim();
        if r.is_empty() {
            return None;
        }
        if let Some(mins) = r
            .strip_suffix("min")
            .and_then(|n| n.trim().parse::<u32>().ok())
        {
            return Some(format_runtime(mins));
        }
        Some(r.to_string())
    }
}

pub fn format_runtime(mins: u32) -> String {
    if mins >= 60 {
        format!("{}h {:02}min", mins / 60, mins % 60).replace(" 00min", " 0min")
    } else {
        format!("{mins}min")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Video {
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub id: String,
    // Cinemeta calls it "name", other addons "title".
    #[serde(default, alias = "name", deserialize_with = "de_lenient_string")]
    pub title: String,
    #[serde(default, deserialize_with = "de_lenient_i64")]
    pub season: Option<i64>,
    #[serde(default, deserialize_with = "de_lenient_i64")]
    pub episode: Option<i64>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub released: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub thumbnail: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub overview: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrailerStream {
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub title: String,
    #[serde(default, rename = "ytId", deserialize_with = "de_lenient_opt_string")]
    pub yt_id: Option<String>,
    /// Some meta addons give a directly playable trailer file; Cinemeta
    /// in practice gives only ytId (preview then stays artwork — the
    /// YouTube extraction route is not bundled, see phase2 notes).
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub url: Option<String>,
    #[serde(
        default,
        rename = "infoHash",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub info_hash: Option<String>,
    #[serde(default, rename = "fileIdx", deserialize_with = "de_lenient_i64")]
    pub file_idx: Option<i64>,
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub sources: Vec<String>,
    #[serde(
        default,
        rename = "externalUrl",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub external_url: Option<String>,
}

impl TrailerStream {
    pub fn direct_url(&self) -> Option<&str> {
        self.url
            .as_deref()
            .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
    }
}

/// Entries of a response document: `{"streams": [...]}` normally,
/// a bare `[...]` from some addons, `{"streams": null}` when empty.
/// Err only when the document is not JSON / not an object-or-array.
fn response_entries(json: &str, key: &str) -> Result<Vec<serde_json::Value>, serde_json::Error> {
    let value: serde_json::Value = serde_json::from_str(json)?;
    Ok(match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(mut map) => match map.remove(key) {
            Some(serde_json::Value::Array(items)) => items,
            Some(single @ serde_json::Value::Object(_)) => vec![single],
            _ => Vec::new(),
        },
        _ => {
            return Err(serde::de::Error::custom(
                "addon answer is not a JSON object",
            ))
        }
    })
}

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogResponse {
    #[serde(default)]
    pub metas: Vec<Meta>,
}

impl CatalogResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        // Per-meta: one malformed entry is skipped, the rest load.
        let metas = response_entries(json, "metas")?
            .into_iter()
            .filter(|item| item.is_object())
            .filter_map(|item| serde_json::from_value::<Meta>(item).ok())
            .filter(|m| !m.id.trim().is_empty())
            .collect();
        Ok(CatalogResponse { metas })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetaResponse {
    pub meta: Meta,
}

impl MetaResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        let value: serde_json::Value = serde_json::from_str(json)?;
        let meta_value = match value.get("meta") {
            Some(m @ serde_json::Value::Object(_)) => m.clone(),
            // Some addons answer the meta document bare.
            _ if value.is_object() && value.get("id").is_some() => value.clone(),
            _ => return Err(serde::de::Error::custom("meta answer has no meta object")),
        };
        let meta: Meta = serde_json::from_value(meta_value)?;
        Ok(MetaResponse { meta })
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Stream {
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub url: Option<String>,
    #[serde(default, rename = "ytId", deserialize_with = "de_lenient_opt_string")]
    pub yt_id: Option<String>,
    #[serde(
        default,
        rename = "infoHash",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub info_hash: Option<String>,
    /// Also arrives as "0" or 0.0 from aggregators.
    #[serde(default, rename = "fileIdx", deserialize_with = "de_lenient_i64")]
    pub file_idx: Option<i64>,
    #[serde(
        default,
        rename = "externalUrl",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub external_url: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub description: Option<String>,
    /// Torrent tracker/DHT hints: "tracker:<url>" / "dht:<hash>".
    /// Also arrives as null or a single string.
    #[serde(default, deserialize_with = "de_string_or_vec")]
    pub sources: Vec<String>,
    #[serde(
        default,
        rename = "behaviorHints",
        deserialize_with = "de_behavior_hints"
    )]
    pub behavior_hints: BehaviorHints,
    /// Subtitles embedded in the stream itself (listed before
    /// subtitle-addon results). Partial entries (no url) are
    /// skipped, never fatal to the stream.
    #[serde(default, deserialize_with = "de_subtitles")]
    pub subtitles: Vec<Subtitle>,
}

fn de_behavior_hints<'de, D>(d: D) -> Result<BehaviorHints, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(behavior_hints_from_value(&serde_json::Value::deserialize(
        d,
    )?))
}

fn behavior_hints_from_value(v: &serde_json::Value) -> BehaviorHints {
    let Some(map) = v.as_object() else {
        return BehaviorHints::default();
    };
    BehaviorHints {
        binge_group: map
            .get("bingeGroup")
            .and_then(value_to_string)
            .filter(|s| !s.is_empty()),
        filename: map
            .get("filename")
            .and_then(value_to_string)
            .filter(|s| !s.is_empty()),
        not_web_ready: map.get("notWebReady").map(value_to_bool).unwrap_or(false),
        // "videoSize" arrives as number, float, or numeric string;
        // extra hint fields aggregators add are ignored.
        video_size: map.get("videoSize").and_then(value_to_u64),
    }
}

fn de_subtitles<'de, D>(d: D) -> Result<Vec<Subtitle>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(subtitles_from_value(&serde_json::Value::deserialize(d)?))
}

fn subtitles_from_value(v: &serde_json::Value) -> Vec<Subtitle> {
    let items: Vec<&serde_json::Value> = match v {
        serde_json::Value::Array(items) => items.iter().collect(),
        single @ serde_json::Value::Object(_) => vec![single],
        _ => Vec::new(),
    };
    items
        .into_iter()
        .filter_map(|item| {
            let map = item.as_object()?;
            // No usable url -> skip this subtitle only.
            let url = map
                .get("url")
                .and_then(value_to_string)
                .filter(|u| !u.trim().is_empty())?;
            Some(Subtitle {
                id: map.get("id").and_then(value_to_string).unwrap_or_default(),
                url,
                lang: map
                    .get("lang")
                    .and_then(value_to_string)
                    .unwrap_or_default(),
                label: map
                    .get("label")
                    .and_then(value_to_string)
                    .filter(|s| !s.is_empty()),
            })
        })
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Subtitle {
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub id: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub url: String,
    #[serde(default, deserialize_with = "de_lenient_string")]
    pub lang: String,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub label: Option<String>,
}

impl Subtitle {
    pub fn display_label(&self) -> String {
        self.label
            .clone()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| {
                if self.lang.is_empty() {
                    "Subtitle".into()
                } else {
                    self.lang.clone()
                }
            })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubtitlesResponse {
    #[serde(default)]
    pub subtitles: Vec<Subtitle>,
}

impl SubtitlesResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        // Per-subtitle: entries without a usable url are skipped.
        let entries = response_entries(json, "subtitles")?;
        let subtitles = subtitles_from_value(&serde_json::Value::Array(entries));
        Ok(SubtitlesResponse { subtitles })
    }
}

impl Stream {
    /// Directly playable by libmpv without a torrent engine / YouTube resolver.
    pub fn is_direct(&self) -> bool {
        self.url
            .as_deref()
            .map(|u| u.starts_with("http://") || u.starts_with("https://"))
            .unwrap_or(false)
    }
    pub fn label(&self) -> &str {
        self.title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .or_else(|| self.name.as_deref().filter(|n| !n.trim().is_empty()))
            .unwrap_or("Stream")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BehaviorHints {
    #[serde(
        default,
        rename = "bingeGroup",
        deserialize_with = "de_lenient_opt_string"
    )]
    pub binge_group: Option<String>,
    #[serde(default, deserialize_with = "de_lenient_opt_string")]
    pub filename: Option<String>,
    #[serde(default, rename = "notWebReady", deserialize_with = "de_lenient_bool")]
    pub not_web_ready: bool,
    #[serde(default, rename = "videoSize", deserialize_with = "de_lenient_u64")]
    pub video_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StreamResponse {
    #[serde(default)]
    pub streams: Vec<Stream>,
}

impl StreamResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        // Per-stream: one malformed entry (aggregators emit plenty:
        // string fileIdx, float videoSize, null sources/hints,
        // subtitle entries without url, unknown extra fields) is
        // skipped or repaired — it never kills the whole answer,
        // which is how a configured stream addon used to vanish
        // from the picker while other addons loaded fine.
        let streams = response_entries(json, "streams")?
            .into_iter()
            .filter(|item| item.is_object())
            .filter_map(|item| serde_json::from_value::<Stream>(item).ok())
            .collect();
        Ok(StreamResponse { streams })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{
        "id": "com.linvo.cinemeta",
        "version": "3.0.0",
        "name": "Cinemeta",
        "description": "The official addon for movie and series catalogs",
        "resources": ["catalog", {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt"]}],
        "types": ["movie", "series"],
        "idPrefixes": ["tt"],
        "catalogs": [
            {"type": "movie", "id": "top", "name": "Popular",
             "extra": [{"name": "genre", "options": ["Action", "Drama"]}, {"name": "skip"}]},
            {"type": "series", "id": "top", "name": "Popular"}
        ]
    }"#;

    const CATALOG: &str = r#"{"metas": [
        {"id": "tt1160419", "type": "movie", "name": "Dune",
         "poster": "https://images.metahub.space/poster/small/tt1160419/img",
         "background": "https://images.metahub.space/background/medium/tt1160419/img",
         "logo": "https://images.metahub.space/logo/medium/tt1160419/img",
         "year": "2021", "releaseInfo": "2021", "imdbRating": "8.0",
         "runtime": "155 min", "genres": ["Action", "Adventure"],
         "description": "Paul Atreides leads nomadic tribes."},
        {"id": "tt0000001", "type": "movie", "name": "Numeric Fields",
         "year": 1999, "imdbRating": 7.25, "runtime": 95, "genre": "Drama"}
    ]}"#;

    const META: &str = r#"{"meta": {
        "id": "tt0903747", "type": "series", "name": "Breaking Bad",
        "releaseInfo": "2008-2013", "imdbRating": "9.5", "runtime": "49 min",
        "genres": ["Crime", "Drama"], "cast": ["Bryan Cranston"],
        "videos": [
            {"id": "tt0903747:1:1", "title": "Pilot", "season": 1, "episode": 1,
             "released": "2008-01-20T00:00:00.000Z"},
            {"id": "tt0903747:1:2", "title": "Cat's in the Bag...", "season": 1, "episode": 2}
        ],
        "trailerStreams": [{"title": "Trailer", "ytId": "HhesaQXLuRY"}]
    }}"#;

    const STREAMS: &str = r#"{"streams": [
        {"url": "https://example.com/movie.mkv", "title": "1080p WEB-DL",
         "behaviorHints": {"bingeGroup": "addon-1080p", "filename": "movie.mkv"}},
        {"infoHash": "0123456789abcdef0123456789abcdef01234567", "fileIdx": 0,
         "name": "Torrentio", "title": "4K HDR"},
        {"ytId": "dQw4w9WgXcQ", "title": "YouTube"}
    ]}"#;

    #[test]
    fn manifest_parses_mixed_resources() {
        let m = Manifest::parse(MANIFEST).unwrap();
        assert_eq!(m.id, "com.linvo.cinemeta");
        assert!(m.serves("catalog"));
        assert!(m.serves("meta"));
        assert!(!m.serves("stream"));
        assert_eq!(m.catalogs.len(), 2);
        assert_eq!(m.catalogs[0].extra[0].options, ["Action", "Drama"]);
    }

    #[test]
    fn catalog_parses_string_and_numeric_fields() {
        let c = CatalogResponse::parse(CATALOG).unwrap();
        assert_eq!(c.metas.len(), 2);
        let dune = &c.metas[0];
        assert_eq!(dune.imdb_rating.as_deref(), Some("8.0"));
        assert_eq!(dune.runtime_label().as_deref(), Some("2h 35min"));
        assert_eq!(dune.year_label(), Some("2021"));
        let numeric = &c.metas[1];
        assert_eq!(numeric.year.as_deref(), Some("1999"));
        assert_eq!(numeric.imdb_rating.as_deref(), Some("7.25"));
        assert_eq!(numeric.genres(), ["Drama"]);
    }

    #[test]
    fn meta_parses_episodes() {
        let m = MetaResponse::parse(META).unwrap().meta;
        assert_eq!(m.videos.len(), 2);
        assert_eq!(m.videos[0].id, "tt0903747:1:1");
        assert_eq!(m.videos[0].season, Some(1));
        assert_eq!(m.trailer_streams[0].yt_id.as_deref(), Some("HhesaQXLuRY"));
    }

    #[test]
    fn streams_classify_direct_vs_torrent() {
        let s = StreamResponse::parse(STREAMS).unwrap();
        assert!(s.streams[0].is_direct());
        assert!(!s.streams[1].is_direct());
        assert_eq!(s.streams[1].file_idx, Some(0));
        assert!(!s.streams[2].is_direct());
        assert_eq!(
            s.streams[0].behavior_hints.binge_group.as_deref(),
            Some("addon-1080p")
        );
    }

    #[test]
    fn urls_are_built_from_any_pasted_form() {
        for pasted in [
            "https://v3-cinemeta.strem.io/manifest.json",
            "https://v3-cinemeta.strem.io/",
            "https://v3-cinemeta.strem.io",
        ] {
            assert_eq!(
                catalog_url(pasted, "movie", "top", None),
                "https://v3-cinemeta.strem.io/catalog/movie/top.json"
            );
        }
        assert_eq!(
            catalog_url(
                "https://a.example",
                "movie",
                "top",
                Some("genre=Action&skip=100")
            ),
            "https://a.example/catalog/movie/top/genre=Action&skip=100.json"
        );
        assert_eq!(
            stream_url("https://a.example/manifest.json", "series", "tt1:1:2"),
            "https://a.example/stream/series/tt1:1:2.json"
        );
    }

    #[test]
    fn query_configured_addon_urls_keep_the_query() {
        // The Phase-1 base_url bug: ?token=… used to end up mid-path.
        let pasted = "https://a.example/cfg/manifest.json?token=sekret";
        assert_eq!(base_url(pasted), "https://a.example/cfg?token=sekret");
        assert_eq!(
            stream_url(pasted, "movie", "tt1"),
            "https://a.example/cfg/stream/movie/tt1.json?token=sekret"
        );
        assert_eq!(
            manifest_url("https://a.example/cfg?token=sekret"),
            "https://a.example/cfg/manifest.json?token=sekret"
        );
        assert_eq!(
            subtitles_url("https://a.example", "series", "tt1:1:2"),
            "https://a.example/subtitles/series/tt1:1:2.json"
        );
    }

    #[test]
    fn serves_for_checks_type_and_prefix() {
        let m = Manifest::parse(MANIFEST).unwrap();
        assert!(m.serves_for("meta", "movie", "tt1160419"));
        assert!(!m.serves_for("meta", "movie", "kitsu:123"));
        assert!(!m.serves_for("stream", "movie", "tt1160419"));
        let bad = Manifest::parse(r#"{"id":"","name":"x","resources":[]}"#).unwrap();
        assert!(bad.validate().is_err());
        assert!(m.validate().is_ok());
    }

    #[test]
    fn subtitles_parse_embedded_and_response() {
        let resp = SubtitlesResponse::parse(
            r#"{"subtitles":[{"id":"1","url":"https://a.example/en.srt","lang":"eng","label":"English"}]}"#,
        )
        .unwrap();
        assert_eq!(resp.subtitles[0].display_label(), "English");
        let s = StreamResponse::parse(
            r#"{"streams":[{"url":"https://a.example/v.mkv","subtitles":[{"id":"2","url":"https://a.example/el.srt","lang":"ell"}]}]}"#,
        )
        .unwrap();
        assert_eq!(s.streams[0].subtitles[0].lang, "ell");
    }

    #[test]
    fn extra_supported_and_required_extras() {
        // Both spellings in the wild: extraSupported as bare strings,
        // extra as objects with isRequired; numeric genre options.
        let m = Manifest::parse(
            r#"{
            "id": "com.example.tmdb", "name": "TMDB-like", "version": "1",
            "resources": [{"name": "catalog", "types": ["movie", "series"]},
                          {"name": "meta", "types": ["movie"], "idPrefixes": ["tmdb:"]}],
            "types": ["movie", "series"], "idPrefixes": ["tmdb:"],
            "behaviorHints": {"configurable": true, "configurationRequired": true},
            "catalogs": [
                {"type": "movie", "id": "search", "name": "Search",
                 "extra": [{"name": "search", "isRequired": true}]},
                {"type": "series", "id": "top", "name": "Top",
                 "extraSupported": ["search", "skip",
                                    {"name": "genre", "options": [2024, "Action"]}]},
                {"type": "movie", "id": "by-genre", "name": "By Genre",
                 "extra": [{"name": "genre", "isRequired": true,
                            "options": ["Drama"]},
                           {"name": "search"}]},
                {"type": "", "id": "broken", "name": "Broken"},
                {"type": "movie", "id": "", "name": "Also broken"}
            ]}"#,
        )
        .unwrap();
        assert!(m.behavior_hints.configurable);
        assert!(m.behavior_hints.configuration_required);
        assert!(m.serves_for("meta", "movie", "tmdb:movie:1"));
        assert!(!m.serves_for("meta", "series", "tmdb:movie:1"));

        // Searchable: required-search-only and extraSupported-search;
        // not the required-genre one, not the broken ones.
        let search = m.search_catalogs();
        assert_eq!(
            search.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["search", "top"]
        );
        // Home-ok: no required extras at all.
        let home = m.home_catalogs();
        assert_eq!(
            home.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["top"]
        );
        assert_eq!(home[0].genre_options(), ["2024", "Action"]);
        assert!(home[0].supports_extra("skip"));
        assert_eq!(home[0].display_name(), "Top");
    }

    #[test]
    fn null_and_missing_manifest_fields_tolerated() {
        let m = Manifest::parse(
            r#"{"id": "x.y", "name": "Nulls", "resources": null,
                "types": null, "catalogs": null, "idPrefixes": null,
                "behaviorHints": null}"#,
        )
        .unwrap();
        assert!(m.resources.is_empty() && m.catalogs.is_empty());
        assert!(!m.behavior_hints.configurable);
        // No resources/catalogs: identifiable but unusable.
        assert!(m.validate().is_err());

        let broken = Manifest::parse(r#"{"resources": ["stream"]}"#).unwrap();
        assert!(broken.validate().is_err(), "missing id/name rejected");
        assert!(Manifest::parse("not json").is_err());
        // Numeric id/version are repaired, not fatal.
        let numeric =
            Manifest::parse(r#"{"id": 42, "name": "x", "version": 3, "resources": ["stream"]}"#)
                .unwrap();
        assert_eq!(numeric.id, "42");
        assert_eq!(numeric.version, "3");
        assert!(numeric.validate().is_ok());
    }

    #[test]
    fn catalog_response_drops_id_less_entries() {
        let c = CatalogResponse::parse(
            r#"{"metas": [{"type": "movie", "name": "No id"},
                          {"id": "tt1", "type": "movie", "name": "Ok"}]}"#,
        )
        .unwrap();
        assert_eq!(c.metas.len(), 1);
        assert_eq!(c.metas[0].id, "tt1");
    }

    #[test]
    fn runtime_formatting() {
        assert_eq!(format_runtime(45), "45min");
        assert_eq!(format_runtime(60), "1h 0min");
        assert_eq!(format_runtime(98), "1h 38min");
        assert_eq!(format_runtime(155), "2h 35min");
    }

    /// AIOStreams-shaped manifest (fake config, no secrets): stream
    /// resource as object, movie/series/anime types, tt/tmdb/kitsu
    /// prefixes, configurable hints, plus the odd unrelated fields
    /// aggregators ship (numeric version, weird catalog, junk
    /// resource entries, string booleans). None of it may drop the
    /// stream resource.
    const AIOSTREAMS_MANIFEST: &str = r#"{
        "id": "com.aiostreams.example",
        "name": "AIOStreams",
        "version": 2,
        "description": {"not": "a string"},
        "resources": [
            {"name": "stream", "types": ["movie", "series", "anime"],
             "idPrefixes": ["tt", "tmdb:", "kitsu:", "mal:"]},
            null, 42, {"types": ["movie"]}
        ],
        "types": ["movie", "series", "anime"],
        "idPrefixes": ["tt", "tmdb:", "kitsu:", "mal:"],
        "behaviorHints": {"configurable": "true", "configurationRequired": false,
                          "unknownHint": {"deep": [1, 2]}},
        "catalogs": [
            {"type": "movie", "id": 7, "name": "Odd catalog",
             "extra": "search", "extraSupported": [null, {"name": "genre",
             "options": [2024, null], "isRequired": "false"}]},
            "junk-entry", null
        ],
        "unknownTopLevel": [1, {"x": true}]
    }"#;

    #[test]
    fn aiostreams_manifest_shape_serves_streams() {
        let m = Manifest::parse(AIOSTREAMS_MANIFEST).unwrap();
        assert_eq!(m.name, "AIOStreams");
        assert!(m.behavior_hints.configurable);
        assert!(m.serves("stream"));
        assert!(m.serves_for("stream", "movie", "tt1160419"));
        assert!(m.serves_for("stream", "series", "tt0903747:1:1"));
        assert!(m.serves_for("stream", "anime", "kitsu:12345"));
        assert!(m.serves_for("stream", "movie", "tmdb:movie:603"));
        assert!(m.validate().is_ok());
        // Odd catalog survived leniently; junk entries skipped.
        assert_eq!(m.catalogs.len(), 1);
        assert_eq!(m.catalogs[0].id, "7");
    }

    #[test]
    fn empty_detailed_types_and_prefixes_mean_all() {
        // The silent-drop bug: empty detailed lists used to fall
        // back to manifest-level [movie]/[tt], excluding anime and
        // tmdb: titles the addon would happily answer.
        let m = Manifest::parse(
            r#"{"id": "x", "name": "Agg", "types": ["movie"],
                "idPrefixes": ["tt"],
                "resources": [{"name": "stream", "types": [], "idPrefixes": []}]}"#,
        )
        .unwrap();
        assert!(m.serves_for("stream", "anime", "kitsu:1"));
        assert!(m.serves_for("stream", "series", "tmdb:tv:2"));
        assert!(m.exclusion_reason("stream", "anime", "kitsu:1").is_none());

        // Missing keys behave the same as empty lists.
        let m2 = Manifest::parse(
            r#"{"id": "x", "name": "Agg", "types": ["movie"],
                "resources": [{"name": "stream"}]}"#,
        )
        .unwrap();
        assert!(m2.serves_for("stream", "series", "tt1:1:1"));
    }

    #[test]
    fn serves_for_case_and_alias_insensitive_with_reasons() {
        let m = Manifest::parse(
            r#"{"id": "x", "name": "Casey",
                "resources": [{"name": "Stream", "types": ["Movie", "TV"],
                               "idPrefixes": ["TT", "Kitsu:"]}]}"#,
        )
        .unwrap();
        assert!(m.serves_for("stream", "movie", "tt123"));
        assert!(
            m.serves_for("stream", "series", "tt123:1:1"),
            "tv == series"
        );
        assert!(m.serves_for("stream", "movie", "kitsu:9"));

        let type_reason = m.exclusion_reason("stream", "anime", "kitsu:9").unwrap();
        assert!(type_reason.contains("anime"), "{type_reason}");
        let prefix_reason = m
            .exclusion_reason("stream", "movie", "tmdb:movie:1")
            .unwrap();
        assert!(prefix_reason.contains("tmdb:"), "{prefix_reason}");
        assert!(
            !prefix_reason.contains("movie:1"),
            "no full id: {prefix_reason}"
        );
        let no_resource = m.exclusion_reason("meta", "movie", "tt1").unwrap();
        assert!(no_resource.contains("no meta resource"), "{no_resource}");
    }

    #[test]
    fn resources_omitted_but_catalogs_present_serves_catalog() {
        let m = Manifest::parse(
            r#"{"id": "x", "name": "CatalogOnly", "types": ["movie"],
                "catalogs": [{"type": "movie", "id": "top", "name": "Top",
                              "extraSupported": ["search"]}]}"#,
        )
        .unwrap();
        assert!(m.serves("catalog"));
        assert!(m.serves_for("catalog", "movie", "tt1"));
        assert_eq!(m.search_catalogs().len(), 1);
        assert_eq!(m.home_catalogs().len(), 1);
        assert!(!m.serves("stream"));
        assert!(m.validate().is_ok());
    }

    #[test]
    fn configured_transport_url_config_segment_preserved() {
        // Config with dots + encoded slash + padding, query config,
        // fragment junk: resource URLs keep config byte-for-byte.
        let transport =
            "https://aiostreams.example/eyJhIjoiYi5jL2QifQ%3D%3D/manifest.json?x=1#frag";
        assert_eq!(
            base_url(transport),
            "https://aiostreams.example/eyJhIjoiYi5jL2QifQ%3D%3D?x=1"
        );
        assert_eq!(
            stream_url(transport, "movie", "tt1160419"),
            "https://aiostreams.example/eyJhIjoiYi5jL2QifQ%3D%3D/stream/movie/tt1160419.json?x=1"
        );
        assert_eq!(
            stream_url(
                "HTTPS://Host.Example/cfg.v2.dots/manifest.json",
                "anime",
                "kitsu:1"
            ),
            "https://Host.Example/cfg.v2.dots/stream/anime/kitsu:1.json"
        );
        // Ids with structure-breaking characters cannot split the path.
        assert_eq!(
            stream_url("https://a.example/cfg", "movie", "odd id/x?y"),
            "https://a.example/cfg/stream/movie/odd%20id%2Fx%3Fy.json"
        );
    }

    /// AIOStreams-shaped stream answer: multiline name/title/
    /// description, debrid url entry, torrent entry with string
    /// fileIdx + float videoSize + extra hint fields, null sources,
    /// partial embedded subtitles, junk entries between good ones.
    const AIOSTREAMS_STREAMS: &str = r#"{"streams": [
        {"name": "AIOStreams | Torrentio\n1080p",
         "title": "Dune.Part.Two.2024.1080p.WEB-DL.mkv",
         "description": "🎬 Dune: Part Two\n💾 1.4 GB 👤 340 ⚡ RD Cached\n🔊 English",
         "url": "https://debrid.example/dl/abc/movie.mkv",
         "behaviorHints": {"bingeGroup": "aiostreams|1080p",
                           "filename": "Dune.Part.Two.2024.1080p.WEB-DL.mkv",
                           "videoSize": 1503238553.0, "notWebReady": "false",
                           "extraHint": {"service": "rd"}},
         "subtitles": [{"id": "1", "url": "https://subs.example/en.srt", "lang": "eng"},
                       {"id": "2", "lang": "ell"},
                       {"url": null, "lang": "spa"}, null, "junk"],
         "unknownField": [1, 2, 3]},
        null, "junk", 42,
        {"name": "AIOStreams | Comet\n2160p",
         "description": "💾 14 GB 👤 12",
         "infoHash": "0123456789abcdef0123456789abcdef01234567",
         "fileIdx": "3",
         "sources": null,
         "behaviorHints": {"videoSize": "15032385536", "filename": 99}},
        {"name": "No hints at all", "url": "https://a.example/v.mkv",
         "behaviorHints": null, "sources": "tracker:udp://tracker.example:1337"},
        {"name": "[⚠️] AIOStreams", "description": "No streams found for this title"}
    ]}"#;

    #[test]
    fn aiostreams_stream_answer_parses_per_stream() {
        let resp = StreamResponse::parse(AIOSTREAMS_STREAMS).unwrap();
        // 4 object entries survive; null/string/number junk skipped.
        assert_eq!(resp.streams.len(), 4);
        let debrid = &resp.streams[0];
        assert!(debrid.is_direct());
        assert_eq!(debrid.behavior_hints.video_size, Some(1503238553));
        assert!(!debrid.behavior_hints.not_web_ready);
        // Only the subtitle with a usable url survives.
        assert_eq!(debrid.subtitles.len(), 1);
        assert_eq!(debrid.subtitles[0].lang, "eng");

        let torrent = &resp.streams[1];
        assert_eq!(torrent.file_idx, Some(3), "string fileIdx repaired");
        assert_eq!(torrent.behavior_hints.video_size, Some(15032385536));
        assert!(torrent.sources.is_empty(), "null sources -> empty");

        let bare = &resp.streams[2];
        assert!(bare.is_direct());
        assert_eq!(bare.sources.len(), 1, "single-string sources kept");

        // Ranking facts from the AIO-style text: seeders/size/cached.
        let facts = crate::ranking::parse_facts(debrid);
        assert_eq!(facts.quality, 1080);
        assert_eq!(facts.seeders, Some(340));
        assert_eq!(facts.size_bytes, Some((1.4 * 1_073_741_824f64) as u64));
        assert!(facts.cached);
    }

    #[test]
    fn stream_response_empty_and_bare_shapes() {
        assert!(StreamResponse::parse(r#"{"streams": null}"#)
            .unwrap()
            .streams
            .is_empty());
        assert!(StreamResponse::parse(r#"{}"#).unwrap().streams.is_empty());
        let bare = StreamResponse::parse(r#"[{"url": "https://a.example/v.mkv"}]"#).unwrap();
        assert_eq!(bare.streams.len(), 1);
        assert!(StreamResponse::parse("not json").is_err());
        assert!(StreamResponse::parse(r#""just a string""#).is_err());
    }
}
