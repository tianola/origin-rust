//! Phase 3: Live TV — M3U playlists, Xtream Codes, XMLTV EPG.
//!
//! Ships empty: no bundled channel lists, pirate or otherwise. The
//! user adds their own M3U URL/file or Xtream login; credentials are
//! DPAPI-protected (session.rs) and never logged — error strings here
//! never embed a URL that may carry a username/password.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use crate::session;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Channel {
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub tvg_id: Option<String>,
}

impl Channel {
    /// Stable favourite identity (name+group; URLs can rotate tokens).
    pub fn fav_key(&self) -> String {
        format!("{}|{}", self.group.to_lowercase(), self.name.to_lowercase())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TvSource {
    /// "m3u-url" | "m3u-file" | "xtream"
    pub kind: String,
    /// M3U URL or file path, or Xtream server base.
    pub location: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub epg_url: String,
}

impl TvSource {
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "xtream" => format!("Xtream · {}", host_of(&self.location)),
            "m3u-file" => format!("M3U file · {}", self.location),
            _ => format!("M3U · {}", host_of(&self.location)),
        }
    }
}

pub fn host_of(url: &str) -> String {
    let after = url.split("://").nth(1).unwrap_or(url);
    after.split(['/', '?']).next().unwrap_or("").to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TvConfig {
    pub sources: Vec<TvSource>,
    #[serde(default)]
    pub favourites: HashSet<String>,
}

impl TvConfig {
    pub fn load() -> TvConfig {
        session::load_protected("livetv.bin")
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = session::save_protected("livetv.bin", &bytes);
        }
    }
}

// ---- M3U parsing --------------------------------------------------------

#[derive(Debug, Default)]
pub struct M3uPlaylist {
    pub channels: Vec<Channel>,
    pub epg_url: Option<String>,
}

fn attr(line: &str, key: &str) -> Option<String> {
    // key="value" or key=value (unquoted ends at space/comma)
    let pat = format!("{key}=");
    let start = line.find(&pat)? + pat.len();
    let rest = &line[start..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else {
        let end = rest.find([' ', ',']).unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

/// Parse an M3U/M3U8 playlist. Tolerant: CRLF, missing #EXTM3U header,
/// attributes in any order, #EXTGRP, option lines skipped.
pub fn parse_m3u(text: &str) -> M3uPlaylist {
    let mut out = M3uPlaylist::default();
    let mut pending: Option<Channel> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTM3U") {
            out.epg_url = attr(rest, "x-tvg-url").or_else(|| attr(rest, "url-tvg"));
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let name = rest
                .rsplit_once(',')
                .map(|(_, n)| n.trim().to_string())
                .unwrap_or_default();
            pending = Some(Channel {
                name,
                url: String::new(),
                group: attr(rest, "group-title").unwrap_or_default(),
                logo: attr(rest, "tvg-logo").filter(|s| !s.is_empty()),
                tvg_id: attr(rest, "tvg-id").filter(|s| !s.is_empty()),
            });
            continue;
        }
        if let Some(group) = line.strip_prefix("#EXTGRP:") {
            if let Some(ch) = &mut pending {
                if ch.group.is_empty() {
                    ch.group = group.trim().to_string();
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // A stream URL line.
        let mut ch = pending.take().unwrap_or_default();
        if ch.name.is_empty() {
            ch.name = line
                .rsplit('/')
                .next()
                .unwrap_or(line)
                .split(['?', '#'])
                .next()
                .unwrap_or(line)
                .to_string();
        }
        ch.url = line.to_string();
        out.channels.push(ch);
    }
    out
}

// ---- Xtream Codes --------------------------------------------------------

fn pct(s: &str) -> String {
    crate::discover::pct(s)
}

pub fn xtream_api_url(server: &str, user: &str, pass: &str, action: &str) -> String {
    format!(
        "{}/player_api.php?username={}&password={}&action={}",
        server.trim_end_matches('/'),
        pct(user),
        pct(pass),
        action
    )
}

pub fn xtream_stream_url(server: &str, user: &str, pass: &str, stream_id: &str) -> String {
    format!(
        "{}/live/{}/{}/{}.m3u8",
        server.trim_end_matches('/'),
        pct(user),
        pct(pass),
        stream_id
    )
}

pub fn xtream_epg_url(server: &str, user: &str, pass: &str) -> String {
    format!(
        "{}/xmltv.php?username={}&password={}",
        server.trim_end_matches('/'),
        pct(user),
        pct(pass)
    )
}

/// Parse get_live_categories -> id -> name.
pub fn parse_xtream_categories(
    json: &str,
) -> Result<std::collections::HashMap<String, String>, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "Xtream categories: bad answer".to_string())?;
    let mut map = std::collections::HashMap::new();
    if let Some(rows) = v.as_array() {
        for row in rows {
            let id = row
                .get("category_id")
                .map(|i| {
                    i.as_str()
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| i.to_string())
                })
                .unwrap_or_default();
            let name = row
                .get("category_name")
                .and_then(|n| n.as_str())
                .unwrap_or("")
                .to_string();
            if !id.is_empty() {
                map.insert(id, name);
            }
        }
    }
    Ok(map)
}

/// Parse get_live_streams into channels (stream URLs built from the
/// user's own server/login; never logged).
pub fn parse_xtream_streams(
    json: &str,
    server: &str,
    user: &str,
    pass: &str,
    categories: &std::collections::HashMap<String, String>,
) -> Result<Vec<Channel>, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|_| "Xtream streams: bad answer".to_string())?;
    let rows = v
        .as_array()
        .ok_or_else(|| "Xtream login rejected or no live streams".to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let id = row
            .get("stream_id")
            .map(|i| {
                i.as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| i.to_string())
            })
            .unwrap_or_default();
        let name = row
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let cat_id = row
            .get("category_id")
            .map(|i| {
                i.as_str()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| i.to_string())
            })
            .unwrap_or_default();
        out.push(Channel {
            name,
            url: xtream_stream_url(server, user, pass, &id),
            group: categories.get(&cat_id).cloned().unwrap_or_default(),
            logo: row
                .get("stream_icon")
                .and_then(|i| i.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            tvg_id: row
                .get("epg_channel_id")
                .and_then(|i| i.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
        });
    }
    Ok(out)
}

