//! Application state and screens: Home (billboard + rows), Detail, Player.
//!
//! Layout is in 1920x1080 units, matching the reference composition:
//! near-black background, top bar (profile avatar, search, centred tabs
//! with the selected tab in a grey pill), a large rounded billboard inset
//! with logo bottom-left + IMDb/year/runtime + Play / More info pills,
//! then "Continue Watching" and wide rounded cards.

use std::collections::HashSet;
use std::sync::mpsc::Sender;

use crate::addon::Meta;
use crate::net::{self, NetEvent};
use crate::player::Player;
use crate::text::FontWeight;
use crate::ui::{Color, Rect, Renderer, Spring, BG, BLACK, WHITE};

pub const TEST_STREAM: &str = "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8";

const TABS: [&str; 6] = ["Home", "Shows", "Movies", "Anime", "Catalogue", "My List"];
const MARGIN: f32 = 48.0;
const BILLBOARD: Rect = Rect::new(48.0, 112.0, 1824.0, 825.0);
const CARD_W: f32 = 435.0;
const CARD_H: f32 = 245.0;
const CARD_GAP: f32 = 24.0;
const ROW_PITCH: f32 = 402.0;
const ROWS_Y: f32 = 981.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    Home,
    Detail,
    Player,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Focus {
    BillboardPlay,
    BillboardMore,
    Card(usize, usize),
}

pub struct Row {
    pub title: String,
    pub metas: Vec<Meta>,
    pub loaded: bool,
    pub error: Option<String>,
    scroll_x: Spring,
    scroll_x_target: f32,
}

pub struct App {
    pub screen: Screen,
    pub rows: Vec<Row>,
    pub billboard: Option<Meta>,
    pub detail: Option<Meta>,
    detail_return: Screen,
    selected_tab: usize,
    focus: Focus,
    focus_visible: bool,
    hover_card: Option<(usize, usize)>,
    hover_pill: Option<Focus>,
    mouse: (f32, f32),
    scroll_y: Spring,
    scroll_y_target: f32,
    card_scales: Vec<Vec<Spring>>,
    // liquid-glass motion state
    tab_pill_x: Spring,
    tab_pill_w: Spring,
    tab_pill_init: bool,
    play_scale: Spring,
    more_scale: Spring,
    detail_play_scale: Spring,
    time: f32,
    // networking / images
    client: reqwest::blocking::Client,
    tx: Sender<NetEvent>,
    requested_images: HashSet<String>,
    pub images_ready: usize,
    // player
    pub player: Option<Player>,
    pub player_error: Option<String>,
    player_title: String,
    player_backdrop: Option<String>,
    chrome_idle: f32,
    pub viewport: (i32, i32, i32, i32),
    get_proc: extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char) -> *mut std::ffi::c_void,
    get_proc_ctx: *mut std::ffi::c_void,
    pub status_line: String,
    cached_tab_rects: Vec<Rect>,
}

impl App {
    pub fn new(
        tx: Sender<NetEvent>,
        get_proc: extern "C" fn(
            *mut std::ffi::c_void,
            *const std::ffi::c_char,
        ) -> *mut std::ffi::c_void,
        get_proc_ctx: *mut std::ffi::c_void,
    ) -> Self {
        let client = net::client();
        let rows = vec![
            Row::new("Continue Watching"),
            Row::new("Popular Movies"),
            Row::new("Popular Shows"),
            Row::new("Top Rated Movies"),
        ];
        // Live rows from the public Cinemeta addon.
        net::fetch_catalog(client.clone(), tx.clone(), "continue", net::CINEMETA, "series", "top");
        net::fetch_catalog(client.clone(), tx.clone(), "movies", net::CINEMETA, "movie", "top");
        net::fetch_catalog(client.clone(), tx.clone(), "shows", net::CINEMETA, "series", "top");
        net::fetch_catalog(
            client.clone(),
            tx.clone(),
            "rated",
            net::CINEMETA,
            "movie",
            "imdbRating",
        );
        App {
            screen: Screen::Home,
            rows,
            billboard: None,
            detail: None,
            detail_return: Screen::Home,
            selected_tab: 0,
            focus: Focus::BillboardPlay,
            focus_visible: false,
            hover_card: None,
            hover_pill: None,
            mouse: (-100.0, -100.0),
            scroll_y: Spring::new(0.0),
            scroll_y_target: 0.0,
            tab_pill_x: Spring::new(0.0),
            tab_pill_w: Spring::new(120.0),
            tab_pill_init: false,
            play_scale: Spring::new(1.0),
            more_scale: Spring::new(1.0),
            detail_play_scale: Spring::new(1.0),
            card_scales: vec![Vec::new(); 4],
            time: 0.0,
            client,
            tx,
            requested_images: HashSet::new(),
            images_ready: 0,
            player: None,
            player_error: None,
            player_title: String::new(),
            player_backdrop: None,
            chrome_idle: 0.0,
            viewport: (0, 0, 1920, 1080),
            get_proc,
            get_proc_ctx,
            status_line: String::new(),
            cached_tab_rects: Vec::new(),
        }
    }

