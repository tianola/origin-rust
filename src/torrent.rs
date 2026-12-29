//! Phase 2 torrent engine: pure-Rust librqbit 9.1 behind a small,
//! UI-thread-friendly facade, plus a token-guarded local HTTP Range
//! server that feeds libmpv (and, on the LAN address, a DLNA renderer).
//!
//! Feature selection is deliberate: librqbit is built with
//! `default-features = false` and NO `rust-tls`/`default-tls`, because
//! those pull aws-lc-rs / native-tls which do not cross-compile to
//! x86_64-pc-windows-gnu with llvm-mingw in this project. Instead the
//! SHA-1 backend is unified to ring (already used for rustls) via
//! direct `librqbit-core` / `librqbit-sha1-wrapper` dependencies, and
//! reqwest gets `rustls-no-provider` from this crate with the ring
//! provider installed in `net::client()` — so https trackers still
//! work through the same provider as every other request.
//!
//! Ships empty: no bundled trackers beyond what the user's own addon
//! stream (`sources`) or magnet link provides, plus DHT/LSD peer
//! discovery that librqbit does by default.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use librqbit::{
    AddTorrent, AddTorrentOptions, ManagedTorrent, Session, SessionOptions, TorrentStatsState,
};

/// librqbit's handle type (not re-exported in 9.1.0).
pub type ManagedTorrentHandle = Arc<ManagedTorrent>;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Default streaming-cache cap. Overridable with
/// `ORIGIN_TORRENT_CACHE_GB` (gigabytes, may be fractional).
pub const DEFAULT_CACHE_CAP_BYTES: u64 = 20 * 1024 * 1024 * 1024;

// ---------------------------------------------------------------------
// Pure helpers (unit-tested): hashes, magnets, trackers, file choice,
// cache-cap eviction planning, formatting.
// ---------------------------------------------------------------------

/// Normalise an info hash to 40-char lowercase hex. Accepts hex
/// (any case) and 32-char base32 (the other magnet encoding).
pub fn normalize_info_hash(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(s.to_ascii_lowercase());
    }
    if s.len() == 32 {
        // base32 RFC 4648, no padding: 32 chars * 5 bits = 160 bits.
        let mut out = [0u8; 20];
        let mut bits: u32 = 0;
        let mut nbits: u32 = 0;
        let mut idx = 0usize;
        for c in s.chars() {
            let v = match c.to_ascii_uppercase() {
                'A'..='Z' => c.to_ascii_uppercase() as u32 - 'A' as u32,
                '2'..='7' => c as u32 - '2' as u32 + 26,
                _ => return None,
            };
            bits = (bits << 5) | v;
            nbits += 5;
            if nbits >= 8 {
                nbits -= 8;
                if idx >= 20 {
                    return None;
                }
                out[idx] = (bits >> nbits) as u8;
                idx += 1;
                bits &= (1u32 << nbits) - 1;
            }
        }
        if idx != 20 {
            return None;
        }
        return Some(out.iter().map(|b| format!("{b:02x}")).collect());
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct MagnetInfo {
    pub info_hash: String,
    pub name: Option<String>,
    pub trackers: Vec<String>,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for &c in s.as_bytes() {
        match c {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(c as char)
            }
            _ => out.push_str(&format!("%{c:02X}")),
        }
    }
    out
}

/// Parse a magnet URI (or a bare 40-hex / 32-base32 info hash).
pub fn parse_magnet(uri: &str) -> Result<MagnetInfo, String> {
    let uri = uri.trim();
    if let Some(hash) = normalize_info_hash(uri) {
        return Ok(MagnetInfo {
            info_hash: hash,
            name: None,
            trackers: Vec::new(),
        });
    }
    let rest = uri
        .strip_prefix("magnet:?")
        .ok_or_else(|| "not a magnet link".to_string())?;
    let mut info_hash = None;
    let mut name = None;
    let mut trackers = Vec::new();
    for pair in rest.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let v = pct_decode(v);
        match k {
            "xt" => {
                if let Some(h) = v.strip_prefix("urn:btih:") {
                    info_hash = normalize_info_hash(h);
                }
            }
            "dn" => name = Some(v),
            "tr" => {
                if is_tracker_url(&v) && !trackers.contains(&v) {
                    trackers.push(v);
                }
            }
            _ => {}
        }
    }
    let info_hash = info_hash.ok_or_else(|| "magnet link has no valid info hash".to_string())?;
    Ok(MagnetInfo {
        info_hash,
        name,
        trackers,
    })
}

pub fn is_tracker_url(s: &str) -> bool {
    (s.starts_with("udp://") || s.starts_with("http://") || s.starts_with("https://"))
        && s.len() > 10
        && !s.contains(char::is_whitespace)
}

