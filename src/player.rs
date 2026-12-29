//! libmpv playback through a hand-written FFI loaded at runtime with
//! `libloading`. No build-time mpv dependency: the same binary runs where
//! libmpv is absent (the player screen then explains itself), and on Windows
//! it picks up the `libmpv-2.dll` shipped next to the exe.
//!
//! Video is rendered with the mpv render API (OpenGL) into the default
//! framebuffer, underneath the UI chrome — the same "video plane under a
//! transparent UI" model the TV apps use.

#![allow(non_camel_case_types)]

use std::ffi::{c_char, c_int, c_void, CString};
use std::path::PathBuf;

type mpv_handle = c_void;
type mpv_render_context = c_void;

const MPV_FORMAT_FLAG: c_int = 3;
const MPV_FORMAT_DOUBLE: c_int = 5;

// mpv_render_param_type
const MPV_RENDER_PARAM_INVALID: c_int = 0;
const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
const MPV_RENDER_PARAM_OPENGL_INIT_PARAMS: c_int = 2;
const MPV_RENDER_PARAM_OPENGL_FBO: c_int = 3;
const MPV_RENDER_PARAM_FLIP_Y: c_int = 4;

#[repr(C)]
struct MpvRenderParam {
    type_: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct MpvOpenGlInitParams {
    get_proc_address: Option<extern "C" fn(*mut c_void, *const c_char) -> *mut c_void>,
    get_proc_address_ctx: *mut c_void,
}

#[repr(C)]
struct MpvOpenGlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

type FnCreate = unsafe extern "C" fn() -> *mut mpv_handle;
type FnInitialize = unsafe extern "C" fn(*mut mpv_handle) -> c_int;
type FnSetOptionString =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
type FnCommand = unsafe extern "C" fn(*mut mpv_handle, *const *const c_char) -> c_int;
type FnGetProperty =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
type FnSetPropertyString =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
type FnErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
type FnGetPropertyString = unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> *mut c_char;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnTerminateDestroy = unsafe extern "C" fn(*mut mpv_handle);
type FnRenderContextCreate = unsafe extern "C" fn(
    *mut *mut mpv_render_context,
    *mut mpv_handle,
    *mut MpvRenderParam,
) -> c_int;
type FnRenderContextRender =
    unsafe extern "C" fn(*mut mpv_render_context, *mut MpvRenderParam) -> c_int;
type FnRenderContextFree = unsafe extern "C" fn(*mut mpv_render_context);

struct Fns {
    create: FnCreate,
    initialize: FnInitialize,
    set_option_string: FnSetOptionString,
    command: FnCommand,
    get_property: FnGetProperty,
    set_property_string: FnSetPropertyString,
    error_string: FnErrorString,
    get_property_string: FnGetPropertyString,
    free: FnFree,
    terminate_destroy: FnTerminateDestroy,
    render_context_create: FnRenderContextCreate,
    render_context_render: FnRenderContextRender,
    render_context_free: FnRenderContextFree,
}

/// Where to look for libmpv, in order. `ORIGIN_MPV_LIB` overrides everything
/// (used by the Linux proof to point at the conda-forge build in deps/).
fn library_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = std::env::var_os("ORIGIN_MPV_LIB") {
        out.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("libmpv-2.dll"));
            out.push(dir.join("libmpv.so.2"));
            // Dev layout: rust/target/<profile>/origin-rust -> ../../deps/...
            out.push(
                dir.join("../../deps/linux-mpv/mpv-env/lib/libmpv.so.2")
                    .canonicalize()
                    .unwrap_or_else(|_| dir.join("../../deps/linux-mpv/mpv-env/lib/libmpv.so.2")),
            );
            out.push(dir.join("../../deps/mpv").join("libmpv-2.dll"));
        }
    }
    #[cfg(windows)]
    {
        out.push(PathBuf::from("libmpv-2.dll"));
        out.push(PathBuf::from("mpv-2.dll"));
    }
    #[cfg(not(windows))]
    {
        out.push(PathBuf::from("libmpv.so.2"));
        out.push(PathBuf::from("libmpv.so"));
    }
    out
}

pub struct Player {
    _lib: libloading::Library,
    fns: Fns,
    handle: *mut mpv_handle,
    render_ctx: *mut mpv_render_context,
    pub library_path: String,
}