    pub fn on_net_event(&mut self, ev: NetEvent, renderer: &mut Renderer) {
        match ev {
            NetEvent::Catalog { key, result } => {
                let idx = match key.as_str() {
                    "continue" => 0,
                    "movies" => 1,
                    "shows" => 2,
                    "rated" => 3,
                    _ => return,
                };
                match result {
                    Ok(metas) => {
                        if key == "movies" && self.billboard.is_none() {
                            // Billboard = first popular movie with artwork.
                            self.billboard = metas
                                .iter()
                                .find(|m| m.background.is_some() && m.logo.is_some())
                                .cloned()
                                .or_else(|| metas.first().cloned());
                        }
                        self.rows[idx].metas = metas;
                        self.rows[idx].loaded = true;
                        self.card_scales[idx] = vec![Spring::new(1.0); self.rows[idx].metas.len()];
                    }
                    Err(e) => {
                        self.rows[idx].loaded = true;
                        self.rows[idx].error = Some(e);
                    }
                }
            }
            NetEvent::Image { url, result } => match result {
                Ok(img) => {
                    renderer.upload_image(&url, img.width, img.height, &img.rgba);
                    self.images_ready += 1;
                }
                Err(e) => {
                    eprintln!("[origin-rust] image failed {url}: {e}");
                }
            },
        }
    }

    pub fn catalogs_loaded(&self) -> bool {
        self.rows.iter().all(|r| r.loaded)
    }

    fn ensure_image(&mut self, renderer: &Renderer, url: &Option<String>, max_dim: u32) {
        if let Some(url) = url {
            if !renderer.has_image(url) && self.requested_images.insert(url.clone()) {
                net::fetch_image(self.client.clone(), self.tx.clone(), url, max_dim);
            }
        }
    }

    // ---- navigation ---------------------------------------------------

    pub fn open_detail(&mut self, meta: Meta) {
        self.detail_return = self.screen;
        self.detail = Some(meta);
        self.screen = Screen::Detail;
    }

    pub fn start_player(&mut self, meta: &Meta) {
        self.player_title = meta.name.clone();
        self.player_backdrop = meta.background.clone();
        self.screen = Screen::Player;
        self.chrome_idle = 0.0;
        if self.player.is_none() && self.player_error.is_none() {
            match Player::new(self.get_proc, self.get_proc_ctx) {
                Ok(p) => {
                    eprintln!("[origin-rust] libmpv loaded from {}", p.library_path);
                    self.player = Some(p);
                }
                Err(e) => {
                    eprintln!("[origin-rust] libmpv unavailable: {e}");
                    self.player_error = Some(e);
                }
            }
        }
        if let Some(p) = &self.player {
            // Proof stream: a public test file. Real stream selection from
            // addons is the next phase (see README roadmap).
            if let Err(e) = p.load(TEST_STREAM) {
                self.player_error = Some(format!("loadfile: {e}"));
            }
            p.set_paused(false);
        }
    }

    pub fn back(&mut self) {
        match self.screen {
            Screen::Player => {
                if let Some(p) = &self.player {
                    p.stop();
                }
                self.screen = if self.detail.is_some() {
                    Screen::Detail
                } else {
                    Screen::Home
                };
            }
            Screen::Detail => {
                self.screen = self.detail_return;
                if self.screen == Screen::Player {
                    self.screen = Screen::Home;
                }
            }
            Screen::Home => {}
        }
    }

    pub fn on_key(&mut self, key: Key) {
        self.chrome_idle = 0.0;
        match self.screen {
            Screen::Home => self.home_key(key),
            Screen::Detail => match key {
                Key::Escape => self.back(),
                Key::Enter | Key::Space => {
                    if let Some(m) = self.detail.clone() {
                        self.start_player(&m);
                    }
                }
                _ => {}
            },
            Screen::Player => match key {
                Key::Escape => self.back(),
                Key::Space | Key::Enter => {
                    if let Some(p) = &self.player {
                        let paused = p.paused();
                        p.set_paused(!paused);
                    }
                }
                Key::Left => {
                    if let Some(p) = &self.player {
                        p.seek_relative(-10.0);
                    }
                }
                Key::Right => {
                    if let Some(p) = &self.player {
                        p.seek_relative(10.0);
                    }
                }
                _ => {}
            },
        }
    }

