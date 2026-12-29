//! Origin, reimplemented in Rust — proof build.
//!
//! Unofficial reimplementation inspired by Stremio Origin /
//! betterstremio Origin (GPL-3.0). Not affiliated with Stremio.
//!
//! Usage:
//!   origin-rust                              interactive window
//!   origin-rust --screenshot out.png         render Home, save PNG, exit
//!   origin-rust --screenshot out.png --screen detail|player
//!   origin-rust --screenshot out.png --screen onboarding --lang el
//!   origin-rust --screenshot out.png --screen shortcuts
//!   origin-rust --screenshot out.png --screen a11y --size 1280x720
//!       (Settings accessibility rows; combine with --text-scale 130
//!        --high-contrast, or ORIGIN_TEXT_SCALE / ORIGIN_HIGH_CONTRAST)
//!   origin-rust --screenshot out.png --screen integration --size 1280x720
//!       (Settings Windows-integration / backup rows 11-16)
//!   origin-rust "magnet:?xt=urn:btih:…" | "stremio://…" | "https://…/manifest.json"
//!       deep link from a protocol handler / browser: parsed and
//!       validated by deeplink::parse, never passed to a shell.
//!       Protocol handlers and autostart are registered only from
//!       Settings (opt-in), never at startup or install time.

mod account;
mod addon;
mod addons;
mod app;
mod backup;
mod cast;
mod clipboard;
mod crashbundle;
mod deeplink;
mod discover;
mod display;
mod downloads;
mod gamepad;
mod i18n;
mod input;
mod library;
mod livetv;
mod net;
mod player;
mod ranking;
mod recommendations;
mod session;
mod settings;
mod storage;
mod text;
mod torrent;
mod ui;
mod update;
mod watchtogether;
mod win_integration;

use std::ffi::{c_char, c_void, CStr};
use std::num::NonZeroU32;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use glutin::config::{Config, ConfigTemplateBuilder};
use glutin::context::{
    ContextApi, ContextAttributesBuilder, NotCurrentGlContext, PossiblyCurrentContext, Version,
};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::prelude::*;
use glutin::surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::{ApiPreference, DisplayBuilder};
use raw_window_handle::HasWindowHandle;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::ModifiersState;
use winit::keyboard::{Key as WinitKey, NamedKey};
use winit::window::{Fullscreen, Window, WindowAttributes, WindowId, WindowLevel};

use app::{App, Key, Screen};
use ui::Renderer;

/// Append-only diagnostic log beside the exe (origin-rust.log), mirrored
/// to stderr. The interactive launch hides its console, so this file is
/// how a black-window report gets diagnosed after the fact.
pub(crate) fn log_line(msg: &str) {
    use std::io::Write;
    eprintln!("[origin-rust] {msg}");
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("origin-rust.log"))
            {
                let _ = writeln!(f, "[origin-rust] {msg}");
            }
        }
    }
}

/// Hide the empty console window on a normal (double-click) launch.
/// --console, --screenshot and --bench keep it for diagnostics.
#[cfg(windows)]
fn hide_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetConsoleWindow() -> *mut std::ffi::c_void;
    }
    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
    }
    unsafe {
        let hwnd = GetConsoleWindow();
        if !hwnd.is_null() {
            ShowWindow(hwnd, 0); // SW_HIDE
        }
    }
}
#[cfg(not(windows))]
fn hide_console() {}

/// Present the GL back buffer through GDI (StretchDIBits).
///
/// On the RX 580 test PC, WGL SwapBuffers returns success and the back
/// buffer is pixel-perfect (verified by read_pixels capture), yet DWM
/// shows a white/black client area — even a solid glClear never
/// appears. GDI presentation of the same pixels is the reliable path
/// on Windows; SwapBuffers still runs first for vsync pacing.
#[cfg(windows)]
fn gdi_present(window: &Window, renderer: &Renderer, buf: &mut Vec<u8>, scratch: &mut Vec<u8>) {
    use glow::HasContext;
    let size = window.inner_size();
    let (w, h) = (size.width as i32, size.height as i32);
    if w <= 0 || h <= 0 {
        return;
    }
    buf.resize((w * h * 4) as usize, 0);
    unsafe {
        renderer.gl().read_pixels(
            0,
            0,
            w,
            h,
            glow::BGRA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(buf)),
        );
    }
    // GL rows are bottom-up; a negative biHeight makes StretchDIBits
    // treat the buffer as top-down, so flip rows in place via a swap
    // of symmetric rows using a scratch row.
    let row = (w * 4) as usize;
    scratch.resize(row, 0);
    for y in 0..(h as usize) / 2 {
        let top = y * row;
        let bot = (h as usize - 1 - y) * row;
        scratch.copy_from_slice(&buf[top..top + row]);
        buf.copy_within(bot..bot + row, top);
        buf[bot..bot + row].copy_from_slice(&scratch);
    }
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels: i32,
        y_pels: i32,
        clr_used: u32,
        clr_important: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn ReleaseDC(hwnd: *mut std::ffi::c_void, hdc: *mut std::ffi::c_void) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn StretchDIBits(
            hdc: *mut std::ffi::c_void,
            x_dst: i32,
            y_dst: i32,
            w_dst: i32,
            h_dst: i32,
            x_src: i32,
            y_src: i32,
            w_src: i32,
            h_src: i32,
            bits: *const std::ffi::c_void,
            info: *const BitmapInfoHeader,
            usage: u32,
            rop: u32,
        ) -> i32;
    }
    let hwnd = match window.window_handle().map(|h| h.as_raw()) {
        Ok(raw_window_handle::RawWindowHandle::Win32(h)) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => return,
    };
    let info = BitmapInfoHeader {
        size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        width: w,
        height: -h,
        planes: 1,
        bit_count: 32,
        compression: 0, // BI_RGB
        size_image: 0,
        x_pels: 0,
        y_pels: 0,
        clr_used: 0,
        clr_important: 0,
    };
    unsafe {
        let hdc = GetDC(hwnd);
        if !hdc.is_null() {
            StretchDIBits(
                hdc,
                0,
                0,
                w,
                h,
                0,
                0,
                w,
                h,
                buf.as_ptr() as *const std::ffi::c_void,
                &info,
                0,          // DIB_RGB_COLORS
                0x00CC0020, // SRCCOPY
            );
            ReleaseDC(hwnd, hdc);
        }
    }
}
#[cfg(not(windows))]
fn gdi_present(_window: &Window, _renderer: &Renderer, _buf: &mut Vec<u8>, _scratch: &mut Vec<u8>) {
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum PresentMode {
    /// ANGLE EGL -> D3D11/DXGI swapchain (reference route).
    Angle,
    /// WGL SwapBuffers (broken on RX 580 driver, kept for diagnosis).
    Swap,
    /// Async PBO readback ring + GDI (fallback).
    Pbo,
    /// Synchronous readback + GDI (28/12 fix, last resort).
    Gdi,
}

fn present_mode() -> PresentMode {
    // Phase 4 settings screen value; env override still wins.
    if std::env::var_os("ORIGIN_PRESENT").is_none() {
        match settings::Settings::load().present_mode.as_str() {
            "angle" => return PresentMode::Angle,
            "swap" => return PresentMode::Swap,
            "gdi" => return PresentMode::Gdi,
            "pbo" => return PresentMode::Pbo,
            _ => {}
        }
    }
    if let Ok(v) = std::env::var("ORIGIN_PRESENT") {
        return match v.to_ascii_lowercase().as_str() {
            "angle" | "egl" => PresentMode::Angle,
            "swap" | "wgl" => PresentMode::Swap,
            "gdi" => PresentMode::Gdi,
            _ => PresentMode::Pbo,
        };
    }
    #[cfg(windows)]
    {
        // PBO default: measured 58.8 fps on the RX 580 and presents
        // correctly. ANGLE (ORIGIN_PRESENT=angle) drew perfectly but
        // presented white on that PC 29/12/2026; it becomes default
        // only after a proven on-screen run.
        PresentMode::Pbo
    }
    #[cfg(not(windows))]
    {
        PresentMode::Swap
    }
}

/// Double-buffered async PBO readback presenter: frame N is read into
/// a PBO while frame N-1 (already in CPU-visible memory) goes to GDI.
/// No glFinish, no CPU row flip (bottom-up DIB == GL row order).
#[cfg(windows)]
#[derive(Default)]
struct PboPresenter {
    pbos: [Option<glow::Buffer>; 2],
    idx: usize,
    size: (i32, i32),
    primed: bool,
}

#[cfg(windows)]
impl PboPresenter {
    fn present(
        &mut self,
        window: &Window,
        renderer: &Renderer,
        buf: &mut Vec<u8>,
        scratch: &mut Vec<u8>,
    ) {
        use glow::HasContext;
        let size = window.inner_size();
        let (w, h) = (size.width as i32, size.height as i32);
        if w <= 0 || h <= 0 {
            return;
        }
        let gl = renderer.gl();
        unsafe {
            if self.size != (w, h) {
                for pbo in self.pbos.iter_mut() {
                    if let Some(b) = pbo.take() {
                        gl.delete_buffer(b);
                    }
                    let b = match gl.create_buffer() {
                        Ok(b) => b,
                        Err(_) => {
                            gdi_present(window, renderer, buf, scratch);
                            return;
                        }
                    };
                    gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(b));
                    gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, w * h * 4, glow::STREAM_READ);
                    *pbo = Some(b);
                }
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
                self.size = (w, h);
                self.primed = false;
                self.idx = 0;
            }
            // queue async read of current frame
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.pbos[self.idx]);
            gl.read_pixels(
                0,
                0,
                w,
                h,
                glow::BGRA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::BufferOffset(0),
            );
            let prev = 1 - self.idx;
            if self.primed {
                gl.bind_buffer(glow::PIXEL_PACK_BUFFER, self.pbos[prev]);
                let ptr = gl.map_buffer_range(
                    glow::PIXEL_PACK_BUFFER,
                    0,
                    (w * h * 4) as i32,
                    glow::MAP_READ_BIT,
                );
                if !ptr.is_null() {
                    gdi_blit(window, ptr as *const u8, w, h);
                    gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
                }
            } else {
                self.primed = true;
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            self.idx = prev;
        }
    }
}

