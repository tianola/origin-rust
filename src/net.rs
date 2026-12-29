//! HTTP fetching (reqwest blocking + rustls) and the image pipeline.
//!
//! Catalogs are fetched on a background thread and delivered over a channel;
//! images likewise: download -> decode (image crate) -> downscale to the
//! size they will be drawn at -> RGBA bytes for the UI thread to upload.
//! Decoded source bytes are cached on disk so restarts are instant and the
//! screenshot mode is reproducible.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use crate::account::{self, ReqwestTransport, User};
use crate::addon;
use crate::addons;
use crate::library::{self, Library, LibraryItem};

pub const CINEMETA: &str = "https://v3-cinemeta.strem.io";
/// Official public stream-listing addon (provider Rent/Buy links).
pub const WATCHHUB: &str = "https://watchhub.strem.io";

pub enum NetEvent {
    Catalog {
        key: String,
        result: Result<Vec<addon::Meta>, String>,
    },
    Image {
        url: String,
        result: Result<DecodedImage, String>,
    },
    Search {
        query: String,
        result: Result<Vec<addon::Meta>, String>,
    },
    Meta {
        id: String,
        result: Result<addon::Meta, String>,
    },
    Streams {
        gen: u64,
        id: String,
        source: String,
        result: Result<Vec<addon::Stream>, String>,
    },
    Subtitles {
        gen: u64,
        source: String,
        result: Result<Vec<addon::Subtitle>, String>,
    },
    /// Sign-in finished (login + first sync). Bundle holds the authKey:
    /// never Debug-print it (manual impl below).
    SignIn {
        gen: u64,
        result: Result<SyncBundle, String>,
    },
    /// Session restore validation. Err((is_auth_failure, message)).
    Restore {
        gen: u64,
        result: Result<SyncBundle, (bool, String)>,
    },
    LibraryPush {
        gen: u64,
        result: Result<(), String>,
    },
    /// Account addon install/remove finished; Ok = fresh collection.
    AddonOp {
        gen: u64,
        result: Result<Vec<serde_json::Value>, String>,
    },
    /// Manifest fetched for a local install validation.
    ManifestFetch {
        gen: u64,
        transport_url: String,
        result: Result<serde_json::Value, String>,
    },
    /// Phase 2: torrent engine started a stream for the player.
    TorrentReady {
        gen: u64,
        result: Result<crate::torrent::TorrentStartOutcome, String>,
    },
    /// Phase 2: torrent added for a download item.
    DownloadTorrentReady {
        id: String,
        result: Result<crate::torrent::TorrentStartOutcome, String>,
    },
    /// Phase 2: direct HTTP download worker finished/paused/failed.
    DirectDownloadDone {
        id: String,
        outcome: crate::downloads::DirectOutcome,
    },
    /// Phase 2: DLNA discovery finished.
    CastDevices {
        gen: u64,
        devices: Vec<crate::cast::CastDevice>,
    },
    CastResult {
        gen: u64,
        result: Result<String, String>,
    },
    /// Phase 2: full meta fetched for a hover preview.
    PreviewMeta {
        id: String,
        result: Result<addon::Meta, String>,
    },
    /// Phase 3: Anime/Catalogue page.
    Discover {
        gen: u64,
        append: bool,
        result: Result<Vec<addon::Meta>, String>,
    },
    /// Phase 3: Live TV channels + EPG loaded.
    LiveTv {
        gen: u64,
        result: Result<(Vec<crate::livetv::Channel>, crate::livetv::Epg, String), String>,
    },
    /// Phase 3: For You recommendations (user's TMDB key).
    ForYou {
        gen: u64,
        result: Result<Vec<addon::Meta>, String>,
    },
    /// Phase 3: TMDB id resolved to IMDb id for detail/picker.
    TmdbResolved {
        meta: addon::Meta,
        imdb_id: Option<String>,
    },
    /// Phase 3: Trakt device code issued (user approves in browser).
    TraktCode {
        gen: u64,
        result: Result<crate::recommendations::TraktDeviceCode, String>,
    },
    /// Phase 3: Trakt device poll outcome.
    TraktPoll {
        gen: u64,
        outcome: crate::recommendations::TraktPoll,
    },
    /// GitHub release check.
    UpdateCheck {
        result: Result<crate::update::UpdateInfo, String>,
    },
    /// Update asset downloaded + SHA-256 verified + staged.
    UpdateDownloaded {
        result: Result<crate::update::StagedUpdate, String>,
    },
}

impl std::fmt::Debug for NetEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Variant name only: payloads can carry authKeys, transportUrls
        // and personal library data — none of it belongs in a log.
        let name = match self {
            NetEvent::Catalog { .. } => "Catalog",
            NetEvent::Image { .. } => "Image",
            NetEvent::Search { .. } => "Search",
            NetEvent::Meta { .. } => "Meta",
            NetEvent::Streams { .. } => "Streams",
            NetEvent::Subtitles { .. } => "Subtitles",
            NetEvent::SignIn { .. } => "SignIn",
            NetEvent::Restore { .. } => "Restore",
            NetEvent::LibraryPush { .. } => "LibraryPush",
            NetEvent::AddonOp { .. } => "AddonOp",
            NetEvent::ManifestFetch { .. } => "ManifestFetch",
            NetEvent::TorrentReady { .. } => "TorrentReady",
            NetEvent::DownloadTorrentReady { .. } => "DownloadTorrentReady",
            NetEvent::DirectDownloadDone { .. } => "DirectDownloadDone",
            NetEvent::CastDevices { .. } => "CastDevices",
            NetEvent::CastResult { .. } => "CastResult",
            NetEvent::PreviewMeta { .. } => "PreviewMeta",
            NetEvent::Discover { .. } => "Discover",
            NetEvent::LiveTv { .. } => "LiveTv",
            NetEvent::ForYou { .. } => "ForYou",
            NetEvent::TmdbResolved { .. } => "TmdbResolved",
            NetEvent::TraktCode { .. } => "TraktCode",
            NetEvent::TraktPoll { .. } => "TraktPoll",
            NetEvent::UpdateCheck { .. } => "UpdateCheck",
            NetEvent::UpdateDownloaded { .. } => "UpdateDownloaded",
        };
        write!(f, "NetEvent::{name}")
    }
}