/// Stremio stream `sources`: `tracker:<url>` entries become trackers,
/// `dht:<hash>` entries are peer-discovery hints librqbit's own DHT
/// already covers, so they are dropped (documented, not faked).
pub fn trackers_from_sources(sources: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in sources {
        let cand = s.strip_prefix("tracker:").unwrap_or(s.as_str());
        if is_tracker_url(cand) && !out.iter().any(|t| t == cand) {
            out.push(cand.to_string());
        }
    }
    out
}

pub fn magnet_uri(info_hash: &str, name: Option<&str>, trackers: &[String]) -> String {
    let mut uri = format!("magnet:?xt=urn:btih:{info_hash}");
    if let Some(n) = name.filter(|n| !n.is_empty()) {
        uri.push_str(&format!("&dn={}", pct_encode(n)));
    }
    for t in trackers {
        uri.push_str(&format!("&tr={}", pct_encode(t)));
    }
    uri
}

const VIDEO_EXTS: [&str; 10] = [
    "mkv", "mp4", "avi", "mov", "webm", "m4v", "ts", "m2ts", "wmv", "mpg",
];

pub fn is_video_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    VIDEO_EXTS
        .iter()
        .any(|ext| lower.ends_with(&format!(".{ext}")))
}

/// Choose which torrent file to play/download.
/// - An explicit, in-range `file_idx` (Stremio semantics) always wins.
/// - Otherwise the largest video file; if none, the largest file.
/// Returns None only for an empty file list.
pub fn select_file(files: &[(String, u64)], file_idx: Option<i64>) -> Option<usize> {
    if files.is_empty() {
        return None;
    }
    if let Some(idx) = file_idx {
        if idx >= 0 && (idx as usize) < files.len() {
            return Some(idx as usize);
        }
    }
    let largest = |pred: &dyn Fn(&str) -> bool| {
        files
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| pred(name))
            .max_by_key(|(_, (_, len))| *len)
            .map(|(i, _)| i)
    };
    largest(&is_video_file).or_else(|| largest(&|_| true))
}

/// One cache entry for eviction planning.
#[derive(Debug, Clone)]
pub struct CacheEntry {
    pub path: PathBuf,
    pub bytes: u64,
    /// Seconds since epoch of last use (dir mtime); smaller = older.
    pub last_used: u64,
    pub protected: bool,
}

/// Plan evictions so total <= cap, oldest unprotected first.
/// Protected entries are never evicted even if they alone exceed cap.
pub fn plan_eviction(entries: &[CacheEntry], cap: u64) -> Vec<PathBuf> {
    let total: u64 = entries.iter().map(|e| e.bytes).sum();
    if total <= cap {
        return Vec::new();
    }
    let mut excess = total - cap;
    let mut candidates: Vec<&CacheEntry> =
        entries.iter().filter(|e| !e.protected).collect();
    candidates.sort_by_key(|e| e.last_used);
    let mut out = Vec::new();
    for e in candidates {
        if excess == 0 {
            break;
        }
        excess = excess.saturating_sub(e.bytes);
        out.push(e.path.clone());
    }
    out
}

pub fn cache_cap_bytes() -> u64 {
    // Settings screen value (Phase 4); env override still wins below.
    let settings_gb = crate::settings::Settings::load().cache_cap_gb;
    if std::env::var_os("ORIGIN_TORRENT_CACHE_GB").is_none() && settings_gb > 0.0 {
        return (settings_gb * 1024.0 * 1024.0 * 1024.0) as u64;
    }
    std::env::var("ORIGIN_TORRENT_CACHE_GB")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|gb| *gb > 0.0)
        .map(|gb| (gb * 1024.0 * 1024.0 * 1024.0) as u64)
        .unwrap_or(DEFAULT_CACHE_CAP_BYTES)
}

/// Streaming cache root: next to the image cache, own subdir.
pub fn torrent_cache_dir() -> PathBuf {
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
    let dir = base.join("torrents");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// User downloads folder: `ORIGIN_DOWNLOAD_DIR`, else
/// `~/Downloads/OriginRust` (`%USERPROFILE%\Downloads\OriginRust`).
pub fn downloads_dir() -> PathBuf {
    let settings_dir = crate::settings::Settings::load().download_dir;
    if !settings_dir.trim().is_empty() && std::env::var_os("ORIGIN_DOWNLOAD_DIR").is_none() {
        let dir = PathBuf::from(settings_dir.trim());
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    if let Some(p) = std::env::var_os("ORIGIN_DOWNLOAD_DIR") {
        let dir = PathBuf::from(p);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let dir = home
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Downloads")
        .join("OriginRust");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                total += dir_bytes(&p);
            } else if let Ok(m) = e.metadata() {
                total += m.len();
            }
        }
    }
    total
}

