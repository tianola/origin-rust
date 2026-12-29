//! Clipboard read for paste (Ctrl+V) in text fields.
//! Windows: hand-rolled Win32 `CF_UNICODETEXT` (no new dependency,
//! cross-builds with llvm-mingw). Linux dev: `wl-paste`/`xclip`/`xsel`
//! subprocess if present. Returns `None` when unavailable/empty — the
//! field simply does not change; paste failure is never an error state.

#[cfg(windows)]
pub fn read_text() -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        let result = if handle.is_null() {
            None
        } else {
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                None
            } else {
                let max = GlobalSize(handle) / 2;
                let slice = std::slice::from_raw_parts(ptr, max);
                let len = slice.iter().position(|&c| c == 0).unwrap_or(max);
                let text = String::from_utf16_lossy(&slice[..len]);
                GlobalUnlock(handle);
                if text.is_empty() {
                    None
                } else {
                    Some(text)
                }
            }
        };
        CloseClipboard();
        result
    }
}

#[cfg(not(windows))]
pub fn read_text() -> Option<String> {
    for (cmd, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("xclip", &["-selection", "clipboard", "-o"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
    ] {
        if let Ok(out) = std::process::Command::new(cmd).args(args).output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
    }
    None
}