/// Result of login/restore + first sync, handed to the UI thread.
pub struct SyncBundle {
    pub auth_key: String,
    pub user: User,
    /// None when the addon pull failed (keep local list, retry later).
    pub descriptors: Option<Vec<serde_json::Value>>,
    /// Merged library items (raw JSON, unknown fields preserved).
    pub library_items: Vec<serde_json::Value>,
    /// Honest note when part of the sync failed but sign-in worked.
    pub sync_note: Option<String>,
}

#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Install the ring rustls provider once (reqwest is built with
/// rustls-no-provider; aws-lc-rs does not cross-compile cleanly to
/// windows-gnu). The torrent engine's internal reqwest client relies
/// on this too.
pub fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub fn client() -> reqwest::blocking::Client {
    install_crypto_provider();
    reqwest::blocking::Client::builder()
        .user_agent(concat!("origin-rust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .expect("reqwest client")
}

fn cache_dir() -> PathBuf {
    let base = std::env::var_os("ORIGIN_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            #[cfg(windows)]
            {
                std::env::var_os("LOCALAPPDATA")
                    .map(|p| PathBuf::from(p).join("OriginRust").join("cache"))
            }
            #[cfg(not(windows))]
            {
                std::env::var_os("XDG_CACHE_HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
                    .map(|p| p.join("origin-rust"))
            }
        })
        .unwrap_or_else(|| PathBuf::from(".origin-cache"));
    let dir = base.join("images");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn cache_path(url: &str) -> PathBuf {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    cache_dir().join(format!("{:016x}.bin", h.finish()))
}

/// Fetch a catalog on a background thread. `key` identifies the row.
pub fn fetch_catalog(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    key: &str,
    addon_base: &str,
    type_: &str,
    catalog_id: &str,
) {
    let key = key.to_string();
    let url = addon::catalog_url(addon_base, type_, catalog_id, None);
    std::thread::spawn(move || {
        let result = (|| -> Result<Vec<addon::Meta>, String> {
            let text = client
                .get(&url)
                .send()
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .text()
                .map_err(|e| e.to_string())?;
            Ok(addon::CatalogResponse::parse(&text)
                .map_err(|e| e.to_string())?
                .metas)
        })();
        let _ = tx.send(NetEvent::Catalog { key, result });
    });
}

/// Fetch + decode an image on a background thread. `max_dim` caps the longer
/// side after decode (backdrops 1600, cards 720, posters 540, logos 900).
pub fn fetch_image(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    url: &str,
    max_dim: u32,
) {
    let url = url.to_string();
    std::thread::spawn(move || {
        let result = fetch_image_blocking(&client, &url, max_dim);
        let _ = tx.send(NetEvent::Image { url, result });
    });
}

fn fetch_image_blocking(
    client: &reqwest::blocking::Client,
    url: &str,
    max_dim: u32,
) -> Result<DecodedImage, String> {
    let path = cache_path(url);
    let bytes = match std::fs::read(&path) {
        Ok(b) if b.len() > 1024 => b,
        _ => {
            let b = client
                .get(url)
                .send()
                .map_err(|e| e.to_string())?
                .error_for_status()
                .map_err(|e| e.to_string())?
                .bytes()
                .map_err(|e| e.to_string())?
                .to_vec();
            let _ = std::fs::write(&path, &b);
            b
        }
    };
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > max_dim {
        img.resize(max_dim, max_dim, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(DecodedImage {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

pub type NetReceiver = Receiver<NetEvent>;

fn get_text(client: &reqwest::blocking::Client, url: &str) -> Result<String, String> {
    get_text_timeout(client, url, Duration::from_secs(20))
}

fn get_text_timeout(
    client: &reqwest::blocking::Client,
    url: &str,
    timeout: Duration,
) -> Result<String, String> {
    client
        .get(url)
        .timeout(timeout)
        .send()
        .map_err(|e| friendly(&e))?
        .error_for_status()
        .map_err(|e| friendly(&e))?
        .text()
        .map_err(|e| friendly(&e))
}

pub fn friendly_error(e: &reqwest::Error) -> String {
    friendly(e)
}

fn friendly(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out — check your connection".into()
    } else if e.is_connect() {
        "no connection".into()
    } else if let Some(status) = e.status() {
        format!("server answered {status}")
    } else {
        // Not e.to_string(): reqwest errors can embed the request URL,
        // and addon URLs may carry config secrets.
        "request failed".into()
    }
}

fn pct(s: &str) -> String {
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

/// Cinemeta as a search source (movie + series `top` catalogs).
/// Callers pass this alongside `Addons::search_sources()` so search
/// works signed-out too; if Cinemeta is also in the account
/// collection the duplicate catalogs are de-duped, never queried
/// twice.
pub fn cinemeta_search_source() -> addons::SearchSource {
    let catalog = |type_: &str| addon::CatalogDef {
        id: "top".to_string(),
        type_: type_.to_string(),
        name: "Popular".to_string(),
        extra: vec![addon::CatalogExtra {
            name: "search".to_string(),
            options: Vec::new(),
            is_required: false,
        }],
        extra_supported: Vec::new(),
    };
    addons::SearchSource {
        base: CINEMETA.to_string(),
        name: "Cinemeta".to_string(),
        catalogs: vec![catalog("movie"), catalog("series")],
    }
}

/// Cinemeta as a meta source (the universal fallback).
pub fn cinemeta_meta_source() -> addons::MetaSource {
    addons::MetaSource {
        base: CINEMETA.to_string(),
        name: "Cinemeta".to_string(),
    }
}

/// Merge ordered search batches, de-duping by (type, id); first
/// occurrence wins, so earlier sources keep their ranking.
fn merge_search_batches(batches: Vec<Vec<addon::Meta>>) -> Vec<addon::Meta> {
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for batch in batches {
        for meta in batch {
            if seen.insert((meta.type_.clone(), meta.id.clone())) {
                out.push(meta);
            }
        }
    }
    out
}

/// Search every searchable catalog of every given addon, in
/// parallel (one thread per catalog, 8s per request, 10s overall
/// deadline), merged in source order and de-duped by (type, id).
/// A broken/slow addon is skipped and named in the returned notes
/// (addon name + friendly error, never its URL); it never fails the
/// whole search. Caps: 40 catalogs queried, 100 metas per catalog.
pub fn search_addons_blocking(
    client: &reqwest::blocking::Client,
    query: &str,
    sources: &[addons::SearchSource],
) -> (Vec<addon::Meta>, Vec<String>) {
    // Build jobs in source order, de-duped by (base, type, catalog)
    // so Cinemeta passed twice (account + caller) queries once.
    struct Job {
        order: usize,
        name: String,
        type_: String,
        url: String,
    }
    let mut jobs: Vec<Job> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String, String)> =
        std::collections::HashSet::new();
    for source in sources {
        for catalog in &source.catalogs {
            if jobs.len() >= 40 {
                break;
            }
            let key = (
                source.base.clone(),
                catalog.type_.clone(),
                catalog.id.clone(),
            );
            if !seen.insert(key) {
                continue;
            }
            jobs.push(Job {
                order: jobs.len(),
                name: source.name.clone(),
                type_: catalog.type_.clone(),
                url: addon::catalog_url(
                    &source.base,
                    &catalog.type_,
                    &catalog.id,
                    Some(&format!("search={}", pct(query))),
                ),
            });
        }
    }
    if jobs.is_empty() {
        return (Vec::new(), vec!["no addon can search".to_string()]);
    }

    let (job_tx, job_rx) =
        std::sync::mpsc::channel::<(usize, String, Result<Vec<addon::Meta>, String>)>();
    for job in jobs {
        let client = client.clone();
        let job_tx = job_tx.clone();
        std::thread::spawn(move || {
            let result = get_text_timeout(&client, &job.url, Duration::from_secs(8))
                .and_then(|t| {
                    addon::CatalogResponse::parse(&t)
                        .map(|r| r.metas)
                        .map_err(|_| "unreadable answer".to_string())
                })
                .map(|mut metas| {
                    metas.truncate(100);
                    for meta in &mut metas {
                        if meta.type_.trim().is_empty() {
                            meta.type_ = job.type_.clone();
                        }
                    }
                    metas
                });
            let _ = job_tx.send((job.order, job.name, result));
        });
    }
    drop(job_tx);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut batches: Vec<(usize, Vec<addon::Meta>)> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match job_rx.recv_timeout(remaining) {
            Ok((order, _name, Ok(metas))) => batches.push((order, metas)),
            Ok((_order, name, Err(e))) => {
                let note = format!("{name}: {e}");
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
            Err(_) => break, // deadline or all workers done
        }
    }
    batches.sort_by_key(|(order, _)| *order);
    let metas = merge_search_batches(batches.into_iter().map(|(_, m)| m).collect());
    (metas, notes)
}

/// Search all given addon sources (see `search_addons_blocking`).
/// Sends the usual `NetEvent::Search`; Err only when nothing came
/// back and at least one addon failed (notes joined). Partial
/// failures are logged by addon name, never by URL.
pub fn fetch_search_addons(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    query: String,
    sources: Vec<addons::SearchSource>,
) {
    std::thread::spawn(move || {
        let (metas, notes) = search_addons_blocking(&client, &query, &sources);
        for note in &notes {
            eprintln!("[origin] search skipped {note}");
        }
        let result = if metas.is_empty() && !notes.is_empty() {
            Err(notes.join("; "))
        } else {
            Ok(metas)
        };
        let _ = tx.send(NetEvent::Search { query, result });
    });
}

/// Search Cinemeta movies + series only (signed-out / legacy path).
/// Prefer `fetch_search_addons` with the account's sources.
pub fn fetch_search(client: reqwest::blocking::Client, tx: Sender<NetEvent>, query: String) {
    fetch_search_addons(client, tx, query, vec![cinemeta_search_source()]);
}

/// Full meta from ordered sources: try each addon in order (5s
/// each), first usable answer wins; broken/slow/empty answers are
/// skipped. Err joins every source's failure note by name.
pub fn meta_from_blocking(
    client: &reqwest::blocking::Client,
    type_: &str,
    id: &str,
    sources: &[addons::MetaSource],
) -> Result<addon::Meta, String> {
    if sources.is_empty() {
        return Err("no addon serves meta for this title".to_string());
    }
    let mut notes: Vec<String> = Vec::new();
    for source in sources {
        let url = addon::meta_url(&source.base, type_, id);
        let result = get_text_timeout(client, &url, Duration::from_secs(5))
            .and_then(|t| {
                addon::MetaResponse::parse(&t)
                    .map(|r| r.meta)
                    .map_err(|_| "unreadable answer".to_string())
            })
            .and_then(|mut meta| {
                if meta.id.trim().is_empty() {
                    Err("empty meta".to_string())
                } else {
                    if meta.type_.trim().is_empty() {
                        meta.type_ = type_.to_string();
                    }
                    Ok(meta)
                }
            });
        match result {
            Ok(meta) => return Ok(meta),
            Err(e) => notes.push(format!("{}: {e}", source.name)),
        }
    }
    Err(notes.join("; "))
}

/// Append the Cinemeta fallback unless already present.
fn with_cinemeta_fallback(mut sources: Vec<addons::MetaSource>) -> Vec<addons::MetaSource> {
    if !sources.iter().any(|s| s.base == CINEMETA) {
        sources.push(cinemeta_meta_source());
    }
    sources
}

/// Full meta (episodes for series) from the account's meta addons
/// in installed order, Cinemeta last. `sources` comes from
/// `Addons::meta_sources(type, id)`.
pub fn fetch_meta_from(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
    sources: Vec<addons::MetaSource>,
) {
    std::thread::spawn(move || {
        let sources = with_cinemeta_fallback(sources);
        let result = meta_from_blocking(&client, &type_, &id, &sources);
        let _ = tx.send(NetEvent::Meta { id, result });
    });
}

/// Full meta from Cinemeta only (signed-out / legacy path).
pub fn fetch_meta(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
) {
    fetch_meta_from(client, tx, type_, id, Vec::new());
}

/// Hover-preview meta from the account's meta addons, Cinemeta last
/// (trailerStreams live in full meta, not catalog entries).
pub fn fetch_preview_meta_from(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
    sources: Vec<addons::MetaSource>,
) {
    std::thread::spawn(move || {
        let sources = with_cinemeta_fallback(sources);
        let result = meta_from_blocking(&client, &type_, &id, &sources);
        let _ = tx.send(NetEvent::PreviewMeta { id, result });
    });
}

/// Hover-preview meta from Cinemeta only (signed-out / legacy path).
pub fn fetch_preview_meta(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
) {
    fetch_preview_meta_from(client, tx, type_, id, Vec::new());
}

/// Stream list from one addon base for a movie/episode id.
/// Per-addon timeout: one slow addon must not hold the picker
/// hostage — but aggregators (AIOStreams-style) fan out to many
/// scrapers/debrid services and routinely need well over 8s for a
/// first answer, while meta addons answer in well under a second.
/// At 8s the aggregator timed out and looked "not loaded" next to
/// the fast metadata addon. 25s, in parallel with every other
/// addon, with the picker showing it as pending meanwhile.
pub fn streams_blocking(
    client: &reqwest::blocking::Client,
    base: &str,
    type_: &str,
    id: &str,
) -> Result<Vec<addon::Stream>, String> {
    let url = addon::stream_url(base, type_, id);
    get_text_timeout(client, &url, Duration::from_secs(25))
        .and_then(|t| addon::StreamResponse::parse(&t).map_err(|_| "bad stream answer".to_string()))
        .map(|r| r.streams)
}

pub fn fetch_streams(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    base: String,
    source: String,
    type_: String,
    id: String,
) {
    std::thread::spawn(move || {
        let result = streams_blocking(&client, &base, &type_, &id);
        let _ = tx.send(NetEvent::Streams {
            gen,
            id,
            source,
            result,
        });
    });
}

/// Subtitle list from one subtitle addon for a movie/episode id.
pub fn fetch_subtitles(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    base: String,
    source: String,
    type_: String,
    id: String,
) {
    std::thread::spawn(move || {
        let url = addon::subtitles_url(&base, &type_, &id);
        let result = get_text_timeout(&client, &url, Duration::from_secs(8))
            .and_then(|t| {
                addon::SubtitlesResponse::parse(&t).map_err(|_| "bad subtitles answer".to_string())
            })
            .map(|r| r.subtitles);
        let _ = tx.send(NetEvent::Subtitles {
            gen,
            source,
            result,
        });
    });
}

/// Fetch a manifest for install validation (raw JSON preserved).
pub fn fetch_manifest(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    transport_url: String,
) {
    std::thread::spawn(move || {
        let result =
            get_text_timeout(&client, &transport_url, Duration::from_secs(10)).and_then(|t| {
                serde_json::from_str::<serde_json::Value>(&t)
                    .map_err(|_| "that URL did not return a JSON manifest".to_string())
            });
        let _ = tx.send(NetEvent::ManifestFetch {
            gen,
            transport_url,
            result,
        });
    });
}

// ---- account workers (serialised by generation in the UI) ----

/// After auth succeeds: pull addons, pull library (meta diff), merge
/// last-writer-wins, push local-newer with read-back verification.
/// Partial failures keep sign-in and report an honest note; local
/// state is never wiped by a failed pull.
fn sync_after_auth(
    transport: &ReqwestTransport,
    auth_key: String,
    user: User,
    local_items: Vec<serde_json::Value>,
    local_owner: Option<String>,
) -> SyncBundle {
    // A different account's local library must never merge into this
    // one. Signed-out local items (owner None) merge and sync up.
    let local_items = match &local_owner {
        Some(owner) if *owner != user.id => Vec::new(),
        _ => local_items,
    };
    let mut notes: Vec<String> = Vec::new();
    let descriptors = match addons::addon_collection_get(transport, &auth_key) {
        Ok(d) => Some(d),
        Err(e) => {
            notes.push(format!("addons could not sync ({})", e.user_message()));
            None
        }
    };
    let mut lib = Library {
        owner: Some(user.id.clone()),
        items: local_items
            .into_iter()
            .map(|raw| LibraryItem { raw })
            .collect(),
    };
    match library::datastore_meta(transport, &auth_key) {
        Ok(remote_meta) => {
            let want: Vec<String> = remote_meta
                .iter()
                .filter(|(id, remote_ms)| {
                    lib.get(id)
                        .map(|i| i.mtime_ms() < *remote_ms)
                        .unwrap_or(true)
                })
                .map(|(id, _)| id.clone())
                .collect();
            // Chunked get (large libraries stay polite).
            for chunk in want.chunks(200) {
                match library::datastore_get(transport, &auth_key, chunk) {
                    Ok(items) => {
                        lib.merge_remote(items);
                    }
                    Err(e) => notes.push(format!("library pull incomplete ({})", e.user_message())),
                }
            }
            let push = lib.items_to_push(&remote_meta);
            if !push.is_empty() {
                if let Err(e) = library::datastore_put_verified(transport, &auth_key, &push) {
                    notes.push(format!("library push not verified ({})", e.user_message()));
                }
            }
        }
        Err(e) => notes.push(format!("library could not sync ({})", e.user_message())),
    }
    SyncBundle {
        auth_key,
        user,
        descriptors,
        library_items: lib.items.into_iter().map(|i| i.raw).collect(),
        sync_note: if notes.is_empty() {
            None
        } else {
            Some(notes.join("; "))
        },
    }
}

pub fn sign_in(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    email: String,
    password: String,
    local_items: Vec<serde_json::Value>,
    local_owner: Option<String>,
) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let result = account::login(&transport, &email, &password)
            .map(|(auth_key, user)| {
                sync_after_auth(&transport, auth_key, user, local_items, local_owner)
            })
            .map_err(|e| e.user_message());
        let _ = tx.send(NetEvent::SignIn { gen, result });
    });
}

pub fn restore_session(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    auth_key: String,
    local_items: Vec<serde_json::Value>,
    local_owner: Option<String>,
) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let result = account::get_user(&transport, &auth_key)
            .map(|user| sync_after_auth(&transport, auth_key, user, local_items, local_owner))
            .map_err(|e| (e.is_auth_failure(), e.user_message()));
        let _ = tx.send(NetEvent::Restore { gen, result });
    });
}

pub fn push_library(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    auth_key: String,
    changes: Vec<serde_json::Value>,
) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let result = library::datastore_put_verified(&transport, &auth_key, &changes)
            .map_err(|e| e.user_message());
        let _ = tx.send(NetEvent::LibraryPush { gen, result });
    });
}

