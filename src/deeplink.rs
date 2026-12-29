//! Deep-link parsing for externally supplied URIs (0.8.0, piece B).
//!
//! Everything that arrives here is hostile until proven otherwise: a
//! browser, another app, or a web page can hand us any string through
//! the `magnet:` / `stremio:` protocol handlers or the command line.
//! This module is pure (no I/O, no network) so every rule is unit
//! tested, including the hostile-input cases.
//!
//! Accepted forms:
//! - `magnet:?xt=urn:btih:<40-hex|32-base32>` (BitTorrent v1), with
//!   optional `dn=` display name and `tr=` trackers.
//! - `magnet:?xt=urn:btmh:1220<64-hex>` (BitTorrent v2 multihash), and
//!   `urn:btih:<64-hex>` as a tolerated v2 spelling. A magnet may carry
//!   both a v1 and a v2 hash (hybrid torrent).
//! - `stremio://<host>[/<path>]/manifest.json` — addon install link,
//!   normalised to the equivalent `https://` manifest URL.
//! - `https://<host>[/<path>]/manifest.json` — same, pasted directly.
//!   `http://` is accepted only for localhost / 127.0.0.1 (local addon
//!   development), matching `addons::validate_install_url`.
//! - `stremio://detail/<movie|series|channel|tv>/<id>` and the
//!   `stremio:///detail/...` spelling — title detail link. Episode ids
//!   keep their `tt…:season:episode` colons.
//!
//! Everything else is rejected: `javascript:`, `file:`, `data:`, any
//! other scheme, non-ASCII (homograph) schemes, embedded control
//! characters, oversized input, `..` path traversal (raw or
//! percent-encoded), userinfo in hosts, and magnets without a valid
//! infohash. Tracker lists are capped and deduplicated.
//!
//! Integration: `main.rs` should run every argv / protocol-handler
//! argument through [`parse`] before acting on it, and must never pass
//! the raw string to a shell, `Command`, or the torrent engine.