// ---- XMLTV EPG -----------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct Programme {
    pub channel: String,
    pub title: String,
    pub start_ms: i64,
    pub stop_ms: i64,
}

#[derive(Debug, Default)]
pub struct Epg {
    pub programmes: Vec<Programme>,
}

/// XMLTV time "20261229190000 +0200" -> epoch ms (offset honoured,
/// missing offset treated as UTC).
pub fn xmltv_time_ms(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 14 {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, sec) = (
        num(0, 4)?,
        num(4, 6)?,
        num(6, 8)?,
        num(8, 10)?,
        num(10, 12)?,
        num(12, 14)?,
    );
    // days from civil (Howard Hinnant's algorithm)
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = if yy >= 0 { yy } else { yy - 399 } / 400;
    let yoe = yy - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut ms = (((days * 24 + h) * 60 + mi) * 60 + sec) * 1000;
    if let Some(off) = s.get(15..) {
        let off = off.trim();
        if off.len() >= 5 {
            let sign = if off.starts_with('-') { -1 } else { 1 };
            if let (Ok(oh), Ok(om)) = (off[1..3].parse::<i64>(), off[3..5].parse::<i64>()) {
                ms -= sign * (oh * 60 + om) * 60_000;
            }
        }
    }
    Some(ms)
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Minimal XMLTV parser (programme elements only; titles + times).
/// Handles the real-world shape without an XML dependency.
pub fn parse_xmltv(text: &str) -> Epg {
    let mut epg = Epg::default();
    let mut rest = text;
    while let Some(start) = rest.find("<programme") {
        rest = &rest[start..];
        let Some(tag_end) = rest.find('>') else { break };
        let tag = &rest[..tag_end];
        let channel = attr(tag, "channel").unwrap_or_default();
        let start_ms = attr(tag, "start")
            .and_then(|s| xmltv_time_ms(&s))
            .unwrap_or(0);
        let stop_ms = attr(tag, "stop")
            .and_then(|s| xmltv_time_ms(&s))
            .unwrap_or(0);
        let body_end = rest.find("</programme>").unwrap_or(rest.len());
        let body = &rest[tag_end..body_end];
        let title = body
            .find("<title")
            .and_then(|t| {
                let after = &body[t..];
                let open = after.find('>')? + 1;
                let close = after.find("</title>")?;
                Some(xml_unescape(after[open..close].trim()))
            })
            .unwrap_or_default();
        if !channel.is_empty() && start_ms > 0 {
            epg.programmes.push(Programme {
                channel,
                title,
                start_ms,
                stop_ms,
            });
        }
        rest = &rest[body_end.min(rest.len())..];
        if rest.is_empty() {
            break;
        }
    }
    epg.programmes.sort_by_key(|p| p.start_ms);
    epg
}

impl Epg {
    /// (now, next) programme titles for a channel tvg-id at `now_ms`.
    pub fn now_next(&self, tvg_id: &str, now_ms: i64) -> (Option<&Programme>, Option<&Programme>) {
        let mut now = None;
        let mut next = None;
        for p in self.programmes.iter().filter(|p| p.channel == tvg_id) {
            if p.start_ms <= now_ms && now_ms < p.stop_ms {
                now = Some(p);
            } else if p.start_ms > now_ms {
                next = Some(p);
                break;
            }
        }
        (now, next)
    }
}

/// Decompress a gzip EPG body when the URL/body says so.
pub fn maybe_gunzip(bytes: &[u8]) -> Vec<u8> {
    if bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        use std::io::Read;
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(bytes)
            .read_to_end(&mut out)
            .is_ok()
        {
            return out;
        }
    }
    bytes.to_vec()
}

