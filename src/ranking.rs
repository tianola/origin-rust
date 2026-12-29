//! Transparent best-stream heuristic.
//!
//! Addons describe streams in free text ("1080p WEB-DL 👤 340 💾 1.4 GB").
//! We parse what is actually there — quality, seeders, size — and score
//! deterministically. The picker shows the parsed facts next to the
//! "Best pick" label, so the choice is explainable, never magic.
//! Direct (playable now) beats torrent (engine in Phase 2) beats
//! external provider pages; within a class, higher quality wins, then
//! more seeders, then a sane size (not a 200 MB 1080p, not 80 GB).

use crate::addon::Stream;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StreamClass {
    Direct = 0,
    Torrent = 1,
    External = 2,
    Other = 3,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamFacts {
    pub class: Option<StreamClass>,
    /// Vertical resolution class: 2160 / 1080 / 720 / 480 / 0 unknown.
    pub quality: u32,
    pub seeders: Option<u64>,
    pub size_bytes: Option<u64>,
    pub hdr: bool,
    pub dolby_vision: bool,
    pub cached: bool,
    pub dual_audio: bool,
    /// hevc/av1/h264 bonus class: 2 hevc/av1, 1 h264, 0 unknown.
    pub codec: u32,
    /// remux/bluray/web-dl source class 3/2/1/0.
    pub source_class: u32,
}

/// User preferences for the automatic best-source picker (0.9.0).
#[derive(Debug, Clone, Copy)]
pub struct Prefs {
    /// 0 = auto (best available), else preferred vertical res.
    pub preferred_quality: u32,
    /// 0 = no cap.
    pub max_size_gb: f64,
}
impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            preferred_quality: 0,
            max_size_gb: 0.0,
        }
    }
}

pub fn classify(st: &Stream) -> StreamClass {
    if st.is_direct() {
        StreamClass::Direct
    } else if st.info_hash.is_some() {
        StreamClass::Torrent
    } else if st.external_url.is_some() || st.yt_id.is_some() {
        StreamClass::External
    } else {
        StreamClass::Other
    }
}

fn haystack(st: &Stream) -> String {
    let mut s = String::new();
    for part in [&st.name, &st.title, &st.description] {
        if let Some(v) = part {
            s.push_str(v);
            s.push('\n');
        }
    }
    if let Some(f) = &st.behavior_hints.filename {
        s.push_str(f);
    }
    s.to_lowercase()
}

pub fn parse_facts(st: &Stream) -> StreamFacts {
    let text = haystack(st);
    let quality = if text.contains("2160") || text.contains("4k") || text.contains("uhd") {
        2160
    } else if text.contains("1440") {
        1440
    } else if text.contains("1080") {
        1080
    } else if text.contains("720") {
        720
    } else if text.contains("480") || text.contains("576") {
        480
    } else if text.contains("360") {
        360
    } else {
        0
    };
    StreamFacts {
        class: Some(classify(st)),
        quality,
        seeders: parse_seeders(&text),
        size_bytes: parse_size(&text),
        hdr: text.contains("hdr") || text.contains("dolby vision") || text.contains(" dv "),
        dolby_vision: text.contains("dolby vision")
            || text.contains(" dv ")
            || text.contains("dovi"),
        cached: text.contains("cached") || text.contains("[rd+]") || text.contains("⚡"),
        dual_audio: text.contains("dual")
            || text.contains("multi audio")
            || text.contains("multi-audio"),
        codec: if text.contains("hevc")
            || text.contains("x265")
            || text.contains("av1")
            || text.contains("h.265")
        {
            2
        } else if text.contains("x264") || text.contains("h.264") || text.contains("avc") {
            1
        } else {
            0
        },
        source_class: if text.contains("remux") {
            3
        } else if text.contains("bluray") || text.contains("blu-ray") {
            2
        } else if text.contains("web-dl") || text.contains("webdl") || text.contains("webrip") {
            1
        } else {
            0
        },
    }
}

/// Seeders appear as "👤 340", "seeders: 340", "S: 340" in addon text.
fn parse_seeders(text: &str) -> Option<u64> {
    for marker in ["👤", "seeders", "seeds", "seed"] {
        if let Some(pos) = text.find(marker) {
            let rest = &text[pos + marker.len()..];
            if let Some(n) = first_number(rest) {
                return Some(n as u64);
            }
        }
    }
    None
}

