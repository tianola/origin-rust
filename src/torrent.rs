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
//!
//! Stream vs download separation (0.9.0): everything the user opens
//! plays as a stream from the evictable cache (`start_stream`); only
//! an explicit download action writes to the downloads folder
//! (`start_download`). The two modes run on *separate* librqbit
//! sessions, because librqbit 9.1 returns `AlreadyManaged` for a
//! second add of the same info hash and silently ignores the new
//! `output_folder`/`only_files`/`paused` (session.rs add_torrent) —
//! with one session, streaming a torrent that is downloading would
//! write into Downloads, and downloading a torrent that was streamed
//! would keep writing into the cache while the Downloads entry
//! pointed at a file that never arrives.
//!
//! Piece prioritisation (librqbit 9.1.0 source audit): there is no
//! sequential-download option in `AddTorrentOptions`/`SessionOptions`
//! and no public per-piece priority API. What exists, and what this
//! module relies on: (1) `only_files` restricts the torrent to the
//! chosen file; (2) the queued-piece order is first piece, last
//! piece, then the rest in order (file_info.rs
//! `iter_piece_priorities`), so the head (and the tail index/moov)
//! are fetched first even before a player connects; (3) every open
//! `FileStream` registers its read position and the piece picker
//! reserves from a 32 MiB lookahead window starting at that position
//! before queued pieces (torrent_state/streaming.rs `queue`,
//! piece_tracker.rs `acquire_piece`), interleaving concurrent
//! streams; seeking moves the registered position, so a seek
//! reprioritises immediately. The Range server therefore seeks the
//! `FileStream` before writing response headers, and answers HEAD
//! from metadata without registering a stream at position 0.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Session, SessionOptions,
    TorrentStatsState,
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
    let mut candidates: Vec<&CacheEntry> = entries.iter().filter(|e| !e.protected).collect();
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

/// Streaming cache root path (no filesystem side effect).
pub fn torrent_cache_root_path() -> PathBuf {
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
    base.join("torrents")
}

/// Streaming cache root: next to the image cache, own subdir.
pub fn torrent_cache_dir() -> PathBuf {
    let dir = torrent_cache_root_path();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// User downloads folder path (no filesystem side effect, so the
/// streaming path can check separation without creating the folder):
/// settings value, else `ORIGIN_DOWNLOAD_DIR`, else
/// `~/Downloads/OriginRust` (`%USERPROFILE%\Downloads\OriginRust`).
pub fn downloads_dir_path() -> PathBuf {
    let settings_dir = crate::settings::Settings::load().download_dir;
    if !settings_dir.trim().is_empty() && std::env::var_os("ORIGIN_DOWNLOAD_DIR").is_none() {
        return PathBuf::from(settings_dir.trim());
    }
    if let Some(p) = std::env::var_os("ORIGIN_DOWNLOAD_DIR") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME").map(PathBuf::from);
    home.unwrap_or_else(|| PathBuf::from("."))
        .join("Downloads")
        .join("OriginRust")
}

/// User downloads folder, created. Call only for an explicit
/// download (or a user-visible folder action), never for streaming.
pub fn downloads_dir() -> PathBuf {
    let dir = downloads_dir_path();
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Lexically normalised path components for containment checks:
/// `.` dropped, `..` resolved against preceding components where
/// possible, separators unified. Case-folded on Windows, where the
/// filesystem is case-insensitive. No symlink resolution — this
/// guards configuration overlap, not a hostile local user.
fn normalized_components(path: &Path) -> Vec<String> {
    // Compare like with like: a relative settings folder and an
    // absolute cache root must still be recognised as overlapping.
    let absolute;
    let path = if path.is_absolute() {
        path
    } else {
        absolute = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path);
        &absolute
    };
    let mut out: Vec<String> = Vec::new();
    for comp in path.components() {
        use std::path::Component::*;
        match comp {
            RootDir => out.push("/".to_string()),
            Prefix(p) => {
                let s = p.as_os_str().to_string_lossy().into_owned();
                #[cfg(windows)]
                let s = s.to_ascii_lowercase();
                out.push(s);
            }
            CurDir => {}
            ParentDir => {
                if out.last().is_some_and(|c| c != ".." && c != "/") {
                    out.pop();
                } else if out.first().is_none_or(|c| c != "/") {
                    out.push("..".to_string());
                }
            }
            Normal(c) => {
                let s = c.to_string_lossy().into_owned();
                #[cfg(windows)]
                let s = s.to_ascii_lowercase();
                out.push(s);
            }
        }
    }
    out
}

/// True when `child` is `parent` itself or lives underneath it.
pub fn path_is_within(child: &Path, parent: &Path) -> bool {
    let c = normalized_components(child);
    let p = normalized_components(parent);
    !p.is_empty() && c.len() >= p.len() && c[..p.len()] == p[..]
}

/// Which side of the stream/download line a torrent start is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TorrentMode {
    /// Play now: evictable cache only, never the downloads folder,
    /// never a `DownloadItem`.
    Stream,
    /// Explicit download press: the downloads folder, persisted by
    /// the caller as a `DownloadItem`.
    Download,
}

/// Decide (and validate) the output folder for a torrent start.
/// Streaming output must not be inside the downloads folder and a
/// download must not land inside the evictable cache; overlapping
/// configuration is an error, never a silent forced download.
pub fn plan_output_dir(
    mode: TorrentMode,
    cache_root: &Path,
    downloads: &Path,
    info_hash: &str,
    explicit_download_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    match mode {
        TorrentMode::Stream => {
            let out = cache_root.join(info_hash);
            if path_is_within(&out, downloads) || path_is_within(downloads, &out) {
                return Err(format!(
                    "streaming cache {} overlaps the downloads folder {}; \
                     refusing to stream into Downloads — fix the cache/download folder settings",
                    out.display(),
                    downloads.display()
                ));
            }
            Ok(out)
        }
        TorrentMode::Download => {
            let out = explicit_download_dir
                .map(Path::to_path_buf)
                .unwrap_or_else(|| downloads.to_path_buf());
            if path_is_within(&out, cache_root) {
                return Err(format!(
                    "download folder {} is inside the streaming cache {}; \
                     downloads there would be evicted — choose another folder",
                    out.display(),
                    cache_root.display()
                ));
            }
            Ok(out)
        }
    }
}

/// On-disk bytes of one file. librqbit preallocates torrent files
/// to full length and marks them sparse, so apparent length would
/// charge the cache cap for bytes never downloaded; count allocated
/// blocks where the OS reports them (Unix), apparent length
/// elsewhere (Windows sparse allocation needs a WinAPI query).
fn file_disk_bytes(m: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        m.blocks() * 512
    }
    #[cfg(not(unix))]
    {
        m.len()
    }
}

