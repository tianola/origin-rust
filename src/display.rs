//! Phase 4: display / HDR detection report (honest, read-only).
//!
//! Windows: DisplayConfigGetDeviceInfo with
//! DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO reports whether
//! the display supports advanced color (HDR) and whether it is
//! currently enabled. That is detection only — actual HDR output
//! also depends on the mpv video output and the Windows HDR toggle,
//! which the Settings screen states plainly. Non-Windows: unknown.

#[derive(Debug, Clone, PartialEq)]
pub enum HdrState {
    /// Display supports HDR and it is enabled in Windows.
    Enabled,
    /// Display supports HDR but Windows HDR is off.
    SupportedOff,
    /// No advanced-color support reported.
    Unsupported,
    /// Could not query (non-Windows dev, driver error).
    Unknown(String),
}

impl HdrState {
    pub fn label(&self) -> String {
        match self {
            HdrState::Enabled => {
                "HDR display detected and enabled in Windows. Video HDR \
                 also depends on the stream and mpv output."
                    .into()
            }
            HdrState::SupportedOff => {
                "HDR-capable display detected, but Windows HDR is off \
                 (Settings → System → Display → HDR)."
                    .into()
            }
            HdrState::Unsupported => {
                "No HDR (advanced color) support reported by this display.".into()
            }
            HdrState::Unknown(why) => format!("HDR state unknown: {why}"),
        }
    }
}

/// Pure flag decoding (DISPLAYCONFIG_ADVANCED_COLOR_INFO bitfield:
/// bit0 advancedColorSupported, bit1 advancedColorEnabled).
pub fn from_advanced_color_flags(flags: u32) -> HdrState {
    let supported = flags & 0x1 != 0;
    let enabled = flags & 0x2 != 0;
    match (supported, enabled) {
        (true, true) => HdrState::Enabled,
        (true, false) => HdrState::SupportedOff,
        _ => HdrState::Unsupported,
    }
}

#[cfg(windows)]
pub fn hdr_state() -> HdrState {
    // Minimal DisplayConfig FFI: enumerate active paths, ask each
    // target for advanced-color info, report the best state found.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Luid {
        low: u32,
        high: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct PathSourceInfo {
        adapter_id: Luid,
        id: u32,
        mode_info_idx: u32,
        status_flags: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct PathTargetInfo {
        adapter_id: Luid,
        id: u32,
        mode_info_idx: u32,
        output_technology: u32,
        rotation: u32,
        scaling: u32,
        refresh_rate_num: u32,
        refresh_rate_den: u32,
        scanline_ordering: u32,
        target_available: i32,
        status_flags: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct PathInfo {
        source: PathSourceInfo,
        target: PathTargetInfo,
        flags: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ModeInfo {
        info_type: u32,
        id: u32,
        adapter_id: Luid,
        mode: [u8; 64],
    }
    impl Default for ModeInfo {
        fn default() -> Self {
            ModeInfo {
                info_type: 0,
                id: 0,
                adapter_id: Luid::default(),
                mode: [0; 64],
            }
        }
    }
    #[repr(C)]
    struct DeviceInfoHeader {
        info_type: u32,
        size: u32,
        adapter_id: Luid,
        id: u32,
    }
    #[repr(C)]
    struct AdvancedColorInfo {
        header: DeviceInfoHeader,
        flags: u32,
        color_encoding: u32,
        bits_per_color_channel: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetDisplayConfigBufferSizes(
            flags: u32,
            num_paths: *mut u32,
            num_modes: *mut u32,
        ) -> i32;
        fn QueryDisplayConfig(
            flags: u32,
            num_paths: *mut u32,
            paths: *mut PathInfo,
            num_modes: *mut u32,
            modes: *mut ModeInfo,
            current_topology_id: *mut u32,
        ) -> i32;
        fn DisplayConfigGetDeviceInfo(request: *mut DeviceInfoHeader) -> i32;
    }

    const QDC_ONLY_ACTIVE_PATHS: u32 = 0x2;
    const GET_ADVANCED_COLOR_INFO: u32 = 9;
    unsafe {
        let (mut num_paths, mut num_modes) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes) != 0
            || num_paths == 0
        {
            return HdrState::Unknown("display query failed".into());
        }
        let mut paths = vec![PathInfo::default(); num_paths as usize];
        let mut modes = vec![ModeInfo::default(); num_modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut num_paths,
            paths.as_mut_ptr(),
            &mut num_modes,
            modes.as_mut_ptr(),
            std::ptr::null_mut(),
        ) != 0
        {
            return HdrState::Unknown("display query failed".into());
        }
        let mut best = HdrState::Unsupported;
        for path in paths.iter().take(num_paths as usize) {
            let mut info = AdvancedColorInfo {
                header: DeviceInfoHeader {
                    info_type: GET_ADVANCED_COLOR_INFO,
                    size: std::mem::size_of::<AdvancedColorInfo>() as u32,
                    adapter_id: path.target.adapter_id,
                    id: path.target.id,
                },
                flags: 0,
                color_encoding: 0,
                bits_per_color_channel: 0,
            };
            if DisplayConfigGetDeviceInfo(&mut info.header) == 0 {
                let state = from_advanced_color_flags(info.flags);
                if state == HdrState::Enabled {
                    return state;
                }
                if state == HdrState::SupportedOff {
                    best = state;
                }
            }
        }
        best
    }
}

#[cfg(not(windows))]
pub fn hdr_state() -> HdrState {
    HdrState::Unknown("HDR detection runs on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_color_flags_decode() {
        assert_eq!(from_advanced_color_flags(0b11), HdrState::Enabled);
        assert_eq!(from_advanced_color_flags(0b01), HdrState::SupportedOff);
        assert_eq!(from_advanced_color_flags(0), HdrState::Unsupported);
        assert!(HdrState::Enabled.label().contains("HDR"));
    }
}