pub fn addon_account_install(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    auth_key: String,
    descriptor: serde_json::Value,
) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let result = addons::account_install(&transport, &auth_key, descriptor)
            .map_err(|e| e.user_message());
        let _ = tx.send(NetEvent::AddonOp { gen, result });
    });
}

pub fn addon_account_remove(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    auth_key: String,
    transport_url: String,
) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let result = addons::account_remove(&transport, &auth_key, &transport_url)
            .map_err(|e| e.user_message());
        let _ = tx.send(NetEvent::AddonOp { gen, result });
    });
}

/// Best-effort server logout; local sign-out happens regardless.
pub fn logout(client: reqwest::blocking::Client, auth_key: String) {
    std::thread::spawn(move || {
        let transport = ReqwestTransport { client };
        let _ = account::logout(&transport, &auth_key);
    });
}

// ---- Phase 3/4 workers ---------------------------------------------------
// Error strings never embed request URLs: Live TV / TMDB / Trakt URLs
// can carry the user's credentials.

/// One Discover page (Anime/Catalogue) from a catalog source + extra.
pub fn fetch_discover(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    append: bool,
    base: String,
    type_: String,
    catalog_id: String,
    extra: String,
) {
    std::thread::spawn(move || {
        let url = addon::catalog_url(
            &base,
            &type_,
            &catalog_id,
            if extra.is_empty() {
                None
            } else {
                Some(extra.as_str())
            },
        );
        let result = get_text_timeout(&client, &url, Duration::from_secs(15)).and_then(|t| {
            addon::CatalogResponse::parse(&t)
                .map(|r| r.metas)
                .map_err(|_| "that catalog answered something unreadable".to_string())
        });
        let _ = tx.send(NetEvent::Discover {
            gen,
            append,
            result,
        });
    });
}