/// Sizes appear as "💾 1.4 GB", "size: 700 MB", "1.4GB".
fn parse_size(text: &str) -> Option<u64> {
    for (unit, mult) in [
        ("tb", 1_099_511_627_776f64),
        ("gb", 1_073_741_824f64),
        ("mb", 1_048_576f64),
        ("kb", 1024f64),
    ] {
        let mut from = 0;
        while let Some(pos) = text[from..].find(unit) {
            let at = from + pos;
            // number immediately before the unit (allow one space)
            let before = text[..at].trim_end();
            let num_str: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            if let Ok(n) = num_str.replace(',', ".").parse::<f64>() {
                if n > 0.0 {
                    return Some((n * mult) as u64);
                }
            }
            from = at + unit.len();
        }
    }
    None
}

fn first_number(text: &str) -> Option<f64> {
    let mut cur = String::new();
    for c in text.chars().take(24) {
        if c.is_ascii_digit() || (c == '.' && !cur.is_empty()) {
            cur.push(c);
        } else if !cur.is_empty() {
            break;
        }
    }
    cur.parse().ok()
}

/// Deterministic score; higher is better. Class dominates, then
/// quality, seeders (log-ish buckets), then size sanity.
pub fn score(facts: &StreamFacts) -> i64 {
    score_with(facts, &Prefs::default())
}

pub fn score_with(facts: &StreamFacts, prefs: &Prefs) -> i64 {
    let class = facts.class.unwrap_or(StreamClass::Other) as i64;
    let mut s: i64 = (3 - class) * 1_000_000;
    s += facts.quality as i64 * 20;
    if facts.hdr {
        s += 2_500;
    }
    if let Some(seeders) = facts.seeders {
        // 0..~5000 seeders -> 0..~8500 points, saturating
        s += ((seeders as f64 + 1.0).ln() * 1000.0) as i64;
    }
    if let Some(size) = facts.size_bytes {
        let gb = size as f64 / 1_073_741_824.0;
        // Sweet spot 0.7–15 GB for a feature; penalise extremes gently.
        if (0.7..=15.0).contains(&gb) {
            s += 1_500;
        } else if gb < 0.2 {
            s -= 4_000;
        } else if gb > 40.0 {
            s -= 2_000;
        }
    }
    if facts.dolby_vision {
        s += 1_800;
    }
    if facts.cached {
        s += 20_000;
    }
    if facts.dual_audio {
        s += 900;
    }
    s += facts.codec as i64 * 700;
    s += facts.source_class as i64 * 800;
    // Dead swarm is a hard demotion for auto-pick (fallback still lists it).
    if facts.class == Some(StreamClass::Torrent) {
        match facts.seeders {
            Some(0) => s -= 60_000,
            Some(n) if n < 3 => s -= 25_000,
            _ => {}
        }
    }
    if prefs.preferred_quality > 0 && facts.quality > 0 {
        let diff = (facts.quality as i64 - prefs.preferred_quality as i64).abs();
        s -= diff * 30;
        if facts.quality == prefs.preferred_quality {
            s += 5_000;
        }
    }
    if prefs.max_size_gb > 0.0 {
        if let Some(size) = facts.size_bytes {
            if size as f64 / 1_073_741_824.0 > prefs.max_size_gb {
                s -= 80_000;
            }
        }
    }
    s
}

/// Fallback decision: swarm dead/slow -> try next source.
pub fn should_fallback(
    elapsed_secs: f32,
    seeders: Option<u64>,
    downloaded_bytes: u64,
    first_frame: bool,
) -> bool {
    if first_frame {
        return false;
    }
    if elapsed_secs > 25.0 && downloaded_bytes == 0 {
        return true;
    }
    if elapsed_secs > 15.0 && seeders == Some(0) && downloaded_bytes == 0 {
        return true;
    }
    false
}

