//! Phase 3: Watch Together — direct LAN sync (no relay server exists
//! for this project; see notes/phase3-4-research.md).
//!
//! Host listens on TCP, room code = host IP + port + 4-digit PIN.
//! Guest joins with the code. Both sides exchange JSON-line messages:
//! hello / state (position, paused, title) / play / pause / seek /
//! bye. The host's state is authoritative; guests correct drift over
//! 1.5 s with a seek and mirror pause. Either side may pause/seek —
//! the action is applied locally and broadcast. Works on a LAN, over
//! Tailscale/VPN, or any reachable host:port. Internet rooms without
//! a reachable host need a relay that does not exist yet — the UI
//! says exactly that instead of faking a cloud room.

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncMsg {
    /// hello | state | play | pause | seek | bye
    pub kind: String,
    #[serde(default)]
    pub pin: String,
    #[serde(default)]
    pub position: f64,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub name: String,
}

impl SyncMsg {
    pub fn state(position: f64, paused: bool, title: &str) -> Self {
        SyncMsg {
            kind: "state".into(),
            pin: String::new(),
            position,
            paused,
            title: title.to_string(),
            name: String::new(),
        }
    }
}

/// What the local player should do about a remote state message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Correction {
    None,
    SeekTo(f64),
    SetPaused(bool),
    SeekAndPause(f64, bool),
}

pub const DRIFT_TOLERANCE_SECS: f64 = 1.5;

pub fn correction(local_pos: f64, local_paused: bool, msg: &SyncMsg) -> Correction {
    let seek = (local_pos - msg.position).abs() > DRIFT_TOLERANCE_SECS;
    let pause = local_paused != msg.paused;
    match (seek, pause) {
        (true, true) => Correction::SeekAndPause(msg.position, msg.paused),
        (true, false) => Correction::SeekTo(msg.position),
        (false, true) => Correction::SetPaused(msg.paused),
        (false, false) => Correction::None,
    }
}

/// Room code: "192.168.1.5:54321:1234" shown as 192.168.1.5-54321-1234
/// (dashes survive chat apps better than colons on some keyboards).
pub fn room_code(ip: &str, port: u16, pin: &str) -> String {
    format!("{ip}-{port}-{pin}")
}

pub fn parse_room_code(code: &str) -> Result<(String, u16, String), String> {
    let code = code.trim().replace(':', "-").replace(' ', "");
    let parts: Vec<&str> = code.rsplitn(3, '-').collect();
    if parts.len() != 3 {
        return Err("Room code looks like 192.168.1.5-54321-1234".into());
    }
    let (pin, port, ip) = (parts[0], parts[1], parts[2]);
    let port: u16 = port
        .parse()
        .map_err(|_| "Room code port is not a number".to_string())?;
    if ip.is_empty() || pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
        return Err("Room code looks like 192.168.1.5-54321-1234".into());
    }
    Ok((ip.to_string(), port, pin.to_string()))
}

/// Best-effort LAN IP via the UDP connect trick (no packet is sent).
pub fn local_ip() -> String {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0");
    if let Ok(sock) = sock {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                return addr.ip().to_string();
            }
        }
    }
    "127.0.0.1".to_string()
}

fn pin_from_time() -> String {
    let ms = crate::storage::now_epoch_ms();
    format!("{:04}", (ms % 9000) + 1000)
}

type Peers = Arc<Mutex<Vec<TcpStream>>>;

fn spawn_reader(stream: TcpStream, tx: Sender<SyncMsg>, peers: Option<Peers>, pin: String) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        let mut authed = pin.is_empty();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Ok(msg) = serde_json::from_str::<SyncMsg>(line.trim()) else {
                        continue;
                    };
                    if !authed {
                        if msg.kind == "hello" && msg.pin == pin {
                            authed = true;
                            let _ = tx.send(msg);
                        }
                        // Wrong PIN: drop the connection silently.
                        if !authed {
                            break;
                        }
                        continue;
                    }
                    // Host relays guest actions to the other guests.
                    if let Some(peers) = &peers {
                        broadcast(peers, &msg);
                    }
                    let _ = tx.send(msg);
                }
            }
        }
        let _ = tx.send(SyncMsg {
            kind: "bye".into(),
            pin: String::new(),
            position: 0.0,
            paused: false,
            title: String::new(),
            name: String::new(),
        });
    });
}

fn broadcast(peers: &Peers, msg: &SyncMsg) {
    let Ok(line) = serde_json::to_string(msg) else {
        return;
    };
    let mut guard = peers.lock().unwrap();
    guard.retain_mut(|s| writeln!(s, "{line}").is_ok());
}

/// A live Watch Together session (host or guest).
pub struct Session {
    pub is_host: bool,
    pub code: String,
    pub peer_count: usize,
    tx: Sender<SyncMsg>,
    peers: Peers,
    pub rx: Receiver<SyncMsg>,
}