fn get_bytes(client: &reqwest::blocking::Client, url: &str, secs: u64) -> Result<Vec<u8>, String> {
    client
        .get(url)
        .timeout(Duration::from_secs(secs))
        .send()
        .map_err(|e| friendly(&e))?
        .error_for_status()
        .map_err(|e| friendly(&e))?
        .bytes()
        .map(|b| b.to_vec())
        .map_err(|e| friendly(&e))
}

/// Load all configured Live TV sources (M3U URL/file, Xtream) + EPG.
/// One bad source is reported in the note, the rest still load.
pub fn fetch_livetv(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    config: crate::livetv::TvConfig,
) {
    std::thread::spawn(move || {
        use crate::livetv;
        let result = (|| -> Result<(Vec<livetv::Channel>, livetv::Epg, String), String> {
            let mut channels: Vec<livetv::Channel> = Vec::new();
            let mut epg = livetv::Epg::default();
            let mut notes: Vec<String> = Vec::new();
            for source in &config.sources {
                match source.kind.as_str() {
                    "m3u-file" => match std::fs::read_to_string(&source.location) {
                        Ok(text) => {
                            let playlist = livetv::parse_m3u(&text);
                            channels.extend(playlist.channels);
                        }
                        Err(_) => notes.push(format!("could not read {}", source.label())),
                    },
                    "xtream" => {
                        let cats = get_text_timeout(
                            &client,
                            &livetv::xtream_api_url(
                                &source.location,
                                &source.username,
                                &source.password,
                                "get_live_categories",
                            ),
                            Duration::from_secs(20),
                        )
                        .and_then(|t| livetv::parse_xtream_categories(&t))
                        .unwrap_or_default();
                        match get_text_timeout(
                            &client,
                            &livetv::xtream_api_url(
                                &source.location,
                                &source.username,
                                &source.password,
                                "get_live_streams",
                            ),
                            Duration::from_secs(30),
                        )
                        .and_then(|t| {
                            livetv::parse_xtream_streams(
                                &t,
                                &source.location,
                                &source.username,
                                &source.password,
                                &cats,
                            )
                        }) {
                            Ok(list) => channels.extend(list),
                            Err(e) => notes.push(format!("{}: {e}", source.label())),
                        }
                    }
                    _ => match get_bytes(&client, &source.location, 30) {
                        Ok(bytes) => {
                            let text = String::from_utf8_lossy(&bytes);
                            let playlist = livetv::parse_m3u(&text);
                            if epg.programmes.is_empty() {
                                if let Some(epg_url) = &playlist.epg_url {
                                    if let Ok(epg_bytes) = get_bytes(&client, epg_url, 30) {
                                        let plain = livetv::maybe_gunzip(&epg_bytes);
                                        epg = livetv::parse_xmltv(&String::from_utf8_lossy(&plain));
                                    }
                                }
                            }
                            channels.extend(playlist.channels);
                        }
                        Err(e) => notes.push(format!("{}: {e}", source.label())),
                    },
                }
                // Explicit EPG URL (or Xtream xmltv.php) wins when set.
                let epg_url = if !source.epg_url.is_empty() {
                    Some(source.epg_url.clone())
                } else if source.kind == "xtream" {
                    Some(livetv::xtream_epg_url(
                        &source.location,
                        &source.username,
                        &source.password,
                    ))
                } else {
                    None
                };
                if let Some(url) = epg_url {
                    if let Ok(bytes) = get_bytes(&client, &url, 30) {
                        let plain = livetv::maybe_gunzip(&bytes);
                        let parsed = livetv::parse_xmltv(&String::from_utf8_lossy(&plain));
                        if !parsed.programmes.is_empty() {
                            epg = parsed;
                        }
                    }
                }
            }
            if channels.is_empty() && !notes.is_empty() {
                return Err(notes.join("; "));
            }
            Ok((channels, epg, notes.join("; ")))
        })();
        let _ = tx.send(NetEvent::LiveTv { gen, result });
    });
}

