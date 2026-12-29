//! Phase 2 casting: DLNA/UPnP MediaRenderer control implemented from
//! the wire protocols (SSDP discovery + device description + SOAP
//! AVTransport), no extra dependency. Verified against a local mock
//! renderer in tests; a real TV on the LAN is the same code path.
//!
//! Chromecast (CASTv2) is NOT implemented: it needs a protobuf
//! channel over TLS with Google's receiver app ids, and the only
//! Rust crate (rust-cast, 2016-era) needs protoc at build time and
//! has not tracked current firmware. That is a documented blocker
//! with a plan in notes/phase2-research.md — never faked in the UI:
//! the cast overlay says "DLNA" and lists only DLNA renderers found.

use std::io::Read;
use std::net::{Ipv4Addr, UdpSocket};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct CastDevice {
    pub name: String,
    /// Device description URL from SSDP LOCATION.
    pub location: String,
    /// AVTransport control URL (absolute, resolved).
    pub control_url: String,
    /// Renderer IP (for picking our LAN address to serve from).
    pub ip: String,
}

const SSDP_ADDR: &str = "239.255.255.250:1900";
pub const MEDIA_RENDERER: &str = "urn:schemas-upnp-org:device:MediaRenderer:1";
pub const AVTRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";

pub fn ssdp_search_request() -> String {
    format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: {SSDP_ADDR}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {MEDIA_RENDERER}\r\n\r\n"
    )
}

/// Extract LOCATION from an SSDP response datagram.
pub fn parse_ssdp_location(datagram: &str) -> Option<String> {
    for line in datagram.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("location") {
                let v = v.trim();
                if v.starts_with("http://") || v.starts_with("https://") {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

fn xml_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    // Tolerant of namespace prefixes: <friendlyName> or <upnp:friendlyName>
    let mut search = xml;
    loop {
        let lt = search.find('<')?;
        let rest = &search[lt + 1..];
        let gt = rest.find('>')?;
        let inside = &rest[..gt];
        let name = inside.trim_start_matches('/').trim();
        let local = name.rsplit(':').next().unwrap_or(name);
        if local == tag && !inside.starts_with('/') {
            let after = &rest[gt + 1..];
            let end = after.find('<')?;
            return Some(after[..end].trim());
        }
        search = &rest[gt + 1..];
    }
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Resolve a possibly-relative control URL against the description URL.
pub fn resolve_url(base: &str, rel: &str) -> String {
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    // scheme://authority + path
    let Some(scheme_end) = base.find("://") else {
        return rel.to_string();
    };
    let after = &base[scheme_end + 3..];
    let authority = after.split('/').next().unwrap_or("");
    let origin = format!("{}://{}", &base[..scheme_end], authority);
    if let Some(stripped) = rel.strip_prefix('/') {
        format!("{origin}/{stripped}")
    } else {
        let dir = base.rsplit_once('/').map(|(d, _)| d).unwrap_or(base);
        format!("{dir}/{rel}")
    }
}

/// Parse a UPnP device description: friendly name + AVTransport
/// control URL. Returns None when the device has no AVTransport.
pub fn parse_device_description(xml: &str, location: &str) -> Option<CastDevice> {
    let name = xml_tag(xml, "friendlyName")
        .map(xml_unescape)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "DLNA renderer".to_string());
    // Find the AVTransport service block, then its controlURL.
    let mut control = None;
    let mut rest = xml;
    while let Some(pos) = rest.find("AVTransport") {
        let after = &rest[pos..];
        if let Some(url) = xml_tag(after, "controlURL") {
            control = Some(url.to_string());
            break;
        }
        rest = &rest[pos + "AVTransport".len()..];
    }
    let control_url = resolve_url(location, &control?);
    let ip = location
        .split("://")
        .nth(1)
        .and_then(|a| a.split(['/', ':']).next())
        .unwrap_or("")
        .to_string();
    Some(CastDevice {
        name,
        location: location.to_string(),
        control_url,
        ip,
    })
}

pub fn soap_envelope(action: &str, inner: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{action} xmlns:u=\"{AVTRANSPORT}\">{inner}</u:{action}></s:Body></s:Envelope>"
    )
}

pub fn didl_lite(title: &str, url: &str, mime: &str) -> String {
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
         <item id=\"0\" parentID=\"-1\" restricted=\"1\">\
         <dc:title>{}</dc:title>\
         <upnp:class>object.item.videoItem</upnp:class>\
         <res protocolInfo=\"http-get:*:{mime}:DLNA.ORG_OP=01;DLNA.ORG_CI=0\">{}</res>\
         </item></DIDL-Lite>",
        xml_escape(title),
        xml_escape(url)
    )
}

