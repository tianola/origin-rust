//! Phase 3: For You (user's own TMDB key) + Trakt (user's own app).
//!
//! Nothing is bundled: no TMDB key, no Trakt client secret. The user
//! pastes their own credentials; they live DPAPI-protected and are
//! never logged (URLs carrying them are never printed). Without a key
//! the For You screen says so honestly and explains how to get one.

use serde::{Deserialize, Serialize};

use crate::addon::Meta;
use crate::session;

// ---- stored credentials (DPAPI) ------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServiceKeys {
    #[serde(default)]
    pub tmdb_key: String,
    #[serde(default)]
    pub trakt_client_id: String,
    #[serde(default)]
    pub trakt_client_secret: String,
    #[serde(default)]
    pub trakt_access_token: String,
    #[serde(default)]
    pub trakt_refresh_token: String,
}

impl ServiceKeys {
    pub fn load() -> ServiceKeys {
        session::load_protected("services.bin")
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = session::save_protected("services.bin", &bytes);
        }
    }
}

// ---- TMDB -----------------------------------------------------------------

/// Cinemeta genre name -> TMDB genre id (movie + tv where they differ,
/// the movie id is listed; tv mapping handled in tmdb_genre_id).
pub fn tmdb_genre_id(genre: &str, tv: bool) -> Option<u32> {
    Some(match (genre, tv) {
        ("Action", false) => 28,
        ("Action", true) => 10759,
        ("Adventure", false) => 12,
        ("Adventure", true) => 10759,
        ("Animation", _) => 16,
        ("Comedy", _) => 35,
        ("Crime", _) => 80,
        ("Documentary", _) => 99,
        ("Drama", _) => 18,
        ("Family", _) => 10751,
        ("Fantasy", false) => 14,
        ("Fantasy", true) => 10765,
        ("History", _) => 36,
        ("Horror", _) => 27,
        ("Mystery", _) => 9648,
        ("Romance", _) => 10749,
        ("Sci-Fi", false) => 878,
        ("Sci-Fi", true) => 10765,
        ("Thriller", _) => 53,
        ("War", false) => 10752,
        ("War", true) => 10768,
        ("Western", _) => 37,
        _ => return None,
    })
}

/// Top genres from (genre, weight) observations, heaviest first.
pub fn top_genres(observations: &[(String, f64)], limit: usize) -> Vec<String> {
    let mut totals: Vec<(String, f64)> = Vec::new();
    for (g, w) in observations {
        if tmdb_genre_id(g, false).is_none() && tmdb_genre_id(g, true).is_none() {
            continue;
        }
        match totals.iter_mut().find(|(name, _)| name == g) {
            Some(e) => e.1 += w,
            None => totals.push((g.clone(), *w)),
        }
    }
    totals.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    totals.into_iter().take(limit).map(|(g, _)| g).collect()
}

pub fn tmdb_discover_url(key: &str, tv: bool, genre_ids: &[u32]) -> String {
    let kind = if tv { "tv" } else { "movie" };
    let genres = genre_ids
        .iter()
        .map(|g| g.to_string())
        .collect::<Vec<_>>()
        .join("%7C"); // OR: any of the user's genres
    format!(
        "https://api.themoviedb.org/3/discover/{kind}?api_key={}&sort_by=popularity.desc&vote_count.gte=200&with_genres={genres}",
        crate::discover::pct(key.trim())
    )
}

pub fn tmdb_external_ids_url(key: &str, tv: bool, tmdb_id: &str) -> String {
    let kind = if tv { "tv" } else { "movie" };
    format!(
        "https://api.themoviedb.org/3/{kind}/{tmdb_id}/external_ids?api_key={}",
        crate::discover::pct(key.trim())
    )
}

/// Parse a TMDB discover page into card metas. Ids are `tmdb:movie:123`
/// until resolved to IMDb ids on click (external_ids), so detail +
/// stream addons work with the tt id they understand.
pub fn parse_tmdb_discover(json: &str, tv: bool) -> Result<Vec<Meta>, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "TMDB answered something unreadable".to_string())?;
    if let Some(msg) = v.get("status_message").and_then(|m| m.as_str()) {
        // e.g. invalid key (verified live: status_code 7, HTTP 401)
        return Err(format!("TMDB: {msg}"));
    }
    let rows = v
        .get("results")
        .and_then(|r| r.as_array())
        .ok_or_else(|| "TMDB: no results".to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let id = row.get("id").and_then(|i| i.as_i64()).unwrap_or(0);
        let name = row
            .get(if tv { "name" } else { "title" })
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        if id == 0 || name.is_empty() {
            continue;
        }
        let poster = row
            .get("poster_path")
            .and_then(|p| p.as_str())
            .map(|p| format!("https://image.tmdb.org/t/p/w500{p}"));
        let background = row
            .get("backdrop_path")
            .and_then(|p| p.as_str())
            .map(|p| format!("https://image.tmdb.org/t/p/w780{p}"));
        let year = row
            .get(if tv { "first_air_date" } else { "release_date" })
            .and_then(|d| d.as_str())
            .and_then(|d| d.get(..4))
            .map(|y| y.to_string());
        let rating = row
            .get("vote_average")
            .and_then(|r| r.as_f64())
            .map(|r| format!("{r:.1}"));
        out.push(Meta {
            id: format!("tmdb:{}:{id}", if tv { "tv" } else { "movie" }),
            type_: if tv { "series".into() } else { "movie".into() },
            name,
            poster,
            background,
            description: row
                .get("overview")
                .and_then(|o| o.as_str())
                .map(|s| s.to_string()),
            year,
            imdb_rating: rating,
            ..Default::default()
        });
    }
    Ok(out)
}

