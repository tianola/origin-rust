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

/// Search Cinemeta movies + series, merged, movies first by relevance
/// order preserved per type.
pub fn fetch_search(client: reqwest::blocking::Client, tx: Sender<NetEvent>, query: String) {
    std::thread::spawn(move || {
        let mut metas = Vec::new();
        let mut last_err: Option<String> = None;
        for type_ in ["movie", "series"] {
            let url = addon::catalog_url(
                CINEMETA,
                type_,
                "top",
                Some(&format!("search={}", pct(&query))),
            );
            match get_text(&client, &url)
                .and_then(|t| addon::CatalogResponse::parse(&t).map_err(|e| e.to_string()))
            {
                Ok(resp) => metas.extend(resp.metas),
                Err(e) => last_err = Some(e),
            }
        }
        let result = if metas.is_empty() {
            match last_err {
                Some(e) => Err(e),
                None => Ok(metas),
            }
        } else {
            Ok(metas)
        };
        let _ = tx.send(NetEvent::Search { query, result });
    });
}

/// Full meta (episodes for series) from Cinemeta.
pub fn fetch_meta(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
) {
    std::thread::spawn(move || {
        let url = addon::meta_url(CINEMETA, &type_, &id);
        let result = get_text(&client, &url)
            .and_then(|t| addon::MetaResponse::parse(&t).map_err(|e| e.to_string()))
            .map(|r| r.meta);
        let _ = tx.send(NetEvent::Meta { id, result });
    });
}

/// Full meta for a hover preview (trailerStreams live there, not in
/// catalog entries).
pub fn fetch_preview_meta(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    type_: String,
    id: String,
) {
    std::thread::spawn(move || {
        let url = addon::meta_url(CINEMETA, &type_, &id);
        let result = get_text(&client, &url)
            .and_then(|t| addon::MetaResponse::parse(&t).map_err(|e| e.to_string()))
            .map(|r| r.meta);
        let _ = tx.send(NetEvent::PreviewMeta { id, result });
    });
}

/// Stream list from one addon base for a movie/episode id.
/// Per-addon timeout: one slow addon must not hold the picker hostage.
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
        let url = addon::stream_url(&base, &type_, &id);
        let result = get_text_timeout(&client, &url, Duration::from_secs(8))
            .and_then(|t| addon::StreamResponse::parse(&t).map_err(|_| "bad stream answer".to_string()))
            .map(|r| r.streams);
        let _ = tx.send(NetEvent::Streams { gen, id, source, result });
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
        let _ = tx.send(NetEvent::Subtitles { gen, source, result });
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
        let result = get_text_timeout(&client, &transport_url, Duration::from_secs(10))
            .and_then(|t| {
                serde_json::from_str::<serde_json::Value>(&t)
                    .map_err(|_| "that URL did not return a JSON manifest".to_string())
            });
        let _ = tx.send(NetEvent::ManifestFetch { gen, transport_url, result });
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
        items: local_items.into_iter().map(|raw| LibraryItem { raw }).collect(),
    };
    match library::datastore_meta(transport, &auth_key) {
        Ok(remote_meta) => {
            let want: Vec<String> = remote_meta
                .iter()
                .filter(|(id, remote_ms)| {
                    lib.get(id).map(|i| i.mtime_ms() < *remote_ms).unwrap_or(true)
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
        sync_note: if notes.is_empty() { None } else { Some(notes.join("; ")) },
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
            .map(|(auth_key, user)| sync_after_auth(&transport, auth_key, user, local_items, local_owner))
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