/// SetDIBitsToDevice of a bottom-up BGRA buffer (GL row order).
#[cfg(windows)]
fn gdi_blit(window: &Window, bits: *const u8, w: i32, h: i32) {
    #[repr(C)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels: i32,
        y_pels: i32,
        clr_used: u32,
        clr_important: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetDC(hwnd: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
        fn ReleaseDC(hwnd: *mut std::ffi::c_void, hdc: *mut std::ffi::c_void) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn SetDIBitsToDevice(
            hdc: *mut std::ffi::c_void,
            x: i32,
            y: i32,
            w: u32,
            h: u32,
            x_src: i32,
            y_src: i32,
            start_scan: u32,
            scan_lines: u32,
            bits: *const std::ffi::c_void,
            info: *const BitmapInfoHeader,
            usage: u32,
        ) -> i32;
    }
    let hwnd = match window.window_handle().map(|h| h.as_raw()) {
        Ok(raw_window_handle::RawWindowHandle::Win32(h)) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => return,
    };
    let info = BitmapInfoHeader {
        size: std::mem::size_of::<BitmapInfoHeader>() as u32,
        width: w,
        height: h, // positive = bottom-up, matches GL
        planes: 1,
        bit_count: 32,
        compression: 0,
        size_image: 0,
        x_pels: 0,
        y_pels: 0,
        clr_used: 0,
        clr_important: 0,
    };
    unsafe {
        let hdc = GetDC(hwnd);
        if !hdc.is_null() {
            SetDIBitsToDevice(
                hdc,
                0,
                0,
                w as u32,
                h as u32,
                0,
                0,
                0,
                h as u32,
                bits as *const std::ffi::c_void,
                &info,
                0,
            );
            ReleaseDC(hwnd, hdc);
        }
    }
}

// No Debug derive: a deep-link argument can carry addon config
// secrets in its query string and must never land in a log line.
#[derive(Clone)]
struct Args {
    console: bool,
    screenshot: Option<String>,
    bench_secs: Option<u64>,
    screen: Screen,
    start_screen: Option<Screen>,
    picker_shot: bool,
    buffering_shot: bool,
    cast_shot: bool,
    onboarding_shot: bool,
    shortcuts_shot: bool,
    a11y_shot: bool,
    integration_shot: bool,
    /// First non-flag argument, already validated by
    /// deeplink::parse (Err = hostile/invalid, toast only).
    deeplink: Option<Result<deeplink::DeepLink, deeplink::DeepLinkError>>,
    lang: Option<String>,
    text_scale: Option<u32>,
    high_contrast: bool,
    selftest_torrent: Option<String>,
    selftest_seconds: u64,
    selftest_dlna: bool,
    selftest_watch: bool,
    selftest_livetv: Option<String>,
    width: u32,
    height: u32,
}

fn parse_screen(name: &str) -> Screen {
    match name {
        "detail" => Screen::Detail,
        "player" => Screen::Player,
        "search" => Screen::Search,
        "signin" => Screen::SignIn,
        "account" => Screen::Account,
        "mylist" => Screen::MyList,
        "addons" => Screen::Addons,
        "downloads" => Screen::Downloads,
        "anime" | "catalogue" | "discover" => Screen::Discover,
        "livetv" | "live" => Screen::LiveTv,
        "foryou" => Screen::ForYou,
        "watch" | "together" => Screen::WatchTogether,
        "settings" => Screen::Settings,
        _ => Screen::Home,
    }
}

fn parse_args() -> Args {
    let mut args = Args {
        console: false,
        screenshot: None,
        bench_secs: None,
        screen: Screen::Home,
        start_screen: None,
        picker_shot: false,
        buffering_shot: false,
        cast_shot: false,
        onboarding_shot: false,
        shortcuts_shot: false,
        a11y_shot: false,
        integration_shot: false,
        deeplink: None,
        lang: None,
        text_scale: None,
        high_contrast: false,
        selftest_torrent: None,
        selftest_seconds: 120,
        selftest_dlna: false,
        selftest_watch: false,
        selftest_livetv: None,
        width: 1600,
        height: 900,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--screenshot" => {
                args.screenshot = it.next();
                args.width = 1920;
                args.height = 1080;
            }
            "--bench" => {
                args.bench_secs = it.next().and_then(|v| v.parse().ok());
                args.width = 1920;
                args.height = 1080;
            }
            "--screen" => match it.next().as_deref() {
                Some("picker") => {
                    args.picker_shot = true;
                    args.screen = Screen::Home;
                }
                Some("buffering") => {
                    args.buffering_shot = true;
                    args.screen = Screen::Player;
                }
                Some("cast") => {
                    args.buffering_shot = true;
                    args.cast_shot = true;
                    args.screen = Screen::Player;
                }
                Some("onboarding") => {
                    args.onboarding_shot = true;
                    args.screen = Screen::Home;
                }
                Some("shortcuts") => {
                    args.shortcuts_shot = true;
                    args.screen = Screen::Home;
                }
                Some("a11y") => {
                    args.a11y_shot = true;
                    args.screen = Screen::Settings;
                }
                Some("integration") => {
                    args.integration_shot = true;
                    args.screen = Screen::Settings;
                }
                other => {
                    args.screen = other.map(parse_screen).unwrap_or(Screen::Home);
                }
            },
            "--start" => match it.next().as_deref() {
                Some("onboarding") => args.onboarding_shot = true,
                Some("shortcuts") => args.shortcuts_shot = true,
                Some("a11y") => {
                    args.a11y_shot = true;
                    args.start_screen = Some(Screen::Settings);
                }
                Some("integration") => {
                    args.integration_shot = true;
                    args.start_screen = Some(Screen::Settings);
                }
                other => args.start_screen = other.map(parse_screen),
            },
            "--lang" => {
                args.lang = it.next();
            }
            "--text-scale" => {
                args.text_scale = it.next().and_then(|v| v.parse().ok());
            }
            "--high-contrast" => args.high_contrast = true,
            "--size" => {
                if let Some(v) = it.next() {
                    if let Some((w, h)) = v.split_once('x') {
                        args.width = w.parse().unwrap_or(args.width);
                        args.height = h.parse().unwrap_or(args.height);
                    }
                }
            }
            "--console" => args.console = true,
            "--selftest-torrent" => {
                args.selftest_torrent = it.next();
                args.console = true;
            }
            "--selftest-seconds" => {
                args.selftest_seconds = it.next().and_then(|v| v.parse().ok()).unwrap_or(120);
            }
            "--selftest-torrent-local" => {
                args.selftest_torrent = it.next().map(|f| format!("local:{f}"));
                args.console = true;
            }
            "--selftest-dlna" => {
                args.selftest_dlna = true;
                args.console = true;
            }
            "--selftest-watchtogether" => {
                args.selftest_watch = true;
                args.console = true;
            }
            "--selftest-livetv" => {
                args.selftest_livetv = it.next();
                args.console = true;
            }
            "--help" | "-h" => {
                println!(
                    "origin-rust [--screenshot <path.png>] [--screen home|detail|player|search|signin|account|mylist|addons|downloads|picker|buffering|anime|catalogue|livetv|foryou|watch|settings|onboarding|shortcuts|a11y|integration] [--start signin|home|downloads|onboarding|shortcuts|a11y|integration] [--lang en|el] [--text-scale 100|115|130] [--high-contrast] [--size WxH] [--bench secs] [--selftest-torrent <magnet>] [--selftest-dlna] [--selftest-watchtogether] [--selftest-livetv <m3u-url-or-file>] [magnet:|stremio:|https://…/manifest.json deep link]"
                );
                std::process::exit(0);
            }
            other if other.starts_with('-') => {
                // Unknown flag: log a bounded prefix only.
                let shown: String = other.chars().take(64).collect();
                eprintln!("[origin-rust] ignoring unknown argument {shown}");
            }
            other => {
                // Any non-flag argument is a deep link candidate
                // (protocol handler / browser launch). Validate it
                // now; the raw string is dropped here and never
                // reaches a shell, the torrent engine, or a log.
                if args.deeplink.is_none() {
                    args.deeplink = Some(deeplink::parse(other));
                } else {
                    eprintln!("[origin-rust] ignoring extra link argument");
                }
            }
        }
    }
    args
}