fn dir_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                total += dir_bytes(&p);
            } else if let Ok(m) = e.metadata() {
                total += file_disk_bytes(&m);
            }
        }
    }
    total
}

/// Cache entries under `root` (one subdir per info hash), for
/// eviction planning. `protected_hashes` are never evicted.
fn cache_entries(root: &Path, protected_hashes: &HashSet<String>) -> Vec<CacheEntry> {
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
    entries
}

/// Enforce the streaming-cache cap under `root` (one subdir per info
/// hash). `protected_hashes` (currently playing / downloading) are
/// never evicted. Returns (bytes_before, evicted_count).
pub fn enforce_cache_cap(
    root: &Path,
    cap: u64,
    protected_hashes: &HashSet<String>,
) -> (u64, usize) {
    let entries = cache_entries(root, protected_hashes);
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

/// Outcome of parsing an HTTP `Range` header. The distinction
/// matters: a syntactically invalid range must be ignored (serve
/// 200), a valid but unsatisfiable one answered 416 (RFC 9110
/// §14.2). libmpv/ffmpeg send well-formed ranges; DLNA renderers
/// are less predictable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeParse {
    /// (start, end_inclusive)
    Satisfiable(u64, u64),
    Unsatisfiable,
    Invalid,
}

/// Parse an HTTP `Range: bytes=a-b` / `bytes=a-` / `bytes=-n`
/// header against a file length. A multi-range request is answered
/// with its first range only (206 with Content-Range), which is
/// what ffmpeg/libmpv expect; multipart/byteranges is not served.
pub fn parse_range_ex(header: &str, len: u64) -> RangeParse {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return RangeParse::Invalid;
    };
    let Some(spec) = spec.split(',').next().map(str::trim) else {
        return RangeParse::Invalid;
    };
    let Some((a, b)) = spec.split_once('-') else {
        return RangeParse::Invalid;
    };
    // Saturating parse: absurdly large numbers are still numbers,
    // so `bytes=0-99999999999999999999` clamps instead of failing.
    let num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        Some(s.bytes().fold(0u64, |acc, c| {
            acc.saturating_mul(10).saturating_add((c - b'0') as u64)
        }))
    };
    if a.is_empty() {
        // suffix range: last n bytes
        let Some(n) = num(b) else {
            return RangeParse::Invalid;
        };
        if n == 0 || len == 0 {
            return RangeParse::Unsatisfiable;
        }
        return RangeParse::Satisfiable(len.saturating_sub(n), len - 1);
    }
    let Some(start) = num(a) else {
        return RangeParse::Invalid;
    };
    let end = if b.is_empty() {
        None
    } else {
        match num(b) {
            Some(e) => Some(e),
            None => return RangeParse::Invalid,
        }
    };
    if len == 0 || start >= len {
        return RangeParse::Unsatisfiable;
    }
    let end = end.unwrap_or(len - 1).min(len - 1);
    if end < start {
        return RangeParse::Unsatisfiable;
    }
    RangeParse::Satisfiable(start, end)
}

/// Parse an HTTP `Range` header; `None` for invalid/unsatisfiable.
pub fn parse_range(header: &str, len: u64) -> Option<(u64, u64)> {
    match parse_range_ex(header, len) {
        RangeParse::Satisfiable(a, b) => Some((a, b)),
        _ => None,
    }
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
    /// Stream (cache) or Download (downloads folder). A stream must
    /// never be persisted as a download, and vice versa.
    pub mode: TorrentMode,
    /// Actual on-disk folder this torrent writes to
    /// (`handle.output_folder()`), so the caller can record the real
    /// destination instead of recomputing it.
    pub output_dir: PathBuf,
    /// http://127.0.0.1:<port>/<token>/<hash>/<file> for libmpv
    /// (downloads use /<token>/d/<hash>/<file> so a download and a
    /// stream of the same torrent never share a URL).
    pub local_url: String,
    /// Same path on the LAN address, for DLNA casting (filled by the
    /// caller once it knows the renderer's subnet; see `lan_url`).
    pub url_path: String,
}

impl StartedTorrent {
    /// Full path of the chosen file once downloaded/streamed.
    pub fn file_path(&self) -> PathBuf {
        self.output_dir.join(&self.file_name)
    }
}

struct StreamRegistry {
    /// (is_download, info_hash, file_id) -> handle
    map: Mutex<HashMap<(bool, String, usize), ManagedTorrentHandle>>,
    token: String,
    port: u16,
}