/// Hard cap on the whole URI. Real magnets with many trackers are far
/// below this; anything bigger is abuse or a paste accident.
pub const MAX_URI_LEN: usize = 16_384;
/// Display names longer than this are truncated, not rejected.
pub const MAX_NAME_CHARS: usize = 512;
/// Tracker cap: excess trackers are dropped and flagged, not an error.
pub const MAX_TRACKERS: usize = 50;
/// Cap on a single tracker URL.
pub const MAX_TRACKER_LEN: usize = 2_048;
/// Cap on a detail-link id.
pub const MAX_ID_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLink {
    Magnet(MagnetLink),
    /// Normalised `https://…/manifest.json` (or localhost `http://`)
    /// URL ready for the existing addon install flow. A query string,
    /// if the link carried one, is preserved — it may hold the addon's
    /// user configuration, so treat the whole URL as a secret
    /// afterwards (never log it; see `addons.rs`).
    AddonInstall {
        manifest_url: String,
    },
    Detail {
        media_type: String,
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagnetLink {
    /// BitTorrent v1 infohash, 40 lowercase hex chars.
    pub v1: Option<String>,
    /// BitTorrent v2 infohash, 64 lowercase hex chars (SHA-256).
    pub v2: Option<String>,
    /// Sanitised `dn=` display name (controls stripped, length capped).
    pub name: Option<String>,
    /// Validated, deduplicated `tr=` trackers, at most [`MAX_TRACKERS`].
    pub trackers: Vec<String>,
    /// True when the magnet carried more trackers than the cap.
    pub trackers_truncated: bool,
}

impl MagnetLink {
    /// The hash existing v1-only code paths should use, if any.
    /// `torrent::parse_magnet` understands only `urn:btih:` today, so a
    /// v2-only magnet cannot be played yet — surface that honestly in
    /// the UI instead of failing inside the engine.
    pub fn primary_v1(&self) -> Option<&str> {
        self.v1.as_deref()
    }

    pub fn is_v2_only(&self) -> bool {
        self.v1.is_none() && self.v2.is_some()
    }

    /// Canonical magnet URI rebuilt from validated parts only. Safe to
    /// hand to `torrent::parse_magnet` / librqbit; never contains the
    /// raw input.
    pub fn to_magnet_uri(&self) -> String {
        let mut uri = String::from("magnet:?");
        let mut first = true;
        let mut push = |uri: &mut String, part: String| {
            if !first {
                uri.push('&');
            }
            first = false;
            uri.push_str(&part);
        };
        if let Some(v1) = &self.v1 {
            push(&mut uri, format!("xt=urn:btih:{v1}"));
        }
        if let Some(v2) = &self.v2 {
            push(&mut uri, format!("xt=urn:btmh:1220{v2}"));
        }
        if let Some(name) = &self.name {
            push(&mut uri, format!("dn={}", pct_encode(name)));
        }
        for tr in &self.trackers {
            push(&mut uri, format!("tr={}", pct_encode(tr)));
        }
        uri
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkError {
    Empty,
    TooLong,
    /// Control character (incl. NUL/CR/LF) or interior whitespace.
    ControlChars,
    /// No `scheme:` prefix, or a non-ASCII / malformed scheme
    /// (covers unicode-homograph schemes such as `mаgnet:`).
    BadScheme,
    /// Well-formed scheme we deliberately do not handle
    /// (`javascript:`, `file:`, `data:`, …). Carries the scheme only.
    UnsupportedScheme(String),
    /// Magnet without any valid `xt=urn:btih:` / `urn:btmh:` hash.
    MissingInfoHash,
    /// Structurally invalid for its scheme; message is user-safe and
    /// never echoes the hostile input back.
    Malformed(&'static str),
}

impl std::fmt::Display for DeepLinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeepLinkError::Empty => write!(f, "empty link"),
            DeepLinkError::TooLong => write!(f, "link is too long"),
            DeepLinkError::ControlChars => {
                write!(f, "link contains control characters or spaces")
            }
            DeepLinkError::BadScheme => write!(f, "link has no valid scheme"),
            DeepLinkError::UnsupportedScheme(s) => {
                write!(f, "unsupported link scheme: {s}")
            }
            DeepLinkError::MissingInfoHash => {
                write!(f, "magnet link has no valid info hash")
            }
            DeepLinkError::Malformed(why) => write!(f, "malformed link: {why}"),
        }
    }
}

impl std::error::Error for DeepLinkError {}

/// Parse an externally supplied URI into a validated [`DeepLink`].
pub fn parse(input: &str) -> Result<DeepLink, DeepLinkError> {
    let uri = input.trim();
    if uri.is_empty() {
        return Err(DeepLinkError::Empty);
    }
    if uri.len() > MAX_URI_LEN {
        return Err(DeepLinkError::TooLong);
    }
    // Any interior whitespace/control (incl. encoded-looking raw bytes
    // the OS may pass through) is rejected before scheme handling, so
    // `java\tscript:` style smuggling cannot reach a later stage.
    if uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(DeepLinkError::ControlChars);
    }
    let (scheme_raw, rest) = uri.split_once(':').ok_or(DeepLinkError::BadScheme)?;
    // Scheme must be plain ASCII per RFC 3986. A homograph scheme
    // (Cyrillic а, full-width letters, …) fails here, never matches.
    if scheme_raw.is_empty()
        || !scheme_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
    {
        return Err(DeepLinkError::BadScheme);
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    match scheme.as_str() {
        "magnet" => parse_magnet(rest).map(DeepLink::Magnet),
        "stremio" => parse_stremio(rest),
        "https" => parse_manifest_url("https", rest)
            .map(|manifest_url| DeepLink::AddonInstall { manifest_url }),
        "http" => parse_manifest_url("http", rest)
            .map(|manifest_url| DeepLink::AddonInstall { manifest_url }),
        other => Err(DeepLinkError::UnsupportedScheme(other.to_string())),
    }
}

/// Cheap pre-check for argv scanning: does this argument even claim to
/// be one of our links? Full validation still requires [`parse`].
pub fn looks_like_deep_link(input: &str) -> bool {
    let lower = input.trim().to_ascii_lowercase();
    lower.starts_with("magnet:") || lower.starts_with("stremio:")
}

// ---- magnet --------------------------------------------------------------

fn parse_magnet(rest: &str) -> Result<MagnetLink, DeepLinkError> {
    let query = rest.strip_prefix('?').ok_or(DeepLinkError::Malformed(
        "magnet link must start with magnet:?",
    ))?;
    let mut v1: Option<String> = None;
    let mut v2: Option<String> = None;
    let mut name: Option<String> = None;
    let mut trackers: Vec<String> = Vec::new();
    let mut trackers_truncated = false;

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            continue; // valueless junk parameter: ignore, never guess
        };
        let value =
            pct_decode_strict(value).ok_or(DeepLinkError::Malformed("invalid percent-encoding"))?;
        match key {
            "xt" => {
                if let Some(hash) = value.strip_prefix("urn:btih:") {
                    if let Some(h) = normalize_v1(hash) {
                        v1.get_or_insert(h);
                    } else if let Some(h) = normalize_v2(hash) {
                        // Tolerated spelling: 64-hex under btih.
                        v2.get_or_insert(h);
                    }
                } else if let Some(hash) = value.strip_prefix("urn:btmh:") {
                    // Multihash: 0x12 (sha2-256) + 0x20 (32 bytes) + hash.
                    if let Some(h) = hash.strip_prefix("1220").and_then(normalize_v2) {
                        v2.get_or_insert(h);
                    }
                }
                // Other xt= URNs (sha1/ed2k/…) are ignored.
            }
            "dn" => {
                if name.is_none() {
                    let cleaned: String = value
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(MAX_NAME_CHARS)
                        .collect();
                    let cleaned = cleaned.trim().to_string();
                    if !cleaned.is_empty() {
                        name = Some(cleaned);
                    }
                }
            }
            "tr" => {
                if is_valid_tracker(&value) && !trackers.contains(&value) {
                    if trackers.len() < MAX_TRACKERS {
                        trackers.push(value);
                    } else {
                        trackers_truncated = true;
                    }
                }
            }
            // ws/xs/kt and unknown parameters are deliberately dropped:
            // web seeds and exact sources are extra fetch surface we do
            // not need for playback.
            _ => {}
        }
    }

    if v1.is_none() && v2.is_none() {
        return Err(DeepLinkError::MissingInfoHash);
    }
    Ok(MagnetLink {
        v1,
        v2,
        name,
        trackers,
        trackers_truncated,
    })
}