struct GlState {
    window: Window,
    // WGL bootstrap window must outlive the display/context it created.
    _bootstrap: Option<Window>,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    config: Config,
}

struct Runner {
    args: Args,
    gl: Option<GlState>,
    renderer: Option<Renderer>,
    app: Option<App>,
    net_rx: Option<mpsc::Receiver<net::NetEvent>>,
    display: Option<Box<glutin::display::Display>>,
    last_frame: Instant,
    frame_times_ms: Vec<f64>,
    draw_times_ms: Vec<f64>,
    started: Instant,
    shot_stage: u8,
    bench_start: Option<Instant>,
    bench_frames: u64,
    shot_frames: u32,
    mouse_px: (f64, f64),
    fullscreen: bool,
    modifiers: ModifiersState,
    frames_drawn: u64,
    present_buf: Vec<u8>,
    present_scratch: Vec<u8>,
    gamepad: gamepad::Gamepad,
    gamepad_clock: Instant,
    pip_applied: bool,
    present: PresentMode,
    /// Last known window scale factor + monitor identity, for
    /// multi-monitor/DPI move handling and logging.
    scale_factor: f64,
    monitor_label: String,
    #[cfg(windows)]
    pbo: PboPresenter,
    /// Tray icon, present only while the Settings toggle is on
    /// (default off). Dropping it removes the icon.
    #[cfg(windows)]
    tray: Option<win_integration::TrayIcon>,
    #[cfg(windows)]
    tray_applied: bool,
}

extern "C" fn mpv_get_proc(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let display = unsafe { &*(ctx as *const glutin::display::Display) };
    let cname = unsafe { CStr::from_ptr(name) };
    display.get_proc_address(cname) as *mut c_void
}

fn monitor_label(window: &Window) -> String {
    match window.current_monitor() {
        Some(m) => format!(
            "{} {}x{} scale={}",
            m.name().unwrap_or_else(|| "monitor".into()),
            m.size().width,
            m.size().height,
            m.scale_factor()
        ),
        None => "unknown".into(),
    }
}

/// UI fills the whole window at any aspect (widescreen fix 0.9.0):
/// layout height is 1080 units, layout width follows the aspect, so
/// there are no black bars around the UI. Only video letterboxes,
/// inside mpv, for its own aspect.
fn full_viewport(win_w: u32, win_h: u32) -> (i32, i32, i32, i32) {
    (0, 0, win_w.max(1) as i32, win_h.max(1) as i32)
}

impl Runner {
    fn viewport(&self) -> (i32, i32, i32, i32) {
        match &self.gl {
            Some(gl) => {
                let size = gl.window.inner_size();
                full_viewport(size.width, size.height)
            }
            None => (0, 0, 1920, 1080),
        }
    }

    fn to_layout(&self, px: f64, py: f64) -> (f32, f32) {
        let (vx, vy, vw, vh) = self.viewport();
        (
            (px as f32 - vx as f32) / vw as f32
                * ui::layout_w_for(vw.max(1) as u32, vh.max(1) as u32),
            (py as f32 - vy as f32) / vh as f32 * ui::LAYOUT_H,
        )
    }

    fn init_gl(&mut self, event_loop: &ActiveEventLoop) {
        // Fit the window inside the monitor: the default 1600x900 is
        // taller than e.g. a 1680x720 logical desktop, which left the
        // window hanging off-screen.
        if self.args.screenshot.is_none() {
            if let Some(monitor) = event_loop.primary_monitor() {
                let ms = monitor.size();
                let max_w = (ms.width as f32 * 0.94) as u32;
                let max_h = (ms.height as f32 * 0.88) as u32;
                if self.args.width > max_w {
                    self.args.width = max_w;
                    // keep height: layout follows aspect now
                }
                if self.args.height > max_h {
                    self.args.height = max_h;
                    // keep width: layout follows aspect now
                }
                log_line(&format!(
                    "monitor {}x{} scale={} -> window {}x{}",
                    ms.width,
                    ms.height,
                    monitor.scale_factor(),
                    self.args.width,
                    self.args.height
                ));
            }
        }
        let interactive = self.args.screenshot.is_none() && self.args.bench_secs.is_none();
        let attrs = WindowAttributes::default()
            .with_title("Origin")
            .with_inner_size(PhysicalSize::new(self.args.width, self.args.height))
            .with_min_inner_size(PhysicalSize::new(800, 450))
            .with_maximized(interactive)
            .with_decorations(self.args.screenshot.is_none());
        // No MSAA: the liquid-glass backdrop blits the window down to
        // quarter resolution, and blitFramebuffer from a multisampled
        // default framebuffer with mismatched rects is
        // INVALID_OPERATION (observed 0x0502 every frame on RX 580,
        // window presented white/black). The SDF shader does its own
        // analytic AA on every edge, so MSAA bought nothing.
        let mut built = None;
        for samples in [0u8] {
            let mut template = ConfigTemplateBuilder::new()
                .with_single_buffering(false)
                .with_alpha_size(if self.present == PresentMode::Angle {
                    8
                } else {
                    0
                })
                .with_depth_size(0)
                .with_stencil_size(0);
            if samples > 0 {
                template = template.with_multisampling(samples);
            }
            // WGL bootstrap poisons the window it is given: display
            // creation SetPixelFormat()s a dummy format on it, and a
            // window's pixel format can only be set once, so the real
            // config never applies (glutin ignores that error) and
            // SwapBuffers presents white forever while the back buffer
            // draws perfectly. Give the builder a throwaway hidden
            // window, then create the real window fresh below.
            #[cfg(windows)]
            let builder_attrs = WindowAttributes::default()
                .with_title("Origin GL bootstrap")
                .with_inner_size(PhysicalSize::new(64, 64))
                .with_visible(false);
            #[cfg(not(windows))]
            let builder_attrs = attrs.clone();
            let mut display_builder =
                DisplayBuilder::new().with_window_attributes(Some(builder_attrs));
            if self.present == PresentMode::Angle {
                display_builder = display_builder.with_preference(ApiPreference::PreferEgl);
            }
            match display_builder.build(event_loop, template, |configs| {
                // Pick a plain hardware RGB8 window config. Taking the
                // first config blindly can land on an alpha/sRGB/float
                // pixel format whose back buffer draws fine (read_pixels
                // perfect) but presents white under DWM on some drivers.
                let configs: Vec<_> = configs.collect();
                log_line(&format!("GL configs offered: {}", configs.len()));
                for (i, c) in configs.iter().take(3).enumerate() {
                    log_line(&format!(
                        "config[{i}] alpha={} srgb={} float={} samples={} hw={} transparency={:?}",
                        c.alpha_size(),
                        c.srgb_capable(),
                        c.float_pixels(),
                        c.num_samples(),
                        c.hardware_accelerated(),
                        c.supports_transparency()
                    ));
                }
                configs
                    .iter()
                    .find(|c| {
                        c.hardware_accelerated()
                            && (self.present == PresentMode::Angle || c.alpha_size() == 0)
                            && !c.srgb_capable()
                            && !c.float_pixels()
                            && c.num_samples() == 0
                    })
                    .or_else(|| configs.iter().find(|c| c.hardware_accelerated()))
                    .unwrap_or_else(|| configs.first().expect("no GL config"))
                    .clone()
            }) {
                Ok(pair) => {
                    built = Some(pair);
                    break;
                }
                Err(e) => eprintln!("[origin-rust] GL config samples={samples} failed: {e}"),
            }
        }
        let (bootstrap_window, config) = built.expect("display builder");
        #[cfg(windows)]
        let (window, bootstrap) = {
            let window =
                glutin_winit::finalize_window(event_loop, attrs, &config).expect("finalize window");
            (window, bootstrap_window)
        };
        #[cfg(not(windows))]
        let (window, bootstrap) = (bootstrap_window.expect("window"), None);
        let display = Box::new(config.display());
        let raw_handle = window.window_handle().expect("window handle").as_raw();

        let context_attrs = if self.present == PresentMode::Angle {
            ContextAttributesBuilder::new()
                .with_context_api(ContextApi::Gles(Some(Version::new(3, 0))))
                .build(Some(raw_handle))
        } else {
            ContextAttributesBuilder::new()
                .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
                .build(Some(raw_handle))
        };
        let not_current = unsafe {
            display
                .create_context(&config, &context_attrs)
                .or_else(|_| {
                    let fallback = ContextAttributesBuilder::new().build(Some(raw_handle));
                    display.create_context(&config, &fallback)
                })
                .expect("GL context")
        };
        let size = window.inner_size();
        log_line(&format!(
            "window inner={}x{} scale={} config_samples={}",
            size.width,
            size.height,
            window.scale_factor(),
            config.num_samples()
        ));
        log_line(&format!(
            "chosen config alpha={} srgb={} float={} hw={}",
            config.alpha_size(),
            config.srgb_capable(),
            config.float_pixels(),
            config.hardware_accelerated()
        ));
        let surface_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw_handle,
            NonZeroU32::new(size.width.max(1)).unwrap(),
            NonZeroU32::new(size.height.max(1)).unwrap(),
        );
        let surface = unsafe {
            display
                .create_window_surface(&config, &surface_attrs)
                .expect("GL surface")
        };
        log_line(&format!(
            "surface single_buffered={} size={:?}x{:?}",
            surface.is_single_buffered(),
            surface.width(),
            surface.height()
        ));
        let context = not_current.make_current(&surface).expect("make current");
        // Wait(1) blocked two 60Hz periods on the RX 580 (30fps in
        // both ANGLE and WGL swap modes); pace manually instead.
        let _ = surface.set_swap_interval(&context, SwapInterval::DontWait);

