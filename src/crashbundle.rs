//! Local crash / support bundle (0.8.0, piece B).
//!
//! Builds a plain folder (no zip dependency, nothing uploaded) that
//! the user can review and share manually — attach it to an issue
//! they open, or not. There is **no network code in this module** and
//! no automatic reporting: see docs/PRIVACY.md.
//!
//! Bundle contents:
//! - `README.txt` — what this is, "review before sharing", how to send.
//! - `system.txt` — app version, OS string and GPU/renderer string
//!   supplied by the caller, all passed through [`redact`].
//! - `settings-summary.json` — the secret-free backup export
//!   (`backup::export_backup`) with the download dir redacted.
//! - `log-tail.txt` — the tail of `origin-rust.log`, redacted.
//! - `manifest.txt` — file list with sizes, so the user sees exactly
//!   what would be shared.
//!
//! Redaction is defence-in-depth, not a guarantee: the app is already
//! designed to never log secrets (authKey, transport URLs, tokens).
//! [`redact`] additionally scrubs emails, credential-looking
//! key=value / JSON pairs, bearer tokens, URL query strings, and the
//! username inside home-directory paths. The README tells the user to
//! read the files before sharing regardless.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::backup::{self, AddonRef};
use crate::settings::Settings;

/// Default number of log lines included.
pub const DEFAULT_LOG_TAIL_LINES: usize = 500;
/// Hard cap on bytes read from the log tail, whatever its size.
pub const MAX_LOG_TAIL_BYTES: u64 = 256 * 1024;

pub struct BundleInput<'a> {
    /// e.g. `env!("CARGO_PKG_VERSION")`.
    pub app_version: &'a str,
    /// e.g. "Windows 11 x64" — caller-supplied, redacted on write.
    pub os: &'a str,
    /// GL renderer string if known ("Radeon RX 580 Series …").
    pub gpu: Option<&'a str>,
    /// Path to `origin-rust.log`, if it exists.
    pub log_path: Option<&'a Path>,
    pub log_tail_lines: usize,
    pub settings: Option<&'a Settings>,
    /// Sanitised addon references (names/hosts only in practice).
    pub addons: &'a [AddonRef],
    /// ISO-8601 timestamp for the folder name / README
    /// (`storage::now_iso()`), keeping this module clock-free.
    pub created_at: &'a str,
}

#[derive(Debug, Clone)]
pub struct BundleReport {
    pub dir: PathBuf,
    /// File names written, in manifest order.
    pub files: Vec<String>,
    /// True when a log file was found and included.
    pub log_included: bool,
}

/// Create `<parent>/origin-rust-crash-<timestamp>/` and fill it.
/// `parent` is chosen by the user (e.g. via a save dialog or the
/// Downloads folder); this function never picks a hidden location.
pub fn build_bundle(parent: &Path, input: &BundleInput) -> std::io::Result<BundleReport> {
    let stamp = sanitize_stamp(input.created_at);
    let dir = unique_dir(parent, &format!("origin-rust-crash-{stamp}"))?;
    std::fs::create_dir_all(&dir)?;

    let mut files: Vec<String> = Vec::new();
    fn write_file(
        dir: &Path,
        files: &mut Vec<String>,
        name: &str,
        contents: &str,
    ) -> std::io::Result<()> {
        let mut f = File::create(dir.join(name))?;
        f.write_all(contents.as_bytes())?;
        files.push(name.to_string());
        Ok(())
    }

    write_file(&dir, &mut files, "README.txt", &readme_text(input))?;
    write_file(&dir, &mut files, "system.txt", &system_text(input))?;

    if let Some(settings) = input.settings {
        // Reuse the secret-free backup export, then redact the whole
        // document anyway: the download dir can contain the Windows
        // username, and a support bundle is shared more widely than a
        // personal backup.
        let doc = backup::export_backup_json(settings, input.addons, input.created_at);
        write_file(&dir, &mut files, "settings-summary.json", &redact(&doc))?;
    }

    let mut log_included = false;
    if let Some(log_path) = input.log_path {
        if let Ok(tail) = read_log_tail(log_path, input.log_tail_lines) {
            write_file(&dir, &mut files, "log-tail.txt", &redact(&tail))?;
            log_included = true;
        }
    }

    // Manifest last, listing itself too, with final sizes.
    let mut manifest = String::from("Origin Rust support bundle contents\n");
    let mut names = files.clone();
    names.push("manifest.txt".to_string());
    for name in &names {
        let size = if name == "manifest.txt" {
            0 // its own size is not meaningful; listed for completeness
        } else {
            std::fs::metadata(dir.join(name))
                .map(|m| m.len())
                .unwrap_or(0)
        };
        manifest.push_str(&format!("{name}\t{size} bytes\n"));
    }
    if !log_included {
        manifest.push_str("(no log file was found, so log-tail.txt is absent)\n");
    }
    write_file(&dir, &mut files, "manifest.txt", &manifest)?;

    Ok(BundleReport {
        dir,
        files,
        log_included,
    })
}