/// For You: TMDB discover (movie + tv) for the user's top genres.
pub fn fetch_for_you(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    key: String,
    genres: Vec<String>,
) {
    std::thread::spawn(move || {
        use crate::recommendations as rec;
        let mut metas: Vec<addon::Meta> = Vec::new();
        let mut last_err: Option<String> = None;
        for tv in [false, true] {
            let ids: Vec<u32> = genres
                .iter()
                .filter_map(|g| rec::tmdb_genre_id(g, tv))
                .collect();
            let url = rec::tmdb_discover_url(&key, tv, &ids);
            match get_text_timeout(&client, &url, Duration::from_secs(15))
                .and_then(|t| rec::parse_tmdb_discover(&t, tv))
            {
                Ok(list) => metas.extend(list),
                Err(e) => last_err = Some(e),
            }
        }
        // Interleave movie/tv by rating so the grid mixes both.
        metas.sort_by(|a, b| {
            let ra = a
                .imdb_rating
                .as_deref()
                .and_then(|r| r.parse::<f64>().ok())
                .unwrap_or(0.0);
            let rb = b
                .imdb_rating
                .as_deref()
                .and_then(|r| r.parse::<f64>().ok())
                .unwrap_or(0.0);
            rb.partial_cmp(&ra).unwrap()
        });
        let result = if metas.is_empty() {
            Err(last_err.unwrap_or_else(|| "TMDB returned nothing".into()))
        } else {
            Ok(metas)
        };
        let _ = tx.send(NetEvent::ForYou { gen, result });
    });
}