// ---- filtering -----------------------------------------------------------

pub fn groups(channels: &[Channel]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for ch in channels {
        if !ch.group.is_empty() && !seen.contains(&ch.group) {
            seen.push(ch.group.clone());
        }
    }
    seen.sort();
    seen
}

/// Visible channels: group filter ("All" / "Favourites" / group name)
/// + search text, favourites first within the result.
pub fn visible<'a>(
    channels: &'a [Channel],
    group: &str,
    search: &str,
    favourites: &HashSet<String>,
) -> Vec<&'a Channel> {
    let q = search.trim().to_lowercase();
    let mut out: Vec<&Channel> = channels
        .iter()
        .filter(|ch| match group {
            "All" => true,
            "Favourites" => favourites.contains(&ch.fav_key()),
            g => ch.group == g,
        })
        .filter(|ch| q.is_empty() || ch.name.to_lowercase().contains(&q))
        .collect();
    out.sort_by_key(|ch| !favourites.contains(&ch.fav_key()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const M3U: &str = "#EXTM3U x-tvg-url=\"https://example.com/epg.xml.gz\"\r\n\
        #EXTINF:-1 tvg-id=\"ert1.gr\" tvg-logo=\"https://example.com/ert.png\" group-title=\"Greek\",ERT1 HD\r\n\
        https://example.com/ert1.m3u8\r\n\
        #EXTINF:-1 group-title=\"News\",World News\r\n\
        #EXTGRP:News\r\n\
        https://example.com/news.m3u8\n\
        https://example.com/bare.m3u8\n";

    #[test]
    fn m3u_parses_channels_and_epg_hint() {
        let p = parse_m3u(M3U);
        assert_eq!(p.channels.len(), 3);
        assert_eq!(p.epg_url.as_deref(), Some("https://example.com/epg.xml.gz"));
        assert_eq!(p.channels[0].name, "ERT1 HD");
        assert_eq!(p.channels[0].group, "Greek");
        assert_eq!(p.channels[0].tvg_id.as_deref(), Some("ert1.gr"));
        assert_eq!(p.channels[2].name, "bare.m3u8");
    }

    #[test]
    fn xtream_urls_and_parse() {
        assert_eq!(
            xtream_stream_url("http://srv.example:8080/", "u s", "p@ss", "42"),
            "http://srv.example:8080/live/u%20s/p%40ss/42.m3u8"
        );
        let cats =
            parse_xtream_categories(r#"[{"category_id":"1","category_name":"Greek"}]"#).unwrap();
        let chans = parse_xtream_streams(
            r#"[{"stream_id":42,"name":"ERT1","category_id":"1","stream_icon":"","epg_channel_id":"ert1.gr"}]"#,
            "http://srv.example:8080",
            "user",
            "pass",
            &cats,
        )
        .unwrap();
        assert_eq!(chans[0].group, "Greek");
        assert!(chans[0].url.ends_with("/live/user/pass/42.m3u8"));
    }

    #[test]
    fn xmltv_now_next_with_offset() {
        // 19:00 +0200 = 17:00 UTC
        let start = xmltv_time_ms("20261229190000 +0200").unwrap();
        assert_eq!(start, xmltv_time_ms("20261229170000 +0000").unwrap());
        let xml = format!(
            "<tv><programme start=\"20261229190000 +0200\" stop=\"20261229200000 +0200\" channel=\"ert1.gr\"><title>News &amp; Weather</title></programme>\
             <programme start=\"20261229200000 +0200\" stop=\"20261229210000 +0200\" channel=\"ert1.gr\"><title>Film</title></programme></tv>"
        );
        let epg = parse_xmltv(&xml);
        let (now, next) = epg.now_next("ert1.gr", start + 60_000);
        assert_eq!(now.unwrap().title, "News & Weather");
        assert_eq!(next.unwrap().title, "Film");
    }

    #[test]
    fn visible_filters_group_search_favourites_first() {
        let p = parse_m3u(M3U);
        let mut favs = HashSet::new();
        favs.insert(p.channels[1].fav_key());
        let all = visible(&p.channels, "All", "", &favs);
        assert_eq!(all[0].name, "World News");
        let greek = visible(&p.channels, "Greek", "ert", &favs);
        assert_eq!(greek.len(), 1);
        let fav = visible(&p.channels, "Favourites", "", &favs);
        assert_eq!(fav.len(), 1);
        assert_eq!(
            groups(&p.channels),
            vec!["Greek".to_string(), "News".to_string()]
        );
    }

    #[test]
    fn gzip_epg_round_trip() {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(b"<tv></tv>").unwrap();
        let gz = enc.finish().unwrap();
        assert_eq!(maybe_gunzip(&gz), b"<tv></tv>");
        assert_eq!(maybe_gunzip(b"plain"), b"plain");
    }
}