fn sanitize_stamp(created_at: &str) -> String {
    // 2026-12-29T18:00:00.000Z -> 20261229-180000 ; anything hostile
    // (path separators, dots) is dropped, never interpreted.
    let digits: String = created_at
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if digits.is_empty() {
        "unknown-time".to_string()
    } else {
        digits
    }
}

fn unique_dir(parent: &Path, base: &str) -> std::io::Result<PathBuf> {
    let mut candidate = parent.join(base);
    let mut n = 2;
    while candidate.exists() {
        candidate = parent.join(format!("{base}-{n}"));
        n += 1;
        if n > 100 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "could not find a free bundle folder name",
            ));
        }
    }
    Ok(candidate)
}

fn readme_text(input: &BundleInput) -> String {
    format!(
        "Origin Rust support bundle\n\
         Created: {}\n\
         App version: {}\n\
         \n\
         This folder was created locally on your PC. Nothing has been\n\
         sent anywhere: Origin Rust has no telemetry and no automatic\n\
         crash reporting.\n\
         \n\
         Before sharing it with anyone:\n\
         1. Open every file and read it. Emails, tokens and your\n\
            Windows username have been scrubbed automatically, but\n\
            only you can decide what you are comfortable sharing.\n\
         2. Delete anything you do not want to share.\n\
         3. Attach the remaining files to the issue or message you\n\
            choose to send. If a file contains a password, authKey\n\
            or addon URL with a token, do not share it - report that\n\
            privately instead (see SECURITY.md).\n",
        input.created_at, input.app_version
    )
}

fn system_text(input: &BundleInput) -> String {
    let gpu = input.gpu.unwrap_or("(unknown)");
    redact(&format!(
        "app: origin-rust {}\nos: {}\ngpu/renderer: {}\ncreated: {}\n",
        input.app_version, input.os, gpu, input.created_at
    ))
}

/// Read at most the last [`MAX_LOG_TAIL_BYTES`] of the log and keep
/// the last `lines` lines. Lossy UTF-8: a torn final line from a
/// crash must not make the whole bundle fail.
pub fn read_log_tail(path: &Path, lines: usize) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(MAX_LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let all: Vec<&str> = text.lines().collect();
    let keep_from = all.len().saturating_sub(lines.max(1));
    let mut tail = all[keep_from..].join("\n");
    if !tail.is_empty() {
        tail.push('\n');
    }
    Ok(tail)
}

// ---- redaction ---------------------------------------------------------------

const REDACTED: &str = "[redacted]";

/// Credential-looking keys whose values are scrubbed in
/// `key=value`, `key: value` and `"key": "value"` forms.
const SECRET_KEYS: &[&str] = &[
    "authkey",
    "auth_key",
    "password",
    "passwd",
    "tmdb_key",
    "tmdbkey",
    "api_key",
    "apikey",
    "trakt_client_secret",
    "trakt_access_token",
    "trakt_refresh_token",
    "client_secret",
    "access_token",
    "refresh_token",
    "token",
    "secret",
    "authorization",
    "cookie",
    "transporturl",
    "transport_url",
];

