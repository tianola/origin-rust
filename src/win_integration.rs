//! Windows shell integration (0.8.0, piece B): per-user protocol
//! handlers, autostart, and a tray icon.
//!
//! Rules that shape this module:
//! - **Opt-in only.** Nothing here runs at startup or install time by
//!   itself. The installer offers unchecked components and Settings
//!   must ask before calling any `register_*` function. Registering a
//!   protocol handler steals `magnet:` links from the user's current
//!   torrent client — that is their decision, never a default.
//! - **Per-user only.** Everything lives under `HKCU`
//!   (`Software\Classes\<scheme>` and the `Run` key). No admin rights,
//!   no `HKLM`, no services.
//! - **Never clobber someone else's handler on unregister.** Removal
//!   first checks the stored command points at *this* exe; if another
//!   app has taken the scheme over since, its registration is left
//!   exactly as found.
//! - **Hand-rolled Win32 FFI**, same precedent as `session.rs` (DPAPI)
//!   and `clipboard.rs`: advapi32/shell32/user32 directly, zero new
//!   dependencies. Non-Windows builds get honest `Unsupported` stubs.
//!
//! The pure parts (command quoting, registry paths, tray message
//! decoding) are platform-independent and unit tested, including
//! hostile paths with spaces and quotes.
//!
//! Integration points for `main.rs` / `app.rs` (owned by other work):
//! 1. Settings toggles call [`register_protocol`] /
//!    [`unregister_protocol`] / [`set_autostart`] with
//!    `std::env::current_exe()`, and show [`protocol_status`] /
//!    [`autostart_status`] as the current state.
//! 2. A protocol launch arrives as a plain argv string; run it through
//!    `deeplink::parse` before acting (never a shell).
//! 3. Tray: create [`TrayIcon`] with the winit window's HWND (via
//!    `raw_window_handle`) and a callback message id, subclass or
//!    otherwise intercept that message in the window procedure, and
//!    feed `lparam` to [`decode_tray_message`]. See the tray section
//!    below for the exact remaining wiring.

use std::path::Path;

/// Protocol schemes Origin Rust can handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Magnet,
    Stremio,
}

impl Protocol {
    pub fn scheme(self) -> &'static str {
        match self {
            Protocol::Magnet => "magnet",
            Protocol::Stremio => "stremio",
        }
    }

    /// Human label Windows shows in "choose an app" dialogs.
    pub fn description(self) -> &'static str {
        match self {
            Protocol::Magnet => "URL:Magnet Protocol",
            Protocol::Stremio => "URL:Stremio Protocol",
        }
    }

    pub fn all() -> [Protocol; 2] {
        [Protocol::Magnet, Protocol::Stremio]
    }
}

/// Who currently owns a registration slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registration {
    /// Registered to this exact exe.
    Ours,
    /// Registered, but to a different command (another app, or an old
    /// install location). The stored command is *not* echoed back: it
    /// is another program's path and the UI does not need it.
    Other,
    /// No registration present.
    Absent,
    /// Not Windows (Linux dev build): nothing to register.
    Unsupported,
}

pub const AUTOSTART_VALUE_NAME: &str = "OriginRust";
pub const RUN_KEY_PATH: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Registry path of a protocol handler, relative to HKCU.
pub fn protocol_key_path(protocol: Protocol) -> String {
    format!("Software\\Classes\\{}", protocol.scheme())
}

pub fn protocol_command_key_path(protocol: Protocol) -> String {
    format!("{}\\shell\\open\\command", protocol_key_path(protocol))
}

pub fn protocol_icon_key_path(protocol: Protocol) -> String {
    format!("{}\\DefaultIcon", protocol_key_path(protocol))
}

// ---- command quoting (pure, tested) ---------------------------------------