/// Enforce the streaming-cache cap under `root` (one subdir per info
/// hash). `protected_hashes` (currently playing / downloading) are
/// never evicted. Returns (bytes_before, evicted_count).
pub fn enforce_cache_cap(
    root: &Path,
    cap: u64,
    protected_hashes: &HashSet<String>,
) -> (u64, usize) {
    let mut entries = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let last_used = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            entries.push(CacheEntry {
                bytes: dir_bytes(&p),
                path: p,
                last_used,
                protected: protected_hashes.contains(&name),
            });
        }
    }
    let before: u64 = entries.iter().map(|e| e.bytes).sum();
    let evict = plan_eviction(&entries, cap);
    let mut n = 0;
    for p in &evict {
        if std::fs::remove_dir_all(p).is_ok() {
            n += 1;
        }
    }
    (before, n)
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// librqbit reports speed in MiB/s (`Speed.mbps` is a misnomer).
pub fn format_speed_mib(mib_per_sec: f64) -> String {
    if mib_per_sec >= 1.0 {
        format!("{mib_per_sec:.1} MiB/s")
    } else {
        format!("{:.0} KiB/s", mib_per_sec * 1024.0)
    }
}

pub fn content_type_for(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".mp4") || lower.ends_with(".m4v") {
        "video/mp4"
    } else if lower.ends_with(".mkv") {
        "video/x-matroska"
    } else if lower.ends_with(".webm") {
        "video/webm"
    } else if lower.ends_with(".avi") {
        "video/x-msvideo"
    } else if lower.ends_with(".mov") {
        "video/quicktime"
    } else if lower.ends_with(".ts") || lower.ends_with(".m2ts") {
        "video/mp2t"
    } else if lower.ends_with(".mp3") {
        "audio/mpeg"
    } else if lower.ends_with(".srt") {
        "application/x-subrip"
    } else {
        "application/octet-stream"
    }
}

/// Parse an HTTP `Range: bytes=a-b` / `bytes=a-` / `bytes=-n` header
/// against a file length. Returns (start, end_inclusive).
pub fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    if len == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?;
    let spec = spec.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        // suffix range: last n bytes
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        return Some((len.saturating_sub(n), len - 1));
    }
    let start: u64 = a.parse().ok()?;
    if start >= len {
        return None;
    }
    let end = if b.is_empty() {
        len - 1
    } else {
        b.parse::<u64>().ok()?.min(len - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

// ---------------------------------------------------------------------
// Engine
// ---------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct TorrentRequest {
    pub info_hash: String,
    pub file_idx: Option<i64>,
    pub trackers: Vec<String>,
    pub name: Option<String>,
    /// Direct peers (selftest/local seeding); empty in normal use.
    pub initial_peers: Vec<std::net::SocketAddr>,
}

impl TorrentRequest {
    pub fn from_stream(
        info_hash: &str,
        file_idx: Option<i64>,
        sources: &[String],
        name: Option<String>,
    ) -> Result<Self, String> {
        let info_hash = normalize_info_hash(info_hash)
            .ok_or_else(|| format!("invalid info hash from addon: {info_hash}"))?;
        Ok(Self {
            info_hash,
            file_idx,
            trackers: trackers_from_sources(sources),
            name,
            initial_peers: Vec::new(),
        })
    }
    pub fn from_magnet(uri: &str) -> Result<Self, String> {
        let m = parse_magnet(uri)?;
        Ok(Self {
            info_hash: m.info_hash,
            file_idx: None,
            trackers: m.trackers,
            name: m.name,
            initial_peers: Vec::new(),
        })
    }
    pub fn magnet(&self) -> String {
        magnet_uri(&self.info_hash, self.name.as_deref(), &self.trackers)
    }
}

#[derive(Debug, Clone, Default)]
pub struct TorrentStatsView {
    pub state: String,
    pub progress_bytes: u64,
    pub total_bytes: u64,
    pub file_progress_bytes: u64,
    pub file_total_bytes: u64,
    pub peers_live: u32,
    pub peers_seeders: u32,
    pub down_mib: f64,
    pub up_mib: f64,
    pub finished: bool,
    pub paused: bool,
    pub error: Option<String>,
}

impl TorrentStatsView {
    pub fn fraction(&self) -> f32 {
        if self.file_total_bytes > 0 {
            (self.file_progress_bytes as f64 / self.file_total_bytes as f64) as f32
        } else if self.total_bytes > 0 {
            (self.progress_bytes as f64 / self.total_bytes as f64) as f32
        } else {
            0.0
        }
        .clamp(0.0, 1.0)
    }
}

/// Engine + started torrent, handed from a worker thread to the UI.
pub struct TorrentStartOutcome {
    pub engine: Arc<TorrentEngine>,
    pub started: StartedTorrent,
}

pub struct StartedTorrent {
    pub handle: ManagedTorrentHandle,
    pub info_hash: String,
    pub file_id: usize,
    pub file_name: String,
    pub file_len: u64,
    /// http://127.0.0.1:<port>/<token>/<hash>/<file> for libmpv.
    pub local_url: String,
    /// Same path on the LAN address, for DLNA casting (filled by the
    /// caller once it knows the renderer's subnet; see `lan_url`).
    pub url_path: String,
}

struct StreamRegistry {
    map: Mutex<HashMap<(String, usize), ManagedTorrentHandle>>,
    token: String,
    port: u16,
}

pub struct TorrentEngine {
    rt: tokio::runtime::Runtime,
    session: Arc<Session>,
    registry: Arc<StreamRegistry>,
    pub cache_root: PathBuf,
}

fn make_token() -> String {
    // Session-lived LAN guard for the stream server. Mix time, pid and
    // a splitmix64 stream; not a credential, never persisted/logged.
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e3779b97f4a7c15)
        ^ (std::process::id() as u64).rotate_left(32);
    let mut out = String::with_capacity(32);
    for _ in 0..4 {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        out.push_str(&format!("{:08x}", (z >> 32) as u32));
    }
    out
}