fn normalize_v1(hash: &str) -> Option<String> {
    if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(hash.to_ascii_lowercase());
    }
    if hash.len() == 32 {
        // Base32 (RFC 4648, no padding) spelling of the 20-byte hash.
        let bytes = base32_decode(hash)?;
        if bytes.len() == 20 {
            return Some(bytes.iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    None
}

fn normalize_v2(hash: &str) -> Option<String> {
    if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hash.to_ascii_lowercase())
    } else {
        None
    }
}

fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 5 / 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a',
            b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        } as u32;
        buffer = (buffer << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn is_valid_tracker(s: &str) -> bool {
    if s.len() > MAX_TRACKER_LEN || s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = s.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "udp" | "http" | "https" | "ws" | "wss") {
        return false;
    }
    // Host part must exist and carry no userinfo.
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.contains('@')
}

// ---- stremio:// + manifest URLs ------------------------------------------

fn parse_stremio(rest: &str) -> Result<DeepLink, DeepLinkError> {
    // Forms: stremio://host/path/manifest.json
    //        stremio://detail/movie/tt123
    //        stremio:///detail/movie/tt123
    let after = rest.strip_prefix("//").ok_or(DeepLinkError::Malformed(
        "stremio link must start with stremio://",
    ))?;

    if let Some(detail) = after
        .strip_prefix("detail/")
        .or_else(|| after.strip_prefix("/detail/"))
    {
        return parse_detail(detail);
    }
    // Anything else must be an addon install link; it is upgraded to
    // https (the stremio:// scheme is just a launcher for the manifest).
    parse_manifest_url("https", &format!("//{after}"))
        .map(|manifest_url| DeepLink::AddonInstall { manifest_url })
}