        let glow_ctx = unsafe {
            glow::Context::from_loader_function(|name| {
                let cname = std::ffi::CString::new(name).unwrap();
                display.get_proc_address(&cname)
            })
        };
        let renderer = Renderer::new(glow_ctx).expect("renderer");
        unsafe {
            use glow::HasContext;
            let gl = renderer.gl();
            log_line(&format!(
                "GL vendor={:?} renderer={:?} version={:?}",
                gl.get_parameter_string(glow::VENDOR),
                gl.get_parameter_string(glow::RENDERER),
                gl.get_parameter_string(glow::VERSION)
            ));
        }

        // CLI overrides feed the same env paths App::new already
        // honours (ORIGIN_LANG / ORIGIN_TEXT_SCALE / ORIGIN_HIGH_CONTRAST).
        if let Some(lang) = &self.args.lang {
            std::env::set_var("ORIGIN_LANG", lang);
        }
        if let Some(pct) = self.args.text_scale {
            std::env::set_var("ORIGIN_TEXT_SCALE", pct.to_string());
        }
        if self.args.high_contrast {
            std::env::set_var("ORIGIN_HIGH_CONTRAST", "1");
        }
        let (tx, rx) = mpsc::channel::<net::NetEvent>();
        let display_ptr = &*display as *const glutin::display::Display as *mut c_void;
        let mut app = App::new(tx, mpv_get_proc, display_ptr);
        if let Some(start) = self.args.start_screen {
            app.screen = start;
        } else if let Ok(start) = std::env::var("ORIGIN_START_SCREEN") {
            app.screen = parse_screen(&start);
        }
        if self.args.onboarding_shot {
            app.show_onboarding_for_screenshot();
        } else if self.args.screenshot.is_some() {
            // Captures of other screens are never covered by the tour.
            app.suppress_onboarding_for_screenshot();
        }
        if self.args.shortcuts_shot {
            app.show_shortcuts_for_screenshot();
        }
        if self.args.a11y_shot {
            app.prepare_a11y_screenshot();
        }
        if self.args.integration_shot {
            app.prepare_integration_screenshot();
        }
        // Deep link launch: act once the app exists. Screenshot and
        // bench runs ignore links (fixture captures stay inert).
        if self.args.screenshot.is_none() && self.args.bench_secs.is_none() {
            if let Some(result) = self.args.deeplink.clone() {
                app.handle_deeplink(result);
            }
        }