    fn home_key(&mut self, key: Key) {
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down => {
                self.focus_visible = true;
            }
            _ => {}
        }
        match (self.focus, key) {
            (Focus::BillboardPlay, Key::Right) => self.focus = Focus::BillboardMore,
            (Focus::BillboardMore, Key::Left) => self.focus = Focus::BillboardPlay,
            (Focus::BillboardPlay | Focus::BillboardMore, Key::Down) => {
                self.focus = Focus::Card(0, 0);
            }
            (Focus::Card(row, col), Key::Left) => {
                self.focus = Focus::Card(row, col.saturating_sub(1));
            }
            (Focus::Card(row, col), Key::Right) => {
                let max = self.rows[row].metas.len().saturating_sub(1);
                self.focus = Focus::Card(row, (col + 1).min(max));
            }
            (Focus::Card(0, _), Key::Up) => self.focus = Focus::BillboardPlay,
            (Focus::Card(row, col), Key::Up) => {
                self.focus = Focus::Card(row - 1, col.min(self.rows[row - 1].metas.len().saturating_sub(1)));
            }
            (Focus::Card(row, col), Key::Down) => {
                if row + 1 < self.rows.len() {
                    self.focus = Focus::Card(
                        row + 1,
                        col.min(self.rows[row + 1].metas.len().saturating_sub(1)),
                    );
                }
            }
            (Focus::BillboardPlay, Key::Enter) => {
                if let Some(m) = self.billboard.clone() {
                    self.start_player(&m);
                }
            }
            (Focus::BillboardMore, Key::Enter) => {
                if let Some(m) = self.billboard.clone() {
                    self.open_detail(m);
                }
            }
            (Focus::Card(row, col), Key::Enter) => {
                if let Some(m) = self.rows[row].metas.get(col).cloned() {
                    self.open_detail(m);
                }
            }
            _ => {}
        }
        self.update_scroll_targets();
    }

    fn max_scroll(&self) -> f32 {
        (ROWS_Y + self.rows.len() as f32 * ROW_PITCH - 1080.0 + 80.0).max(0.0)
    }

    fn update_scroll_targets(&mut self) {
        if let Focus::Card(row, col) = self.focus {
            let row_y = ROWS_Y + row as f32 * ROW_PITCH;
            self.scroll_y_target = (row_y - 170.0).clamp(0.0, self.max_scroll());
            // Keep the focused card inside the visible strip.
            let card_x = MARGIN + col as f32 * (CARD_W + CARD_GAP);
            let view_w = 1920.0 - MARGIN;
            let cur = self.rows[row].scroll_x_target;
            let mut target = cur;
            if card_x - cur < MARGIN {
                target = card_x - MARGIN;
            } else if card_x + CARD_W - cur > view_w {
                target = card_x + CARD_W - view_w;
            }
            let max_x = (MARGIN
                + self.rows[row].metas.len() as f32 * (CARD_W + CARD_GAP)
                - 1920.0
                + MARGIN)
                .max(0.0);
            self.rows[row].scroll_x_target = target.clamp(0.0, max_x);
        } else {
            self.scroll_y_target = 0.0;
        }
    }

    pub fn on_wheel(&mut self, delta_y: f32) {
        if self.screen == Screen::Home {
            self.scroll_y_target =
                (self.scroll_y_target - delta_y * 90.0).clamp(0.0, self.max_scroll());
        }
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        self.mouse = (x, y);
        self.chrome_idle = 0.0;
    }

    pub fn on_click(&mut self, x: f32, y: f32) {
        self.chrome_idle = 0.0;
        match self.screen {
            Screen::Home => {
                if let Some(pill) = self.pill_at(x, y) {
                    match pill {
                        Focus::BillboardPlay => {
                            if let Some(m) = self.billboard.clone() {
                                self.start_player(&m);
                            }
                        }
                        Focus::BillboardMore => {
                            if let Some(m) = self.billboard.clone() {
                                self.open_detail(m);
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                if let Some((row, col)) = self.card_at(x, y) {
                    if let Some(m) = self.rows[row].metas.get(col).cloned() {
                        self.focus = Focus::Card(row, col);
                        self.open_detail(m);
                    }
                    return;
                }
                if let Some(tab) = self.tab_at(x, y) {
                    self.selected_tab = tab;
                    match tab {
                        0 => self.scroll_y_target = 0.0,
                        1 => {
                            self.scroll_y_target =
                                (ROWS_Y + 2.0 * ROW_PITCH - 170.0).clamp(0.0, self.max_scroll())
                        }
                        2 => {
                            self.scroll_y_target =
                                (ROWS_Y + ROW_PITCH - 170.0).clamp(0.0, self.max_scroll())
                        }
                        _ => {}
                    }
                }
            }
            Screen::Detail => {
                if self.detail_play_rect().contains(x, y) {
                    if let Some(m) = self.detail.clone() {
                        self.start_player(&m);
                    }
                }
            }
            Screen::Player => {
                let bar = self.progress_rect();
                if bar.inset(-14.0).contains(x, y) {
                    if let Some(p) = &self.player {
                        if let Some(dur) = p.duration() {
                            let frac = ((x - bar.x) / bar.w).clamp(0.0, 1.0);
                            p.seek_absolute(frac as f64 * dur);
                        }
                    }
                } else if let Some(p) = &self.player {
                    let paused = p.paused();
                    p.set_paused(!paused);
                }
            }
        }
    }

    fn card_rect(&self, row: usize, col: usize) -> Rect {
        let x = MARGIN + col as f32 * (CARD_W + CARD_GAP) - self.rows[row].scroll_x.value;
        let y = ROWS_Y + row as f32 * ROW_PITCH + 54.0 - self.scroll_y.value;
        Rect::new(x, y, CARD_W, CARD_H)
    }

    fn card_at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        for row in 0..self.rows.len() {
            for col in 0..self.rows[row].metas.len() {
                if self.card_rect(row, col).contains(x, y) {
                    return Some((row, col));
                }
            }
        }
        None
    }

    fn pill_rects(&self) -> (Rect, Rect) {
        let y = BILLBOARD.y + BILLBOARD.h - 92.0 - self.scroll_y.value;
        (
            Rect::new(BILLBOARD.x + 48.0, y, 178.0, 64.0),
            Rect::new(BILLBOARD.x + 48.0 + 194.0, y, 272.0, 64.0),
        )
    }

    fn pill_at(&self, x: f32, y: f32) -> Option<Focus> {
        let (play, more) = self.pill_rects();
        if play.contains(x, y) {
            Some(Focus::BillboardPlay)
        } else if more.contains(x, y) {
            Some(Focus::BillboardMore)
        } else {
            None
        }
    }

    fn tab_rects(&self, renderer: &mut Renderer) -> Vec<Rect> {
        let mut widths = Vec::new();
        let mut total = 64.0; // search icon slot
        for tab in TABS {
            let w = renderer.text_width(tab, 31.0, FontWeight::Medium) + 68.0;
            widths.push(w);
            total += w + 14.0;
        }
        let mut x = (1920.0 - total) / 2.0 + 64.0;
        let mut rects = Vec::new();
        for w in widths {
            rects.push(Rect::new(x, 26.0, w, 60.0));
            x += w + 14.0;
        }
        rects
    }

    fn tab_at(&self, _x: f32, _y: f32) -> Option<usize> {
        // Resolved in draw (needs text measurement); click handling for
        // tabs uses the rects cached from the last frame.
        self.cached_tab_rects
            .iter()
            .position(|r| r.contains(_x, _y))
    }

    fn detail_play_rect(&self) -> Rect {
        Rect::new(72.0, 884.0, 196.0, 68.0)
    }

    fn progress_rect(&self) -> Rect {
        Rect::new(72.0, 964.0, 1776.0, 6.0)
    }

    // ---- drawing ------------------------------------------------------

    pub fn draw(&mut self, renderer: &mut Renderer, dt: f32) {
        self.time += dt;
        self.chrome_idle += dt;
        // springy scroll (critically damped: smooth, no overshoot past rows)
        self.scroll_y.update(self.scroll_y_target, dt, 110.0, 21.0);
        for row in &mut self.rows {
            let target = row.scroll_x_target;
            row.scroll_x.update(target, dt, 110.0, 21.0);
        }
        self.hover_card = if self.screen == Screen::Home {
            self.card_at(self.mouse.0, self.mouse.1)
        } else {
            None
        };
        self.hover_pill = if self.screen == Screen::Home {
            self.pill_at(self.mouse.0, self.mouse.1)
        } else {
            None
        };
        // button press/hover springs (underdamped = liquid settle)
        let play_target = if self.pill_active(Focus::BillboardPlay) { 1.045 } else { 1.0 };
        let more_target = if self.pill_active(Focus::BillboardMore) { 1.045 } else { 1.0 };
        self.play_scale.update(play_target, dt, 260.0, 19.0);
        self.more_scale.update(more_target, dt, 260.0, 19.0);

        match self.screen {
            Screen::Home => {
                renderer.begin(self.viewport, BG);
                self.draw_home_scene(renderer, dt);
                renderer.composite();
                self.draw_home_glass(renderer, dt);
            }
            Screen::Detail => {
                renderer.begin(self.viewport, BG);
                self.draw_detail_scene(renderer);
                renderer.composite();
                self.draw_detail_glass(renderer, dt);
            }
            Screen::Player => {
                renderer.begin(self.viewport, BLACK);
                if let Some(p) = &self.player {
                    let (fbo, tex) =
                        renderer.ensure_video_target(self.viewport.2, self.viewport.3);
                    renderer.flush();
                    p.render(self.viewport.2, self.viewport.3, fbo);
                    renderer.draw_video(tex);
                }
                self.draw_player_scene(renderer);
                renderer.composite();
                self.draw_player_glass(renderer);
            }
        }
        renderer.flush();
    }

    /// Scene pass: avatar only (tabs/search are glass, drawn later).
    fn draw_top_bar_scene(&mut self, r: &mut Renderer, over_image: bool) {
        if over_image {
            r.gradient_v(
                Rect::new(0.0, 0.0, 1920.0, 170.0),
                0.0,
                BLACK.alpha(0.55),
                BLACK.alpha(0.0),
            );
        }
        let av = Rect::new(64.0, 28.0, 56.0, 56.0);
        r.gradient_v(av, 15.0, Color::rgb(245, 158, 11), Color::rgb(234, 88, 12));
        r.circle(92.0, 58.0, 16.0, WHITE);
        r.circle(79.0, 44.0, 7.0, Color::rgb(30, 27, 24));
        r.circle(105.0, 44.0, 7.0, Color::rgb(30, 27, 24));
        r.circle(86.0, 56.0, 2.6, Color::rgb(30, 27, 24));
        r.circle(98.0, 56.0, 2.6, Color::rgb(30, 27, 24));
        r.line(86.0, 65.0, 98.0, 65.0, 2.4, Color::rgb(30, 27, 24));
        r.line(134.0, 50.0, 142.0, 58.0, 3.0, WHITE.alpha(0.85));
        r.line(142.0, 58.0, 150.0, 50.0, 3.0, WHITE.alpha(0.85));
    }

    /// Glass pass: search button + sliding liquid-glass tab pill + labels.
    fn draw_top_bar_glass(&mut self, r: &mut Renderer, dt: f32) {
        let rects = self.tab_rects(r);
        self.cached_tab_rects = rects.clone();
        // search: glass circle button
        let sx = rects[0].x - 52.0;
        r.glass(
            Rect::new(sx - 26.0, 28.0, 52.0, 52.0),
            26.0,
            Color::rgba(255, 255, 255, 26),
        );
        r.ring(sx - 2.0, 52.0, 10.0, 3.2, WHITE.alpha(0.95));
        r.line(sx + 6.0, 60.0, sx + 13.0, 67.0, 3.4, WHITE.alpha(0.95));

        // sliding pill springs to the selected tab (liquid morph)
        let target = rects[self.selected_tab];
        if !self.tab_pill_init {
            self.tab_pill_x = Spring::new(target.x);
            self.tab_pill_w = Spring::new(target.w);
            self.tab_pill_init = true;
        }
        self.tab_pill_x.update(target.x, dt, 190.0, 22.0);
        self.tab_pill_w.update(target.w, dt, 190.0, 22.0);
        let pill = Rect::new(self.tab_pill_x.value, target.y, self.tab_pill_w.value, target.h);
        r.glass(pill, 30.0, Color::rgba(255, 255, 255, 44));

        for (i, (tab, rect)) in TABS.iter().zip(rects.iter()).enumerate() {
            if i != self.selected_tab && rect.contains(self.mouse.0, self.mouse.1) {
                r.glass(*rect, 30.0, Color::rgba(255, 255, 255, 20));
            }
            let w = r.text_width(tab, 31.0, FontWeight::Medium);
            r.text(
                tab,
                rect.x + (rect.w - w) / 2.0,
                rect.y + 13.0,
                31.0,
                FontWeight::Medium,
                WHITE.alpha(if i == self.selected_tab { 1.0 } else { 0.94 }),
                None,
            );
        }
    }

    fn draw_home_scene(&mut self, r: &mut Renderer, dt: f32) {
        // subtle ambient gradient so the glass top bar has something to
        // refract even above the billboard
        r.gradient_v(
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            0.0,
            Color::rgb(23, 23, 28),
            Color::rgb(13, 13, 15),
        );
        self.draw_billboard(r);
        self.draw_rows(r, dt);
        self.draw_top_bar_scene(r, false);
    }

    fn draw_home_glass(&mut self, r: &mut Renderer, dt: f32) {
        // billboard pills are glass, floating over the artwork
        if self.billboard.is_some() && self.scroll_y.value < 700.0 {
            let (play, more) = self.pill_rects();
            self.draw_pill(r, play, true, "Play", self.play_scale.value);
            self.draw_pill(r, more, false, "More info", self.more_scale.value);
        }
        // focused/hovered card gets a liquid-glass frame
        let framed = if self.focus_visible {
            match self.focus {
                Focus::Card(row, col) => Some((row, col)),
                _ => self.hover_card,
            }
        } else {
            self.hover_card
        };
        if let Some((row, col)) = framed {
            let rect = self.card_rect(row, col);
            let scale = self.card_scales[row]
                .get(col)
                .map(|s| s.value)
                .unwrap_or(1.0);
            let drawn = rect.scaled(scale);
            r.glass_ring(
                drawn.inset(-2.0),
                20.0,
                5.0,
                Color::rgba(255, 255, 255, 90),
            );
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_billboard(&mut self, r: &mut Renderer) {
        let bb = Rect::new(
            BILLBOARD.x,
            BILLBOARD.y - self.scroll_y.value,
            BILLBOARD.w,
            BILLBOARD.h,
        );
        if bb.y + bb.h < 0.0 {
            return;
        }
        r.shadow(bb.inset(-2.0), 22.0, 42.0, BLACK.alpha(0.55));
        r.rect(bb, 22.0, Color::rgb(28, 28, 32));

        let Some(meta) = self.billboard.clone() else {
            r.text(
                "Loading…",
                bb.x + 48.0,
                bb.y + bb.h - 140.0,
                34.0,
                FontWeight::Medium,
                WHITE.alpha(0.7),
                None,
            );
            return;
        };
        self.ensure_image(r, &meta.background, 1600);
        self.ensure_image(r, &meta.logo, 900);
        if let Some(bg) = &meta.background {
            r.image_cover(bg, bb, 22.0, 1.0);
        }
        // legibility gradients (left + bottom), clipped to the billboard
        r.gradient_h(
            Rect::new(bb.x, bb.y, 1180.0, bb.h),
            22.0,
            BLACK.alpha(0.66),
            BLACK.alpha(0.0),
        );
        r.gradient_v(
            Rect::new(bb.x, bb.y + bb.h - 460.0, bb.w, 460.0),
            22.0,
            BLACK.alpha(0.0),
            BLACK.alpha(0.72),
        );

        let content_x = bb.x + 48.0;
        let pills_y = bb.y + bb.h - 92.0;
        // logo (or title text fallback)
        let logo_rect = Rect::new(content_x, pills_y - 268.0, 620.0, 196.0);
        let logo_drawn = meta
            .logo
            .as_ref()
            .and_then(|url| r.image_contain_bottom_left(url, logo_rect, 1.0));
        if logo_drawn.is_none() {
            r.text_lh(
                &meta.name,
                content_x,
                logo_rect.y + 60.0,
                76.0,
                FontWeight::Bold,
                WHITE,
                Some(680.0),
                1.05,
            );
        }
        // meta line (pills are glass: drawn in the glass pass)
        let meta_y = pills_y - 52.0;
        self.draw_meta_line(r, &meta, content_x, meta_y, 30.0, false);
    }

    fn pill_active(&self, pill: Focus) -> bool {
        self.hover_pill == Some(pill) || (self.focus_visible && self.focus == pill)
    }

    fn draw_pill(&mut self, r: &mut Renderer, rect: Rect, primary: bool, label: &str, scale: f32) {
        let rect = rect.scaled(scale);
        if primary {
            // bright liquid glass: mostly white tint, artwork still
            // refracts through the rim
            r.glass(rect, 32.0, Color::rgba(255, 255, 255, 222));
        } else {
            // clear liquid glass over the artwork
            r.glass(rect, 32.0, Color::rgba(255, 255, 255, 34));
        }
        let fg = if primary { Color::rgb(16, 16, 18) } else { WHITE };
        let cy = rect.y + rect.h / 2.0;
        let text_w = r.text_width(label, 30.0, FontWeight::SemiBold);
        let icon_w = 34.0;
        let start_x = rect.x + (rect.w - icon_w - text_w) / 2.0;
        if primary {
            // play triangle
            r.polygon(
                &[
                    (start_x + 2.0, cy - 11.0),
                    (start_x + 2.0, cy + 11.0),
                    (start_x + 20.0, cy),
                ],
                fg,
            );
        } else {
            r.ring(start_x + 11.0, cy, 11.5, 2.6, fg);
            r.circle(start_x + 11.0, cy - 5.5, 1.9, fg);
            r.line(start_x + 11.0, cy - 1.0, start_x + 11.0, cy + 6.5, 2.8, fg);
        }
        r.text(
            label,
            start_x + icon_w,
            cy - 19.0,
            30.0,
            FontWeight::SemiBold,
            fg,
            None,
        );
    }

    /// "IMDb 7.5 · 2026 · 2h 0min" (+ genres when `with_genres`).
    fn draw_meta_line(
        &mut self,
        r: &mut Renderer,
        meta: &Meta,
        x: f32,
        y: f32,
        size: f32,
        with_genres: bool,
    ) {
        let mut cx = x;
        let grey = WHITE.alpha(0.62);
        if let Some(rating) = &meta.imdb_rating {
            cx += r.text("IMDb", cx, y, size, FontWeight::Medium, grey, None).0 + 12.0;
            cx += r
                .text(rating, cx, y, size, FontWeight::SemiBold, WHITE, None)
                .0;
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(year) = meta.year_label() {
            parts.push(year.to_string());
        }
        if let Some(runtime) = meta.runtime_label() {
            parts.push(runtime);
        }
        if with_genres && !meta.genres().is_empty() {
            parts.push(meta.genres().join(", "));
        }
        for part in parts {
            if cx > x {
                cx += r
                    .text("·", cx + 14.0, y, size, FontWeight::Medium, grey, None)
                    .0
                    + 28.0;
            }
            cx += r
                .text(&part, cx, y, size, FontWeight::SemiBold, WHITE, None)
                .0;
        }
    }

    fn draw_rows(&mut self, r: &mut Renderer, dt: f32) {
        for row_idx in 0..self.rows.len() {
            let heading_y = ROWS_Y + row_idx as f32 * ROW_PITCH - self.scroll_y.value;
            if heading_y > 1120.0 || heading_y + ROW_PITCH < -60.0 {
                continue;
            }
            r.text(
                &self.rows[row_idx].title.clone(),
                MARGIN,
                heading_y,
                34.0,
                FontWeight::SemiBold,
                WHITE.alpha(0.96),
                None,
            );
            if let Some(err) = self.rows[row_idx].error.clone() {
                r.text(
                    &format!("Could not load this row: {err}"),
                    MARGIN,
                    heading_y + 64.0,
                    26.0,
                    FontWeight::Regular,
                    WHITE.alpha(0.55),
                    Some(1600.0),
                );
                continue;
            }
            if !self.rows[row_idx].loaded {
                // skeleton cards
                let pulse = 0.5 + 0.5 * (self.time * 2.2).sin();
                for col in 0..4 {
                    let rect = self.card_rect(row_idx, col);
                    r.rect(
                        rect,
                        18.0,
                        Color::rgb(34, 34, 40).alpha(0.55 + 0.3 * pulse),
                    );
                }
                continue;
            }
            let metas = self.rows[row_idx].metas.clone();
            for (col, meta) in metas.iter().enumerate() {
                let rect = self.card_rect(row_idx, col);
                if rect.x + rect.w < -80.0 || rect.x > 2000.0 {
                    continue;
                }
                self.ensure_image(r, &meta.background, 720);
                let focused = self.focus_visible && self.focus == Focus::Card(row_idx, col);
                let hovered = self.hover_card == Some((row_idx, col));
                let target = if focused || hovered { 1.045 } else { 1.0 };
                if col < self.card_scales[row_idx].len() {
                    self.card_scales[row_idx][col].update(target, dt, 240.0, 20.0);
                }
                let scale = self.card_scales[row_idx]
                    .get(col)
                    .map(|s| s.value)
                    .unwrap_or(1.0);
                let drawn = rect.scaled(scale);
                if scale > 1.005 {
                    r.shadow(drawn, 18.0, 34.0, BLACK.alpha(0.6));
                }
                r.rect(drawn, 18.0, Color::rgb(30, 30, 36));
                let has_img = meta
                    .background
                    .as_ref()
                    .map(|url| r.image_cover(url, drawn, 18.0, 1.0))
                    .unwrap_or(false);
                if !has_img {
                    let title = r.ellipsize(&meta.name, 30.0, FontWeight::SemiBold, drawn.w - 40.0);
                    r.text(
                        &title,
                        drawn.x + 20.0,
                        drawn.y + drawn.h - 52.0,
                        30.0,
                        FontWeight::SemiBold,
                        WHITE.alpha(0.85),
                        None,
                    );
                }
                // title + sub-line under the card
                let title = r.ellipsize(&meta.name, 27.0, FontWeight::Medium, CARD_W - 6.0);
                r.text(
                    &title,
                    rect.x + 2.0,
                    rect.y + CARD_H + 14.0,
                    27.0,
                    FontWeight::Medium,
                    WHITE.alpha(if focused || hovered { 1.0 } else { 0.88 }),
                    None,
                );
                let mut sub = String::new();
                if let Some(year) = meta.year_label() {
                    sub.push_str(year);
                }
                if let Some(rating) = &meta.imdb_rating {
                    if !sub.is_empty() {
                        sub.push_str("  ·  ");
                    }
                    sub.push_str(&format!("IMDb {rating}"));
                }
                if !sub.is_empty() {
                    r.text(
                        &sub,
                        rect.x + 2.0,
                        rect.y + CARD_H + 50.0,
                        23.0,
                        FontWeight::Regular,
                        WHITE.alpha(0.5),
                        None,
                    );
                }
            }
        }
    }

    fn draw_detail_scene(&mut self, r: &mut Renderer) {
        let Some(meta) = self.detail.clone() else {
            return;
        };
        self.ensure_image(r, &meta.background, 1600);
        self.ensure_image(r, &meta.logo, 900);
        self.ensure_image(r, &meta.poster, 540);
        let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        r.rect(full, 0.0, Color::rgb(24, 24, 28));
        if let Some(bg) = &meta.background {
            r.image_cover(bg, full, 0.0, 1.0);
        }
        r.gradient_h(
            Rect::new(0.0, 0.0, 1350.0, 1080.0),
            0.0,
            BLACK.alpha(0.72),
            BLACK.alpha(0.0),
        );
        r.gradient_v(
            Rect::new(0.0, 560.0, 1920.0, 520.0),
            0.0,
            BLACK.alpha(0.0),
            BLACK.alpha(0.78),
        );

        // poster card, right
        if let Some(poster) = &meta.poster {
            let rect = Rect::new(1528.0, 168.0, 320.0, 480.0);
            r.shadow(rect, 20.0, 48.0, BLACK.alpha(0.65));
            r.rect(rect, 20.0, Color::rgb(30, 30, 36));
            r.image_cover(poster, rect, 20.0, 1.0);
            r.stroke(rect, 20.0, 1.6, WHITE.alpha(0.16));
        }

        let x = 72.0;
        let logo_rect = Rect::new(x, 128.0, 640.0, 200.0);
        let drawn = meta
            .logo
            .as_ref()
            .and_then(|url| r.image_contain_bottom_left(url, logo_rect, 1.0));
        if drawn.is_none() {
            r.text_lh(
                &meta.name,
                x,
                170.0,
                84.0,
                FontWeight::Bold,
                WHITE,
                Some(900.0),
                1.05,
            );
        }
        self.draw_meta_line(r, &meta, x, 372.0, 30.0, true);
        if let Some(country) = &meta.country {
            // globe
            r.ring(x + 12.0, 440.0, 11.0, 2.4, WHITE.alpha(0.75));
            r.line(x + 1.0, 440.0, x + 23.0, 440.0, 2.0, WHITE.alpha(0.75));
            r.text(
                country,
                x + 36.0,
                424.0,
                27.0,
                FontWeight::Medium,
                WHITE.alpha(0.85),
                None,
            );
        }
        if let Some(desc) = &meta.description {
            let desc: String = desc.chars().take(360).collect();
            r.text_lh(
                &desc,
                x,
                492.0,
                30.0,
                FontWeight::Regular,
                WHITE.alpha(0.92),
                Some(1040.0),
                1.45,
            );
        }
        // cast: initial discs + names
        let cast: Vec<String> = meta.cast.iter().take(4).cloned().collect();
        let hues = [
            Color::rgb(190, 90, 60),
            Color::rgb(70, 110, 170),
            Color::rgb(90, 150, 100),
            Color::rgb(150, 90, 170),
        ];
        for (i, name) in cast.iter().enumerate() {
            let cx = x + 48.0 + i as f32 * 196.0;
            let cy = 716.0;
            r.circle(cx, cy, 46.0, hues[i % hues.len()]);
            let initials: String = name
                .split_whitespace()
                .filter_map(|w| w.chars().next())
                .take(2)
                .collect();
            let w = r.text_width(&initials, 34.0, FontWeight::SemiBold);
            r.text(
                &initials,
                cx - w / 2.0,
                cy - 22.0,
                34.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            r.text_lh(
                name,
                cx - 62.0,
                cy + 58.0,
                24.0,
                FontWeight::Medium,
                WHITE.alpha(0.9),
                Some(150.0),
                1.2,
            );
        }
        self.draw_top_bar_scene(r, true);
    }

    fn draw_detail_glass(&mut self, r: &mut Renderer, dt: f32) {
        // actions: green liquid-glass Play + clear glass circles
        let play = self.detail_play_rect();
        let hovered = play.contains(self.mouse.0, self.mouse.1);
        self.detail_play_scale
            .update(if hovered { 1.045 } else { 1.0 }, dt, 260.0, 19.0);
        let play = play.scaled(self.detail_play_scale.value);
        r.glass(play, 34.0, Color::rgba(74, 222, 128, 205));
        let cy = play.y + play.h / 2.0;
        r.polygon(
            &[
                (play.x + 34.0, cy - 12.0),
                (play.x + 34.0, cy + 12.0),
                (play.x + 54.0, cy),
            ],
            Color::rgb(12, 20, 14),
        );
        r.text(
            "Play",
            play.x + 68.0,
            cy - 20.0,
            31.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        // glass circle actions (trailer / streams / list / rate / watched)
        for i in 0..5 {
            let cx = play.x + play.w + 62.0 + i as f32 * 92.0;
            let cyy = cy;
            r.glass(
                Rect::new(cx - 34.0, cyy - 34.0, 68.0, 68.0),
                34.0,
                Color::rgba(255, 255, 255, 30),
            );
            match i {
                0 => {
                    r.polygon(
                        &[(cx - 7.0, cyy - 10.0), (cx - 7.0, cyy + 10.0), (cx + 10.0, cyy)],
                        WHITE,
                    );
                }
                1 => {
                    for j in 0..3 {
                        let yy = cyy - 9.0 + j as f32 * 9.0;
                        r.line(cx - 11.0, yy, cx + 11.0, yy, 3.0, WHITE);
                    }
                }
                2 => {
                    r.line(cx - 11.0, cyy, cx + 11.0, cyy, 3.4, WHITE);
                    r.line(cx, cyy - 11.0, cx, cyy + 11.0, 3.4, WHITE);
                }
                3 => {
                    let mut pts = vec![(cx, cyy)];
                    for k in 0..=10 {
                        let ang = -std::f32::consts::FRAC_PI_2
                            + k as f32 * std::f32::consts::PI / 5.0;
                        let rad = if k % 2 == 0 { 14.0 } else { 6.0 };
                        pts.push((cx + rad * ang.cos(), cyy + rad * ang.sin()));
                    }
                    r.polygon(&pts, WHITE);
                }
                _ => {
                    r.ring(cx, cyy, 12.0, 2.8, WHITE);
                    r.circle(cx, cyy, 4.5, WHITE);
                }
            }
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_player_scene(&mut self, r: &mut Renderer) {
        if self.player.is_none() {
            // No libmpv: show the backdrop dimmed + an honest explanation.
            self.ensure_image(r, &self.player_backdrop.clone(), 1600);
            let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
            r.rect(full, 0.0, Color::rgb(20, 20, 24));
            if let Some(bg) = &self.player_backdrop.clone() {
                r.image_cover(bg, full, 0.0, 0.45);
            }
        }
        // top + bottom gradients (in the scene, so glass blurs them too)
        r.gradient_v(
            Rect::new(0.0, 0.0, 1920.0, 190.0),
            0.0,
            BLACK.alpha(0.62),
            BLACK.alpha(0.0),
        );
        r.gradient_v(
            Rect::new(0.0, 800.0, 1920.0, 280.0),
            0.0,
            BLACK.alpha(0.0),
            BLACK.alpha(0.55),
        );
    }

    fn draw_player_glass(&mut self, r: &mut Renderer) {
        let paused = self.player.as_ref().map(|p| p.paused()).unwrap_or(false);
        let show_chrome = self.chrome_idle < 3.5 || paused || self.player.is_none();
        if !show_chrome {
            return;
        }
        if self.player.is_none() {
            let card = Rect::new(560.0, 380.0, 800.0, 320.0);
            r.glass(card, 24.0, Color::rgba(24, 24, 30, 120));
            r.text(
                "Playback engine not available",
                card.x + 48.0,
                card.y + 44.0,
                36.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let msg = self
                .player_error
                .clone()
                .unwrap_or_else(|| "libmpv could not be loaded".into());
            r.text_lh(
                &format!(
                    "{msg}\n\nPlace libmpv-2.dll next to the executable (Windows) \
                     or install libmpv (Linux), then press Play again."
                ),
                card.x + 48.0,
                card.y + 110.0,
                26.0,
                FontWeight::Regular,
                WHITE.alpha(0.75),
                Some(card.w - 96.0),
                1.4,
            );
        }
        // title chip: liquid glass over the video
        let title_w = r.text_width(&self.player_title.clone(), 38.0, FontWeight::SemiBold);
        let chip_w = (title_w + 210.0).max(640.0).min(1200.0);
        r.glass(
            Rect::new(40.0, 36.0, chip_w, 104.0),
            26.0,
            Color::rgba(255, 255, 255, 26),
        );
        // back chevron + title
        r.line(84.0, 58.0, 66.0, 76.0, 4.0, WHITE);
        r.line(66.0, 76.0, 84.0, 94.0, 4.0, WHITE);
        r.text(
            &self.player_title.clone(),
            116.0,
            56.0,
            38.0,
            FontWeight::SemiBold,
            WHITE,
            Some(1400.0),
        );
        r.text(
            "Test stream · Big Buck Bunny (Mux public HLS)",
            116.0,
            106.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );

        let (pos, dur) = self
            .player
            .as_ref()
            .map(|p| (p.position().unwrap_or(0.0), p.duration().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));
        let buffering = self.player.as_ref().map(|p| p.buffering()).unwrap_or(false);
        if buffering {
            // spinner: 8 dots, rotating alpha
            for i in 0..8 {
                let ang = i as f32 * std::f32::consts::PI / 4.0;
                let phase = ((self.time * 1.6 - i as f32 / 8.0) % 1.0 + 1.0) % 1.0;
                r.circle(
                    960.0 + 34.0 * ang.cos(),
                    540.0 + 34.0 * ang.sin(),
                    7.0,
                    WHITE.alpha(0.15 + 0.85 * (1.0 - phase)),
                );
            }
        } else if paused && self.player.is_some() {
            r.glass(
                Rect::new(960.0 - 62.0, 540.0 - 62.0, 124.0, 124.0),
                62.0,
                Color::rgba(255, 255, 255, 30),
            );
            r.polygon(
                &[(942.0, 508.0), (942.0, 572.0), (996.0, 540.0)],
                WHITE.alpha(0.95),
            );
        }

        // bottom liquid-glass control panel over the video
        r.glass(
            Rect::new(40.0, 924.0, 1840.0, 120.0),
            30.0,
            Color::rgba(255, 255, 255, 24),
        );
        // progress bar
        let bar = self.progress_rect();
        r.rect(bar, 3.0, WHITE.alpha(0.28));
        if dur > 0.0 {
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            let played = Rect::new(bar.x, bar.y, (bar.w * frac).max(6.0), bar.h);
            r.rect(played, 3.0, WHITE);
            r.circle(bar.x + bar.w * frac, bar.y + 3.0, 10.0, WHITE);
        }
        // transport row
        let cy = 1018.0;
        if paused {
            r.polygon(
                &[(80.0, cy - 16.0), (80.0, cy + 16.0), (108.0, cy)],
                WHITE,
            );
        } else {
            r.rect(Rect::new(80.0, cy - 16.0, 9.0, 32.0), 2.0, WHITE);
            r.rect(Rect::new(97.0, cy - 16.0, 9.0, 32.0), 2.0, WHITE);
        }
        r.text(
            &format!(
                "{}  /  {}",
                crate::player::format_time(pos),
                crate::player::format_time(dur)
            ),
            140.0,
            cy - 17.0,
            27.0,
            FontWeight::Medium,
            WHITE.alpha(0.92),
            None,
        );
        let hint = "Space pause · ←/→ seek 10s · F11 fullscreen · Esc back";
        let hw = r.text_width(hint, 24.0, FontWeight::Regular);
        r.text(
            hint,
            1920.0 - 72.0 - hw,
            cy - 15.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.55),
            None,
        );
    }
}

impl Row {
    fn new(title: &str) -> Self {
        Row {
            title: title.to_string(),
            metas: Vec::new(),
            loaded: false,
            error: None,
            scroll_x: Spring::new(0.0),
            scroll_x_target: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Enter,
    Escape,
    Space,
}