fn soap_call(
    client: &reqwest::blocking::Client,
    device: &CastDevice,
    action: &str,
    inner: &str,
) -> Result<(), String> {
    let resp = client
        .post(&device.control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPACTION", format!("\"{AVTRANSPORT}#{action}\""))
        .body(soap_envelope(action, inner))
        .timeout(Duration::from_secs(10))
        .send()
        .map_err(|e| crate::net::friendly_error(&e))?;
    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else {
        let body = resp.text().unwrap_or_default();
        let fault = xml_tag(&body, "errorDescription")
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("HTTP {}", status.as_u16()));
        Err(format!("{} refused {action}: {fault}", device.name))
    }
}

/// Send media to the renderer and start playback.
pub fn cast_play(
    client: &reqwest::blocking::Client,
    device: &CastDevice,
    title: &str,
    url: &str,
    mime: &str,
) -> Result<(), String> {
    let meta = didl_lite(title, url, mime);
    soap_call(
        client,
        device,
        "SetAVTransportURI",
        &format!(
            "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI>\
             <CurrentURIMetaData>{}</CurrentURIMetaData>",
            xml_escape(url),
            xml_escape(&meta)
        ),
    )?;
    soap_call(
        client,
        device,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
}

pub fn cast_pause(client: &reqwest::blocking::Client, device: &CastDevice) -> Result<(), String> {
    soap_call(client, device, "Pause", "<InstanceID>0</InstanceID>")
}

pub fn cast_resume(client: &reqwest::blocking::Client, device: &CastDevice) -> Result<(), String> {
    soap_call(
        client,
        device,
        "Play",
        "<InstanceID>0</InstanceID><Speed>1</Speed>",
    )
}

pub fn cast_stop(client: &reqwest::blocking::Client, device: &CastDevice) -> Result<(), String> {
    soap_call(client, device, "Stop", "<InstanceID>0</InstanceID>")
}

/// Discover DLNA MediaRenderers on the LAN (SSDP, ~`wait` seconds).
/// Blocking — worker thread. Duplicate locations are de-duplicated;
/// devices whose description has no AVTransport are skipped.
pub fn discover(client: &reqwest::blocking::Client, wait: Duration) -> Vec<CastDevice> {
    let sock = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let _ = sock.set_read_timeout(Some(Duration::from_millis(400)));
    let req = ssdp_search_request();
    // Two probes: SSDP over UDP loses packets, renderers answer MX-delayed.
    let _ = sock.send_to(req.as_bytes(), SSDP_ADDR);
    std::thread::sleep(Duration::from_millis(250));
    let _ = sock.send_to(req.as_bytes(), SSDP_ADDR);
    let deadline = std::time::Instant::now() + wait;
    let mut locations: Vec<String> = Vec::new();
    let mut buf = [0u8; 4096];
    while std::time::Instant::now() < deadline {
        match sock.recv_from(&mut buf) {
            Ok((n, _)) => {
                let text = String::from_utf8_lossy(&buf[..n]);
                if let Some(loc) = parse_ssdp_location(&text) {
                    if !locations.contains(&loc) {
                        locations.push(loc);
                    }
                }
            }
            Err(_) => continue,
        }
    }
    let mut devices = Vec::new();
    for loc in locations {
        if let Ok(resp) = client.get(&loc).timeout(Duration::from_secs(4)).send() {
            if let Ok(xml) = resp.text() {
                if let Some(dev) = parse_device_description(&xml, &loc) {
                    if !devices
                        .iter()
                        .any(|d: &CastDevice| d.control_url == dev.control_url)
                    {
                        devices.push(dev);
                    }
                }
            }
        }
    }
    devices
}

/// Minimal blocking HTTP/1.1 read helper used by the mock-renderer
/// test (and nothing in production paths).
#[cfg(test)]
pub(crate) fn read_http_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf).into_owned();
                if let Some(pos) = text.find("\r\n\r\n") {
                    let headers = &text[..pos];
                    let len: usize = headers
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse().ok())
                        })
                        .unwrap_or(0);
                    if text.len() >= pos + 4 + len {
                        return text;
                    }
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const SSDP_RESP: &str = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=1800\r\nEXT:\r\nLOCATION: http://192.168.1.50:49152/description.xml\r\nSERVER: Linux/5 UPnP/1.0\r\nST: urn:schemas-upnp-org:device:MediaRenderer:1\r\nUSN: uuid:abc::urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n";

    const DESC: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device>
