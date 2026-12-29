//! Phase 2 downloads: persisted download list (torrent + direct HTTP),
//! direct-download worker with Range resume and pause.
//!
//! A `DownloadItem` exists only because the user explicitly pressed
//! download. Opening/pasting a magnet or a stream plays it as a
//! stream from the torrent cache (`magnet_stream_request` +
//! `TorrentEngine::start_stream`) and must never create an entry
//! here or write to the downloads folder; the helpers below keep
//! those two intents as separate, named operations for callers.
//!
//! The list is stored through `session::save_protected` (DPAPI on
//! Windows, 0600 file on Linux dev) because a direct-stream URL can
//! embed a debrid/addon token — same treatment as addon transport
//! URLs in Phase 1. Torrent downloads themselves run on the shared
//! librqbit session (see torrent.rs); this module owns the model,
//! persistence and the direct-HTTP worker.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadKind {
    Torrent,
    Direct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Queued,
    Downloading,
    Paused,
    Done,
    Error,
}

impl DownloadState {
    pub fn label(&self) -> &'static str {
        match self {
            DownloadState::Queued => "Queued",
            DownloadState::Downloading => "Downloading",
            DownloadState::Paused => "Paused",
            DownloadState::Done => "Done",
            DownloadState::Error => "Error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: String,
    pub title: String,
    pub kind: DownloadKind,
    pub state: DownloadState,
    /// Torrent: info hash. Direct: empty.
    #[serde(default)]
    pub info_hash: String,
    #[serde(default)]
    pub file_idx: Option<i64>,
    #[serde(default)]
    pub trackers: Vec<String>,
    /// Direct: source URL (may carry a token — protected storage).
    #[serde(default)]
    pub url: String,
    /// Destination file (torrent: filled once metadata resolves).
    #[serde(default)]
    pub dest_path: String,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub downloaded_bytes: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub created_ms: i64,
}

/// Play-now intent for a pasted/opened magnet: a stream request for
/// `TorrentEngine::start_stream`. Creates no `DownloadItem` and
/// touches no downloads folder.
pub fn magnet_stream_request(uri: &str) -> Result<crate::torrent::TorrentRequest, String> {
    crate::torrent::TorrentRequest::from_magnet(uri)
}

/// Explicit-download intent for a magnet: the persisted entry the
/// caller adds only when the user pressed download. Pair with
/// `TorrentEngine::start_download` and fill `dest_path` from
/// `StartedTorrent::file_path()` once metadata resolves.
pub fn magnet_download_item(
    id: String,
    title: String,
    req: &crate::torrent::TorrentRequest,
    created_ms: i64,
) -> DownloadItem {
    DownloadItem {
        id,
        title,
        kind: DownloadKind::Torrent,
        state: DownloadState::Queued,
        info_hash: req.info_hash.clone(),
        file_idx: req.file_idx,
        trackers: req.trackers.clone(),
        url: String::new(),
        dest_path: String::new(),
        total_bytes: 0,
        downloaded_bytes: 0,
        error: None,
        created_ms,
    }
}

/// A download destination must not live inside the streaming cache:
/// cache eviction would delete a file the user explicitly saved.
pub fn validate_download_dest(
    dest: &std::path::Path,
    cache_root: &std::path::Path,
) -> Result<(), String> {
    if crate::torrent::path_is_within(dest, cache_root) {
        return Err(format!(
            "download destination {} is inside the streaming cache {}; choose another folder",
            dest.display(),
            cache_root.display()
        ));
    }
    Ok(())
}

impl DownloadItem {
    pub fn fraction(&self) -> f32 {
        if self.state == DownloadState::Done {
            return 1.0;
        }
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.downloaded_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct DownloadsFile {
    version: u32,
    items: Vec<DownloadItem>,
}

pub fn load_items() -> Vec<DownloadItem> {
    let Some(bytes) = crate::session::load_protected("downloads.bin") else {
        return Vec::new();
    };
    match serde_json::from_slice::<DownloadsFile>(&bytes) {
        Ok(f) => f
            .items
            .into_iter()
            .map(|mut i| {
                // A download that was running when the app closed is
                // resumable, not running: show it paused honestly.
                if i.state == DownloadState::Downloading || i.state == DownloadState::Queued {
                    i.state = DownloadState::Paused;
                }
                i
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

pub fn save_items(items: &[DownloadItem]) {
    let file = DownloadsFile {
        version: 1,
        items: items.to_vec(),
    };
    if let Ok(bytes) = serde_json::to_vec(&file) {
        let _ = crate::session::save_protected("downloads.bin", &bytes);
    }
}

/// Safe destination filename from a title / URL / torrent file name.
pub fn sanitize_filename(name: &str) -> String {
    // Strip query/fragment only for URLs; a plain filename may
    // legitimately contain '?' (sanitised to '_' below).
    let no_query = if name.contains("://") {
        name.split(['?', '#']).next().unwrap_or(name)
    } else {
        name
    };
    let base = no_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(no_query)
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim_matches([' ', '.']).to_string();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned.chars().take(180).collect()
    }
}

/// Pick a non-clobbering path in `dir` for `filename`
/// (`name.mkv`, `name (1).mkv`, ...). An existing `.part` for the
/// same name means resume, so that exact path is returned.
pub fn unique_dest(dir: &std::path::Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() || part_path(&candidate).exists() {
        return candidate;
    }
    let (stem, ext) = match filename.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (filename.to_string(), String::new()),
    };
    for n in 1..1000 {
        let p = dir.join(format!("{stem} ({n}){ext}"));
        if !p.exists() {
            return p;
        }
    }
    candidate
}

pub fn part_path(dest: &std::path::Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// Shared live counters for a direct download worker.
#[derive(Debug, Default)]
pub struct DirectProgress {
    pub downloaded: AtomicU64,
    pub total: AtomicU64,
    pub pause: AtomicBool,
    pub cancel: AtomicBool,
}

pub enum DirectOutcome {
    Done { total: u64 },
    Paused { downloaded: u64, total: u64 },
    Cancelled,
    Error(String),
}

/// Download `url` to `dest` (via `dest.part`), resuming with an HTTP
/// Range request when a partial file exists. Blocking — worker thread.
/// Pause is cooperative between chunks; the partial file stays for
/// resume. A server that ignores Range (200 instead of 206) restarts
/// the file from zero rather than corrupting it.
pub fn run_direct_download(
    client: &reqwest::blocking::Client,
    url: &str,
    dest: &std::path::Path,
    progress: &Arc<DirectProgress>,
) -> DirectOutcome {
    if let Err(e) = validate_download_dest(dest, &crate::torrent::torrent_cache_root_path()) {
        return DirectOutcome::Error(e);
    }
    let part = part_path(dest);
    let existing = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = client.get(url);
    if existing > 0 {
        req = req.header(reqwest::header::RANGE, format!("bytes={existing}-"));
    }
    let mut resp = match req.send() {
        Ok(r) => r,
        Err(e) => return DirectOutcome::Error(crate::net::friendly_error(&e)),
    };
    let status = resp.status();
    let (mut file, mut downloaded, total) = if existing > 0 && status.as_u16() == 206 {
        let total = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next().and_then(|t| t.parse::<u64>().ok()))
            .unwrap_or(existing + resp.content_length().unwrap_or(0));
        match std::fs::OpenOptions::new().append(true).open(&part) {
            Ok(f) => (f, existing, total),
            Err(e) => return DirectOutcome::Error(format!("open partial file: {e}")),
        }
    } else if status.is_success() {
        // Fresh download, or server ignored our Range: start over.
        let total = resp.content_length().unwrap_or(0);
        match std::fs::File::create(&part) {
            Ok(f) => (f, 0, total),
            Err(e) => return DirectOutcome::Error(format!("create file: {e}")),
        }
    } else {
        return DirectOutcome::Error(format!("server returned HTTP {}", status.as_u16()));
    };
    progress.total.store(total, Ordering::Relaxed);
    progress.downloaded.store(downloaded, Ordering::Relaxed);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return DirectOutcome::Cancelled;
        }
        if progress.pause.load(Ordering::Relaxed) {
            let _ = file.flush();
            return DirectOutcome::Paused { downloaded, total };
        }
        match resp.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Err(e) = file.write_all(&buf[..n]) {
                    return DirectOutcome::Error(format!("write file: {e}"));
                }
                downloaded += n as u64;
                progress.downloaded.store(downloaded, Ordering::Relaxed);
            }
            Err(e) => {
                let _ = file.flush();
                return DirectOutcome::Error(format!(
                    "connection dropped at {} — resume to continue ({e})",
                    crate::torrent::format_bytes(downloaded)
                ));
            }
        }
    }
    if let Err(e) = file.flush() {
        return DirectOutcome::Error(format!("flush file: {e}"));
    }
    drop(file);
    if total > 0 && downloaded < total {
        return DirectOutcome::Error(format!(
            "incomplete: {} of {} — resume to continue",
            crate::torrent::format_bytes(downloaded),
            crate::torrent::format_bytes(total)
        ));
    }
    match std::fs::rename(&part, dest) {
        Ok(()) => DirectOutcome::Done {
            total: if total > 0 { total } else { downloaded },
        },
        Err(e) => DirectOutcome::Error(format!("finish file: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_unique() {
        assert_eq!(sanitize_filename("Movie: 1080p?.mkv"), "Movie_ 1080p_.mkv");
        assert_eq!(
            sanitize_filename("https://x.example/a/b.mkv?token=1"),
            "b.mkv"
        );
        assert_eq!(sanitize_filename(""), "download");
        assert_eq!(sanitize_filename("..."), "download");
        let dir = std::env::temp_dir().join(format!("origin-dl-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(dir.join("a.mkv"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.mkv"), dir.join("a (1).mkv"));
        // existing .part means resume the same destination
        std::fs::write(dir.join("b.mkv.part"), b"partial").unwrap();
        assert_eq!(unique_dest(&dir, "b.mkv"), dir.join("b.mkv"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn item_fraction_and_state_round_trip() {
        let item = DownloadItem {
            id: "1".into(),
            title: "Big Buck Bunny".into(),
            kind: DownloadKind::Torrent,
            state: DownloadState::Downloading,
            info_hash: "88594aaacbde40ef3e2510c47374ec0aa396c08e".into(),
            file_idx: Some(0),
            trackers: vec!["udp://tracker.example.org:80/announce".into()],
            url: String::new(),
            dest_path: "/tmp/bbb.mp4".into(),
            total_bytes: 200,
            downloaded_bytes: 50,
            error: None,
            created_ms: 1,
        };
        assert_eq!(item.fraction(), 0.25);
        let json = serde_json::to_string(&item).unwrap();
        let back: DownloadItem = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, DownloadKind::Torrent);
        assert_eq!(back.state, DownloadState::Downloading);
    }

    #[test]
    fn magnet_stream_vs_explicit_download_intent() {
        let uri = "magnet:?xt=urn:btih:88594aaacbde40ef3e2510c47374ec0aa396c08e&dn=Big%20Buck%20Bunny&tr=udp%3A%2F%2Ftracker.example.org%3A80%2Fannounce";
        // Play-now: just a stream request, no download entry.
        let req = magnet_stream_request(uri).unwrap();
        assert_eq!(req.info_hash, "88594aaacbde40ef3e2510c47374ec0aa396c08e");
        assert_eq!(req.file_idx, None);
        // Explicit download: a queued torrent entry carrying the
        // same request, destination filled after metadata resolves.
        let item = magnet_download_item("dl-1".into(), "Big Buck Bunny".into(), &req, 42);
        assert_eq!(item.kind, DownloadKind::Torrent);
        assert_eq!(item.state, DownloadState::Queued);
        assert_eq!(item.info_hash, req.info_hash);
        assert_eq!(item.trackers, req.trackers);
        assert!(item.dest_path.is_empty());
        assert!(magnet_stream_request("not a magnet").is_err());
    }

    #[test]
    fn download_dest_outside_streaming_cache() {
        let cache = std::path::Path::new("/home/u/.cache/origin-rust/torrents");
        assert!(validate_download_dest(
            std::path::Path::new("/home/u/Downloads/OriginRust/movie.mkv"),
            cache
        )
        .is_ok());
        assert!(validate_download_dest(
            std::path::Path::new("/home/u/.cache/origin-rust/torrents/abc/movie.mkv"),
            cache
        )
        .is_err());
    }
}