pub struct TorrentEngine {
    rt: tokio::runtime::Runtime,
    /// Separate librqbit sessions per mode (see module docs): a
    /// stream and a download of the same info hash must not collide
    /// into one `AlreadyManaged` handle with the wrong output folder.
    /// Created lazily so merely constructing the engine (or only
    /// streaming) never starts the download session, and vice versa.
    stream_session: Mutex<Option<Arc<Session>>>,
    download_session: Mutex<Option<Arc<Session>>>,
    /// handle Arc address -> mode, so pause/resume/remove pick the
    /// session that actually owns the handle.
    handle_modes: Mutex<HashMap<usize, TorrentMode>>,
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
    /// Create the HTTP range server; librqbit sessions start lazily
    /// on first use per mode. Blocking; call from a worker thread,
    /// never the UI thread.
    pub fn new() -> Result<Arc<Self>, String> {
        crate::net::install_crypto_provider();
        let cache_root = torrent_cache_dir();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("origin-torrent")
            .build()
            .map_err(|e| format!("torrent runtime: {e}"))?;
        // HTTP range server on all interfaces: libmpv uses 127.0.0.1,
        // a DLNA renderer on the LAN uses the machine's LAN address.
        // The unguessable token path is the access guard; the server
        // only ever serves files of torrents this engine manages.
        let listener = rt
            .block_on(tokio::net::TcpListener::bind(("0.0.0.0", 0)))
            .map_err(|e| format!("stream server bind: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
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
            stream_session: Mutex::new(None),
            download_session: Mutex::new(None),
            handle_modes: Mutex::new(HashMap::new()),
            registry,
            cache_root,
        }))
    }

    fn session_slot(&self, mode: TorrentMode) -> &Mutex<Option<Arc<Session>>> {
        match mode {
            TorrentMode::Stream => &self.stream_session,
            TorrentMode::Download => &self.download_session,
        }
    }

    /// The session for `mode`, created on first use. Session
    /// persistence stays off (librqbit default): a streamed torrent
    /// must never resume downloading on the next app start; explicit
    /// downloads resume from the persisted `DownloadItem` list.
    fn session_for(&self, mode: TorrentMode) -> Result<Arc<Session>, String> {
        let mut slot = self.session_slot(mode).lock().unwrap();
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let cache_root = self.cache_root.clone();
        let session = self
            .rt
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
                // Default folder is the cache for both sessions;
                // every torrent passes an explicit output_folder, so
                // the download session default never decides where
                // an explicit download lands.
                Session::new_with_opts(cache_root, opts).await
            })
            .map_err(|e| format!("torrent session: {e:#}"))?;
        *slot = Some(session.clone());
        Ok(session)
    }

    fn existing_session(&self, mode: TorrentMode) -> Option<Arc<Session>> {
        self.session_slot(mode).lock().unwrap().clone()
    }

    fn mode_of(&self, handle: &ManagedTorrentHandle) -> TorrentMode {
        self.handle_modes
            .lock()
            .unwrap()
            .get(&(Arc::as_ptr(handle) as usize))
            .copied()
            // Handles from before mode tracking / another engine:
            // stream is the safe default (cache, no DownloadItem).
            .unwrap_or(TorrentMode::Stream)
    }

    pub fn stream_port(&self) -> u16 {
        self.registry.port
    }

    fn url_path(&self, mode: TorrentMode, info_hash: &str, file_id: usize) -> String {
        match mode {
            TorrentMode::Stream => {
                format!("/{}/{}/{}", self.registry.token, info_hash, file_id)
            }
            TorrentMode::Download => {
                format!("/{}/d/{}/{}", self.registry.token, info_hash, file_id)
            }
        }
    }

    pub fn local_url(&self, info_hash: &str, file_id: usize) -> String {
        format!(
            "http://127.0.0.1:{}{}",
            self.registry.port,
            self.url_path(TorrentMode::Stream, info_hash, file_id)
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
            self.url_path(TorrentMode::Stream, info_hash, file_id)
        ))
    }

    /// Play now: stream the chosen file from the evictable cache.
    /// Never writes to the downloads folder, never creates a
    /// download entry. Blocking — worker thread only.
    pub fn start_stream(&self, req: &TorrentRequest) -> Result<StartedTorrent, String> {
        self.start_mode(req, TorrentMode::Stream, None, false)
    }

    /// Explicit download press: download the chosen file into the
    /// user's downloads folder. The caller persists the matching
    /// `DownloadItem`. Blocking — worker thread only.
    pub fn start_download(&self, req: &TorrentRequest) -> Result<StartedTorrent, String> {
        self.start_mode(req, TorrentMode::Download, None, false)
    }

    /// Add (or reuse) a torrent in the session for `mode`.
    /// `output_dir = None` streams into the cache; `Some(dir)` is an
    /// explicit download into `dir`. Kept for existing callers;
    /// prefer `start_stream` / `start_download` at new call sites so
    /// the intent is unambiguous. Blocking — worker thread only.
    pub fn start(
        &self,
        req: &TorrentRequest,
        output_dir: Option<PathBuf>,
        paused: bool,
    ) -> Result<StartedTorrent, String> {
        let mode = if output_dir.is_some() {
            TorrentMode::Download
        } else {
            TorrentMode::Stream
        };
        self.start_mode(req, mode, output_dir, paused)
    }

    fn start_mode(
        &self,
        req: &TorrentRequest,
        mode: TorrentMode,
        explicit_dir: Option<PathBuf>,
        paused: bool,
    ) -> Result<StartedTorrent, String> {
        let downloads = downloads_dir_path();
        let out = plan_output_dir(
            mode,
            &self.cache_root,
            &downloads,
            &req.info_hash,
            explicit_dir.as_deref(),
        )?;
        std::fs::create_dir_all(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
        let session = self.session_for(mode)?;
        let magnet = req.magnet();
        // File selection without ever downloading the whole pack:
        // - Known file_idx: add live with only_files=[idx] so peer
        //   connections from metadata resolution carry straight into
        //   piece download (fastest first frame). librqbit rejects
        //   an out-of-range idx at add time; retry paused below.
        // - Unknown file_idx (magnet/deep link): add paused, choose
        //   the largest video from metadata, narrow only_files,
        //   then unpause. No piece is fetched before narrowing.
        let known_idx = req.file_idx.filter(|i| *i >= 0).map(|i| i as usize);
        let add = |only_files: Option<Vec<usize>>, start_paused: bool| {
            let opts = AddTorrentOptions {
                overwrite: true,
                only_files,
                output_folder: Some(out.to_string_lossy().into_owned()),
                trackers: if req.trackers.is_empty() {
                    None
                } else {
                    Some(req.trackers.clone())
                },
                paused: start_paused,
                initial_peers: if req.initial_peers.is_empty() {
                    None
                } else {
                    Some(req.initial_peers.clone())
                },
                ..Default::default()
            };
            let session = session.clone();
            let magnet = magnet.clone();
            self.rt.block_on(async move {
                session
                    .add_torrent(AddTorrent::from_url(magnet.as_str()), Some(opts))
                    .await
                    .map_err(|e| format!("add torrent: {e:#}"))
            })
        };
        let (handle, already_managed) = match known_idx {
            Some(idx) => match add(Some(vec![idx]), paused) {
                Ok(AddTorrentResponse::AlreadyManaged(_, h)) => (h, true),
                Ok(AddTorrentResponse::Added(_, h)) => (h, false),
                Ok(AddTorrentResponse::ListOnly(_)) => {
                    return Err("torrent was not added".to_string())
                }
                Err(e) if e.contains("out of range") => {
                    // Addon file_idx does not exist in this torrent:
                    // fall back to choosing from metadata, paused so
                    // nothing downloads before narrowing.
                    match add(None, true)? {
                        AddTorrentResponse::AlreadyManaged(_, h) => (h, true),
                        AddTorrentResponse::Added(_, h) => (h, false),
                        AddTorrentResponse::ListOnly(_) => {
                            return Err("torrent was not added".to_string())
                        }
                    }
                }
                Err(e) => return Err(e),
            },
            None => match add(None, true)? {
                AddTorrentResponse::AlreadyManaged(_, h) => (h, true),
                AddTorrentResponse::Added(_, h) => (h, false),
                AddTorrentResponse::ListOnly(_) => return Err("torrent was not added".to_string()),
            },
        };
        self.handle_modes
            .lock()
            .unwrap()
            .insert(Arc::as_ptr(&handle) as usize, mode);
        // Metadata is resolved by add_torrent for magnets; read files.
        let files: Vec<(String, u64)> = handle
            .with_metadata(|m| {
                m.file_infos
                    .iter()
                    .map(|f| (f.relative_filename.to_string_lossy().into_owned(), f.len))
                    .collect()
            })
            .map_err(|e| format!("torrent metadata: {e:#}"))?;
        let file_id = select_file(&files, req.file_idx)
            .ok_or_else(|| "torrent contains no files".to_string())?;
        // An AlreadyManaged handle keeps its original output folder
        // (librqbit ignores the new one). Within one mode that is
        // the same folder unless settings changed mid-run; report
        // the real folder, and never let a stream write Downloads.
        let actual_out = handle.output_folder().to_path_buf();
        if mode == TorrentMode::Stream && path_is_within(&actual_out, &downloads) {
            return Err(format!(
                "existing torrent writes to {}, inside the downloads folder {}; \
                 refusing to stream from Downloads",
                actual_out.display(),
                downloads.display()
            ));
        }
        // Narrow to the chosen file. Streaming wants exactly that
        // file (bandwidth for playback, not the season pack); an
        // explicit download unions with files already downloading
        // from the same pack. update_only_files fails while the
        // torrent is still checking existing data, so wait for
        // initialisation first — and propagate failure after pausing,
        // never silently download everything.
        let desired: Option<HashSet<usize>> = match (mode, handle.only_files()) {
            (TorrentMode::Stream, _) => Some([file_id].into_iter().collect()),
            (TorrentMode::Download, Some(existing)) => {
                let mut set: HashSet<usize> = existing.into_iter().collect();
                set.insert(file_id);
                Some(set)
            }
            // Download already fetching every file: keep it that way.
            (TorrentMode::Download, None) if already_managed => None,
            (TorrentMode::Download, None) => Some([file_id].into_iter().collect()),
        };
        if let Some(set) = desired {
            let current: Option<HashSet<usize>> =
                handle.only_files().map(|v| v.into_iter().collect());
            if current.as_ref() != Some(&set) {
                let narrowed = self.rt.block_on(async {
                    handle
                        .wait_until_initialized()
                        .await
                        .map_err(|e| format!("torrent initialisation: {e:#}"))?;
                    session
                        .update_only_files(&handle, &set)
                        .await
                        .map_err(|e| format!("select torrent file: {e:#}"))
                });
                if let Err(e) = narrowed {
                    let _ = self.pause(&handle);
                    return Err(e);
                }
            }
        }
        // Honour the requested paused state even for an
        // AlreadyManaged handle (librqbit ignores `paused` there):
        // replaying a paused stream must actually resume, and a
        // paused download must not keep fetching.
        if paused && !handle.is_paused() {
            let _ = self.pause(&handle);
        } else if !paused && handle.is_paused() {
            self.resume(&handle)?;
        }
        let (file_name, file_len) = files[file_id].clone();
        self.registry.map.lock().unwrap().insert(
            (
                mode == TorrentMode::Download,
                req.info_hash.clone(),
                file_id,
            ),
            handle.clone(),
        );
        if mode == TorrentMode::Stream {
            // Touch cache dir so eviction LRU sees this use, then
            // enforce the cap (protecting this and other live
            // streams) so the cache cannot grow unbounded between
            // plays.
            let _ = filetime_now(&self.cache_root.join(&req.info_hash));
            let protected: HashSet<String> = [req.info_hash.clone()].into_iter().collect();
            self.enforce_cache(&protected);
        }
        Ok(StartedTorrent {
            local_url: format!(
                "http://127.0.0.1:{}{}",
                self.registry.port,
                self.url_path(mode, &req.info_hash, file_id)
            ),
            url_path: self.url_path(mode, &req.info_hash, file_id),
            handle,
            info_hash: req.info_hash.clone(),
            file_id,
            file_name,
            file_len,
            mode,
            output_dir: actual_out,
        })
    }

    pub fn stats(
        &self,
        handle: &ManagedTorrentHandle,
        file_id: usize,
        file_len: u64,
    ) -> TorrentStatsView {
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
                || matches!(s.state, TorrentStatsState::Initializing { paused: true }),
            error: s.error,
        }
    }

    pub fn pause(&self, handle: &ManagedTorrentHandle) -> Result<(), String> {
        let session = self.session_for(self.mode_of(handle))?;
        self.rt
            .block_on(session.pause(handle))
            .map_err(|e| format!("pause torrent: {e:#}"))
    }

    pub fn resume(&self, handle: &ManagedTorrentHandle) -> Result<(), String> {
        let session = self.session_for(self.mode_of(handle))?;
        self.rt
            .block_on(session.unpause(handle))
            .map_err(|e| format!("resume torrent: {e:#}"))
    }

    /// Leaving playback: pause the stream and unregister its URL.
    /// Cache files stay for a fast resume and become evictable;
    /// nothing is written to Downloads and no download entry exists.
    pub fn release_stream(
        &self,
        handle: &ManagedTorrentHandle,
        info_hash: &str,
    ) -> Result<(), String> {
        {
            let mut map = self.registry.map.lock().unwrap();
            map.retain(|(is_download, h, _), _| *is_download || h != info_hash);
        }
        // Already paused is fine (user paused before leaving).
        match self.pause(handle) {
            Ok(()) => Ok(()),
            Err(e) if e.contains("already paused") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Remove from its session; optionally delete files. Also drops
    /// the stream-server registration for that mode only, so
    /// deleting a download never kills a stream of the same torrent.
    pub fn remove(
        &self,
        handle: &ManagedTorrentHandle,
        info_hash: &str,
        delete_files: bool,
    ) -> Result<(), String> {
        let mode = self.mode_of(handle);
        {
            let mut map = self.registry.map.lock().unwrap();
            map.retain(|(is_download, h, _), _| {
                *is_download != (mode == TorrentMode::Download) || h != info_hash
            });
        }
        self.handle_modes
            .lock()
            .unwrap()
            .remove(&(Arc::as_ptr(handle) as usize));
        let session = self.session_for(mode)?;
        let id = librqbit::api::TorrentIdOrHash::Id(handle.id());
        self.rt
            .block_on(session.delete(id, delete_files))
            .map_err(|e| format!("remove torrent: {e:#}"))
    }

    /// Buffering/cache figures for the player card, Stremio-style:
    /// (bytes this torrent holds in the on-disk cache, total cache
    /// bytes, cache cap bytes). Peers/speed/progress come from
    /// `stats()`.
    pub fn cache_usage(&self, handle: &ManagedTorrentHandle) -> (u64, u64, u64) {
        (
            dir_bytes(handle.output_folder()),
            dir_bytes(&self.cache_root),
            cache_cap_bytes(),
        )
    }

    /// Enforce the streaming-cache cap, protecting the given hashes
    /// plus every stream that is not paused. Evicted torrents are
    /// removed from the stream session before their files go, so a
    /// later replay re-adds cleanly instead of trusting a bitfield
    /// whose files were deleted underneath it. Downloads are never
    /// touched: they live outside the cache root.
    pub fn enforce_cache(&self, protected: &HashSet<String>) -> (u64, usize) {
        let mut protected = protected.clone();
        {
            let map = self.registry.map.lock().unwrap();
            for ((is_download, hash, _), handle) in map.iter() {
                if !is_download && !handle.is_paused() {
                    protected.insert(hash.clone());
                }
            }
        }
        let entries = cache_entries(&self.cache_root, &protected);
        let before: u64 = entries.iter().map(|e| e.bytes).sum();
        let evict = plan_eviction(&entries, cache_cap_bytes());
        let mut n = 0;
        for path in &evict {
            let hash = path
                .file_name()
                .map(|f| f.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            // Unregister first so the Range server stops serving it.
            let handle = {
                let mut map = self.registry.map.lock().unwrap();
                let mut found = None;
                map.retain(|(is_download, h, _), handle| {
                    if !is_download && *h == hash {
                        found = Some(handle.clone());
                        false
                    } else {
                        true
                    }
                });
                found
            };
            let mut deleted = false;
            if let (Some(handle), Some(session)) =
                (handle, self.existing_session(TorrentMode::Stream))
            {
                self.handle_modes
                    .lock()
                    .unwrap()
                    .remove(&(Arc::as_ptr(&handle) as usize));
                let id = librqbit::api::TorrentIdOrHash::Id(handle.id());
                deleted = self.rt.block_on(session.delete(id, true)).is_ok();
            }
            if deleted || std::fs::remove_dir_all(path).is_ok() {
                n += 1;
            }
        }
        (before, n)
    }
}

fn filetime_now(path: &Path) -> std::io::Result<()> {
    // Cheap LRU touch: rewrite a marker file inside the cache dir.
    if path.is_dir() {
        std::fs::write(path.join(".origin-last-used"), b"")?;
    }
    Ok(())
}

/// How long one Range body read may wait for a missing piece
/// before the connection is dropped. libmpv reconnects with a fresh
/// Range request, which re-registers the read position; a dead
/// connection must not hold piece prioritisation forever.
const PIECE_WAIT_TIMEOUT: Duration = Duration::from_secs(300);

async fn serve_conn(
    mut sock: tokio::net::TcpStream,
    registry: Arc<StreamRegistry>,
) -> std::io::Result<()> {
    // First-byte latency: headers and the first body chunk are
    // small writes; Nagle + delayed ACK would otherwise add tens
    // of ms on some stacks.
    let _ = sock.set_nodelay(true);
    // Read request headers (bounded, with a deadline so a stalled
    // LAN client cannot hold a task forever).
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let n = match tokio::time::timeout_at(header_deadline, sock.read(&mut chunk)).await {
            Ok(r) => r?,
            Err(_) => return Ok(()),
        };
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
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    // Strip any query string a renderer appends.
    let path = parts.next().unwrap_or("").split('?').next().unwrap_or("");
    let mut range_header: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_header = Some(v.trim().to_string());
            }
        }
    }
    let respond = |status: &str, extra: String| {
        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n{extra}\r\n")
    };
    if method != "GET" && method != "HEAD" {
        sock.write_all(respond("405 Method Not Allowed", "Allow: GET, HEAD\r\n".into()).as_bytes())
            .await?;
        return Ok(());
    }
    // Stream: /<token>/<info_hash>/<file_id>
    // Download (play while downloading): /<token>/d/<info_hash>/<file_id>
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let (is_download, hash_seg, file_seg) = match segs.as_slice() {
        [token, hash, file] if *token == registry.token => (false, *hash, *file),
        [token, d, hash, file] if *token == registry.token && *d == "d" => (true, *hash, *file),
        _ => {
            sock.write_all(respond("404 Not Found", String::new()).as_bytes())
                .await?;
            return Ok(());
        }
    };
    let info_hash = hash_seg.to_ascii_lowercase();
    let Ok(file_id) = file_seg.parse::<usize>() else {
        sock.write_all(respond("404 Not Found", String::new()).as_bytes())
            .await?;
        return Ok(());
    };
    let handle = registry
        .map
        .lock()
        .unwrap()
        .get(&(is_download, info_hash, file_id))
        .cloned();
    let Some(handle) = handle else {
        sock.write_all(respond("404 Not Found", String::new()).as_bytes())
            .await?;
        return Ok(());
    };
    // File name/length from metadata: HEAD must not create a
    // FileStream, because registering one at position 0 would
    // briefly prioritise the head pieces even when the player is
    // about to seek to a resume position.
    let (file_name, len) = handle
        .with_metadata(|m| {
            m.file_infos
                .get(file_id)
                .map(|f| (f.relative_filename.to_string_lossy().into_owned(), f.len))
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let (start, end, status) = match range_header.as_deref().map(|h| parse_range_ex(h, len)) {
        Some(RangeParse::Satisfiable(a, b)) => (a, b, "206 Partial Content"),
        Some(RangeParse::Unsatisfiable) => {
            let extra = format!("Content-Range: bytes */{len}\r\nAccept-Ranges: bytes\r\n");
            sock.write_all(respond("416 Range Not Satisfiable", extra).as_bytes())
                .await?;
            return Ok(());
        }
        // No range, or an invalid one (ignored per RFC 9110): full body.
        _ => (0, len.saturating_sub(1), "200 OK"),
    };
    let body_len = if len == 0 { 0 } else { end - start + 1 };
    // For GET, open and seek the FileStream BEFORE writing headers:
    // the seek registers the read position with librqbit's piece
    // picker (32 MiB lookahead priority), so prioritisation is
    // correct from the first moment, including resume seeks.
    let mut stream = if method == "HEAD" || body_len == 0 {
        None
    } else {
        match handle.clone().stream(file_id).await {
            Ok(mut s) => {
                if s.seek(std::io::SeekFrom::Start(start)).await.is_err() {
                    sock.write_all(
                        respond(
                            "416 Range Not Satisfiable",
                            format!("Content-Range: bytes */{len}\r\n"),
                        )
                        .as_bytes(),
                    )
                    .await?;
                    return Ok(());
                }
                Some(s)
            }
            Err(_) => {
                sock.write_all(
                    respond("503 Service Unavailable", "Retry-After: 2\r\n".into()).as_bytes(),
                )
                .await?;
                return Ok(());
            }
        }
    };
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {body_len}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        content_type_for(&file_name)
    );
    if status.starts_with("206") {
        head.push_str(&format!("Content-Range: bytes {start}-{end}/{len}\r\n"));
    }
    // DLNA renderers like these; harmless for libmpv.
    head.push_str("transferMode.dlna.org: Streaming\r\ncontentFeatures.dlna.org: DLNA.ORG_OP=01;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000\r\n");
    head.push_str("\r\n");
    sock.write_all(head.as_bytes()).await?;
    let Some(stream) = stream.as_mut() else {
        return Ok(()); // HEAD or empty file: headers are the answer
    };
    let mut remaining = body_len;
    let mut buf = vec![0u8; 256 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        // Each connection owns its FileStream, so concurrent seeks
        // (head probe, tail index, playback) proceed independently;
        // librqbit interleaves their piece priorities.
        let n = match tokio::time::timeout(PIECE_WAIT_TIMEOUT, stream.read(&mut buf[..want])).await
        {
            Ok(r) => r?,
            Err(_) => break, // piece never arrived; player reconnects
        };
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
        let again =
            parse_magnet(&magnet_uri(&m.info_hash, m.name.as_deref(), &m.trackers)).unwrap();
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
            CacheEntry {
                path: "old".into(),
                bytes: 600,
                last_used: 1,
                protected: false,
            },
            CacheEntry {
                path: "mid".into(),
                bytes: 600,
                last_used: 2,
                protected: false,
            },
            CacheEntry {
                path: "playing".into(),
                bytes: 600,
                last_used: 0,
                protected: true,
            },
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

    #[test]
    fn range_invalid_vs_unsatisfiable() {
        // Valid but unsatisfiable -> 416.
        assert_eq!(
            parse_range_ex("bytes=1000-", 1000),
            RangeParse::Unsatisfiable
        );
        assert_eq!(
            parse_range_ex("bytes=500-400", 1000),
            RangeParse::Unsatisfiable
        );
        assert_eq!(parse_range_ex("bytes=-0", 1000), RangeParse::Unsatisfiable);
        assert_eq!(parse_range_ex("bytes=0-", 0), RangeParse::Unsatisfiable);
        // Invalid syntax -> ignore, serve 200.
        assert_eq!(parse_range_ex("items=0-1", 1000), RangeParse::Invalid);
        assert_eq!(parse_range_ex("bytes=abc-def", 1000), RangeParse::Invalid);
        assert_eq!(parse_range_ex("bytes=10", 1000), RangeParse::Invalid);
        assert_eq!(parse_range_ex("bytes=-", 1000), RangeParse::Invalid);
        // Suffix larger than the file, and overflowing numbers, clamp.
        assert_eq!(
            parse_range_ex("bytes=-5000", 1000),
            RangeParse::Satisfiable(0, 999)
        );
        assert_eq!(
            parse_range_ex("bytes=0-99999999999999999999999", 1000),
            RangeParse::Satisfiable(0, 999)
        );
        // Multi-range: first range wins.
        assert_eq!(
            parse_range_ex("bytes=0-99,200-299", 1000),
            RangeParse::Satisfiable(0, 99)
        );
    }

    #[test]
    fn cache_and_downloads_stay_separate() {
        let cache = Path::new("/home/u/.cache/origin-rust/torrents");
        let downloads = Path::new("/home/u/Downloads/OriginRust");
        let hash = "88594aaacbde40ef3e2510c47374ec0aa396c08e";
        // Stream lands in cache/<hash>, never in Downloads.
        let out = plan_output_dir(TorrentMode::Stream, cache, downloads, hash, None).unwrap();
        assert_eq!(out, cache.join(hash));
        assert!(!path_is_within(&out, downloads));
        // Explicit download lands in Downloads, never in cache.
        let out = plan_output_dir(TorrentMode::Download, cache, downloads, hash, None).unwrap();
        assert_eq!(out, downloads);
        assert!(!path_is_within(&out, cache));
        // Overlapping configuration is refused, not silently obeyed:
        // cache inside Downloads would turn streaming into a download.
        let bad_cache = Path::new("/home/u/Downloads/OriginRust/cache");
        assert!(plan_output_dir(TorrentMode::Stream, bad_cache, downloads, hash, None).is_err());
        // Download folder inside the evictable cache is refused too.
        let bad_dl = Path::new("/home/u/.cache/origin-rust/torrents/dl");
        assert!(
            plan_output_dir(TorrentMode::Download, cache, downloads, hash, Some(bad_dl)).is_err()
        );
        // Containment is component-wise, not a string prefix.
        assert!(!path_is_within(
            Path::new("/home/u/Downloads2/x"),
            Path::new("/home/u/Downloads")
        ));
        assert!(path_is_within(Path::new("/a/b/../b/c"), Path::new("/a/b")));
        assert!(path_is_within(Path::new("/a/b"), Path::new("/a/b")));
    }

    #[test]
    fn enforce_cache_cap_evicts_oldest_unprotected_on_disk() {
        let root = std::env::temp_dir().join(format!("origin-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (hash, bytes) in [("aaaa", 3000usize), ("bbbb", 3000), ("cccc", 3000)] {
            let dir = root.join(hash);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("movie.mkv"), vec![7u8; bytes]).unwrap();
        }
        // Cap fits roughly one entry (allocated blocks vary by fs,
        // so measure first, then cap below the total).
        let entries = cache_entries(&root, &HashSet::new());
        let total: u64 = entries.iter().map(|e| e.bytes).sum();
        let one = entries.iter().map(|e| e.bytes).max().unwrap();
        let protected: HashSet<String> = ["cccc".to_string()].into_iter().collect();
        let (before, evicted) = enforce_cache_cap(&root, one, &protected);
        assert_eq!(before, total);
        assert_eq!(evicted, 2);
        assert!(root.join("cccc").exists(), "protected entry must stay");
        assert!(!root.join("aaaa").exists());
        assert!(!root.join("bbbb").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Deterministic local end-to-end proof (no swarm needed): create a
/// torrent from `file` (or a directory pack), seed it from a second
/// librqbit session on localhost, then stream it through the real
/// engine + HTTP range server exactly like playback does. Reports
/// time-to-first-frame ingredients (metadata, first body byte,
/// first MiB), Range-server behaviour (HEAD/206/416/suffix/
/// concurrent seeks with byte-exact checks) and proves the stream
/// stayed in the cache and never touched the downloads folder.
/// Returns report lines.
pub fn selftest_local(file: &Path) -> Result<Vec<String>, String> {
    use librqbit::{create_torrent, CreateTorrentOptions};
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
    // Snapshot the downloads folder before streaming: a stream must
    // not create or modify anything there. Path only — calling
    // downloads_dir() here would create it and void the check.
    let downloads_path = downloads_dir_path();
    let downloads_before = dir_bytes(&downloads_path);
    let downloads_existed = downloads_path.exists();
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
        let bytes = created
            .as_bytes()
            .map_err(|e| format!("torrent bytes: {e:#}"))?;
        let hash = created.info_hash().as_string();
        let opts = SessionOptions {
            listen: Some(librqbit::ListenerOptions::default()),
            dht: None,
            disable_trackers: true,
            disable_local_service_discovery: true,
            ..Default::default()
        };
        // librqbit file paths are relative to the output folder
        // without the torrent name, so a directory pack seeds from
        // the directory itself, a single file from its parent.
        let seeder_out = if file.is_dir() {
            file.clone()
        } else {
            parent.clone()
        };
        let session = Session::new_with_opts(seeder_out.clone(), opts)
            .await
            .map_err(|e| format!("seeder session: {e:#}"))?;
        let resp = session
            .add_torrent(
                librqbit::AddTorrent::TorrentFileBytes(bytes),
                Some(AddTorrentOptions {
                    overwrite: true,
                    output_folder: Some(seeder_out.to_string_lossy().into_owned()),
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
        let seed_stats = handle.stats();
        if !seed_stats.finished {
            return Err(format!(
                "seeder does not hold the full torrent ({}/{} bytes); \
                 source layout does not match torrent file paths",
                seed_stats.progress_bytes, seed_stats.total_bytes
            ));
        }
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
        "SELFTEST local seeder hash={info_hash} listen={listen} setup_ms={}",
        t0.elapsed().as_millis()
    ));
    let peer: std::net::SocketAddr = format!("127.0.0.1:{}", listen.port())
        .parse()
        .map_err(|e| format!("peer addr: {e}"))?;
    let t_engine = std::time::Instant::now();
    let engine = TorrentEngine::new()?;
    let engine_ms = t_engine.elapsed().as_millis();
    // file_idx unknown, like a magnet/deep link: the engine must
    // choose the largest video and narrow only_files before any
    // piece downloads, then stream from cache only.
    let req = TorrentRequest {
        info_hash: info_hash.clone(),
        file_idx: None,
        trackers: Vec::new(),
        name: Some(name.clone()),
        initial_peers: vec![peer],
    };
    let t_start = std::time::Instant::now();
    let started = engine.start_stream(&req)?;
    let metadata_ms = t_start.elapsed().as_millis();
    lines.push(format!(
        "SELFTEST local engine_ms={engine_ms} metadata_ms={metadata_ms} file={} len={} file_id={} only_files={:?} mode={:?} output={}",
        started.file_name,
        started.file_len,
        started.file_id,
        started.handle.only_files(),
        started.mode,
        started.output_dir.display()
    ));
    if started.mode != TorrentMode::Stream
        || !path_is_within(&started.output_dir, &engine.cache_root)
        || path_is_within(&started.output_dir, &downloads_path)
    {
        return Err(format!(
            "stream output is not cache-only: {}",
            lines.join(" | ")
        ));
    }
    if started.handle.only_files().as_deref() != Some(&[started.file_id][..]) {
        return Err(format!(
            "only_files not narrowed to chosen file: {}",
            lines.join(" | ")
        ));
    }
    // Source bytes for byte-exact range checks, when locatable:
    // single file, or <pack>/<relative path> for a directory.
    let source = [
        file.join(&started.file_name),
        parent.join(&started.file_name),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .and_then(|p| std::fs::read(p).ok())
    .filter(|b| b.len() as u64 == started.file_len);
    let check_slice = |label: &str, offset: u64, body: &[u8]| -> Result<(), String> {
        if let Some(src) = &source {
            let want = &src[offset as usize..offset as usize + body.len()];
            if want != body {
                return Err(format!("{label}: bytes differ from source at {offset}"));
            }
        }
        Ok(())
    };
    // First MiB through the stream server, timed like playback:
    // first body byte and first-MiB-complete from request start.
    let want_mib = started.file_len.min(1024 * 1024);
    let first = http_request(
        "GET",
        &started.local_url,
        Some(&format!("bytes=0-{}", want_mib.saturating_sub(1))),
    )?;
    check_slice("first-mib", 0, &first.body)?;
    let stats = engine.stats(&started.handle, started.file_id, started.file_len);
    lines.push(format!(
        "SELFTEST local http {} first_byte_ms={} first_mib_ms={} body={} peers={} seeders={} down={} progress={}/{}",
        first.status,
        first.first_body_byte_ms,
        first.total_ms,
        first.body.len(),
        stats.peers_live,
        stats.peers_seeders,
        format_speed_mib(stats.down_mib),
        stats.file_progress_bytes,
        stats.file_total_bytes
    ));
    // HEAD: headers only, correct length, no body.
    let head = http_request("HEAD", &started.local_url, None)?;
    let head_ok = head.status.contains("200")
        && head.body.is_empty()
        && head
            .headers
            .to_ascii_lowercase()
            .contains(&format!("content-length: {}", started.file_len));
    lines.push(format!(
        "SELFTEST local head status={} body={} ok={head_ok}",
        head.status,
        head.body.len()
    ));
    // Unsatisfiable range -> 416 with Content-Range: bytes */len.
    let bad = http_request(
        "GET",
        &started.local_url,
        Some(&format!("bytes={}-", started.file_len + 1000)),
    )?;
    let bad_ok = bad.status.contains("416")
        && bad
            .headers
            .contains(&format!("Content-Range: bytes */{}", started.file_len));
    lines.push(format!(
        "SELFTEST local range416 status={} ok={bad_ok}",
        bad.status
    ));
    // Concurrent seeks: head, middle and suffix tail at once, each
    // byte-exact. The tail/middle pieces are not downloaded yet, so
    // this also exercises seek reprioritisation.
    let len = started.file_len;
    let chunk = 64 * 1024u64.min(len);
    let ranges: Vec<(String, u64, String)> = vec![
        ("head".into(), 0, format!("bytes=0-{}", chunk - 1)),
        (
            "mid".into(),
            len / 2,
            format!("bytes={}-{}", len / 2, len / 2 + chunk - 1),
        ),
        ("tail".into(), len - chunk, format!("bytes=-{chunk}")),
    ];
    let t_seek = std::time::Instant::now();
    let mut threads = Vec::new();
    for (label, offset, range) in ranges {
        let url = started.local_url.clone();
        threads.push(std::thread::spawn(move || {
            let r = http_request("GET", &url, Some(&range))?;
            Ok::<_, String>((label, offset, r))
        }));
    }
    let mut seeks_ok = true;
    for t in threads {
        let (label, offset, r) = t.join().map_err(|_| "seek thread panicked")??;
        let ok = r.status.contains("206") && r.body.len() as u64 == chunk;
        check_slice(&label, offset, &r.body)?;
        seeks_ok &= ok;
        lines.push(format!(
            "SELFTEST local seek {label} offset={offset} status={} body={} first_byte_ms={} ok={ok}",
            r.status,
            r.body.len(),
            r.first_body_byte_ms
        ));
    }
    lines.push(format!(
        "SELFTEST local concurrent_seeks_ms={} ok={seeks_ok}",
        t_seek.elapsed().as_millis()
    ));
    // Cache files on disk (Stremio streaming-server model): the
    // chosen file exists in cache/<hash>/ at full apparent length
    // (sparse, pieces filled as they arrive), allocated bytes grow
    // with downloaded pieces, and no other pack file is fetched.
    fn list_files(dir: &Path, base: &Path, out: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    list_files(&p, base, out);
                } else if let Ok(m) = e.metadata() {
                    out.push(format!(
                        "{} apparent={} allocated={}",
                        p.strip_prefix(base).unwrap_or(&p).display(),
                        m.len(),
                        file_disk_bytes(&m)
                    ));
                }
            }
        }
    }
    let mut cache_files = Vec::new();
    list_files(&started.output_dir, &started.output_dir, &mut cache_files);
    cache_files.sort();
    let (cached_bytes, cache_total, cache_cap) = engine.cache_usage(&started.handle);
    let chosen_apparent = std::fs::metadata(started.file_path())
        .map(|m| m.len())
        .unwrap_or(0);
    lines.push(format!(
        "SELFTEST local cache_files=[{}] cached_bytes={cached_bytes} cache_total={cache_total} cache_cap={cache_cap}",
        cache_files.join(", ")
    ));
    let cache_on_disk_ok = chosen_apparent == started.file_len && cached_bytes > 0;
    // Pause/resume and release: after release the URL is dead and
    // the torrent is paused, cache kept, Downloads untouched.
    let pause_ok = engine.pause(&started.handle).is_ok();
    let resume_ok = engine.resume(&started.handle).is_ok();
    let release_ok = engine
        .release_stream(&started.handle, &started.info_hash)
        .is_ok();
    let after_release = http_request("HEAD", &started.local_url, None)?;
    // Replay in the same engine: cached pieces are reused, the URL
    // works again, and progress is already there before any read.
    let t_replay = std::time::Instant::now();
    let replayed = engine.start_stream(&req)?;
    let replay_progress = engine
        .stats(&replayed.handle, replayed.file_id, replayed.file_len)
        .file_progress_bytes;
    let replay_first = http_request(
        "GET",
        &replayed.local_url,
        Some(&format!("bytes=0-{}", want_mib.saturating_sub(1))),
    )?;
    check_slice("replay-first-mib", 0, &replay_first.body)?;
    lines.push(format!(
        "SELFTEST local replay_same_engine progress_before_read={replay_progress}/{} first_byte_ms={} first_mib_ms={} total_ms={}",
        replayed.file_len,
        replay_first.first_body_byte_ms,
        replay_first.total_ms,
        t_replay.elapsed().as_millis()
    ));
    let _ = engine.release_stream(&replayed.handle, &replayed.info_hash);
    drop(replayed);
    drop(started);
    drop(engine);
    // Replay after an app restart (fresh engine, same cache dir):
    // metadata comes from the peer again, then the piece check
    // finds the cached pieces on disk instead of re-downloading.
    let engine2 = TorrentEngine::new()?;
    let t_replay2 = std::time::Instant::now();
    let replayed2 = engine2.start_stream(&req)?;
    let replay2_progress = engine2
        .stats(&replayed2.handle, replayed2.file_id, replayed2.file_len)
        .file_progress_bytes;
    let replay2_first = http_request(
        "GET",
        &replayed2.local_url,
        Some(&format!("bytes=0-{}", want_mib.saturating_sub(1))),
    )?;
    check_slice("replay-restart-first-mib", 0, &replay2_first.body)?;
    lines.push(format!(
        "SELFTEST local replay_fresh_engine progress_before_read={replay2_progress}/{} first_byte_ms={} first_mib_ms={} total_ms={}",
        replayed2.file_len,
        replay2_first.first_body_byte_ms,
        replay2_first.total_ms,
        t_replay2.elapsed().as_millis()
    ));
    let replay_ok = replay_progress >= want_mib
        && replay2_progress >= want_mib
        && replay_first.body.len() as u64 == want_mib
        && replay2_first.body.len() as u64 == want_mib;
    let downloads_after = dir_bytes(&downloads_path);
    let downloads_untouched =
        downloads_after == downloads_before && downloads_path.exists() == downloads_existed;
    lines.push(format!(
        "SELFTEST local pause={pause_ok} resume={resume_ok} release={release_ok} url_after_release={} downloads_untouched={downloads_untouched} total_ms={}",
        after_release.status,
        t0.elapsed().as_millis()
    ));
    if first.body.len() as u64 == want_mib
        && first.status.contains("206")
        && head_ok
        && bad_ok
        && seeks_ok
        && cache_on_disk_ok
        && replay_ok
        && downloads_untouched
        && after_release.status.contains("404")
    {
        lines.push("SELFTEST PASS".into());
        Ok(lines)
    } else {
        Err(format!("selftest checks failed: {}", lines.join(" | ")))
    }
}

/// One HTTP request against the stream server (selftests).
pub struct HttpProbe {
    pub status: String,
    pub headers: String,
    pub body: Vec<u8>,
    /// Milliseconds from request start to the first *body* byte
    /// (-1 when there is no body); headers arrive earlier and do
    /// not count as a frame.
    pub first_body_byte_ms: i64,
    pub total_ms: u128,
}

pub fn http_request(method: &str, url: &str, range: Option<&str>) -> Result<HttpProbe, String> {
    use std::io::{Read, Write};
    let (hostport, path) = url
        .strip_prefix("http://")
        .and_then(|r| r.split_once('/'))
        .map(|(h, p)| (h.to_string(), format!("/{p}")))
        .ok_or_else(|| format!("bad url {url}"))?;
    let t0 = std::time::Instant::now();
    let mut sock = std::net::TcpStream::connect(&hostport).map_err(|e| e.to_string())?;
    sock.set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|e| e.to_string())?;
    let range_line = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {hostport}\r\n{range_line}Connection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut first_body: Option<i64> = None;
    let mut header = String::new();
    let mut body: Vec<u8> = Vec::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut in_body = false;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match sock.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if in_body {
                    if first_body.is_none() && n > 0 {
                        first_body = Some(t0.elapsed().as_millis() as i64);
                    }
                    body.extend_from_slice(&buf[..n]);
                } else {
                    pending.extend_from_slice(&buf[..n]);
                    if let Some(pos) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                        header = String::from_utf8_lossy(&pending[..pos]).into_owned();
                        let rest = &pending[pos + 4..];
                        if !rest.is_empty() {
                            first_body = Some(t0.elapsed().as_millis() as i64);
                            body.extend_from_slice(rest);
                        }
                        in_body = true;
                    }
                }
            }
            Err(e) => return Err(format!("http read: {e}")),
        }
    }
    Ok(HttpProbe {
        status: header.lines().next().unwrap_or("").to_string(),
        headers: header,
        body,
        first_body_byte_ms: first_body.unwrap_or(-1),
        total_ms: t0.elapsed().as_millis(),
    })
}

/// Minimal HTTP Range GET used by selftests. Returns (body bytes,
/// status line, seconds to first body byte).
pub fn http_range_get(url: &str, want: u64) -> Result<(u64, String, f64), String> {
    let probe = http_request(
        "GET",
        url,
        Some(&format!("bytes=0-{}", want.saturating_sub(1))),
    )?;
    Ok((
        probe.body.len() as u64,
        probe.status,
        probe.first_body_byte_ms as f64 / 1000.0,
    ))
}
