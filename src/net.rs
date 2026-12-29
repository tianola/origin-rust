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

use crate::addon;

pub const CINEMETA: &str = "https://v3-cinemeta.strem.io";
/// Official public stream-listing addon (provider Rent/Buy links).
pub const WATCHHUB: &str = "https://watchhub.strem.io";

#[derive(Debug)]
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
        id: String,
        source: String,
        result: Result<Vec<addon::Stream>, String>,
    },
}

#[derive(Debug)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub fn client() -> reqwest::blocking::Client {
    // reqwest is built with rustls-no-provider; install ring explicitly
    // (aws-lc-rs does not cross-compile cleanly to windows-gnu).
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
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
    client
        .get(url)
        .send()
        .map_err(|e| friendly(&e))?
        .error_for_status()
        .map_err(|e| friendly(&e))?
        .text()
        .map_err(|e| friendly(&e))
}

fn friendly(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out — check your connection".into()
    } else if e.is_connect() {
        "no connection".into()
    } else if let Some(status) = e.status() {
        format!("server answered {status}")
    } else {
        e.to_string()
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

/// Stream list from one addon base for a movie/episode id.
pub fn fetch_streams(
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    base: String,
    source: String,
    type_: String,
    id: String,
) {
    std::thread::spawn(move || {
        let url = addon::stream_url(&base, &type_, &id);
        let result = get_text(&client, &url)
            .and_then(|t| addon::StreamResponse::parse(&t).map_err(|e| e.to_string()))
            .map(|r| r.streams);
        let _ = tx.send(NetEvent::Streams { id, source, result });
    });
}