/// Quote one argument using the Windows C-runtime / `CommandLineToArgvW`
/// rules: wrap in quotes, double backslashes that precede a quote or
/// the closing quote, escape embedded quotes with a backslash.
///
/// This is the quoting that keeps an install path like
/// `C:\Program Files\Origin Rust\` (spaces) or a hostile argument
/// containing `"` from splitting into extra arguments.
pub fn quote_windows_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // 2n+1 backslashes before the escaped quote.
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(c);
            }
        }
    }
    // Trailing backslashes sit before the closing quote: double them.
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Validate an exe path before it is written into the registry. A path
/// containing a quote or control character can never be a real Windows
/// file path; refusing beats writing a broken/injectable command.
pub fn validate_exe_path(exe: &Path) -> Result<String, String> {
    let s = exe.to_string_lossy().into_owned();
    if s.is_empty() {
        return Err("empty executable path".into());
    }
    if s.chars().any(|c| c == '"' || c.is_control()) {
        return Err("executable path contains a quote or control character".into());
    }
    Ok(s)
}

/// The `shell\open\command` value for a protocol handler:
/// `"<exe>" "%1"`. Windows substitutes the clicked URI for `%1`
/// inside the quotes. A URI containing a raw `"` could break out of
/// the quoting, which is exactly why `deeplink::parse` rejects
/// quotes-adjacent abuse (controls/spaces) and why the app must treat
/// argv as hostile and parse, never execute, it. Browsers percent-
/// encode quotes in protocol URLs in practice.
pub fn protocol_command(exe: &Path) -> Result<String, String> {
    let exe = validate_exe_path(exe)?;
    Ok(format!("{} \"%1\"", quote_windows_arg(&exe)))
}

/// The `Run` key value for autostart: just the quoted exe. No
/// `--minimized` flag is invented here; if the app grows one, pass it
/// through [`autostart_command_with_args`].
pub fn autostart_command(exe: &Path) -> Result<String, String> {
    let exe = validate_exe_path(exe)?;
    Ok(quote_windows_arg(&exe))
}

pub fn autostart_command_with_args(exe: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = autostart_command(exe)?;
    for arg in args {
        if arg.chars().any(|c| c.is_control()) {
            return Err("autostart argument contains a control character".into());
        }
        cmd.push(' ');
        cmd.push_str(&quote_windows_arg(arg));
    }
    Ok(cmd)
}

/// The `DefaultIcon` value: `"<exe>",0`.
pub fn default_icon_value(exe: &Path) -> Result<String, String> {
    let exe = validate_exe_path(exe)?;
    Ok(format!("{},0", quote_windows_arg(&exe)))
}

/// Does a stored registry command belong to this exe? Comparison is on
/// the quoted exe prefix, case-insensitive (Windows paths are).
pub fn command_belongs_to_exe(stored: &str, exe: &Path) -> bool {
    let Ok(exe) = validate_exe_path(exe) else {
        return false;
    };
    let quoted = quote_windows_arg(&exe);
    stored.len() >= quoted.len()
        && stored[..quoted.len()].eq_ignore_ascii_case(&quoted)
        && (stored.len() == quoted.len() || stored[quoted.len()..].starts_with([' ', ',']))
}

// ---- public API (Windows FFI / stubs) --------------------------------------

/// Register this exe as the per-user handler for `protocol`.
/// Overwrites any existing per-user handler for the scheme — callers
/// must have the user's explicit opt-in (see module docs).
pub fn register_protocol(exe: &Path, protocol: Protocol) -> Result<(), String> {
    platform::register_protocol(exe, protocol)
}

/// Remove the handler, but only if it still points at this exe.
/// Returns `Ok(true)` when a registration of ours was removed,
/// `Ok(false)` when there was nothing of ours to remove.
pub fn unregister_protocol(exe: &Path, protocol: Protocol) -> Result<bool, String> {
    platform::unregister_protocol(exe, protocol)
}

pub fn protocol_status(exe: &Path, protocol: Protocol) -> Registration {
    platform::protocol_status(exe, protocol)
}