        self.scale_factor = window.scale_factor();
        self.monitor_label = monitor_label(&window);
        log_line(&format!(
            "display monitor={} scale={}",
            self.monitor_label, self.scale_factor
        ));
        window.set_visible(true);
        window.focus_window();
        self.display = Some(display);
        self.renderer = Some(renderer);
        self.app = Some(app);
        self.net_rx = Some(rx);
        self.gl = Some(GlState {
            window,
            _bootstrap: bootstrap,
            surface,
            context,
            config,
        });
    }

    fn screenshot_ready(&mut self) -> bool {
        let app = self.app.as_ref().unwrap();
        let elapsed = self.started.elapsed();
        if elapsed > Duration::from_secs(45) {
            eprintln!("[origin-rust] screenshot timeout; capturing anyway");
            return true;
        }
        match self.shot_stage {
            0 => {
                // Phase-1 screens (fixture state) do not wait on the
                // network; the picker shot uses labelled mock choices.
                if self.args.picker_shot {
                    self.app.as_mut().unwrap().seed_mock_picker();
                    self.shot_stage = 2;
                    return false;
                }
                if self.args.onboarding_shot
                    || self.args.shortcuts_shot
                    || self.args.a11y_shot
                    || self.args.integration_shot
                {
                    self.shot_stage = 2;
                    return false;
                }
                if self.args.buffering_shot {
                    let app = self.app.as_mut().unwrap();
                    app.seed_mock_buffering();
                    if self.args.cast_shot {
                        app.seed_mock_cast();
                    }
                    self.shot_stage = 2;
                    return false;
                }
                match self.args.screen {
                    Screen::SignIn
                    | Screen::Account
                    | Screen::Addons
                    | Screen::MyList
                    | Screen::Downloads
                    | Screen::Discover
                    | Screen::LiveTv
                    | Screen::ForYou
                    | Screen::WatchTogether
                    | Screen::Settings => {
                        let app = self.app.as_mut().unwrap();
                        app.prepare_screenshot_screen(self.args.screen);
                        self.shot_stage = 2;
                        return false;
                    }
                    _ => {}
                }
                if !app.catalogs_loaded() {
                    return false;
                }
                match self.args.screen {
                    Screen::Home => self.shot_stage = 2,
                    Screen::Detail => {
                        // series detail so the episode list is in frame
                        let series = app
                            .rows
                            .get(2)
                            .and_then(|r| r.metas.first().cloned())
                            .or_else(|| app.billboard.clone());
                        if let Some(m) = series {
                            self.app.as_mut().unwrap().open_detail(m);
                        }
                        self.shot_stage = 2;
                    }
                    Screen::Player => {
                        if let Some(m) = app.billboard.clone() {
                            self.app.as_mut().unwrap().start_player(&m);
                        }
                        self.shot_stage = 1;
                    }
                    Screen::Search => {
                        let app = self.app.as_mut().unwrap();
                        app.screen = Screen::Search;
                        for c in "matrix".chars() {
                            app.on_key(Key::Char(c));
                        }
                        app.submit_search();
                        self.shot_stage = 2;
                    }
                    Screen::SignIn
                    | Screen::Account
                    | Screen::MyList
                    | Screen::Addons
                    | Screen::Downloads
                    | Screen::Discover
                    | Screen::LiveTv
                    | Screen::ForYou
                    | Screen::WatchTogether
                    | Screen::Settings => {
                        self.shot_stage = 2;
                    }
                }
                false
            }
            1 => {
                let app = self.app.as_mut().unwrap();
                if let Some(p) = &app.player {
                    if self.shot_frames % 60 == 0 {
                        eprintln!(
                            "[origin-rust] player wait: pos={:?} dur={:?} paused={} buffering={} idle={}",
                            p.position(),
                            p.duration(),
                            p.paused(),
                            p.buffering(),
                            p.idle()
                        );
                    }
                    self.shot_frames += 1;
                    if p.duration().unwrap_or(0.0) > 60.0 {
                        p.seek_absolute(42.0);
                        self.shot_stage = 3;
                        self.shot_frames = 0;
                        self.started = Instant::now();
                    }
                } else if app.player_error.is_some() {
                    self.shot_stage = 2;
                }
                false
            }
            3 => {
                if elapsed > Duration::from_millis(3000) {
                    if let Some(p) = &self.app.as_ref().unwrap().player {
                        let pos = p.position().unwrap_or(0.0);
                        eprintln!("[origin-rust] player position {pos:.1}s, pausing for shot");
                        p.set_paused(true);
                    }
                    self.shot_stage = 2;
                    self.shot_frames = 0;
                    self.started = Instant::now();
                }
                false
            }
            _ => {
                let need = if self.args.picker_shot
                    || self.args.buffering_shot
                    || self.args.onboarding_shot
                    || self.args.shortcuts_shot
                    || self.args.a11y_shot
                    || self.args.integration_shot
                {
                    0
                } else {
                    match self.args.screen {
                        Screen::Home => 6,
                        Screen::Detail => 3,
                        Screen::Player => 0,
                        Screen::Search => 12,
                        Screen::MyList => 4,
                        Screen::SignIn
                        | Screen::Account
                        | Screen::Addons
                        | Screen::Downloads
                        | Screen::LiveTv
                        | Screen::WatchTogether
                        | Screen::Settings => 0,
                        Screen::Discover | Screen::ForYou => 4,
                    }
                };
                if app.images_ready >= need || elapsed > Duration::from_secs(25) {
                    self.shot_frames += 1;
                    self.shot_frames > 24
                } else {
                    false
                }
            }
        }
    }

    fn capture(&mut self, path: &str) {
        use glow::HasContext;
        let (vx, vy, vw, vh) = self.viewport();
        let renderer = self.renderer.as_ref().unwrap();
        let gl = renderer.gl();
        let mut pixels = vec![0u8; (vw * vh * 4) as usize];
        unsafe {
            gl.read_pixels(
                vx,
                vy,
                vw,
                vh,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        let row = (vw * 4) as usize;
        let mut flipped = vec![0u8; pixels.len()];
        for y in 0..vh as usize {
            let src = y * row;
            let dst = (vh as usize - 1 - y) * row;
            flipped[dst..dst + row].copy_from_slice(&pixels[src..src + row]);
        }
        let img =
            image::RgbaImage::from_raw(vw as u32, vh as u32, flipped).expect("screenshot buffer");
        img.save(path).expect("save screenshot");
        eprintln!("[origin-rust] screenshot saved to {path} ({vw}x{vh})");
    }

    fn report_frame_times(&self) {
        let stats = |v: &[f64]| -> (f64, f64) {
            if v.is_empty() {
                return (0.0, 0.0);
            }
            let avg = v.iter().sum::<f64>() / v.len() as f64;
            let mut sorted = v.to_vec();
            sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let p95 = sorted[((sorted.len() as f64 * 0.95) as usize).min(sorted.len() - 1)];
            (avg, p95)
        };
        let (f_avg, f_p95) = stats(&self.frame_times_ms);
        let (d_avg, d_p95) = stats(&self.draw_times_ms);
        let half = self.frame_times_ms.len() / 2;
        let (s_avg, s_p95) = stats(&self.frame_times_ms[half..]);
        let (sd_avg, sd_p95) = stats(&self.draw_times_ms[half.min(self.draw_times_ms.len())..]);
        eprintln!(
            "[origin-rust] frames={} frame avg={f_avg:.2}ms p95={f_p95:.2}ms | draw avg={d_avg:.2}ms p95={d_p95:.2}ms | steady(2nd half) frame avg={s_avg:.2}ms p95={s_p95:.2}ms draw avg={sd_avg:.2}ms p95={sd_p95:.2}ms",
            self.frame_times_ms.len()
        );
    }
}

#[cfg(windows)]
impl Runner {
    /// Create/remove the tray icon to match the Settings toggle
    /// (default off; screenshot/bench/fixture never show one).
    /// Creation failure is logged once per toggle, not retried
    /// every frame.
    fn sync_tray(&mut self) {
        if tray_readd_requested() {
            if let Some(tray) = &mut self.tray {
                if let Err(e) = tray.readd() {
                    log_line(&format!("tray re-add after explorer restart failed: {e}"));
                }
            }
        }
        let wanted = self.args.screenshot.is_none()
            && self.args.bench_secs.is_none()
            && self
                .app
                .as_ref()
                .map(|a| a.tray_icon_wanted())
                .unwrap_or(false);
        if wanted == self.tray_applied {
            return;
        }
        self.tray_applied = wanted;
        if !wanted {
            self.tray = None; // drop removes the icon
            log_line("tray icon removed (setting off)");
            return;
        }
        let hwnd = match self.gl.as_ref().and_then(|gl| {
            gl.window
                .window_handle()
                .ok()
                .and_then(|h| match h.as_raw() {
                    raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
                    _ => None,
                })
        }) {
            Some(hwnd) => hwnd,
            None => {
                log_line("tray icon: no Win32 window handle yet");
                self.tray_applied = false;
                return;
            }
        };
        install_tray_subclass(hwnd);
        match win_integration::TrayIcon::new(hwnd, TRAY_CALLBACK_MSG, "Origin Rust") {
            Ok(tray) => {
                self.tray = Some(tray);
                log_line("tray icon added (setting on)");
            }
            Err(e) => log_line(&format!("tray icon failed: {e}")),
        }
    }
}

// ---- tray window-procedure subclass (Windows) -------------------------------
//
// winit owns the window procedure; the tray callback message
// (WM_APP+1) would otherwise be swallowed by it. Subclassing once —
// only when the user first enables the tray setting — intercepts
// exactly that message plus TaskbarCreated (explorer restart) and
// forwards everything else to winit's original procedure unchanged.
// Show restores/focuses the window; right-click opens a native
// Show/Quit menu; Quit posts WM_CLOSE so the normal winit
// CloseRequested path (frame report, clean exit) runs.

#[cfg(windows)]
const TRAY_CALLBACK_MSG: u32 = 0x8000 + 1; // WM_APP + 1
#[cfg(windows)]
static TRAY_ORIG_WNDPROC: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
#[cfg(windows)]
static TRAY_TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
#[cfg(windows)]
static TRAY_READD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(windows)]
fn tray_readd_requested() -> bool {
    TRAY_READD.swap(false, std::sync::atomic::Ordering::SeqCst)
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn install_tray_subclass(hwnd: isize) {
    use std::sync::atomic::Ordering;
    if TRAY_ORIG_WNDPROC.load(Ordering::SeqCst) != 0 {
        return; // already subclassed; stays installed (inert without icon)
    }
    #[link(name = "user32")]
    extern "system" {
        fn SetWindowLongPtrW(hwnd: isize, index: i32, new: isize) -> isize;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
    }
    unsafe {
        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        TRAY_TASKBAR_CREATED_MSG.store(taskbar_created, Ordering::SeqCst);
        const GWLP_WNDPROC: i32 = -4;
        let orig = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, tray_wndproc as *const () as isize);
        if orig != 0 {
            TRAY_ORIG_WNDPROC.store(orig, Ordering::SeqCst);
            log_line("tray window-procedure subclass installed");
        } else {
            log_line("tray subclass failed: SetWindowLongPtrW returned 0");
        }
    }
}

