//! Secret storage for the Stremio session (authKey) and the addon
//! collection (transportUrls can embed debrid/config secrets).
//!
//! Windows: DPAPI `CryptProtectData`/`CryptUnprotectData`, current-user
//! scope (no `CRYPTPROTECT_LOCAL_MACHINE`), `CRYPTPROTECT_UI_FORBIDDEN`,
//! fixed app entropy. Direct crypt32 FFI — zero new dependencies, same
//! hand-rolled Win32 precedent as the rest of the app. There is **no
//! plaintext fallback on Windows**: if DPAPI fails, nothing is stored
//! and the user signs in again next launch.
//!
//! Non-Windows (Linux dev builds only): the blob is stored as-is in a
//! 0600 file under the data dir. This is a documented dev fallback, not
//! encryption — the shipped target is Windows/DPAPI.

use crate::storage;

const ENTROPY: &[u8] = b"origin-rust-session-v1";

/// Protect `plain` and persist it as `name` in the data dir.
pub fn save_protected(name: &str, plain: &[u8]) -> Result<(), String> {
    let blob = protect(plain)?;
    storage::save_bytes(name, &blob).map_err(|e| e.to_string())
}

/// Load and unprotect `name`. Any failure (missing, corrupt, different
/// Windows user/machine) returns `None` and deletes the blob: the app
/// treats it as signed out, never as an error to show raw.
pub fn load_protected(name: &str) -> Option<Vec<u8>> {
    let blob = storage::load_bytes(name)?;
    match unprotect(&blob) {
        Some(v) => Some(v),
        None => {
            storage::delete(name);
            None
        }
    }
}

pub fn delete_protected(name: &str) {
    storage::delete(name);
}

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

    fn run(input: &[u8], entropy: &[u8], protect: bool) -> Option<Vec<u8>> {
        let in_blob = DataBlob {
            cb_data: input.len() as u32,
            pb_data: input.as_ptr() as *mut u8,
        };
        let entropy_blob = DataBlob {
            cb_data: entropy.len() as u32,
            pb_data: entropy.as_ptr() as *mut u8,
        };
        let mut out = DataBlob {
            cb_data: 0,
            pb_data: std::ptr::null_mut(),
        };
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &in_blob,
                    std::ptr::null(),
                    &entropy_blob,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &in_blob,
                    std::ptr::null_mut(),
                    &entropy_blob,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 || out.pb_data.is_null() {
            return None;
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) }.to_vec();
        unsafe {
            LocalFree(out.pb_data as *mut c_void);
        }
        Some(bytes)
    }

    pub fn protect(plain: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        run(plain, entropy, true)
    }
    pub fn unprotect(blob: &[u8], entropy: &[u8]) -> Option<Vec<u8>> {
        run(blob, entropy, false)
    }
}

#[cfg(windows)]
fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    dpapi::protect(plain, ENTROPY)
        .ok_or_else(|| "Windows DPAPI could not protect the session; nothing was stored".into())
}

#[cfg(windows)]
fn unprotect(blob: &[u8]) -> Option<Vec<u8>> {
    dpapi::unprotect(blob, ENTROPY)
}

// Linux dev fallback: restricted-permissions file (0600 via storage).
// Documented, not encryption. Windows never takes this path.
#[cfg(not(windows))]
fn protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = b"origin-dev-plain-v1:".to_vec();
    out.extend_from_slice(plain);
    Ok(out)
}

#[cfg(not(windows))]
fn unprotect(blob: &[u8]) -> Option<Vec<u8>> {
    blob.strip_prefix(b"origin-dev-plain-v1:")
        .map(|v| v.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_round_trip() {
        let _guard = crate::storage::TEST_ENV_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("origin-session-test-{}", std::process::id()));
        std::env::set_var("ORIGIN_DATA_DIR", &dir);
        save_protected("s.bin", b"secret-value").unwrap();
        assert_eq!(load_protected("s.bin").unwrap(), b"secret-value");
        // corrupt blob -> None + deleted, no panic
        storage::save_bytes("s.bin", b"garbage").unwrap();
        assert!(load_protected("s.bin").is_none());
        assert!(storage::load_bytes("s.bin").is_none());
        delete_protected("s.bin");
        std::env::remove_var("ORIGIN_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