<deviceType>urn:schemas-upnp-org:device:MediaRenderer:1</deviceType>
<friendlyName>Living Room TV &amp; Soundbar</friendlyName>
<serviceList>
<service><serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>
<controlURL>/rc/control</controlURL></service>
<service><serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
<controlURL>/avt/control</controlURL></service>
</serviceList></device></root>"#;

    #[test]
    fn ssdp_and_description_parse() {
        let loc = parse_ssdp_location(SSDP_RESP).unwrap();
        assert_eq!(loc, "http://192.168.1.50:49152/description.xml");
        let dev = parse_device_description(DESC, &loc).unwrap();
        assert_eq!(dev.name, "Living Room TV & Soundbar");
        assert_eq!(dev.control_url, "http://192.168.1.50:49152/avt/control");
        assert_eq!(dev.ip, "192.168.1.50");
        // relative without leading slash + no AVTransport
        assert_eq!(
            resolve_url("http://10.0.0.2:8080/upnp/desc.xml", "ctl"),
            "http://10.0.0.2:8080/upnp/ctl"
        );
        assert!(parse_device_description(
            "<root><device><friendlyName>X</friendlyName></device></root>",
            &loc
        )
        .is_none());
    }

    #[test]
    fn soap_and_didl_escape() {
        let env = soap_envelope("Play", "<InstanceID>0</InstanceID><Speed>1</Speed>");
        assert!(env.contains("<u:Play"));
        assert!(env.contains(AVTRANSPORT));
        let didl = didl_lite(
            "A & B <Film>",
            "http://192.168.1.2:9/tok/hash/0?a=1&b=2",
            "video/mp4",
        );
        assert!(didl.contains("A &amp; B &lt;Film&gt;"));
        assert!(didl.contains("a=1&amp;b=2"));
    }

    /// End-to-end against a mock renderer on localhost: description
    /// fetch shape + SetAVTransportURI + Play SOAP calls land with
    /// the right action headers and escaped URI.
    #[test]
    fn cast_play_against_mock_renderer() {
        crate::net::install_crypto_provider();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let req = read_http_request(&mut stream);
                seen.push(req);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            seen
        });
        let device = CastDevice {
            name: "Mock TV".into(),
            location: format!("http://127.0.0.1:{port}/description.xml"),
            control_url: format!("http://127.0.0.1:{port}/avt/control"),
            ip: "127.0.0.1".into(),
        };
        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        cast_play(
            &client,
            &device,
            "Big Buck Bunny",
            "http://192.168.1.2:4321/token/hash/0",
            "video/mp4",
        )
        .unwrap();
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].contains("SetAVTransportURI"), "{}", seen[0]);
        assert!(seen[0].contains("http://192.168.1.2:4321/token/hash/0"));
        assert!(seen[0].to_ascii_lowercase().contains("soapaction"));
        assert!(seen[1].contains("<u:Play"), "{}", seen[1]);
    }
}