#[cfg(windows)]
extern "system" fn tray_wndproc(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize {
    use std::sync::atomic::Ordering;
    if msg == TRAY_CALLBACK_MSG {
        match win_integration::decode_tray_message(lparam) {
            Some(win_integration::TrayAction::Show)
            | Some(win_integration::TrayAction::MiddleClick) => tray_show_window(hwnd),
            Some(win_integration::TrayAction::ContextMenu) => tray_show_menu(hwnd),
            None => {}
        }
        return 0;
    }
    let taskbar_created = TRAY_TASKBAR_CREATED_MSG.load(Ordering::SeqCst);
    if taskbar_created != 0 && msg == taskbar_created {
        TRAY_READD.store(true, Ordering::SeqCst);
        return 0;
    }
    #[link(name = "user32")]
    extern "system" {
        fn CallWindowProcW(
            prev: isize,
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
    }
    let orig = TRAY_ORIG_WNDPROC.load(Ordering::SeqCst);
    unsafe {
        if orig != 0 {
            CallWindowProcW(orig, hwnd, msg, wparam, lparam)
        } else {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

#[cfg(windows)]
fn tray_show_window(hwnd: isize) {
    #[link(name = "user32")]
    extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
        // Same signature as hide_console's declaration.
        fn ShowWindow(hwnd: *mut std::ffi::c_void, cmd: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    unsafe {
        const SW_SHOW: i32 = 5;
        const SW_RESTORE: i32 = 9;
        let cmd = if IsIconic(hwnd) != 0 {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        ShowWindow(hwnd as *mut std::ffi::c_void, cmd);
        SetForegroundWindow(hwnd);
    }
}

#[cfg(windows)]
fn tray_show_menu(hwnd: isize) {
    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(menu: isize, flags: u32, id: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: isize,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: isize,
            rect: *const std::ffi::c_void,
        ) -> i32;
        fn DestroyMenu(menu: isize) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    const ID_SHOW: usize = 1;
    const ID_QUIT: usize = 2;
    let lang = settings::Settings::load().language;
    unsafe {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        AppendMenuW(
            menu,
            0,
            ID_SHOW,
            wide(i18n::tr(&lang, "Show Origin")).as_ptr(),
        );
        AppendMenuW(menu, 0, ID_QUIT, wide(i18n::tr(&lang, "Quit")).as_ptr());
        let mut point = Point { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // Foreground dance so the menu dismisses on outside click.
        SetForegroundWindow(hwnd);
        const TPM_RETURNCMD: u32 = 0x0100;
        const TPM_RIGHTBUTTON: u32 = 0x0002;
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        const WM_NULL: u32 = 0x0000;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match chosen as usize {
            ID_SHOW => tray_show_window(hwnd),
            ID_QUIT => {
                const WM_CLOSE: u32 = 0x0010;
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            _ => {}
        }
    }
}

impl ApplicationHandler for Runner {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gl.is_none() {
            self.init_gl(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.report_frame_times();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                log_line(&format!("resized {}x{}", size.width, size.height));
                if let Some(gl) = &self.gl {
                    if size.width > 0 && size.height > 0 {
                        gl.surface.resize(
                            &gl.context,
                            NonZeroU32::new(size.width).unwrap(),
                            NonZeroU32::new(size.height).unwrap(),
                        );
                    }
                }
            }
            WindowEvent::ScaleFactorChanged {
                scale_factor,
                mut inner_size_writer,
            } => {
                // Dragged to a monitor with different DPI (or the DPI
                // setting changed): keep the same logical size by
                // requesting the scaled physical size, then let the
                // normal Resized + per-frame surface-resize path
                // re-present at the new size. Layout is a letterboxed
                // 1920x1080 space, so nothing else needs rescaling;
                // renderer targets resize from the viewport each frame.
                let old = self.scale_factor;
                log_line(&format!(
                    "scale factor changed {old} -> {scale_factor} monitor={}",
                    self.gl
                        .as_ref()
                        .map(|gl| monitor_label(&gl.window))
                        .unwrap_or_default()
                ));
                self.scale_factor = scale_factor;
                if self.args.screenshot.is_none() && !self.fullscreen && old > 0.0 {
                    if let Some(gl) = &self.gl {
                        let inner = gl.window.inner_size();
                        let logical_w = inner.width as f64 / old;
                        let logical_h = inner.height as f64 / old;
                        let want = PhysicalSize::new(
                            (logical_w * scale_factor).round().max(800.0) as u32,
                            (logical_h * scale_factor).round().max(450.0) as u32,
                        );
                        if let Err(e) = inner_size_writer.request_inner_size(want) {
                            log_line(&format!("scale resize request failed: {e}"));
                        }
                    }
                }
                if let Some(gl) = &self.gl {
                    let size = gl.window.inner_size();
                    if size.width > 0 && size.height > 0 {
                        gl.surface.resize(
                            &gl.context,
                            NonZeroU32::new(size.width).unwrap(),
                            NonZeroU32::new(size.height).unwrap(),
                        );
                    }
                    gl.window.request_redraw();
                }
            }
            WindowEvent::Moved(position) => {
                // Monitor move without a DPI change still re-presents
                // (per-frame surface resize + redraw); log only when
                // the monitor identity actually changes.
                if let Some(gl) = &self.gl {
                    let label = monitor_label(&gl.window);
                    if label != self.monitor_label {
                        log_line(&format!(
                            "moved to {label} at {},{} scale={}",
                            position.x,
                            position.y,
                            gl.window.scale_factor()
                        ));
                        self.monitor_label = label;
                        self.scale_factor = gl.window.scale_factor();
                    }
                    gl.window.request_redraw();
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse_px = (position.x, position.y);
                let (x, y) = self.to_layout(position.x, position.y);
                if let Some(app) = &mut self.app {
                    app.on_mouse_move(x, y);
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let (x, y) = self.to_layout(self.mouse_px.0, self.mouse_px.1);
                if let Some(app) = &mut self.app {
                    app.on_click(x, y);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 40.0) as f32,
                };
                if let Some(app) = &mut self.app {
                    app.on_wheel(dy);
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        ..
                    },
                ..
            } => match &logical_key {
                WinitKey::Named(NamedKey::F11) => {
                    self.fullscreen = !self.fullscreen;
                    if let Some(gl) = &self.gl {
                        gl.window.set_fullscreen(if self.fullscreen {
                            Some(Fullscreen::Borderless(None))
                        } else {
                            None
                        });
                    }
                }
                WinitKey::Named(NamedKey::Escape) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::Escape);
                    }
                }
                WinitKey::Named(NamedKey::Backspace) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::Backspace);
                    }
                }
                WinitKey::Named(NamedKey::Tab) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::Tab);
                    }
                }
                WinitKey::Named(NamedKey::Delete) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::Delete);
                    }
                }
                WinitKey::Named(NamedKey::Home) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::Home);
                    }
                }
                WinitKey::Named(NamedKey::End) => {
                    if let Some(app) = &mut self.app {
                        app.on_key(Key::End);
                    }
                }
                _ => {
                    let key = match &logical_key {
                        WinitKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
                        WinitKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
                        WinitKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
                        WinitKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
                        WinitKey::Named(NamedKey::Enter) => Some(Key::Enter),
                        WinitKey::Named(NamedKey::Space) => Some(Key::Space),
                        WinitKey::Character(s)
                            if self.modifiers.control_key()
                                && (s.as_str() == "v" || s.as_str() == "V") =>
                        {
                            // Ctrl+V paste (clipboard read; failure
                            // simply leaves the field unchanged)
                            clipboard::read_text().map(Key::Paste)
                        }
                        WinitKey::Character(_)
                            if self.modifiers.control_key()
                                || self.modifiers.alt_key()
                                || self.modifiers.super_key() =>
                        {
                            None
                        }
                        WinitKey::Character(s) if s.as_str() == " " => {
                            // space types in a text field, pauses in player
                            match self.app.as_ref().map(|a| a.text_input_active()) {
                                Some(true) => Some(Key::Char(' ')),
                                _ => Some(Key::Space),
                            }
                        }
                        WinitKey::Character(s) => s.chars().next().map(Key::Char),
                        _ => None,
                    };
                    if let (Some(key), Some(app)) = (key, &mut self.app) {
                        app.on_key(key);
                    }
                }
            },
            WindowEvent::RedrawRequested => {
                if let Some(gl) = &self.gl {
                    if self.frames_drawn == 0 {
                        log_line(&format!("context is_current={}", gl.context.is_current()));
                    }
                    let _ = gl.context.make_current(&gl.surface);
                }
                // Diagnostic: ORIGIN_CLEAR_TEST=1 presents a solid
                // magenta frame, isolating presentation from drawing.
                if std::env::var_os("ORIGIN_CLEAR_TEST").is_some() {
                    if let (Some(gl), Some(r)) = (&self.gl, &self.renderer) {
                        unsafe {
                            use glow::HasContext;
                            let ws = gl.window.inner_size();
                            r.gl().bind_framebuffer(glow::FRAMEBUFFER, None);
                            r.gl().viewport(0, 0, ws.width as i32, ws.height as i32);
                            r.gl().clear_color(1.0, 0.0, 1.0, 1.0);
                            r.gl().clear(glow::COLOR_BUFFER_BIT);
                            r.gl().finish();
                        }
                        let _ = gl.surface.swap_buffers(&gl.context);
                        gl.window.request_redraw();
                    }
                    return;
                }
                let now = Instant::now();
                let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
                self.frame_times_ms
                    .push(now.duration_since(self.last_frame).as_secs_f64() * 1000.0);
                self.last_frame = now;

                let events: Vec<net::NetEvent> = match &self.net_rx {
                    Some(rx) => rx.try_iter().collect(),
                    None => Vec::new(),
                };
                let viewport = self.viewport();
                if let (Some(app), Some(renderer)) = (&mut self.app, &mut self.renderer) {
                    if let Some(gl) = &self.gl {
                        let ws = gl.window.inner_size();
                        renderer.window_size = (ws.width as i32, ws.height as i32);
                    }
                    for ev in events {
                        app.on_net_event(ev, renderer);
                    }
                    app.viewport = viewport;
                    let draw_start = Instant::now();
                    let step = if self.args.screenshot.is_some() && app.screen != Screen::Player {
                        1.0 / 60.0
                    } else {
                        dt
                    };
                    app.draw(renderer, step);
                    self.draw_times_ms
                        .push(draw_start.elapsed().as_secs_f64() * 1000.0);
                }

                if let Some(secs) = self.args.bench_secs {
                    let ready = self
                        .app
                        .as_ref()
                        .map(|a| a.catalogs_loaded() && a.images_ready >= 6)
                        .unwrap_or(false);
                    if ready {
                        match self.bench_start {
                            None => {
                                self.bench_start = Some(Instant::now());
                                self.frame_times_ms.clear();
                                self.draw_times_ms.clear();
                            }
                            Some(t) => {
                                self.bench_frames += 1;
                                if t.elapsed() >= Duration::from_secs(secs) {
                                    eprintln!(
                                        "[origin-rust] bench {secs}s: {} frames, {:.1} fps",
                                        self.bench_frames,
                                        self.bench_frames as f64 / secs as f64
                                    );
                                    self.report_frame_times();
                                    event_loop.exit();
                                    return;
                                }
                            }
                        }
                    }
                }
                if self.args.screenshot.is_some() && self.screenshot_ready() {
                    let path = self.args.screenshot.clone().unwrap();
                    self.capture(&path);
                    self.report_frame_times();
                    event_loop.exit();
                    return;
                }

                // Diagnostic: ORIGIN_CAPTURE_AFTER=N saves the back
                // buffer at frame N (proves draw vs presentation).
                if let Ok(n) = std::env::var("ORIGIN_CAPTURE_AFTER") {
                    if n.parse::<u64>().ok() == Some(self.frames_drawn + 1) {
                        if let Ok(exe) = std::env::current_exe() {
                            let path = exe.with_file_name("origin-capture.png");
                            self.capture(&path.to_string_lossy());
                            log_line(&format!("captured back buffer to {path:?}"));
                        }
                    }
                }
                self.frames_drawn += 1;
                if let Some(gl) = &self.gl {
                    // Keep the GL surface exactly the window's client
                    // size (DPI/resize races left it stale on Windows).
                    let ws = gl.window.inner_size();
                    if ws.width > 0 && ws.height > 0 {
                        gl.surface.resize(
                            &gl.context,
                            NonZeroU32::new(ws.width).unwrap(),
                            NonZeroU32::new(ws.height).unwrap(),
                        );
                    }
                    #[cfg(windows)]
                    let swap = {
                        match self.present {
                            PresentMode::Angle | PresentMode::Swap => {
                                let r = gl.surface.swap_buffers(&gl.context);
                                if self.args.screenshot.is_none() {
                                    let spent = now.elapsed();
                                    if spent < Duration::from_micros(16_600) {
                                        std::thread::sleep(Duration::from_micros(16_600) - spent);
                                    }
                                }
                                r
                            }
                            PresentMode::Pbo => {
                                if let Some(r) = &self.renderer {
                                    let buf = &mut self.present_buf;
                                    let scratch = &mut self.present_scratch;
                                    self.pbo.present(&gl.window, r, buf, scratch);
                                }
                                if self.args.screenshot.is_none() {
                                    let spent = now.elapsed();
                                    if spent < Duration::from_micros(16_600) {
                                        std::thread::sleep(Duration::from_micros(16_600) - spent);
                                    }
                                }
                                Ok(())
                            }
                            PresentMode::Gdi => {
                                if let Some(r) = &self.renderer {
                                    unsafe {
                                        use glow::HasContext;
                                        r.gl().finish();
                                    }
                                    let buf = &mut self.present_buf;
                                    let scratch = &mut self.present_scratch;
                                    gdi_present(&gl.window, r, buf, scratch);
                                }
                                if self.args.screenshot.is_none() {
                                    let spent = now.elapsed();
                                    if spent < Duration::from_micros(16_600) {
                                        std::thread::sleep(Duration::from_micros(16_600) - spent);
                                    }
                                }
                                Ok(())
                            }
                        }
                    };
                    #[cfg(not(windows))]
                    let swap = gl.surface.swap_buffers(&gl.context);
                    if matches!(self.frames_drawn, 1 | 2 | 5 | 60 | 240) {
                        let gl_err = self
                            .renderer
                            .as_ref()
                            .map(|r| unsafe {
                                use glow::HasContext;
                                r.gl().get_error()
                            })
                            .unwrap_or(0);
                        log_line(&format!(
                            "frame {} viewport={:?} swap_ok={} gl_error=0x{:04x}",
                            self.frames_drawn,
                            self.viewport(),
                            swap.is_ok(),
                            gl_err
                        ));
                        if let Err(e) = &swap {
                            log_line(&format!("swap_buffers error: {e}"));
                        }
                    }
                    gl.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        // Phase 4: gamepad polling (20 Hz) -> same Key events.
        if self.gamepad_clock.elapsed() >= Duration::from_millis(50) {
            self.gamepad_clock = Instant::now();
            let actions = self.gamepad.poll();
            if let Some(app) = &mut self.app {
                app.set_gamepad_status(self.gamepad.status());
                for action in actions {
                    match action {
                        gamepad::PadAction::Key(key) => app.on_key(key),
                        gamepad::PadAction::TabPrev => app.cycle_tab(-1),
                        gamepad::PadAction::TabNext => app.cycle_tab(1),
                        gamepad::PadAction::Account => app.open_account(),
                    }
                }
            }
        }
        // Phase 4: PiP — same window, always-on-top + small, restore
        // returns to maximized. Applied on state change only.
        let pip_wanted = self.app.as_ref().map(|a| a.pip_on).unwrap_or(false);
        #[cfg(windows)]
        self.sync_tray();
        if pip_wanted != self.pip_applied {
            self.pip_applied = pip_wanted;
            if let Some(gl) = &self.gl {
                gl.window.set_window_level(if pip_wanted {
                    WindowLevel::AlwaysOnTop
                } else {
                    WindowLevel::Normal
                });
                if pip_wanted {
                    gl.window.set_maximized(false);
                    let _ = gl
                        .window
                        .request_inner_size(PhysicalSize::new(640u32, 360u32));
                } else {
                    gl.window.set_maximized(true);
                }
                log_line(&format!("pip={pip_wanted}"));
            }
        }
        if let Some(gl) = &self.gl {
            gl.window.request_redraw();
        }
    }
}