/// Scrub secrets and personal identifiers from text destined for a
/// support bundle. Pure and heavily tested; see module docs for the
/// "defence-in-depth, still review it" contract.
pub fn redact(text: &str) -> String {
    // Bearer first: otherwise "Authorization: Bearer <token>" would
    // redact only the word Bearer and leave the token behind.
    let mut out = redact_bearer(text);
    out = redact_secret_pairs(&out);
    out = redact_url_queries(&out);
    out = redact_emails(&out);
    out = redact_home_paths(&out);
    out
}

fn is_value_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '"' | '\'' | ',' | '}' | ']' | ')' | ';' | '&')
}

fn redact_secret_pairs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < text.len() {
        // Find the earliest secret-key occurrence at or after i that
        // is followed by a separator (= or :) and a value.
        let mut found: Option<(usize, usize)> = None; // (key_start, value_start)
        for key in SECRET_KEYS {
            let mut search_from = i;
            while let Some(pos) = lower[search_from..].find(key) {
                let key_start = search_from + pos;
                let after_key = key_start + key.len();
                // Word boundary before the key (so "tokenizer" and
                // "secretary" do not match "token"/"secret").
                let before_ok = key_start == 0
                    || !lower.as_bytes()[key_start - 1].is_ascii_alphanumeric()
                        && lower.as_bytes()[key_start - 1] != b'_';
                let after_ok = after_key >= lower.len()
                    || !lower.as_bytes()[after_key].is_ascii_alphanumeric()
                        && lower.as_bytes()[after_key] != b'_';
                if before_ok && after_ok {
                    // Skip optional closing quote, spaces, = or :,
                    // spaces, optional opening quote.
                    let mut j = after_key;
                    let skip = |mut j: usize, pred: &dyn Fn(u8) -> bool| {
                        while j < bytes.len() && pred(bytes[j]) {
                            j += 1;
                        }
                        j
                    };
                    j = skip(j, &|b| b == b'"' || b == b'\'');
                    j = skip(j, &|b| b == b' ' || b == b'\t');
                    if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                        j += 1;
                        j = skip(j, &|b| b == b' ' || b == b'\t');
                        j = skip(j, &|b| b == b'"' || b == b'\'');
                        if j < text.len() {
                            let cand = (key_start, j);
                            if found.map_or(true, |(fs, _)| key_start < fs) {
                                found = Some(cand);
                            }
                            break;
                        }
                    }
                }
                search_from = key_start + key.len();
                if search_from >= lower.len() {
                    break;
                }
            }
        }
        let Some((key_start, value_start)) = found else {
            out.push_str(&text[i..]);
            break;
        };
        out.push_str(&text[i..value_start]);
        let _ = key_start;
        // Consume the value token.
        let mut end = value_start;
        while end < text.len() {
            let c = text[end..].chars().next().unwrap();
            if !is_value_char(c) {
                break;
            }
            end += c.len_utf8();
        }
        if end == value_start {
            // Separator with no value (e.g. "token: " at line end):
            // emit one char and move on, avoiding an infinite loop.
            let c = text[value_start..].chars().next().unwrap();
            out.push(c);
            i = value_start + c.len_utf8();
        } else {
            out.push_str(REDACTED);
            i = end;
        }
    }
    out
}

fn redact_bearer(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(pos) = lower[i..].find("bearer ") {
        let start = i + pos;
        let value_start = start + "bearer ".len();
        out.push_str(&text[i..value_start]);
        let mut end = value_start;
        while end < text.len() {
            let c = text[end..].chars().next().unwrap();
            if !is_value_char(c) {
                break;
            }
            end += c.len_utf8();
        }
        if end > value_start {
            out.push_str(REDACTED);
            i = end;
        } else {
            i = value_start;
        }
    }
    out.push_str(&text[i..]);
    out
}