fn parse_detail(detail: &str) -> Result<DeepLink, DeepLinkError> {
    // Optional query/fragment on a detail link carries nothing we use.
    let detail = detail.split(['?', '#']).next().unwrap_or("");
    let mut parts = detail.splitn(2, '/');
    let media_type = parts.next().unwrap_or("");
    let raw_id = parts
        .next()
        .ok_or(DeepLinkError::Malformed("detail link is missing its id"))?;
    if !matches!(media_type, "movie" | "series" | "channel" | "tv") {
        return Err(DeepLinkError::Malformed("unknown detail media type"));
    }
    let id =
        pct_decode_strict(raw_id).ok_or(DeepLinkError::Malformed("invalid percent-encoding"))?;
    if id.is_empty()
        || id.len() > MAX_ID_LEN
        || id.contains("..")
        || id.starts_with('.')
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
    {
        return Err(DeepLinkError::Malformed("invalid detail id"));
    }
    Ok(DeepLink::Detail {
        media_type: media_type.to_string(),
        id,
    })
}

/// Validate `//host[:port][/path]/manifest.json[?query]` for `scheme`
/// and rebuild it from validated parts. `rest` includes the `//`.
fn parse_manifest_url(scheme: &str, rest: &str) -> Result<String, DeepLinkError> {
    let after = rest
        .strip_prefix("//")
        .ok_or(DeepLinkError::Malformed("manifest URL must contain //host"))?;
    let (host_port, path_query) = match after.find('/') {
        Some(i) => (&after[..i], &after[i..]),
        None => (after, ""),
    };
    let (host, port) = split_host_port(host_port)?;
    validate_host(host)?;
    if scheme == "http" && !is_local_host(host) {
        return Err(DeepLinkError::Malformed(
            "http manifest URLs are only allowed for localhost",
        ));
    }
    let (path, query) = match path_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_query, None),
    };
    if path.contains('#') {
        return Err(DeepLinkError::Malformed(
            "manifest URL must not contain a fragment",
        ));
    }
    // Path traversal, raw or percent-encoded, never reaches the
    // network layer.
    for segment in path.split('/') {
        let decoded = pct_decode_strict(segment)
            .ok_or(DeepLinkError::Malformed("invalid percent-encoding"))?;
        if decoded == ".."
            || decoded == "."
            || decoded.contains("..")
            || decoded.contains('/')
            || decoded.contains('\\')
        {
            return Err(DeepLinkError::Malformed("manifest URL path traversal"));
        }
        if decoded.chars().any(|c| c.is_control()) {
            return Err(DeepLinkError::ControlChars);
        }
    }
    if !path.ends_with("/manifest.json") {
        return Err(DeepLinkError::Malformed(
            "addon link must end with /manifest.json",
        ));
    }
    if let Some(q) = query {
        if q.is_empty() || q.contains('#') {
            return Err(DeepLinkError::Malformed("invalid manifest URL query"));
        }
        // Query may carry addon config secrets: keep it verbatim
        // (already control/space-free) but never log the result.
    }
    let mut url = format!("{scheme}://{host}");
    if let Some(port) = port {
        url.push_str(&format!(":{port}"));
    }
    url.push_str(path);
    if let Some(q) = query {
        url.push('?');
        url.push_str(q);
    }
    Ok(url)
}