/// Resolve a tmdb:movie:123 meta to its IMDb id (detail/picker need tt).
pub fn resolve_tmdb(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    key: String,
    meta: addon::Meta,
) {
    std::thread::spawn(move || {
        use crate::recommendations as rec;
        let parts: Vec<&str> = meta.id.split(':').collect();
        let imdb_id = if parts.len() == 3 {
            let tv = parts[1] == "tv";
            let url = rec::tmdb_external_ids_url(&key, tv, parts[2]);
            get_text_timeout(&client, &url, Duration::from_secs(15))
                .ok()
                .and_then(|t| rec::parse_tmdb_imdb_id(&t))
        } else {
            None
        };
        let _ = tx.send(NetEvent::TmdbResolved { meta, imdb_id });
    });
}

fn trakt_post(
    client: &reqwest::blocking::Client,
    path: &str,
    client_id: &str,
    body: serde_json::Value,
    bearer: Option<&str>,
) -> Result<(u16, String), String> {
    let mut req = client
        .post(format!("{}{path}", crate::recommendations::TRAKT_API))
        .header("Content-Type", "application/json")
        .header("trakt-api-version", "2")
        .header("trakt-api-key", client_id)
        .timeout(Duration::from_secs(15))
        .json(&body);
    if let Some(token) = bearer {
        req = req.header("Authorization", format!("Bearer {token}"));
    }
    let resp = req.send().map_err(|e| friendly(&e))?;
    let status = resp.status().as_u16();
    let text = resp.text().map_err(|e| friendly(&e))?;
    Ok((status, text))
}

/// Trakt OAuth device flow step 1: request a device/user code.
pub fn trakt_device_code(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    client_id: String,
) {
    std::thread::spawn(move || {
        let result = trakt_post(
            &client,
            "/oauth/device/code",
            &client_id,
            serde_json::json!({"client_id": client_id}),
            None,
        )
        .and_then(|(status, text)| crate::recommendations::parse_trakt_device_code(status, &text));
        let _ = tx.send(NetEvent::TraktCode { gen, result });
    });
}