fn redact_url_queries(text: &str) -> String {
    // Any http(s) URL keeps scheme+host+path; the query (where addon
    // config and tokens live) is replaced wholesale.
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    loop {
        let next_http = lower[i..].find("http://").map(|p| i + p);
        let next_https = lower[i..].find("https://").map(|p| i + p);
        let start = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        // URL runs until whitespace or a quote/bracket.
        let mut end = start;
        while end < text.len() {
            let c = text[end..].chars().next().unwrap();
            if c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']') {
                break;
            }
            end += c.len_utf8();
        }
        let url = &text[start..end];
        out.push_str(&text[i..start]);
        match url.find('?') {
            Some(q) => {
                out.push_str(&url[..q]);
                out.push_str("?[redacted]");
            }
            None => out.push_str(url),
        }
        i = end;
    }
    out.push_str(&text[i..]);
    out
}

fn redact_emails(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let is_local = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '%');
    let is_domain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
    let mut idx = 0;
    while idx < chars.len() {
        let (byte_pos, c) = chars[idx];
        if c == '@' && idx > 0 {
            // Expand left over local-part chars, right over domain.
            let mut left = idx;
            while left > 0 && is_local(chars[left - 1].1) {
                left -= 1;
            }
            let mut right = idx + 1;
            while right < chars.len() && is_domain(chars[right].1) {
                right += 1;
            }
            let domain: String = chars[idx + 1..right].iter().map(|(_, c)| c).collect();
            let local_len = idx - left;
            if local_len > 0
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
            {
                // Rewind output: remove the local part already pushed.
                let local: String = chars[left..idx].iter().map(|(_, c)| c).collect();
                if out.ends_with(&local) {
                    out.truncate(out.len() - local.len());
                }
                out.push_str("[email redacted]");
                idx = right;
                continue;
            }
        }
        out.push(c);
        let _ = byte_pos;
        idx += 1;
    }
    out
}

fn redact_home_paths(text: &str) -> String {
    let mut out = text.to_string();
    // C:\Users\<name>\... and C:/Users/<name>/...
    for marker in ["\\Users\\", r"\\Users\\", "/Users/"] {
        out = redact_path_segment_after(&out, marker);
    }
    // /home/<name>/...
    out = redact_path_segment_after(&out, "/home/");
    out
}