fn split_host_port(host_port: &str) -> Result<(&str, Option<u16>), DeepLinkError> {
    if host_port.is_empty() || host_port.contains('@') {
        // Userinfo (user:pass@host) is a credential-smuggling vector.
        return Err(DeepLinkError::Malformed("invalid manifest host"));
    }
    if let Some(rest) = host_port.strip_prefix('[') {
        // IPv6 literal: [::1] or [::1]:port
        let (host, tail) = rest
            .split_once(']')
            .ok_or(DeepLinkError::Malformed("invalid IPv6 host"))?;
        let port = match tail {
            "" => None,
            t => Some(
                t.strip_prefix(':')
                    .and_then(|p| p.parse::<u16>().ok())
                    .filter(|p| *p > 0)
                    .ok_or(DeepLinkError::Malformed("invalid port"))?,
            ),
        };
        // Re-wrap for URL reconstruction via a leak-free trick: the
        // caller formats host directly, so return the bracketed form
        // by slicing the original.
        let bracketed = &host_port[..host.len() + 2];
        return Ok((bracketed, port));
    }
    match host_port.rsplit_once(':') {
        Some((host, port_str)) if !port_str.is_empty() => {
            let port: u16 = port_str
                .parse()
                .ok()
                .filter(|p| *p > 0)
                .ok_or(DeepLinkError::Malformed("invalid port"))?;
            Ok((host, Some(port)))
        }
        _ => Ok((host_port, None)),
    }
}

fn validate_host(host: &str) -> Result<(), DeepLinkError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.is_empty() || bare.len() > 253 {
        return Err(DeepLinkError::Malformed("invalid manifest host"));
    }
    if bare.contains(':') {
        // IPv6 literal: hex digits, colons and dots only.
        if bare
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
        {
            return Ok(());
        }
        return Err(DeepLinkError::Malformed("invalid IPv6 host"));
    }
    // DNS name / IPv4 / localhost: ASCII labels only. IDN must arrive
    // punycode-encoded; raw unicode hosts are a homograph vector.
    for label in bare.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(DeepLinkError::Malformed("invalid manifest host"));
        }
    }
    Ok(())
}

fn is_local_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    bare.eq_ignore_ascii_case("localhost") || bare == "127.0.0.1" || bare == "::1"
}

// ---- percent coding --------------------------------------------------------