/// Trakt OAuth device flow step 2: poll once for tokens.
pub fn trakt_poll(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    gen: u64,
    client_id: String,
    client_secret: String,
    device_code: String,
) {
    std::thread::spawn(move || {
        let outcome = match trakt_post(
            &client,
            "/oauth/device/token",
            &client_id,
            serde_json::json!({
                "code": device_code,
                "client_id": client_id,
                "client_secret": client_secret,
            }),
            None,
        ) {
            Ok((status, text)) => crate::recommendations::parse_trakt_poll(status, &text),
            Err(_) => crate::recommendations::TraktPoll::Pending,
        };
        let _ = tx.send(NetEvent::TraktPoll { gen, outcome });
    });
}

/// Trakt scrobble (start/pause/stop), fire-and-forget.
pub fn trakt_scrobble(
    client: reqwest::blocking::Client,
    client_id: String,
    access_token: String,
    action: &'static str,
    body: serde_json::Value,
) {
    std::thread::spawn(move || {
        let _ = trakt_post(
            &client,
            &format!("/scrobble/{action}"),
            &client_id,
            body,
            Some(&access_token),
        );
    });
}

/// GitHub latest-release check.
pub fn check_update(client: reqwest::blocking::Client, tx: Sender<NetEvent>) {
    std::thread::spawn(move || {
        let result = client
            .get(crate::update::RELEASES_URL)
            .header("Accept", "application/vnd.github+json")
            .timeout(Duration::from_secs(10))
            .send()
            .map_err(|e| friendly(&e))
            .and_then(|resp| {
                if resp.status().as_u16() == 404 {
                    return Err("No published release yet".to_string());
                }
                resp.error_for_status()
                    .map_err(|e| friendly(&e))?
                    .text()
                    .map_err(|e| friendly(&e))
            })
            .and_then(|t| crate::update::parse_release(&t, env!("CARGO_PKG_VERSION")));
        let _ = tx.send(NetEvent::UpdateCheck { result });
    });
}

