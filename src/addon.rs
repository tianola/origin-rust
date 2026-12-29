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

use serde::Deserialize;

/// Normalise an addon URL the user pasted (with or without `/manifest.json`)
/// into the base URL used to build resource URLs.
pub fn base_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix("/manifest.json").unwrap_or(u);
    u.trim_end_matches('/').to_string()
}

pub fn manifest_url(base: &str) -> String {
    format!("{}/manifest.json", base_url(base))
}

pub fn catalog_url(base: &str, type_: &str, id: &str, extra: Option<&str>) -> String {
    match extra {
        Some(extra) if !extra.is_empty() => format!(
            "{}/catalog/{}/{}/{}.json",
            base_url(base),
            type_,
            id,
            extra
        ),
        _ => format!("{}/catalog/{}/{}.json", base_url(base), type_, id),
    }
}

pub fn meta_url(base: &str, type_: &str, id: &str) -> String {
    format!("{}/meta/{}/{}.json", base_url(base), type_, id)
}

pub fn stream_url(base: &str, type_: &str, id: &str) -> String {
    format!("{}/stream/{}/{}.json", base_url(base), type_, id)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub resources: Vec<ResourceDef>,
    #[serde(default)]
    pub types: Vec<String>,
    #[serde(default)]
    pub catalogs: Vec<CatalogDef>,
    #[serde(default, rename = "idPrefixes")]
    pub id_prefixes: Vec<String>,
}

impl Manifest {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
    /// Does this addon serve `resource` ("catalog" | "meta" | "stream" | ...)?
    pub fn serves(&self, resource: &str) -> bool {
        self.resources.iter().any(|r| r.name() == resource)
    }
}

/// A manifest resource is either `"stream"` or
/// `{"name": "stream", "types": [...], "idPrefixes": [...]}`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ResourceDef {
    Simple(String),
    Detailed {
        name: String,
        #[serde(default)]
        types: Vec<String>,
        #[serde(default, rename = "idPrefixes")]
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

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogDef {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub extra: Vec<CatalogExtra>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogExtra {
    pub name: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, rename = "isRequired")]
    pub is_required: bool,
}

/// Parse a value that addons send as either a JSON string or a JSON number.
fn de_string_or_number<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum V {
        S(String),
        N(f64),
        None(Option<()>),
    }
    Ok(match V::deserialize(d)? {
        V::S(s) if !s.trim().is_empty() => Some(s),
        V::S(_) => None,
        V::N(n) => Some(if n.fract() == 0.0 {
            format!("{}", n as i64)
        } else {
            format!("{n}")
        }),
        V::None(_) => None,
    })
}

fn de_string_or_vec<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum V {
        S(String),
        L(Vec<String>),
        None(Option<()>),
    }
    Ok(match V::deserialize(d)? {
        V::S(s) => vec![s],
        V::L(l) => l,
        V::None(_) => Vec::new(),
    })
}

/// One title: a catalog entry (`metas[]`) or a full meta document. Catalog
/// entries are a subset; the same struct covers both.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Meta {
    pub id: String,
    #[serde(rename = "type", default)]
    pub type_: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub poster: Option<String>,
    #[serde(default, rename = "posterShape")]
    pub poster_shape: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "de_string_or_number")]
    pub year: Option<String>,
    #[serde(default, rename = "releaseInfo", deserialize_with = "de_string_or_number")]
    pub release_info: Option<String>,
    #[serde(default, rename = "imdbRating", deserialize_with = "de_string_or_number")]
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
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub videos: Vec<Video>,
    #[serde(default, rename = "trailerStreams")]
    pub trailer_streams: Vec<TrailerStream>,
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
        format!("{}h {:02}min", mins / 60, mins % 60)
            .replace(" 00min", " 0min")
    } else {
        format!("{mins}min")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Video {
    pub id: String,
    // Cinemeta calls it "name", other addons "title".
    #[serde(default, alias = "name")]
    pub title: String,
    #[serde(default)]
    pub season: Option<i64>,
    #[serde(default)]
    pub episode: Option<i64>,
    #[serde(default)]
    pub released: Option<String>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub overview: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TrailerStream {
    #[serde(default)]
    pub title: String,
    #[serde(default, rename = "ytId")]
    pub yt_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CatalogResponse {
    #[serde(default)]
    pub metas: Vec<Meta>,
}

impl CatalogResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetaResponse {
    pub meta: Meta,
}

impl MetaResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Stream {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, rename = "ytId")]
    pub yt_id: Option<String>,
    #[serde(default, rename = "infoHash")]
    pub info_hash: Option<String>,
    #[serde(default, rename = "fileIdx")]
    pub file_idx: Option<i64>,
    #[serde(default, rename = "externalUrl")]
    pub external_url: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "behaviorHints")]
    pub behavior_hints: BehaviorHints,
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
            .or(self.name.as_deref())
            .unwrap_or("Stream")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BehaviorHints {
    #[serde(default, rename = "bingeGroup")]
    pub binge_group: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default, rename = "notWebReady")]
    pub not_web_ready: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StreamResponse {
    #[serde(default)]
    pub streams: Vec<Stream>,
}

impl StreamResponse {
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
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
        assert_eq!(s.streams[0].behavior_hints.binge_group.as_deref(), Some("addon-1080p"));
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
            catalog_url("https://a.example", "movie", "top", Some("genre=Action&skip=100")),
            "https://a.example/catalog/movie/top/genre=Action&skip=100.json"
        );
        assert_eq!(
            stream_url("https://a.example/manifest.json", "series", "tt1:1:2"),
            "https://a.example/stream/series/tt1:1:2.json"
        );
    }

    #[test]
    fn runtime_formatting() {
        assert_eq!(format_runtime(45), "45min");
        assert_eq!(format_runtime(60), "1h 0min");
        assert_eq!(format_runtime(98), "1h 38min");
        assert_eq!(format_runtime(155), "2h 35min");
    }
}
