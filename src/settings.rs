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
    /// Accessibility text size: 100 | 115 | 130 (percent).
    #[serde(default = "default_text_scale")]
    pub text_scale_pct: u32,
    /// Accessibility: stronger panel opacity, borders and text.
    #[serde(default)]
    pub high_contrast: bool,
    /// First-run onboarding has been shown (finished or skipped).
    /// Re-openable any time from Settings.
    #[serde(default)]
    pub onboarding_done: bool,
    /// Windows tray icon while the app runs. Default OFF: showing a
    /// tray icon is a behaviour change the user opts into in Settings.
    #[serde(default)]
    pub tray_icon: bool,
    /// Auto best-source picker on Play (0.9.0). Default on.
    #[serde(default = "default_true")]
    pub auto_best: bool,
    /// 0 auto, else 2160/1080/720.
    #[serde(default)]
    pub preferred_quality: u32,
    /// 0 = no cap.
    #[serde(default)]
    pub max_size_gb: f64,
    /// Epoch secs of last startup update check (once/day max).
    #[serde(default)]
    pub last_update_check: i64,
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
fn default_text_scale() -> u32 {
    100
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            present_mode: default_present(),
            cache_cap_gb: default_cache_gb(),
            download_dir: String::new(),
            language: default_language(),
            check_updates: true,
            text_scale_pct: default_text_scale(),
            high_contrast: false,
            onboarding_done: false,
            tray_icon: false,
            auto_best: true,
            preferred_quality: 0,
            max_size_gb: 0.0,
            last_update_check: 0,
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
    /// Normalised text scale factor (1.0 / 1.15 / 1.30); any stored
    /// value outside the three steps snaps to the nearest step.
    pub fn text_scale(&self) -> f32 {
        match self.text_scale_pct {
            0..=107 => 1.0,
            108..=122 => 1.15,
            _ => 1.30,
        }
    }
    pub fn cycle_text_scale(&mut self) {
        self.text_scale_pct = match self.text_scale_pct {
            100 => 115,
            115 => 130,
            _ => 100,
        };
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
        assert_eq!(s.text_scale(), 1.0);
        s.cycle_text_scale();
        assert_eq!(s.text_scale_pct, 115);
        s.cycle_text_scale();
        assert_eq!(s.text_scale(), 1.30);
        s.cycle_text_scale();
        assert_eq!(s.text_scale_pct, 100);
        s.text_scale_pct = 130;
        s.high_contrast = true;
        s.onboarding_done = true;
        s.tray_icon = true;
        s.cycle_cache();
        assert_eq!(s.cache_cap_gb, 50.0);
        s.save();
        let loaded = Settings::load();
        assert_eq!(loaded.language, "el");
        assert_eq!(loaded.present_mode, "pbo");
        assert_eq!(loaded.text_scale_pct, 130);
        assert!(loaded.high_contrast);
        assert!(loaded.onboarding_done);
        assert!(loaded.tray_icon);
        // Pre-0.8 settings files (missing the new fields) still load.
        let old: Settings = serde_json::from_str(r#"{"language":"el"}"#).expect("old settings");
        assert_eq!(old.text_scale_pct, 100);
        assert!(!old.high_contrast);
        assert!(!old.onboarding_done);
        assert!(!old.tray_icon, "tray icon must default off");
        std::env::remove_var("ORIGIN_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