pub fn parse_tmdb_imdb_id(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.get("imdb_id")
        .and_then(|i| i.as_str())
        .filter(|s| s.starts_with("tt"))
        .map(|s| s.to_string())
}

// ---- Trakt ----------------------------------------------------------------

pub const TRAKT_API: &str = "https://api.trakt.tv";
pub const TRAKT_ACTIVATE: &str = "https://trakt.tv/activate";

#[derive(Debug, Clone, Deserialize)]
pub struct TraktDeviceCode {
    pub device_code: String,
    pub user_code: String,
    #[serde(default)]
    pub verification_url: String,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub interval: u64,
}

pub fn parse_trakt_device_code(status: u16, json: &str) -> Result<TraktDeviceCode, String> {
    if status == 401 || status == 403 {
        return Err(
            "Trakt rejected that client ID. Check the app you registered at trakt.tv/oauth/applications."
                .into(),
        );
    }
    serde_json::from_str(json).map_err(|_| format!("Trakt device flow failed (HTTP {status})"))
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct TraktTokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
}

/// Device-token poll outcome: pending is a normal state, not an error.
#[derive(Debug, PartialEq)]
pub enum TraktPoll {
    Pending,
    Denied,
    Expired,
    Tokens(TraktTokens),
}

pub fn parse_trakt_poll(status: u16, json: &str) -> TraktPoll {
    match status {
        200 => match serde_json::from_str::<TraktTokens>(json) {
            Ok(t) => TraktPoll::Tokens(t),
            Err(_) => TraktPoll::Pending,
        },
        400 => TraktPoll::Pending, // authorization_pending
        418 => TraktPoll::Denied,
        410 => TraktPoll::Expired,
        _ => TraktPoll::Pending,
    }
}

/// Scrobble payload for a movie or episode (progress 0..100).
pub fn scrobble_body(
    imdb_id: &str,
    season: Option<i64>,
    episode: Option<i64>,
    progress_pct: f64,
) -> serde_json::Value {
    let progress = progress_pct.clamp(0.0, 100.0);
    match (season, episode) {
        (Some(s), Some(e)) => serde_json::json!({
            "show": {"ids": {"imdb": imdb_id}},
            "episode": {"season": s, "number": e},
            "progress": progress,
        }),
        _ => serde_json::json!({
            "movie": {"ids": {"imdb": imdb_id}},
            "progress": progress,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn genre_mapping_and_top_genres() {
        assert_eq!(tmdb_genre_id("Sci-Fi", false), Some(878));
        assert_eq!(tmdb_genre_id("Sci-Fi", true), Some(10765));
        assert_eq!(tmdb_genre_id("Reality-TV", false), None);
        let obs = vec![
            ("Drama".to_string(), 2.0),
            ("Sci-Fi".to_string(), 3.0),
            ("Drama".to_string(), 2.0),
            ("Reality-TV".to_string(), 99.0),
        ];
        assert_eq!(
            top_genres(&obs, 2),
            vec!["Drama".to_string(), "Sci-Fi".to_string()]
        );
    }

    #[test]
    fn tmdb_discover_parse_and_invalid_key() {
        let ok = r#"{"results":[{"id":693134,"title":"Dune: Part Two","poster_path":"/p.jpg","backdrop_path":"/b.jpg","release_date":"2024-03-01","vote_average":8.16,"overview":"Paul."}]}"#;
        let metas = parse_tmdb_discover(ok, false).unwrap();
        assert_eq!(metas[0].id, "tmdb:movie:693134");
        assert_eq!(metas[0].year.as_deref(), Some("2024"));
        assert_eq!(
            metas[0].poster.as_deref(),
            Some("https://image.tmdb.org/t/p/w500/p.jpg")
        );
        // Exact shape verified live with an invalid key (HTTP 401).
        let bad = r#"{"status_code":7,"status_message":"Invalid API key: You must be granted a valid key.","success":false}"#;
        assert!(parse_tmdb_discover(bad, false)
            .unwrap_err()
            .contains("Invalid API key"));
        assert_eq!(
            parse_tmdb_imdb_id(r#"{"imdb_id":"tt15239678"}"#).as_deref(),
            Some("tt15239678")
        );
    }

    #[test]
    fn trakt_device_flow_parse() {
        let code = parse_trakt_device_code(
            200,
            r#"{"device_code":"dc","user_code":"ABCD1234","verification_url":"https://trakt.tv/activate","expires_in":600,"interval":5}"#,
        )
        .unwrap();
        assert_eq!(code.user_code, "ABCD1234");
        assert!(parse_trakt_device_code(401, "{}").is_err());
        assert_eq!(parse_trakt_poll(400, "{}"), TraktPoll::Pending);
        assert_eq!(parse_trakt_poll(418, "{}"), TraktPoll::Denied);
        match parse_trakt_poll(200, r#"{"access_token":"a","refresh_token":"r"}"#) {
            TraktPoll::Tokens(t) => assert_eq!(t.access_token, "a"),
            _ => panic!("expected tokens"),
        }
        let body = scrobble_body("tt0903747", Some(1), Some(1), 42.0);
        assert_eq!(body["episode"]["season"], 1);
        assert_eq!(body["progress"], 42.0);
    }
}
