//! Origin, reimplemented in Rust — proof build.
//!
//! Unofficial reimplementation inspired by Stremio Origin /
//! betterstremio Origin (GPL-3.0). Not affiliated with Stremio.
//!
//! Usage:
//!   origin-rust                              interactive window
//!   origin-rust --screenshot out.png         render Home, save PNG, exit
//!   origin-rust --screenshot out.png --screen detail|player

mod addon;
mod app;
mod net;
mod player;
mod text;
mod ui;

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
use glutin_winit::DisplayBuilder;
use raw_window_handle::HasWindowHandle;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WinitKey, NamedKey};
use winit::window::{Fullscreen, Window, WindowAttributes, WindowId};

use app::{App, Key, Screen};
use ui::Renderer;

#[derive(Debug, Clone)]
struct Args {
    screenshot: Option<String>,
    bench_secs: Option<u64>,
    screen: Screen,
    width: u32,
    height: u32,
}

fn parse_args() -> Args {
    let mut args = Args {
        screenshot: None,
        bench_secs: None,
        screen: Screen::Home,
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
                Some("detail") => args.screen = Screen::Detail,
                Some("player") => args.screen = Screen::Player,
                _ => args.screen = Screen::Home,
            },
            "--size" => {
                if let Some(v) = it.next() {
                    if let Some((w, h)) = v.split_once('x') {
                        args.width = w.parse().unwrap_or(args.width);
                        args.height = h.parse().unwrap_or(args.height);
                    }
                }
            }
            "--help" | "-h" => {
                println!(
                    "origin-rust [--screenshot <path.png>] [--screen home|detail|player] [--size WxH]"
                );
                std::process::exit(0);
            }
            other => eprintln!("[origin-rust] ignoring unknown argument {other}"),
        }
    }
    args
}

struct GlState {
    window: Window,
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
}

extern "C" fn mpv_get_proc(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    if ctx.is_null() || name.is_null() {
        return std::ptr::null_mut();
    }
    let display = unsafe { &*(ctx as *const glutin::display::Display) };
    let cname = unsafe { CStr::from_ptr(name) };
    display.get_proc_address(cname) as *mut c_void
}

fn letterbox(win_w: u32, win_h: u32) -> (i32, i32, i32, i32) {
    let target = 16.0 / 9.0;
    let aspect = win_w as f32 / win_h.max(1) as f32;
    if aspect > target {
        let w = (win_h as f32 * target) as i32;
        ((win_w as i32 - w) / 2, 0, w, win_h as i32)
    } else {
        let h = (win_w as f32 / target) as i32;
        (0, (win_h as i32 - h) / 2, win_w as i32, h)
    }
}

impl Runner {
    fn viewport(&self) -> (i32, i32, i32, i32) {
        match &self.gl {
            Some(gl) => {
                let size = gl.window.inner_size();
                letterbox(size.width, size.height)
            }
            None => (0, 0, 1920, 1080),
        }
    }

    fn to_layout(&self, px: f64, py: f64) -> (f32, f32) {
        let (vx, vy, vw, vh) = self.viewport();
        (
            (px as f32 - vx as f32) / vw as f32 * ui::LAYOUT_W,
            (py as f32 - vy as f32) / vh as f32 * ui::LAYOUT_H,
        )
    }

    fn init_gl(&mut self, event_loop: &ActiveEventLoop) {
        let attrs = WindowAttributes::default()
            .with_title("Origin")
            .with_inner_size(PhysicalSize::new(self.args.width, self.args.height))
            .with_decorations(self.args.screenshot.is_none());
        // Prefer 4x MSAA; fall back to a plain config (e.g. Xvfb/llvmpipe
        // or older drivers that expose no multisample configs).
        let mut built = None;
        for samples in [4u8, 0] {
            let mut template = ConfigTemplateBuilder::new()
                .with_alpha_size(0)
                .with_depth_size(0)
                .with_stencil_size(0);
            if samples > 0 {
                template = template.with_multisampling(samples);
            }
            let display_builder =
                DisplayBuilder::new().with_window_attributes(Some(attrs.clone()));
            match display_builder.build(event_loop, template, |mut configs| {
                configs.next().expect("no GL config")
            }) {
                Ok(pair) => {
                    built = Some(pair);
                    break;
                }
                Err(e) => eprintln!("[origin-rust] GL config samples={samples} failed: {e}"),
            }
        }
        let (window, config) = built.expect("display builder");
        let window = window.expect("window");
        let display = Box::new(config.display());
        let raw_handle = window.window_handle().expect("window handle").as_raw();

        let context_attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .build(Some(raw_handle));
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
        let context = not_current.make_current(&surface).expect("make current");
        let _ = surface.set_swap_interval(
            &context,
            SwapInterval::Wait(NonZeroU32::new(1).unwrap()),
        );

        let glow_ctx = unsafe {
            glow::Context::from_loader_function(|name| {
                let cname = std::ffi::CString::new(name).unwrap();
                display.get_proc_address(&cname)
            })
        };
        let renderer = Renderer::new(glow_ctx).expect("renderer");

        let (tx, rx) = mpsc::channel::<net::NetEvent>();
        let display_ptr = &*display as *const glutin::display::Display as *mut c_void;
        let app = App::new(tx, mpv_get_proc, display_ptr);

        self.display = Some(display);
        self.renderer = Some(renderer);
        self.app = Some(app);
        self.net_rx = Some(rx);
        self.gl = Some(GlState {
            window,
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
                if !app.catalogs_loaded() {
                    return false;
                }
                match self.args.screen {
                    Screen::Home => self.shot_stage = 2,
                    Screen::Detail => {
                        if let Some(m) = app.billboard.clone() {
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
                let need = match self.args.screen {
                    Screen::Home => 6,
                    Screen::Detail => 3,
                    Screen::Player => 0,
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
                        if app.screen != Screen::Home {
                            app.on_key(Key::Escape);
                        }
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
                        WinitKey::Character(s) if s.as_str() == " " => Some(Key::Space),
                        _ => None,
                    };
                    if let (Some(key), Some(app)) = (key, &mut self.app) {
                        app.on_key(key);
                    }
                }
            },
            WindowEvent::RedrawRequested => {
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
                    for ev in events {
                        app.on_net_event(ev, renderer);
                    }
                    app.viewport = viewport;
                    let draw_start = Instant::now();
                    let step = if self.args.screenshot.is_some()
                        && app.screen != Screen::Player
                    {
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

                if let Some(gl) = &self.gl {
                    let _ = gl.surface.swap_buffers(&gl.context);
                    gl.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(gl) = &self.gl {
            gl.window.request_redraw();
        }
    }
}

fn main() {
    let args = parse_args();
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
    };
    event_loop.run_app(&mut runner).expect("run app");
    drop(runner.app.take());
    drop(runner.renderer.take());
    drop(runner.gl.take());
    drop(runner.display.take());
}