/// Enable/disable launch-at-sign-in for this exe (HKCU `Run` key).
pub fn set_autostart(exe: &Path, enabled: bool) -> Result<bool, String> {
    platform::set_autostart(exe, enabled)
}

pub fn autostart_status(exe: &Path) -> Registration {
    platform::autostart_status(exe)
}

// ---- tray icon --------------------------------------------------------------
//
// `TrayIcon` below is a real `Shell_NotifyIconW` wrapper (NIM_ADD /
// NIM_MODIFY / NIM_DELETE on drop). What it deliberately does not do
// is own a window or a message loop: this app's window belongs to
// winit in main.rs, and inventing a second hidden window + thread
// here would fight the PBO presentation loop. Exact wiring for the
// main.rs owner:
//   1. After window creation, get the HWND via raw-window-handle
//      (`WindowHandle::as_raw()` -> `Win32WindowHandle::hwnd`).
//   2. `let tray = TrayIcon::new(hwnd, WM_APP + 1, "Origin Rust")?;`
//      and keep it alive for the app's lifetime (drop removes it).
//   3. Subclass the window procedure (SetWindowLongPtrW GWLP_WNDPROC)
//      or handle the callback message in the existing proc: when
//      `msg == WM_APP + 1`, call `decode_tray_message(lparam)` and act:
//      Show -> restore/focus the window; ContextMenu -> build a popup
//      menu (CreatePopupMenu/AppendMenuW/TrackPopupMenu) with
//      Show/Quit; Quit -> exit. Menu construction needs the HWND and
//      foreground-window dance, so it belongs with the window owner.
//   4. On `TaskbarCreated` (explorer restart) re-add the icon:
//      `tray.readd()` (needs `let mut tray`).
// Until that wiring lands, no tray icon appears — this module alone
// changes nothing at runtime, which is the safe default.

/// What a tray interaction means, decoded from the callback `lparam`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Left click / double click: show or focus the main window.
    Show,
    /// Right click: caller shows its context menu (Show / Quit).
    ContextMenu,
    /// Middle click: reserved; treated as Show by most apps.
    MiddleClick,
}

// Win32 mouse message ids delivered in the tray callback lparam.
const WM_LBUTTONUP: isize = 0x0202;
const WM_LBUTTONDBLCLK: isize = 0x0203;
const WM_RBUTTONUP: isize = 0x0205;
const WM_MBUTTONUP: isize = 0x0208;
const WM_CONTEXTMENU: isize = 0x007B;

/// Pure decoding of a tray callback `lparam` (the mouse message id).
/// Unknown messages (hover, balloon events, …) decode to `None`.
pub fn decode_tray_message(lparam: isize) -> Option<TrayAction> {
    match lparam {
        WM_LBUTTONUP | WM_LBUTTONDBLCLK => Some(TrayAction::Show),
        WM_RBUTTONUP | WM_CONTEXTMENU => Some(TrayAction::ContextMenu),
        WM_MBUTTONUP => Some(TrayAction::MiddleClick),
        _ => None,
    }
}

/// Tooltip text is capped at 127 UTF-16 code units by NOTIFYICONDATA;
/// truncation here is pure and tested.
pub fn tray_tooltip(text: &str) -> Vec<u16> {
    let mut units: Vec<u16> = text.encode_utf16().take(127).collect();
    units.push(0);
    units
}

#[cfg(windows)]
pub use platform::TrayIcon;

#[cfg(not(windows))]
pub struct TrayIcon;

#[cfg(not(windows))]
impl TrayIcon {
    /// Non-Windows stub: there is no tray to add to in dev builds.
    pub fn new(_hwnd: isize, _callback_msg: u32, _tooltip: &str) -> Result<Self, String> {
        Err("tray icon is Windows-only".into())
    }
    pub fn readd(&mut self) -> Result<(), String> {
        Err("tray icon is Windows-only".into())
    }
    pub fn set_tooltip(&mut self, _tooltip: &str) -> Result<(), String> {
        Err("tray icon is Windows-only".into())
    }
}