/// Headless torrent verification: resolve a magnet, stream the first
/// MiB over the local HTTP range server, report timings/peers/speed,
/// exercise pause/resume. Exit 0 only if bytes actually flowed.
fn selftest_torrent(magnet: &str, seconds: u64) -> i32 {
    use std::io::{Read, Write};
    let started = Instant::now();
    let req = match torrent::TorrentRequest::from_magnet(magnet) {
        Ok(r) => r,
        Err(e) => {
            println!("SELFTEST FAIL magnet: {e}");
            return 2;
        }
    };
    println!(
        "SELFTEST magnet hash={} trackers={}",
        req.info_hash,
        req.trackers.len()
    );
    let engine = match torrent::TorrentEngine::new() {
        Ok(e) => e,
        Err(e) => {
            println!("SELFTEST FAIL engine: {e}");
            return 2;
        }
    };
    let outcome = engine.start(&req, None, false);
    let started_torrent = match outcome {
        Ok(s) => s,
        Err(e) => {
            println!(
                "SELFTEST FAIL start after {:.1}s: {e}",
                started.elapsed().as_secs_f64()
            );
            return 2;
        }
    };
    let meta_secs = started.elapsed().as_secs_f64();
    println!(
        "SELFTEST metadata in {meta_secs:.1}s file={} len={} url={}",
        started_torrent.file_name, started_torrent.file_len, started_torrent.local_url
    );
    // HTTP Range GET of the first MiB (what libmpv does first).
    let url = started_torrent.local_url.clone();
    let (hostport, path) = url
        .strip_prefix("http://")
        .and_then(|r| r.split_once('/'))
        .map(|(h, p)| (h.to_string(), format!("/{p}")))
        .unwrap();
    let range_end = started_torrent.file_len.min(1024 * 1024).saturating_sub(1);
    let http_start = Instant::now();
    let mut first_byte_secs = None;
    let mut body_bytes: u64 = 0;
    let mut header = String::new();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    match std::net::TcpStream::connect(&hostport) {
        Ok(mut sock) => {
            let _ = sock.set_read_timeout(Some(Duration::from_secs(10)));
            let req_http = format!(
                "GET {path} HTTP/1.1\r\nHost: {hostport}\r\nRange: bytes=0-{range_end}\r\nConnection: close\r\n\r\n"
            );
            if sock.write_all(req_http.as_bytes()).is_err() {
                println!("SELFTEST FAIL http write");
                return 2;
            }
            let mut buf = vec![0u8; 64 * 1024];
            let mut in_body = false;
            let mut pending: Vec<u8> = Vec::new();
            loop {
                if Instant::now() > deadline {
                    break;
                }
                match sock.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if first_byte_secs.is_none() {
                            first_byte_secs = Some(http_start.elapsed().as_secs_f64());
                        }
                        if in_body {
                            body_bytes += n as u64;
                        } else {
                            pending.extend_from_slice(&buf[..n]);
                            if let Some(pos) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                                header = String::from_utf8_lossy(&pending[..pos]).into_owned();
                                body_bytes += (pending.len() - pos - 4) as u64;
                                in_body = true;
                            }
                        }
                        if body_bytes > range_end {
                            break;
                        }
                    }
                    Err(e) => {
                        println!("SELFTEST http read ended: {e}");
                        break;
                    }
                }
            }
        }
        Err(e) => {
            println!("SELFTEST FAIL http connect: {e}");
            return 2;
        }
    }
    let stats = engine.stats(
        &started_torrent.handle,
        started_torrent.file_id,
        started_torrent.file_len,
    );
    println!(
        "SELFTEST http header: {}",
        header.lines().next().unwrap_or("")
    );
    println!(
        "SELFTEST first_byte={:.2}s body_bytes={} elapsed={:.1}s peers={} seeders={} down={} progress={}/{}",
        first_byte_secs.unwrap_or(-1.0),
        body_bytes,
        started.elapsed().as_secs_f64(),
        stats.peers_live,
        stats.peers_seeders,
        torrent::format_speed_mib(stats.down_mib),
        stats.file_progress_bytes,
        stats.file_total_bytes
    );
    let pause_ok = engine.pause(&started_torrent.handle).is_ok();
    let resume_ok = engine.resume(&started_torrent.handle).is_ok();
    println!("SELFTEST pause={pause_ok} resume={resume_ok}");
    if body_bytes > 0 && header.contains("206") {
        println!("SELFTEST PASS");
        0
    } else {
        println!("SELFTEST FAIL no bytes flowed");
        2
    }
}