/// Download + verify + stage an update (explicit user action only).
pub fn download_update(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    info: crate::update::UpdateInfo,
) {
    std::thread::spawn(move || {
        let result = crate::update::download_and_stage(&client, &info);
        let _ = tx.send(NetEvent::UpdateDownloaded { result });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::{Arc, Mutex};

    /// Minimal mock addon server: routes by path prefix, records
    /// request lines. Returns (base_url, recorded_requests).
    fn mock_addon(
        routes: Vec<(&'static str, u16, &'static str)>,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_thread = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let routes = routes.clone();
                let seen = seen_thread.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                    seen.lock().unwrap().push(path.clone());
                    let (status, body) = routes
                        .iter()
                        .find(|(prefix, _, _)| path.starts_with(prefix))
                        .map(|(_, s, b)| (*s, *b))
                        .unwrap_or((404, "{}"));
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    fn search_source(base: &str, name: &str, catalogs: Vec<(&str, &str)>) -> addons::SearchSource {
        addons::SearchSource {
            base: base.to_string(),
            name: name.to_string(),
            catalogs: catalogs
                .into_iter()
                .map(|(type_, id)| addon::CatalogDef {
                    id: id.to_string(),
                    type_: type_.to_string(),
                    name: id.to_string(),
                    extra: vec![addon::CatalogExtra {
                        name: "search".to_string(),
                        options: Vec::new(),
                        is_required: false,
                    }],
                    extra_supported: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn search_merges_dedupes_and_skips_broken() {
        // Addon A: configured base (query token must survive), two
        // catalogs, one meta missing its type.
        let (base_a, seen_a) = mock_addon(vec![
            (
                "/cfg/catalog/movie/top/",
                200,
                r#"{"metas":[{"id":"tt1","type":"movie","name":"Dune"},
                             {"id":"tt2","name":"Typeless"}]}"#,
            ),
            (
                "/cfg/catalog/series/top/",
                200,
                r#"{"metas":[{"id":"tt9","type":"series","name":"Show"}]}"#,
            ),
        ]);
        // Addon B: duplicates tt1 (must lose to A), adds tt3.
        let (base_b, _seen_b) = mock_addon(vec![(
            "/catalog/movie/top/",
            200,
            r#"{"metas":[{"id":"tt1","type":"movie","name":"Dune (B copy)"},
                         {"id":"tt3","type":"movie","name":"Other"}]}"#,
        )]);
        // Addon C: broken (500) — skipped with a note, search lives.
        let (base_c, _seen_c) = mock_addon(vec![("/catalog/", 500, "boom")]);

        let sources = vec![
            search_source(
                &format!("{base_a}/cfg?token=sekret"),
                "Addon A",
                vec![("movie", "top"), ("series", "top")],
            ),
            search_source(&base_b, "Addon B", vec![("movie", "top")]),
            search_source(&base_c, "Broken C", vec![("movie", "top")]),
            // Same source again: de-duped, never queried twice.
            search_source(&base_b, "Addon B", vec![("movie", "top")]),
        ];
        let (metas, notes) = search_addons_blocking(&client(), "dune part", &sources);

        assert_eq!(
            metas
                .iter()
                .map(|m| (m.type_.as_str(), m.id.as_str(), m.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("movie", "tt1", "Dune"),
                ("movie", "tt2", "Typeless"),
                ("series", "tt9", "Show"),
                ("movie", "tt3", "Other"),
            ]
        );
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with("Broken C:"), "note: {notes:?}");
        assert!(!notes[0].contains("sekret"));

        let requests = seen_a.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|r| r.contains("search=dune%20part.json?token=sekret")),
            "config query + encoded search preserved: {requests:?}"
        );
    }

    #[test]
    fn search_all_broken_reports_notes() {
        let (base, _seen) = mock_addon(vec![("/catalog/", 503, "down")]);
        let sources = vec![search_source(&base, "Down", vec![("movie", "top")])];
        let (metas, notes) = search_addons_blocking(&client(), "x", &sources);
        assert!(metas.is_empty());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].starts_with("Down:"));
    }

    #[test]
    fn meta_fallback_order_first_success_wins() {
        let (broken, _s1) = mock_addon(vec![("/meta/", 500, "boom")]);
        let (empty, _s2) = mock_addon(vec![("/meta/", 200, r#"{"meta":{"name":"no id"}}"#)]);
        let (good, seen_good) = mock_addon(vec![(
            "/meta/movie/tt1.json",
            200,
            r#"{"meta":{"id":"tt1","name":"From Good Addon"}}"#,
        )]);
        let (never, seen_never) = mock_addon(vec![(
            "/meta/",
            200,
            r#"{"meta":{"id":"tt1","type":"movie","name":"Never Asked"}}"#,
        )]);
        let sources = vec![
            addons::MetaSource {
                base: broken,
                name: "Broken".into(),
            },
            addons::MetaSource {
                base: empty,
                name: "Empty".into(),
            },
            addons::MetaSource {
                base: good,
                name: "Good".into(),
            },
            addons::MetaSource {
                base: never,
                name: "Never".into(),
            },
        ];
        let meta = meta_from_blocking(&client(), "movie", "tt1", &sources).unwrap();
        assert_eq!(meta.name, "From Good Addon");
        assert_eq!(meta.type_, "movie", "missing type filled from request");
        assert_eq!(seen_good.lock().unwrap().len(), 1);
        assert!(
            seen_never.lock().unwrap().is_empty(),
            "later sources not queried after first success"
        );
    }

    #[test]
    fn meta_all_fail_joins_notes_and_cinemeta_fallback_appended() {
        let (broken, _s) = mock_addon(vec![("/meta/", 404, "{}")]);
        let sources = vec![addons::MetaSource {
            base: broken,
            name: "Broken".into(),
        }];
        let err = meta_from_blocking(&client(), "movie", "tt1", &sources).unwrap_err();
        assert!(err.starts_with("Broken:"), "{err}");

        let with = with_cinemeta_fallback(sources);
        assert_eq!(with.len(), 2);
        assert_eq!(with[1].base, CINEMETA);
        let already = with_cinemeta_fallback(vec![cinemeta_meta_source()]);
        assert_eq!(already.len(), 1, "Cinemeta never duplicated");
    }

    #[test]
    fn cinemeta_search_source_shape() {
        let src = cinemeta_search_source();
        assert_eq!(src.base, CINEMETA);
        assert_eq!(
            src.catalogs
                .iter()
                .map(|c| (c.type_.as_str(), c.id.as_str()))
                .collect::<Vec<_>>(),
            [("movie", "top"), ("series", "top")]
        );
        assert!(src.catalogs.iter().all(|c| c.is_searchable()));
    }

    #[test]
    fn streams_from_configured_aggregator_base() {
        // AIOStreams shape: config segment in the path, multiline
        // labels, string fileIdx, float videoSize, junk entries.
        let (base, seen) = mock_addon(vec![(
            "/fake-config/stream/movie/tt1160419.json",
            200,
            r#"{"streams": [
                {"name": "AIOStreams | Torrentio\n1080p",
                 "description": "💾 1.4 GB 👤 340 ⚡ RD Cached",
                 "url": "https://debrid.example/dl/movie.mkv",
                 "behaviorHints": {"videoSize": 1503238553.0}},
                null,
                {"name": "AIOStreams | Comet\n2160p",
                 "infoHash": "0123456789abcdef0123456789abcdef01234567",
                 "fileIdx": "0", "sources": null, "behaviorHints": null}
            ]}"#,
        )]);
        let streams = streams_blocking(
            &client(),
            &format!("{base}/fake-config"),
            "movie",
            "tt1160419",
        )
        .unwrap();
        assert_eq!(streams.len(), 2);
        assert!(streams[0].is_direct());
        assert_eq!(streams[1].file_idx, Some(0));
        assert_eq!(
            seen.lock().unwrap().as_slice(),
            ["/fake-config/stream/movie/tt1160419.json"],
            "config segment preserved in the stream request"
        );
    }

    /// Live public manifests: fetch + parse + capability summary.
    /// Ignored by default (network); run explicitly:
    /// cargo test live_public_manifests -- --ignored --nocapture
    #[test]
    #[ignore]
    fn live_public_manifests_parse() {
        let client = client();
        for (label, base) in [
            ("Cinemeta", CINEMETA),
            ("WatchHub", WATCHHUB),
            ("OpenSubtitles", "https://opensubtitles-v3.strem.io"),
        ] {
            let url = addon::manifest_url(base);
            let text = get_text_timeout(&client, &url, Duration::from_secs(15))
                .unwrap_or_else(|e| panic!("{label} manifest fetch failed: {e}"));
            let manifest = addon::Manifest::parse(&text)
                .unwrap_or_else(|e| panic!("{label} manifest parse failed: {e}"));
            manifest
                .validate()
                .unwrap_or_else(|e| panic!("{label} manifest invalid: {e}"));
            eprintln!(
                "[live] {label}: id={} name={} resources={:?} types={:?} \
                 catalogs={} searchable={} home_ok={} configurable={} \
                 configuration_required={}",
                manifest.id,
                manifest.name,
                manifest.resource_names(),
                manifest.types,
                manifest.valid_catalogs().len(),
                manifest.search_catalogs().len(),
                manifest.home_catalogs().len(),
                manifest.behavior_hints.configurable,
                manifest.behavior_hints.configuration_required,
            );
        }
    }
}
