//! Phase 3: Anime / Catalogue discovery.
//!
//! Real content only: Cinemeta catalogs (top / year / imdbRating with
//! genre + search + skip extras, verified live 29/12/2026) plus every
//! catalog declared by installed addons that serve the `catalog`
//! resource. Anime = Cinemeta Animation genre (movie + series) plus
//! addon catalogs whose type or name says anime. Filters (genre, year,
//! sort, search-within) are applied server-side where the catalog
//! supports the extra, locally otherwise — never faked.

use crate::addon::{CatalogDef, Meta};
use crate::addons::Addons;
use crate::net::CINEMETA;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DiscoverMode {
    Anime,
    Catalogue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogSource {
    /// Display label: "Cinemeta · Popular Movies", "My Addon · Top".
    pub label: String,
    pub base: String,
    pub type_: String,
    pub catalog_id: String,
    /// Genre options declared by the catalog extra (may be empty).
    pub genre_options: Vec<String>,
    pub supports_search: bool,
    pub supports_skip: bool,
    pub is_anime: bool,
}

pub const CINEMETA_GENRES: &[&str] = &[
    "Action",
    "Adventure",
    "Animation",
    "Biography",
    "Comedy",
    "Crime",
    "Documentary",
    "Drama",
    "Family",
    "Fantasy",
    "History",
    "Horror",
    "Mystery",
    "Romance",
    "Sci-Fi",
    "Sport",
    "Thriller",
    "War",
    "Western",
];

fn cinemeta_source(label: &str, type_: &str, id: &str, anime: bool) -> CatalogSource {
    CatalogSource {
        label: label.to_string(),
        base: CINEMETA.to_string(),
        type_: type_.to_string(),
        catalog_id: id.to_string(),
        genre_options: CINEMETA_GENRES.iter().map(|s| s.to_string()).collect(),
        supports_search: id == "top",
        supports_skip: true,
        is_anime: anime,
    }
}

/// All catalog sources for a mode. Catalogue: Cinemeta movie/series
/// top+rating+year, then installed-addon catalogs. Anime: Cinemeta
/// Animation (series first — anime is mostly series), then addon
/// catalogs that declare themselves anime.
pub fn sources_for(mode: DiscoverMode, addons: &Addons) -> Vec<CatalogSource> {
    let mut out = Vec::new();
    match mode {
        DiscoverMode::Anime => {
            out.push(cinemeta_source(
                "Cinemeta · Animation Shows",
                "series",
                "top",
                true,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Animation Movies",
                "movie",
                "top",
                true,
            ));
        }
        DiscoverMode::Catalogue => {
            out.push(cinemeta_source(
                "Cinemeta · Popular Movies",
                "movie",
                "top",
                false,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Popular Shows",
                "series",
                "top",
                false,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Top Rated Movies",
                "movie",
                "imdbRating",
                false,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Top Rated Shows",
                "series",
                "imdbRating",
                false,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Movies by Year",
                "movie",
                "year",
                false,
            ));
            out.push(cinemeta_source(
                "Cinemeta · Shows by Year",
                "series",
                "year",
                false,
            ));
        }
    }
    for addon in &addons.installed {
        if !addon.manifest.serves("catalog") {
            continue;
        }
        // Cinemeta itself is already represented above with filters.
        if addon.base() == CINEMETA {
            continue;
        }
        for cat in addon.manifest.valid_catalogs() {
            let anime = is_anime_catalog(cat, &addon.manifest.name);
            if mode == DiscoverMode::Anime && !anime {
                continue;
            }
            out.push(source_from_catalog(
                &addon.manifest.name,
                &addon.base(),
                cat,
                anime,
            ));
        }
    }
    out
}

fn is_anime_catalog(cat: &CatalogDef, addon_name: &str) -> bool {
    let hay = format!("{} {} {}", cat.type_, cat.id, cat.name).to_lowercase();
    hay.contains("anime") || addon_name.to_lowercase().contains("anime")
}

fn source_from_catalog(
    addon_name: &str,
    base: &str,
    cat: &CatalogDef,
    anime: bool,
) -> CatalogSource {
    CatalogSource {
        label: format!("{addon_name} · {}", cat.display_name()),
        base: base.to_string(),
        type_: cat.type_.clone(),
        catalog_id: cat.id.clone(),
        genre_options: cat.genre_options(),
        supports_search: cat.supports_extra("search"),
        supports_skip: cat.supports_extra("skip"),
        is_anime: anime,
    }
}

/// Sane default cap for addon Home rows (the fixed Cinemeta rows
/// come on top of these).
pub const HOME_ADDON_ROW_CAP: usize = 12;

/// Home row sources from installed addons: every catalog that can be
/// fetched with no extra props (required search/genre catalogs are
/// excluded — they would error or come back empty as a bare row),
/// labelled "Addon · Catalog", in installed (account) order,
/// de-duped by (base, type, catalog id), capped at `cap` rows.
/// Cinemeta is excluded: Home already has its fixed Cinemeta rows,
/// and the account copy would duplicate them.
pub fn home_sources(addons: &Addons, cap: usize) -> Vec<CatalogSource> {
    let mut out: Vec<CatalogSource> = Vec::new();
    for addon in &addons.installed {
        if out.len() >= cap {
            break;
        }
        let base = addon.base();
        if base == CINEMETA {
            continue;
        }
        for cat in addon.manifest.home_catalogs() {
            if out.len() >= cap {
                break;
            }
            if out
                .iter()
                .any(|s| s.base == base && s.type_ == cat.type_ && s.catalog_id == cat.id)
            {
                continue;
            }
            let anime = is_anime_catalog(&cat, &addon.manifest.name);
            out.push(source_from_catalog(
                &addon.manifest.name,
                &base,
                &cat,
                anime,
            ));
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SortMode {
    Popular,
    Rating,
    YearNew,
    YearOld,
    Name,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Popular => SortMode::Rating,
            SortMode::Rating => SortMode::YearNew,
            SortMode::YearNew => SortMode::YearOld,
            SortMode::YearOld => SortMode::Name,
            SortMode::Name => SortMode::Popular,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SortMode::Popular => "Popular",
            SortMode::Rating => "IMDb rating",
            SortMode::YearNew => "Year ↓",
            SortMode::YearOld => "Year ↑",
            SortMode::Name => "Name A–Z",
        }
    }
}

/// Filter state for one Discover screen visit.
#[derive(Debug, Clone, Default)]
pub struct DiscoverFilter {
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub search: String,
}

impl DiscoverFilter {
    /// Addon-protocol extra string ("genre=Action&search=x&skip=50").
    /// Anime mode pins genre=Animation on Cinemeta sources unless the
    /// user picked another genre. Year catalogs take the year as the
    /// genre extra (Cinemeta's actual protocol, verified live).
    pub fn extra_for(&self, source: &CatalogSource, mode: DiscoverMode, skip: usize) -> String {
        let mut parts: Vec<String> = Vec::new();
        if source.catalog_id == "year" {
            if let Some(y) = self.year {
                parts.push(format!("genre={y}"));
            }
        } else if let Some(g) = &self.genre {
            parts.push(format!("genre={}", pct(g)));
        } else if mode == DiscoverMode::Anime && source.base == CINEMETA {
            parts.push("genre=Animation".to_string());
        }
        if source.supports_search && !self.search.trim().is_empty() {
            parts.push(format!("search={}", pct(self.search.trim())));
        }
        if source.supports_skip && skip > 0 {
            parts.push(format!("skip={skip}"));
        }
        parts.join("&")
    }
}

pub fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn year_of(m: &Meta) -> u32 {
    m.year_label()
        .and_then(|y| y.get(..4))
        .and_then(|y| y.parse().ok())
        .unwrap_or(0)
}

fn rating_of(m: &Meta) -> f64 {
    m.imdb_rating
        .as_deref()
        .and_then(|r| r.parse().ok())
        .unwrap_or(0.0)
}

/// Local refinement: year + search-within filters the server did not
/// apply, then the chosen sort. Popular keeps server order.
pub fn refine(
    metas: Vec<Meta>,
    filter: &DiscoverFilter,
    sort: SortMode,
    server_searched: bool,
) -> Vec<Meta> {
    let q = filter.search.trim().to_lowercase();
    let mut out: Vec<Meta> = metas
        .into_iter()
        .filter(|m| match filter.year {
            Some(y) => year_of(m) == y,
            None => true,
        })
        .filter(|m| server_searched || q.is_empty() || m.name.to_lowercase().contains(&q))
        .collect();
    match sort {
        SortMode::Popular => {}
        SortMode::Rating => out.sort_by(|a, b| rating_of(b).partial_cmp(&rating_of(a)).unwrap()),
        SortMode::YearNew => out.sort_by_key(|m| std::cmp::Reverse(year_of(m))),
        SortMode::YearOld => out.sort_by_key(|m| year_of(m)),
        SortMode::Name => out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
    }
    out
}

/// Merge pages, de-duplicating by id (skip pages can overlap).
pub fn merge_pages(existing: &mut Vec<Meta>, page: Vec<Meta>) -> usize {
    let mut added = 0;
    for m in page {
        if !existing.iter().any(|e| e.id == m.id) {
            existing.push(m);
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addons::{AddonSource, InstalledAddon};

    fn meta(id: &str, name: &str, year: &str, rating: &str) -> Meta {
        Meta {
            id: id.into(),
            name: name.into(),
            year: Some(year.into()),
            imdb_rating: Some(rating.into()),
            ..Default::default()
        }
    }

    #[test]
    fn anime_sources_pin_animation_genre() {
        let addons = Addons::default();
        let src = sources_for(DiscoverMode::Anime, &addons);
        assert_eq!(src.len(), 2);
        let f = DiscoverFilter::default();
        assert_eq!(
            f.extra_for(&src[0], DiscoverMode::Anime, 0),
            "genre=Animation"
        );
        assert_eq!(
            f.extra_for(&src[0], DiscoverMode::Anime, 50),
            "genre=Animation&skip=50"
        );
    }

    #[test]
    fn catalogue_sources_and_year_extra() {
        let addons = Addons::default();
        let src = sources_for(DiscoverMode::Catalogue, &addons);
        assert_eq!(src.len(), 6);
        let year_src = src.iter().find(|s| s.catalog_id == "year").unwrap();
        let f = DiscoverFilter {
            year: Some(2024),
            ..Default::default()
        };
        assert_eq!(
            f.extra_for(year_src, DiscoverMode::Catalogue, 0),
            "genre=2024"
        );
        let f2 = DiscoverFilter {
            genre: Some("Sci-Fi".into()),
            search: "dune part".into(),
            ..Default::default()
        };
        assert_eq!(
            f2.extra_for(&src[0], DiscoverMode::Catalogue, 0),
            "genre=Sci-Fi&search=dune%20part"
        );
    }

    #[test]
    fn addon_catalogs_join_and_anime_detected() {
        let addon = InstalledAddon::from_descriptor(
            serde_json::json!({
                "transportUrl": "https://example.com/manifest.json",
                "manifest": {"id": "x", "name": "Kitsu Anime", "version": "1",
                    "resources": ["catalog"], "types": ["anime"],
                    "catalogs": [
                        {"type": "anime", "id": "top", "name": "Top Anime",
                         "extra": [{"name": "genre", "options": ["Action"]}, {"name": "search"}]},
                        {"type": "movie", "id": "pop", "name": "Popular", "extra": []}
                    ]},
                "flags": {}
            }),
            AddonSource::Local,
        )
        .unwrap();
        let mut addons = Addons::default();
        addons.installed.push(addon);
        let anime = sources_for(DiscoverMode::Anime, &addons);
        assert!(anime.iter().any(|s| s.label.contains("Top Anime")));
        let cat = sources_for(DiscoverMode::Catalogue, &addons);
        assert!(cat.iter().any(|s| s.label.contains("Popular")));
        let top = anime
            .iter()
            .find(|s| s.label.contains("Top Anime"))
            .unwrap();
        assert!(top.supports_search);
        assert_eq!(top.genre_options, vec!["Action".to_string()]);
    }

    #[test]
    fn home_sources_skip_required_extras_cinemeta_and_cap() {
        let mk = |url: &str, manifest: serde_json::Value| {
            InstalledAddon::from_descriptor(
                serde_json::json!({"transportUrl": url, "manifest": manifest, "flags": {}}),
                AddonSource::Account,
            )
            .unwrap()
        };
        let mut addons = Addons::default();
        addons.installed.push(mk(
            "https://v3-cinemeta.strem.io/manifest.json",
            serde_json::json!({"id": "com.linvo.cinemeta", "name": "Cinemeta",
                "resources": ["catalog"], "types": ["movie"],
                "catalogs": [{"type": "movie", "id": "top", "name": "Popular"}]}),
        ));
        addons.installed.push(mk(
            "https://a.example/cfg/manifest.json?token=sekret",
            serde_json::json!({"id": "a", "name": "Addon A",
            "resources": ["catalog"], "types": ["movie", "anime"],
            "catalogs": [
                {"type": "movie", "id": "top", "name": "A Top",
                 "extraSupported": ["search", "skip"]},
                {"type": "anime", "id": "search", "name": "A Search",
                 "extra": [{"name": "search", "isRequired": true}]},
                {"type": "movie", "id": "top", "name": "A Top dupe"},
                {"type": "movie", "id": "genre", "name": "A Genre",
                 "extra": [{"name": "genre", "isRequired": true}]}
            ]}),
        ));
        addons.installed.push(mk(
            "https://b.example/manifest.json",
            serde_json::json!({"id": "b", "name": "Addon B",
                "resources": ["catalog"], "types": ["series"],
                "catalogs": [{"type": "series", "id": "new", "name": "B New"}]}),
        ));

        let rows = home_sources(&addons, HOME_ADDON_ROW_CAP);
        assert_eq!(
            rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
            ["Addon A · A Top", "Addon B · B New"]
        );
        // Config query preserved in the row base for fetch_catalog.
        assert_eq!(rows[0].base, "https://a.example/cfg?token=sekret");
        assert!(rows[0].supports_search && rows[0].supports_skip);

        let capped = home_sources(&addons, 1);
        assert_eq!(capped.len(), 1);
        assert!(home_sources(&addons, 0).is_empty());
        assert!(home_sources(&Addons::default(), HOME_ADDON_ROW_CAP).is_empty());
    }

    #[test]
    fn refine_filters_and_sorts() {
        let metas = vec![
            meta("tt1", "Beta", "2020", "7.0"),
            meta("tt2", "alpha", "2024", "9.0"),
            meta("tt3", "Alpine", "2024", "8.0"),
        ];
        let f = DiscoverFilter {
            year: Some(2024),
            search: "alp".into(),
            ..Default::default()
        };
        let out = refine(metas.clone(), &f, SortMode::Rating, false);
        assert_eq!(
            out.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["tt2", "tt3"]
        );
        let out = refine(metas, &DiscoverFilter::default(), SortMode::Name, false);
        assert_eq!(out[0].name, "alpha");
    }

    #[test]
    fn merge_pages_dedupes() {
        let mut v = vec![meta("tt1", "A", "2020", "7")];
        let added = merge_pages(
            &mut v,
            vec![meta("tt1", "A", "2020", "7"), meta("tt2", "B", "2021", "8")],
        );
        assert_eq!(added, 1);
        assert_eq!(v.len(), 2);
    }
}