/// Strict percent-decoding: a bare `%` or non-hex escape is an error,
/// and the decoded bytes must be valid UTF-8.
fn pct_decode_strict(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = s.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: &str = "88594aaacbde40ef3e2510c47374ec0aa396c08e";
    const V2: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    fn magnet(uri: &str) -> MagnetLink {
        match parse(uri) {
            Ok(DeepLink::Magnet(m)) => m,
            other => panic!("expected magnet, got {other:?}"),
        }
    }

    #[test]
    fn magnet_v1_name_and_trackers() {
        let m = magnet(&format!(
            "magnet:?xt=urn:btih:{V1}&dn=Big%20Buck%20Bunny&tr=udp%3A%2F%2Ftracker.example.org%3A80%2Fannounce&tr=https%3A%2F%2Ft2.example.org%2Fannounce"
        ));
        assert_eq!(m.v1.as_deref(), Some(V1));
        assert_eq!(m.v2, None);
        assert_eq!(m.name.as_deref(), Some("Big Buck Bunny"));
        assert_eq!(m.trackers.len(), 2);
        assert!(!m.trackers_truncated);
        assert!(m
            .to_magnet_uri()
            .starts_with(&format!("magnet:?xt=urn:btih:{V1}")));
    }

    #[test]
    fn magnet_v1_base32_and_uppercase_hex() {
        // 32-char base32 spelling of a 20-byte hash.
        // '=' padding is not valid in a magnet hash.
        assert_eq!(
            parse("magnet:?xt=urn:btih:MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43U="),
            Err(DeepLinkError::MissingInfoHash)
        );
        let upper = magnet(&format!("magnet:?xt=urn:btih:{}", V1.to_uppercase()));
        assert_eq!(upper.v1.as_deref(), Some(V1));
        let b32 = magnet("magnet:?xt=urn:btih:MFRGGZDFMZTWQ2LKNNWG23TPOBYXE43U");
        assert_eq!(
            b32.v1.as_deref(),
            Some("6162636465666768696a6b6c6d6e6f7071727374")
        );
    }

    #[test]
    fn magnet_v2_btmh_and_hybrid() {
        let m = magnet(&format!("magnet:?xt=urn:btmh:1220{V2}"));
        assert_eq!(m.v2.as_deref(), Some(V2));
        assert!(m.is_v2_only());
        assert!(m.to_magnet_uri().contains(&format!("xt=urn:btmh:1220{V2}")));
        let hybrid = magnet(&format!("magnet:?xt=urn:btih:{V1}&xt=urn:btmh:1220{V2}"));
        assert_eq!(hybrid.v1.as_deref(), Some(V1));
        assert_eq!(hybrid.v2.as_deref(), Some(V2));
        // Wrong multihash prefix is not a v2 hash.
        assert_eq!(
            parse(&format!("magnet:?xt=urn:btmh:1111{V2}")),
            Err(DeepLinkError::MissingInfoHash)
        );
    }

    #[test]
    fn magnet_missing_or_bad_hash_rejected() {
        assert_eq!(
            parse("magnet:?dn=no-hash"),
            Err(DeepLinkError::MissingInfoHash)
        );
        assert_eq!(
            parse("magnet:?xt=urn:btih:not-a-hash"),
            Err(DeepLinkError::MissingInfoHash)
        );
        assert_eq!(
            parse("magnet:"),
            Err(DeepLinkError::Malformed(
                "magnet link must start with magnet:?"
            ))
        );
    }

    #[test]
    fn magnet_tracker_cap_and_dedupe_and_scheme_filter() {
        let mut uri = format!("magnet:?xt=urn:btih:{V1}");
        for i in 0..80 {
            uri.push_str(&format!(
                "&tr=udp%3A%2F%2Ft{i}.example.org%3A6969%2Fannounce"
            ));
        }
        uri.push_str("&tr=udp%3A%2F%2Ft0.example.org%3A6969%2Fannounce"); // dupe
        uri.push_str("&tr=javascript%3Aalert(1)"); // hostile tracker scheme
        uri.push_str("&tr=file%3A%2F%2F%2Fetc%2Fpasswd");
        let m = magnet(&uri);
        assert_eq!(m.trackers.len(), MAX_TRACKERS);
        assert!(m.trackers_truncated);
        assert!(m.trackers.iter().all(|t| t.starts_with("udp://")));
    }

    #[test]
    fn magnet_name_sanitised_and_capped() {
        let long = "A".repeat(2_000);
        let m = magnet(&format!("magnet:?xt=urn:btih:{V1}&dn={long}"));
        assert_eq!(
            m.name.as_ref().map(|n| n.chars().count()),
            Some(MAX_NAME_CHARS)
        );
        // Percent-encoded NUL/newline in the name are stripped.
        let m = magnet(&format!("magnet:?xt=urn:btih:{V1}&dn=evil%00%0Aname"));
        assert_eq!(m.name.as_deref(), Some("evilname"));
    }

    #[test]
    fn stremio_addon_install_link_upgraded_to_https() {
        assert_eq!(
            parse("stremio://addons.example.com/cfg/manifest.json"),
            Ok(DeepLink::AddonInstall {
                manifest_url: "https://addons.example.com/cfg/manifest.json".into()
            })
        );
        assert_eq!(
            parse("https://addons.example.com/manifest.json?cfg=abc"),
            Ok(DeepLink::AddonInstall {
                manifest_url: "https://addons.example.com/manifest.json?cfg=abc".into()
            })
        );
        // http only for local development addons.
        assert!(parse("http://localhost:7000/manifest.json").is_ok());
        assert!(parse("http://127.0.0.1:7000/manifest.json").is_ok());
        assert!(parse("http://addons.example.com/manifest.json").is_err());
    }

    #[test]
    fn stremio_detail_links() {
        assert_eq!(
            parse("stremio://detail/movie/tt0111161"),
            Ok(DeepLink::Detail {
                media_type: "movie".into(),
                id: "tt0111161".into()
            })
        );
        assert_eq!(
            parse("stremio:///detail/series/tt0903747:1:2"),
            Ok(DeepLink::Detail {
                media_type: "series".into(),
                id: "tt0903747:1:2".into()
            })
        );
        assert!(parse("stremio://detail/movie/").is_err());
        assert!(parse("stremio://detail/evil/tt1").is_err());
    }

    #[test]
    fn hostile_schemes_rejected() {
        for uri in [
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "file:///etc/passwd",
            "file://C:/Windows/System32/calc.exe",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x",
        ] {
            assert!(
                matches!(
                    parse(uri),
                    Err(DeepLinkError::UnsupportedScheme(_)) | Err(DeepLinkError::ControlChars)
                ),
                "{uri} must be rejected"
            );
        }
    }

    #[test]
    fn homograph_and_malformed_schemes_rejected() {
        // Cyrillic а in "magnet", full-width letters, leading digit.
        assert_eq!(
            parse("m\u{0430}gnet:?xt=urn:btih:x"),
            Err(DeepLinkError::BadScheme)
        );
        assert_eq!(parse("\u{FF4D}agnet:?xt=x"), Err(DeepLinkError::BadScheme));
        assert_eq!(parse("1magnet:?xt=x"), Err(DeepLinkError::BadScheme));
        assert_eq!(parse("no-scheme-at-all"), Err(DeepLinkError::BadScheme));
        assert_eq!(parse(""), Err(DeepLinkError::Empty));
        assert_eq!(parse("   "), Err(DeepLinkError::Empty));
    }

    #[test]
    fn control_chars_and_oversized_rejected() {
        assert_eq!(
            parse(&format!("magnet:?xt=urn:btih:{V1}\r\nInjected: x")),
            Err(DeepLinkError::ControlChars)
        );
        assert_eq!(
            parse("magnet:?xt=urn:btih:\u{0000}"),
            Err(DeepLinkError::ControlChars)
        );
        assert_eq!(
            parse("java\tscript:alert(1)"),
            Err(DeepLinkError::ControlChars)
        );
        let huge = format!("magnet:?xt=urn:btih:{V1}&dn={}", "A".repeat(MAX_URI_LEN));
        assert_eq!(parse(&huge), Err(DeepLinkError::TooLong));
    }

    #[test]
    fn path_traversal_and_userinfo_rejected() {
        for uri in [
            "stremio://addons.example.com/../manifest.json",
            "stremio://addons.example.com/%2e%2e/manifest.json",
            "stremio://addons.example.com/%2E%2E%2fmanifest.json",
            "https://user:pass@addons.example.com/manifest.json",
            "stremio://detail/movie/..%2f..%2fetc",
            "stremio://detail/movie/....//tt1",
            "https://addons.example.com/manifest.json#fragment",
            "https://addons.example.com/not-a-manifest.json",
            "https://exa mple.com/manifest.json",
            "https://-bad-.example.com/manifest.json",
            "https://addons.example.com:99999/manifest.json",
            "https://addons.example.com:0/manifest.json",
        ] {
            assert!(parse(uri).is_err(), "{uri} must be rejected");
        }
    }

    #[test]
    fn bad_percent_encoding_rejected() {
        assert!(parse(&format!("magnet:?xt=urn:btih:{V1}&dn=%zz")).is_err());
        assert!(parse(&format!("magnet:?xt=urn:btih:{V1}&dn=%2")).is_err());
        assert!(parse("https://a.example.com/%zz/manifest.json").is_err());
    }

    #[test]
    fn looks_like_deep_link_is_only_a_precheck() {
        assert!(looks_like_deep_link("magnet:?xt=urn:btih:x"));
        assert!(looks_like_deep_link("  STREMIO://detail/movie/tt1"));
        assert!(!looks_like_deep_link("--bench"));
        assert!(!looks_like_deep_link("https://example.com/manifest.json"));
    }
}
