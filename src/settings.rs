//! Phase 4: user settings (plain JSON — no secrets live here).
//! Present mode is read at startup before the window exists, so
//! changing it applies on next launch (the UI says so). Cache cap and
//! download dir are consulted by torrent.rs on each use. Language
//! switches the UI dictionary immediately.

use serde::{Deserialize, Serialize};

use crate::storage;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// auto | pbo | gdi | angle | swap
    #[serde(default = "default_present")]
    pub present_mode: String,
    #[serde(default = "default_cache_gb")]
    pub cache_cap_gb: f64,
    /// Empty = ~/Downloads/OriginRust.
    #[serde(default)]
    pub download_dir: String,
    /// en | el
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_true")]
    pub check_updates: bool,
}

fn default_present() -> String {
    "auto".into()
}
fn default_cache_gb() -> f64 {
    20.0
}
fn default_language() -> String {
    "en".into()
}
fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            present_mode: default_present(),
            cache_cap_gb: default_cache_gb(),
            download_dir: String::new(),
            language: default_language(),
            check_updates: true,
        }
    }
}

impl Settings {
    pub fn load() -> Settings {
        storage::load_json::<Settings>("settings.json").unwrap_or_default()
    }
    pub fn save(&self) {
        let _ = storage::save_json("settings.json", self);
    }
    pub fn present_label(&self) -> &'static str {
        match self.present_mode.as_str() {
            "pbo" => "PBO + GDI (measured 58.8 fps on RX 580)",
            "gdi" => "GDI synchronous (fallback)",
            "angle" => "ANGLE / D3D11 (white on RX 580 — experimental)",
            "swap" => "WGL SwapBuffers (diagnostic)",
            _ => "Auto (PBO on Windows)",
        }
    }
    pub fn cycle_present(&mut self) {
        self.present_mode = match self.present_mode.as_str() {
            "auto" => "pbo",
            "pbo" => "gdi",
            "gdi" => "angle",
            "angle" => "swap",
            _ => "auto",
        }
        .to_string();
    }
    pub fn cycle_cache(&mut self) {
        const STEPS: [f64; 6] = [2.0, 5.0, 10.0, 20.0, 50.0, 100.0];
        let idx = STEPS
            .iter()
            .position(|s| (*s - self.cache_cap_gb).abs() < 0.01)
            .unwrap_or(3);
        self.cache_cap_gb = STEPS[(idx + 1) % STEPS.len()];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_cycles() {
        let _guard = crate::storage::TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("origin-settings-test-{}", std::process::id()));
        std::env::set_var("ORIGIN_DATA_DIR", &dir);
        let mut s = Settings::default();
        assert_eq!(s.present_mode, "auto");
        s.cycle_present();
        assert_eq!(s.present_mode, "pbo");
        s.language = "el".into();
        s.cycle_cache();
        assert_eq!(s.cache_cap_gb, 50.0);
        s.save();
        let loaded = Settings::load();
        assert_eq!(loaded.language, "el");
        assert_eq!(loaded.present_mode, "pbo");
        std::env::remove_var("ORIGIN_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