impl Session {
    pub fn host() -> Result<Session, String> {
        let listener =
            TcpListener::bind("0.0.0.0:0").map_err(|e| format!("Could not open a room: {e}"))?;
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
        let pin = pin_from_time();
        let code = room_code(&local_ip(), port, &pin);
        let peers: Peers = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = std::sync::mpsc::channel::<SyncMsg>();
        let (accept_peers, accept_tx) = (peers.clone(), tx.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                let _ = stream.set_nodelay(true);
                if let Ok(clone) = stream.try_clone() {
                    accept_peers.lock().unwrap().push(clone);
                }
                spawn_reader(
                    stream,
                    accept_tx.clone(),
                    Some(accept_peers.clone()),
                    pin.clone(),
                );
            }
        });
        Ok(Session {
            is_host: true,
            code,
            peer_count: 0,
            tx,
            peers,
            rx,
        })
    }

    pub fn join(code: &str) -> Result<Session, String> {
        let (ip, port, pin) = parse_room_code(code)?;
        let stream = TcpStream::connect_timeout(
            &format!("{ip}:{port}")
                .parse()
                .map_err(|_| "Room code address is not valid".to_string())?,
            Duration::from_secs(8),
        )
        .map_err(|_| {
            "Could not reach that room. Watch Together is direct: both PCs \
             must be on the same network (or VPN/Tailscale) for now."
                .to_string()
        })?;
        let _ = stream.set_nodelay(true);
        let peers: Peers = Arc::new(Mutex::new(Vec::new()));
        if let Ok(clone) = stream.try_clone() {
            peers.lock().unwrap().push(clone);
        }
        let (tx, rx) = std::sync::mpsc::channel::<SyncMsg>();
        spawn_reader(stream, tx.clone(), None, String::new());
        let session = Session {
            is_host: false,
            code: code.trim().to_string(),
            peer_count: 1,
            tx,
            peers,
            rx,
        };
        session.send(&SyncMsg {
            kind: "hello".into(),
            pin,
            position: 0.0,
            paused: false,
            title: String::new(),
            name: "Guest".into(),
        });
        Ok(session)
    }

    pub fn send(&self, msg: &SyncMsg) {
        broadcast(&self.peers, msg);
    }

    pub fn peers_now(&self) -> usize {
        self.peers.lock().map(|p| p.len()).unwrap_or(0)
    }
}

/// Two-endpoint local verification using the exact UI code paths:
/// host + guest on loopback, hello/PIN, play state, seek, pause.
pub fn selftest() -> Result<String, String> {
    let host = Session::host()?;
    // Rebuild the code with loopback so the test never depends on LAN.
    let (_, port, pin) = parse_room_code(&host.code)?;
    let guest = Session::join(&room_code("127.0.0.1", port, &pin))?;
    let hello = host
        .rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "host never saw guest hello".to_string())?;
    if hello.kind != "hello" {
        return Err(format!("expected hello, got {}", hello.kind));
    }
    host.send(&SyncMsg::state(42.0, false, "Selftest Film"));
    let state = guest
        .rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "guest never saw state".to_string())?;
    if state.kind != "state" || (state.position - 42.0).abs() > 0.01 {
        return Err("guest state mismatch".into());
    }
    // Guest pause travels back to the host.
    let mut pause = SyncMsg::state(42.5, true, "Selftest Film");
    pause.kind = "pause".into();
    guest.send(&pause);
    let back = host
        .rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "host never saw guest pause".to_string())?;
    if back.kind != "pause" || !back.paused {
        return Err("host pause mismatch".into());
    }
    // Wrong PIN is refused (no hello delivered).
    let _bad = Session::join(&room_code("127.0.0.1", port, "0000"))?;
    match host.rx.recv_timeout(Duration::from_millis(700)) {
        Ok(msg) if msg.kind == "hello" => return Err("wrong PIN was accepted".into()),
        _ => {}
    }
    Ok(format!(
        "host code {code} · hello ok · state 42.0s ok · guest pause ok · wrong PIN refused",
        code = host.code
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_code_round_trip() {
        let code = room_code("192.168.1.5", 54321, "1234");
        assert_eq!(code, "192.168.1.5-54321-1234");
        assert_eq!(
            parse_room_code(&code).unwrap(),
            ("192.168.1.5".to_string(), 54321, "1234".to_string())
        );
        assert!(parse_room_code("nonsense").is_err());
        assert!(parse_room_code("192.168.1.5-54321-12").is_err());
    }

    #[test]
    fn drift_correction_thresholds() {
        let msg = SyncMsg::state(100.0, true, "x");
        assert_eq!(correction(100.5, true, &msg), Correction::None);
        assert_eq!(correction(100.5, false, &msg), Correction::SetPaused(true));
        assert_eq!(correction(90.0, true, &msg), Correction::SeekTo(100.0));
        assert_eq!(
            correction(90.0, false, &msg),
            Correction::SeekAndPause(100.0, true)
        );
    }

    #[test]
    fn two_endpoints_sync_locally() {
        let report = selftest().expect("watch together selftest");
        assert!(report.contains("hello ok"));
    }
}