fn selftest_dlna() -> i32 {
    let client = net::client();
    let devices = cast::discover(&client, Duration::from_secs(4));
    println!("SELFTEST DLNA devices={}", devices.len());
    for d in &devices {
        println!("SELFTEST DLNA {} {} {}", d.name, d.ip, d.control_url);
    }
    0
}

/// Live TV verification against a user-supplied public M3U (URL or
/// file): parse channels, fetch its EPG hint, report counts + first
/// channels. Never prints stream URLs (they can carry tokens).
fn selftest_livetv(source: &str) -> i32 {
    let client = net::client();
    let text = if source.starts_with("http://") || source.starts_with("https://") {
        match client
            .get(source)
            .timeout(Duration::from_secs(30))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.text())
        {
            Ok(t) => t,
            Err(e) => {
                println!("SELFTEST LIVETV FAIL fetch: {}", net::friendly_error(&e));
                return 2;
            }
        }
    } else {
        match std::fs::read_to_string(source) {
            Ok(t) => t,
            Err(e) => {
                println!("SELFTEST LIVETV FAIL read: {e}");
                return 2;
            }
        }
    };
    let playlist = livetv::parse_m3u(&text);
    println!(
        "SELFTEST LIVETV channels={} groups={} epg_hint={}",
        playlist.channels.len(),
        livetv::groups(&playlist.channels).len(),
        playlist.epg_url.is_some()
    );
    for ch in playlist.channels.iter().take(5) {
        println!("SELFTEST LIVETV channel {:?} group={:?}", ch.name, ch.group);
    }
    if let Some(epg_url) = &playlist.epg_url {
        match client
            .get(epg_url)
            .timeout(Duration::from_secs(30))
            .send()
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.bytes())
        {
            Ok(bytes) => {
                let plain = livetv::maybe_gunzip(&bytes);
                let epg = livetv::parse_xmltv(&String::from_utf8_lossy(&plain));
                println!("SELFTEST LIVETV epg_programmes={}", epg.programmes.len());
            }
            Err(e) => println!(
                "SELFTEST LIVETV epg fetch failed: {}",
                net::friendly_error(&e)
            ),
        }
    }
    if playlist.channels.is_empty() {
        println!("SELFTEST LIVETV FAIL no channels parsed");
        2
    } else {
        println!("SELFTEST LIVETV PASS");
        0
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        log_line(&format!("PANIC: {info}"));
    }));
    let args = parse_args();
    // Clean `.bak` leftovers from a previous portable auto-update.
    update::cleanup_backups(&update::exe_dir());
    if let Some(magnet) = &args.selftest_torrent {
        if let Some(file) = magnet.strip_prefix("local:") {
            match torrent::selftest_local(std::path::Path::new(file)) {
                Ok(lines) => {
                    for l in lines {
                        println!("{l}");
                    }
                    std::process::exit(0);
                }
                Err(e) => {
                    println!("SELFTEST FAIL local: {e}");
                    std::process::exit(2);
                }
            }
        }
        std::process::exit(selftest_torrent(magnet, args.selftest_seconds));
    }
    if args.selftest_dlna {
        std::process::exit(selftest_dlna());
    }
    if args.selftest_watch {
        match watchtogether::selftest() {
            Ok(report) => {
                println!("SELFTEST WATCH-TOGETHER PASS {report}");
                std::process::exit(0);
            }
            Err(e) => {
                println!("SELFTEST WATCH-TOGETHER FAIL {e}");
                std::process::exit(2);
            }
        }
    }
    if let Some(source) = &args.selftest_livetv {
        std::process::exit(selftest_livetv(source));
    }
    // Never log raw argv: a deep link may carry addon config
    // secrets. Kind only.
    let deeplink_kind = match &args.deeplink {
        Some(Ok(deeplink::DeepLink::Magnet(_))) => "magnet",
        Some(Ok(deeplink::DeepLink::AddonInstall { .. })) => "addon-install",
        Some(Ok(deeplink::DeepLink::Detail { .. })) => "detail",
        Some(Err(_)) => "invalid",
        None => "none",
    };
    log_line(&format!(
        "start version={} present={:?} deeplink={deeplink_kind} screenshot={}",
        env!("CARGO_PKG_VERSION"),
        present_mode(),
        args.screenshot.is_some()
    ));
    if !args.console && args.screenshot.is_none() && args.bench_secs.is_none() {
        hide_console();
    }
    let event_loop = EventLoop::new().expect("event loop");
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut runner = Runner {
        args,
        gl: None,
        renderer: None,
        app: None,
        net_rx: None,
        display: None,
        last_frame: Instant::now(),
        frame_times_ms: Vec::new(),
        draw_times_ms: Vec::new(),
        started: Instant::now(),
        shot_stage: 0,
        bench_start: None,
        bench_frames: 0,
        shot_frames: 0,
        mouse_px: (-1000.0, -1000.0),
        fullscreen: false,
        modifiers: ModifiersState::empty(),
        frames_drawn: 0,
        present_buf: Vec::new(),
        present_scratch: Vec::new(),
        gamepad: gamepad::Gamepad::new(),
        gamepad_clock: Instant::now(),
        pip_applied: false,
        present: present_mode(),
        scale_factor: 1.0,
        monitor_label: String::new(),
        #[cfg(windows)]
        pbo: PboPresenter::default(),
        #[cfg(windows)]
        tray: None,
        #[cfg(windows)]
        tray_applied: false,
    };
    event_loop.run_app(&mut runner).expect("run app");
    #[cfg(windows)]
    drop(runner.tray.take());
    drop(runner.app.take());
    drop(runner.renderer.take());
    drop(runner.gl.take());
    drop(runner.display.take());
}