fn redact_path_segment_after(text: &str, marker: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(marker) {
        let after = pos + marker.len();
        out.push_str(&rest[..after]);
        let tail = &rest[after..];
        let name_len = tail
            .find(['\\', '/', '"', '\'', ' ', '\t', '\n', '\r'])
            .unwrap_or(tail.len());
        if name_len > 0 {
            out.push_str("[user]");
            rest = &tail[name_len..];
        } else {
            rest = tail;
            break;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_credential_pairs_in_all_forms() {
        let log = "\
login ok authKey=AUTHSECRET123 user signed in\n\
{\"authKey\": \"JSONSECRET456\", \"user\": \"someone\"}\n\
password: hunter2secret\n\
tmdb_key=TMDBSECRET789 trakt_access_token=TRAKTSECRET\n\
transportUrl: https://addon.example.com/CONFIGSECRET/manifest.json\n";
        let out = redact(log);
        for secret in [
            "AUTHSECRET123",
            "JSONSECRET456",
            "hunter2secret",
            "TMDBSECRET789",
            "TRAKTSECRET",
            "CONFIGSECRET",
        ] {
            assert!(!out.contains(secret), "leaked {secret} in: {out}");
        }
        assert!(out.contains("[redacted]"));
    }

    #[test]
    fn redacts_bearer_emails_and_url_queries() {
        let log = "Authorization: Bearer BEARERSECRET\n\
                   contact thanasis.example+test@gmail.com for help\n\
                   GET https://addon.example.com/cfg/manifest.json?token=QUERYSECRET&x=1 200\n\
                   plain https://v3-cinemeta.strem.io/manifest.json stays";
        let out = redact(log);
        for secret in [
            "BEARERSECRET",
            "thanasis.example+test@gmail.com",
            "QUERYSECRET",
        ] {
            assert!(!out.contains(secret), "leaked {secret} in: {out}");
        }
        assert!(out.contains("[email redacted]"));
        assert!(out.contains("https://addon.example.com/cfg/manifest.json?[redacted]"));
        assert!(out.contains("https://v3-cinemeta.strem.io/manifest.json stays"));
    }

    #[test]
    fn redacts_home_path_usernames() {
        let log = r"log at C:\Users\thanasis\AppData\Local\OriginRust\origin-rust.log";
        let out = redact(log);
        assert!(!out.contains("thanasis"), "{out}");
        assert!(out.contains(r"C:\Users\[user]\AppData"));
        let linux = redact("/home/thanasis/.local/share/origin-rust/log");
        assert!(!linux.contains("thanasis"), "{linux}");
        assert!(linux.contains("/home/[user]/"));
    }

    #[test]
    fn ordinary_log_lines_survive() {
        // Words merely containing a secret-key substring, and normal
        // diagnostic content, must not be mangled.
        let log = "present=Pbo renderer=\"Radeon RX 580 Series\" fps=58.8\n\
                   tokenizer ready, secretary module loaded\n\
                   infohash 88594aaacbde40ef3e2510c47374ec0aa396c08e peers=4";
        assert_eq!(redact(log), log);
    }

    #[test]
    fn bundle_builds_expected_files_without_secrets() {
        let base =
            std::env::temp_dir().join(format!("origin-crashbundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let log_path = base.join("origin-rust.log");
        std::fs::write(
            &log_path,
            "start authKey=LOGSECRET\nmail me at a.b@example.com\npresent=Pbo\n",
        )
        .unwrap();
        let settings = Settings {
            download_dir: r"C:\Users\thanasis\Downloads".into(),
            ..Settings::default()
        };
        let input = BundleInput {
            app_version: "0.8.0",
            os: "Windows 11 x64",
            gpu: Some("Radeon RX 580 Series"),
            log_path: Some(&log_path),
            log_tail_lines: 500,
            settings: Some(&settings),
            addons: &[],
            created_at: "2026-12-29T18:00:00.000Z",
        };
        let report = build_bundle(&base, &input).unwrap();
        assert!(report.log_included);
        for name in [
            "README.txt",
            "system.txt",
            "settings-summary.json",
            "log-tail.txt",
            "manifest.txt",
        ] {
            assert!(report.dir.join(name).exists(), "missing {name}");
            assert!(report.files.iter().any(|f| f == name));
        }
        let log_tail = std::fs::read_to_string(report.dir.join("log-tail.txt")).unwrap();
        assert!(!log_tail.contains("LOGSECRET"));
        assert!(!log_tail.contains("a.b@example.com"));
        assert!(log_tail.contains("present=Pbo"));
        let summary = std::fs::read_to_string(report.dir.join("settings-summary.json")).unwrap();
        assert!(!summary.contains("thanasis"), "{summary}");
        let readme = std::fs::read_to_string(report.dir.join("README.txt")).unwrap();
        assert!(readme.contains("Nothing has been"));
        assert!(readme.contains("review") || readme.contains("read it"));
        // Second bundle in the same parent gets its own folder.
        let report2 = build_bundle(&base, &input).unwrap();
        assert_ne!(report.dir, report2.dir);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn bundle_without_log_is_honest() {
        let base =
            std::env::temp_dir().join(format!("origin-crashbundle-nolog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let input = BundleInput {
            app_version: "0.8.0",
            os: "Windows 11 x64",
            gpu: None,
            log_path: None,
            log_tail_lines: 10,
            settings: None,
            addons: &[],
            created_at: "../../evil",
        };
        let report = build_bundle(&base, &input).unwrap();
        assert!(!report.log_included);
        // Hostile timestamp cannot escape the parent folder.
        assert_eq!(report.dir.parent(), Some(base.as_path()));
        let manifest = std::fs::read_to_string(report.dir.join("manifest.txt")).unwrap();
        assert!(manifest.contains("no log file was found"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn log_tail_is_capped() {
        let base =
            std::env::temp_dir().join(format!("origin-crashbundle-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let log_path = base.join("big.log");
        let mut content = String::new();
        for i in 0..5000 {
            content.push_str(&format!("line {i}\n"));
        }
        std::fs::write(&log_path, &content).unwrap();
        let tail = read_log_tail(&log_path, 10).unwrap();
        assert_eq!(tail.lines().count(), 10);
        assert!(tail.contains("line 4999"));
        assert!(!tail.contains("line 4000\n"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