// The mpv handle is only touched from the UI thread.
unsafe impl Send for Player {}

impl Player {
    /// `get_proc_address` resolves OpenGL entry points (glutin's display).
    pub fn new(
        get_proc_address: extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
        get_proc_ctx: *mut c_void,
    ) -> Result<Self, String> {
        let mut last_err = String::new();
        let mut loaded: Option<(libloading::Library, String)> = None;
        for cand in library_candidates() {
            match unsafe { libloading::Library::new(&cand) } {
                Ok(lib) => {
                    loaded = Some((lib, cand.display().to_string()));
                    break;
                }
                Err(e) => last_err = format!("{}: {e}", cand.display()),
            }
        }
        let (lib, library_path) = loaded.ok_or_else(|| format!("libmpv not found ({last_err})"))?;

        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let s: libloading::Symbol<$ty> =
                    unsafe { lib.get($name.as_bytes()) }.map_err(|e| e.to_string())?;
                *s
            }};
        }
        let fns = Fns {
            create: sym!("mpv_create", FnCreate),
            initialize: sym!("mpv_initialize", FnInitialize),
            set_option_string: sym!("mpv_set_option_string", FnSetOptionString),
            command: sym!("mpv_command", FnCommand),
            get_property: sym!("mpv_get_property", FnGetProperty),
            set_property_string: sym!("mpv_set_property_string", FnSetPropertyString),
            error_string: sym!("mpv_error_string", FnErrorString),
            get_property_string: sym!("mpv_get_property_string", FnGetPropertyString),
            free: sym!("mpv_free", FnFree),
            terminate_destroy: sym!("mpv_terminate_destroy", FnTerminateDestroy),
            render_context_create: sym!("mpv_render_context_create", FnRenderContextCreate),
            render_context_render: sym!("mpv_render_context_render", FnRenderContextRender),
            render_context_free: sym!("mpv_render_context_free", FnRenderContextFree),
        };

        unsafe {
            let handle = (fns.create)();
            if handle.is_null() {
                return Err("mpv_create returned null".into());
            }
            let opt = |k: &str, v: &str| {
                let (k, v) = (CString::new(k).unwrap(), CString::new(v).unwrap());
                (fns.set_option_string)(handle, k.as_ptr(), v.as_ptr());
            };
            opt("vo", "libmpv");
            opt("hwdec", "auto-safe");
            if std::env::var_os("ORIGIN_MPV_VERBOSE").is_some() {
                opt("terminal", "yes");
                opt("msg-level", "all=v");
            } else {
                opt("terminal", "no");
            }
            opt("ytdl", "no");
            opt("cache", "yes");
            opt("keep-open", "yes");
            let rc = (fns.initialize)(handle);
            if rc < 0 {
                let msg = error_text(&fns, rc);
                (fns.terminate_destroy)(handle);
                return Err(format!("mpv_initialize: {msg}"));
            }

            let mut init = MpvOpenGlInitParams {
                get_proc_address: Some(get_proc_address),
                get_proc_address_ctx: get_proc_ctx,
            };
            let api = CString::new("opengl").unwrap();
            let mut params = [
                MpvRenderParam {
                    type_: MPV_RENDER_PARAM_API_TYPE,
                    data: api.as_ptr() as *mut c_void,
                },
                MpvRenderParam {
                    type_: MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                    data: &mut init as *mut _ as *mut c_void,
                },
                MpvRenderParam {
                    type_: MPV_RENDER_PARAM_INVALID,
                    data: std::ptr::null_mut(),
                },
            ];
            let mut render_ctx: *mut mpv_render_context = std::ptr::null_mut();
            let rc = (fns.render_context_create)(&mut render_ctx, handle, params.as_mut_ptr());
            if rc < 0 || render_ctx.is_null() {
                let msg = error_text(&fns, rc);
                (fns.terminate_destroy)(handle);
                return Err(format!("mpv_render_context_create: {msg}"));
            }

            Ok(Player {
                _lib: lib,
                fns,
                handle,
                render_ctx,
                library_path,
            })
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), String> {
        let cstrings: Vec<CString> = args
            .iter()
            .map(|a| CString::new(*a).map_err(|e| e.to_string()))
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let rc = unsafe { (self.fns.command)(self.handle, ptrs.as_ptr()) };
        if rc < 0 {
            Err(error_text(&self.fns, rc))
        } else {
            Ok(())
        }
    }

    pub fn load(&self, url: &str) -> Result<(), String> {
        self.command(&["loadfile", url, "replace"])
    }

    /// Load and resume at `start_secs` (mpv loadfile start option).
    pub fn load_at(&self, url: &str, start_secs: f64) -> Result<(), String> {
        if start_secs > 5.0 {
            self.command(&[
                "loadfile",
                url,
                "replace",
                "-1",
                &format!("start={start_secs:.1}"),
            ])
        } else {
            self.load(url)
        }
    }

    /// Add an external subtitle file/URL and select it.
    pub fn add_subtitle(&self, url: &str, title: &str, lang: &str) -> Result<(), String> {
        self.command(&["sub-add", url, "select", title, lang])
    }

    pub fn stop(&self) {
        let _ = self.command(&["stop"]);
    }

    pub fn set_paused(&self, paused: bool) {
        let k = CString::new("pause").unwrap();
        let v = CString::new(if paused { "yes" } else { "no" }).unwrap();
        unsafe {
            (self.fns.set_property_string)(self.handle, k.as_ptr(), v.as_ptr());
        }
    }

    pub fn seek_relative(&self, seconds: f64) {
        let _ = self.command(&["seek", &format!("{seconds}"), "relative"]);
    }

    pub fn seek_absolute(&self, seconds: f64) {
        let _ = self.command(&["seek", &format!("{seconds}"), "absolute"]);
    }

    fn get_double(&self, name: &str) -> Option<f64> {
        let k = CString::new(name).ok()?;
        let mut v: f64 = 0.0;
        let rc = unsafe {
            (self.fns.get_property)(
                self.handle,
                k.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut v as *mut _ as *mut c_void,
            )
        };
        (rc >= 0).then_some(v)
    }

    fn get_flag(&self, name: &str) -> Option<bool> {
        let k = CString::new(name).ok()?;
        let mut v: c_int = 0;
        let rc = unsafe {
            (self.fns.get_property)(
                self.handle,
                k.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut v as *mut _ as *mut c_void,
            )
        };
        (rc >= 0).then_some(v != 0)
    }

    pub fn position(&self) -> Option<f64> {
        self.get_double("time-pos")
    }
    pub fn duration(&self) -> Option<f64> {
        self.get_double("duration")
    }
    pub fn paused(&self) -> bool {
        self.get_flag("pause").unwrap_or(false)
    }
    pub fn buffering(&self) -> bool {
        self.get_flag("paused-for-cache").unwrap_or(false)
    }
    fn get_string(&self, name: &str) -> Option<String> {
        let k = CString::new(name).ok()?;
        unsafe {
            let p = (self.fns.get_property_string)(self.handle, k.as_ptr());
            if p.is_null() {
                return None;
            }
            let v = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.fns.free)(p as *mut c_void);
            Some(v)
        }
    }

    fn set_string(&self, name: &str, value: &str) {
        if let (Ok(k), Ok(v)) = (CString::new(name), CString::new(value)) {
            unsafe {
                (self.fns.set_property_string)(self.handle, k.as_ptr(), v.as_ptr());
            }
        }
    }

    /// Audio/subtitle tracks mpv currently sees.
    pub fn tracks(&self) -> Vec<Track> {
        let count: usize = self
            .get_string("track-list/count")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            let kind = self
                .get_string(&format!("track-list/{i}/type"))
                .unwrap_or_default();
            if kind != "audio" && kind != "sub" {
                continue;
            }
            out.push(Track {
                id: self
                    .get_string(&format!("track-list/{i}/id"))
                    .unwrap_or_default(),
                kind,
                lang: self.get_string(&format!("track-list/{i}/lang")),
                title: self.get_string(&format!("track-list/{i}/title")),
                selected: self
                    .get_string(&format!("track-list/{i}/selected"))
                    .map(|v| v == "yes")
                    .unwrap_or(false),
            });
        }
        out
    }

    /// Cycle audio ("aid") or subtitle ("sid", incl. off) selection.
    /// Returns a human label for the toast.
    pub fn cycle_track(&self, kind: &str) -> String {
        let prop = if kind == "audio" { "aid" } else { "sid" };
        let tracks: Vec<Track> = self
            .tracks()
            .into_iter()
            .filter(|t| t.kind == kind)
            .collect();
        if tracks.is_empty() {
            return format!(
                "No {} tracks",
                if kind == "audio" { "audio" } else { "subtitle" }
            );
        }
        let cur = tracks.iter().position(|t| t.selected);
        // subtitles cycle through off as an extra stop
        let next = match cur {
            Some(i) if i + 1 < tracks.len() => Some(i + 1),
            Some(_) if kind == "sub" => None,
            _ => Some(0),
        };
        match next {
            Some(i) => {
                self.set_string(prop, &tracks[i].id);
                format!(
                    "{}: {}",
                    if kind == "audio" {
                        "Audio"
                    } else {
                        "Subtitles"
                    },
                    tracks[i].label()
                )
            }
            None => {
                self.set_string(prop, "no");
                "Subtitles: off".into()
            }
        }
    }

    pub fn volume(&self) -> f64 {
        self.get_double("volume").unwrap_or(100.0)
    }
    pub fn set_volume(&self, v: f64) {
        self.set_string("volume", &format!("{:.0}", v.clamp(0.0, 130.0)));
    }
    pub fn speed(&self) -> f64 {
        self.get_double("speed").unwrap_or(1.0)
    }
    pub fn set_speed(&self, v: f64) {
        self.set_string("speed", &format!("{:.2}", v.clamp(0.25, 3.0)));
    }
    pub fn set_muted(&self, muted: bool) {
        self.set_string("mute", if muted { "yes" } else { "no" });
    }
    pub fn set_loop(&self, loop_: bool) {
        self.set_string("loop-file", if loop_ { "inf" } else { "no" });
    }
    /// video-aspect-override: "-1" = auto, else "16:9" / "4:3" / "21:9".
    pub fn set_aspect(&self, aspect: &str) {
        self.set_string("video-aspect-override", aspect);
    }
    /// Cache buffering percentage 0..100 while paused-for-cache.
    pub fn buffering_percent(&self) -> Option<f64> {
        self.get_double("cache-buffering-state")
    }
    pub fn screenshot_to_file(&self, path: &str) -> Result<(), String> {
        self.command(&["screenshot-to-file", path, "video"])
    }

    pub fn idle(&self) -> bool {
        self.get_flag("idle-active").unwrap_or(false)
    }

    /// Render the current video frame into the given GL framebuffer
    /// (0 = default framebuffer), sized width x height.
    pub fn render(&self, width: i32, height: i32, fbo_id: i32) {
        let mut fbo = MpvOpenGlFbo {
            fbo: fbo_id,
            w: width,
            h: height,
            internal_format: 0,
        };
        let mut flip: c_int = 1;
        let mut params = [
            MpvRenderParam {
                type_: MPV_RENDER_PARAM_OPENGL_FBO,
                data: &mut fbo as *mut _ as *mut c_void,
            },
            MpvRenderParam {
                type_: MPV_RENDER_PARAM_FLIP_Y,
                data: &mut flip as *mut _ as *mut c_void,
            },
            MpvRenderParam {
                type_: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let rc = unsafe { (self.fns.render_context_render)(self.render_ctx, params.as_mut_ptr()) };
        if rc < 0 {
            eprintln!(
                "[origin-rust] mpv_render_context_render: {}",
                error_text(&self.fns, rc)
            );
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            if !self.render_ctx.is_null() {
                (self.fns.render_context_free)(self.render_ctx);
            }
            if !self.handle.is_null() {
                (self.fns.terminate_destroy)(self.handle);
            }
        }
    }
}

fn error_text(fns: &Fns, rc: c_int) -> String {
    unsafe {
        let p = (fns.error_string)(rc);
        if p.is_null() {
            format!("mpv error {rc}")
        } else {
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".into();
    }
    let s = seconds as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: String,
    pub kind: String,
    pub lang: Option<String>,
    pub title: Option<String>,
    pub selected: bool,
}

impl Track {
    pub fn label(&self) -> String {
        match (&self.title, &self.lang) {
            (Some(t), Some(l)) if !t.is_empty() => format!("{t} ({l})"),
            (Some(t), _) if !t.is_empty() => t.clone(),
            (_, Some(l)) => l.clone(),
            _ => format!("track {}", self.id),
        }
    }
}