// ---- platform implementation ------------------------------------------------

#[cfg(not(windows))]
mod platform {
    use super::*;

    const UNSUPPORTED: &str = "Windows integration is not available on this platform";

    pub fn register_protocol(_exe: &Path, _protocol: Protocol) -> Result<(), String> {
        Err(UNSUPPORTED.into())
    }
    pub fn unregister_protocol(_exe: &Path, _protocol: Protocol) -> Result<bool, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn protocol_status(_exe: &Path, _protocol: Protocol) -> Registration {
        Registration::Unsupported
    }
    pub fn set_autostart(_exe: &Path, _enabled: bool) -> Result<bool, String> {
        Err(UNSUPPORTED.into())
    }
    pub fn autostart_status(_exe: &Path) -> Registration {
        Registration::Unsupported
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::c_void;

    type Hkey = *mut c_void;
    const HKEY_CURRENT_USER: Hkey = 0x8000_0001usize as Hkey;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyExW(
            hkey: Hkey,
            subkey: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            access: u32,
            security: *mut c_void,
            result: *mut Hkey,
            disposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(
            hkey: Hkey,
            subkey: *const u16,
            options: u32,
            access: u32,
            result: *mut Hkey,
        ) -> i32;
        fn RegSetValueExW(
            hkey: Hkey,
            value_name: *const u16,
            reserved: u32,
            ty: u32,
            data: *const u8,
            data_len: u32,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: Hkey,
            value_name: *const u16,
            reserved: *mut u32,
            ty: *mut u32,
            data: *mut u8,
            data_len: *mut u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: Hkey, value_name: *const u16) -> i32;
        fn RegDeleteTreeW(hkey: Hkey, subkey: *const u16) -> i32;
        fn RegCloseKey(hkey: Hkey) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, item1: *const c_void, item2: *const c_void);
        fn Shell_NotifyIconW(message: u32, data: *mut NotifyIconDataW) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn LoadIconW(instance: *mut c_void, icon_name: *const u16) -> *mut c_void;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct RegKey(Hkey);

    impl Drop for RegKey {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { RegCloseKey(self.0) };
            }
        }
    }

    fn create_key(path: &str) -> Result<RegKey, String> {
        let wpath = wide(path);
        let mut key: Hkey = std::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wpath.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
                KEY_WRITE,
                std::ptr::null_mut(),
                &mut key,
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS || key.is_null() {
            return Err(format!("could not create registry key {path} (error {rc})"));
        }
        Ok(RegKey(key))
    }

    fn open_key(path: &str) -> Option<RegKey> {
        let wpath = wide(path);
        let mut key: Hkey = std::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wpath.as_ptr(), 0, KEY_READ, &mut key) };
        if rc != ERROR_SUCCESS || key.is_null() {
            None
        } else {
            Some(RegKey(key))
        }
    }

    fn set_string(key: &RegKey, name: Option<&str>, value: &str) -> Result<(), String> {
        let wname = name.map(wide);
        let wvalue = wide(value);
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                wname.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                0,
                REG_SZ,
                wvalue.as_ptr() as *const u8,
                (wvalue.len() * 2) as u32,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("could not write registry value (error {rc})"));
        }
        Ok(())
    }

    fn get_string(path: &str, name: Option<&str>) -> Option<String> {
        let key = open_key(path)?;
        let wname = name.map(wide);
        let name_ptr = wname.as_ref().map_or(std::ptr::null(), |w| w.as_ptr());
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_ptr,
                std::ptr::null_mut(),
                &mut ty,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS || ty != REG_SZ || len == 0 || len > 64 * 1024 {
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_ptr,
                std::ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let units = (len as usize) / 2;
        buf.truncate(units);
        while buf.last() == Some(&0) {
            buf.pop();
        }
        String::from_utf16(&buf).ok()
    }

    fn notify_assoc_changed() {
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
    }

    pub fn register_protocol(exe: &Path, protocol: Protocol) -> Result<(), String> {
        let command = protocol_command(exe)?;
        let icon = default_icon_value(exe)?;

        let root = create_key(&protocol_key_path(protocol))?;
        set_string(&root, None, protocol.description())?;
        // Presence of the (empty) "URL Protocol" value is what marks
        // the key as a protocol handler rather than a file class.
        set_string(&root, Some("URL Protocol"), "")?;
        drop(root);

        let icon_key = create_key(&protocol_icon_key_path(protocol))?;
        set_string(&icon_key, None, &icon)?;
        drop(icon_key);

        let cmd_key = create_key(&protocol_command_key_path(protocol))?;
        set_string(&cmd_key, None, &command)?;
        drop(cmd_key);

        notify_assoc_changed();
        Ok(())
    }

    pub fn unregister_protocol(exe: &Path, protocol: Protocol) -> Result<bool, String> {
        match protocol_status(exe, protocol) {
            Registration::Ours => {
                let wpath = wide(&protocol_key_path(protocol));
                let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wpath.as_ptr()) };
                if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                    return Err(format!(
                        "could not remove {} handler (error {rc})",
                        protocol.scheme()
                    ));
                }
                notify_assoc_changed();
                Ok(true)
            }
            // Absent, or another app owns it now: touch nothing.
            _ => Ok(false),
        }
    }

    pub fn protocol_status(exe: &Path, protocol: Protocol) -> Registration {
        match get_string(&protocol_command_key_path(protocol), None) {
            None => Registration::Absent,
            Some(stored) if command_belongs_to_exe(&stored, exe) => Registration::Ours,
            Some(_) => Registration::Other,
        }
    }

    pub fn set_autostart(exe: &Path, enabled: bool) -> Result<bool, String> {
        if enabled {
            let command = autostart_command(exe)?;
            let key = create_key(RUN_KEY_PATH)?;
            set_string(&key, Some(AUTOSTART_VALUE_NAME), &command)?;
            Ok(true)
        } else {
            // Only remove our own entry.
            match autostart_status(exe) {
                Registration::Ours => {
                    let wpath = wide(RUN_KEY_PATH);
                    let mut key: Hkey = std::ptr::null_mut();
                    let rc = unsafe {
                        RegOpenKeyExW(HKEY_CURRENT_USER, wpath.as_ptr(), 0, KEY_WRITE, &mut key)
                    };
                    if rc != ERROR_SUCCESS || key.is_null() {
                        return Err(format!("could not open Run key (error {rc})"));
                    }
                    let key = RegKey(key);
                    let wname = wide(AUTOSTART_VALUE_NAME);
                    let rc = unsafe { RegDeleteValueW(key.0, wname.as_ptr()) };
                    if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                        return Err(format!("could not remove autostart (error {rc})"));
                    }
                    Ok(true)
                }
                _ => Ok(false),
            }
        }
    }

    pub fn autostart_status(exe: &Path) -> Registration {
        match get_string(RUN_KEY_PATH, Some(AUTOSTART_VALUE_NAME)) {
            None => Registration::Absent,
            Some(stored) if command_belongs_to_exe(&stored, exe) => Registration::Ours,
            Some(_) => Registration::Other,
        }
    }

    // ---- tray ---------------------------------------------------------------

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;
    const NOTIFYICON_VERSION_4: u32 = 4;
    const IDI_APPLICATION: usize = 32512;

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: *mut c_void,
        id: u32,
        flags: u32,
        callback_message: u32,
        icon: *mut c_void,
        tip: [u16; 128],
        state: u32,
        state_mask: u32,
        info: [u16; 256],
        version_or_timeout: u32,
        info_title: [u16; 64],
        info_flags: u32,
        guid_item: [u8; 16],
        balloon_icon: *mut c_void,
    }

    /// Live tray icon. Dropping it removes the icon. See the module
    /// docs for the window-procedure wiring the caller must provide.
    pub struct TrayIcon {
        hwnd: isize,
        callback_msg: u32,
        tooltip: String,
        added: bool,
    }

    impl TrayIcon {
        pub fn new(hwnd: isize, callback_msg: u32, tooltip: &str) -> Result<Self, String> {
            if hwnd == 0 {
                return Err("tray icon needs a valid window handle".into());
            }
            let mut tray = TrayIcon {
                hwnd,
                callback_msg,
                tooltip: tooltip.to_string(),
                added: false,
            };
            tray.readd()?;
            Ok(tray)
        }

        fn data(&self) -> NotifyIconDataW {
            // SAFETY: NotifyIconDataW is plain-old-data; zeroed is the
            // documented starting state, then every field we rely on
            // is set explicitly. The icon is the stock application
            // icon until the exe ships its own icon resource, at
            // which point LoadIconW(NULL, IDI_APPLICATION) should be
            // replaced with the app's resource id.
            let mut data: NotifyIconDataW = unsafe { std::mem::zeroed() };
            data.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
            data.hwnd = self.hwnd as *mut c_void;
            data.id = 1;
            data.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            data.callback_message = self.callback_msg;
            data.icon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16) };
            let tip = tray_tooltip(&self.tooltip);
            data.tip[..tip.len()].copy_from_slice(&tip);
            data.version_or_timeout = NOTIFYICON_VERSION_4;
            data
        }

        /// Add (or re-add after an explorer restart / TaskbarCreated).
        pub fn readd(&mut self) -> Result<(), String> {
            let mut data = self.data();
            let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &mut data) };
            if ok == 0 {
                // Already present (re-add race): modify instead.
                let mut data = self.data();
                let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
                if ok == 0 {
                    return Err("Shell_NotifyIconW could not add the tray icon".into());
                }
            }
            self.added = true;
            Ok(())
        }

        pub fn set_tooltip(&mut self, tooltip: &str) -> Result<(), String> {
            self.tooltip = tooltip.to_string();
            if !self.added {
                return Ok(());
            }
            let mut data = self.data();
            let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
            if ok == 0 {
                return Err("Shell_NotifyIconW could not update the tray icon".into());
            }
            Ok(())
        }
    }

    impl Drop for TrayIcon {
        fn drop(&mut self) {
            if self.added {
                let mut data = self.data();
                unsafe { Shell_NotifyIconW(NIM_DELETE, &mut data) };
                self.added = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn quoting_plain_and_spaced_paths() {
        assert_eq!(
            quote_windows_arg(r"C:\OriginRust\origin-rust.exe"),
            r#""C:\OriginRust\origin-rust.exe""#
        );
        assert_eq!(
            quote_windows_arg(r"C:\Program Files\Origin Rust\origin-rust.exe"),
            r#""C:\Program Files\Origin Rust\origin-rust.exe""#
        );
    }

    #[test]
    fn quoting_hostile_quotes_and_backslashes() {
        // Embedded quote must be escaped, preceding backslashes doubled.
        assert_eq!(quote_windows_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_windows_arg(r#"a\"b"#), r#""a\\\"b""#);
        // Trailing backslash before the closing quote is doubled.
        assert_eq!(quote_windows_arg(r"C:\dir\"), r#""C:\dir\\""#);
        assert_eq!(quote_windows_arg(""), r#""""#);
        assert_eq!(quote_windows_arg("no-specials"), r#""no-specials""#);
    }

    #[test]
    fn protocol_and_autostart_commands() {
        let exe = PathBuf::from(r"C:\Program Files\Origin Rust\origin-rust.exe");
        assert_eq!(
            protocol_command(&exe).unwrap(),
            r#""C:\Program Files\Origin Rust\origin-rust.exe" "%1""#
        );
        assert_eq!(
            autostart_command(&exe).unwrap(),
            r#""C:\Program Files\Origin Rust\origin-rust.exe""#
        );
        assert_eq!(
            default_icon_value(&exe).unwrap(),
            r#""C:\Program Files\Origin Rust\origin-rust.exe",0"#
        );
        assert_eq!(
            autostart_command_with_args(&exe, &["--minimized", "a b"]).unwrap(),
            r#""C:\Program Files\Origin Rust\origin-rust.exe" "--minimized" "a b""#
        );
    }

    #[test]
    fn hostile_exe_paths_rejected() {
        for bad in [
            r#"C:\evil" -flag\origin-rust.exe"#,
            "C:\\evil\norigin-rust.exe",
            "",
        ] {
            assert!(protocol_command(&PathBuf::from(bad)).is_err(), "{bad:?}");
            assert!(autostart_command(&PathBuf::from(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn registry_paths_are_per_user_classes() {
        assert_eq!(
            protocol_key_path(Protocol::Magnet),
            r"Software\Classes\magnet"
        );
        assert_eq!(
            protocol_key_path(Protocol::Stremio),
            r"Software\Classes\stremio"
        );
        assert_eq!(
            protocol_command_key_path(Protocol::Magnet),
            r"Software\Classes\magnet\shell\open\command"
        );
        assert_eq!(
            protocol_icon_key_path(Protocol::Stremio),
            r"Software\Classes\stremio\DefaultIcon"
        );
        assert!(RUN_KEY_PATH.ends_with(r"CurrentVersion\Run"));
    }

    #[test]
    fn command_ownership_check() {
        let exe = PathBuf::from(r"C:\Program Files\Origin Rust\origin-rust.exe");
        assert!(command_belongs_to_exe(
            r#""C:\Program Files\Origin Rust\origin-rust.exe" "%1""#,
            &exe
        ));
        // Case-insensitive path comparison.
        assert!(command_belongs_to_exe(
            r#""c:\program files\origin rust\origin-rust.exe" "%1""#,
            &exe
        ));
        assert!(command_belongs_to_exe(
            r#""C:\Program Files\Origin Rust\origin-rust.exe",0"#,
            &exe
        ));
        // Another app, and a prefix-lookalike, are not ours.
        assert!(!command_belongs_to_exe(
            r#""C:\qBittorrent\qbittorrent.exe" "%1""#,
            &exe
        ));
        assert!(!command_belongs_to_exe(
            r#""C:\Program Files\Origin Rust\origin-rust.exe.evil" "%1""#,
            &exe
        ));
        assert!(!command_belongs_to_exe("", &exe));
    }

    #[test]
    fn tray_message_decoding() {
        assert_eq!(decode_tray_message(0x0202), Some(TrayAction::Show));
        assert_eq!(decode_tray_message(0x0203), Some(TrayAction::Show));
        assert_eq!(decode_tray_message(0x0205), Some(TrayAction::ContextMenu));
        assert_eq!(decode_tray_message(0x007B), Some(TrayAction::ContextMenu));
        assert_eq!(decode_tray_message(0x0208), Some(TrayAction::MiddleClick));
        assert_eq!(decode_tray_message(0x0200), None); // WM_MOUSEMOVE hover
        assert_eq!(decode_tray_message(0), None);
    }

    #[test]
    fn tray_tooltip_capped_and_terminated() {
        let tip = tray_tooltip("Origin Rust");
        assert_eq!(tip.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&tip[..tip.len() - 1]).unwrap(),
            "Origin Rust"
        );
        let long = tray_tooltip(&"x".repeat(500));
        assert_eq!(long.len(), 128); // 127 chars + NUL
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_stubs_are_honest() {
        let exe = PathBuf::from("/tmp/origin-rust");
        assert_eq!(
            protocol_status(&exe, Protocol::Magnet),
            Registration::Unsupported
        );
        assert_eq!(autostart_status(&exe), Registration::Unsupported);
        assert!(register_protocol(&exe, Protocol::Magnet).is_err());
        assert!(set_autostart(&exe, true).is_err());
        assert!(TrayIcon::new(1, 0x8001, "Origin Rust").is_err());
    }
}
