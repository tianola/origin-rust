//! Application state and screens: Home (billboard + rows), Detail, Player.
//!
//! Layout is in 1920x1080 units, matching the reference composition:
//! near-black background, top bar (profile avatar, search, centred tabs
//! with the selected tab in a grey pill), a large rounded billboard inset
//! with logo bottom-left + IMDb/year/runtime + Play / More info pills,
//! then "Continue Watching" and wide rounded cards.

use std::collections::HashSet;
use std::sync::mpsc::Sender;

use crate::addon::{Meta, Stream, Video};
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
    Search,
}

#[derive(Debug, Clone)]
enum ChoiceAction {
    Direct(String),
    External(String),
    Test,
}

#[derive(Debug, Clone)]
struct StreamChoice {
    label: String,
    sub: String,
    action: ChoiceAction,
}

struct Picker {
    title: String,
    meta: Meta,
    choices: Vec<StreamChoice>,
    pending: usize,
    errors: Vec<String>,
    focus: usize,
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
    player_source: String,
    player_backdrop: Option<String>,
    chrome_idle: f32,
    pub viewport: (i32, i32, i32, i32),
    get_proc: extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char) -> *mut std::ffi::c_void,
    get_proc_ctx: *mut std::ffi::c_void,
    pub status_line: String,
    cached_tab_rects: Vec<Rect>,
    // search
    search_query: String,
    search_results: Vec<Meta>,
    search_loading: bool,
    search_error: Option<String>,
    search_focus: usize,
    search_submitted: String,
    // detail full meta / episodes
    detail_loading: bool,
    episode_scroll: f32,
    // stream picker + toast
    picker: Option<Picker>,
    toast: Option<(String, f32)>,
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
            player_source: String::new(),
            player_backdrop: None,
            chrome_idle: 0.0,
            viewport: (0, 0, 1920, 1080),
            get_proc,
            get_proc_ctx,
            status_line: String::new(),
            cached_tab_rects: Vec::new(),
            search_query: String::new(),
            search_results: Vec::new(),
            search_loading: false,
            search_error: None,
            search_focus: 0,
            search_submitted: String::new(),
            detail_loading: false,
            episode_scroll: 0.0,
            picker: None,
            toast: None,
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
            NetEvent::Search { query, result } => {
                if query == self.search_submitted {
                    self.search_loading = false;
                    match result {
                        Ok(metas) => {
                            self.search_results = metas;
                            self.search_error = None;
                            self.search_focus = 0;
                        }
                        Err(e) => self.search_error = Some(e),
                    }
                }
            }
            NetEvent::Meta { id, result } => {
                self.detail_loading = false;
                if let Ok(full) = result {
                    if self.detail.as_ref().map(|d| &d.id) == Some(&id) {
                        self.detail = Some(full);
                    }
                }
            }
            NetEvent::Streams { id, source, result } => {
                if let Some(picker) = &mut self.picker {
                    if picker.meta.id == id || picker.choices.is_empty() {
                        picker.pending = picker.pending.saturating_sub(1);
                        match result {
                            Ok(streams) => {
                                for st in streams {
                                    if let Some(c) = choice_from(&source, &st) {
                                        picker.choices.push(c);
                                    }
                                }
                                // direct streams first
                                picker.choices.sort_by_key(|c| match c.action {
                                    ChoiceAction::Direct(_) => 0,
                                    ChoiceAction::External(_) => 1,
                                    ChoiceAction::Test => 2,
                                });
                            }
                            Err(e) => picker.errors.push(format!("{source}: {e}")),
                        }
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

    pub fn all_catalogs_failed(&self) -> bool {
        self.rows.iter().all(|r| r.loaded && r.error.is_some())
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
        if self.screen != Screen::Detail {
            self.detail_return = self.screen;
        }
        self.episode_scroll = 0.0;
        self.detail_loading = meta.videos.is_empty();
        if self.detail_loading && !meta.type_.is_empty() {
            net::fetch_meta(
                self.client.clone(),
                self.tx.clone(),
                meta.type_.clone(),
                meta.id.clone(),
            );
        }
        self.detail = Some(meta);
        self.screen = Screen::Detail;
    }

    fn toast(&mut self, msg: String) {
        self.toast = Some((msg, 2.6));
    }

    /// Open the stream picker for a movie or one episode: WatchHub
    /// provider listings + optional user addon (ORIGIN_STREAM_ADDON)
    /// direct streams + the labelled public test stream fallback.
    pub fn open_picker(&mut self, meta: Meta, episode: Option<&Video>) {
        let (id, title) = match episode {
            Some(ep) => (
                ep.id.clone(),
                format!(
                    "{} · S{}E{} {}",
                    meta.name,
                    ep.season.unwrap_or(0),
                    ep.episode.unwrap_or(0),
                    ep.title
                ),
            ),
            None => (meta.id.clone(), meta.name.clone()),
        };
        let type_ = if meta.type_.is_empty() {
            "movie".to_string()
        } else {
            meta.type_.clone()
        };
        let mut pending = 0;
        net::fetch_streams(
            self.client.clone(),
            self.tx.clone(),
            net::WATCHHUB.to_string(),
            "WatchHub".into(),
            type_.clone(),
            id.clone(),
        );
        pending += 1;
        if let Ok(base) = std::env::var("ORIGIN_STREAM_ADDON") {
            if !base.trim().is_empty() {
                net::fetch_streams(
                    self.client.clone(),
                    self.tx.clone(),
                    base,
                    "Your addon".into(),
                    type_.clone(),
                    id.clone(),
                );
                pending += 1;
            }
        }
        self.picker = Some(Picker {
            title,
            meta,
            choices: vec![StreamChoice {
                label: "Test stream".into(),
                sub: "Big Buck Bunny · public sample (not this title)".into(),
                action: ChoiceAction::Test,
            }],
            pending,
            errors: Vec::new(),
            focus: 0,
        });
    }

    fn activate_choice(&mut self, idx: usize) {
        let Some(picker) = &self.picker else { return };
        let Some(choice) = picker.choices.get(idx).cloned() else {
            return;
        };
        let meta = picker.meta.clone();
        let title = picker.title.clone();
        match choice.action {
            ChoiceAction::Direct(url) => {
                self.picker = None;
                self.start_player_url(&meta, title, &url, choice.label);
            }
            ChoiceAction::Test => {
                self.picker = None;
                self.start_player_url(&meta, title, TEST_STREAM, "Test stream".into());
            }
            ChoiceAction::External(url) => {
                open_external(&url);
                self.toast(format!("Opened {} in your browser", choice.label));
            }
        }
    }

    pub fn start_player(&mut self, meta: &Meta) {
        self.start_player_url(meta, meta.name.clone(), TEST_STREAM, "Test stream".into());
    }

    pub fn start_player_url(&mut self, meta: &Meta, title: String, url: &str, source: String) {
        self.player_title = title;
        self.player_source = source;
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
            if let Err(e) = p.load(url) {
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
            Screen::Search => self.screen = Screen::Home,
        }
    }

    pub fn on_key(&mut self, key: Key) {
        self.chrome_idle = 0.0;
        if self.picker.is_some() {
            match key {
                Key::Escape => self.picker = None,
                Key::Up => {
                    if let Some(p) = &mut self.picker {
                        p.focus = p.focus.saturating_sub(1);
                    }
                }
                Key::Down => {
                    if let Some(p) = &mut self.picker {
                        let max = p.choices.len().saturating_sub(1);
                        p.focus = (p.focus + 1).min(max);
                    }
                }
                Key::Enter | Key::Space => {
                    let idx = self.picker.as_ref().map(|p| p.focus).unwrap_or(0);
                    self.activate_choice(idx);
                }
                _ => {}
            }
            return;
        }
        match self.screen {
            Screen::Search => match key {
                Key::Escape => self.screen = Screen::Home,
                Key::Backspace => {
                    self.search_query.pop();
                }
                Key::Char(c) => {
                    if self.search_query.chars().count() < 80 {
                        self.search_query.push(c);
                    }
                }
                Key::Enter => {
                    if self.search_results.is_empty() {
                        self.submit_search();
                    } else if let Some(m) =
                        self.search_results.get(self.search_focus).cloned()
                    {
                        self.open_detail(m);
                    }
                }
                Key::Left => self.search_focus = self.search_focus.saturating_sub(1),
                Key::Right => {
                    let max = self.search_results.len().saturating_sub(1);
                    self.search_focus = (self.search_focus + 1).min(max);
                }
                Key::Down => {
                    let max = self.search_results.len().saturating_sub(1);
                    self.search_focus = (self.search_focus + 4).min(max);
                }
                Key::Up => self.search_focus = self.search_focus.saturating_sub(4),
                _ => {}
            },
            Screen::Home => self.home_key(key),
            Screen::Detail => match key {
                Key::Escape => self.back(),
                Key::Enter | Key::Space => {
                    if let Some(m) = self.detail.clone() {
                        let ep = m.videos.first().cloned();
                        self.open_picker(m, ep.as_ref());
                    }
                }
                Key::Down => self.episode_scroll += 72.0,
                Key::Up => self.episode_scroll = (self.episode_scroll - 72.0).max(0.0),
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
                Key::Char('a') | Key::Char('A') => {
                    if let Some(p) = &self.player {
                        let msg = p.cycle_track("audio");
                        self.toast(msg);
                    }
                }
                Key::Char('s') | Key::Char('S') => {
                    if let Some(p) = &self.player {
                        let msg = p.cycle_track("sub");
                        self.toast(msg);
                    }
                }
                _ => {}
            },
        }
    }

    pub fn submit_search(&mut self) {
        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.search_submitted = q.clone();
        self.search_loading = true;
        self.search_error = None;
        net::fetch_search(self.client.clone(), self.tx.clone(), q);
    }

    pub fn retry_home(&mut self) {
        for row in &mut self.rows {
            row.loaded = false;
            row.error = None;
        }
        net::fetch_catalog(self.client.clone(), self.tx.clone(), "continue", net::CINEMETA, "series", "top");
        net::fetch_catalog(self.client.clone(), self.tx.clone(), "movies", net::CINEMETA, "movie", "top");
        net::fetch_catalog(self.client.clone(), self.tx.clone(), "shows", net::CINEMETA, "series", "top");
        net::fetch_catalog(self.client.clone(), self.tx.clone(), "rated", net::CINEMETA, "movie", "imdbRating");
        self.toast("Retrying…".into());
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
                    self.open_picker(m, None);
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
        if self.picker.is_some() {
            return;
        }
        if self.screen == Screen::Detail {
            self.episode_scroll = (self.episode_scroll - delta_y * 72.0).max(0.0);
            return;
        }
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
        if self.picker.is_some() {
            let n = self.picker.as_ref().map(|p| p.choices.len()).unwrap_or(0);
            for i in 0..n.min(8) {
                if picker_row_rect(i).contains(x, y) {
                    self.activate_choice(i);
                    return;
                }
            }
            return;
        }
        // search icon (top bar, all screens except player)
        if self.screen != Screen::Player {
            if let Some(first) = self.cached_tab_rects.first() {
                let icon = Rect::new(first.x - 78.0, 28.0, 52.0, 52.0);
                if icon.contains(x, y) {
                    self.screen = Screen::Search;
                    return;
                }
            }
        }
        match self.screen {
            Screen::Search => {
                for i in 0..self.search_results.len().min(12) {
                    if search_card_rect(i).contains(x, y) {
                        self.search_focus = i;
                        if let Some(m) = self.search_results.get(i).cloned() {
                            self.open_detail(m);
                        }
                        return;
                    }
                }
                if Rect::new(560.0, 150.0, 800.0, 84.0).contains(x, y) {
                    self.submit_search();
                }
            }
            Screen::Home => {
                if self.all_catalogs_failed()
                    && Rect::new(760.0, 640.0, 400.0, 76.0).contains(x, y)
                {
                    self.retry_home();
                    return;
                }
                if let Some(pill) = self.pill_at(x, y) {
                    match pill {
                        Focus::BillboardPlay => {
                            if let Some(m) = self.billboard.clone() {
                                self.open_picker(m, None);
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
                        let ep = m.videos.first().cloned();
                        self.open_picker(m, ep.as_ref());
                    }
                    return;
                }
                if let Some(m) = self.detail.clone() {
                    for (i, ep) in m.videos.iter().enumerate() {
                        if episode_row_rect(i, self.episode_scroll).contains(x, y)
                            && y > 640.0 && y < 884.0
                        {
                            self.open_picker(m.clone(), Some(ep));
                            return;
                        }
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
            Screen::Search => {
                renderer.begin(self.viewport, BG);
                self.draw_search_scene(renderer);
                renderer.composite();
                self.draw_search_glass(renderer, dt);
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
        if self.picker.is_some() {
            self.draw_picker(renderer);
        }
        if let Some((msg, ttl)) = &mut self.toast {
            *ttl -= dt;
            let msg = msg.clone();
            let w = renderer.text_width(&msg, 27.0, FontWeight::Medium) + 72.0;
            let rect = Rect::new((1920.0 - w) / 2.0, 968.0, w, 64.0);
            renderer.glass(rect, 32.0, Color::rgba(20, 20, 26, 150));
            renderer.text(
                &msg,
                rect.x + 36.0,
                rect.y + 17.0,
                27.0,
                FontWeight::Medium,
                WHITE,
                None,
            );
            if *ttl <= 0.0 {
                self.toast = None;
            }
        }
        renderer.flush();
    }

    fn draw_search_scene(&mut self, r: &mut Renderer) {
        r.gradient_v(
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            0.0,
            Color::rgb(23, 23, 28),
            Color::rgb(13, 13, 15),
        );
        self.draw_top_bar_scene(r, false);
        r.text("Search", MARGIN, 132.0, 44.0, FontWeight::Bold, WHITE, None);
        if self.search_loading {
            r.text(
                "Searching Cinemeta…",
                MARGIN,
                300.0,
                30.0,
                FontWeight::Medium,
                WHITE.alpha(0.7),
                None,
            );
        } else if let Some(err) = self.search_error.clone() {
            r.text_lh(
                &format!("Search failed: {err}\nCheck your connection and press Enter to retry."),
                MARGIN,
                300.0,
                30.0,
                FontWeight::Regular,
                WHITE.alpha(0.75),
                Some(1400.0),
                1.4,
            );
        } else if self.search_results.is_empty() {
            r.text(
                if self.search_submitted.is_empty() {
                    "Type a title, then press Enter."
                } else {
                    "No results. Try another title."
                },
                MARGIN,
                300.0,
                30.0,
                FontWeight::Regular,
                WHITE.alpha(0.65),
                None,
            );
        }
        let results = self.search_results.clone();
        for (i, meta) in results.iter().take(12).enumerate() {
            let rect = search_card_rect(i);
            self.ensure_image(r, &meta.background, 720);
            let focused = i == self.search_focus;
            if focused {
                r.shadow(rect, 18.0, 34.0, BLACK.alpha(0.6));
            }
            r.rect(rect, 18.0, Color::rgb(30, 30, 36));
            let has = meta
                .background
                .as_ref()
                .map(|u| r.image_cover(u, rect, 18.0, 1.0))
                .unwrap_or(false);
            if !has {
                let t = r.ellipsize(&meta.name, 28.0, FontWeight::SemiBold, rect.w - 40.0);
                r.text(&t, rect.x + 20.0, rect.y + rect.h - 50.0, 28.0, FontWeight::SemiBold, WHITE.alpha(0.85), None);
            }
            let title = r.ellipsize(&meta.name, 26.0, FontWeight::Medium, rect.w - 6.0);
            r.text(&title, rect.x + 2.0, rect.y + rect.h + 12.0, 26.0, FontWeight::Medium, WHITE.alpha(if focused { 1.0 } else { 0.88 }), None);
            let sub = format!(
                "{}{}",
                meta.type_,
                meta.year_label().map(|y| format!(" · {y}")).unwrap_or_default()
            );
            r.text(&sub, rect.x + 2.0, rect.y + rect.h + 46.0, 22.0, FontWeight::Regular, WHITE.alpha(0.5), None);
        }
    }

    fn draw_search_glass(&mut self, r: &mut Renderer, dt: f32) {
        // search field: liquid glass pill with query + caret
        let field = Rect::new(560.0, 150.0, 800.0, 84.0);
        r.glass(field, 42.0, Color::rgba(255, 255, 255, 30));
        let shown = if self.search_query.is_empty() {
            "Search movies and shows…".to_string()
        } else {
            self.search_query.clone()
        };
        let alpha = if self.search_query.is_empty() { 0.45 } else { 1.0 };
        let w = r.text(&shown, field.x + 40.0, field.y + 25.0, 34.0, FontWeight::Medium, WHITE.alpha(alpha), Some(700.0)).0;
        if (self.time * 1.6) % 1.0 < 0.55 {
            r.rect(Rect::new(field.x + 44.0 + w, field.y + 24.0, 3.0, 38.0), 1.5, WHITE.alpha(0.9));
        }
        if self.search_focus < self.search_results.len() && !self.search_results.is_empty() {
            let rect = search_card_rect(self.search_focus);
            r.glass_ring(rect.inset(-2.0), 20.0, 5.0, Color::rgba(255, 255, 255, 90));
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_picker(&mut self, r: &mut Renderer) {
        let Some(picker) = &self.picker else { return };
        let title = picker.title.clone();
        let pending = picker.pending;
        let errors = picker.errors.clone();
        let choices = picker.choices.clone();
        let focus = picker.focus;
        // dim backdrop (scene already composited; glass samples it)
        r.rect(Rect::new(0.0, 0.0, 1920.0, 1080.0), 0.0, BLACK.alpha(0.45));
        let panel = Rect::new(460.0, 190.0, 1000.0, 700.0);
        r.glass(panel, 28.0, Color::rgba(18, 18, 24, 165));
        r.text("Choose a stream", panel.x + 48.0, panel.y + 40.0, 38.0, FontWeight::Bold, WHITE, None);
        let t = r.ellipsize(&title, 27.0, FontWeight::Medium, panel.w - 96.0);
        r.text(&t, panel.x + 48.0, panel.y + 96.0, 27.0, FontWeight::Medium, WHITE.alpha(0.75), None);
        if pending > 0 {
            r.text("Asking addons…", panel.x + 48.0, panel.y + 140.0, 24.0, FontWeight::Regular, WHITE.alpha(0.55), None);
        }
        for (i, choice) in choices.iter().take(8).enumerate() {
            let rect = picker_row_rect(i);
            if i == focus {
                r.glass(rect, 18.0, Color::rgba(255, 255, 255, 46));
            }
            let label = r.ellipsize(&choice.label, 29.0, FontWeight::SemiBold, rect.w - 200.0);
            r.text(&label, rect.x + 28.0, rect.y + 12.0, 29.0, FontWeight::SemiBold, WHITE, None);
            let sub = r.ellipsize(&choice.sub, 23.0, FontWeight::Regular, rect.w - 200.0);
            r.text(&sub, rect.x + 28.0, rect.y + 48.0, 23.0, FontWeight::Regular, WHITE.alpha(0.6), None);
            let badge = match choice.action {
                ChoiceAction::Direct(_) => "PLAY",
                ChoiceAction::External(_) => "OPEN",
                ChoiceAction::Test => "SAMPLE",
            };
            let bw = r.text_width(badge, 21.0, FontWeight::SemiBold);
            r.text(badge, rect.x + rect.w - 28.0 - bw, rect.y + 28.0, 21.0, FontWeight::SemiBold, Color::rgb(74, 222, 128), None);
        }
        let mut y = panel.y + panel.h - 44.0;
        for err in errors.iter().take(2) {
            r.text(err, panel.x + 48.0, y, 21.0, FontWeight::Regular, WHITE.alpha(0.45), Some(panel.w - 96.0));
            y += 28.0;
        }
        r.text("↑↓ choose · Enter play · Esc close", panel.x + 48.0, panel.y + panel.h - 76.0, 22.0, FontWeight::Regular, WHITE.alpha(0.5), None);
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
        if self.all_catalogs_failed() && self.scroll_y.value < 700.0 {
            let rect = Rect::new(760.0, 640.0, 400.0, 76.0);
            r.glass(rect, 38.0, Color::rgba(255, 255, 255, 200));
            let w = r.text_width("Retry", 30.0, FontWeight::SemiBold);
            r.text("Retry", rect.x + (rect.w - w) / 2.0, rect.y + 22.0, 30.0, FontWeight::SemiBold, Color::rgb(16, 16, 18), None);
        }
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
            if self.all_catalogs_failed() {
                r.text(
                    "No connection",
                    bb.x + 48.0,
                    bb.y + bb.h - 190.0,
                    44.0,
                    FontWeight::Bold,
                    WHITE,
                    None,
                );
                r.text_lh(
                    "Origin could not reach the Cinemeta catalog.\nCheck your internet connection, then retry.",
                    bb.x + 48.0,
                    bb.y + bb.h - 128.0,
                    28.0,
                    FontWeight::Regular,
                    WHITE.alpha(0.7),
                    Some(1100.0),
                    1.4,
                );
                return;
            }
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
        // episodes (series): glass rows under the overview
        if !meta.videos.is_empty() {
            r.text(
                &format!("Episodes · {}", meta.videos.len()),
                x,
                612.0,
                30.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            for (i, ep) in meta.videos.iter().enumerate() {
                let rect = episode_row_rect(i, self.episode_scroll);
                if rect.y < 640.0 || rect.y > 880.0 {
                    continue;
                }
                let hovered = rect.contains(self.mouse.0, self.mouse.1);
                r.rect(rect, 16.0, WHITE.alpha(if hovered { 0.14 } else { 0.07 }));
                r.text(
                    &format!("S{} E{}", ep.season.unwrap_or(0), ep.episode.unwrap_or(0)),
                    rect.x + 24.0,
                    rect.y + 18.0,
                    25.0,
                    FontWeight::SemiBold,
                    Color::rgb(74, 222, 128),
                    None,
                );
                let t = r.ellipsize(&ep.title, 26.0, FontWeight::Medium, rect.w - 220.0);
                r.text(&t, rect.x + 150.0, rect.y + 17.0, 26.0, FontWeight::Medium, WHITE.alpha(0.95), None);
                if let Some(rel) = &ep.released {
                    let d: String = rel.chars().take(10).collect();
                    let w = r.text_width(&d, 22.0, FontWeight::Regular);
                    r.text(&d, rect.x + rect.w - 24.0 - w, rect.y + 20.0, 22.0, FontWeight::Regular, WHITE.alpha(0.5), None);
                }
            }
        } else if self.detail_loading {
            r.text("Loading episodes…", x, 612.0, 26.0, FontWeight::Regular, WHITE.alpha(0.6), None);
        }
        // cast: initial discs + names (only when no episode list)
        let cast: Vec<String> = if meta.videos.is_empty() {
            meta.cast.iter().take(4).cloned().collect()
        } else {
            Vec::new()
        };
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
            &self.player_source.clone(),
            116.0,
            106.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            Some(1000.0),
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
    Backspace,
    Char(char),
}

fn search_card_rect(i: usize) -> Rect {
    let col = (i % 4) as f32;
    let row = (i / 4) as f32;
    Rect::new(
        MARGIN + col * (CARD_W + CARD_GAP),
        280.0 + row * 360.0,
        CARD_W,
        CARD_H,
    )
}

fn episode_row_rect(i: usize, scroll: f32) -> Rect {
    Rect::new(72.0, 656.0 + i as f32 * 72.0 - scroll, 1240.0, 62.0)
}

fn picker_row_rect(i: usize) -> Rect {
    Rect::new(508.0, 372.0 + i as f32 * 84.0, 904.0, 76.0)
}

fn choice_from(source: &str, st: &Stream) -> Option<StreamChoice> {
    if st.is_direct() {
        Some(StreamChoice {
            label: format!("{} · {}", source, st.label()),
            sub: st
                .behavior_hints
                .filename
                .clone()
                .unwrap_or_else(|| "direct stream".into()),
            action: ChoiceAction::Direct(st.url.clone().unwrap()),
        })
    } else if let Some(url) = &st.external_url {
        Some(StreamChoice {
            label: st.name.clone().unwrap_or_else(|| source.to_string()),
            sub: format!(
                "{} · opens provider page",
                st.title.clone().unwrap_or_else(|| "stream".into())
            ),
            action: ChoiceAction::External(url.clone()),
        })
    } else if st.info_hash.is_some() {
        Some(StreamChoice {
            label: format!("{} · {}", source, st.label()),
            sub: "torrent — engine not built yet".into(),
            action: ChoiceAction::External(String::new()),
        })
    } else {
        None
    }
}

fn open_external(url: &str) {
    if url.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: *mut std::ffi::c_void,
                op: *const u16,
                file: *const u16,
                params: *const u16,
                dir: *const u16,
                show: i32,
            ) -> *mut std::ffi::c_void;
        }
        let wide = |s: &str| {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let op = wide("open");
        let file = wide(url);
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}