impl TorrentEngine {
    /// Create the session + HTTP range server. Blocking; call from a
    /// worker thread, never the UI thread.
    pub fn new() -> Result<Arc<Self>, String> {
        crate::net::install_crypto_provider();
        let cache_root = torrent_cache_dir();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("origin-torrent")
            .build()
            .map_err(|e| format!("torrent runtime: {e}"))?;
        let session = rt
            .block_on(async {
                let opts = SessionOptions {
                    // Accept incoming peers too (better swarm health
                    // and seeding finished downloads).
                    listen: Some(librqbit::ListenerOptions::default()),
                    fastresume: true,
                    client_name_and_version: Some(format!(
                        "origin-rust {}",
                        env!("CARGO_PKG_VERSION")
                    )),
                    ..Default::default()
                };
                Session::new_with_opts(cache_root.clone(), opts).await
            })
            .map_err(|e| format!("torrent session: {e:#}"))?;
        // HTTP range server on all interfaces: libmpv uses 127.0.0.1,
        // a DLNA renderer on the LAN uses the machine's LAN address.
        // The unguessable token path is the access guard; the server
        // only ever serves files of torrents this session manages.
        let listener = rt
            .block_on(tokio::net::TcpListener::bind(("0.0.0.0", 0)))
            .map_err(|e| format!("stream server bind: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| e.to_string())?
            .port();
        let registry = Arc::new(StreamRegistry {
            map: Mutex::new(HashMap::new()),
            token: make_token(),
            port,
        });
        {
            let registry = registry.clone();
            rt.spawn(async move {
                loop {
                    match listener.accept().await {
                        Ok((sock, _)) => {
                            let registry = registry.clone();
                            tokio::spawn(async move {
                                let _ = serve_conn(sock, registry).await;
                            });
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                    }
                }
            });
        }
        Ok(Arc::new(Self {
            rt,
            session,
            registry,
            cache_root,
        }))
    }

    pub fn stream_port(&self) -> u16 {
        self.registry.port
    }

    fn url_path(&self, info_hash: &str, file_id: usize) -> String {
        format!("/{}/{}/{}", self.registry.token, info_hash, file_id)
    }

    pub fn local_url(&self, info_hash: &str, file_id: usize) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            self.registry.port,
            self.url_path(info_hash, file_id)
        )
    }

    /// LAN URL for casting: pick the local address that routes to the
    /// renderer (UDP connect trick, no packet is sent).
    pub fn lan_url(&self, info_hash: &str, file_id: usize, renderer_ip: &str) -> Option<String> {
        let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        sock.connect((renderer_ip, 9)).ok()?;
        let local = sock.local_addr().ok()?.ip();
        Some(format!(
            "http://{}:{}{}",
            local,
            self.registry.port,
            self.url_path(info_hash, file_id)
        ))
    }

    /// Add (or reuse) a torrent and prepare streaming of the chosen
    /// file. `output_dir = None` streams into the cache; downloads
    /// pass the user's downloads folder. Blocking (magnet metadata
    /// resolution can take a while) — worker thread only.
    pub fn start(
        &self,
        req: &TorrentRequest,
        output_dir: Option<PathBuf>,
        paused: bool,
    ) -> Result<StartedTorrent, String> {
        let out = output_dir.unwrap_or_else(|| self.cache_root.join(&req.info_hash));
        let _ = std::fs::create_dir_all(&out);
        let only_files = req
            .file_idx
            .filter(|i| *i >= 0)
            .map(|i| vec![i as usize]);
        let magnet = req.magnet();
        let handle = self
            .rt
            .block_on(async {
                let opts = AddTorrentOptions {
                    overwrite: true,
                    only_files,
                    output_folder: Some(out.to_string_lossy().into_owned()),
                    trackers: if req.trackers.is_empty() {
                        None
                    } else {
                        Some(req.trackers.clone())
                    },
                    paused,
                    initial_peers: if req.initial_peers.is_empty() {
                        None
                    } else {
                        Some(req.initial_peers.clone())
                    },
                    ..Default::default()
                };
                let resp = self
                    .session
                    .add_torrent(AddTorrent::from_url(magnet.as_str()), Some(opts))
                    .await
                    .map_err(|e| format!("add torrent: {e:#}"))?;
                resp.into_handle()
                    .ok_or_else(|| "torrent was not added".to_string())
            })?;
        // Metadata is resolved by add_torrent for magnets; read files.
        let files: Vec<(String, u64)> = handle
            .with_metadata(|m| {
                m.file_infos
                    .iter()
                    .map(|f| {
                        (
                            f.relative_filename.to_string_lossy().into_owned(),
                            f.len,
                        )
                    })
                    .collect()
            })
            .map_err(|e| format!("torrent metadata: {e:#}"))?;
        let file_id = select_file(&files, req.file_idx)
            .ok_or_else(|| "torrent contains no files".to_string())?;
        // If we added without only_files (unknown index) or the addon
        // index was out of range, narrow to the chosen file now so we
        // do not download a whole season pack to play one episode.
        let current_only = handle.only_files();
        if current_only.as_deref() != Some(&[file_id][..]) {
            let set: HashSet<usize> = [file_id].into_iter().collect();
            let _ = self
                .rt
                .block_on(self.session.update_only_files(&handle, &set));
        }
        let (file_name, file_len) = files[file_id].clone();
        self.registry
            .map
            .lock()
            .unwrap()
            .insert((req.info_hash.clone(), file_id), handle.clone());
        // Touch cache dir so eviction LRU sees this use.
        let _ = filetime_now(&self.cache_root.join(&req.info_hash));
        Ok(StartedTorrent {
            local_url: self.local_url(&req.info_hash, file_id),
            url_path: self.url_path(&req.info_hash, file_id),
            handle,
            info_hash: req.info_hash.clone(),
            file_id,
            file_name,
            file_len,
        })
    }

    pub fn stats(&self, handle: &ManagedTorrentHandle, file_id: usize, file_len: u64) -> TorrentStatsView {
        let s = handle.stats();
        let (peers_live, peers_seeders, down_mib, up_mib) = match &s.live {
            Some(live) => (
                live.snapshot.peer_stats.live,
                live.snapshot.peer_stats.live_seeders,
                live.download_speed.mbps,
                live.upload_speed.mbps,
            ),
            None => (0, 0, 0.0, 0.0),
        };
        TorrentStatsView {
            state: format!("{}", s.state),
            progress_bytes: s.progress_bytes,
            total_bytes: s.total_bytes,
            file_progress_bytes: s.file_progress.get(file_id).copied().unwrap_or(0),
            file_total_bytes: file_len,
            peers_live,
            peers_seeders,
            down_mib,
            up_mib,
            finished: s.finished,
            paused: matches!(s.state, TorrentStatsState::Paused)
                || matches!(
                    s.state,
                    TorrentStatsState::Initializing { paused: true }
                ),
            error: s.error,
        }
    }

    pub fn pause(&self, handle: &ManagedTorrentHandle) -> Result<(), String> {
        self.rt
            .block_on(self.session.pause(handle))
            .map_err(|e| format!("pause torrent: {e:#}"))
    }

    pub fn resume(&self, handle: &ManagedTorrentHandle) -> Result<(), String> {
        self.rt
            .block_on(self.session.unpause(handle))
            .map_err(|e| format!("resume torrent: {e:#}"))
    }

    /// Remove from the session; optionally delete files. Also drops
    /// the stream-server registration.
    pub fn remove(
        &self,
        handle: &ManagedTorrentHandle,
        info_hash: &str,
        delete_files: bool,
    ) -> Result<(), String> {
        {
            let mut map = self.registry.map.lock().unwrap();
            map.retain(|(h, _), _| h != info_hash);
        }
        let id = librqbit::api::TorrentIdOrHash::Id(handle.id());
        self.rt
            .block_on(self.session.delete(id, delete_files))
            .map_err(|e| format!("remove torrent: {e:#}"))
    }

    /// Enforce cache cap, protecting the given hashes.
    pub fn enforce_cache(&self, protected: &HashSet<String>) -> (u64, usize) {
        enforce_cache_cap(&self.cache_root, cache_cap_bytes(), protected)
    }
}

fn filetime_now(path: &Path) -> std::io::Result<()> {
    // Cheap LRU touch: rewrite a marker file inside the cache dir.
    if path.is_dir() {
        std::fs::write(path.join(".origin-last-used"), b"")?;
    }
    Ok(())
}

async fn serve_conn(
    mut sock: tokio::net::TcpStream,
    registry: Arc<StreamRegistry>,
) -> std::io::Result<()> {
    // Read request headers (bounded).
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    loop {
        let n = sock.read(&mut chunk).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16384 {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }
    let respond = |status: &str, extra: String| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n{extra}\r\n"
        )
    };
    // /<token>/<info_hash>/<file_id>
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    if segs.len() != 3 || segs[0] != registry.token {
        sock.write_all(respond("404 Not Found", String::new()).as_bytes())
            .await?;
        return Ok(());
    }
    let info_hash = segs[1].to_ascii_lowercase();
    let Ok(file_id) = segs[2].parse::<usize>() else {
        sock.write_all(respond("404 Not Found", String::new()).as_bytes())
            .await?;
        return Ok(());
    };
    let handle = registry
        .map
        .lock()
        .unwrap()
        .get(&(info_hash, file_id))
        .cloned();
    let Some(handle) = handle else {
        sock.write_all(respond("404 Not Found", String::new()).as_bytes())
            .await?;
        return Ok(());
    };
    let file_name = handle
        .with_metadata(|m| {
            m.file_infos
                .get(file_id)
                .map(|f| f.relative_filename.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let mut stream = match handle.clone().stream(file_id).await {
        Ok(s) => s,
        Err(_) => {
            sock.write_all(
                respond("503 Service Unavailable", "Retry-After: 2\r\n".into()).as_bytes(),
            )
            .await?;
            return Ok(());
        }
    };
    let len = stream.len();
    let (start, end, status) = match range_header.as_deref().and_then(|h| parse_range(h, len)) {
        Some((a, b)) => (a, b, "206 Partial Content"),
        None => {
            if range_header.is_some() && len > 0 {
                let extra = format!("Content-Range: bytes */{len}\r\n");
                sock.write_all(respond("416 Range Not Satisfiable", extra).as_bytes())
                    .await?;
                return Ok(());
            }
            (0, len.saturating_sub(1), "200 OK")
        }
    };
    let body_len = if len == 0 { 0 } else { end - start + 1 };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {body_len}\r\nConnection: close\r\n",
        content_type_for(&file_name)
    );
    if status.starts_with("206") {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{len}\r\n"));
    }
    // DLNA renderers like these; harmless for libmpv.
    head.push_str("transferMode.dlna.org: Streaming\r\ncontentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\r\n");
    head.push_str("\r\n");
    sock.write_all(head.as_bytes()).await?;
    if method.eq_ignore_ascii_case("HEAD") || body_len == 0 {
        return Ok(());
    }
    stream
        .seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(std::io::Error::other)?;
    let mut remaining = body_len;
    let mut buf = vec![0u8; 256 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = stream.read(&mut buf[..want]).await?;
        if n == 0 {
            break;
        }
        if sock.write_all(&buf[..n]).await.is_err() {
            break; // player seeked away / closed; normal
        }
        remaining -= n as u64;
    }
    let _ = sock.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_hash_hex_and_base32() {
        assert_eq!(
            normalize_info_hash("DD8255ECDC7CA55FB0BBF81323D87062DB1F6D1C").unwrap(),
            "dd8255ecdc7ca55fb0bbf81323d87062db1f6d1c"
        );
        // base32 of 20 zero bytes is all 'A's; of 0xff.. is '7777777...'
        assert_eq!(
            normalize_info_hash("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap(),
            "0000000000000000000000000000000000000000"
        );
        assert_eq!(
            normalize_info_hash("77777777777777777777777777777777").unwrap(),
            "ffffffffffffffffffffffffffffffffffffffff"
        );
        assert!(normalize_info_hash("xyz").is_none());
        assert!(normalize_info_hash("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz").is_none());
    }

    #[test]
    fn magnet_parse_and_round_trip() {
        let uri = "magnet:?xt=urn:btih:88594aaacbde40ef3e2510c47374ec0aa396c08e&dn=Big%20Buck%20Bunny&tr=udp%3A%2F%2Ftracker.example.org%3A80%2Fannounce&tr=https%3A%2F%2Ftracker2.example.org%2Fannounce&ws=http%3A%2F%2Fexample.org%2Fbbb.mp4";
        let m = parse_magnet(uri).unwrap();
        assert_eq!(m.info_hash, "88594aaacbde40ef3e2510c47374ec0aa396c08e");
        assert_eq!(m.name.as_deref(), Some("Big Buck Bunny"));
        assert_eq!(m.trackers.len(), 2);
        let again = parse_magnet(&magnet_uri(&m.info_hash, m.name.as_deref(), &m.trackers)).unwrap();
        assert_eq!(again, m);
        // bare hash + garbage
        assert!(parse_magnet("88594aaacbde40ef3e2510c47374ec0aa396c08e").is_ok());
        assert!(parse_magnet("magnet:?dn=no-hash").is_err());
        assert!(parse_magnet("https://example.org/file.torrent").is_err());
    }

    #[test]
    fn sources_to_trackers() {
        let sources = vec![
            "tracker:udp://tracker.example.org:6969/announce".to_string(),
            "dht:88594aaacbde40ef3e2510c47374ec0aa396c08e".to_string(),
            "tracker:https://tracker2.example.org/announce".to_string(),
            "tracker:udp://tracker.example.org:6969/announce".to_string(),
            "garbage".to_string(),
        ];
        assert_eq!(
            trackers_from_sources(&sources),
            vec![
                "udp://tracker.example.org:6969/announce".to_string(),
                "https://tracker2.example.org/announce".to_string()
            ]
        );
    }

    #[test]
    fn file_selection_rules() {
        let files = vec![
            ("readme.txt".to_string(), 100u64),
            ("movie/sample.mkv".to_string(), 50_000_000),
            ("movie/movie.1080p.mkv".to_string(), 2_000_000_000),
            ("movie/movie.srt".to_string(), 90_000),
        ];
        // explicit index wins even if it is not the largest
        assert_eq!(select_file(&files, Some(1)), Some(1));
        // out-of-range / negative falls back to largest video
        assert_eq!(select_file(&files, Some(99)), Some(2));
        assert_eq!(select_file(&files, Some(-1)), Some(2));
        assert_eq!(select_file(&files, None), Some(2));
        // no video -> largest anything; empty -> None
        let docs = vec![("a.pdf".to_string(), 10u64), ("b.zip".to_string(), 20)];
        assert_eq!(select_file(&docs, None), Some(1));
        assert_eq!(select_file(&[], None), None);
    }

    #[test]
    fn cache_cap_eviction_oldest_first_protected_kept() {
        let entries = vec![
            CacheEntry { path: "old".into(), bytes: 600, last_used: 1, protected: false },
            CacheEntry { path: "mid".into(), bytes: 600, last_used: 2, protected: false },
            CacheEntry { path: "playing".into(), bytes: 600, last_used: 0, protected: true },
        ];
        // total 1800, cap 1200 -> evict oldest unprotected only
        assert_eq!(plan_eviction(&entries, 1200), vec![PathBuf::from("old")]);
        // cap 500 -> evict both unprotected, protected stays over cap
        assert_eq!(
            plan_eviction(&entries, 500),
            vec![PathBuf::from("old"), PathBuf::from("mid")]
        );
        assert!(plan_eviction(&entries, 1800).is_empty());
    }

    #[test]
    fn range_parsing() {
        assert_eq!(parse_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_range("bytes=900-", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_range("bytes=0-99999", 1000), Some((0, 999)));
        assert_eq!(parse_range("bytes=1000-", 1000), None);
        assert_eq!(parse_range("bytes=500-400", 1000), None);
        assert_eq!(parse_range("items=0-1", 1000), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(format_speed_mib(2.5), "2.5 MiB/s");
        assert_eq!(format_speed_mib(0.5), "512 KiB/s");
    }
}

/// Deterministic local end-to-end proof (no swarm needed): create a
/// torrent from `file`, seed it from a second librqbit session on
/// localhost, then stream it through the real engine + HTTP range
/// server exactly like playback does. Returns report lines.
pub fn selftest_local(file: &Path) -> Result<Vec<String>, String> {
    use librqbit::{CreateTorrentOptions, create_torrent};
    crate::net::install_crypto_provider();
    let mut lines = Vec::new();
    let file = file
        .canonicalize()
        .map_err(|e| format!("selftest file: {e}"))?;
    let parent = file
        .parent()
        .ok_or("selftest file has no parent")?
        .to_path_buf();
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "selftest".into());
    let t0 = std::time::Instant::now();
    // Seeder session (DHT/trackers off; localhost peer only).
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let (info_hash, listen) = rt.block_on(async {
        let spawner = librqbit::spawn_utils::BlockingSpawner::new(2);
        let created = create_torrent(
            &file,
            CreateTorrentOptions {
                name: Some(&name),
                trackers: Vec::new(),
                piece_length: Some(256 * 1024),
            },
            &spawner,
        )
        .await
        .map_err(|e| format!("create_torrent: {e:#}"))?;
        let bytes = created.as_bytes().map_err(|e| format!("torrent bytes: {e:#}"))?;
        let hash = created.info_hash().as_string();
        let opts = SessionOptions {
            listen: Some(librqbit::ListenerOptions::default()),
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        let session = Session::new_with_opts(parent.clone(), opts)
            .await
            .map_err(|e| format!("seeder session: {e:#}"))?;
        let resp = session
            .add_torrent(
                librqbit::AddTorrent::TorrentFileBytes(bytes),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(parent.to_string_lossy().into_owned()),
                    ..Default::default()
                }),
            )
            .await
            .map_err(|e| format!("seeder add: {e:#}"))?;
        let handle = resp.into_handle().ok_or("seeder: no handle")?;
        handle
            .wait_until_initialized()
            .await
            .map_err(|e| format!("seeder init: {e:#}"))?;
        let listen = session.listen_addr().ok_or("seeder: no listen addr")?;
        // Keep the seeder alive for the whole selftest by leaking the
        // session into a background task on this runtime.
        tokio::spawn(async move {
            let _keep = (session, handle);
            std::future::pending::<()>().await;
        });
        Ok::<_, String>((hash, listen))
    })?;
    lines.push(format!(
        "SELFTEST local seeder hash={info_hash} listen={listen} in {:.1}s",
        t0.elapsed().as_secs_f64()
    ));
    let peer: std::net::SocketAddr = format!("127.0.0.1:{}", listen.port())
        .parse()
        .map_err(|e| format!("peer addr: {e}"))?;
    let engine = TorrentEngine::new()?;
    let req = TorrentRequest {
        info_hash: info_hash.clone(),
        file_idx: Some(0),
        trackers: Vec::new(),
        name: Some(name),
        initial_peers: vec![peer],
    };
    let started = engine.start(&req, None, false)?;
    lines.push(format!(
        "SELFTEST local metadata in {:.1}s file={} len={}",
        t0.elapsed().as_secs_f64(),
        started.file_name,
        started.file_len
    ));
    // Range GET the first MiB through the stream server.
    let (body, header, first_byte) = http_range_get(&started.local_url, 1024 * 1024)?;
    let stats = engine.stats(&started.handle, started.file_id, started.file_len);
    lines.push(format!(
        "SELFTEST local http {header} first_byte={first_byte:.2}s body={body} peers={} seeders={} down={} progress={}/{}",
        stats.peers_live,
        stats.peers_seeders,
        format_speed_mib(stats.down_mib),
        stats.file_progress_bytes,
        stats.file_total_bytes
    ));
    let pause_ok = engine.pause(&started.handle).is_ok();
    let resume_ok = engine.resume(&started.handle).is_ok();
    lines.push(format!("SELFTEST local pause={pause_ok} resume={resume_ok}"));
    if body > 0 && header.contains("206") {
        lines.push("SELFTEST PASS".into());
        Ok(lines)
    } else {
        Err(format!("no bytes flowed: {}", lines.join(" | ")))
    }
}

/// Minimal HTTP Range GET used by selftests. Returns (body bytes,
/// status line, seconds to first byte).
pub fn http_range_get(url: &str, want: u64) -> Result<(u64, String, f64), String> {
    use std::io::{Read, Write};
    let (hostport, path) = url
        .strip_prefix("http://")
        .and_then(|r| r.split_once('/'))
        .map(|(h, p)| (h.to_string(), format!("/{p}")))
        .ok_or_else(|| format!("bad url {url}"))?;
    let t0 = std::time::Instant::now();
    let mut sock = std::net::TcpStream::connect(&hostport).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {hostport}\r\nRange: bytes=0-{}\r\nConnection: close\r\n\r\n",
        want.saturating_sub(1)
    );
    sock.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut first = None;
    let mut header = String::new();
    let mut body: u64 = 0;
    let mut pending: Vec<u8> = Vec::new();
    let mut in_body = false;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match sock.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if first.is_none() {
                    first = Some(t0.elapsed().as_secs_f64());
                }
                if in_body {
                    body += n as u64;
                } else {
                    pending.extend_from_slice(&buf[..n]);
                    if let Some(pos) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                        header = String::from_utf8_lossy(&pending[..pos]).into_owned();
                        body += (pending.len() - pos - 4) as u64;
                        in_body = true;
                    }
                }
                if body >= want {
                    break;
                }
            }
            Err(e) => return Err(format!("http read: {e}")),
        }
    }
    Ok((
        body,
        header.lines().next().unwrap_or("").to_string(),
        first.unwrap_or(-1.0),
    ))
}
