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
        .timeout(Duration::from_secs(30))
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