/// Human explanation of the parsed facts, shown beside "Best pick".
pub fn explain(facts: &StreamFacts) -> String {
    let mut parts: Vec<String> = Vec::new();
    match facts.class {
        Some(StreamClass::Direct) => parts.push("direct play".into()),
        Some(StreamClass::Torrent) => parts.push("torrent".into()),
        Some(StreamClass::External) => parts.push("provider page".into()),
        _ => {}
    }
    if facts.quality > 0 {
        parts.push(format!("{}p", facts.quality));
    }
    if facts.dolby_vision {
        parts.push("Dolby Vision".into());
    } else if facts.hdr {
        parts.push("HDR".into());
    }
    if facts.cached {
        parts.push("cached".into());
    }
    if let Some(n) = facts.seeders {
        parts.push(format!("{n} seeders"));
    }
    if let Some(size) = facts.size_bytes {
        parts.push(format_size(size));
    }
    if parts.is_empty() {
        "no quality info from addon".into()
    } else {
        parts.join(" · ")
    }
}

pub fn format_size(bytes: u64) -> String {
    let gb = bytes as f64 / 1_073_741_824.0;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / 1_048_576.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(json: &str) -> Stream {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn parses_quality_seeders_size() {
        let st = stream(
            r#"{"infoHash":"abc","name":"Addon 1080p","title":"Movie.1080p.WEB-DL 👤 340 💾 1.4 GB"}"#,
        );
        let f = parse_facts(&st);
        assert_eq!(f.quality, 1080);
        assert_eq!(f.seeders, Some(340));
        assert_eq!(f.size_bytes, Some((1.4 * 1_073_741_824f64) as u64));
        assert_eq!(f.class, Some(StreamClass::Torrent));
        let st = stream(
            r#"{"url":"https://a.example/v.mkv","title":"2160p HDR seeders: 12 size: 14 GB"}"#,
        );
        let f = parse_facts(&st);
        assert_eq!(f.quality, 2160);
        assert!(f.hdr);
        assert_eq!(f.seeders, Some(12));
        assert_eq!(f.class, Some(StreamClass::Direct));
    }

    #[test]
    fn ranking_prefers_direct_then_quality_then_seeders() {
        let direct_720 = parse_facts(&stream(r#"{"url":"https://a.example/v","title":"720p"}"#));
        let torrent_2160 = parse_facts(&stream(
            r#"{"infoHash":"x","title":"2160p 👤 9000 💾 20 GB"}"#,
        ));
        assert!(
            score(&direct_720) > score(&torrent_2160),
            "playable now wins"
        );
        let a = parse_facts(&stream(
            r#"{"url":"https://a.example/v","title":"1080p 👤 10 💾 2 GB"}"#,
        ));
        let b = parse_facts(&stream(
            r#"{"url":"https://a.example/v","title":"1080p 👤 800 💾 2 GB"}"#,
        ));
        assert!(score(&b) > score(&a));
        let c = parse_facts(&stream(
            r#"{"url":"https://a.example/v","title":"720p 👤 800 💾 1 GB"}"#,
        ));
        assert!(score(&a) > score(&c), "quality beats seeders at same class");
        assert!(explain(&b).contains("1080p"));
        assert!(explain(&b).contains("800 seeders"));
    }

    #[test]
    fn auto_best_prefers_seeded_cached_and_prefs() {
        let dead = parse_facts(&stream(
            r#"{"infoHash":"a","title":"2160p DV remux 👤 0 💾 40 GB"}"#,
        ));
        let alive = parse_facts(&stream(
            r#"{"infoHash":"b","title":"1080p WEB-DL x265 👤 1240 💾 2.1 GB"}"#,
        ));
        assert!(score(&alive) > score(&dead), "dead swarm demoted");
        let cached = parse_facts(&stream(
            r#"{"infoHash":"c","title":"1080p cached ⚡ 👤 5 💾 2 GB"}"#,
        ));
        assert!(score(&cached) > score(&alive) - 20_000);
        let prefs = Prefs {
            preferred_quality: 1080,
            max_size_gb: 10.0,
        };
        let huge = parse_facts(&stream(
            r#"{"infoHash":"d","title":"2160p 👤 5000 💾 60 GB"}"#,
        ));
        assert!(score_with(&alive, &prefs) > score_with(&huge, &prefs));
        assert!(should_fallback(26.0, Some(10), 0, false));
        assert!(should_fallback(16.0, Some(0), 0, false));
        assert!(!should_fallback(30.0, Some(0), 0, true));
        assert!(!should_fallback(5.0, Some(0), 0, false));
    }
}
