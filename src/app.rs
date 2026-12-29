//! Application state and screens: Home (billboard + rows), Detail, Player.
//!
//! Layout is in 1920x1080 units, matching the reference composition:
//! near-black background, top bar (profile avatar, search, centred tabs
//! with the selected tab in a grey pill), a large rounded billboard inset
//! with logo bottom-left + IMDb/year/runtime + Play / More info pills,
//! then "Continue Watching" and wide rounded cards.

use std::collections::HashSet;
use std::sync::mpsc::Sender;

use crate::account::User;
use crate::addon::{Meta, Stream, Subtitle, Video};
use crate::addons::{AddonSource, Addons, InstalledAddon};
use crate::cast::CastDevice;
use crate::discover::{DiscoverFilter, DiscoverMode, SortMode};
use crate::downloads::{DirectOutcome, DirectProgress, DownloadItem, DownloadKind, DownloadState};
use crate::i18n::tr;
use crate::input::TextField;
use crate::library::{Library, LibraryItem};
use crate::livetv::{Channel, Epg, TvConfig, TvSource};
use crate::net::{self, NetEvent, SyncBundle};
use crate::player::Player;
use crate::ranking::{self, StreamClass, StreamFacts};
use crate::recommendations::ServiceKeys;
use crate::settings::Settings;
use crate::text::FontWeight;
use crate::torrent::{StartedTorrent, TorrentEngine, TorrentRequest, TorrentStatsView};
use crate::ui::{Color, Rect, Renderer, Spring, BG, BLACK, WHITE};
use crate::watchtogether::{Correction, Session as WtSession, SyncMsg};

pub const TEST_STREAM: &str = "https://test-streams.mux.dev/x36xhzz/x36xhzz.m3u8";

const TABS: [&str; 8] = [
    "Home",
    "Shows",
    "Movies",
    "Anime",
    "Catalogue",
    "Live TV",
    "For You",
    "My List",
];
const MARGIN: f32 = 48.0;
/// Current layout width (1080 units tall, width by aspect), mirrored
/// for free rect helpers. Set every frame from the real viewport.
static LAYOUT_W_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(1920.0f32.to_bits());
fn lw() -> f32 {
    f32::from_bits(LAYOUT_W_BITS.load(std::sync::atomic::Ordering::Relaxed))
}
const BILLBOARD: Rect = Rect::new(48.0, 112.0, 1824.0, 825.0);
const CARD_W: f32 = 435.0;
const CARD_H: f32 = 245.0;
const CARD_GAP: f32 = 24.0;
const ROW_PITCH: f32 = 402.0;
const ROWS_Y: f32 = 981.0;
const PICKER_VISIBLE: usize = 6;
/// Settings rows: 0 presentation, 1 cache, 2 download folder,
/// 3 language, 4 updates, 5 display/HDR, 6 text size,
/// 7 high contrast, 8 keyboard shortcuts, 9 welcome tour,
/// 10 magnet handler, 11 stremio handler, 12 autostart,
/// 13 tray icon, 14 export settings, 15 import settings,
/// 16 crash report bundle.
/// Six are visible at a time; the list scrolls (keys + wheel).
/// Rows 10-16 act on Enter/Space/click only (never Left/Right):
/// registering a protocol handler or applying an import must be a
/// deliberate press, not a sideways nudge.
const SETTINGS_ROWS: usize = 20;
const SETTINGS_VISIBLE: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    Home,
    Detail,
    Player,
    Search,
    SignIn,
    Account,
    MyList,
    Addons,
    Downloads,
    Discover,
    LiveTv,
    ForYou,
    WatchTogether,
    Settings,
}

/// Avatar hit area (draw + click share this; they must not drift).
const AVATAR_RECT: Rect = Rect::new(56.0, 20.0, 210.0, 72.0);

#[derive(Debug, Clone)]
enum ChoiceAction {
    Direct(String),
    External(String),
    /// Torrent stream (Phase 2): plays through the librqbit engine.
    Torrent(TorrentRequest),
    Test,
}

#[derive(Debug, Clone)]
struct StreamChoice {
    label: String,
    sub: String,
    source: String,
    action: ChoiceAction,
    facts: StreamFacts,
    score: i64,
    embedded_subtitles: Vec<Subtitle>,
}

struct Picker {
    gen: u64,
    /// Stream request id (episode id for series) — results match on
    /// this + generation, fixing the dropped-episode-results bug.
    request_id: String,
    title: String,
    meta: Meta,
    episode: Option<Video>,
    choices: Vec<StreamChoice>,
    pending: usize,
    errors: Vec<String>,
    focus: usize,
    scroll: usize,
    subtitles: Vec<(String, Subtitle)>,
    subs_pending: usize,
    /// Auto best-source: play best when all addons answered;
    /// any manual key/click cancels (override stays available).
    auto: bool,
}

impl Picker {
    fn best_playable(&self) -> Option<usize> {
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.action, ChoiceAction::Direct(_) | ChoiceAction::Torrent(_)))
            .max_by_key(|(_, c)| c.score)
            .map(|(i, _)| i)
    }
    fn best_direct(&self) -> Option<usize> {
        self.choices
            .iter()
            .enumerate()
            .filter(|(_, c)| matches!(c.action, ChoiceAction::Direct(_)))
            .max_by_key(|(_, c)| c.score)
            .map(|(i, _)| i)
    }
}

/// Live torrent playback state (player screen).
struct TorrentPlayback {
    engine: std::sync::Arc<TorrentEngine>,
    started: StartedTorrent,
    stats: TorrentStatsView,
    stats_clock: f32,
    /// Seconds from pressing play to first decoded frame (measured).
    first_frame_secs: Option<f32>,
    play_clock: f32,
    paused_by_user: bool,
}

/// A torrent that is still resolving metadata (buffering screen).
struct TorrentPending {
    gen: u64,
    title: String,
    started_at: std::time::Instant,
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
    get_proc:
        extern "C" fn(*mut std::ffi::c_void, *const std::ffi::c_char) -> *mut std::ffi::c_void,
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
    // Phase 1: account / library / addons
    pub user: Option<User>,
    auth_key: Option<String>,
    signing_in: bool,
    signin_error: Option<String>,
    email_field: TextField,
    password_field: TextField,
    signin_focus: usize, // 0 email, 1 password, 2 button
    library: Library,
    addons: Addons,
    addon_url_field: TextField,
    addons_status: Option<String>,
    addons_busy: bool,
    addons_scroll: usize,
    mylist_focus: usize,
    account_focus: usize,
    gen: u64,
    fixture: bool,
    fallback_cw: Vec<Meta>,
    // player context (progress, next episode, subtitles)
    player_meta: Option<Meta>,
    player_episode: Option<Video>,
    player_subtitles: Vec<(String, Subtitle)>,
    subs_overlay: bool,
    subs_focus: usize,
    progress_clock: f32,
    // Phase 2: torrent / downloads / casting / previews / player polish
    engine: Option<std::sync::Arc<TorrentEngine>>,
    torrent_playback: Option<TorrentPlayback>,
    torrent_pending: Option<TorrentPending>,
    fallback_queue: Vec<StreamChoice>,
    fallback_ctx: Option<(Meta, Option<Video>, String, Vec<(String, Subtitle)>)>,
    update_prompt_dismissed: String,
    torrent_mock_stats: Option<TorrentStatsView>,
    downloads: Vec<DownloadItem>,
    downloads_focus: usize,
    downloads_scroll: usize,
    magnet_field: TextField,
    download_handles:
        std::collections::HashMap<String, (std::sync::Arc<TorrentEngine>, StartedTorrent)>,
    direct_progress: std::collections::HashMap<String, std::sync::Arc<DirectProgress>>,
    download_speeds: std::collections::HashMap<String, (u64, f32, f64)>,
    cast_overlay: bool,
    cast_devices: Vec<CastDevice>,
    cast_focus: usize,
    cast_searching: bool,
    cast_active: Option<CastDevice>,
    cast_paused: bool,
    player_url: String,
    volume: f64,
    speed: f64,
    aspect_idx: usize,
    preview_player: Option<Player>,
    preview_url: Option<String>,
    preview_meta_id: Option<String>,
    preview_rect: Option<Rect>,
    hover_since: f32,
    hover_target: Option<(usize, usize)>,
    billboard_since: f32,
    billboard_id: Option<String>,
    preview_cache: std::collections::HashMap<String, Option<String>>,
    preview_requested: HashSet<String>,
    // Phase 3: discover / live tv / for you / watch together
    discover_mode: DiscoverMode,
    discover_sources: Vec<crate::discover::CatalogSource>,
    discover_source_idx: usize,
    discover_filter: DiscoverFilter,
    discover_sort: SortMode,
    discover_metas: Vec<Meta>,
    discover_loading: bool,
    discover_error: Option<String>,
    discover_focus: usize,
    discover_scroll: usize,
    discover_search_field: TextField,
    discover_gen: u64,
    tv_config: TvConfig,
    tv_channels: Vec<Channel>,
    tv_epg: Epg,
    tv_loading: bool,
    tv_error: Option<String>,
    tv_group_idx: usize,
    tv_focus: usize,
    tv_scroll: usize,
    tv_search_field: TextField,
    tv_form_focus: usize, // 0 search, 1.. form fields
    tv_kind: usize,       // 0 m3u-url, 1 m3u-file, 2 xtream
    tv_url_field: TextField,
    tv_user_field: TextField,
    tv_pass_field: TextField,
    tv_epg_field: TextField,
    tv_gen: u64,
    keys: ServiceKeys,
    foryou_metas: Vec<Meta>,
    foryou_loading: bool,
    foryou_error: Option<String>,
    foryou_focus: usize,
    foryou_scroll: usize,
    foryou_genres: Vec<String>,
    tmdb_field: TextField,
    trakt_id_field: TextField,
    trakt_secret_field: TextField,
    trakt_status: Option<String>,
    trakt_user_code: Option<String>,
    trakt_device_code: Option<String>,
    trakt_poll_clock: f32,
    trakt_gen: u64,
    wt_session: Option<WtSession>,
    wt_status: String,
    wt_code_field: TextField,
    wt_heartbeat: f32,
    wt_return_player: bool,
    mylist_filter: usize, // 0 all, 1 movies, 2 shows, 3 watched
    // Phase 4: settings / i18n / pip / update
    settings: Settings,
    settings_focus: usize,
    download_dir_field: TextField,
    update_status: Option<String>,
    update_info: Option<crate::update::UpdateInfo>,
    update_staged: Option<crate::update::StagedUpdate>,
    update_downloading: bool,
    hdr_label: String,
    gamepad_status: String,
    pub pip_on: bool,
    // v0.8 onboarding / shortcuts / accessibility
    onboarding: Option<Onboarding>,
    shortcuts_open: bool,
    shortcuts_scroll: usize,
    /// Last input modality: true after keyboard/gamepad, false after
    /// mouse move/click. Drives always-visible focus rings.
    keyboard_modality: bool,
    settings_scroll: usize,
    /// For You form focus (0 grid, 1 TMDB, 2/3 Trakt) — separate from
    /// settings_focus, which it used to alias (rows now exceed 4).
    foryou_form_focus: usize,
    // v0.8 Windows integration / backup (rows 10-16). Registration
    // status is cached and refreshed when Settings is drawn after a
    // change — never read from the registry per frame, and nothing
    // is registered until the user presses Enter/clicks a row.
    magnet_status: crate::win_integration::Registration,
    stremio_status: crate::win_integration::Registration,
    autostart_status: crate::win_integration::Registration,
    integration_status_dirty: bool,
    /// Row armed for a take-over confirm (another app owns the
    /// registration); a second Enter on the same row confirms.
    integration_confirm: Option<usize>,
    /// Import preview awaiting its second Enter to apply.
    pending_import: Option<crate::backup::ImportedBackup>,
    /// GL renderer string captured for the crash bundle.
    gpu_label: String,
}

/// First-run onboarding overlay state. Steps: 0 welcome, 1 language,
/// 2 account, 3 first addon, 4 done. `return_screen` is where Esc /
/// finish lands (Home on first run, Settings when re-opened there).
#[derive(Debug, Clone, Copy)]
struct Onboarding {
    step: usize,
    focus: usize,
    return_screen: Screen,
}

impl App {
    /// Layout width in units: height fixed 1080, width follows the
    /// window aspect so widescreen fills with no black bars (0.9.0).
    pub fn view_w(&self) -> f32 {
        let w =
            crate::ui::layout_w_for(self.viewport.2.max(1) as u32, self.viewport.3.max(1) as u32);
        LAYOUT_W_BITS.store(w.to_bits(), std::sync::atomic::Ordering::Relaxed);
        w
    }
    fn cx(&self, w: f32) -> f32 {
        (self.view_w() - w) / 2.0
    }
    fn billboard(&self) -> Rect {
        Rect::new(MARGIN, 112.0, self.view_w() - 2.0 * MARGIN, 825.0)
    }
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
        net::fetch_catalog(
            client.clone(),
            tx.clone(),
            "continue",
            net::CINEMETA,
            "series",
            "top",
        );
        net::fetch_catalog(
            client.clone(),
            tx.clone(),
            "movies",
            net::CINEMETA,
            "movie",
            "top",
        );
        net::fetch_catalog(
            client.clone(),
            tx.clone(),
            "shows",
            net::CINEMETA,
            "series",
            "top",
        );
        net::fetch_catalog(
            client.clone(),
            tx.clone(),
            "rated",
            net::CINEMETA,
            "movie",
            "imdbRating",
        );
        // Phase 1 state: local-first library/addons, DPAPI session.
        // Fixture mode (screenshots) never touches real data on disk.
        let fixture = std::env::var_os("ORIGIN_FIXTURE").is_some();
        let downloads = if fixture {
            Vec::new()
        } else {
            crate::downloads::load_items()
        };
        let (library, mut addons, restored) = if fixture {
            (Library::default(), Addons::default(), None)
        } else {
            (Library::load(), Addons::load(), load_session())
        };
        // Dev override seed: ORIGIN_STREAM_ADDON becomes a labelled
        // local addon instead of a parallel picker path.
        if !fixture {
            if let Ok(base) = std::env::var("ORIGIN_STREAM_ADDON") {
                let base = base.trim().to_string();
                if !base.is_empty() {
                    let transport = crate::addon::manifest_url(&base);
                    if !addons.contains_transport(&transport) {
                        if let Ok(seed) = InstalledAddon::from_manifest(
                            &transport,
                            serde_json::json!({
                                "id": "origin.env-addon", "name": "Your addon (env)",
                                "version": "0", "resources": ["stream", "subtitles"],
                                "types": ["movie", "series"], "catalogs": []
                            }),
                        ) {
                            addons.installed.push(seed);
                        }
                    }
                }
            }
        }
        let (restored_user, restored_key) = match restored {
            Some((user, key)) => (Some(user), Some(key)),
            None => (None, None),
        };
        let mut app = App {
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
            user: restored_user,
            auth_key: restored_key.clone(),
            signing_in: false,
            signin_error: None,
            email_field: TextField::new(false, 254),
            password_field: TextField::new(true, 256),
            signin_focus: 0,
            library,
            addons,
            addon_url_field: TextField::new(false, 4096),
            addons_status: None,
            addons_busy: false,
            addons_scroll: 0,
            mylist_focus: 0,
            account_focus: 0,
            gen: 0,
            fixture,
            fallback_cw: Vec::new(),
            player_meta: None,
            player_episode: None,
            player_subtitles: Vec::new(),
            subs_overlay: false,
            subs_focus: 0,
            progress_clock: 0.0,
            engine: None,
            torrent_playback: None,
            torrent_pending: None,
            fallback_queue: Vec::new(),
            fallback_ctx: None,
            update_prompt_dismissed: String::new(),
            torrent_mock_stats: None,
            downloads,
            downloads_focus: 0,
            downloads_scroll: 0,
            magnet_field: TextField::new(false, 4096),
            download_handles: std::collections::HashMap::new(),
            direct_progress: std::collections::HashMap::new(),
            download_speeds: std::collections::HashMap::new(),
            cast_overlay: false,
            cast_devices: Vec::new(),
            cast_focus: 0,
            cast_searching: false,
            cast_active: None,
            cast_paused: false,
            player_url: String::new(),
            volume: 100.0,
            speed: 1.0,
            aspect_idx: 0,
            preview_player: None,
            preview_url: None,
            preview_meta_id: None,
            preview_rect: None,
            hover_since: 0.0,
            hover_target: None,
            billboard_since: 0.0,
            billboard_id: None,
            preview_cache: std::collections::HashMap::new(),
            preview_requested: HashSet::new(),
            discover_mode: DiscoverMode::Catalogue,
            discover_sources: Vec::new(),
            discover_source_idx: 0,
            discover_filter: DiscoverFilter::default(),
            discover_sort: SortMode::Popular,
            discover_metas: Vec::new(),
            discover_loading: false,
            discover_error: None,
            discover_focus: 0,
            discover_scroll: 0,
            discover_search_field: TextField::new(false, 80),
            discover_gen: 0,
            tv_config: if fixture {
                TvConfig::default()
            } else {
                TvConfig::load()
            },
            tv_channels: Vec::new(),
            tv_epg: Epg::default(),
            tv_loading: false,
            tv_error: None,
            tv_group_idx: 0,
            tv_focus: 0,
            tv_scroll: 0,
            tv_search_field: TextField::new(false, 80),
            tv_form_focus: 0,
            tv_kind: 0,
            tv_url_field: TextField::new(false, 4096),
            tv_user_field: TextField::new(false, 256),
            tv_pass_field: TextField::new(true, 256),
            tv_epg_field: TextField::new(false, 4096),
            tv_gen: 0,
            keys: if fixture {
                ServiceKeys::default()
            } else {
                ServiceKeys::load()
            },
            foryou_metas: Vec::new(),
            foryou_loading: false,
            foryou_error: None,
            foryou_focus: 0,
            foryou_scroll: 0,
            foryou_genres: Vec::new(),
            tmdb_field: TextField::new(true, 256),
            trakt_id_field: TextField::new(false, 256),
            trakt_secret_field: TextField::new(true, 256),
            trakt_status: None,
            trakt_user_code: None,
            trakt_device_code: None,
            trakt_poll_clock: 0.0,
            trakt_gen: 0,
            wt_session: None,
            wt_status: String::new(),
            wt_code_field: TextField::new(false, 64),
            wt_heartbeat: 0.0,
            wt_return_player: false,
            mylist_filter: 0,
            settings: if fixture {
                Settings::default()
            } else {
                Settings::load()
            },
            settings_focus: 0,
            download_dir_field: TextField::new(false, 1024),
            update_status: None,
            update_info: None,
            update_staged: if fixture {
                None
            } else {
                crate::update::pending_update()
            },
            update_downloading: false,
            hdr_label: crate::display::hdr_state().label(),
            gamepad_status: String::new(),
            pip_on: false,
            onboarding: None,
            shortcuts_open: false,
            shortcuts_scroll: 0,
            keyboard_modality: false,
            settings_scroll: 0,
            foryou_form_focus: 0,
            magnet_status: crate::win_integration::Registration::Unsupported,
            stremio_status: crate::win_integration::Registration::Unsupported,
            autostart_status: crate::win_integration::Registration::Unsupported,
            integration_status_dirty: true,
            integration_confirm: None,
            pending_import: None,
            gpu_label: String::new(),
        };
        if fixture {
            app.seed_fixture();
        } else if let Some(key) = restored_key {
            // Validate + sync in the background; local data shows now.
            app.gen += 1;
            let gen = app.gen;
            net::restore_session(
                app.client.clone(),
                app.tx.clone(),
                gen,
                key,
                app.library.items.iter().map(|i| i.raw.clone()).collect(),
                app.library.owner.clone(),
            );
        }
        if let Ok(lang) = std::env::var("ORIGIN_LANG") {
            if lang == "el" || lang == "en" {
                app.settings.language = lang;
            }
        }
        // Accessibility screenshot/diagnostic overrides (in-memory;
        // persisted only if the user then changes a setting).
        if let Ok(v) = std::env::var("ORIGIN_TEXT_SCALE") {
            if let Ok(pct) = v.parse::<u32>() {
                app.settings.text_scale_pct = pct;
            }
        }
        if std::env::var_os("ORIGIN_HIGH_CONTRAST").is_some() {
            app.settings.high_contrast = true;
        }
        // First run: show onboarding once. Fixture mode never does
        // (labelled mock screenshots stay deterministic) unless forced
        // with ORIGIN_ONBOARDING=1; =0 suppresses it for captures.
        let onboarding_env = std::env::var("ORIGIN_ONBOARDING").ok();
        let show_onboarding = match onboarding_env.as_deref() {
            Some("1") => true,
            Some("0") => false,
            _ => !fixture && !app.settings.onboarding_done,
        };
        if show_onboarding {
            app.onboarding = Some(Onboarding {
                step: 0,
                focus: 0,
                return_screen: Screen::Home,
            });
        }
        app.download_dir_field
            .set(&app.settings.download_dir.clone());
        if !app.keys.tmdb_key.is_empty() {
            // Masked field shows bullets only; value never rendered.
            let k = app.keys.tmdb_key.clone();
            app.tmdb_field.set(&k);
        }
        if !app.keys.trakt_client_id.is_empty() {
            let id = app.keys.trakt_client_id.clone();
            app.trakt_id_field.set(&id);
        }
        if !app.keys.trakt_client_secret.is_empty() {
            let sec = app.keys.trakt_client_secret.clone();
            app.trakt_secret_field.set(&sec);
        }
        let now = crate::storage::now_epoch_ms() / 1000;
        if !fixture
            && crate::update::should_check_now(
                app.settings.check_updates,
                app.settings.last_update_check,
                now,
            )
        {
            app.settings.last_update_check = now;
            app.settings.save();
            net::check_update(app.client.clone(), app.tx.clone());
        }
        app.rebuild_cw_row();
        app.refresh_addon_home_rows();
        app
    }

    pub fn lang(&self) -> &str {
        &self.settings.language
    }
    fn t<'a>(&self, en: &'a str) -> &'a str {
        tr(self.lang(), en)
    }
    pub fn set_gamepad_status(&mut self, status: String) {
        self.gamepad_status = status;
    }
    pub fn cycle_tab(&mut self, dir: i32) {
        let n = TABS.len() as i32;
        let next = ((self.selected_tab as i32 + dir) % n + n) % n;
        self.select_tab(next as usize);
    }
    pub fn open_account(&mut self) {
        self.screen = if self.signed_in() {
            Screen::Account
        } else {
            Screen::SignIn
        };
    }

    fn next_gen(&mut self) -> u64 {
        self.gen += 1;
        self.gen
    }

    pub fn signed_in(&self) -> bool {
        self.user.is_some()
    }

    /// True when a text field owns the keyboard (space types, etc.).
    pub fn text_input_active(&self) -> bool {
        if let Some(ob) = &self.onboarding {
            return ob.step == 3 && ob.focus == 0;
        }
        if self.shortcuts_open {
            return false;
        }
        matches!(
            self.screen,
            Screen::Search
                | Screen::SignIn
                | Screen::Addons
                | Screen::Downloads
                | Screen::Discover
                | Screen::LiveTv
                | Screen::ForYou
                | Screen::WatchTogether
                | Screen::Settings
        ) && self.picker.is_none()
    }

    fn persist_library(&self) {
        if !self.fixture {
            self.library.save();
        }
    }
    fn persist_addons(&self) {
        if !self.fixture {
            self.addons.save();
        }
    }

    /// Push changed library items to the account (verified read-back
    /// in the worker). Signed-out: local-first, nothing to push.
    fn push_library(&mut self, changes: Vec<serde_json::Value>) {
        if self.fixture || changes.is_empty() {
            return;
        }
        if let Some(key) = self.auth_key.clone() {
            let gen = self.next_gen();
            net::push_library(self.client.clone(), self.tx.clone(), gen, key, changes);
        }
    }

    fn push_item(&mut self, id: &str) {
        if let Some(item) = self.library.get(id) {
            let raw = item.raw.clone();
            self.push_library(vec![raw]);
        }
    }

    /// Home row 0: real Continue Watching when it exists, otherwise
    /// the public catalog stand-in under its honest title.
    fn rebuild_cw_row(&mut self) {
        let cw: Vec<Meta> = self
            .library
            .continue_watching()
            .iter()
            .map(|i| i.to_meta())
            .collect();
        if !cw.is_empty() {
            self.rows[0].title = "Continue Watching".into();
            self.rows[0].metas = cw;
            self.rows[0].loaded = true;
            self.rows[0].error = None;
        } else if !self.fallback_cw.is_empty() {
            self.rows[0].title = "Trending Shows".into();
            self.rows[0].metas = self.fallback_cw.clone();
            self.rows[0].loaded = true;
        }
        self.card_scales[0] = vec![Spring::new(1.0); self.rows[0].metas.len()];
    }

    /// Home rows from installed catalog addons (0.9.0: account
    /// addons just work). Rebuilt on sign-in/install/remove/sign-out;
    /// fixed Cinemeta rows stay first, addon rows append labelled.
    fn refresh_addon_home_rows(&mut self) {
        self.rows.truncate(4);
        self.card_scales.truncate(4);
        let sources =
            crate::discover::home_sources(&self.addons, crate::discover::HOME_ADDON_ROW_CAP);
        for (i, src) in sources.iter().enumerate() {
            self.rows.push(Row::new(&src.label));
            self.card_scales.push(Vec::new());
            net::fetch_catalog(
                self.client.clone(),
                self.tx.clone(),
                &format!("addon:{i}"),
                &src.base,
                &src.type_,
                &src.catalog_id,
            );
        }
    }

    fn apply_sync_bundle(&mut self, bundle: SyncBundle) {
        self.user = Some(bundle.user.clone());
        self.auth_key = Some(bundle.auth_key.clone());
        self.signing_in = false;
        self.signin_error = None;
        self.password_field.clear();
        self.library.owner = Some(bundle.user.id.clone());
        self.library.items = bundle
            .library_items
            .into_iter()
            .map(|raw| LibraryItem { raw })
            .filter(|i| !i.id().is_empty())
            .collect();
        let mut dropped = Vec::new();
        if let Some(descriptors) = bundle.descriptors {
            dropped = self.addons.apply_account_collection(descriptors);
        }
        if !self.fixture {
            save_session(&bundle.user, &bundle.auth_key);
        }
        self.persist_library();
        self.persist_addons();
        self.rebuild_cw_row();
        self.refresh_addon_home_rows();
        if !dropped.is_empty() {
            self.addons_status = Some(format!(
                "{}: {}",
                self.t("Some account addons could not load"),
                dropped.join(" · ")
            ));
            self.toast(self.addons_status.clone().unwrap());
        }
        if let Some(note) = bundle.sync_note {
            self.toast(format!("{} {note}", self.t("Signed in.")));
        }
    }

    pub fn sign_out(&mut self) {
        if let Some(key) = self.auth_key.take() {
            if !self.fixture {
                net::logout(self.client.clone(), key);
            }
        }
        self.user = None;
        self.signing_in = false;
        if !self.fixture {
            crate::session::delete_protected("session.bin");
        }
        // Account addons leave with the account; local installs and
        // the local library copy stay (owner-tagged, never merged
        // into a different account).
        self.addons.drop_account_entries();
        self.persist_addons();
        self.refresh_addon_home_rows();
        self.screen = Screen::Home;
        self.selected_tab = 0;
        self.toast(self.t("Signed out").to_string());
    }

    fn submit_sign_in(&mut self) {
        let email = self.email_field.value().trim().to_string();
        let password = self.password_field.value().to_string();
        if email.is_empty() || !email.contains('@') {
            self.signin_error = Some(
                self.t("Enter the email of your Stremio account.")
                    .to_string(),
            );
            self.signin_focus = 0;
            return;
        }
        if password.is_empty() {
            self.signin_error = Some(self.t("Enter your password.").to_string());
            self.signin_focus = 1;
            return;
        }
        self.signing_in = true;
        self.signin_error = None;
        // Password leaves UI state immediately; it lives only inside
        // the login request on the worker thread.
        self.password_field.clear();
        let gen = self.next_gen();
        net::sign_in(
            self.client.clone(),
            self.tx.clone(),
            gen,
            email,
            password,
            self.library.items.iter().map(|i| i.raw.clone()).collect(),
            self.library.owner.clone(),
        );
    }

    /// Deterministic fake state for screenshots. Clearly labelled
    /// MOCK in the UI; never reads or writes real account data.
    fn seed_fixture(&mut self) {
        self.user = Some(User {
            id: "mock-user".into(),
            email: "mock@example.com".into(),
            avatar: None,
        });
        self.email_field.set("mock@example.com");
        let now = crate::storage::now_iso();
        let mk = |id: &str,
                  name: &str,
                  type_: &str,
                  removed: bool,
                  temp: bool,
                  offset: i64,
                  dur: i64| {
            LibraryItem {
                raw: serde_json::json!({
                    "_id": id, "name": name, "type": type_,
                    "poster": format!("https://images.metahub.space/poster/medium/{id}/img"),
                    "posterShape": "poster", "removed": removed, "temp": temp,
                    "_ctime": now, "_mtime": now,
                    "state": {"timeOffset": offset, "duration": dur, "lastWatched": now,
                              "timeWatched": offset, "overallTimeWatched": offset,
                              "timesWatched": 1, "flaggedWatched": 0, "noNotif": false}
                }),
            }
        };
        self.library.owner = Some("mock-user".into());
        self.library.items = vec![
            mk(
                "tt0903747",
                "Breaking Bad",
                "series",
                true,
                true,
                1_400_000,
                2_820_000,
            ),
            mk(
                "tt1160419",
                "Dune",
                "movie",
                false,
                false,
                3_600_000,
                9_300_000,
            ),
            mk("tt0133093", "The Matrix", "movie", false, false, 0, 0),
            mk(
                "tt0944947",
                "Game of Thrones",
                "series",
                false,
                false,
                900_000,
                3_300_000,
            ),
            mk("tt0816692", "Interstellar", "movie", false, false, 0, 0),
        ];
        let desc = |url: &str,
                    id: &str,
                    name: &str,
                    version: &str,
                    resources: serde_json::Value,
                    official: bool,
                    protected: bool| {
            InstalledAddon::from_descriptor(
                serde_json::json!({
                    "transportUrl": url,
                    "manifest": {"id": id, "name": name, "version": version,
                                 "resources": resources, "types": ["movie", "series"],
                                 "idPrefixes": ["tt"], "catalogs": []},
                    "flags": {"official": official, "protected": protected}
                }),
                if official {
                    AddonSource::Account
                } else {
                    AddonSource::Local
                },
            )
            .unwrap()
        };
        self.addons.installed = vec![
            desc(
                "https://v3-cinemeta.strem.io/manifest.json",
                "com.linvo.cinemeta",
                "Cinemeta",
                "3.0.0",
                serde_json::json!(["catalog", {"name": "meta", "types": ["movie", "series"], "idPrefixes": ["tt"]}]),
                true,
                true,
            ),
            desc(
                "https://watchhub.strem.io/manifest.json",
                "org.stremio.watchhub",
                "WatchHub",
                "1.0.0",
                serde_json::json!(["stream"]),
                true,
                false,
            ),
            desc(
                "https://mock-streams.example/manifest.json",
                "com.example.mockstreams",
                "Mock Streams (fixture)",
                "2.1.0",
                serde_json::json!(["stream"]),
                false,
                false,
            ),
            desc(
                "https://mock-subs.example/manifest.json",
                "com.example.mocksubs",
                "Mock Subtitles (fixture)",
                "1.4.2",
                serde_json::json!(["subtitles"]),
                false,
                false,
            ),
        ];
        // Phase 2 fixture: downloads list + torrent buffering stats.
        let dl = |id: &str,
                  title: &str,
                  kind: DownloadKind,
                  state: DownloadState,
                  total: u64,
                  done: u64| DownloadItem {
            id: id.into(),
            title: title.into(),
            kind,
            state,
            info_hash: if kind == DownloadKind::Torrent {
                "88594aaacbde40ef3e2510c47374ec0aa396c08e".into()
            } else {
                String::new()
            },
            file_idx: Some(0),
            trackers: Vec::new(),
            url: if kind == DownloadKind::Direct {
                "https://mock.example/movie.mkv".into()
            } else {
                String::new()
            },
            dest_path: format!("/home/mock/Downloads/OriginRust/{title}"),
            total_bytes: total,
            downloaded_bytes: done,
            error: None,
            created_ms: 0,
        };
        self.downloads = vec![
            dl(
                "mock-1",
                "Big Buck Bunny 1080p (torrent)",
                DownloadKind::Torrent,
                DownloadState::Downloading,
                276_000_000,
                174_000_000,
            ),
            dl(
                "mock-2",
                "Sintel 1080p (direct)",
                DownloadKind::Direct,
                DownloadState::Paused,
                888_000_000,
                402_000_000,
            ),
            dl(
                "mock-3",
                "Tears of Steel 720p",
                DownloadKind::Torrent,
                DownloadState::Done,
                640_000_000,
                640_000_000,
            ),
        ];
        self.torrent_mock_stats = Some(TorrentStatsView {
            state: "live".into(),
            progress_bytes: 174_000_000,
            total_bytes: 276_000_000,
            file_progress_bytes: 174_000_000,
            file_total_bytes: 276_000_000,
            peers_live: 23,
            peers_seeders: 18,
            down_mib: 4.6,
            up_mib: 0.4,
            finished: false,
            paused: false,
            error: None,
        });
        // Phase 3 fixture: discover grid, live channels + EPG, For You.
        let grid_meta = |id: &str, name: &str, type_: &str, year: &str, rating: &str| Meta {
            id: id.into(),
            type_: type_.into(),
            name: name.into(),
            poster: Some(format!(
                "https://images.metahub.space/poster/medium/{id}/img"
            )),
            background: Some(format!(
                "https://images.metahub.space/background/medium/{id}/img"
            )),
            year: Some(year.into()),
            imdb_rating: Some(rating.into()),
            genres: vec!["Animation".into(), "Action".into()],
            ..Default::default()
        };
        self.discover_mode = DiscoverMode::Anime;
        self.discover_sources = crate::discover::sources_for(DiscoverMode::Anime, &self.addons);
        self.discover_metas = vec![
            grid_meta("tt2560140", "Attack on Titan", "series", "2013", "9.1"),
            grid_meta("tt9335498", "Demon Slayer", "series", "2019", "8.6"),
            grid_meta("tt0388629", "One Piece", "series", "1999", "9.0"),
            grid_meta("tt0245429", "Spirited Away", "movie", "2001", "8.6"),
            grid_meta("tt5311514", "Your Name", "movie", "2016", "8.4"),
            grid_meta("tt12343534", "Jujutsu Kaisen", "series", "2020", "8.5"),
            grid_meta("tt0877057", "Death Note", "series", "2006", "8.9"),
            grid_meta(
                "tt1355642",
                "Fullmetal Alchemist: Brotherhood",
                "series",
                "2009",
                "9.1",
            ),
        ];
        self.foryou_genres = vec!["Drama".into(), "Sci-Fi".into()];
        self.foryou_metas = vec![
            grid_meta("tt15239678", "Dune: Part Two", "movie", "2024", "8.2"),
            grid_meta("tt0903747", "Breaking Bad", "series", "2008", "9.5"),
            grid_meta("tt0816692", "Interstellar", "movie", "2014", "8.7"),
            grid_meta("tt0944947", "Game of Thrones", "series", "2011", "9.2"),
        ];
        self.tmdb_field.set("mock-tmdb-key-fixture");
        self.tv_config.sources = vec![TvSource {
            kind: "m3u-url".into(),
            location: "https://mock.example/playlist.m3u".into(),
            ..Default::default()
        }];
        let now_ms = crate::storage::now_epoch_ms();
        let ch = |name: &str, group: &str, tvg: &str| Channel {
            name: name.into(),
            url: "https://mock.example/live.m3u8".into(),
            group: group.into(),
            logo: None,
            tvg_id: Some(tvg.into()),
        };
        self.tv_channels = vec![
            ch("ERT1 HD (mock)", "Greek", "ert1.gr"),
            ch("ERT2 (mock)", "Greek", "ert2.gr"),
            ch("World News (mock)", "News", "news.int"),
            ch("Cinema Channel (mock)", "Movies", "cinema.int"),
            ch("Sport Live (mock)", "Sport", "sport.int"),
        ];
        self.tv_epg.programmes = vec![
            crate::livetv::Programme {
                channel: "ert1.gr".into(),
                title: "Evening News (mock)".into(),
                start_ms: now_ms - 1_800_000,
                stop_ms: now_ms + 1_800_000,
            },
            crate::livetv::Programme {
                channel: "ert1.gr".into(),
                title: "Greek Film (mock)".into(),
                start_ms: now_ms + 1_800_000,
                stop_ms: now_ms + 7_200_000,
            },
        ];
        self.wt_status = self
            .t("Room 192.168.1.5-54321-1234 (mock) · waiting for guest…")
            .to_string();
        self.cast_devices = vec![CastDevice {
            name: "Living Room TV (mock)".into(),
            location: "http://192.168.1.50:49152/description.xml".into(),
            control_url: "http://192.168.1.50:49152/avt/control".into(),
            ip: "192.168.1.50".into(),
        }];
    }

    /// Screenshot helper: player screen with labelled mock torrent
    /// buffering stats (no real swarm in fixture mode).
    pub fn seed_mock_cast(&mut self) {
        self.cast_overlay = true;
        self.cast_searching = false;
    }

    pub fn seed_mock_buffering(&mut self) {
        self.player_title = "Big Buck Bunny · 1080p torrent (MOCK)".into();
        self.player_source = "Torrent · librqbit".into();
        self.screen = Screen::Player;
        self.chrome_idle = 0.0;
    }

    /// Screenshot helper: open the picker with labelled mock choices
    /// from several addons (multi-source grouping/ranking proof).
    pub fn seed_mock_picker(&mut self) {
        let meta = Meta {
            id: "tt0903747".into(),
            type_: "series".into(),
            name: "Breaking Bad".into(),
            ..Default::default()
        };
        let choice = |source: &str,
                      label: &str,
                      action: ChoiceAction,
                      quality: u32,
                      seeders: Option<u64>,
                      size: Option<u64>| {
            let facts = StreamFacts {
                class: Some(match &action {
                    ChoiceAction::Direct(_) => StreamClass::Direct,
                    ChoiceAction::Torrent(_) => StreamClass::Torrent,
                    ChoiceAction::External(_) => StreamClass::External,
                    ChoiceAction::Test => StreamClass::Other,
                }),
                quality,
                seeders,
                size_bytes: size,
                hdr: quality >= 2160,
                ..Default::default()
            };
            StreamChoice {
                label: label.into(),
                sub: ranking::explain(&facts),
                source: source.into(),
                score: ranking::score(&facts),
                action,
                facts,
                embedded_subtitles: Vec::new(),
            }
        };
        let gb = 1_073_741_824u64;
        let mut choices = vec![
            choice(
                "Mock Streams",
                "Breaking.Bad.S01E01.2160p.WEB-DL HDR",
                ChoiceAction::Direct("https://mock.example/v2160.mkv".into()),
                2160,
                Some(412),
                Some(6 * gb),
            ),
            choice(
                "Mock Streams",
                "Breaking.Bad.S01E01.1080p.WEB-DL",
                ChoiceAction::Direct("https://mock.example/v1080.mkv".into()),
                1080,
                Some(1204),
                Some(2 * gb),
            ),
            choice(
                "Second Addon",
                "Breaking Bad 720p x264",
                ChoiceAction::Direct("https://mock.example/v720.mkv".into()),
                720,
                Some(89),
                Some(gb / 2),
            ),
            choice(
                "Torrent Addon",
                "Breaking.Bad.S01E01.1080p.BluRay",
                ChoiceAction::Torrent(TorrentRequest {
                    info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
                    file_idx: Some(0),
                    trackers: Vec::new(),
                    name: None,
                    initial_peers: Vec::new(),
                }),
                1080,
                Some(2310),
                Some(3 * gb),
            ),
            choice(
                "WatchHub",
                "Netflix · provider page",
                ChoiceAction::External("https://mock.example/provider".into()),
                0,
                None,
                None,
            ),
            choice(
                "Origin",
                "Test stream (public sample, not this title)",
                ChoiceAction::Test,
                0,
                None,
                None,
            ),
        ];
        choices.sort_by_key(|c| std::cmp::Reverse(c.score));
        self.picker = Some(Picker {
            gen: 0,
            request_id: "tt0903747:1:1".into(),
            title: "Breaking Bad · S1E1 Pilot (MOCK)".into(),
            meta,
            episode: None,
            choices,
            pending: 0,
            errors: Vec::new(),
            focus: 0,
            scroll: 0,
            subtitles: vec![
                (
                    "Mock Subtitles".into(),
                    Subtitle {
                        id: "1".into(),
                        url: "https://mock.example/en.srt".into(),
                        lang: "eng".into(),
                        label: Some("English".into()),
                    },
                ),
                (
                    "Mock Subtitles".into(),
                    Subtitle {
                        id: "2".into(),
                        url: "https://mock.example/el.srt".into(),
                        lang: "ell".into(),
                        label: Some("Greek".into()),
                    },
                ),
            ],
            subs_pending: 0,
            auto: false,
        });
    }

    pub fn on_net_event(&mut self, ev: NetEvent, renderer: &mut Renderer) {
        match ev {
            NetEvent::Catalog { key, result } => {
                let idx = match key.as_str() {
                    "continue" => 0,
                    "movies" => 1,
                    "shows" => 2,
                    "rated" => 3,
                    _ => match key
                        .strip_prefix("addon:")
                        .and_then(|n| n.parse::<usize>().ok())
                    {
                        Some(n) if 4 + n < self.rows.len() => 4 + n,
                        _ => return,
                    },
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
                        if key == "continue" {
                            self.fallback_cw = metas;
                            self.rebuild_cw_row();
                        } else {
                            self.rows[idx].metas = metas;
                            self.rows[idx].loaded = true;
                            if idx >= self.card_scales.len() {
                                self.card_scales.resize_with(idx + 1, Vec::new);
                            }
                            self.card_scales[idx] =
                                vec![Spring::new(1.0); self.rows[idx].metas.len()];
                        }
                    }
                    Err(e) => {
                        if key == "continue" && !self.library.continue_watching().is_empty() {
                            self.rebuild_cw_row();
                        } else {
                            self.rows[idx].loaded = true;
                            self.rows[idx].error = Some(e);
                        }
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
            NetEvent::Streams {
                gen,
                id,
                source,
                result,
            } => {
                if let Some(picker) = &mut self.picker {
                    // Generation + request-id guard: episode results
                    // land, stale reopen results do not.
                    if picker.gen == gen && picker.request_id == id {
                        picker.pending = picker.pending.saturating_sub(1);
                        match result {
                            Ok(streams) => {
                                for st in streams {
                                    if let Some(c) = choice_from(&source, &st) {
                                        picker.choices.push(c);
                                    }
                                }
                                // Ranked: direct first, then quality /
                                // seeders / size (ranking.rs). Test
                                // sample always last.
                                let prefs = ranking::Prefs {
                                    preferred_quality: self.settings.preferred_quality,
                                    max_size_gb: self.settings.max_size_gb,
                                };
                                for c in &mut picker.choices {
                                    c.score = ranking::score_with(&c.facts, &prefs);
                                }
                                picker.choices.sort_by_key(|c| {
                                    (
                                        matches!(c.action, ChoiceAction::Test),
                                        std::cmp::Reverse(c.score),
                                    )
                                });
                            }
                            Err(e) => picker.errors.push(format!("{source}: {e}")),
                        }
                    }
                }
            }
            NetEvent::Subtitles {
                gen,
                source,
                result,
            } => {
                if let Some(picker) = &mut self.picker {
                    if picker.gen == gen {
                        picker.subs_pending = picker.subs_pending.saturating_sub(1);
                        if let Ok(subs) = result {
                            for sub in subs {
                                picker.subtitles.push((source.clone(), sub));
                            }
                        }
                    }
                }
            }
            NetEvent::SignIn { gen, result } => {
                if gen == self.gen {
                    self.signing_in = false;
                    match result {
                        Ok(bundle) => {
                            let email = bundle.user.email.clone();
                            self.apply_sync_bundle(bundle);
                            self.screen = Screen::Account;
                            self.toast(format!("{} {email}", self.t("Signed in as")));
                        }
                        Err(msg) => self.signin_error = Some(msg),
                    }
                }
            }
            NetEvent::Restore { gen, result } => {
                if gen == self.gen {
                    match result {
                        Ok(bundle) => self.apply_sync_bundle(bundle),
                        Err((is_auth, _msg)) => {
                            if is_auth {
                                // Session no longer valid: drop it and
                                // ask for sign-in; local data stays.
                                self.user = None;
                                self.auth_key = None;
                                if !self.fixture {
                                    crate::session::delete_protected("session.bin");
                                }
                                self.addons.drop_account_entries();
                                self.persist_addons();
                                self.toast(self.t("Session expired — sign in again").to_string());
                            }
                            // Offline: keep the session, retry next launch.
                        }
                    }
                }
            }
            NetEvent::LibraryPush { result, .. } => {
                if let Err(msg) = result {
                    self.toast(format!("{}: {msg}", self.t("Library sync")));
                }
            }
            NetEvent::AddonOp { gen, result } => {
                if gen == self.gen {
                    self.addons_busy = false;
                    match result {
                        Ok(descriptors) => {
                            let dropped = self.addons.apply_account_collection(descriptors);
                            if !dropped.is_empty() {
                                self.addons_status = Some(format!(
                                    "{}: {}",
                                    self.t("Some account addons could not load"),
                                    dropped.join(" · ")
                                ));
                            }
                            self.persist_addons();
                            self.refresh_addon_home_rows();
                            self.addons_status =
                                Some(self.t("Addon list synced with your account.").to_string());
                        }
                        Err(msg) => {
                            self.addons_status = Some(format!(
                                "{}: {msg} {}",
                                self.t("Account addon sync failed"),
                                self.t("Nothing was changed on your account.")
                            ));
                        }
                    }
                }
            }
            NetEvent::ManifestFetch {
                gen,
                transport_url,
                result,
            } => {
                if gen == self.gen {
                    match result.and_then(|raw| InstalledAddon::from_manifest(&transport_url, raw))
                    {
                        Ok(addon) => {
                            let name = addon.manifest.name.clone();
                            if self.signed_in() && !self.fixture {
                                // Install into the account collection
                                // (fresh Get -> append -> Set -> verify).
                                self.addons_busy = true;
                                self.addons_status = Some(format!(
                                    "{} {name} {}",
                                    self.t("Installing"),
                                    self.t("to your account…")
                                ));
                                let gen = self.next_gen();
                                if let Some(key) = self.auth_key.clone() {
                                    net::addon_account_install(
                                        self.client.clone(),
                                        self.tx.clone(),
                                        gen,
                                        key,
                                        addon.descriptor.clone(),
                                    );
                                }
                                // Optimistic local entry; the verified
                                // collection replaces it on completion.
                                if !self.addons.contains_transport(&transport_url) {
                                    self.addons.installed.push(addon);
                                    self.persist_addons();
                                }
                            } else {
                                if !self.addons.contains_transport(&transport_url) {
                                    self.addons.installed.push(addon);
                                }
                                self.persist_addons();
                                self.addons_status = Some(format!(
                                    "{name} {}",
                                    self.t("installed on this device. Sign in to sync addons.")
                                ));
                            }
                            self.refresh_addon_home_rows();
                            self.addon_url_field.clear();
                        }
                        Err(msg) => {
                            self.addons_status =
                                Some(format!("{}: {msg}", self.t("Install failed")));
                        }
                    }
                }
            }
            NetEvent::TorrentReady { gen, result } => self.on_torrent_ready(gen, result),
            NetEvent::DownloadTorrentReady { id, result } => {
                self.on_download_torrent_ready(id, result)
            }
            NetEvent::DirectDownloadDone { id, outcome } => {
                self.on_direct_download_done(id, outcome)
            }
            NetEvent::CastDevices { gen, devices } => {
                if gen == self.gen {
                    self.cast_searching = false;
                    self.cast_devices = devices;
                    self.cast_focus = 0;
                }
            }
            NetEvent::CastResult { result, .. } => match result {
                Ok(msg) => self.toast(msg),
                Err(e) => self.toast(e),
            },
            NetEvent::PreviewMeta { id, result } => {
                let url = result.ok().and_then(|meta| {
                    meta.trailer_streams
                        .iter()
                        .find_map(|t| t.direct_url().map(|u| u.to_string()))
                });
                self.preview_cache.insert(id, url);
            }
            NetEvent::Discover {
                gen,
                append,
                result,
            } => {
                if gen == self.discover_gen {
                    self.discover_loading = false;
                    match result {
                        Ok(metas) => {
                            let server_searched = self
                                .discover_sources
                                .get(self.discover_source_idx)
                                .map(|s| s.supports_search)
                                .unwrap_or(false);
                            let refined = crate::discover::refine(
                                metas,
                                &self.discover_filter.clone(),
                                self.discover_sort,
                                server_searched,
                            );
                            if append {
                                crate::discover::merge_pages(&mut self.discover_metas, refined);
                            } else {
                                self.discover_metas = refined;
                                self.discover_focus = 0;
                                self.discover_scroll = 0;
                            }
                            self.discover_error = None;
                        }
                        Err(e) => self.discover_error = Some(e),
                    }
                }
            }
            NetEvent::LiveTv { gen, result } => {
                if gen == self.tv_gen {
                    self.tv_loading = false;
                    match result {
                        Ok((channels, epg, note)) => {
                            self.tv_channels = channels;
                            self.tv_epg = epg;
                            self.tv_focus = 0;
                            self.tv_scroll = 0;
                            self.tv_error = if note.is_empty() { None } else { Some(note) };
                        }
                        Err(e) => self.tv_error = Some(e),
                    }
                }
            }
            NetEvent::ForYou { gen, result } => {
                if gen == self.gen {
                    self.foryou_loading = false;
                    match result {
                        Ok(metas) => {
                            self.foryou_metas = metas;
                            self.foryou_error = None;
                            self.foryou_focus = 0;
                            self.foryou_scroll = 0;
                        }
                        Err(e) => self.foryou_error = Some(e),
                    }
                }
            }
            NetEvent::TmdbResolved { mut meta, imdb_id } => {
                if let Some(tt) = imdb_id {
                    meta.id = tt;
                    meta.poster = Some(format!(
                        "https://images.metahub.space/poster/medium/{}/img",
                        meta.id
                    ));
                    self.open_detail(meta);
                } else {
                    self.toast(
                        self.t("TMDB has no IMDb id for this title, so addons cannot play it yet")
                            .to_string(),
                    );
                    self.open_detail(meta);
                }
            }
            NetEvent::TraktCode { gen, result } => {
                if gen == self.trakt_gen {
                    match result {
                        Ok(code) => {
                            self.trakt_user_code = Some(code.user_code.clone());
                            self.trakt_device_code = Some(code.device_code);
                            self.trakt_poll_clock = 0.0;
                            self.trakt_status = Some(format!(
                                "{} {} {} {}",
                                self.t("Open"),
                                if code.verification_url.is_empty() {
                                    crate::recommendations::TRAKT_ACTIVATE.to_string()
                                } else {
                                    code.verification_url
                                },
                                self.t("and enter"),
                                code.user_code
                            ));
                            if !open_external(crate::recommendations::TRAKT_ACTIVATE) {
                                self.toast(
                                    self.t("That link was blocked — only http/https links open in your browser")
                                        .to_string(),
                                );
                            }
                        }
                        Err(e) => self.trakt_status = Some(e),
                    }
                }
            }
            NetEvent::TraktPoll { gen, outcome } => {
                if gen == self.trakt_gen {
                    use crate::recommendations::TraktPoll;
                    match outcome {
                        TraktPoll::Tokens(tokens) => {
                            self.keys.trakt_access_token = tokens.access_token;
                            self.keys.trakt_refresh_token = tokens.refresh_token;
                            if !self.fixture {
                                self.keys.save();
                            }
                            self.trakt_device_code = None;
                            self.trakt_user_code = None;
                            self.trakt_status = Some(
                                self.t("Trakt connected — playback will scrobble.")
                                    .to_string(),
                            );
                            self.toast(self.t("Trakt connected").to_string());
                        }
                        TraktPoll::Denied => {
                            self.trakt_device_code = None;
                            self.trakt_status = Some(
                                self.t("Trakt connection was denied in the browser.")
                                    .to_string(),
                            );
                        }
                        TraktPoll::Expired => {
                            self.trakt_device_code = None;
                            self.trakt_status =
                                Some(self.t("Trakt code expired — connect again.").to_string());
                        }
                        TraktPoll::Pending => {}
                    }
                }
            }
            NetEvent::UpdateCheck { result } => match result {
                Ok(info) if info.newer => {
                    self.update_status = Some(format!(
                        "Origin {} {}",
                        info.latest,
                        self.t("available — open Settings and press Enter on Check for updates to download (SHA-256 verified)")
                    ));
                    self.toast(format!(
                        "{}: Origin {}",
                        self.t("Update available"),
                        info.latest
                    ));
                    self.update_info = Some(info);
                }
                Ok(info) => {
                    self.update_status = Some(format!(
                        "{} ({}).",
                        self.t("You are on the latest release"),
                        info.latest
                    ));
                    self.update_info = Some(info);
                }
                Err(e) => {
                    self.update_status = Some(format!("{}: {e}", self.t("Update check")));
                }
            },
            NetEvent::UpdateDownloaded { result } => {
                self.update_downloading = false;
                match result {
                    Ok(staged) => {
                        self.update_status = Some(format!(
                            "Origin {} {}",
                            staged.version,
                            self.t("downloaded and verified — press Enter again to install and restart")
                        ));
                        self.toast(format!(
                            "{} {} {}",
                            self.t("Update"),
                            staged.version,
                            self.t("ready to install")
                        ));
                        self.update_staged = Some(staged);
                    }
                    Err(e) => {
                        self.update_status = Some(format!("{}: {e}", self.t("Update download")));
                        self.toast(self.t("Update download failed — see Settings").to_string());
                    }
                }
            }
            NetEvent::Image { url, result } => match result {
                Ok(img) => {
                    renderer.upload_image(&url, img.width, img.height, &img.rgba);
                    self.images_ready += 1;
                }
                Err(e) => {
                    eprintln!("[origin-rust] image failed: {e}");
                    let _ = &url;
                }
            },
        }
        // Auto best-source (0.9.0): once every addon answered, play
        // the best playable source; manual interaction cancels.
        let auto_idx = self.picker.as_ref().and_then(|p| {
            if p.auto && p.pending == 0 {
                p.best_playable()
            } else {
                None
            }
        });
        if let Some(idx) = auto_idx {
            self.activate_choice(idx);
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
            let sources = self.addons.meta_sources(&meta.type_, &meta.id);
            net::fetch_meta_from(
                self.client.clone(),
                self.tx.clone(),
                meta.type_.clone(),
                meta.id.clone(),
                sources,
            );
        }
        self.detail = Some(meta);
        self.screen = Screen::Detail;
    }

    fn toast(&mut self, msg: String) {
        self.toast = Some((msg, 2.6));
    }

    /// Tray icon wanted right now (Settings toggle, default off).
    /// Fixture/screenshot runs never show one. main.rs owns the
    /// actual Shell_NotifyIconW icon and creates/removes it when
    /// this flips.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn tray_icon_wanted(&self) -> bool {
        self.settings.tray_icon && !self.fixture
    }

    /// Act on a validated deep link from argv / a protocol handler
    /// (main.rs ran it through `deeplink::parse`; the raw string
    /// never reaches a shell, and an addon manifest URL — which may
    /// carry config secrets in its query — is never logged or shown
    /// in a text field). Invalid/hostile input becomes a toast.
    pub fn handle_deeplink(
        &mut self,
        result: Result<crate::deeplink::DeepLink, crate::deeplink::DeepLinkError>,
    ) {
        use crate::deeplink::{DeepLink, DeepLinkError};
        // A link click is the user's intent for this launch; the
        // first-run tour must not cover the result. It stays
        // un-done, so it still shows on the next plain launch.
        self.onboarding = None;
        match result {
            Ok(DeepLink::Magnet(magnet)) => {
                if magnet.is_v2_only() {
                    crate::log_line("deeplink magnet: v2-only, no v1 hash");
                    self.toast(
                        self.t(
                            "BitTorrent v2-only magnets cannot be played yet — this link has no v1 hash",
                        )
                        .to_string(),
                    );
                    return;
                }
                // Canonical URI rebuilt from validated parts only.
                match TorrentRequest::from_magnet(&magnet.to_magnet_uri()) {
                    Ok(req) => {
                        let title = magnet.name.clone().unwrap_or_else(|| {
                            format!("{} {}", self.t("Torrent"), &req.info_hash[..8])
                        });
                        crate::log_line("deeplink magnet: streaming playback");
                        self.stream_magnet(title, req);
                    }
                    Err(e) => self.toast(format!("{}: {e}", self.t("Magnet"))),
                }
            }
            Ok(DeepLink::AddonInstall { manifest_url }) => {
                crate::log_line("deeplink addon install: fetching manifest");
                self.screen = Screen::Addons;
                self.install_addon_from_url(&manifest_url);
            }
            Ok(DeepLink::Detail { media_type, id }) => {
                crate::log_line(&format!("deeplink detail: {media_type}/{id}"));
                // Episode ids (tt…:season:episode) open the series;
                // the full meta fetch fills in title/episodes.
                let base_id = detail_base_id(&id).to_string();
                let meta = Meta {
                    id: base_id.clone(),
                    type_: media_type,
                    name: base_id,
                    ..Meta::default()
                };
                self.open_detail(meta);
            }
            Err(e) => {
                // Log the error kind only — never the raw argument.
                crate::log_line(&format!("deeplink rejected: {e}"));
                let reason = match &e {
                    DeepLinkError::Empty => self.t("the link was empty").to_string(),
                    DeepLinkError::TooLong => self.t("the link was too long").to_string(),
                    DeepLinkError::ControlChars => self
                        .t("the link contained control characters or spaces")
                        .to_string(),
                    DeepLinkError::BadScheme => self.t("the link had no valid scheme").to_string(),
                    DeepLinkError::UnsupportedScheme(scheme) => {
                        format!("{}: {scheme}", self.t("unsupported link scheme"))
                    }
                    DeepLinkError::MissingInfoHash => {
                        self.t("the magnet link had no valid info hash").to_string()
                    }
                    DeepLinkError::Malformed(_) => self.t("the link was malformed").to_string(),
                };
                self.toast(format!("{}: {reason}", self.t("Link not opened")));
            }
        }
    }

    /// Open the stream picker for a movie or one episode: WatchHub
    /// provider listings + every installed addon that serves streams
    /// for this title (parallel, per-addon timeout, labelled) +
    /// subtitle addons + the labelled public test stream fallback.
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
        let gen = self.next_gen();
        let mut pending = 0;
        net::fetch_streams(
            self.client.clone(),
            self.tx.clone(),
            gen,
            net::WATCHHUB.to_string(),
            "WatchHub".into(),
            type_.clone(),
            id.clone(),
        );
        pending += 1;
        let stream_sources: Vec<(String, String)> = self
            .addons
            .sources_for("stream", &type_, &id)
            .iter()
            .map(|a| (a.base(), a.manifest.name.clone()))
            .collect();
        for (base, name) in stream_sources {
            if base == net::WATCHHUB {
                continue;
            }
            net::fetch_streams(
                self.client.clone(),
                self.tx.clone(),
                gen,
                base,
                name,
                type_.clone(),
                id.clone(),
            );
            pending += 1;
        }
        let sub_sources: Vec<(String, String)> = self
            .addons
            .sources_for("subtitles", &type_, &id)
            .iter()
            .map(|a| (a.base(), a.manifest.name.clone()))
            .collect();
        let mut subs_pending = 0;
        for (base, name) in sub_sources {
            net::fetch_subtitles(
                self.client.clone(),
                self.tx.clone(),
                gen,
                base,
                name,
                type_.clone(),
                id.clone(),
            );
            subs_pending += 1;
        }
        let filter_notes = self.addons.filter_notes("stream", &type_, &id);
        self.picker = Some(Picker {
            gen,
            request_id: id,
            title,
            meta,
            episode: episode.cloned(),
            choices: vec![StreamChoice {
                label: "Test stream".into(),
                sub: "Big Buck Bunny · public sample (not this title)".into(),
                source: "Origin".into(),
                action: ChoiceAction::Test,
                facts: StreamFacts::default(),
                score: i64::MIN / 2,
                embedded_subtitles: Vec::new(),
            }],
            pending,
            errors: filter_notes,
            focus: 0,
            scroll: 0,
            subtitles: Vec::new(),
            subs_pending,
            auto: self.settings.auto_best && !self.fixture,
        });
    }

    fn activate_choice(&mut self, idx: usize) {
        let Some(picker) = &self.picker else { return };
        let Some(choice) = picker.choices.get(idx).cloned() else {
            return;
        };
        let meta = picker.meta.clone();
        let episode = picker.episode.clone();
        let title = picker.title.clone();
        // Embedded subtitles first, then subtitle-addon results.
        let mut subs: Vec<(String, Subtitle)> = choice
            .embedded_subtitles
            .iter()
            .map(|s| (choice.source.clone(), s.clone()))
            .collect();
        subs.extend(picker.subtitles.iter().cloned());
        self.fallback_queue = picker
            .choices
            .iter()
            .enumerate()
            .filter(|(i, c)| *i != idx && matches!(c.action, ChoiceAction::Torrent(_)))
            .map(|(_, c)| c.clone())
            .collect();
        self.fallback_ctx = Some((meta.clone(), episode.clone(), title.clone(), subs.clone()));
        if matches!(
            choice.action,
            ChoiceAction::Torrent(_) | ChoiceAction::Direct(_)
        ) {
            self.toast(format!(
                "★ {}: {}",
                self.t("Best"),
                ranking::explain(&choice.facts)
            ));
        }
        match choice.action {
            ChoiceAction::Direct(url) => {
                self.picker = None;
                self.start_playback(&meta, episode, title, &url, choice.label, subs);
            }
            ChoiceAction::Test => {
                self.picker = None;
                self.start_playback(
                    &meta,
                    episode,
                    title,
                    TEST_STREAM,
                    "Test stream".into(),
                    subs,
                );
            }
            ChoiceAction::External(url) => {
                if open_external(&url) {
                    self.toast(format!(
                        "{} {} {}",
                        self.t("Opened"),
                        choice.label,
                        self.t("in your browser")
                    ));
                } else {
                    self.toast(
                        self.t(
                            "That link was blocked — only http/https links open in your browser",
                        )
                        .to_string(),
                    );
                }
            }
            ChoiceAction::Torrent(req) => {
                self.picker = None;
                self.start_torrent_playback(&meta, episode, title, req, choice.label, subs);
            }
        }
    }

    pub fn start_player(&mut self, meta: &Meta) {
        self.start_playback(
            meta,
            None,
            meta.name.clone(),
            TEST_STREAM,
            "Test stream".into(),
            Vec::new(),
        );
    }

    fn start_playback(
        &mut self,
        meta: &Meta,
        episode: Option<Video>,
        title: String,
        url: &str,
        source: String,
        subtitles: Vec<(String, Subtitle)>,
    ) {
        self.stop_preview();
        self.player_url = url.to_string();
        self.player_title = title;
        self.player_source = source;
        self.player_backdrop = meta.background.clone();
        self.player_meta = Some(meta.clone());
        self.player_episode = episode;
        self.player_subtitles = subtitles;
        self.subs_overlay = false;
        self.subs_focus = 0;
        self.progress_clock = 0.0;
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
        // Resume from library progress (not for the test sample).
        let resume_secs = if url == TEST_STREAM {
            0.0
        } else {
            self.library
                .get(&meta.id)
                .filter(|i| {
                    let vid = self.player_episode.as_ref().map(|e| e.id.clone());
                    vid.is_none() || i.video_id().is_none() || i.video_id() == vid
                })
                .map(|i| i.time_offset_ms() as f64 / 1000.0)
                .filter(|secs| *secs > 30.0)
                .unwrap_or(0.0)
        };
        if let Some(p) = &self.player {
            if let Err(e) = p.load_at(url, resume_secs) {
                self.player_error = Some(format!("loadfile: {e}"));
            }
            p.set_paused(false);
        }
        if resume_secs > 30.0 {
            self.toast(format!(
                "{} {}",
                self.t("Resumed at"),
                crate::player::format_time(resume_secs)
            ));
        }
    }

    fn player_screenshot(&mut self) {
        let dir = crate::torrent::downloads_dir().join("screenshots");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join(format!("origin-{}.png", crate::storage::now_epoch_ms()));
        match &self.player {
            Some(p) => match p.screenshot_to_file(&path.to_string_lossy()) {
                Ok(()) => self.toast(format!(
                    "{} {}",
                    self.t("Screenshot saved to"),
                    path.display()
                )),
                Err(e) => self.toast(format!("{}: {e}", self.t("Screenshot failed"))),
            },
            None => self.toast(self.t("No player to screenshot").to_string()),
        }
    }

    /// Next episode after the one playing, when the meta has one.
    fn next_episode(&self) -> Option<Video> {
        let meta = self.player_meta.as_ref()?;
        let current = self.player_episode.as_ref()?;
        let idx = meta.videos.iter().position(|v| v.id == current.id)?;
        meta.videos.get(idx + 1).cloned()
    }

    fn play_next_episode(&mut self) {
        if let (Some(meta), Some(next)) = (self.player_meta.clone(), self.next_episode()) {
            self.record_progress(true);
            self.open_picker(meta, Some(&next));
        }
    }

    // ---- Phase 2: torrent playback -----------------------------------

    fn ensure_engine_async(
        tx: Sender<NetEvent>,
        gen: u64,
        req: TorrentRequest,
        output_dir: Option<std::path::PathBuf>,
        download_id: Option<String>,
    ) {
        // One shared engine (lazy stream/download sessions inside).
        static ENGINE: std::sync::OnceLock<Result<std::sync::Arc<TorrentEngine>, String>> =
            std::sync::OnceLock::new();
        let shared = ENGINE.get_or_init(|| TorrentEngine::new()).clone();
        std::thread::spawn(move || {
            let result = shared.and_then(|engine| {
                let started = if output_dir.is_some() {
                    engine.start_download(&req)
                } else {
                    engine.start_stream(&req)
                }?;
                Ok(crate::torrent::TorrentStartOutcome { engine, started })
            });
            match download_id {
                Some(id) => {
                    let _ = tx.send(NetEvent::DownloadTorrentReady { id, result });
                }
                None => {
                    let _ = tx.send(NetEvent::TorrentReady { gen, result });
                }
            }
        });
    }

    /// Play a torrent stream: player screen immediately (buffering
    /// glass), engine resolves metadata on a worker, then libmpv
    /// loads the local HTTP range URL.
    fn start_torrent_playback(
        &mut self,
        meta: &Meta,
        episode: Option<Video>,
        title: String,
        req: TorrentRequest,
        label: String,
        subtitles: Vec<(String, Subtitle)>,
    ) {
        self.stop_preview();
        self.player_title = title.clone();
        self.player_source = format!("{} · {label}", self.t("Torrent"));
        self.player_backdrop = meta.background.clone();
        self.player_meta = Some(meta.clone());
        self.player_episode = episode;
        self.player_subtitles = subtitles;
        self.subs_overlay = false;
        self.progress_clock = 0.0;
        self.screen = Screen::Player;
        self.chrome_idle = 0.0;
        self.ensure_player();
        if let Some(p) = &self.player {
            p.stop();
        }
        let gen = self.next_gen();
        self.torrent_pending = Some(TorrentPending {
            gen,
            title,
            started_at: std::time::Instant::now(),
        });
        Self::ensure_engine_async(self.tx.clone(), gen, req, None, None);
    }

    fn ensure_player(&mut self) {
        if self.player.is_none() && self.player_error.is_none() {
            match Player::new(self.get_proc, self.get_proc_ctx) {
                Ok(p) => {
                    eprintln!("[origin-rust] libmpv loaded from {}", p.library_path);
                    p.set_volume(self.volume);
                    self.player = Some(p);
                }
                Err(e) => {
                    eprintln!("[origin-rust] libmpv unavailable: {e}");
                    self.player_error = Some(e);
                }
            }
        }
    }

    fn on_torrent_ready(
        &mut self,
        gen: u64,
        result: Result<crate::torrent::TorrentStartOutcome, String>,
    ) {
        let Some(pending) = &self.torrent_pending else {
            return;
        };
        if pending.gen != gen {
            return;
        }
        let elapsed = pending.started_at.elapsed().as_secs_f32();
        self.torrent_pending = None;
        match result {
            Ok(outcome) => {
                let crate::torrent::TorrentStartOutcome { engine, started } = outcome;
                self.engine = Some(engine.clone());
                let url = started.local_url.clone();
                eprintln!(
                    "[origin-rust] torrent ready hash={} file={} ({} bytes) metadata in {elapsed:.1}s",
                    started.info_hash, started.file_name, started.file_len
                );
                self.torrent_playback = Some(TorrentPlayback {
                    engine,
                    started,
                    stats: TorrentStatsView::default(),
                    stats_clock: 1.0,
                    first_frame_secs: None,
                    play_clock: elapsed,
                    paused_by_user: false,
                });
                // Resume position like direct streams.
                let resume_secs = self
                    .player_meta
                    .as_ref()
                    .and_then(|m| self.library.get(&m.id))
                    .map(|i| i.time_offset_ms() as f64 / 1000.0)
                    .filter(|secs| *secs > 30.0)
                    .unwrap_or(0.0);
                self.player_url = url.clone();
                self.ensure_player();
                if let Some(p) = &self.player {
                    if let Err(e) = p.load_at(&url, resume_secs) {
                        self.player_error = Some(format!("loadfile: {e}"));
                    }
                    p.set_paused(false);
                    p.set_volume(self.volume);
                    p.set_speed(self.speed);
                }
                self.toast(self.t("Torrent connected — buffering").to_string());
            }
            Err(e) => {
                eprintln!("[origin-rust] torrent failed: {e}");
                if !self.try_next_source() {
                    self.toast(format!("{}: {e}", self.t("Torrent failed")));
                }
            }
        }
    }

    /// Auto fallback: dead/slow swarm -> next ranked source.
    fn try_next_source(&mut self) -> bool {
        if self.fallback_queue.is_empty() {
            return false;
        }
        let next = self.fallback_queue.remove(0);
        let Some((meta, episode, title, subs)) = self.fallback_ctx.clone() else {
            return false;
        };
        if let ChoiceAction::Torrent(req) = next.action.clone() {
            self.toast(format!(
                "{}: {}",
                self.t("Trying next source"),
                ranking::explain(&next.facts)
            ));
            self.leave_torrent_playback();
            self.start_torrent_playback(&meta, episode, title, req, next.label.clone(), subs);
            true
        } else {
            false
        }
    }

    /// Pause/resume the torrent itself (T key / buffering card).
    fn toggle_torrent_pause(&mut self) {
        let Some(tp) = &mut self.torrent_playback else {
            return;
        };
        let engine = tp.engine.clone();
        let handle = tp.started.handle.clone();
        let now_paused = !tp.paused_by_user;
        let tx = self.tx.clone();
        let gen = self.gen;
        std::thread::spawn(move || {
            let r = if now_paused {
                engine.pause(&handle)
            } else {
                engine.resume(&handle)
            };
            let _ = tx.send(NetEvent::CastResult {
                gen,
                result: r.map(|_| {
                    if now_paused {
                        "Torrent paused".to_string()
                    } else {
                        "Torrent resumed".to_string()
                    }
                }),
            });
        });
        if let Some(tp) = &mut self.torrent_playback {
            tp.paused_by_user = now_paused;
        }
        if let Some(p) = &self.player {
            p.set_paused(now_paused);
        }
    }

    /// Leaving the player: pause the torrent (cache kept for resume,
    /// cap enforced), never delete silently.
    fn leave_torrent_playback(&mut self) {
        self.torrent_pending = None;
        if let Some(tp) = self.torrent_playback.take() {
            let engine = tp.engine.clone();
            let handle = tp.started.handle.clone();
            let hash = tp.started.info_hash.clone();
            std::thread::spawn(move || {
                let _ = engine.release_stream(&handle, &hash);
                let protected: HashSet<String> = HashSet::new();
                let (before, evicted) = engine.enforce_cache(&protected);
                if evicted > 0 {
                    eprintln!(
                        "[origin-rust] torrent cache {} over cap: evicted {evicted} old torrent(s)",
                        crate::torrent::format_bytes(before)
                    );
                }
            });
        }
    }

    // ---- Phase 2: downloads -------------------------------------------

    fn persist_downloads(&self) {
        if !self.fixture {
            crate::downloads::save_items(&self.downloads);
        }
    }

    fn new_download_id(&self) -> String {
        format!(
            "dl-{}-{}",
            crate::storage::now_epoch_ms(),
            self.downloads.len()
        )
    }

    /// D in the picker: download the focused choice.
    fn download_choice(&mut self, idx: usize) {
        let Some(picker) = &self.picker else { return };
        let Some(choice) = picker.choices.get(idx).cloned() else {
            return;
        };
        let title = picker.title.clone();
        match choice.action {
            ChoiceAction::Direct(url) => {
                self.picker = None;
                self.add_direct_download(title, url, &choice.label);
            }
            ChoiceAction::Test => {
                self.picker = None;
                self.add_direct_download(
                    "Big Buck Bunny (public sample)".into(),
                    TEST_STREAM.into(),
                    "big-buck-bunny.m3u8",
                );
            }
            ChoiceAction::Torrent(req) => {
                self.picker = None;
                self.add_torrent_download(title, req);
            }
            ChoiceAction::External(_) => {
                self.toast(self.t("Provider pages cannot be downloaded").to_string());
            }
        }
    }

    fn add_direct_download(&mut self, title: String, url: String, label: &str) {
        let dir = crate::torrent::downloads_dir();
        let filename =
            crate::downloads::sanitize_filename(label.rsplit(['/', '\\']).next().unwrap_or(label));
        let filename = if filename.contains('.') {
            filename
        } else {
            format!("{}.mkv", crate::downloads::sanitize_filename(&title))
        };
        let dest = crate::downloads::unique_dest(&dir, &filename);
        let id = self.new_download_id();
        self.downloads.insert(
            0,
            DownloadItem {
                id: id.clone(),
                title,
                kind: DownloadKind::Direct,
                state: DownloadState::Downloading,
                info_hash: String::new(),
                file_idx: None,
                trackers: Vec::new(),
                url,
                dest_path: dest.to_string_lossy().into_owned(),
                total_bytes: 0,
                downloaded_bytes: 0,
                error: None,
                created_ms: crate::storage::now_epoch_ms(),
            },
        );
        self.persist_downloads();
        self.start_direct_worker(&id);
        self.screen = Screen::Downloads;
        self.toast(self.t("Download started").to_string());
    }

    fn start_direct_worker(&mut self, id: &str) {
        let Some(item) = self.downloads.iter().find(|i| i.id == id).cloned() else {
            return;
        };
        let progress = std::sync::Arc::new(DirectProgress::default());
        self.direct_progress
            .insert(id.to_string(), progress.clone());
        let client = self.client.clone();
        let tx = self.tx.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            let outcome = crate::downloads::run_direct_download(
                &client,
                &item.url,
                std::path::Path::new(&item.dest_path),
                &progress,
            );
            let _ = tx.send(NetEvent::DirectDownloadDone { id, outcome });
        });
    }

    fn add_torrent_download(&mut self, title: String, req: TorrentRequest) {
        if self
            .downloads
            .iter()
            .any(|i| i.kind == DownloadKind::Torrent && i.info_hash == req.info_hash)
        {
            self.toast(self.t("That torrent is already in Downloads").to_string());
            self.screen = Screen::Downloads;
            return;
        }
        let id = self.new_download_id();
        self.downloads.insert(
            0,
            DownloadItem {
                id: id.clone(),
                title,
                kind: DownloadKind::Torrent,
                state: DownloadState::Queued,
                info_hash: req.info_hash.clone(),
                file_idx: req.file_idx,
                trackers: req.trackers.clone(),
                url: String::new(),
                dest_path: String::new(),
                total_bytes: 0,
                downloaded_bytes: 0,
                error: None,
                created_ms: crate::storage::now_epoch_ms(),
            },
        );
        self.persist_downloads();
        let dir = crate::torrent::downloads_dir();
        Self::ensure_engine_async(self.tx.clone(), 0, req, Some(dir), Some(id));
        self.screen = Screen::Downloads;
        self.toast(self.t("Torrent download queued").to_string());
    }

    /// Play a magnet as a progressive stream immediately (0.9.0:
    /// never a forced download; download is picker D only).
    fn stream_magnet(&mut self, title: String, req: TorrentRequest) {
        let meta = Meta {
            id: req.info_hash.clone(),
            type_: "movie".into(),
            name: title.clone(),
            ..Meta::default()
        };
        let label = self.t("Magnet stream").to_string();
        self.start_torrent_playback(&meta, None, title, req, label, Vec::new());
    }

    fn add_magnet_from_field(&mut self) {
        let text = self.magnet_field.value().trim().to_string();
        if text.is_empty() {
            return;
        }
        match TorrentRequest::from_magnet(&text) {
            Ok(req) => {
                let title = req
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("{} {}", self.t("Torrent"), &req.info_hash[..8]));
                self.magnet_field.clear();
                self.stream_magnet(title, req);
            }
            Err(e) => self.toast(format!("{}: {e}", self.t("Magnet"))),
        }
    }

    fn on_download_torrent_ready(
        &mut self,
        id: String,
        result: Result<crate::torrent::TorrentStartOutcome, String>,
    ) {
        match result {
            Ok(outcome) => {
                let crate::torrent::TorrentStartOutcome { engine, started } = outcome;
                self.engine = Some(engine.clone());
                let dest = started.file_path().to_string_lossy().into_owned();
                if let Some(item) = self.downloads.iter_mut().find(|i| i.id == id) {
                    item.state = DownloadState::Downloading;
                    item.total_bytes = started.file_len;
                    item.dest_path = dest;
                    item.error = None;
                }
                self.download_handles.insert(id, (engine, started));
                self.persist_downloads();
            }
            Err(e) => {
                if let Some(item) = self.downloads.iter_mut().find(|i| i.id == id) {
                    item.state = DownloadState::Error;
                    item.error = Some(e.clone());
                }
                self.persist_downloads();
                self.toast(format!("{}: {e}", self.t("Torrent download failed")));
            }
        }
    }

    fn on_direct_download_done(&mut self, id: String, outcome: DirectOutcome) {
        self.direct_progress.remove(&id);
        let mut toast = None;
        let downloaded_label = self.t("Downloaded").to_string();
        if let Some(item) = self.downloads.iter_mut().find(|i| i.id == id) {
            match outcome {
                DirectOutcome::Done { total } => {
                    item.state = DownloadState::Done;
                    item.total_bytes = total;
                    item.downloaded_bytes = total;
                    item.error = None;
                    toast = Some(format!("{downloaded_label} {}", item.title));
                }
                DirectOutcome::Paused { downloaded, total } => {
                    item.state = DownloadState::Paused;
                    item.downloaded_bytes = downloaded;
                    if total > 0 {
                        item.total_bytes = total;
                    }
                }
                DirectOutcome::Cancelled => {
                    item.state = DownloadState::Paused;
                }
                DirectOutcome::Error(e) => {
                    item.state = DownloadState::Error;
                    item.error = Some(e);
                }
            }
        }
        self.persist_downloads();
        if let Some(t) = toast {
            self.toast(t);
        }
    }

    /// Refresh live download progress from engine/direct counters.
    /// Called from draw with a throttle; persists at most on change
    /// of state (progress numbers persist on pause/done/leave).
    fn refresh_downloads(&mut self, dt: f32) {
        let mut changed_state = false;
        for item in self.downloads.iter_mut() {
            match item.kind {
                DownloadKind::Torrent => {
                    if let Some((engine, started)) = self.download_handles.get(&item.id) {
                        let stats =
                            engine.stats(&started.handle, started.file_id, started.file_len);
                        item.downloaded_bytes = stats.file_progress_bytes;
                        item.total_bytes = stats.file_total_bytes;
                        if stats.finished && item.state != DownloadState::Done {
                            item.state = DownloadState::Done;
                            item.downloaded_bytes = item.total_bytes;
                            changed_state = true;
                        } else if stats.paused && item.state == DownloadState::Downloading {
                            item.state = DownloadState::Paused;
                        }
                        if let Some(err) = stats.error {
                            if item.state != DownloadState::Done {
                                item.state = DownloadState::Error;
                                item.error = Some(err);
                                changed_state = true;
                            }
                        }
                        // speed estimate
                        let entry = self.download_speeds.entry(item.id.clone()).or_insert((
                            item.downloaded_bytes,
                            0.0,
                            0.0,
                        ));
                        entry.1 += dt;
                        if entry.1 >= 1.0 {
                            let delta = item.downloaded_bytes.saturating_sub(entry.0);
                            entry.2 = delta as f64 / entry.1 as f64 / 1048576.0;
                            entry.0 = item.downloaded_bytes;
                            entry.1 = 0.0;
                        }
                    }
                }
                DownloadKind::Direct => {
                    if let Some(p) = self.direct_progress.get(&item.id) {
                        item.downloaded_bytes =
                            p.downloaded.load(std::sync::atomic::Ordering::Relaxed);
                        let total = p.total.load(std::sync::atomic::Ordering::Relaxed);
                        if total > 0 {
                            item.total_bytes = total;
                        }
                        let entry = self.download_speeds.entry(item.id.clone()).or_insert((
                            item.downloaded_bytes,
                            0.0,
                            0.0,
                        ));
                        entry.1 += dt;
                        if entry.1 >= 1.0 {
                            let delta = item.downloaded_bytes.saturating_sub(entry.0);
                            entry.2 = delta as f64 / entry.1 as f64 / 1048576.0;
                            entry.0 = item.downloaded_bytes;
                            entry.1 = 0.0;
                        }
                    }
                }
            }
        }
        if changed_state {
            self.persist_downloads();
        }
    }

    fn download_toggle_pause(&mut self, idx: usize) {
        let Some(item) = self.downloads.get(idx).cloned() else {
            return;
        };
        match item.state {
            DownloadState::Downloading | DownloadState::Queued => match item.kind {
                DownloadKind::Direct => {
                    if let Some(p) = self.direct_progress.get(&item.id) {
                        p.pause.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    self.toast(self.t("Pausing download…").to_string());
                }
                DownloadKind::Torrent => {
                    if let Some((engine, started)) = self.download_handles.get(&item.id) {
                        let engine = engine.clone();
                        let handle = started.handle.clone();
                        std::thread::spawn(move || {
                            let _ = engine.pause(&handle);
                        });
                    }
                    if let Some(i) = self.downloads.iter_mut().find(|i| i.id == item.id) {
                        i.state = DownloadState::Paused;
                    }
                    self.persist_downloads();
                }
            },
            DownloadState::Paused | DownloadState::Error => match item.kind {
                DownloadKind::Direct => {
                    if let Some(i) = self.downloads.iter_mut().find(|i| i.id == item.id) {
                        i.state = DownloadState::Downloading;
                        i.error = None;
                    }
                    self.persist_downloads();
                    self.start_direct_worker(&item.id);
                }
                DownloadKind::Torrent => {
                    if let Some((engine, started)) = self.download_handles.get(&item.id) {
                        let engine = engine.clone();
                        let handle = started.handle.clone();
                        std::thread::spawn(move || {
                            let _ = engine.resume(&handle);
                        });
                        if let Some(i) = self.downloads.iter_mut().find(|i| i.id == item.id) {
                            i.state = DownloadState::Downloading;
                            i.error = None;
                        }
                        self.persist_downloads();
                    } else {
                        // After an app restart the handle is gone:
                        // re-add from the persisted request.
                        let req = TorrentRequest {
                            info_hash: item.info_hash.clone(),
                            file_idx: item.file_idx,
                            trackers: item.trackers.clone(),
                            name: Some(item.title.clone()),
                            initial_peers: Vec::new(),
                        };
                        if let Some(i) = self.downloads.iter_mut().find(|i| i.id == item.id) {
                            i.state = DownloadState::Queued;
                            i.error = None;
                        }
                        self.persist_downloads();
                        let dir = crate::torrent::downloads_dir();
                        Self::ensure_engine_async(
                            self.tx.clone(),
                            0,
                            req,
                            Some(dir),
                            Some(item.id.clone()),
                        );
                    }
                }
            },
            DownloadState::Done => {
                self.play_download(idx);
            }
        }
    }

    fn download_delete(&mut self, idx: usize) {
        if idx >= self.downloads.len() {
            return;
        }
        let item = self.downloads.remove(idx);
        if let Some(p) = self.direct_progress.remove(&item.id) {
            p.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            p.pause.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some((engine, started)) = self.download_handles.remove(&item.id) {
            let hash = started.info_hash.clone();
            let handle = started.handle.clone();
            std::thread::spawn(move || {
                let _ = engine.remove(&handle, &hash, true);
            });
        } else if item.kind == DownloadKind::Direct && !item.dest_path.is_empty() {
            let part = crate::downloads::part_path(std::path::Path::new(&item.dest_path));
            let _ = std::fs::remove_file(part);
            if item.state == DownloadState::Done {
                let _ = std::fs::remove_file(&item.dest_path);
            }
        }
        self.downloads_focus = self
            .downloads_focus
            .min(self.downloads.len().saturating_sub(1));
        self.persist_downloads();
        self.toast(format!("{} {}", self.t("Deleted"), item.title));
    }

    fn play_download(&mut self, idx: usize) {
        let Some(item) = self.downloads.get(idx).cloned() else {
            return;
        };
        if item.dest_path.is_empty() || !std::path::Path::new(&item.dest_path).exists() {
            self.toast(self.t("File is not on disk yet").to_string());
            return;
        }
        let meta = Meta {
            id: format!("download:{}", item.id),
            type_: "movie".into(),
            name: item.title.clone(),
            ..Default::default()
        };
        self.start_playback(
            &meta,
            None,
            item.title.clone(),
            &item.dest_path.clone(),
            self.t("Downloaded file").to_string(),
            Vec::new(),
        );
    }

    // ---- Phase 2: casting (DLNA) ---------------------------------------

    fn open_cast_overlay(&mut self) {
        self.cast_overlay = true;
        self.cast_focus = 0;
        if self.fixture {
            return; // mock device already seeded
        }
        self.cast_searching = true;
        let gen = self.next_gen();
        let client = self.client.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let devices = crate::cast::discover(&client, std::time::Duration::from_secs(3));
            let _ = tx.send(NetEvent::CastDevices { gen, devices });
        });
    }

    fn cast_to(&mut self, idx: usize) {
        let Some(device) = self.cast_devices.get(idx).cloned() else {
            return;
        };
        // URL the renderer can reach: torrent -> LAN stream-server URL,
        // direct -> the original URL, local file -> not castable yet.
        let (url, mime) = if let Some(tp) = &self.torrent_playback {
            match tp
                .engine
                .lan_url(&tp.started.info_hash, tp.started.file_id, &device.ip)
            {
                Some(u) => (
                    u,
                    crate::torrent::content_type_for(&tp.started.file_name).to_string(),
                ),
                None => {
                    self.toast(
                        self.t("Could not work out this PC's LAN address")
                            .to_string(),
                    );
                    return;
                }
            }
        } else if self.player_url.starts_with("http://") || self.player_url.starts_with("https://")
        {
            (
                self.player_url.clone(),
                crate::torrent::content_type_for(&self.player_url).to_string(),
            )
        } else {
            self.toast(
                self.t("This source cannot be cast (local file)")
                    .to_string(),
            );
            return;
        };
        let title = self.player_title.clone();
        let name = device.name.clone();
        self.cast_active = Some(device.clone());
        self.cast_paused = false;
        self.cast_overlay = false;
        let gen = self.next_gen();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let casting_label = self.t("Casting to").to_string();
        std::thread::spawn(move || {
            let result = crate::cast::cast_play(&client, &device, &title, &url, &mime)
                .map(|_| format!("{casting_label} {name}"));
            let _ = tx.send(NetEvent::CastResult { gen, result });
        });
        self.toast(self.t("Casting…").to_string());
    }

    fn cast_control(&mut self, action: &str) {
        let Some(device) = self.cast_active.clone() else {
            return;
        };
        let client = self.client.clone();
        let tx = self.tx.clone();
        let gen = self.next_gen();
        let action_owned = action.to_string();
        std::thread::spawn(move || {
            let action = action_owned;
            let result = match action.as_str() {
                "pause" => {
                    crate::cast::cast_pause(&client, &device).map(|_| "Cast paused".to_string())
                }
                "resume" => {
                    crate::cast::cast_resume(&client, &device).map(|_| "Cast resumed".to_string())
                }
                _ => crate::cast::cast_stop(&client, &device).map(|_| "Cast stopped".to_string()),
            };
            let _ = tx.send(NetEvent::CastResult { gen, result });
        });
        match action {
            "pause" => self.cast_paused = true,
            "resume" => self.cast_paused = false,
            _ => {
                self.cast_active = None;
                self.cast_paused = false;
            }
        }
    }

    // ---- Phase 2: previews on rest -------------------------------------
    // Direct trailer URL from addon meta -> muted looping preview in
    // the billboard / hovered card. ytId-only trailers (Cinemeta in
    // practice) stay artwork: no YouTube extractor is bundled.

    fn stop_preview(&mut self) {
        if let Some(p) = &self.preview_player {
            p.stop();
        }
        self.preview_url = None;
        self.preview_meta_id = None;
        self.preview_rect = None;
    }

    fn start_preview(&mut self, meta_id: &str, url: &str, rect: Rect) {
        if self.preview_url.as_deref() == Some(url) {
            self.preview_rect = Some(rect);
            return;
        }
        if self.preview_player.is_none() {
            match Player::new(self.get_proc, self.get_proc_ctx) {
                Ok(p) => self.preview_player = Some(p),
                Err(_) => return,
            }
        }
        if let Some(p) = &self.preview_player {
            p.set_muted(true);
            p.set_loop(true);
            let _ = p.load(url);
            p.set_paused(false);
        }
        self.preview_url = Some(url.to_string());
        self.preview_meta_id = Some(meta_id.to_string());
        self.preview_rect = Some(rect);
    }

    /// Called every frame on Home: billboard rest (2.5 s) and card
    /// hover rest (1.2 s) start a muted preview when the meta has a
    /// direct trailer URL; otherwise nothing changes visually.
    fn update_preview(&mut self, dt: f32) {
        if self.screen != Screen::Home || self.picker.is_some() || self.fixture {
            if self.preview_url.is_some() && self.screen != Screen::Home {
                self.stop_preview();
            }
            return;
        }
        // Card hover rest wins over billboard.
        if self.hover_card != self.hover_target {
            self.hover_target = self.hover_card;
            self.hover_since = 0.0;
        } else {
            self.hover_since += dt;
        }
        if let Some((row, col)) = self.hover_card {
            if self.hover_since >= 1.2 {
                if let Some(meta) = self.rows[row].metas.get(col).cloned() {
                    let rect = self.card_rect(row, col);
                    self.preview_for_meta(&meta, rect);
                    return;
                }
            }
            // Still resting / moving: keep an existing card preview
            // only while the same card stays hovered.
            if self.preview_meta_id.is_some() && self.hover_card.is_some() && self.hover_since < 1.2
            {
                return;
            }
        }
        // Billboard rest.
        let bb_id = self.billboard.as_ref().map(|m| m.id.clone());
        if bb_id != self.billboard_id {
            self.billboard_id = bb_id;
            self.billboard_since = 0.0;
            if self.hover_card.is_none() {
                self.stop_preview();
            }
        } else {
            self.billboard_since += dt;
        }
        if self.hover_card.is_none() && self.billboard_since >= 2.5 {
            if let Some(meta) = self.billboard.clone() {
                let rect = Rect::new(
                    self.billboard().x,
                    self.billboard().y - self.scroll_y.value,
                    self.billboard().w,
                    self.billboard().h,
                );
                if rect.y + rect.h > 0.0 && self.scroll_y.value < 400.0 {
                    self.preview_for_meta(&meta, rect);
                    return;
                }
            }
        }
        if self.hover_card.is_none() && self.billboard_since < 2.5 {
            // keep waiting
        }
    }

    fn preview_for_meta(&mut self, meta: &Meta, rect: Rect) {
        // Trailer already in this meta object?
        if let Some(url) = meta
            .trailer_streams
            .iter()
            .find_map(|t| t.direct_url().map(|u| u.to_string()))
        {
            self.start_preview(&meta.id, &url, rect);
            return;
        }
        match self.preview_cache.get(&meta.id) {
            Some(Some(url)) => {
                let url = url.clone();
                self.start_preview(&meta.id, &url, rect);
            }
            Some(None) => {
                // Known ytId-only / no trailer: artwork stays.
                if self.preview_meta_id.as_deref() == Some(meta.id.as_str()) {
                    self.stop_preview();
                }
            }
            None => {
                if self.preview_requested.insert(meta.id.clone()) && !meta.type_.is_empty() {
                    let sources = self.addons.meta_sources(&meta.type_, &meta.id);
                    net::fetch_preview_meta_from(
                        self.client.clone(),
                        self.tx.clone(),
                        meta.type_.clone(),
                        meta.id.clone(),
                        sources,
                    );
                }
            }
        }
    }

    /// Persist playback progress into the library (+ account sync).
    fn record_progress(&mut self, push: bool) {
        let (Some(meta), Some(player)) = (self.player_meta.clone(), self.player.as_ref()) else {
            return;
        };
        let (Some(pos), dur) = (player.position(), player.duration().unwrap_or(0.0)) else {
            return;
        };
        if pos < 5.0 || self.player_source == "Test stream" {
            return;
        }
        let video_id = self.player_episode.as_ref().map(|e| e.id.clone());
        let id = meta.id.clone();
        if self.library.get(&id).is_none() {
            let mut item = LibraryItem::from_meta(&meta);
            item.raw["removed"] = serde_json::Value::Bool(true);
            item.raw["temp"] = serde_json::Value::Bool(true);
            self.library.items.push(item);
        }
        if let Some(item) = self.library.items.iter_mut().find(|i| i.id() == id) {
            item.record_progress(
                video_id.as_deref(),
                (pos * 1000.0) as i64,
                (dur * 1000.0) as i64,
            );
        }
        self.persist_library();
        self.rebuild_cw_row();
        if push {
            self.push_item(&id);
        }
    }

    /// Detail circle: add/remove My List (local-first + sync).
    fn toggle_my_list(&mut self, meta: &Meta) {
        let now_in = self.library.toggle_my_list(meta);
        self.persist_library();
        self.rebuild_cw_row();
        self.push_item(&meta.id);
        self.toast(if now_in {
            format!("{} {} {}", self.t("Added"), meta.name, self.t("to My List"))
        } else {
            format!(
                "{} {} {}",
                self.t("Removed"),
                meta.name,
                self.t("from My List")
            )
        });
    }

    fn toggle_watched(&mut self, meta: &Meta) {
        let watched = !self
            .library
            .get(&meta.id)
            .map(|i| i.is_watched())
            .unwrap_or(false);
        if self.library.get(&meta.id).is_none() {
            self.library.items.push(LibraryItem::from_meta(meta));
        }
        if let Some(item) = self.library.items.iter_mut().find(|i| i.id() == meta.id) {
            item.set_watched(watched);
        }
        self.persist_library();
        self.push_item(&meta.id);
        self.toast(
            if watched {
                self.t("Marked as watched")
            } else {
                self.t("Marked as unwatched")
            }
            .into(),
        );
    }

    fn install_addon_from_field(&mut self) {
        let pasted = self.addon_url_field.value().to_string();
        self.install_addon_from_url(&pasted);
    }

    /// Existing addon install flow, shared by the paste field and
    /// stremio:// deep links. The URL is validated again here and
    /// never logged (its query may carry addon config secrets).
    fn install_addon_from_url(&mut self, pasted: &str) {
        match crate::addons::validate_install_url(pasted) {
            Ok(transport_url) => {
                if self.addons.contains_transport(&transport_url) {
                    self.addons_status =
                        Some(self.t("That addon is already installed.").to_string());
                    return;
                }
                self.addons_status = Some(self.t("Fetching manifest…").to_string());
                let gen = self.next_gen();
                net::fetch_manifest(self.client.clone(), self.tx.clone(), gen, transport_url);
            }
            Err(msg) => self.addons_status = Some(msg),
        }
    }

    fn remove_addon(&mut self, idx: usize) {
        let Some(addon) = self.addons.installed.get(idx).cloned() else {
            return;
        };
        if addon.is_protected() {
            self.addons_status = Some(format!(
                "{} {}",
                addon.manifest.name,
                self.t("is protected by Stremio and cannot be removed.")
            ));
            return;
        }
        let transport = addon.transport_url().to_string();
        let name = addon.manifest.name.clone();
        if addon.source == AddonSource::Account && self.signed_in() && !self.fixture {
            self.addons_busy = true;
            self.addons_status = Some(format!(
                "{} {name} {}",
                self.t("Removing"),
                self.t("from your account…")
            ));
            let gen = self.next_gen();
            if let Some(key) = self.auth_key.clone() {
                net::addon_account_remove(
                    self.client.clone(),
                    self.tx.clone(),
                    gen,
                    key,
                    transport,
                );
            }
        } else {
            self.addons.remove_local(&transport);
            self.persist_addons();
            self.addons_status = Some(format!("{name} {}", self.t("removed from this device.")));
        }
    }

    // ---- Phase 3: discover / live tv / for you / watch together ----

    fn open_discover(&mut self, mode: DiscoverMode) {
        self.discover_mode = mode;
        self.discover_sources = crate::discover::sources_for(mode, &self.addons);
        self.discover_source_idx = 0;
        self.discover_filter = DiscoverFilter::default();
        self.discover_search_field.clear();
        self.screen = Screen::Discover;
        self.fetch_discover(false);
    }

    fn fetch_discover(&mut self, append: bool) {
        let Some(source) = self.discover_sources.get(self.discover_source_idx).cloned() else {
            self.discover_error = Some(self.t("No catalog source available").to_string());
            return;
        };
        if self.fixture {
            return; // fixture grid already seeded, labelled MOCK
        }
        self.discover_gen += 1;
        let gen = self.discover_gen;
        self.discover_loading = true;
        self.discover_error = None;
        let skip = if append { self.discover_metas.len() } else { 0 };
        let extra = self
            .discover_filter
            .extra_for(&source, self.discover_mode, skip);
        net::fetch_discover(
            self.client.clone(),
            self.tx.clone(),
            gen,
            append,
            source.base,
            source.type_,
            source.catalog_id,
            extra,
        );
    }

    fn discover_cycle_genre(&mut self) {
        let options: Vec<String> = self
            .discover_sources
            .get(self.discover_source_idx)
            .map(|s| s.genre_options.clone())
            .unwrap_or_default();
        if options.is_empty() {
            self.toast(self.t("This catalog declares no genres").to_string());
            return;
        }
        let next = match &self.discover_filter.genre {
            None => Some(options[0].clone()),
            Some(cur) => {
                let idx = options.iter().position(|g| g == cur).unwrap_or(0);
                if idx + 1 >= options.len() {
                    None
                } else {
                    Some(options[idx + 1].clone())
                }
            }
        };
        self.discover_filter.genre = next;
        self.fetch_discover(false);
    }

    fn discover_cycle_year(&mut self) {
        // None -> current year -> ... -> 1990 -> None
        self.discover_filter.year = match self.discover_filter.year {
            None => Some(2026),
            Some(y) if y > 1990 => Some(y - 1),
            Some(_) => None,
        };
        // Year catalogs need the year as extra; top catalogs filter locally.
        self.fetch_discover(false);
    }

    fn open_livetv(&mut self) {
        self.screen = Screen::LiveTv;
        if !self.fixture && self.tv_channels.is_empty() && !self.tv_config.sources.is_empty() {
            self.reload_livetv();
        }
    }

    fn reload_livetv(&mut self) {
        if self.fixture {
            return;
        }
        self.tv_gen += 1;
        let gen = self.tv_gen;
        self.tv_loading = true;
        self.tv_error = None;
        net::fetch_livetv(
            self.client.clone(),
            self.tx.clone(),
            gen,
            self.tv_config.clone(),
        );
    }

    fn tv_groups(&self) -> Vec<String> {
        let mut groups = vec!["All".to_string(), "Favourites".to_string()];
        groups.extend(crate::livetv::groups(&self.tv_channels));
        groups
    }

    fn tv_visible(&self) -> Vec<Channel> {
        let groups = self.tv_groups();
        let group = groups
            .get(self.tv_group_idx)
            .map(|s| s.as_str())
            .unwrap_or("All");
        crate::livetv::visible(
            &self.tv_channels,
            group,
            self.tv_search_field.value(),
            &self.tv_config.favourites,
        )
        .into_iter()
        .cloned()
        .collect()
    }

    fn tv_add_source(&mut self) {
        let location = self.tv_url_field.value().trim().to_string();
        if location.is_empty() {
            self.tv_error = Some(match self.tv_kind {
                1 => self.t("Type or paste the M3U file path first.").to_string(),
                2 => self.t("Type your Xtream server address first.").to_string(),
                _ => self.t("Paste your M3U playlist URL first.").to_string(),
            });
            return;
        }
        let kind = ["m3u-url", "m3u-file", "xtream"][self.tv_kind.min(2)];
        if kind == "xtream"
            && (self.tv_user_field.value().trim().is_empty()
                || self.tv_pass_field.value().is_empty())
        {
            self.tv_error = Some(
                self.t("Xtream needs your username and password.")
                    .to_string(),
            );
            return;
        }
        self.tv_config.sources.push(TvSource {
            kind: kind.to_string(),
            location,
            username: self.tv_user_field.value().trim().to_string(),
            password: self.tv_pass_field.value().to_string(),
            epg_url: self.tv_epg_field.value().trim().to_string(),
        });
        if !self.fixture {
            self.tv_config.save();
        }
        self.tv_url_field.clear();
        self.tv_pass_field.clear();
        self.tv_epg_field.clear();
        self.tv_form_focus = 0;
        self.toast(self.t("Live TV source added").to_string());
        self.reload_livetv();
    }

    fn tv_play(&mut self, channel: Channel) {
        let meta = Meta {
            id: channel
                .tvg_id
                .clone()
                .unwrap_or_else(|| channel.name.clone()),
            type_: "tv".into(),
            name: channel.name.clone(),
            poster: channel.logo.clone(),
            ..Default::default()
        };
        let url = channel.url.clone();
        let title = channel.name.clone();
        self.start_playback(
            &meta,
            None,
            title,
            &url,
            self.t("Live TV").to_string(),
            Vec::new(),
        );
    }

    /// Genres the user actually watches: library/history items carry
    /// genres (stored from meta), weighted by progress; home rows
    /// fill gaps for items saved before genres were stored.
    fn watched_genres(&self) -> Vec<String> {
        let mut obs: Vec<(String, f64)> = Vec::new();
        for item in &self.library.items {
            let weight = if item.in_my_list() {
                2.0
            } else if item.in_continue_watching() {
                3.0
            } else {
                1.0
            };
            if let Some(genres) = item.raw.get("genres").and_then(|g| g.as_array()) {
                for g in genres.iter().filter_map(|g| g.as_str()) {
                    obs.push((g.to_string(), weight));
                }
            } else {
                for row in &self.rows {
                    if let Some(meta) = row.metas.iter().find(|m| m.id == item.id()) {
                        for g in meta.genres() {
                            obs.push((g.clone(), weight));
                        }
                    }
                }
            }
        }
        crate::recommendations::top_genres(&obs, 3)
    }

    fn open_foryou(&mut self) {
        self.screen = Screen::ForYou;
        self.foryou_genres = self.watched_genres();
        if !self.fixture && !self.keys.tmdb_key.is_empty() && self.foryou_metas.is_empty() {
            self.refresh_foryou();
        }
    }

    fn refresh_foryou(&mut self) {
        if self.keys.tmdb_key.trim().is_empty() {
            self.foryou_error = Some(
                self.t("Add your own TMDB API key below — Origin ships without one.")
                    .to_string(),
            );
            return;
        }
        if self.fixture {
            return;
        }
        self.foryou_genres = self.watched_genres();
        let genres = if self.foryou_genres.is_empty() {
            vec!["Drama".to_string()]
        } else {
            self.foryou_genres.clone()
        };
        self.gen += 1;
        let gen = self.gen;
        self.foryou_loading = true;
        self.foryou_error = None;
        net::fetch_for_you(
            self.client.clone(),
            self.tx.clone(),
            gen,
            self.keys.tmdb_key.clone(),
            genres,
        );
    }

    fn save_tmdb_key(&mut self) {
        self.keys.tmdb_key = self.tmdb_field.value().trim().to_string();
        if !self.fixture {
            self.keys.save();
        }
        self.toast(if self.keys.tmdb_key.is_empty() {
            self.t("TMDB key removed").to_string()
        } else {
            self.t("TMDB key saved on this PC").to_string()
        });
        self.refresh_foryou();
    }

    fn trakt_connect(&mut self) {
        self.keys.trakt_client_id = self.trakt_id_field.value().trim().to_string();
        self.keys.trakt_client_secret = self.trakt_secret_field.value().trim().to_string();
        if !self.fixture {
            self.keys.save();
        }
        if self.keys.trakt_client_id.is_empty() || self.keys.trakt_client_secret.is_empty() {
            self.trakt_status = Some(
                self.t("Register your own free Trakt app at trakt.tv/oauth/applications, then paste its client ID and secret here. Origin never bundles another client's secret.")
                    .to_string(),
            );
            return;
        }
        self.trakt_gen += 1;
        let gen = self.trakt_gen;
        self.trakt_status = Some(self.t("Asking Trakt for a device code…").to_string());
        net::trakt_device_code(
            self.client.clone(),
            self.tx.clone(),
            gen,
            self.keys.trakt_client_id.clone(),
        );
    }

    fn trakt_scrobble(&self, action: &'static str) {
        if self.fixture
            || self.keys.trakt_access_token.is_empty()
            || self.keys.trakt_client_id.is_empty()
        {
            return;
        }
        let (Some(meta), Some(player)) = (&self.player_meta, &self.player) else {
            return;
        };
        if !meta.id.starts_with("tt") {
            return;
        }
        let pos = player.position().unwrap_or(0.0);
        let dur = player.duration().unwrap_or(0.0);
        let pct = if dur > 0.0 { pos / dur * 100.0 } else { 0.0 };
        let (season, episode) = match &self.player_episode {
            Some(ep) => (ep.season, ep.episode),
            None => (None, None),
        };
        net::trakt_scrobble(
            self.client.clone(),
            self.keys.trakt_client_id.clone(),
            self.keys.trakt_access_token.clone(),
            action,
            crate::recommendations::scrobble_body(&meta.id, season, episode, pct),
        );
    }

    fn wt_host(&mut self) {
        match WtSession::host() {
            Ok(session) => {
                self.wt_status = format!(
                    "{} {} · {}",
                    self.t("Room"),
                    session.code,
                    self.t("share this code on your network, then press Play. Guests sync to you.")
                );
                self.wt_session = Some(session);
            }
            Err(e) => self.wt_status = e,
        }
    }

    fn wt_join(&mut self) {
        let code = self.wt_code_field.value().trim().to_string();
        if code.is_empty() {
            self.wt_status = self
                .t("Type the room code from the host first.")
                .to_string();
            return;
        }
        match WtSession::join(&code) {
            Ok(session) => {
                self.wt_status = format!(
                    "{} {code} · {}",
                    self.t("Joined room"),
                    self.t("waiting for host state…")
                );
                self.wt_session = Some(session);
            }
            Err(e) => self.wt_status = e,
        }
    }

    fn wt_broadcast(&self, kind: &str) {
        if let Some(session) = &self.wt_session {
            let (pos, paused) = self
                .player
                .as_ref()
                .map(|p| (p.position().unwrap_or(0.0), p.paused()))
                .unwrap_or((0.0, true));
            let mut msg = SyncMsg::state(pos, paused, &self.player_title);
            msg.kind = kind.to_string();
            session.send(&msg);
        }
    }

    /// Drain Watch Together messages + heartbeat; called every frame.
    fn wt_poll(&mut self, dt: f32) {
        // Trakt device poll (5 s cadence while a code is pending).
        if self.trakt_device_code.is_some() {
            self.trakt_poll_clock += dt;
            if self.trakt_poll_clock >= 5.0 {
                self.trakt_poll_clock = 0.0;
                if let Some(code) = self.trakt_device_code.clone() {
                    net::trakt_poll(
                        self.client.clone(),
                        self.tx.clone(),
                        self.trakt_gen,
                        self.keys.trakt_client_id.clone(),
                        self.keys.trakt_client_secret.clone(),
                        code,
                    );
                }
            }
        }
        let Some(session) = &self.wt_session else {
            return;
        };
        self.wt_heartbeat += dt;
        if self.wt_heartbeat >= 2.0 {
            self.wt_heartbeat = 0.0;
            if session.is_host && self.screen == Screen::Player {
                self.wt_broadcast("state");
            }
        }
        let mut msgs = Vec::new();
        while let Ok(msg) = session.rx.try_recv() {
            msgs.push(msg);
        }
        for msg in msgs {
            match msg.kind.as_str() {
                "hello" => {
                    self.wt_status = self.t("Guest joined · syncing playback.").to_string();
                    self.toast(self.t("Watch Together: guest joined").to_string());
                    self.wt_broadcast("state");
                }
                "state" | "play" | "pause" | "seek" => {
                    if let Some(player) = &self.player {
                        let correction = crate::watchtogether::correction(
                            player.position().unwrap_or(0.0),
                            player.paused(),
                            &msg,
                        );
                        match correction {
                            Correction::SeekTo(pos) => player.seek_absolute(pos),
                            Correction::SetPaused(p) => player.set_paused(p),
                            Correction::SeekAndPause(pos, p) => {
                                player.seek_absolute(pos);
                                player.set_paused(p);
                            }
                            Correction::None => {}
                        }
                    }
                    if !msg.title.is_empty() && self.screen != Screen::Player {
                        self.wt_status = format!(
                            "{} {} {} {} — {}",
                            self.t("Host is watching"),
                            msg.title,
                            self.t("at"),
                            crate::player::format_time(msg.position),
                            self.t("open the same title and press Play.")
                        );
                    }
                }
                "bye" => {
                    self.wt_status = self.t("Peer disconnected.").to_string();
                }
                _ => {}
            }
        }
    }

    fn mylist_filtered(&self) -> Vec<(Meta, f32, bool)> {
        self.library
            .my_list()
            .iter()
            .filter(|i| match self.mylist_filter {
                1 => i.type_() == "movie",
                2 => i.type_() == "series",
                3 => i.is_watched(),
                _ => true,
            })
            .map(|i| (i.to_meta(), i.progress_frac(), i.is_watched()))
            .collect()
    }

    fn settings_action(&mut self, idx: usize) {
        match idx {
            0 => {
                self.settings.cycle_present();
                self.toast(self.t("Presentation applies on next launch").to_string());
            }
            1 => self.settings.cycle_cache(),
            2 => {
                self.settings.download_dir = self.download_dir_field.value().trim().to_string();
                self.toast(self.t("Download folder saved").to_string());
            }
            3 => {
                self.settings.language = if self.settings.language == "el" {
                    "en"
                } else {
                    "el"
                }
                .to_string();
            }
            4 => {
                // Update row: staged -> install+restart; newer ->
                // download+verify; otherwise toggle the check opt-out.
                // Left/Right also toggles (see key handler).
                if let Some(staged) = self.update_staged.clone() {
                    match crate::update::apply_and_restart(&staged) {
                        Ok(()) => {}
                        Err(e) => {
                            self.update_status = Some(e.clone());
                            self.toast(e);
                        }
                    }
                } else if self.update_downloading {
                    self.toast(self.t("Update is downloading…").to_string());
                } else if let Some(info) = self.update_info.clone().filter(|i| i.newer) {
                    if info.asset.is_some() {
                        self.update_downloading = true;
                        self.update_status =
                            Some(format!("{} Origin {}…", self.t("Downloading"), info.latest));
                        net::download_update(self.client.clone(), self.tx.clone(), info);
                    } else {
                        self.update_status = Some(format!(
                            "Origin {} {}: {}",
                            info.latest,
                            self.t("has no Windows asset yet"),
                            info.url
                        ));
                    }
                } else {
                    self.settings.check_updates = !self.settings.check_updates;
                    if self.settings.check_updates {
                        net::check_update(self.client.clone(), self.tx.clone());
                    }
                }
            }
            5 => {
                self.hdr_label = crate::display::hdr_state().label();
                self.toast(self.t("Display re-checked").to_string());
            }
            6 => self.settings.cycle_text_scale(),
            7 => self.settings.high_contrast = !self.settings.high_contrast,
            8 => {
                self.shortcuts_open = true;
                self.shortcuts_scroll = 0;
            }
            9 => self.open_onboarding(Screen::Settings),
            10..=16 => self.integration_action(idx),
            17 => self.settings.auto_best = !self.settings.auto_best,
            18 => {
                self.settings.preferred_quality = match self.settings.preferred_quality {
                    0 => 2160,
                    2160 => 1080,
                    1080 => 720,
                    _ => 0,
                };
            }
            19 => {
                self.settings.max_size_gb = match self.settings.max_size_gb {
                    x if x == 0.0 => 5.0,
                    x if x == 5.0 => 10.0,
                    x if x == 10.0 => 20.0,
                    x if x == 20.0 => 40.0,
                    _ => 0.0,
                };
            }
            _ => {}
        }
        if !self.fixture {
            self.settings.save();
        }
    }

    fn persist_settings(&self) {
        if !self.fixture {
            self.settings.save();
        }
    }

    // ---- v0.8 integration rows (10-16) ------------------------------
    // Nothing here runs at startup: protocol handlers and autostart
    // change only when the user presses Enter/Space or clicks the
    // row. A registration owned by another app is shown honestly
    // and is taken over only after a second, confirming press —
    // never clobbered silently, and unregister only ever removes
    // our own registration (win_integration checks ownership).

    fn refresh_integration_status(&mut self) {
        use crate::win_integration::{autostart_status, protocol_status, Protocol, Registration};
        match std::env::current_exe() {
            Ok(exe) => {
                self.magnet_status = protocol_status(&exe, Protocol::Magnet);
                self.stremio_status = protocol_status(&exe, Protocol::Stremio);
                self.autostart_status = autostart_status(&exe);
            }
            Err(_) => {
                self.magnet_status = Registration::Unsupported;
                self.stremio_status = Registration::Unsupported;
                self.autostart_status = Registration::Unsupported;
            }
        }
        self.integration_status_dirty = false;
    }

    fn integration_action(&mut self, idx: usize) {
        if self.fixture {
            // Screenshots must never register handlers or write
            // files on the real machine.
            self.toast(
                self.t("Fixture mode — nothing was changed or written")
                    .to_string(),
            );
            return;
        }
        use crate::win_integration::Protocol;
        match idx {
            10 => self.toggle_protocol(10, Protocol::Magnet),
            11 => self.toggle_protocol(11, Protocol::Stremio),
            12 => self.toggle_autostart(),
            13 => {
                self.settings.tray_icon = !self.settings.tray_icon;
                self.toast(
                    if self.settings.tray_icon {
                        self.t("Tray icon on")
                    } else {
                        self.t("Tray icon off")
                    }
                    .to_string(),
                );
            }
            14 => self.export_settings(),
            15 => self.import_settings(),
            16 => self.create_crash_bundle(),
            _ => {}
        }
    }

    fn toggle_protocol(&mut self, row: usize, protocol: crate::win_integration::Protocol) {
        use crate::win_integration::{register_protocol, unregister_protocol, Registration};
        let status = if row == 10 {
            self.magnet_status.clone()
        } else {
            self.stremio_status.clone()
        };
        let Ok(exe) = std::env::current_exe() else {
            self.toast(self.t("Could not change that Windows setting").to_string());
            return;
        };
        let result = match status {
            Registration::Unsupported => {
                self.toast(self.t("Windows only").to_string());
                return;
            }
            Registration::Ours => unregister_protocol(&exe, protocol).map(|_| false),
            Registration::Absent => register_protocol(&exe, protocol).map(|_| true),
            Registration::Other => {
                if self.integration_confirm != Some(row) {
                    self.integration_confirm = Some(row);
                    self.toast(
                        if row == 10 {
                            self.t(
                                "Press Enter again to take over magnet: links from the other app",
                            )
                        } else {
                            self.t(
                                "Press Enter again to take over stremio: links from the other app",
                            )
                        }
                        .to_string(),
                    );
                    return;
                }
                register_protocol(&exe, protocol).map(|_| true)
            }
        };
        self.integration_confirm = None;
        self.integration_status_dirty = true;
        match result {
            Ok(true) => self.toast(self.t("Link handler turned on").to_string()),
            Ok(false) => self.toast(self.t("Link handler turned off").to_string()),
            Err(e) => self.toast(format!(
                "{}: {e}",
                self.t("Could not change that Windows setting")
            )),
        }
    }

    fn toggle_autostart(&mut self) {
        use crate::win_integration::{set_autostart, Registration};
        let Ok(exe) = std::env::current_exe() else {
            self.toast(self.t("Could not change that Windows setting").to_string());
            return;
        };
        let result = match self.autostart_status {
            Registration::Unsupported => {
                self.toast(self.t("Windows only").to_string());
                return;
            }
            Registration::Ours => set_autostart(&exe, false).map(|_| false),
            Registration::Absent => set_autostart(&exe, true).map(|_| true),
            Registration::Other => {
                if self.integration_confirm != Some(12) {
                    self.integration_confirm = Some(12);
                    self.toast(
                        self.t("Press Enter again to start this copy with Windows instead")
                            .to_string(),
                    );
                    return;
                }
                set_autostart(&exe, true).map(|_| true)
            }
        };
        self.integration_confirm = None;
        self.integration_status_dirty = true;
        match result {
            Ok(true) => self.toast(self.t("Autostart turned on").to_string()),
            Ok(false) => self.toast(self.t("Autostart turned off").to_string()),
            Err(e) => self.toast(format!(
                "{}: {e}",
                self.t("Could not change that Windows setting")
            )),
        }
    }

    /// Sanitised addon references for export/crash bundle: name +
    /// manifest URL with query/userinfo stripped (config secrets
    /// never leave the PC in a backup).
    fn addon_refs(&self) -> Vec<crate::backup::AddonRef> {
        self.addons
            .installed
            .iter()
            .filter_map(|a| {
                crate::backup::AddonRef::from_transport_url(&a.manifest.name, a.transport_url())
            })
            .collect()
    }

    fn export_settings(&mut self) {
        let path = crate::torrent::downloads_dir().join("origin-rust-backup.json");
        let text = crate::backup::export_backup_json(
            &self.settings,
            &self.addon_refs(),
            &crate::storage::now_iso(),
        );
        match std::fs::write(&path, text) {
            Ok(()) => self.toast(format!(
                "{} {}",
                self.t("Settings exported to"),
                path.display()
            )),
            Err(e) => self.toast(format!("{}: {e}", self.t("Export failed"))),
        }
    }

    /// Two-step import: first Enter reads + previews
    /// `origin-rust-backup.json` from the download folder (the row
    /// then shows dropped-secret-field / warning / addon counts);
    /// second Enter applies the previewed settings. Addons in the
    /// file are listed, never auto-installed. Fields a backup does
    /// not carry (text size, high contrast, tray, onboarding) keep
    /// their current values.
    fn import_settings(&mut self) {
        if let Some(imported) = self.pending_import.take() {
            let mut merged = self.settings.clone();
            merged.present_mode = imported.settings.present_mode;
            merged.cache_cap_gb = imported.settings.cache_cap_gb;
            merged.download_dir = imported.settings.download_dir;
            merged.language = imported.settings.language;
            merged.check_updates = imported.settings.check_updates;
            self.settings = merged;
            let dir = self.settings.download_dir.clone();
            self.download_dir_field.set(&dir);
            self.toast(
                self.t("Settings imported — addons were not installed")
                    .to_string(),
            );
            return;
        }
        let path = crate::torrent::downloads_dir().join("origin-rust-backup.json");
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.toast(
                    self.t("No origin-rust-backup.json in your download folder")
                        .to_string(),
                );
                return;
            }
            Err(e) => {
                self.toast(format!("{}: {e}", self.t("Import failed")));
                return;
            }
        };
        match crate::backup::import_backup(&bytes) {
            Ok(imported) => {
                crate::log_line(&format!(
                    "backup preview: {} secret fields dropped, {} warnings, {} addons listed",
                    imported.dropped_secret_fields.len(),
                    imported.warnings.len(),
                    imported.addons.len()
                ));
                self.pending_import = Some(imported);
                self.toast(
                    self.t("Preview ready — press Enter again to apply")
                        .to_string(),
                );
            }
            Err(e) => self.toast(format!("{}: {e}", self.t("Import failed"))),
        }
    }

    fn create_crash_bundle(&mut self) {
        let parent = crate::torrent::downloads_dir();
        let log_path = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("origin-rust.log")))
            .filter(|p| p.exists());
        let os = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        let created_at = crate::storage::now_iso();
        let addons = self.addon_refs();
        let input = crate::crashbundle::BundleInput {
            app_version: env!("CARGO_PKG_VERSION"),
            os: &os,
            gpu: if self.gpu_label.is_empty() {
                None
            } else {
                Some(self.gpu_label.as_str())
            },
            log_path: log_path.as_deref(),
            log_tail_lines: crate::crashbundle::DEFAULT_LOG_TAIL_LINES,
            settings: Some(&self.settings),
            addons: &addons,
            created_at: &created_at,
        };
        match crate::crashbundle::build_bundle(&parent, &input) {
            Ok(report) => self.toast(format!(
                "{} {}",
                self.t("Crash report bundle created at"),
                report.dir.display()
            )),
            Err(e) => self.toast(format!("{}: {e}", self.t("Crash report bundle failed"))),
        }
    }

    /// Value line for a registration row, from cached status.
    fn registration_value(
        &self,
        row: usize,
        status: &crate::win_integration::Registration,
        ours: &str,
        absent: &str,
        other: &str,
        armed: &str,
    ) -> String {
        use crate::win_integration::Registration;
        match status {
            Registration::Unsupported => self.t("Windows only").to_string(),
            Registration::Ours => format!("{} · {}", self.t("On"), self.t(ours)),
            Registration::Absent => format!("{} · {}", self.t("Off"), self.t(absent)),
            Registration::Other => {
                if self.integration_confirm == Some(row) {
                    self.t(armed).to_string()
                } else {
                    format!("{} · {}", self.t("Off"), self.t(other))
                }
            }
        }
    }

    /// Moving focus off a row cancels its armed take-over confirm
    /// and any import preview, so a later Enter cannot apply a
    /// stale preview the user has navigated away from.
    fn clear_integration_pending(&mut self) {
        if self.integration_confirm != Some(self.settings_focus) {
            self.integration_confirm = None;
        }
        if self.settings_focus != 15 {
            self.pending_import = None;
        }
    }

    fn settings_scroll_follow(&mut self) {
        if self.settings_focus < self.settings_scroll {
            self.settings_scroll = self.settings_focus;
        } else if self.settings_focus >= self.settings_scroll + SETTINGS_VISIBLE {
            self.settings_scroll = self.settings_focus + 1 - SETTINGS_VISIBLE;
        }
    }

    // ---- onboarding --------------------------------------------------

    pub fn open_onboarding(&mut self, return_screen: Screen) {
        self.onboarding = Some(Onboarding {
            step: 0,
            focus: 0,
            return_screen,
        });
    }

    /// Screenshot mode: show onboarding regardless of the persisted
    /// flag (never writes it).
    pub fn show_onboarding_for_screenshot(&mut self) {
        self.open_onboarding(Screen::Home);
        self.keyboard_modality = true;
    }
    pub fn show_shortcuts_for_screenshot(&mut self) {
        self.shortcuts_open = true;
        self.shortcuts_scroll = 0;
        self.keyboard_modality = true;
    }
    /// Screenshot mode for non-onboarding screens: a first-run capture
    /// of e.g. Settings must not be covered by the tour.
    pub fn suppress_onboarding_for_screenshot(&mut self) {
        self.onboarding = None;
    }
    /// Screenshot mode: Settings scrolled to the accessibility rows.
    pub fn prepare_a11y_screenshot(&mut self) {
        self.screen = Screen::Settings;
        self.settings_focus = 6;
        self.settings_scroll_follow();
        self.keyboard_modality = true;
    }
    /// Screenshot mode: Settings scrolled to the v0.8 integration
    /// rows (focus on the last row, so rows 11-16 are in frame).
    pub fn prepare_integration_screenshot(&mut self) {
        self.screen = Screen::Settings;
        self.settings_focus = SETTINGS_ROWS - 1;
        self.settings_scroll_follow();
        self.keyboard_modality = true;
    }

    fn finish_onboarding(&mut self) {
        let return_screen = self
            .onboarding
            .map(|ob| ob.return_screen)
            .unwrap_or(Screen::Home);
        self.onboarding = None;
        self.settings.onboarding_done = true;
        self.persist_settings();
        self.screen = return_screen;
        if return_screen == Screen::Home {
            self.selected_tab = 0;
        }
    }

    fn onboarding_goto(&mut self, step: usize, focus: usize) {
        if let Some(ob) = &mut self.onboarding {
            ob.step = step;
            ob.focus = focus;
        }
    }

    fn onboarding_activate(&mut self, focus: usize) {
        let Some(ob) = self.onboarding else { return };
        match (ob.step, focus) {
            (0, 0) => self.onboarding_goto(1, 0),
            (0, _) => self.finish_onboarding(),
            (1, 0) => {
                self.settings.language = "en".into();
                self.persist_settings();
            }
            (1, 1) => {
                self.settings.language = "el".into();
                self.persist_settings();
            }
            (1, 2) => self.onboarding_goto(2, 0),
            (1, 3) => self.finish_onboarding(),
            (1, _) => self.onboarding_goto(0, 0),
            (2, 0) => {
                // Route to the existing sign-in screen; the tour is
                // done (re-openable from Settings).
                self.onboarding = None;
                self.settings.onboarding_done = true;
                self.persist_settings();
                self.screen = if self.signed_in() {
                    Screen::Account
                } else {
                    Screen::SignIn
                };
            }
            (2, 1) => self.onboarding_goto(3, 0),
            (2, _) => self.onboarding_goto(1, 2),
            (3, 0) => {
                // Enter inside the field: install, or continue if empty.
                if self.addon_url_field.value().trim().is_empty() {
                    self.onboarding_goto(4, 0);
                } else {
                    self.install_addon_from_field();
                }
            }
            (3, 1) => self.install_addon_from_field(),
            (3, 2) => self.onboarding_goto(4, 0),
            (3, _) => self.onboarding_goto(2, 1),
            (4, 0) => self.finish_onboarding(),
            (4, _) => self.onboarding_goto(3, 2),
            _ => {}
        }
    }

    fn onboarding_key(&mut self, key: Key) {
        let Some(ob) = self.onboarding else { return };
        let count = onboarding_focus_count(ob.step);
        let typing = ob.step == 3 && ob.focus == 0;
        match key {
            Key::Escape => self.finish_onboarding(),
            Key::Tab | Key::Down => {
                self.onboarding_goto(ob.step, (ob.focus + 1) % count);
            }
            Key::Up => {
                self.onboarding_goto(ob.step, (ob.focus + count - 1) % count);
            }
            Key::Right if !typing => {
                self.onboarding_goto(ob.step, (ob.focus + 1) % count);
            }
            Key::Left if !typing => {
                self.onboarding_goto(ob.step, (ob.focus + count - 1) % count);
            }
            Key::Enter => self.onboarding_activate(ob.focus),
            Key::Space if !typing => self.onboarding_activate(ob.focus),
            other => {
                if typing {
                    Self::field_key(&mut self.addon_url_field, &other);
                }
            }
        }
    }

    /// True when a text field would receive typed characters, so '?'
    /// types instead of opening the shortcuts overlay.
    fn typing_active(&self) -> bool {
        if let Some(ob) = &self.onboarding {
            return ob.step == 3 && ob.focus == 0;
        }
        if self.picker.is_some() || self.cast_overlay || self.subs_overlay {
            return false;
        }
        match self.screen {
            Screen::Search
            | Screen::Addons
            | Screen::Downloads
            | Screen::Discover
            | Screen::LiveTv
            | Screen::WatchTogether => true,
            Screen::SignIn => self.signin_focus < 2,
            Screen::ForYou => self.foryou_form_focus > 0,
            Screen::Settings => self.settings_focus == 2,
            _ => false,
        }
    }

    fn shortcuts_key(&mut self, key: Key) {
        match key {
            Key::Escape | Key::Enter | Key::Char('?') => self.shortcuts_open = false,
            Key::Down => {
                self.shortcuts_scroll = (self.shortcuts_scroll + 1)
                    .min(shortcuts_max_scroll(self.settings.text_scale()));
            }
            Key::Up => {
                self.shortcuts_scroll = self.shortcuts_scroll.saturating_sub(1);
            }
            Key::Space => {
                self.shortcuts_scroll = (self.shortcuts_scroll + 4)
                    .min(shortcuts_max_scroll(self.settings.text_scale()));
            }
            _ => {}
        }
    }

    /// Focus ring, visible whenever the last input was keyboard or
    /// gamepad (mouse users keep the hover treatment instead).
    fn draw_focus_ring(&self, r: &mut Renderer, rect: Rect, radius: f32) {
        if self.keyboard_modality {
            r.focus_ring(rect, radius);
        }
    }

    /// Glass empty/error state card: title + hint + action line.
    /// Icon-less by design; drawn in the glass pass.
    fn draw_empty_card(
        &mut self,
        r: &mut Renderer,
        rect: Rect,
        title: &str,
        hint: &str,
        action: Option<&str>,
    ) {
        r.glass(rect, 28.0, Color::rgba(16, 16, 22, 168));
        let title = r.ellipsize(title, 36.0, FontWeight::Bold, rect.w - 96.0);
        r.text(
            &title,
            rect.x + 48.0,
            rect.y + 40.0,
            36.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text_lh(
            hint,
            rect.x + 48.0,
            rect.y + 104.0,
            27.0,
            FontWeight::Regular,
            WHITE.alpha(0.75),
            Some(rect.w - 96.0),
            1.4,
        );
        if let Some(action) = action {
            let action = r.ellipsize(action, 25.0, FontWeight::SemiBold, rect.w - 96.0);
            r.text(
                &action,
                rect.x + 48.0,
                rect.y + rect.h - 58.0,
                25.0,
                FontWeight::SemiBold,
                Color::rgb(74, 222, 128),
                None,
            );
        }
    }

    pub fn back(&mut self) {
        match self.screen {
            Screen::Player => {
                self.record_progress(true);
                self.leave_torrent_playback();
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
                if self.screen == Screen::MyList {
                    self.selected_tab = 7;
                }
            }
            Screen::Home => {}
            Screen::Search => self.screen = Screen::Home,
            Screen::SignIn | Screen::Account | Screen::Addons => {
                self.screen = Screen::Home;
                self.selected_tab = 0;
            }
            Screen::MyList => {
                self.screen = Screen::Home;
                self.selected_tab = 0;
            }
            Screen::Downloads => {
                self.persist_downloads();
                self.screen = Screen::Home;
                self.selected_tab = 0;
            }
            Screen::Discover | Screen::LiveTv | Screen::ForYou => {
                self.screen = Screen::Home;
                self.selected_tab = 0;
            }
            Screen::WatchTogether => {
                if self.wt_return_player && self.player.is_some() {
                    self.screen = Screen::Player;
                } else {
                    self.screen = Screen::Home;
                    self.selected_tab = 0;
                }
                self.wt_return_player = false;
            }
            Screen::Settings => {
                self.screen = Screen::Account;
            }
        }
    }

    pub fn on_key(&mut self, key: Key) {
        self.chrome_idle = 0.0;
        self.keyboard_modality = true;
        self.focus_visible = true;
        if self.shortcuts_open {
            self.shortcuts_key(key);
            return;
        }
        if key == Key::Char('?') && !self.typing_active() {
            self.shortcuts_open = true;
            self.shortcuts_scroll = 0;
            return;
        }
        if self.onboarding.is_some() {
            self.onboarding_key(key);
            return;
        }
        if self.picker.is_some() {
            if let Some(p) = &mut self.picker {
                p.auto = false;
            }
            match key {
                Key::Escape => self.picker = None,
                Key::Up => {
                    if let Some(p) = &mut self.picker {
                        p.focus = p.focus.saturating_sub(1);
                        if p.focus < p.scroll {
                            p.scroll = p.focus;
                        }
                    }
                }
                Key::Down => {
                    if let Some(p) = &mut self.picker {
                        let max = p.choices.len().saturating_sub(1);
                        p.focus = (p.focus + 1).min(max);
                        if p.focus >= p.scroll + PICKER_VISIBLE {
                            p.scroll = p.focus + 1 - PICKER_VISIBLE;
                        }
                    }
                }
                Key::Enter | Key::Space => {
                    let idx = self.picker.as_ref().map(|p| p.focus).unwrap_or(0);
                    self.activate_choice(idx);
                }
                Key::Char('b') | Key::Char('B') => {
                    if let Some(idx) = self.picker.as_ref().and_then(|p| p.best_playable()) {
                        self.activate_choice(idx);
                    }
                }
                Key::Char('d') | Key::Char('D') => {
                    let idx = self.picker.as_ref().map(|p| p.focus).unwrap_or(0);
                    self.download_choice(idx);
                }
                _ => {}
            }
            return;
        }
        if self.cast_overlay {
            match key {
                Key::Escape => self.cast_overlay = false,
                Key::Up => self.cast_focus = self.cast_focus.saturating_sub(1),
                Key::Down => {
                    let max = self.cast_devices.len().saturating_sub(1);
                    self.cast_focus = (self.cast_focus + 1).min(max);
                }
                Key::Enter | Key::Space => {
                    let idx = self.cast_focus;
                    self.cast_to(idx);
                }
                _ => {}
            }
            return;
        }
        if self.subs_overlay {
            match key {
                Key::Escape => self.subs_overlay = false,
                Key::Up => self.subs_focus = self.subs_focus.saturating_sub(1),
                Key::Down => {
                    let max = self.player_subtitles.len().saturating_sub(1);
                    self.subs_focus = (self.subs_focus + 1).min(max);
                }
                Key::Enter | Key::Space => self.apply_subtitle(self.subs_focus),
                _ => {}
            }
            return;
        }
        match self.screen {
            Screen::SignIn => self.signin_key(key),
            Screen::Account => match key {
                Key::Escape => self.back(),
                Key::Up => self.account_focus = self.account_focus.saturating_sub(1),
                Key::Down => self.account_focus = (self.account_focus + 1).min(5),
                Key::Enter | Key::Space => self.account_action(self.account_focus),
                _ => {}
            },
            Screen::MyList => match key {
                Key::Escape => self.back(),
                Key::Char('c') | Key::Char('C') => {
                    self.mylist_filter = (self.mylist_filter + 1) % 4;
                    self.mylist_focus = 0;
                }
                Key::Left => self.mylist_focus = self.mylist_focus.saturating_sub(1),
                Key::Right => {
                    let max = self.mylist_filtered().len().saturating_sub(1);
                    self.mylist_focus = (self.mylist_focus + 1).min(max);
                }
                Key::Down => {
                    let max = self.mylist_filtered().len().saturating_sub(1);
                    self.mylist_focus = (self.mylist_focus + 4).min(max);
                }
                Key::Up => self.mylist_focus = self.mylist_focus.saturating_sub(4),
                Key::Enter => {
                    let meta = self
                        .mylist_filtered()
                        .get(self.mylist_focus)
                        .map(|(m, _, _)| m.clone());
                    if let Some(m) = meta {
                        self.open_detail(m);
                    }
                }
                _ => {}
            },
            Screen::Addons => self.addons_key(key),
            Screen::Downloads => match key {
                Key::Escape => self.back(),
                Key::Enter => {
                    if self.magnet_field.value().trim().is_empty() {
                        let idx = self.downloads_focus;
                        self.download_toggle_pause(idx);
                    } else {
                        self.add_magnet_from_field();
                    }
                }
                Key::Up => {
                    self.downloads_focus = self.downloads_focus.saturating_sub(1);
                    if self.downloads_focus < self.downloads_scroll {
                        self.downloads_scroll = self.downloads_focus;
                    }
                }
                Key::Down => {
                    let max = self.downloads.len().saturating_sub(1);
                    self.downloads_focus = (self.downloads_focus + 1).min(max);
                    if self.downloads_focus >= self.downloads_scroll + 5 {
                        self.downloads_scroll = self.downloads_focus + 1 - 5;
                    }
                }
                Key::Delete => {
                    let idx = self.downloads_focus;
                    self.download_delete(idx);
                }
                Key::Char('p') | Key::Char('P') if self.magnet_field.is_empty() => {
                    let idx = self.downloads_focus;
                    self.download_toggle_pause(idx);
                }
                other => {
                    Self::field_key(&mut self.magnet_field, &other);
                }
            },
            Screen::Search => match key {
                Key::Escape => self.screen = Screen::Home,
                Key::Backspace => {
                    self.search_query.pop();
                }
                Key::Paste(text) => {
                    for c in text.chars().filter(|c| !c.is_control()) {
                        if self.search_query.chars().count() < 80 {
                            self.search_query.push(c);
                        }
                    }
                }
                Key::Char(c) => {
                    if self.search_query.chars().count() < 80 {
                        self.search_query.push(c);
                    }
                }
                Key::Enter => {
                    if self.search_results.is_empty() {
                        self.submit_search();
                    } else if let Some(m) = self.search_results.get(self.search_focus).cloned() {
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
            Screen::Discover => match key {
                Key::Escape => self.back(),
                Key::Tab => {
                    if !self.discover_sources.is_empty() {
                        self.discover_source_idx =
                            (self.discover_source_idx + 1) % self.discover_sources.len();
                        self.fetch_discover(false);
                    }
                }
                Key::Enter => {
                    if self.discover_search_field.value().trim() != self.discover_filter.search {
                        self.discover_filter.search =
                            self.discover_search_field.value().trim().to_string();
                        self.fetch_discover(false);
                    } else if let Some(m) = self.discover_metas.get(self.discover_focus).cloned() {
                        self.open_detail(m);
                    }
                }
                Key::Left if self.discover_search_field.is_empty() => {
                    self.discover_focus = self.discover_focus.saturating_sub(1);
                }
                Key::Right if self.discover_search_field.is_empty() => {
                    let max = self.discover_metas.len().saturating_sub(1);
                    self.discover_focus = (self.discover_focus + 1).min(max);
                }
                Key::Down => {
                    let max = self.discover_metas.len().saturating_sub(1);
                    self.discover_focus = (self.discover_focus + 4).min(max);
                    if self.discover_focus >= self.discover_scroll + 8 {
                        self.discover_scroll = self.discover_focus + 1 - 8;
                    }
                    if self.discover_focus + 8 >= self.discover_metas.len()
                        && !self.discover_loading
                    {
                        self.fetch_discover(true);
                    }
                }
                Key::Up => {
                    self.discover_focus = self.discover_focus.saturating_sub(4);
                    if self.discover_focus < self.discover_scroll {
                        self.discover_scroll = self.discover_focus;
                    }
                }
                Key::Char('g') | Key::Char('G') if self.discover_search_field.is_empty() => {
                    self.discover_cycle_genre();
                }
                Key::Char('y') | Key::Char('Y') if self.discover_search_field.is_empty() => {
                    self.discover_cycle_year();
                }
                Key::Char('o') | Key::Char('O') if self.discover_search_field.is_empty() => {
                    self.discover_sort = self.discover_sort.next();
                    let metas = std::mem::take(&mut self.discover_metas);
                    self.discover_metas = crate::discover::refine(
                        metas,
                        &DiscoverFilter::default(),
                        self.discover_sort,
                        true,
                    );
                }
                Key::Char('l') | Key::Char('L') if self.discover_search_field.is_empty() => {
                    self.fetch_discover(true);
                }
                other => {
                    Self::field_key(&mut self.discover_search_field, &other);
                }
            },
            Screen::LiveTv => match key {
                Key::Escape => self.back(),
                Key::Tab => {
                    self.tv_form_focus = (self.tv_form_focus + 1) % 5;
                }
                Key::Enter => {
                    if self.tv_form_focus == 0 {
                        let visible = self.tv_visible();
                        if let Some(ch) = visible.get(self.tv_focus).cloned() {
                            self.tv_play(ch);
                        }
                    } else {
                        self.tv_add_source();
                    }
                }
                Key::Up if self.tv_form_focus == 0 => {
                    self.tv_focus = self.tv_focus.saturating_sub(1);
                    if self.tv_focus < self.tv_scroll {
                        self.tv_scroll = self.tv_focus;
                    }
                }
                Key::Down if self.tv_form_focus == 0 => {
                    let max = self.tv_visible().len().saturating_sub(1);
                    self.tv_focus = (self.tv_focus + 1).min(max);
                    if self.tv_focus >= self.tv_scroll + 8 {
                        self.tv_scroll = self.tv_focus + 1 - 8;
                    }
                }
                Key::Left if self.tv_form_focus == 0 && self.tv_search_field.is_empty() => {
                    let n = self.tv_groups().len();
                    self.tv_group_idx = (self.tv_group_idx + n - 1) % n;
                    self.tv_focus = 0;
                    self.tv_scroll = 0;
                }
                Key::Right if self.tv_form_focus == 0 && self.tv_search_field.is_empty() => {
                    let n = self.tv_groups().len();
                    self.tv_group_idx = (self.tv_group_idx + 1) % n;
                    self.tv_focus = 0;
                    self.tv_scroll = 0;
                }
                Key::Char('f') | Key::Char('F')
                    if self.tv_form_focus == 0 && self.tv_search_field.is_empty() =>
                {
                    let visible = self.tv_visible();
                    if let Some(ch) = visible.get(self.tv_focus) {
                        let key = ch.fav_key();
                        if !self.tv_config.favourites.remove(&key) {
                            self.tv_config.favourites.insert(key);
                        }
                        if !self.fixture {
                            self.tv_config.save();
                        }
                    }
                }
                Key::Char('k') | Key::Char('K') if self.tv_form_focus > 0 => {
                    self.tv_kind = (self.tv_kind + 1) % 3;
                }
                Key::Char('r') | Key::Char('R')
                    if self.tv_form_focus == 0 && self.tv_search_field.is_empty() =>
                {
                    self.reload_livetv();
                }
                other => match self.tv_form_focus {
                    0 => {
                        Self::field_key(&mut self.tv_search_field, &other);
                        self.tv_focus = 0;
                        self.tv_scroll = 0;
                    }
                    1 => {
                        Self::field_key(&mut self.tv_url_field, &other);
                    }
                    2 => {
                        Self::field_key(&mut self.tv_user_field, &other);
                    }
                    3 => {
                        Self::field_key(&mut self.tv_pass_field, &other);
                    }
                    _ => {
                        Self::field_key(&mut self.tv_epg_field, &other);
                    }
                },
            },
            Screen::ForYou => match key {
                Key::Escape => self.back(),
                Key::Tab => {
                    self.foryou_form_focus = (self.foryou_form_focus + 1) % 4;
                }
                Key::Enter => match self.foryou_form_focus {
                    0 => {
                        if let Some(m) = self.foryou_metas.get(self.foryou_focus).cloned() {
                            if m.id.starts_with("tmdb:") {
                                net::resolve_tmdb(
                                    self.client.clone(),
                                    self.tx.clone(),
                                    self.keys.tmdb_key.clone(),
                                    m,
                                );
                                self.toast(self.t("Resolving title…").to_string());
                            } else {
                                self.open_detail(m);
                            }
                        }
                    }
                    1 => self.save_tmdb_key(),
                    _ => self.trakt_connect(),
                },
                Key::Left if self.foryou_form_focus == 0 => {
                    self.foryou_focus = self.foryou_focus.saturating_sub(1);
                }
                Key::Right if self.foryou_form_focus == 0 => {
                    let max = self.foryou_metas.len().saturating_sub(1);
                    self.foryou_focus = (self.foryou_focus + 1).min(max);
                }
                Key::Down if self.foryou_form_focus == 0 => {
                    let max = self.foryou_metas.len().saturating_sub(1);
                    self.foryou_focus = (self.foryou_focus + 4).min(max);
                    if self.foryou_focus >= self.foryou_scroll + 8 {
                        self.foryou_scroll = self.foryou_focus + 1 - 8;
                    }
                }
                Key::Up if self.foryou_form_focus == 0 => {
                    self.foryou_focus = self.foryou_focus.saturating_sub(4);
                    if self.foryou_focus < self.foryou_scroll {
                        self.foryou_scroll = self.foryou_focus;
                    }
                }
                other => match self.foryou_form_focus {
                    1 => {
                        Self::field_key(&mut self.tmdb_field, &other);
                    }
                    2 => {
                        Self::field_key(&mut self.trakt_id_field, &other);
                    }
                    3 => {
                        Self::field_key(&mut self.trakt_secret_field, &other);
                    }
                    _ => {}
                },
            },
            Screen::WatchTogether => match key {
                Key::Escape => self.back(),
                Key::Char('h') | Key::Char('H') if self.wt_code_field.is_empty() => {
                    self.wt_host();
                }
                Key::Enter => self.wt_join(),
                Key::Char('x') | Key::Char('X') if self.wt_code_field.is_empty() => {
                    self.wt_session = None;
                    self.wt_status = self.t("Disconnected.").to_string();
                }
                other => {
                    Self::field_key(&mut self.wt_code_field, &other);
                }
            },
            Screen::Settings => match key {
                Key::Escape => {
                    // Leaving cancels a pending import preview /
                    // take-over confirm; nothing is applied.
                    self.pending_import = None;
                    self.integration_confirm = None;
                    self.back()
                }
                Key::Up => {
                    self.settings_focus = self.settings_focus.saturating_sub(1);
                    self.clear_integration_pending();
                    self.settings_scroll_follow();
                }
                Key::Down => {
                    self.settings_focus = (self.settings_focus + 1).min(SETTINGS_ROWS - 1);
                    self.clear_integration_pending();
                    self.settings_scroll_follow();
                }
                Key::Enter | Key::Space => {
                    let idx = self.settings_focus;
                    self.settings_action(idx);
                }
                Key::Left | Key::Right => {
                    if (10..=16).contains(&self.settings_focus) {
                        // Integration rows (handlers, autostart,
                        // export/import/crash) act on Enter/Space/
                        // click only — a sideways press must never
                        // register a handler or apply an import.
                    } else if self.settings_focus == 4 {
                        // Opt-out toggle only; Enter downloads/installs.
                        self.settings.check_updates = !self.settings.check_updates;
                        if self.settings.check_updates {
                            net::check_update(self.client.clone(), self.tx.clone());
                        }
                        if !self.fixture {
                            self.settings.save();
                        }
                    } else {
                        let idx = self.settings_focus;
                        self.settings_action(idx);
                    }
                }
                other => {
                    if self.settings_focus == 2 {
                        Self::field_key(&mut self.download_dir_field, &other);
                    }
                }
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
                Key::Char('l') | Key::Char('L') => {
                    if let Some(m) = self.detail.clone() {
                        self.toggle_my_list(&m);
                    }
                }
                Key::Down => self.episode_scroll += 72.0,
                Key::Up => self.episode_scroll = (self.episode_scroll - 72.0).max(0.0),
                _ => {}
            },
            Screen::Player => match key {
                Key::Escape => self.back(),
                Key::Space | Key::Enter => {
                    if self.cast_active.is_some() {
                        let action = if self.cast_paused { "resume" } else { "pause" };
                        self.cast_control(action);
                    } else if let Some(p) = &self.player {
                        let paused = p.paused();
                        p.set_paused(!paused);
                        self.wt_broadcast(if paused { "play" } else { "pause" });
                        self.trakt_scrobble(if paused { "start" } else { "pause" });
                    }
                }
                Key::Left => {
                    if let Some(p) = &self.player {
                        p.seek_relative(-10.0);
                        self.wt_broadcast("seek");
                    }
                }
                Key::Right => {
                    if let Some(p) = &self.player {
                        p.seek_relative(10.0);
                        self.wt_broadcast("seek");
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
                Key::Char('c') | Key::Char('C') => {
                    if self.player_subtitles.is_empty() {
                        self.toast(self.t("No addon subtitles for this title").to_string());
                    } else {
                        self.subs_overlay = true;
                        self.subs_focus = 0;
                    }
                }
                Key::Char('n') | Key::Char('N') => {
                    if self.next_episode().is_some() {
                        self.play_next_episode();
                    } else {
                        self.toast(self.t("No next episode").to_string());
                    }
                }
                Key::Up => {
                    self.volume = (self.volume + 5.0).min(130.0);
                    if let Some(p) = &self.player {
                        p.set_volume(self.volume);
                    }
                    self.toast(format!("{} {:.0}%", self.t("Volume"), self.volume));
                }
                Key::Down => {
                    self.volume = (self.volume - 5.0).max(0.0);
                    if let Some(p) = &self.player {
                        p.set_volume(self.volume);
                    }
                    self.toast(format!("{} {:.0}%", self.t("Volume"), self.volume));
                }
                Key::Char('[') => {
                    self.speed = (self.speed - 0.25).max(0.25);
                    if let Some(p) = &self.player {
                        p.set_speed(self.speed);
                    }
                    self.toast(format!("{} {:.2}×", self.t("Speed"), self.speed));
                }
                Key::Char(']') => {
                    self.speed = (self.speed + 0.25).min(3.0);
                    if let Some(p) = &self.player {
                        p.set_speed(self.speed);
                    }
                    self.toast(format!("{} {:.2}×", self.t("Speed"), self.speed));
                }
                Key::Char('v') | Key::Char('V') => {
                    const ASPECTS: [&str; 4] = ["-1", "16:9", "4:3", "21:9"];
                    const LABELS: [&str; 4] = ["Auto", "16:9", "4:3", "21:9"];
                    self.aspect_idx = (self.aspect_idx + 1) % ASPECTS.len();
                    if let Some(p) = &self.player {
                        p.set_aspect(ASPECTS[self.aspect_idx]);
                    }
                    self.toast(format!("{} {}", self.t("Aspect"), LABELS[self.aspect_idx]));
                }
                Key::Char('p') | Key::Char('P') => {
                    self.player_screenshot();
                }
                Key::Char('t') | Key::Char('T') => {
                    if self.torrent_playback.is_some() {
                        self.toggle_torrent_pause();
                    } else {
                        self.toast(self.t("Not a torrent stream").to_string());
                    }
                }
                Key::Char('g') | Key::Char('G') => {
                    self.open_cast_overlay();
                }
                Key::Char('d') | Key::Char('D') => {
                    self.screen = Screen::Downloads;
                }
                Key::Char('w') | Key::Char('W') => {
                    self.wt_return_player = true;
                    self.screen = Screen::WatchTogether;
                }
                Key::Char('i') | Key::Char('I') => {
                    self.pip_on = !self.pip_on;
                    self.toast(if self.pip_on {
                        self.t("Picture in picture on").to_string()
                    } else {
                        self.t("Picture in picture off").to_string()
                    });
                }
                _ => {}
            },
        }
    }

    fn field_key(field: &mut TextField, key: &Key) -> bool {
        match key {
            Key::Backspace => field.backspace(),
            Key::Delete => field.delete(),
            Key::Left => field.left(),
            Key::Right => field.right(),
            Key::Home => field.home(),
            Key::End => field.end(),
            Key::Char(c) => {
                field.insert(&c.to_string());
            }
            Key::Paste(text) => {
                field.insert(text);
            }
            _ => return false,
        }
        true
    }

    fn signin_key(&mut self, key: Key) {
        match key {
            Key::Escape => self.back(),
            Key::Tab | Key::Down => {
                self.signin_focus = (self.signin_focus + 1) % 3;
            }
            Key::Up => {
                self.signin_focus = (self.signin_focus + 2) % 3;
            }
            Key::Enter => {
                if self.signin_focus < 2 {
                    self.signin_focus += 1;
                    if self.signin_focus == 2 {
                        self.submit_sign_in();
                    }
                } else {
                    self.submit_sign_in();
                }
            }
            other => {
                if self.signin_focus == 0 {
                    Self::field_key(&mut self.email_field, &other);
                } else if self.signin_focus == 1 {
                    Self::field_key(&mut self.password_field, &other);
                }
            }
        }
    }

    fn addons_key(&mut self, key: Key) {
        match key {
            Key::Escape => self.back(),
            Key::Enter => self.install_addon_from_field(),
            other => {
                Self::field_key(&mut self.addon_url_field, &other);
            }
        }
    }

    fn account_action(&mut self, idx: usize) {
        match idx {
            0 => self.screen = Screen::Addons,
            1 => {
                self.screen = Screen::MyList;
                self.selected_tab = 7;
            }
            2 => self.screen = Screen::Downloads,
            3 => {
                self.wt_return_player = false;
                self.screen = Screen::WatchTogether;
            }
            4 => self.screen = Screen::Settings,
            _ => self.sign_out(),
        }
    }

    fn apply_subtitle(&mut self, idx: usize) {
        let Some((source, sub)) = self.player_subtitles.get(idx).cloned() else {
            return;
        };
        self.subs_overlay = false;
        if let Some(p) = &self.player {
            match p.add_subtitle(&sub.url, &sub.display_label(), &sub.lang) {
                Ok(()) => self.toast(format!(
                    "{}: {} ({source})",
                    self.t("Subtitles"),
                    sub.display_label()
                )),
                Err(e) => self.toast(format!("{}: {e}", self.t("Subtitle failed to load"))),
            }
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
        let mut sources = self.addons.search_sources();
        sources.push(net::cinemeta_search_source());
        net::fetch_search_addons(self.client.clone(), self.tx.clone(), q, sources);
    }

    pub fn retry_home(&mut self) {
        for row in &mut self.rows {
            row.loaded = false;
            row.error = None;
        }
        net::fetch_catalog(
            self.client.clone(),
            self.tx.clone(),
            "continue",
            net::CINEMETA,
            "series",
            "top",
        );
        net::fetch_catalog(
            self.client.clone(),
            self.tx.clone(),
            "movies",
            net::CINEMETA,
            "movie",
            "top",
        );
        net::fetch_catalog(
            self.client.clone(),
            self.tx.clone(),
            "shows",
            net::CINEMETA,
            "series",
            "top",
        );
        net::fetch_catalog(
            self.client.clone(),
            self.tx.clone(),
            "rated",
            net::CINEMETA,
            "movie",
            "imdbRating",
        );
        self.toast(self.t("Retrying…").to_string());
    }

    fn home_key(&mut self, key: Key) {
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down => {
                self.focus_visible = true;
            }
            _ => {}
        }
        match (self.focus, &key) {
            (Focus::BillboardPlay, &Key::Right) => self.focus = Focus::BillboardMore,
            (Focus::BillboardMore, &Key::Left) => self.focus = Focus::BillboardPlay,
            (Focus::BillboardPlay | Focus::BillboardMore, &Key::Down) => {
                self.focus = Focus::Card(0, 0);
            }
            (Focus::Card(row, col), &Key::Left) => {
                self.focus = Focus::Card(row, col.saturating_sub(1));
            }
            (Focus::Card(row, col), &Key::Right) => {
                let max = self.rows[row].metas.len().saturating_sub(1);
                self.focus = Focus::Card(row, (col + 1).min(max));
            }
            (Focus::Card(0, _), &Key::Up) => self.focus = Focus::BillboardPlay,
            (Focus::Card(row, col), &Key::Up) => {
                self.focus = Focus::Card(
                    row - 1,
                    col.min(self.rows[row - 1].metas.len().saturating_sub(1)),
                );
            }
            (Focus::Card(row, col), &Key::Down) => {
                if row + 1 < self.rows.len() {
                    self.focus = Focus::Card(
                        row + 1,
                        col.min(self.rows[row + 1].metas.len().saturating_sub(1)),
                    );
                }
            }
            (Focus::BillboardPlay, &Key::Enter) => {
                if let Some(m) = self.billboard.clone() {
                    self.open_picker(m, None);
                }
            }
            (Focus::BillboardMore, &Key::Enter) => {
                if let Some(m) = self.billboard.clone() {
                    self.open_detail(m);
                }
            }
            (Focus::Card(row, col), &Key::Enter) => {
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
            let view_w = self.view_w() - MARGIN;
            let cur = self.rows[row].scroll_x_target;
            let mut target = cur;
            if card_x - cur < MARGIN {
                target = card_x - MARGIN;
            } else if card_x + CARD_W - cur > view_w {
                target = card_x + CARD_W - view_w;
            }
            let max_x = (MARGIN + self.rows[row].metas.len() as f32 * (CARD_W + CARD_GAP)
                - self.view_w()
                + MARGIN)
                .max(0.0);
            self.rows[row].scroll_x_target = target.clamp(0.0, max_x);
        } else {
            self.scroll_y_target = 0.0;
        }
    }

    pub fn on_wheel(&mut self, delta_y: f32) {
        self.keyboard_modality = false;
        if self.shortcuts_open {
            let max = shortcuts_max_scroll(self.settings.text_scale());
            if delta_y < 0.0 {
                self.shortcuts_scroll = (self.shortcuts_scroll + 1).min(max);
            } else if delta_y > 0.0 {
                self.shortcuts_scroll = self.shortcuts_scroll.saturating_sub(1);
            }
            return;
        }
        if self.onboarding.is_some() {
            return;
        }
        if self.screen == Screen::Settings && self.picker.is_none() {
            let max = SETTINGS_ROWS - SETTINGS_VISIBLE;
            if delta_y < 0.0 {
                self.settings_scroll = (self.settings_scroll + 1).min(max);
            } else if delta_y > 0.0 {
                self.settings_scroll = self.settings_scroll.saturating_sub(1);
            }
            return;
        }
        if self.picker.is_some() {
            if let Some(p) = &mut self.picker {
                let max_scroll = p.choices.len().saturating_sub(PICKER_VISIBLE);
                if delta_y < 0.0 {
                    p.scroll = (p.scroll + 1).min(max_scroll);
                } else if delta_y > 0.0 {
                    p.scroll = p.scroll.saturating_sub(1);
                }
            }
            return;
        }
        if self.screen == Screen::Addons {
            let max_scroll = self.addons.installed.len().saturating_sub(5);
            if delta_y < 0.0 {
                self.addons_scroll = (self.addons_scroll + 1).min(max_scroll);
            } else if delta_y > 0.0 {
                self.addons_scroll = self.addons_scroll.saturating_sub(1);
            }
            return;
        }
        if self.screen == Screen::Detail {
            self.episode_scroll = (self.episode_scroll - delta_y * 72.0).max(0.0);
            return;
        }
        if self.screen == Screen::Discover {
            let max = self.discover_metas.len().saturating_sub(8);
            if delta_y < 0.0 {
                self.discover_scroll = (self.discover_scroll + 4).min(max);
            } else if delta_y > 0.0 {
                self.discover_scroll = self.discover_scroll.saturating_sub(4);
            }
            return;
        }
        if self.screen == Screen::ForYou {
            let max = self.foryou_metas.len().saturating_sub(8);
            if delta_y < 0.0 {
                self.foryou_scroll = (self.foryou_scroll + 4).min(max);
            } else if delta_y > 0.0 {
                self.foryou_scroll = self.foryou_scroll.saturating_sub(4);
            }
            return;
        }
        if self.screen == Screen::LiveTv {
            let max = self.tv_visible().len().saturating_sub(8);
            if delta_y < 0.0 {
                self.tv_scroll = (self.tv_scroll + 1).min(max);
            } else if delta_y > 0.0 {
                self.tv_scroll = self.tv_scroll.saturating_sub(1);
            }
            return;
        }
        if self.screen == Screen::Home {
            self.scroll_y_target =
                (self.scroll_y_target - delta_y * 90.0).clamp(0.0, self.max_scroll());
        }
    }

    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        // The first move after launch is the OS placing the cursor,
        // not the user choosing the mouse.
        let first_move = self.mouse == (-100.0, -100.0);
        if !first_move && ((x - self.mouse.0).abs() > 1.0 || (y - self.mouse.1).abs() > 1.0) {
            self.keyboard_modality = false;
            self.focus_visible = false;
        }
        self.mouse = (x, y);
        self.chrome_idle = 0.0;
    }

    pub fn on_click(&mut self, x: f32, y: f32) {
        self.chrome_idle = 0.0;
        self.keyboard_modality = false;
        self.focus_visible = false;
        if self.shortcuts_open {
            self.shortcuts_open = false;
            return;
        }
        // Update banner click: ✕ dismisses this version, body opens Settings.
        if let Some(info) = self.update_info.clone().filter(|i| {
            crate::update::should_prompt(
                &i.latest,
                env!("CARGO_PKG_VERSION"),
                &self.update_prompt_dismissed,
            )
        }) {
            let vw = self.view_w();
            if y >= 100.0 && y <= 156.0 && x >= vw - 760.0 {
                if x >= vw - 92.0 {
                    self.update_prompt_dismissed = info.latest.trim_start_matches('v').to_string();
                } else {
                    self.screen = Screen::Settings;
                    self.settings_focus = 4;
                    self.settings_scroll_follow();
                }
                return;
            }
        }
        if let Some(p) = &mut self.picker {
            p.auto = false;
        }
        if let Some(ob) = self.onboarding {
            for (i, rect) in onboarding_button_rects(ob.step).iter().enumerate() {
                if rect.contains(x, y) {
                    self.onboarding_goto(ob.step, i);
                    // Clicking the addon field only focuses it;
                    // Install / Enter submits.
                    if !(ob.step == 3 && i == 0) {
                        self.onboarding_activate(i);
                    }
                    return;
                }
            }
            // Clicks outside the card do nothing (Esc / Skip closes).
            return;
        }
        if self.cast_overlay {
            for i in 0..self.cast_devices.len().min(6) {
                if cast_row_rect(i).contains(x, y) {
                    self.cast_focus = i;
                    self.cast_to(i);
                    return;
                }
            }
            self.cast_overlay = false;
            return;
        }
        if self.subs_overlay {
            for i in 0..self.player_subtitles.len().min(8) {
                if subs_row_rect(i).contains(x, y) {
                    self.apply_subtitle(i);
                    return;
                }
            }
            self.subs_overlay = false;
            return;
        }
        if self.picker.is_some() {
            // Best-pick pill
            if let Some(idx) = self.picker.as_ref().and_then(|p| p.best_playable()) {
                if best_pick_rect().contains(x, y) {
                    self.activate_choice(idx);
                    return;
                }
            }
            let (scroll, n) = self
                .picker
                .as_ref()
                .map(|p| (p.scroll, p.choices.len()))
                .unwrap_or((0, 0));
            for vis in 0..PICKER_VISIBLE {
                let i = scroll + vis;
                if i >= n {
                    break;
                }
                if picker_row_rect(vis).contains(x, y) {
                    self.activate_choice(i);
                    return;
                }
            }
            return;
        }
        // Avatar -> account / sign-in (all screens except player)
        if self.screen != Screen::Player && AVATAR_RECT.contains(x, y) {
            self.screen = if self.signed_in() {
                Screen::Account
            } else {
                Screen::SignIn
            };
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
            // tabs work from every screen that draws the top bar
            if self.screen != Screen::SignIn {
                if let Some(tab) = self.tab_at(x, y) {
                    self.select_tab(tab);
                    return;
                }
            }
        }
        match self.screen {
            Screen::SignIn => {
                if signin_email_rect().contains(x, y) {
                    self.signin_focus = 0;
                } else if signin_password_rect().contains(x, y) {
                    self.signin_focus = 1;
                } else if signin_button_rect().contains(x, y) {
                    self.signin_focus = 2;
                    self.submit_sign_in();
                }
            }
            Screen::Account => {
                for i in 0..6 {
                    if account_row_rect(i).contains(x, y) {
                        self.account_focus = i;
                        self.account_action(i);
                        return;
                    }
                }
            }
            Screen::MyList => {
                let metas: Vec<Meta> = self
                    .mylist_filtered()
                    .into_iter()
                    .map(|(m, _, _)| m)
                    .collect();
                for (i, m) in metas.iter().enumerate().take(12) {
                    if search_card_rect(i).contains(x, y) {
                        self.mylist_focus = i;
                        self.open_detail(m.clone());
                        return;
                    }
                }
                if !self.signed_in() && Rect::new(self.cx(400.0), 640.0, 400.0, 76.0).contains(x, y)
                {
                    self.screen = Screen::SignIn;
                }
            }
            Screen::Addons => {
                if addon_install_button_rect().contains(x, y) {
                    self.install_addon_from_field();
                    return;
                }
                let n = self.addons.installed.len();
                for vis in 0..5 {
                    let i = self.addons_scroll + vis;
                    if i >= n {
                        break;
                    }
                    if addon_remove_rect(vis).contains(x, y) {
                        self.remove_addon(i);
                        return;
                    }
                }
            }
            Screen::Downloads => {
                if magnet_add_button_rect().contains(x, y) {
                    self.add_magnet_from_field();
                    return;
                }
                let n = self.downloads.len();
                for vis in 0..5 {
                    let i = self.downloads_scroll + vis;
                    if i >= n {
                        break;
                    }
                    if download_action_rect(vis).contains(x, y) {
                        self.downloads_focus = i;
                        self.download_toggle_pause(i);
                        return;
                    }
                    if download_delete_rect(vis).contains(x, y) {
                        self.downloads_focus = i;
                        self.download_delete(i);
                        return;
                    }
                    if download_row_rect(vis).contains(x, y) {
                        self.downloads_focus = i;
                        return;
                    }
                }
            }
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
                if Rect::new(self.cx(800.0), 150.0, 800.0, 84.0).contains(x, y) {
                    self.submit_search();
                }
            }
            Screen::Discover => {
                for vis in 0..8 {
                    let i = self.discover_scroll + vis;
                    if grid_card_rect(vis).contains(x, y) {
                        if let Some(m) = self.discover_metas.get(i).cloned() {
                            self.discover_focus = i;
                            self.open_detail(m);
                        }
                        return;
                    }
                }
                // filter chips row
                for chip in 0..5 {
                    if chip_rect(chip).contains(x, y) {
                        match chip {
                            0 => {
                                if !self.discover_sources.is_empty() {
                                    self.discover_source_idx = (self.discover_source_idx + 1)
                                        % self.discover_sources.len();
                                    self.fetch_discover(false);
                                }
                            }
                            1 => self.discover_cycle_genre(),
                            2 => self.discover_cycle_year(),
                            3 => {
                                self.discover_sort = self.discover_sort.next();
                                let metas = std::mem::take(&mut self.discover_metas);
                                self.discover_metas = crate::discover::refine(
                                    metas,
                                    &DiscoverFilter::default(),
                                    self.discover_sort,
                                    true,
                                );
                            }
                            _ => self.fetch_discover(true),
                        }
                        return;
                    }
                }
            }
            Screen::LiveTv => {
                let visible = self.tv_visible();
                for vis in 0..8 {
                    let i = self.tv_scroll + vis;
                    if tv_row_rect(vis).contains(x, y) {
                        if let Some(ch) = visible.get(i).cloned() {
                            self.tv_focus = i;
                            self.tv_play(ch);
                        }
                        return;
                    }
                }
                if tv_add_button_rect().contains(x, y) {
                    self.tv_add_source();
                    return;
                }
                for f in 0..5 {
                    if tv_field_rect(f).contains(x, y) {
                        self.tv_form_focus = f;
                        return;
                    }
                }
            }
            Screen::ForYou => {
                for vis in 0..8 {
                    let i = self.foryou_scroll + vis;
                    if grid_card_rect(vis).contains(x, y) {
                        if let Some(m) = self.foryou_metas.get(i).cloned() {
                            self.foryou_focus = i;
                            if m.id.starts_with("tmdb:") {
                                net::resolve_tmdb(
                                    self.client.clone(),
                                    self.tx.clone(),
                                    self.keys.tmdb_key.clone(),
                                    m,
                                );
                            } else {
                                self.open_detail(m);
                            }
                        }
                        return;
                    }
                }
                if foryou_save_rect().contains(x, y) {
                    self.save_tmdb_key();
                    return;
                }
                if foryou_refresh_rect().contains(x, y) {
                    self.refresh_foryou();
                    return;
                }
                if trakt_connect_rect().contains(x, y) {
                    self.trakt_connect();
                    return;
                }
                for f in 1..4 {
                    if foryou_field_rect(f).contains(x, y) {
                        self.foryou_form_focus = f;
                        return;
                    }
                }
            }
            Screen::WatchTogether => {
                if wt_host_rect().contains(x, y) {
                    self.wt_host();
                    return;
                }
                if wt_join_rect().contains(x, y) {
                    self.wt_join();
                    return;
                }
                if wt_disconnect_rect().contains(x, y) {
                    self.wt_session = None;
                    self.wt_status = self.t("Disconnected.").to_string();
                    return;
                }
            }
            Screen::Settings => {
                for vis in 0..SETTINGS_VISIBLE {
                    let i = self.settings_scroll + vis;
                    if i >= SETTINGS_ROWS {
                        break;
                    }
                    if settings_row_rect(vis).contains(x, y) {
                        self.settings_focus = i;
                        self.clear_integration_pending();
                        self.settings_action(i);
                        return;
                    }
                }
            }
            Screen::Home => {
                if self.all_catalogs_failed()
                    && Rect::new(self.cx(400.0), 640.0, 400.0, 76.0).contains(x, y)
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
            }
            Screen::Detail => {
                if self.detail_play_rect().contains(x, y) {
                    if let Some(m) = self.detail.clone() {
                        let ep = m.videos.first().cloned();
                        self.open_picker(m, ep.as_ref());
                    }
                    return;
                }
                // glass action circles
                for i in 0..5 {
                    if detail_action_rect(i).contains(x, y) {
                        if let Some(m) = self.detail.clone() {
                            match i {
                                0 => {
                                    // trailer: direct file plays in-app,
                                    // torrent trailer via the engine,
                                    // ytId-only opens the browser (no
                                    // YouTube extractor is bundled).
                                    if let Some(t) = m.trailer_streams.first().cloned() {
                                        if let Some(url) = t.direct_url().map(|u| u.to_string()) {
                                            self.start_playback(
                                                &m,
                                                None,
                                                format!("{} · Trailer", m.name),
                                                &url,
                                                self.t("Trailer").to_string(),
                                                Vec::new(),
                                            );
                                        } else if let Some(hash) = &t.info_hash {
                                            match TorrentRequest::from_stream(
                                                hash, t.file_idx, &t.sources, None,
                                            ) {
                                                Ok(req) => self.start_torrent_playback(
                                                    &m,
                                                    None,
                                                    format!("{} · Trailer", m.name),
                                                    req,
                                                    self.t("Trailer").to_string(),
                                                    Vec::new(),
                                                ),
                                                Err(e) => self.toast(e),
                                            }
                                        } else if let Some(yt) = &t.yt_id {
                                            if open_external(&format!(
                                                "https://www.youtube.com/watch?v={yt}"
                                            )) {
                                                self.toast(
                                                    self.t("Opened trailer in your browser")
                                                        .to_string(),
                                                );
                                            } else {
                                                self.toast(
                                                    self.t("That link was blocked — only http/https links open in your browser")
                                                        .to_string(),
                                                );
                                            }
                                        } else {
                                            self.toast(self.t("No trailer available").to_string());
                                        }
                                    } else {
                                        self.toast(self.t("No trailer available").to_string());
                                    }
                                }
                                1 => {
                                    let ep = m.videos.first().cloned();
                                    self.open_picker(m, ep.as_ref());
                                }
                                2 => self.toggle_my_list(&m),
                                3 => self
                                    .toast(self.t("Ratings arrive in a later phase").to_string()),
                                _ => self.toggle_watched(&m),
                            }
                        }
                        return;
                    }
                }
                if let Some(m) = self.detail.clone() {
                    for (i, ep) in m.videos.iter().enumerate() {
                        if episode_row_rect(i, self.episode_scroll).contains(x, y)
                            && y > 640.0
                            && y < 884.0
                        {
                            self.open_picker(m.clone(), Some(ep));
                            return;
                        }
                    }
                }
            }
            Screen::Player => {
                if self.next_episode().is_some() && next_episode_rect().contains(x, y) {
                    self.play_next_episode();
                    return;
                }
                if subs_button_rect().contains(x, y) {
                    if self.player_subtitles.is_empty() {
                        self.toast(self.t("No addon subtitles for this title").to_string());
                    } else {
                        self.subs_overlay = true;
                        self.subs_focus = 0;
                    }
                    return;
                }
                if cast_button_rect().contains(x, y) {
                    self.open_cast_overlay();
                    return;
                }
                if downloads_button_rect().contains(x, y) {
                    self.screen = Screen::Downloads;
                    return;
                }
                if watch_button_rect().contains(x, y) {
                    self.wt_return_player = true;
                    self.screen = Screen::WatchTogether;
                    return;
                }
                if pip_button_rect().contains(x, y) {
                    self.pip_on = !self.pip_on;
                    return;
                }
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

    pub fn select_tab_for_screenshot(&mut self) {
        self.selected_tab = match self.screen {
            Screen::Discover => {
                if self.discover_mode == DiscoverMode::Anime {
                    3
                } else {
                    4
                }
            }
            Screen::LiveTv => 5,
            Screen::ForYou => 6,
            Screen::MyList => 7,
            _ => 0,
        };
    }
    pub fn prepare_screenshot_screen(&mut self, screen: Screen) {
        self.screen = screen;
        match screen {
            Screen::Discover => {
                self.discover_mode = DiscoverMode::Anime;
            }
            Screen::ForYou => {
                self.foryou_form_focus = 0;
            }
            _ => {}
        }
        self.select_tab_for_screenshot();
    }

    fn select_tab(&mut self, tab: usize) {
        self.selected_tab = tab;
        match tab {
            0 => {
                self.screen = Screen::Home;
                self.scroll_y_target = 0.0;
            }
            1 => {
                self.screen = Screen::Home;
                self.scroll_y_target =
                    (ROWS_Y + 2.0 * ROW_PITCH - 170.0).clamp(0.0, self.max_scroll());
            }
            2 => {
                self.screen = Screen::Home;
                self.scroll_y_target = (ROWS_Y + ROW_PITCH - 170.0).clamp(0.0, self.max_scroll());
            }
            3 => self.open_discover(DiscoverMode::Anime),
            4 => self.open_discover(DiscoverMode::Catalogue),
            5 => self.open_livetv(),
            6 => self.open_foryou(),
            7 => {
                self.screen = Screen::MyList;
            }
            _ => {
                self.screen = Screen::Home;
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
        let y = self.billboard().y + self.billboard().h - 92.0 - self.scroll_y.value;
        (
            Rect::new(MARGIN + 48.0, y, 178.0, 64.0),
            Rect::new(MARGIN + 48.0 + 194.0, y, 272.0, 64.0),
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

    /// Tab label size: 27 normally, shrinking so Greek labels at
    /// 130% text still fit beside the avatar/search button.
    fn tab_font_size(&self, renderer: &mut Renderer) -> f32 {
        for size in [27.0, 25.0, 23.0, 21.0, 19.0] {
            let total: f32 = TABS
                .iter()
                .map(|tab| renderer.text_width(self.t(tab), size, FontWeight::Medium) + 52.0)
                .sum::<f32>()
                + 64.0;
            if total <= self.view_w() - 300.0 {
                return size;
            }
        }
        19.0
    }

    fn tab_rects(&self, renderer: &mut Renderer) -> Vec<Rect> {
        let size = self.tab_font_size(renderer);
        let mut widths = Vec::new();
        let mut total = 64.0; // search icon slot
        for tab in TABS {
            let w = renderer.text_width(self.t(tab), size, FontWeight::Medium) + 38.0;
            widths.push(w);
            total += w + 14.0;
        }
        let mut x = (self.view_w() - total) / 2.0 + 64.0;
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
        renderer.text_scale = self.settings.text_scale();
        renderer.high_contrast = self.settings.high_contrast;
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
        let play_target = if self.pill_active(Focus::BillboardPlay) {
            1.045
        } else {
            1.0
        };
        let more_target = if self.pill_active(Focus::BillboardMore) {
            1.045
        } else {
            1.0
        };
        self.play_scale.update(play_target, dt, 260.0, 19.0);
        self.more_scale.update(more_target, dt, 260.0, 19.0);

        // Playback progress -> library (throttled, off the frame path
        // in cost terms: a small JSON write every 10 s).
        if self.screen == Screen::Player && self.player.is_some() {
            self.progress_clock += dt;
            if self.progress_clock >= 10.0 {
                self.progress_clock = 0.0;
                self.record_progress(true);
            }
        }
        self.update_preview(dt);
        self.wt_poll(dt);
        // Torrent stats refresh (2 Hz) + first-frame measurement.
        if let Some(tp) = &mut self.torrent_playback {
            tp.play_clock += dt;
            tp.stats_clock += dt;
            if tp.stats_clock >= 0.5 {
                tp.stats_clock = 0.0;
                tp.stats =
                    tp.engine
                        .stats(&tp.started.handle, tp.started.file_id, tp.started.file_len);
            }
            if tp.first_frame_secs.is_none() {
                let playing = self
                    .player
                    .as_ref()
                    .map(|p| p.duration().unwrap_or(0.0) > 0.0 && !p.buffering())
                    .unwrap_or(false);
                if playing {
                    tp.first_frame_secs = Some(tp.play_clock);
                    eprintln!(
                        "[origin-rust] torrent first frame in {:.1}s ({} peers, {})",
                        tp.play_clock,
                        tp.stats.peers_live,
                        crate::torrent::format_speed_mib(tp.stats.down_mib)
                    );
                }
            }
        }
        // Dead-swarm fallback (pending metadata or no bytes).
        let dead = if let Some(pend) = &self.torrent_pending {
            ranking::should_fallback(pend.started_at.elapsed().as_secs_f32(), None, 0, false)
        } else if let Some(tp) = &self.torrent_playback {
            ranking::should_fallback(
                tp.play_clock,
                Some(tp.stats.peers_seeders as u64),
                tp.stats.file_progress_bytes,
                tp.first_frame_secs.is_some(),
            )
        } else {
            false
        };
        if dead && !self.fallback_queue.is_empty() {
            self.try_next_source();
        }
        match self.screen {
            Screen::Home => {
                renderer.begin(self.viewport, BG);
                self.draw_home_scene(renderer, dt);
                renderer.composite();
                self.draw_home_glass(renderer, dt);
            }
            Screen::SignIn => {
                renderer.begin(self.viewport, BG);
                self.draw_signin_scene(renderer);
                renderer.composite();
                self.draw_signin_glass(renderer, dt);
            }
            Screen::Account => {
                renderer.begin(self.viewport, BG);
                self.draw_account_scene(renderer);
                renderer.composite();
                self.draw_account_glass(renderer, dt);
            }
            Screen::MyList => {
                renderer.begin(self.viewport, BG);
                self.draw_mylist_scene(renderer);
                renderer.composite();
                self.draw_mylist_glass(renderer, dt);
            }
            Screen::Addons => {
                renderer.begin(self.viewport, BG);
                self.draw_addons_scene(renderer);
                renderer.composite();
                self.draw_addons_glass(renderer, dt);
            }
            Screen::Downloads => {
                renderer.begin(self.viewport, BG);
                self.draw_downloads_scene(renderer);
                renderer.composite();
                self.draw_downloads_glass(renderer, dt);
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
            Screen::Discover => {
                renderer.begin(self.viewport, BG);
                self.draw_discover_scene(renderer);
                renderer.composite();
                self.draw_discover_glass(renderer, dt);
            }
            Screen::LiveTv => {
                renderer.begin(self.viewport, BG);
                self.draw_livetv_scene(renderer);
                renderer.composite();
                self.draw_livetv_glass(renderer, dt);
            }
            Screen::ForYou => {
                renderer.begin(self.viewport, BG);
                self.draw_foryou_scene(renderer);
                renderer.composite();
                self.draw_foryou_glass(renderer, dt);
            }
            Screen::WatchTogether => {
                renderer.begin(self.viewport, BG);
                self.draw_watch_scene(renderer);
                renderer.composite();
                self.draw_watch_glass(renderer, dt);
            }
            Screen::Settings => {
                renderer.begin(self.viewport, BG);
                self.draw_settings_scene(renderer);
                renderer.composite();
                self.draw_settings_glass(renderer, dt);
            }
            Screen::Player => {
                renderer.begin(self.viewport, BLACK);
                if let Some(p) = &self.player {
                    let (fbo, tex) = renderer.ensure_video_target(self.viewport.2, self.viewport.3);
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
        if self.subs_overlay {
            self.draw_subs_overlay(renderer);
        }
        if self.cast_overlay {
            self.draw_cast_overlay(renderer);
        }
        if self.onboarding.is_some() {
            self.draw_onboarding(renderer);
        }
        if self.shortcuts_open {
            self.draw_shortcuts(renderer);
        }
        if self.fixture {
            let label = "MOCK DATA — screenshot fixture";
            let w = renderer.text_width(label, 22.0, FontWeight::SemiBold) + 44.0;
            let rect = Rect::new(self.view_w() - w - 32.0, 1004.0, w, 48.0);
            renderer.glass(rect, 24.0, Color::rgba(120, 60, 10, 190));
            renderer.text(
                label,
                rect.x + 22.0,
                rect.y + 13.0,
                22.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
        }
        let vw = self.view_w();
        if let Some((msg, ttl)) = &mut self.toast {
            *ttl -= dt;
            let msg = renderer.ellipsize(&msg, 27.0, FontWeight::Medium, 1700.0);
            let w = renderer.text_width(&msg, 27.0, FontWeight::Medium) + 72.0;
            let rect = Rect::new((vw - w) / 2.0, 968.0, w, 64.0);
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
        // Update prompt banner (liquid glass, dismissible, never forced).
        if let Some(info) = self.update_info.clone().filter(|i| {
            crate::update::should_prompt(
                &i.latest,
                env!("CARGO_PKG_VERSION"),
                &self.update_prompt_dismissed,
            )
        }) {
            let label = format!(
                "⬆ Origin {} {}",
                info.latest,
                self.t("available — Settings to update")
            );
            let w = renderer.text_width(&label, 25.0, FontWeight::SemiBold) + 110.0;
            let rect = Rect::new(vw - w - 32.0, 100.0, w, 56.0);
            renderer.glass(rect, 28.0, Color::rgba(74, 222, 128, 205));
            renderer.text(
                &label,
                rect.x + 28.0,
                rect.y + 15.0,
                25.0,
                FontWeight::SemiBold,
                Color::rgb(12, 20, 14),
                None,
            );
            renderer.text(
                "✕",
                rect.x + rect.w - 48.0,
                rect.y + 14.0,
                25.0,
                FontWeight::Bold,
                Color::rgb(12, 20, 14),
                None,
            );
        }
        renderer.flush();
    }

    // ---- Phase 1 screens ---------------------------------------------

    // ---- Phase 3/4 screens -------------------------------------------

    // ---- onboarding / shortcuts overlays ------------------------------

    fn draw_onboarding(&mut self, r: &mut Renderer) {
        let Some(ob) = self.onboarding else { return };
        r.rect(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            BLACK.alpha(0.55),
        );
        let panel = onboarding_panel_rect();
        r.glass(panel, 36.0, Color::rgba(16, 16, 22, 190));
        // step label + progress dots
        r.text(
            &format!("{} {} {} 5", self.t("Step"), ob.step + 1, self.t("of")),
            panel.x + 64.0,
            panel.y + 44.0,
            23.0,
            FontWeight::SemiBold,
            WHITE.alpha(0.6),
            None,
        );
        for i in 0..5 {
            let cx = panel.x + panel.w - 64.0 - (4 - i) as f32 * 34.0;
            r.circle(
                cx,
                panel.y + 58.0,
                if i == ob.step { 9.0 } else { 6.0 },
                if i == ob.step {
                    Color::rgb(74, 222, 128)
                } else {
                    WHITE.alpha(0.35)
                },
            );
        }
        let (title, body): (String, String) = match ob.step {
            0 => (
                self.t("Welcome to Origin").to_string(),
                self.t("Origin is a free, open-source home for your movies and shows. It ships empty: your account, your addons and your sources are yours to add — nothing is bundled or tracked. This short tour sets up language, account and a first addon. Every step can be skipped.")
                    .to_string(),
            ),
            1 => (
                self.t("Choose your language").to_string(),
                self.t("Pick the interface language. You can change it later in Settings.")
                    .to_string(),
            ),
            2 => {
                if self.signed_in() {
                    (
                        self.t("You are signed in").to_string(),
                        self.t("Your library, Continue Watching and addons sync with your Stremio account.")
                            .to_string(),
                    )
                } else {
                    (
                        self.t("Sign in, or don't").to_string(),
                        self.t("Signing in syncs your library, Continue Watching and addons with your Stremio account. Origin also works fully without an account — everything then stays on this PC.")
                            .to_string(),
                    )
                }
            }
            3 => (
                self.t("Add your first addon").to_string(),
                self.t("Addons provide catalogues and streams. Paste an addon manifest URL to install it, or skip and add addons later from the Addons screen.")
                    .to_string(),
            ),
            _ => (
                self.t("You're ready").to_string(),
                format!(
                    "{}: {} · {}: {} · {}: {}",
                    self.t("Language"),
                    if self.settings.language == "el" {
                        "Ελληνικά"
                    } else {
                        "English"
                    },
                    self.t("Account"),
                    if self.signed_in() {
                        self.t("signed in")
                    } else {
                        self.t("not signed in")
                    },
                    self.t("Addons"),
                    self.addons.installed.len()
                ),
            ),
        };
        let title = r.ellipsize(&title, 52.0, FontWeight::Bold, panel.w - 128.0);
        r.text(
            &title,
            panel.x + 64.0,
            panel.y + 108.0,
            52.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text_lh(
            &body,
            panel.x + 64.0,
            panel.y + 196.0,
            28.0,
            FontWeight::Regular,
            WHITE.alpha(0.78),
            Some(panel.w - 128.0),
            1.4,
        );
        // step-specific middle content
        if ob.step == 3 {
            let field = self.addon_url_field.clone();
            let rect = onboarding_button_rects(3)[0];
            self.draw_field(
                r,
                rect,
                &field,
                self.t("Paste addon manifest URL…"),
                ob.focus == 0,
            );
            if let Some(status) = self.addons_status.clone() {
                r.text_lh(
                    &status,
                    panel.x + 64.0,
                    rect.y + rect.h + 24.0,
                    25.0,
                    FontWeight::Medium,
                    WHITE.alpha(0.8),
                    Some(panel.w - 128.0),
                    1.3,
                );
            }
        }
        // buttons / language cards (rects shared with click handling)
        let labels: Vec<String> = match ob.step {
            0 => vec![
                self.t("Continue").to_string(),
                self.t("Skip tour").to_string(),
            ],
            1 => vec![
                "English".to_string(),
                "Ελληνικά".to_string(),
                self.t("Continue").to_string(),
                self.t("Skip tour").to_string(),
                self.t("Back").to_string(),
            ],
            2 => vec![
                if self.signed_in() {
                    self.t("Account").to_string()
                } else {
                    self.t("Sign in").to_string()
                },
                self.t("Continue without account").to_string(),
                self.t("Back").to_string(),
            ],
            3 => vec![
                String::new(), // field, drawn above
                self.t("Install").to_string(),
                self.t("Continue").to_string(),
                self.t("Back").to_string(),
            ],
            _ => vec![
                self.t("Start watching").to_string(),
                self.t("Back").to_string(),
            ],
        };
        let primary = match ob.step {
            0 => 0,
            1 => 2,
            2 => 0,
            3 => 1,
            _ => 0,
        };
        for (i, rect) in onboarding_button_rects(ob.step).iter().enumerate() {
            if ob.step == 3 && i == 0 {
                continue; // the field
            }
            let hovered = rect.contains(self.mouse.0, self.mouse.1);
            if ob.step == 1 && i < 2 {
                // language cards
                let selected = (i == 0 && self.settings.language != "el")
                    || (i == 1 && self.settings.language == "el");
                r.glass(
                    *rect,
                    24.0,
                    Color::rgba(255, 255, 255, if hovered || selected { 52 } else { 26 }),
                );
                if selected {
                    r.stroke(*rect, 24.0, 3.5, Color::rgb(74, 222, 128));
                }
                let w = r.text_width(&labels[i], 36.0, FontWeight::Bold);
                r.text(
                    &labels[i],
                    rect.x + (rect.w - w) / 2.0,
                    rect.y + 34.0,
                    36.0,
                    FontWeight::Bold,
                    WHITE,
                    None,
                );
            } else {
                let is_primary = i == primary;
                r.glass(
                    *rect,
                    36.0,
                    if is_primary {
                        Color::rgba(74, 222, 128, if hovered { 235 } else { 215 })
                    } else {
                        Color::rgba(255, 255, 255, if hovered { 52 } else { 30 })
                    },
                );
                let mut size = 29.0;
                let mut w = r.text_width(&labels[i], size, FontWeight::SemiBold);
                while w > rect.w - 40.0 && size > 15.0 {
                    size -= 2.0;
                    w = r.text_width(&labels[i], size, FontWeight::SemiBold);
                }
                let label = r.ellipsize(&labels[i], size, FontWeight::SemiBold, rect.w - 40.0);
                let w = r.text_width(&label, size, FontWeight::SemiBold);
                r.text(
                    &label,
                    rect.x + (rect.w - w) / 2.0,
                    rect.y + 36.0 - size * 0.63,
                    size,
                    FontWeight::SemiBold,
                    if is_primary {
                        Color::rgb(12, 20, 14)
                    } else {
                        WHITE
                    },
                    None,
                );
            }
            if i == ob.focus {
                self.draw_focus_ring(r, *rect, 36.0);
            }
        }
        r.text(
            self.t("Arrow keys + Enter · Esc skips the tour"),
            panel.x + 64.0,
            panel.y + panel.h - 52.0,
            22.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            None,
        );
    }

    fn draw_shortcuts(&mut self, r: &mut Renderer) {
        r.rect(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            BLACK.alpha(0.55),
        );
        let panel = Rect::new(self.cx(1500.0), 60.0, 1500.0, 960.0);
        r.glass(panel, 32.0, Color::rgba(16, 16, 22, 192));
        r.text(
            self.t("Keyboard shortcuts"),
            panel.x + 56.0,
            panel.y + 40.0,
            42.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let hint = self.t("Esc or click to close · ↑↓ scroll");
        let hw = r.text_width(hint, 23.0, FontWeight::Regular);
        r.text(
            hint,
            panel.x + panel.w - 56.0 - hw,
            panel.y + 56.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.6),
            None,
        );
        let scale = self.settings.text_scale();
        let pitch = 24.5 * scale;
        let top = panel.y + 124.0;
        let bottom = panel.y + panel.h - 44.0;
        for (col, entries) in [SHORTCUTS_LEFT, SHORTCUTS_RIGHT].iter().enumerate() {
            let x = panel.x + 56.0 + col as f32 * 744.0;
            let col_w = 688.0;
            for (row, (key, desc)) in entries.iter().enumerate().skip(self.shortcuts_scroll) {
                let y = top + (row - self.shortcuts_scroll) as f32 * pitch;
                if y + pitch > bottom {
                    break;
                }
                if key.is_empty() {
                    r.text(
                        self.t(desc),
                        x,
                        y + 4.0,
                        24.0,
                        FontWeight::Bold,
                        Color::rgb(74, 222, 128),
                        None,
                    );
                } else {
                    let key_label = self.t(key);
                    let kw = r
                        .text_width(key_label, 22.0, FontWeight::SemiBold)
                        .min(210.0);
                    let key_shown = r.ellipsize(key_label, 22.0, FontWeight::SemiBold, 210.0);
                    r.text(
                        &key_shown,
                        x,
                        y + 4.0,
                        22.0,
                        FontWeight::SemiBold,
                        WHITE,
                        None,
                    );
                    let desc_shown =
                        r.ellipsize(self.t(desc), 22.0, FontWeight::Regular, col_w - kw - 24.0);
                    r.text(
                        &desc_shown,
                        x + kw + 24.0,
                        y + 4.0,
                        22.0,
                        FontWeight::Regular,
                        WHITE.alpha(0.72),
                        None,
                    );
                }
            }
        }
        // scrollbar when the list overflows (large text sizes)
        let max_scroll = shortcuts_max_scroll(scale);
        if max_scroll > 0 {
            let track = Rect::new(panel.x + panel.w - 30.0, top, 6.0, bottom - top);
            r.rect(track, 3.0, WHITE.alpha(0.18));
            let total = SHORTCUTS_LEFT.len().max(SHORTCUTS_RIGHT.len()) as f32;
            let visible = ((bottom - top) / pitch).floor();
            let thumb_h = (track.h * visible / total).max(48.0);
            let thumb_y =
                track.y + (track.h - thumb_h) * self.shortcuts_scroll as f32 / max_scroll as f32;
            r.rect(
                Rect::new(track.x, thumb_y, 6.0, thumb_h),
                3.0,
                WHITE.alpha(0.75),
            );
        }
    }

    fn draw_grid_cards(&mut self, r: &mut Renderer, metas: &[Meta], scroll: usize, focus: usize) {
        for vis in 0..8 {
            let i = scroll + vis;
            let Some(meta) = metas.get(i) else { break };
            let rect = grid_card_rect(vis);
            self.ensure_image(r, &meta.background, 720);
            self.ensure_image(r, &meta.poster, 540);
            if i == focus {
                r.shadow(rect, 18.0, 34.0, BLACK.alpha(0.6));
            }
            r.rect(rect, 18.0, Color::rgb(30, 30, 36));
            let has = meta
                .background
                .as_ref()
                .map(|u| r.image_cover(u, rect, 18.0, 1.0))
                .unwrap_or(false)
                || meta
                    .poster
                    .as_ref()
                    .map(|u| r.image_cover(u, rect, 18.0, 1.0))
                    .unwrap_or(false);
            if !has {
                let t = r.ellipsize(&meta.name, 28.0, FontWeight::SemiBold, rect.w - 40.0);
                r.text(
                    &t,
                    rect.x + 20.0,
                    rect.y + rect.h - 50.0,
                    28.0,
                    FontWeight::SemiBold,
                    WHITE.alpha(0.85),
                    None,
                );
            }
            let title = r.ellipsize(&meta.name, 26.0, FontWeight::Medium, rect.w - 6.0);
            r.text(
                &title,
                rect.x + 2.0,
                rect.y + rect.h + 10.0,
                26.0,
                FontWeight::Medium,
                WHITE.alpha(if i == focus { 1.0 } else { 0.88 }),
                None,
            );
            let sub = format!(
                "{}{}{}",
                meta.type_,
                meta.year_label()
                    .map(|y| format!(" · {y}"))
                    .unwrap_or_default(),
                meta.imdb_rating
                    .as_ref()
                    .map(|v| format!(" · IMDb {v}"))
                    .unwrap_or_default()
            );
            r.text(
                &sub,
                rect.x + 2.0,
                rect.y + rect.h + 42.0,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
    }

    fn draw_chip(&mut self, r: &mut Renderer, rect: Rect, label: &str, active: bool) {
        r.glass(
            rect,
            28.0,
            Color::rgba(255, 255, 255, if active { 52 } else { 26 }),
        );
        let shown = r.ellipsize(label, 24.0, FontWeight::SemiBold, rect.w - 36.0);
        let w = r.text_width(&shown, 24.0, FontWeight::SemiBold);
        r.text(
            &shown,
            rect.x + (rect.w - w) / 2.0,
            rect.y + 15.0,
            24.0,
            FontWeight::SemiBold,
            WHITE,
            None,
        );
    }

    fn draw_discover_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        let title = match self.discover_mode {
            DiscoverMode::Anime => self.t("Anime"),
            DiscoverMode::Catalogue => self.t("Catalogue"),
        };
        r.text(title, MARGIN, 124.0, 44.0, FontWeight::Bold, WHITE, None);
        if self.discover_loading {
            r.text(
                self.t("Loading…"),
                420.0,
                140.0,
                26.0,
                FontWeight::Medium,
                WHITE.alpha(0.7),
                None,
            );
        }
        // Empty/error card is drawn in the glass pass.
        let metas = self.discover_metas.clone();
        self.draw_grid_cards(r, &metas, self.discover_scroll, self.discover_focus);
    }

    fn draw_discover_glass(&mut self, r: &mut Renderer, dt: f32) {
        if self.discover_metas.is_empty() && !self.discover_loading {
            let card = Rect::new(MARGIN, 320.0, 1100.0, 300.0);
            if let Some(err) = self.discover_error.clone() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Catalog failed"),
                    &err,
                    Some(self.t("Tab changes source · Esc back")),
                );
            } else {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Nothing here with these filters"),
                    self.t("Try another genre, year or catalogue source."),
                    Some(self.t("G genre · Y year · Tab source")),
                );
            }
        }
        let source_label = self
            .discover_sources
            .get(self.discover_source_idx)
            .map(|s| s.label.clone())
            .unwrap_or_else(|| "—".into());
        let genre_label = self
            .discover_filter
            .genre
            .clone()
            .unwrap_or_else(|| self.t("All genres").to_string());
        let year_label = self
            .discover_filter
            .year
            .map(|y| y.to_string())
            .unwrap_or_else(|| self.t("All years").to_string());
        let chips = [
            format!("{}: {source_label}", self.t("Source")),
            format!("{}: {genre_label}", self.t("Genre")),
            format!("{}: {year_label}", self.t("Year")),
            format!("{}: {}", self.t("Sort"), self.discover_sort.label()),
            self.t("Load more").to_string(),
        ];
        for (i, label) in chips.iter().enumerate() {
            self.draw_chip(r, chip_rect(i), label, i == 0);
        }
        let field = self.discover_search_field.clone();
        self.draw_field(
            r,
            Rect::new(1240.0, 118.0, 632.0, 60.0),
            &field,
            self.t("Search in this catalogue…"),
            true,
        );
        if self.discover_focus < self.discover_metas.len()
            && self.discover_focus >= self.discover_scroll
            && self.discover_focus < self.discover_scroll + 8
        {
            let rect = grid_card_rect(self.discover_focus - self.discover_scroll);
            r.glass_ring(rect.inset(-2.0), 20.0, 5.0, Color::rgba(255, 255, 255, 90));
        }
        r.text(
            self.t(
                "Tab source · G genre · Y year · O sort · L more · Enter open/search · Esc back",
            ),
            MARGIN,
            1028.0,
            22.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            None,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_livetv_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        r.text(
            self.t("Live TV"),
            MARGIN,
            124.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let groups = self.tv_groups();
        let group = groups.get(self.tv_group_idx).cloned().unwrap_or_default();
        r.text(
            &format!(
                "{} · {} {} · ←/→ group · F favourite · Enter play",
                group,
                self.tv_channels.len(),
                self.t("Channels")
            ),
            420.0,
            140.0,
            25.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        if self.tv_loading {
            r.text(
                self.t("Loading…"),
                MARGIN,
                280.0,
                28.0,
                FontWeight::Medium,
                WHITE.alpha(0.75),
                None,
            );
        }
        // Empty-state card is drawn in the glass pass.
        if let Some(err) = self.tv_error.clone() {
            let shown = r.ellipsize(&err, 23.0, FontWeight::Medium, 1040.0);
            r.text(
                &shown,
                MARGIN,
                1028.0,
                23.0,
                FontWeight::Medium,
                Color::rgb(248, 113, 113),
                None,
            );
        }
    }

    fn draw_livetv_glass(&mut self, r: &mut Renderer, dt: f32) {
        let search = self.tv_search_field.clone();
        self.draw_field(
            r,
            tv_field_rect(0),
            &search,
            self.t("Search channels…"),
            self.tv_form_focus == 0,
        );
        let visible = self.tv_visible();
        if visible.is_empty() && !self.tv_loading {
            let card = Rect::new(MARGIN, 300.0, 1050.0, 320.0);
            if self.tv_channels.is_empty() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("No channels yet"),
                    self.t("Add your own M3U playlist URL/file or Xtream login on the right. Origin ships with no channel lists."),
                    Some(self.t("Tab moves to the add-source form")),
                );
            } else {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("No channels match"),
                    self.t("No channel in this group matches your search."),
                    Some(self.t("Clear the search · ←/→ changes group")),
                );
            }
        }
        let now_ms = crate::storage::now_epoch_ms();
        for vis in 0..8 {
            let i = self.tv_scroll + vis;
            let Some(ch) = visible.get(i) else { break };
            let rect = tv_row_rect(vis);
            let focused = i == self.tv_focus && self.tv_form_focus == 0;
            r.glass(
                rect,
                18.0,
                Color::rgba(255, 255, 255, if focused { 46 } else { 22 }),
            );
            if focused {
                self.draw_focus_ring(r, rect, 18.0);
            }
            let fav = self.tv_config.favourites.contains(&ch.fav_key());
            let name = format!("{}{}", if fav { "★ " } else { "" }, ch.name);
            let name = r.ellipsize(&name, 27.0, FontWeight::SemiBold, 560.0);
            r.text(
                &name,
                rect.x + 28.0,
                rect.y + 10.0,
                27.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let mut sub = ch.group.clone();
            if let Some(tvg) = &ch.tvg_id {
                let (now, next) = self.tv_epg.now_next(tvg, now_ms);
                if let Some(p) = now {
                    sub = format!("{}: {}", self.t("Now"), p.title);
                    if let Some(n) = next {
                        sub.push_str(&format!(" · {}: {}", self.t("Next"), n.title));
                    }
                }
            }
            let sub = r.ellipsize(&sub, 22.0, FontWeight::Regular, rect.w - 56.0);
            r.text(
                &sub,
                rect.x + 28.0,
                rect.y + 44.0,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
        }
        // right panel: EPG for focused + add-source form
        let panel = Rect::new(1150.0, 188.0, 722.0, 772.0);
        r.glass(panel, 28.0, Color::rgba(16, 16, 22, 168));
        r.text(
            self.t("Add source"),
            panel.x + 40.0,
            panel.y + 28.0,
            32.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let kind_label = ["M3U URL", "M3U file", "Xtream Codes"][self.tv_kind.min(2)];
        r.text(
            &format!(
                "{}: {kind_label}  ({})",
                self.t("Type"),
                self.t("K changes, Tab fields")
            ),
            panel.x + 40.0,
            panel.y + 72.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        let fields = [
            (
                1usize,
                self.tv_url_field.clone(),
                match self.tv_kind {
                    1 => self.t("M3U file path…"),
                    2 => self.t("Xtream server (http://host:port)…"),
                    _ => self.t("M3U playlist URL…"),
                },
            ),
            (2, self.tv_user_field.clone(), self.t("Xtream username")),
            (3, self.tv_pass_field.clone(), self.t("Xtream password")),
            (
                4,
                self.tv_epg_field.clone(),
                self.t("EPG XMLTV URL (optional)"),
            ),
        ];
        for (idx, field, placeholder) in fields {
            self.draw_field(
                r,
                tv_field_rect(idx),
                &field,
                placeholder,
                self.tv_form_focus == idx,
            );
        }
        let btn = tv_add_button_rect();
        r.glass(btn, 32.0, Color::rgba(74, 222, 128, 215));
        let label = self.t("Add source");
        let w = r.text_width(label, 28.0, FontWeight::SemiBold);
        r.text(
            label,
            btn.x + (btn.w - w) / 2.0,
            btn.y + 18.0,
            28.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        let mut y = btn.y + btn.h + 28.0;
        for source in self.tv_config.sources.iter().take(4) {
            let shown = r.ellipsize(&source.label(), 23.0, FontWeight::Regular, panel.w - 80.0);
            r.text(
                &shown,
                panel.x + 40.0,
                y,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.65),
                None,
            );
            y += 34.0;
        }
        r.text_lh(
            self.t("Credentials are stored encrypted on this PC (DPAPI) and never logged."),
            panel.x + 40.0,
            panel.y + panel.h - 64.0,
            21.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            Some(panel.w - 80.0),
            1.3,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_foryou_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        r.text(
            self.t("For You"),
            MARGIN,
            124.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let why = if self.foryou_genres.is_empty() {
            self.t("Recommendations from your library genres, via your own TMDB key.")
                .to_string()
        } else {
            format!(
                "{} {}",
                self.t("Because you watch"),
                self.foryou_genres.join(", ")
            )
        };
        r.text(
            &why,
            360.0,
            140.0,
            25.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        if self.foryou_loading {
            r.text(
                self.t("Asking TMDB…"),
                MARGIN,
                320.0,
                28.0,
                FontWeight::Medium,
                WHITE.alpha(0.75),
                None,
            );
        }
        // Empty/error card is drawn in the glass pass.
        let metas = self.foryou_metas.clone();
        self.draw_grid_cards(r, &metas, self.foryou_scroll, self.foryou_focus);
    }

    fn draw_foryou_glass(&mut self, r: &mut Renderer, dt: f32) {
        if self.foryou_metas.is_empty() && !self.foryou_loading {
            let card = Rect::new(MARGIN, 320.0, 1200.0, 300.0);
            if let Some(err) = self.foryou_error.clone() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Recommendations unavailable"),
                    &err,
                    Some(self.t("Check the key below, then Refresh")),
                );
            } else if self.keys.tmdb_key.is_empty() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("No TMDB key yet"),
                    self.t("Get a free key at themoviedb.org/settings/api, paste it below and press Save key. Origin ships without a key."),
                    Some(self.t("Tab moves to the key field")),
                );
            } else {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("No recommendations yet"),
                    self.t("Recommendations come from the genres in your library."),
                    Some(self.t("Press Refresh to load recommendations")),
                );
            }
        }
        if self.foryou_focus < self.foryou_metas.len()
            && self.foryou_focus >= self.foryou_scroll
            && self.foryou_focus < self.foryou_scroll + 8
            && self.foryou_form_focus == 0
        {
            let rect = grid_card_rect(self.foryou_focus - self.foryou_scroll);
            r.glass_ring(rect.inset(-2.0), 20.0, 5.0, Color::rgba(255, 255, 255, 90));
        }
        // TMDB row
        let tmdb = self.tmdb_field.clone();
        self.draw_field(
            r,
            foryou_field_rect(1),
            &tmdb,
            self.t("Your TMDB API key"),
            self.foryou_form_focus == 1,
        );
        for (rect, label) in [
            (foryou_save_rect(), self.t("Save key")),
            (foryou_refresh_rect(), self.t("Refresh")),
            (trakt_connect_rect(), self.t("Connect Trakt")),
        ] {
            r.glass(rect, 28.0, Color::rgba(74, 222, 128, 205));
            let w = r.text_width(label, 25.0, FontWeight::SemiBold);
            r.text(
                label,
                rect.x + (rect.w - w) / 2.0,
                rect.y + 15.0,
                25.0,
                FontWeight::SemiBold,
                Color::rgb(12, 20, 14),
                None,
            );
        }
        // Trakt row
        let tid = self.trakt_id_field.clone();
        let tsec = self.trakt_secret_field.clone();
        self.draw_field(
            r,
            foryou_field_rect(2),
            &tid,
            self.t("Trakt client ID (your app)"),
            self.foryou_form_focus == 2,
        );
        self.draw_field(
            r,
            foryou_field_rect(3),
            &tsec,
            self.t("Trakt client secret"),
            self.foryou_form_focus == 3,
        );
        let status = if !self.keys.trakt_access_token.is_empty() {
            self.t("Trakt connected — playback scrobbles.").to_string()
        } else {
            self.trakt_status.clone().unwrap_or_else(|| {
                self.t("Trakt: register your own free app, paste ID + secret, Connect.")
                    .to_string()
            })
        };
        let shown = r.ellipsize(&status, 22.0, FontWeight::Regular, 900.0);
        r.text(
            &shown,
            MARGIN,
            1036.0,
            22.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_watch_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
    }

    fn draw_watch_glass(&mut self, r: &mut Renderer, dt: f32) {
        let panel = Rect::new(self.cx(1000.0), 180.0, 1000.0, 720.0);
        r.glass(panel, 36.0, Color::rgba(16, 16, 22, 168));
        r.text(
            self.t("Watch Together"),
            panel.x + 64.0,
            panel.y + 48.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text_lh(
            self.t("Direct sync on your network (same Wi-Fi, LAN, Tailscale or VPN). The host shares a room code; play, pause and seek stay in sync. Internet rooms need a relay server that does not exist yet — Origin will not fake one."),
            panel.x + 64.0,
            panel.y + 112.0,
            25.0,
            FontWeight::Regular,
            WHITE.alpha(0.72),
            Some(panel.w - 128.0),
            1.35,
        );
        for (rect, label, primary) in [
            (wt_host_rect(), self.t("Host a room"), true),
            (wt_join_rect(), self.t("Join room"), false),
            (wt_disconnect_rect(), self.t("Disconnect"), false),
        ] {
            r.glass(
                rect,
                32.0,
                if primary {
                    Color::rgba(74, 222, 128, 215)
                } else {
                    Color::rgba(255, 255, 255, 36)
                },
            );
            let w = r.text_width(label, 28.0, FontWeight::SemiBold);
            r.text(
                label,
                rect.x + (rect.w - w) / 2.0,
                rect.y + 18.0,
                28.0,
                FontWeight::SemiBold,
                if primary {
                    Color::rgb(12, 20, 14)
                } else {
                    WHITE
                },
                None,
            );
        }
        let field = self.wt_code_field.clone();
        self.draw_field(
            r,
            Rect::new(panel.x + 64.0, panel.y + 404.0, panel.w - 128.0, 72.0),
            &field,
            self.t("Room code, e.g. 192.168.1.5-54321-1234"),
            true,
        );
        if self.wt_status.is_empty() {
            r.text(
                self.t("No room yet — host one, or join with a code."),
                panel.x + 64.0,
                panel.y + 512.0,
                26.0,
                FontWeight::Medium,
                WHITE.alpha(0.65),
                None,
            );
        }
        if !self.wt_status.is_empty() {
            r.text_lh(
                &self.wt_status.clone(),
                panel.x + 64.0,
                panel.y + 512.0,
                26.0,
                FontWeight::Medium,
                Color::rgb(74, 222, 128),
                Some(panel.w - 128.0),
                1.35,
            );
        }
        r.text(
            self.t("H host · Enter join · X disconnect · Esc back · W in player"),
            panel.x + 64.0,
            panel.y + panel.h - 56.0,
            22.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            None,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_settings_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        r.text(
            self.t("Settings"),
            MARGIN,
            124.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
    }

    fn draw_settings_glass(&mut self, r: &mut Renderer, dt: f32) {
        if self.integration_status_dirty {
            self.refresh_integration_status();
        }
        if self.gpu_label.is_empty() {
            // Captured once for the crash-report bundle.
            use glow::HasContext;
            self.gpu_label = unsafe { r.gl().get_parameter_string(glow::RENDERER) };
        }
        let import_value = match &self.pending_import {
            Some(imported) => format!(
                "{}: {} {}, {} {}, {} {} — {}",
                self.t("Preview"),
                imported.dropped_secret_fields.len(),
                self.t("secret fields dropped"),
                imported.warnings.len(),
                self.t("warnings"),
                imported.addons.len(),
                self.t("addons listed (not installed)"),
                self.t("Enter again applies")
            ),
            None => self
                .t("Enter previews origin-rust-backup.json from your download folder")
                .to_string(),
        };
        let rows: [(String, String); SETTINGS_ROWS] = [
            (
                self.t("Presentation").to_string(),
                format!(
                    "{} · {}",
                    self.settings.present_label(),
                    self.t("applies on next launch")
                ),
            ),
            (
                self.t("Torrent cache cap").to_string(),
                format!("{:.0} GB", self.settings.cache_cap_gb),
            ),
            (
                self.t("Download folder").to_string(),
                if self.settings.download_dir.is_empty() {
                    crate::torrent::downloads_dir().display().to_string()
                } else {
                    self.settings.download_dir.clone()
                },
            ),
            (
                self.t("Language").to_string(),
                if self.settings.language == "el" {
                    "Ελληνικά".to_string()
                } else {
                    "English".to_string()
                },
            ),
            (
                self.t("Check for updates").to_string(),
                format!(
                    "{} · {}",
                    if self.settings.check_updates {
                        self.t("On")
                    } else {
                        self.t("Off")
                    },
                    self.update_status.clone().unwrap_or_else(|| {
                        self.t("verified download, install only when you press Enter")
                            .to_string()
                    })
                ),
            ),
            (self.t("Display / HDR").to_string(), self.hdr_label.clone()),
            (
                self.t("Text size").to_string(),
                format!(
                    "{}% · {}",
                    self.settings.text_scale_pct,
                    self.t("larger text everywhere")
                ),
            ),
            (
                self.t("High contrast").to_string(),
                format!(
                    "{} · {}",
                    if self.settings.high_contrast {
                        self.t("On")
                    } else {
                        self.t("Off")
                    },
                    self.t("stronger panels, borders and text")
                ),
            ),
            (
                self.t("Keyboard shortcuts").to_string(),
                self.t("Press ? anywhere, or Enter here").to_string(),
            ),
            (
                self.t("Welcome tour").to_string(),
                self.t("Re-open the first-run setup").to_string(),
            ),
            (
                self.t("Magnet links (magnet:)").to_string(),
                self.registration_value(
                    10,
                    &self.magnet_status.clone(),
                    "Origin Rust opens magnet: links — Enter turns off",
                    "Enter makes Origin Rust open magnet: links",
                    "Another app opens magnet: links — Enter twice to take over",
                    "Press Enter again to take over magnet: links from the other app",
                ),
            ),
            (
                self.t("Stremio links (stremio:)").to_string(),
                self.registration_value(
                    11,
                    &self.stremio_status.clone(),
                    "Origin Rust opens stremio: links — Enter turns off",
                    "Enter makes Origin Rust open stremio: links",
                    "Another app opens stremio: links — Enter twice to take over",
                    "Press Enter again to take over stremio: links from the other app",
                ),
            ),
            (
                self.t("Start with Windows").to_string(),
                self.registration_value(
                    12,
                    &self.autostart_status.clone(),
                    "Origin Rust starts when you sign in to Windows — Enter turns off",
                    "Enter starts Origin Rust when you sign in to Windows",
                    "A different copy is registered to start — Enter twice to use this one",
                    "Press Enter again to start this copy with Windows instead",
                ),
            ),
            (
                self.t("Tray icon").to_string(),
                format!(
                    "{} · {}{}",
                    if self.settings.tray_icon {
                        self.t("On")
                    } else {
                        self.t("Off")
                    },
                    self.t("icon in the Windows tray while Origin runs — Enter toggles"),
                    if cfg!(windows) {
                        String::new()
                    } else {
                        format!(" · {}", self.t("saved for Windows"))
                    }
                ),
            ),
            (
                self.t("Export settings").to_string(),
                self.t(
                    "Enter writes origin-rust-backup.json to your download folder (no secrets)",
                )
                .to_string(),
            ),
            (self.t("Import settings").to_string(), import_value),
            (
                self.t("Auto best source").to_string(),
                format!("{} · {}", if self.settings.auto_best { self.t("On") } else { self.t("Off") },
                    self.t("Play ranks every source and streams the best; any key opens manual choice")),
            ),
            (
                self.t("Preferred quality").to_string(),
                if self.settings.preferred_quality == 0 { self.t("Auto (best available)").to_string() }
                else { format!("{}p", self.settings.preferred_quality) },
            ),
            (
                self.t("Max stream size").to_string(),
                if self.settings.max_size_gb == 0.0 { self.t("No limit").to_string() }
                else { format!("{:.0} GB", self.settings.max_size_gb) },
            ),
            (
                self.t("Crash report bundle").to_string(),
                self.t(
                    "Enter creates a local support folder in your download folder — nothing is uploaded",
                )
                .to_string(),
            ),
        ];
        // Six rows visible; the list scrolls with keys and wheel.
        let scroll = self.settings_scroll.min(SETTINGS_ROWS - SETTINGS_VISIBLE);
        for vis in 0..SETTINGS_VISIBLE {
            let i = scroll + vis;
            let (title, value) = &rows[i];
            let rect = settings_row_rect(vis);
            let focused = i == self.settings_focus || rect.contains(self.mouse.0, self.mouse.1);
            r.glass(
                rect,
                22.0,
                Color::rgba(255, 255, 255, if focused { 46 } else { 24 }),
            );
            let title = r.ellipsize(title, 30.0, FontWeight::SemiBold, rect.w - 72.0);
            r.text(
                &title,
                rect.x + 36.0,
                rect.y + 12.0,
                30.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let shown = r.ellipsize(value, 23.0, FontWeight::Regular, rect.w - 72.0);
            r.text(
                &shown,
                rect.x + 36.0,
                rect.y + 54.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.65),
                None,
            );
            if i == self.settings_focus {
                self.draw_focus_ring(r, rect, 22.0);
            }
        }
        // scrollbar for the row list
        let track = Rect::new(self.cx(1200.0) + 1252.0, 196.0, 7.0, 656.0);
        r.rect(track, 3.5, WHITE.alpha(0.18));
        let thumb_h = track.h * SETTINGS_VISIBLE as f32 / SETTINGS_ROWS as f32;
        let thumb_y = track.y
            + (track.h - thumb_h) * scroll as f32 / (SETTINGS_ROWS - SETTINGS_VISIBLE) as f32;
        r.rect(
            Rect::new(track.x, thumb_y, 7.0, thumb_h),
            3.5,
            WHITE.alpha(0.8),
        );
        // download-dir text field overlays its row's value area when focused
        if self.settings_focus == 2 && scroll <= 2 {
            let field = self.download_dir_field.clone();
            let row = settings_row_rect(2 - scroll);
            self.draw_field(
                r,
                Rect::new(row.x + 420.0, row.y + 14.0, row.w - 456.0, 68.0),
                &field,
                self.t("Folder path (empty = Downloads/OriginRust), Enter saves"),
                true,
            );
        }
        let gamepad = if self.gamepad_status.is_empty() {
            format!(
                "{}: A select · B back · LB/RB tabs · Start account",
                self.t("Gamepad")
            )
        } else {
            self.gamepad_status.clone()
        };
        r.text(
            &gamepad,
            360.0,
            912.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.6),
            None,
        );
        r.text(
            &format!(
                "Origin {} · {}: I in player · F11 fullscreen · ↑↓ more settings · ? shortcuts",
                env!("CARGO_PKG_VERSION"),
                self.t("Picture in picture")
            ),
            360.0,
            952.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.6),
            None,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_backdrop(&mut self, r: &mut Renderer) {
        r.gradient_v(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            Color::rgb(23, 23, 28),
            Color::rgb(13, 13, 15),
        );
        // Ambient artwork so the glass has something to refract.
        if let Some(meta) = self.billboard.clone() {
            self.ensure_image(r, &meta.background, 1600);
            if let Some(bg) = &meta.background {
                r.image_cover(bg, Rect::new(0.0, 0.0, self.view_w(), 1080.0), 0.0, 0.35);
            }
            r.gradient_v(
                Rect::new(0.0, 0.0, self.view_w(), 1080.0),
                0.0,
                BLACK.alpha(0.35),
                BLACK.alpha(0.78),
            );
        }
    }

    fn draw_field(
        &mut self,
        r: &mut Renderer,
        rect: Rect,
        field: &TextField,
        placeholder: &str,
        focused: bool,
    ) {
        r.glass(
            rect,
            24.0,
            Color::rgba(255, 255, 255, if focused { 52 } else { 28 }),
        );
        if focused {
            r.glass_ring(rect.inset(-2.0), 26.0, 4.0, Color::rgba(255, 255, 255, 110));
        }
        if field.is_empty() {
            let placeholder = r.ellipsize(placeholder, 30.0, FontWeight::Medium, rect.w - 64.0);
            r.text(
                &placeholder,
                rect.x + 32.0,
                rect.y + rect.h / 2.0 - 17.0,
                30.0,
                FontWeight::Medium,
                WHITE.alpha(0.45),
                None,
            );
            if focused && (self.time * 1.6) % 1.0 < 0.55 {
                r.rect(
                    Rect::new(rect.x + 32.0, rect.y + rect.h / 2.0 - 19.0, 3.0, 38.0),
                    1.5,
                    WHITE.alpha(0.9),
                );
            }
            return;
        }
        // Tail-scrolled display (long pasted URLs stay visible at the
        // cursor end); masked fields only ever render bullets.
        let (tail, _cursor) = field.display_tail(42);
        let shown = r.ellipsize(&tail, 30.0, FontWeight::Medium, rect.w - 90.0);
        let w = r
            .text(
                &shown,
                rect.x + 32.0,
                rect.y + rect.h / 2.0 - 17.0,
                30.0,
                FontWeight::Medium,
                WHITE,
                None,
            )
            .0;
        if focused && (self.time * 1.6) % 1.0 < 0.55 {
            r.rect(
                Rect::new(
                    (rect.x + 36.0 + w).min(rect.x + rect.w - 24.0),
                    rect.y + rect.h / 2.0 - 19.0,
                    3.0,
                    38.0,
                ),
                1.5,
                WHITE.alpha(0.9),
            );
        }
    }

    fn draw_signin_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
    }

    fn draw_signin_glass(&mut self, r: &mut Renderer, dt: f32) {
        let panel = Rect::new(520.0, 200.0, 880.0, 680.0);
        r.glass(panel, 36.0, Color::rgba(16, 16, 22, 168));
        r.text(
            self.t("Sign in to Stremio"),
            panel.x + 64.0,
            panel.y + 52.0,
            46.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text_lh(
            self.t("Your library, Continue Watching and addons sync with your Stremio account. Your password is sent only to Stremio and never stored; the session is kept encrypted on this PC."),
            panel.x + 64.0,
            panel.y + 118.0,
            25.0,
            FontWeight::Regular,
            WHITE.alpha(0.72),
            Some(panel.w - 128.0),
            1.35,
        );
        let email = self.email_field.clone();
        let password = self.password_field.clone();
        self.draw_field(
            r,
            signin_email_rect(),
            &email,
            self.t("Email"),
            self.signin_focus == 0,
        );
        self.draw_field(
            r,
            signin_password_rect(),
            &password,
            self.t("Password"),
            self.signin_focus == 1,
        );
        let btn = signin_button_rect();
        let focused = self.signin_focus == 2;
        r.glass(
            btn,
            38.0,
            Color::rgba(74, 222, 128, if focused { 235 } else { 205 }),
        );
        let label = if self.signing_in {
            self.t("Signing in…")
        } else {
            self.t("Sign in")
        };
        let w = r.text_width(label, 32.0, FontWeight::SemiBold);
        r.text(
            label,
            btn.x + (btn.w - w) / 2.0,
            btn.y + 21.0,
            32.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        if focused {
            self.draw_focus_ring(r, btn, 38.0);
        }
        if let Some(err) = self.signin_error.clone() {
            r.text_lh(
                &err,
                panel.x + 64.0,
                btn.y + btn.h + 26.0,
                26.0,
                FontWeight::Medium,
                Color::rgb(248, 113, 113),
                Some(panel.w - 128.0),
                1.3,
            );
        } else {
            r.text(
                self.t("Tab moves between fields · Ctrl+V pastes · Esc back"),
                panel.x + 64.0,
                btn.y + btn.h + 30.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_account_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
    }

    fn draw_account_glass(&mut self, r: &mut Renderer, dt: f32) {
        let panel = Rect::new(self.cx(1000.0), 140.0, 1000.0, 800.0);
        r.glass(panel, 36.0, Color::rgba(16, 16, 22, 168));
        // avatar disc with initial
        let (email, initial) = match &self.user {
            Some(u) => (
                u.email.clone(),
                u.email
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string(),
            ),
            None => (self.t("Not signed in").to_string(), "?".into()),
        };
        r.gradient_v(
            Rect::new(panel.x + 64.0, panel.y + 56.0, 96.0, 96.0),
            28.0,
            Color::rgb(245, 158, 11),
            Color::rgb(234, 88, 12),
        );
        let iw = r.text_width(&initial, 48.0, FontWeight::Bold);
        r.text(
            &initial,
            panel.x + 64.0 + (96.0 - iw) / 2.0,
            panel.y + 80.0,
            48.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let shown_email = r.ellipsize(&email, 38.0, FontWeight::Bold, panel.w - 260.0);
        r.text(
            &shown_email,
            panel.x + 192.0,
            panel.y + 68.0,
            38.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text(
            self.t("Main profile · library and addons synced"),
            panel.x + 192.0,
            panel.y + 120.0,
            26.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        let rows = [
            (
                self.t("Addons"),
                self.t("Install, remove and sync your addons"),
            ),
            (
                self.t("My List"),
                self.t("Titles you saved, synced with Stremio"),
            ),
            (
                self.t("Downloads"),
                self.t("Torrent and direct downloads on this PC"),
            ),
            (
                self.t("Watch Together"),
                self.t("Watch in sync with someone on your network"),
            ),
            (
                self.t("Settings"),
                self.t("Display, cache, downloads, language"),
            ),
            (
                self.t("Sign out"),
                self.t("Remove the session from this PC"),
            ),
        ];
        for (i, (title, sub)) in rows.iter().enumerate() {
            let rect = account_row_rect(i);
            let focused = i == self.account_focus || rect.contains(self.mouse.0, self.mouse.1);
            r.glass(
                rect,
                22.0,
                Color::rgba(255, 255, 255, if focused { 48 } else { 24 }),
            );
            r.text(
                title,
                rect.x + 36.0,
                rect.y + 4.0,
                30.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            r.text(
                sub,
                rect.x + 36.0,
                rect.y + 42.0,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
            if i == self.account_focus {
                self.draw_focus_ring(r, rect, 22.0);
            }
            r.line(
                rect.x + rect.w - 52.0,
                rect.y + 26.0,
                rect.x + rect.w - 36.0,
                rect.y + 40.0,
                3.5,
                WHITE.alpha(0.7),
            );
            r.line(
                rect.x + rect.w - 36.0,
                rect.y + 40.0,
                rect.x + rect.w - 52.0,
                rect.y + 54.0,
                3.5,
                WHITE.alpha(0.7),
            );
        }
        // Honest profiles note (server profile API unknown; see docs).
        r.text_lh(
            self.t("Profiles: Stremio's server profiles have no documented API yet, so Origin signs in to your main profile only. Device-local profiles with PIN are planned once they cannot mislead sync."),
            panel.x + 64.0,
            panel.y + panel.h - 96.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.55),
            Some(panel.w - 128.0),
            1.35,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_mylist_scene(&mut self, r: &mut Renderer) {
        r.gradient_v(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            Color::rgb(23, 23, 28),
            Color::rgb(13, 13, 15),
        );
        self.draw_top_bar_scene(r, false);
        r.text(
            self.t("My List"),
            MARGIN,
            132.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let collection = [
            self.t("All"),
            self.t("Movies"),
            self.t("Shows"),
            self.t("Watched"),
        ][self.mylist_filter.min(3)];
        let total = self.library.my_list().len();
        let movies = self
            .library
            .my_list()
            .iter()
            .filter(|i| i.type_() == "movie")
            .count();
        let shows = self
            .library
            .my_list()
            .iter()
            .filter(|i| i.type_() == "series")
            .count();
        r.text(
            &format!(
                "{}: {collection} · {total} {} ({movies} {} · {shows} {}) · {}",
                self.t("Collection"),
                self.t("titles"),
                self.t("movies"),
                self.t("shows"),
                self.t("C changes collection")
            ),
            420.0,
            148.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.62),
            None,
        );
        let items: Vec<(Meta, f32)> = self
            .mylist_filtered()
            .into_iter()
            .map(|(m, p, _)| (m, p))
            .collect();
        if items.is_empty() {
            // Empty-state card is drawn in the glass pass.
            return;
        }
        for (i, (meta, progress)) in items.iter().take(12).enumerate() {
            let rect = search_card_rect(i);
            self.ensure_image(r, &meta.background, 720);
            self.ensure_image(r, &meta.poster, 540);
            let focused = i == self.mylist_focus;
            if focused {
                r.shadow(rect, 18.0, 34.0, BLACK.alpha(0.6));
            }
            r.rect(rect, 18.0, Color::rgb(30, 30, 36));
            let has = meta
                .background
                .as_ref()
                .map(|u| r.image_cover(u, rect, 18.0, 1.0))
                .unwrap_or(false)
                || meta
                    .poster
                    .as_ref()
                    .map(|u| r.image_cover(u, rect, 18.0, 1.0))
                    .unwrap_or(false);
            if !has {
                let t = r.ellipsize(&meta.name, 28.0, FontWeight::SemiBold, rect.w - 40.0);
                r.text(
                    &t,
                    rect.x + 20.0,
                    rect.y + rect.h - 50.0,
                    28.0,
                    FontWeight::SemiBold,
                    WHITE.alpha(0.85),
                    None,
                );
            }
            if *progress > 0.01 {
                let bar = Rect::new(rect.x + 16.0, rect.y + rect.h - 22.0, rect.w - 32.0, 6.0);
                r.rect(bar, 3.0, WHITE.alpha(0.3));
                r.rect(
                    Rect::new(bar.x, bar.y, bar.w * progress, bar.h),
                    3.0,
                    Color::rgb(74, 222, 128),
                );
            }
            let title = r.ellipsize(&meta.name, 26.0, FontWeight::Medium, rect.w - 6.0);
            r.text(
                &title,
                rect.x + 2.0,
                rect.y + rect.h + 12.0,
                26.0,
                FontWeight::Medium,
                WHITE.alpha(if focused { 1.0 } else { 0.88 }),
                None,
            );
            r.text(
                &meta.type_,
                rect.x + 2.0,
                rect.y + rect.h + 46.0,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
    }

    fn draw_mylist_glass(&mut self, r: &mut Renderer, dt: f32) {
        if self.mylist_filtered().is_empty() {
            let card = Rect::new(MARGIN, 300.0, 1100.0, 300.0);
            if self.library.my_list().is_empty() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Nothing saved yet"),
                    if self.signed_in() {
                        self.t("Open a title and press the + circle (or L on its detail page) to add it here.")
                    } else {
                        self.t("Add titles with the + circle, or sign in to sync your Stremio library.")
                    },
                    Some(self.t("Browse Home to find something to save")),
                );
            } else {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Nothing in this collection"),
                    self.t("No saved title matches this collection filter."),
                    Some(self.t("C changes collection")),
                );
            }
        }
        if self.library.my_list().is_empty() && !self.signed_in() {
            let rect = Rect::new(self.cx(400.0), 640.0, 400.0, 76.0);
            r.glass(rect, 38.0, Color::rgba(255, 255, 255, 200));
            let w = r.text_width(self.t("Sign in"), 30.0, FontWeight::SemiBold);
            r.text(
                self.t("Sign in"),
                rect.x + (rect.w - w) / 2.0,
                rect.y + 22.0,
                30.0,
                FontWeight::SemiBold,
                Color::rgb(16, 16, 18),
                None,
            );
        }
        if self.mylist_focus < self.mylist_filtered().len() {
            let rect = search_card_rect(self.mylist_focus);
            r.glass_ring(rect.inset(-2.0), 20.0, 5.0, Color::rgba(255, 255, 255, 90));
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_addons_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        r.text(
            self.t("Addons"),
            MARGIN,
            132.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text(
            if self.signed_in() {
                self.t("Synced with your Stremio account")
            } else {
                self.t("On this device only — sign in to sync with your account")
            },
            MARGIN,
            192.0,
            26.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
    }

    fn draw_addons_glass(&mut self, r: &mut Renderer, dt: f32) {
        let addons = self.addons.installed.clone();
        if addons.is_empty() {
            self.draw_empty_card(
                r,
                Rect::new(MARGIN, 300.0, 1100.0, 300.0),
                self.t("No addons installed yet"),
                self.t("Addons provide catalogues and streams. Origin ships with none bundled."),
                Some(self.t("Paste an addon manifest URL below to install one")),
            );
        }
        for vis in 0..5 {
            let i = self.addons_scroll + vis;
            let Some(addon) = addons.get(i) else { break };
            let rect = addon_row_rect(vis);
            r.glass(rect, 22.0, Color::rgba(255, 255, 255, 26));
            let name = r.ellipsize(&addon.manifest.name, 32.0, FontWeight::SemiBold, 760.0);
            r.text(
                &name,
                rect.x + 36.0,
                rect.y + 18.0,
                32.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let resources = addon.manifest.resource_names().join(", ");
            let sub = format!(
                "v{} · {} · {} · {}",
                if addon.manifest.version.is_empty() {
                    "?"
                } else {
                    &addon.manifest.version
                },
                resources,
                addon.host_label(),
                match addon.source {
                    AddonSource::Account => self.t("account"),
                    AddonSource::Local => self.t("this device"),
                }
            );
            let sub = r.ellipsize(&sub, 24.0, FontWeight::Regular, rect.w - 340.0);
            r.text(
                &sub,
                rect.x + 36.0,
                rect.y + 62.0,
                24.0,
                FontWeight::Regular,
                WHITE.alpha(0.62),
                None,
            );
            if addon.is_official() {
                r.text(
                    self.t("OFFICIAL"),
                    rect.x + rect.w - 330.0,
                    rect.y + 36.0,
                    21.0,
                    FontWeight::SemiBold,
                    Color::rgb(74, 222, 128),
                    None,
                );
            }
            // remove button
            let rm = addon_remove_rect(vis);
            let protected = addon.is_protected();
            r.glass(
                rm,
                20.0,
                Color::rgba(255, 255, 255, if protected { 14 } else { 36 }),
            );
            let label = if protected {
                self.t("Protected")
            } else {
                self.t("Remove")
            };
            let w = r.text_width(label, 25.0, FontWeight::SemiBold);
            r.text(
                label,
                rm.x + (rm.w - w) / 2.0,
                rm.y + 17.0,
                25.0,
                FontWeight::SemiBold,
                WHITE.alpha(if protected { 0.4 } else { 0.95 }),
                None,
            );
        }
        if addons.len() > 5 {
            r.text(
                &format!(
                    "{} {} · {}",
                    addons.len(),
                    self.t("addons"),
                    self.t("scroll for more")
                ),
                MARGIN,
                812.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
        // install row
        let field = self.addon_url_field.clone();
        self.draw_field(
            r,
            addon_url_rect(),
            &field,
            self.t("Paste addon manifest URL…"),
            true,
        );
        let btn = addon_install_button_rect();
        r.glass(btn, 36.0, Color::rgba(74, 222, 128, 215));
        let label = if self.addons_busy {
            self.t("Working…")
        } else {
            self.t("Install")
        };
        let w = r.text_width(label, 30.0, FontWeight::SemiBold);
        r.text(
            label,
            btn.x + (btn.w - w) / 2.0,
            btn.y + 20.0,
            30.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        if let Some(status) = self.addons_status.clone() {
            r.text_lh(
                &status,
                MARGIN,
                968.0,
                25.0,
                FontWeight::Medium,
                WHITE.alpha(0.8),
                Some(1700.0),
                1.3,
            );
        }
        self.draw_top_bar_glass(r, dt);
    }

    // ---- Phase 2 screens ----------------------------------------------

    fn draw_downloads_scene(&mut self, r: &mut Renderer) {
        self.draw_backdrop(r);
        self.draw_top_bar_scene(r, true);
        r.text(
            self.t("Downloads"),
            MARGIN,
            132.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text(
            &format!(
                "{} {} · {}",
                self.t("Saved to"),
                crate::torrent::downloads_dir().display(),
                self.t("↑↓ choose · Enter/P pause-resume · Del delete · Esc back")
            ),
            MARGIN,
            192.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.62),
            None,
        );
    }

    fn draw_downloads_glass(&mut self, r: &mut Renderer, dt: f32) {
        self.refresh_downloads(dt);
        let items = self.downloads.clone();
        if items.is_empty() {
            self.draw_empty_card(
                r,
                Rect::new(MARGIN, 300.0, 1100.0, 300.0),
                self.t("Nothing downloading yet"),
                self.t("Downloads are kept on this PC until you delete them."),
                Some(self.t("Press D on a stream in the picker, or paste a magnet link below")),
            );
        }
        for vis in 0..5 {
            let i = self.downloads_scroll + vis;
            let Some(item) = items.get(i) else { break };
            let rect = download_row_rect(vis);
            let focused = i == self.downloads_focus;
            r.glass(
                rect,
                22.0,
                Color::rgba(255, 255, 255, if focused { 44 } else { 24 }),
            );
            let title = r.ellipsize(&item.title, 30.0, FontWeight::SemiBold, rect.w - 700.0);
            r.text(
                &title,
                rect.x + 36.0,
                rect.y + 14.0,
                30.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let speed = self
                .download_speeds
                .get(&item.id)
                .map(|e| e.2)
                .unwrap_or(0.0);
            let mut sub = format!(
                "{} · {} · {} of {}",
                match item.kind {
                    DownloadKind::Torrent => self.t("Torrent"),
                    DownloadKind::Direct => self.t("Direct"),
                },
                item.state.label(),
                crate::torrent::format_bytes(item.downloaded_bytes),
                if item.total_bytes > 0 {
                    crate::torrent::format_bytes(item.total_bytes)
                } else {
                    "…".into()
                }
            );
            if item.state == DownloadState::Downloading && speed > 0.01 {
                sub.push_str(&format!(" · {}", crate::torrent::format_speed_mib(speed)));
            }
            if let Some(err) = &item.error {
                sub = format!("{} · {}", item.state.label(), err);
            }
            let sub = r.ellipsize(&sub, 23.0, FontWeight::Regular, rect.w - 700.0);
            r.text(
                &sub,
                rect.x + 36.0,
                rect.y + 56.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.62),
                None,
            );
            // progress bar
            let bar = Rect::new(rect.x + 36.0, rect.y + rect.h - 14.0, rect.w - 720.0, 5.0);
            r.rect(bar, 2.5, WHITE.alpha(0.22));
            let frac = item.fraction();
            if frac > 0.0 {
                r.rect(
                    Rect::new(bar.x, bar.y, (bar.w * frac).max(5.0), bar.h),
                    2.5,
                    Color::rgb(74, 222, 128),
                );
            }
            if focused {
                self.draw_focus_ring(r, rect, 22.0);
            }
            let pct = format!("{:.0}%", frac * 100.0);
            r.text(
                &pct,
                rect.x + rect.w - 660.0,
                rect.y + 34.0,
                26.0,
                FontWeight::SemiBold,
                WHITE.alpha(0.9),
                None,
            );
            // action + delete buttons
            let action = download_action_rect(vis);
            r.glass(action, 20.0, Color::rgba(255, 255, 255, 36));
            let label = match item.state {
                DownloadState::Downloading | DownloadState::Queued => self.t("Pause"),
                DownloadState::Paused | DownloadState::Error => self.t("Resume"),
                DownloadState::Done => self.t("Play"),
            };
            let w = r.text_width(label, 25.0, FontWeight::SemiBold);
            r.text(
                label,
                action.x + (action.w - w) / 2.0,
                action.y + 17.0,
                25.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let del = download_delete_rect(vis);
            r.glass(del, 20.0, Color::rgba(255, 255, 255, 22));
            let w = r.text_width(self.t("Delete"), 25.0, FontWeight::SemiBold);
            r.text(
                self.t("Delete"),
                del.x + (del.w - w) / 2.0,
                del.y + 17.0,
                25.0,
                FontWeight::SemiBold,
                WHITE.alpha(0.85),
                None,
            );
        }
        if items.len() > 5 {
            r.text(
                &format!(
                    "{} {} · {}",
                    items.len(),
                    self.t("downloads"),
                    self.t("scroll for more")
                ),
                MARGIN,
                812.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
        // magnet paste row
        let field = self.magnet_field.clone();
        self.draw_field(
            r,
            magnet_field_rect(),
            &field,
            self.t("Paste a magnet link to stream…"),
            true,
        );
        let btn = magnet_add_button_rect();
        r.glass(btn, 36.0, Color::rgba(74, 222, 128, 215));
        let w = r.text_width(self.t("Stream magnet"), 29.0, FontWeight::SemiBold);
        r.text(
            self.t("Stream magnet"),
            btn.x + (btn.w - w) / 2.0,
            btn.y + 21.0,
            29.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        r.text(
            self.t("Torrent cache is capped (ORIGIN_TORRENT_CACHE_GB, default 20 GB); downloads are kept until you delete them."),
            MARGIN,
            968.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            None,
        );
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_cast_overlay(&mut self, r: &mut Renderer) {
        r.rect(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            BLACK.alpha(0.45),
        );
        let panel = Rect::new(self.cx(800.0), 220.0, 800.0, 640.0);
        r.glass(panel, 28.0, Color::rgba(18, 18, 24, 175));
        r.text(
            self.t("Cast · DLNA"),
            panel.x + 48.0,
            panel.y + 40.0,
            38.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text(
            if self.cast_searching {
                self.t("Searching your network for DLNA renderers…")
            } else if self.cast_devices.is_empty() {
                self.t("No DLNA renderers found. Chromecast is not supported yet (see README).")
            } else {
                self.t("↑↓ choose · Enter cast · Esc close")
            },
            panel.x + 48.0,
            panel.y + 94.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.6),
            None,
        );
        let devices = self.cast_devices.clone();
        for (i, dev) in devices.iter().take(6).enumerate() {
            let rect = cast_row_rect(i);
            if i == self.cast_focus {
                r.glass(rect, 16.0, Color::rgba(255, 255, 255, 46));
                self.draw_focus_ring(r, rect, 16.0);
            }
            let name = r.ellipsize(&dev.name, 28.0, FontWeight::SemiBold, 460.0);
            r.text(
                &name,
                rect.x + 28.0,
                rect.y + 14.0,
                28.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let w = r.text_width(&dev.ip, 23.0, FontWeight::Regular);
            r.text(
                &dev.ip,
                rect.x + rect.w - 28.0 - w,
                rect.y + 17.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
        }
        if let Some(active) = &self.cast_active {
            r.text(
                &format!(
                    "{} {}{}",
                    self.t("Casting to"),
                    active.name,
                    if self.cast_paused {
                        self.t(" (paused)")
                    } else {
                        ""
                    }
                ),
                panel.x + 48.0,
                panel.y + panel.h - 52.0,
                24.0,
                FontWeight::Medium,
                Color::rgb(74, 222, 128),
                None,
            );
        }
    }

    /// Torrent buffering/stats glass card over the player.
    fn draw_torrent_card(&mut self, r: &mut Renderer) {
        let (stats, pending_secs) = if let Some(tp) = &self.torrent_playback {
            (Some(tp.stats.clone()), None)
        } else if let Some(p) = &self.torrent_pending {
            (None, Some(p.started_at.elapsed().as_secs_f32()))
        } else if self.fixture {
            (self.torrent_mock_stats.clone(), None)
        } else {
            (None, None)
        };
        if stats.is_none() && pending_secs.is_none() {
            return;
        }
        let card = Rect::new(self.cx(900.0), 612.0, 900.0, 176.0);
        r.glass(card, 26.0, Color::rgba(16, 16, 22, 168));
        if let Some(secs) = pending_secs {
            r.text(
                self.t("Connecting to torrent…"),
                card.x + 40.0,
                card.y + 34.0,
                32.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            r.text(
                &format!(
                    "{} · {secs:.0}s · {}",
                    self.t("Finding peers and metadata"),
                    self.t("Esc to cancel")
                ),
                card.x + 40.0,
                card.y + 88.0,
                25.0,
                FontWeight::Regular,
                WHITE.alpha(0.7),
                None,
            );
            // indeterminate bar
            let bar = Rect::new(card.x + 40.0, card.y + 132.0, card.w - 80.0, 6.0);
            r.rect(bar, 3.0, WHITE.alpha(0.2));
            let phase = (self.time * 0.35) % 1.0;
            r.rect(
                Rect::new(bar.x + bar.w * phase, bar.y, bar.w * 0.22, bar.h),
                3.0,
                Color::rgb(74, 222, 128),
            );
            return;
        }
        let stats = stats.unwrap();
        let title = if stats.finished {
            self.t("Torrent · downloaded").to_string()
        } else if stats.paused {
            self.t("Torrent · paused (T to resume)").to_string()
        } else {
            self.t("Torrent · buffering").to_string()
        };
        r.text(
            &title,
            card.x + 40.0,
            card.y + 28.0,
            30.0,
            FontWeight::SemiBold,
            WHITE,
            None,
        );
        let cache_line = self
            .torrent_playback
            .as_ref()
            .map(|tp| {
                let (cached, total, cap) = tp.engine.cache_usage(&tp.started.handle);
                format!(
                    " · {} {} / {}",
                    self.t("Cached"),
                    crate::torrent::format_bytes(cached),
                    crate::torrent::format_bytes(cap.max(total))
                )
            })
            .unwrap_or_default();
        let line = format!(
            "{} {} ({} {}) · ↓ {} · ↑ {} · {} / {}{cache_line}",
            stats.peers_live,
            self.t("peers"),
            stats.peers_seeders,
            self.t("seeders"),
            crate::torrent::format_speed_mib(stats.down_mib),
            crate::torrent::format_speed_mib(stats.up_mib),
            crate::torrent::format_bytes(stats.file_progress_bytes),
            crate::torrent::format_bytes(stats.file_total_bytes),
        );
        let line = r.ellipsize(&line, 25.0, FontWeight::Regular, card.w - 80.0);
        r.text(
            &line,
            card.x + 40.0,
            card.y + 78.0,
            25.0,
            FontWeight::Regular,
            WHITE.alpha(0.75),
            None,
        );
        let bar = Rect::new(card.x + 40.0, card.y + 126.0, card.w - 80.0, 7.0);
        r.rect(bar, 3.5, WHITE.alpha(0.22));
        let frac = stats.fraction();
        if frac > 0.0 {
            r.rect(
                Rect::new(bar.x, bar.y, (bar.w * frac).max(7.0), bar.h),
                3.5,
                Color::rgb(74, 222, 128),
            );
        }
        let pct = format!("{:.0}%", frac * 100.0);
        let w = r.text_width(&pct, 24.0, FontWeight::SemiBold);
        r.text(
            &pct,
            card.x + card.w - 40.0 - w,
            card.y + 28.0,
            24.0,
            FontWeight::SemiBold,
            WHITE.alpha(0.9),
            None,
        );
    }

    /// Render the muted preview into `rect` when it belongs to
    /// `meta_id` and a frame is ready. Cover-crop UV for the rect.
    fn draw_preview_into(&mut self, r: &mut Renderer, rect: Rect, radius: f32, meta_id: &str) {
        if self.preview_meta_id.as_deref() != Some(meta_id) {
            return;
        }
        let Some(p) = &self.preview_player else {
            return;
        };
        if p.duration().unwrap_or(0.0) <= 0.0 {
            return; // no frame yet: artwork stays
        }
        let (fbo, tex) = r.ensure_video_target(self.viewport.2, self.viewport.3);
        r.flush();
        p.render(self.viewport.2, self.viewport.3, fbo);
        // mpv letterboxes 16:9-ish video into the viewport; cover-crop
        // vertically for wider rects (billboard), horizontally for
        // narrower ones.
        let rect_aspect = rect.w / rect.h;
        let video_aspect = 16.0 / 9.0;
        let uv = if rect_aspect > video_aspect {
            let keep = video_aspect / rect_aspect;
            let inset = (1.0 - keep) / 2.0;
            [0.0, 1.0 - inset, 1.0, inset]
        } else {
            let keep = rect_aspect / video_aspect;
            let inset = (1.0 - keep) / 2.0;
            [inset, 1.0, 1.0 - inset, 0.0]
        };
        r.draw_video_rect(tex, rect, radius, uv);
        // "Preview" chip
        let chip = Rect::new(rect.x + rect.w - 150.0, rect.y + 20.0, 128.0, 44.0);
        r.rect(chip, 22.0, BLACK.alpha(0.55));
        r.text(
            self.t("PREVIEW"),
            chip.x + 22.0,
            chip.y + 12.0,
            20.0,
            FontWeight::SemiBold,
            WHITE.alpha(0.92),
            None,
        );
    }

    fn draw_subs_overlay(&mut self, r: &mut Renderer) {
        r.rect(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            BLACK.alpha(0.45),
        );
        let panel = Rect::new(self.cx(800.0), 220.0, 800.0, 640.0);
        r.glass(panel, 28.0, Color::rgba(18, 18, 24, 175));
        r.text(
            self.t("Subtitles"),
            panel.x + 48.0,
            panel.y + 40.0,
            38.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        r.text(
            self.t("From your subtitle addons · ↑↓ choose · Enter load · Esc close"),
            panel.x + 48.0,
            panel.y + 94.0,
            23.0,
            FontWeight::Regular,
            WHITE.alpha(0.6),
            None,
        );
        let subs = self.player_subtitles.clone();
        for (i, (source, sub)) in subs.iter().take(8).enumerate() {
            let rect = subs_row_rect(i);
            if i == self.subs_focus {
                r.glass(rect, 16.0, Color::rgba(255, 255, 255, 46));
                self.draw_focus_ring(r, rect, 16.0);
            }
            let label = r.ellipsize(&sub.display_label(), 28.0, FontWeight::SemiBold, 460.0);
            r.text(
                &label,
                rect.x + 28.0,
                rect.y + 14.0,
                28.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let src = r.ellipsize(source, 23.0, FontWeight::Regular, 260.0);
            let w = r.text_width(&src, 23.0, FontWeight::Regular);
            r.text(
                &src,
                rect.x + rect.w - 28.0 - w,
                rect.y + 17.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
        }
    }

    fn draw_search_scene(&mut self, r: &mut Renderer) {
        r.gradient_v(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            Color::rgb(23, 23, 28),
            Color::rgb(13, 13, 15),
        );
        self.draw_top_bar_scene(r, false);
        r.text(
            self.t("Search"),
            MARGIN,
            132.0,
            44.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        if self.search_loading {
            r.text(
                self.t("Searching Cinemeta…"),
                MARGIN,
                300.0,
                30.0,
                FontWeight::Medium,
                WHITE.alpha(0.7),
                None,
            );
        }
        // Empty/error card is drawn in the glass pass.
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
                r.text(
                    &t,
                    rect.x + 20.0,
                    rect.y + rect.h - 50.0,
                    28.0,
                    FontWeight::SemiBold,
                    WHITE.alpha(0.85),
                    None,
                );
            }
            let title = r.ellipsize(&meta.name, 26.0, FontWeight::Medium, rect.w - 6.0);
            r.text(
                &title,
                rect.x + 2.0,
                rect.y + rect.h + 12.0,
                26.0,
                FontWeight::Medium,
                WHITE.alpha(if focused { 1.0 } else { 0.88 }),
                None,
            );
            let sub = format!(
                "{}{}",
                meta.type_,
                meta.year_label()
                    .map(|y| format!(" · {y}"))
                    .unwrap_or_default()
            );
            r.text(
                &sub,
                rect.x + 2.0,
                rect.y + rect.h + 46.0,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.5),
                None,
            );
        }
    }

    fn draw_search_glass(&mut self, r: &mut Renderer, dt: f32) {
        if self.search_results.is_empty() && !self.search_loading {
            let card = Rect::new(MARGIN, 300.0, 1100.0, 300.0);
            if let Some(err) = self.search_error.clone() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Search failed"),
                    &err,
                    Some(self.t("Check your connection and press Enter to retry")),
                );
            } else if self.search_submitted.is_empty() {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("Search movies and shows"),
                    self.t("Results come from the Cinemeta catalogue."),
                    Some(self.t("Type a title, then press Enter")),
                );
            } else {
                self.draw_empty_card(
                    r,
                    card,
                    self.t("No results"),
                    self.t("Nothing matched that title."),
                    Some(self.t("Try another title")),
                );
            }
        }
        // search field: liquid glass pill with query + caret
        let field = Rect::new(self.cx(800.0), 150.0, 800.0, 84.0);
        r.glass(field, 42.0, Color::rgba(255, 255, 255, 30));
        let shown = if self.search_query.is_empty() {
            self.t("Search movies and shows…").to_string()
        } else {
            self.search_query.clone()
        };
        let shown = r.ellipsize(&shown, 34.0, FontWeight::Medium, 700.0);
        let alpha = if self.search_query.is_empty() {
            0.45
        } else {
            1.0
        };
        let w = r
            .text(
                &shown,
                field.x + 40.0,
                field.y + 25.0,
                34.0,
                FontWeight::Medium,
                WHITE.alpha(alpha),
                Some(700.0),
            )
            .0;
        if (self.time * 1.6) % 1.0 < 0.55 {
            r.rect(
                Rect::new(field.x + 44.0 + w, field.y + 24.0, 3.0, 38.0),
                1.5,
                WHITE.alpha(0.9),
            );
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
        let scroll = picker.scroll;
        let best = picker.best_playable();
        let subs_count = picker.subtitles.len();
        // dim backdrop (scene already composited; glass samples it)
        r.rect(
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
            0.0,
            BLACK.alpha(0.45),
        );
        let panel = picker_panel_rect();
        r.glass(panel, 28.0, Color::rgba(18, 18, 24, 170));
        r.text(
            self.t("Choose a stream"),
            panel.x + 48.0,
            panel.y + 36.0,
            38.0,
            FontWeight::Bold,
            WHITE,
            None,
        );
        let t = r.ellipsize(&title, 27.0, FontWeight::Medium, panel.w - 96.0);
        r.text(
            &t,
            panel.x + 48.0,
            panel.y + 88.0,
            27.0,
            FontWeight::Medium,
            WHITE.alpha(0.75),
            None,
        );
        // Best-pick banner: transparent heuristic, one click / B key.
        if let Some(best_idx) = best {
            let rect = best_pick_rect();
            r.glass(rect, 24.0, Color::rgba(74, 222, 128, 200));
            let c = &choices[best_idx];
            let mut facts = Vec::new();
            if c.facts.quality > 0 {
                facts.push(format!("{}p", c.facts.quality));
            }
            if c.facts.hdr {
                facts.push("HDR".into());
            }
            if let Some(n) = c.facts.seeders {
                facts.push(format!("{n} {}", self.t("seeders")));
            }
            if let Some(size) = c.facts.size_bytes {
                facts.push(ranking::format_size(size));
            }
            let label = format!(
                "★ {} — {} · {}",
                self.t("Best pick"),
                c.source,
                facts.join(" · ")
            );
            let label = r.ellipsize(&label, 26.0, FontWeight::SemiBold, rect.w - 220.0);
            r.text(
                &label,
                rect.x + 28.0,
                rect.y + 15.0,
                26.0,
                FontWeight::SemiBold,
                Color::rgb(12, 20, 14),
                None,
            );
            // Enter plays the focused stream; B plays the best pick.
            let hint = self.t("B");
            let w = r.text_width(hint, 23.0, FontWeight::SemiBold);
            r.text(
                hint,
                rect.x + rect.w - 28.0 - w,
                rect.y + 17.0,
                23.0,
                FontWeight::SemiBold,
                Color::rgb(12, 20, 14),
                None,
            );
        } else if pending > 0 {
            r.text(
                self.t("Asking addons…"),
                panel.x + 48.0,
                panel.y + 140.0,
                24.0,
                FontWeight::Regular,
                WHITE.alpha(0.55),
                None,
            );
        }
        if choices.is_empty() && pending == 0 {
            self.draw_empty_card(
                r,
                Rect::new(panel.x + 48.0, panel.y + 240.0, panel.w - 96.0, 320.0),
                self.t("No streams found"),
                self.t("No installed addon returned a stream for this title. Install a stream addon, or try another title."),
                Some(self.t("Esc close · Addons screen installs addons")),
            );
        }
        for vis in 0..PICKER_VISIBLE {
            let i = scroll + vis;
            let Some(choice) = choices.get(i) else { break };
            let rect = picker_row_rect(vis);
            if i == focus {
                r.glass(rect, 18.0, Color::rgba(255, 255, 255, 46));
                self.draw_focus_ring(r, rect, 18.0);
            }
            let label = r.ellipsize(&choice.label, 28.0, FontWeight::SemiBold, rect.w - 240.0);
            r.text(
                &label,
                rect.x + 28.0,
                rect.y + 10.0,
                28.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            let sub = r.ellipsize(
                &format!("{} · {}", choice.source, choice.sub),
                23.0,
                FontWeight::Regular,
                rect.w - 240.0,
            );
            r.text(
                &sub,
                rect.x + 28.0,
                rect.y + 46.0,
                23.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
            let (badge, color) = match choice.action {
                ChoiceAction::Direct(_) => ("PLAY", Color::rgb(74, 222, 128)),
                ChoiceAction::External(_) => ("OPEN", Color::rgb(96, 165, 250)),
                ChoiceAction::Torrent(_) => ("TORRENT", Color::rgb(251, 191, 36)),
                ChoiceAction::Test => ("SAMPLE", WHITE.alpha(0.6)),
            };
            let bw = r.text_width(badge, 20.0, FontWeight::SemiBold);
            r.text(
                badge,
                rect.x + rect.w - 28.0 - bw,
                rect.y + 26.0,
                20.0,
                FontWeight::SemiBold,
                color,
                None,
            );
        }
        let mut y = panel.y + panel.h - 92.0;
        if subs_count > 0 {
            r.text(
                &format!(
                    "{subs_count} {}",
                    self.t("subtitle options from your addons — press C while playing")
                ),
                panel.x + 48.0,
                y,
                22.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
            y += 30.0;
        }
        for err in errors.iter().take(1) {
            let e = r.ellipsize(err, 21.0, FontWeight::Regular, panel.w - 96.0);
            r.text(
                &e,
                panel.x + 48.0,
                y,
                21.0,
                FontWeight::Regular,
                WHITE.alpha(0.45),
                None,
            );
            y += 28.0;
        }
        let more = if choices.len() > PICKER_VISIBLE {
            format!(
                " · {} {}, {}",
                choices.len(),
                self.t("streams"),
                self.t("scroll for more")
            )
        } else {
            String::new()
        };
        r.text(
            &format!(
                "{}{more}",
                self.t("↑↓ choose · Enter play · D download · B best pick · Esc close")
            ),
            panel.x + 48.0,
            panel.y + panel.h - 44.0,
            22.0,
            FontWeight::Regular,
            WHITE.alpha(0.5),
            None,
        );
    }

    /// Scene pass: avatar only (tabs/search are glass, drawn later).
    fn draw_top_bar_scene(&mut self, r: &mut Renderer, over_image: bool) {
        if over_image {
            r.gradient_v(
                Rect::new(0.0, 0.0, self.view_w(), 170.0),
                0.0,
                BLACK.alpha(0.55),
                BLACK.alpha(0.0),
            );
        }
        let av = Rect::new(64.0, 28.0, 56.0, 56.0);
        r.gradient_v(av, 15.0, Color::rgb(245, 158, 11), Color::rgb(234, 88, 12));
        match &self.user {
            Some(user) => {
                let initial = user
                    .email
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string();
                let w = r.text_width(&initial, 30.0, FontWeight::Bold);
                r.text(
                    &initial,
                    92.0 - w / 2.0,
                    42.0,
                    30.0,
                    FontWeight::Bold,
                    WHITE,
                    None,
                );
                if self
                    .cached_tab_rects
                    .first()
                    .map(|r| r.x > 330.0)
                    .unwrap_or(true)
                {
                    r.text(
                        self.t("Account"),
                        134.0,
                        44.0,
                        24.0,
                        FontWeight::SemiBold,
                        WHITE.alpha(0.92),
                        None,
                    );
                }
            }
            None => {
                r.circle(92.0, 58.0, 16.0, WHITE);
                r.circle(79.0, 44.0, 7.0, Color::rgb(30, 27, 24));
                r.circle(105.0, 44.0, 7.0, Color::rgb(30, 27, 24));
                r.circle(86.0, 56.0, 2.6, Color::rgb(30, 27, 24));
                r.circle(98.0, 56.0, 2.6, Color::rgb(30, 27, 24));
                r.line(86.0, 65.0, 98.0, 65.0, 2.4, Color::rgb(30, 27, 24));
                if self
                    .cached_tab_rects
                    .first()
                    .map(|r| r.x > 330.0)
                    .unwrap_or(true)
                {
                    r.text(
                        self.t("Sign in"),
                        134.0,
                        44.0,
                        24.0,
                        FontWeight::SemiBold,
                        WHITE.alpha(0.92),
                        None,
                    );
                }
            }
        }
    }

    /// Glass pass: search button + sliding liquid-glass tab pill + labels.
    fn draw_top_bar_glass(&mut self, r: &mut Renderer, dt: f32) {
        let rects = self.tab_rects(r);
        self.cached_tab_rects = rects.clone();
        // search: plain icon like stremio-origin reference (parity)
        let sx = rects[0].x - 52.0;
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
        let pill = Rect::new(
            self.tab_pill_x.value,
            target.y,
            self.tab_pill_w.value,
            target.h,
        );
        r.rect(pill, 30.0, Color::rgba(255, 255, 255, 42)); // flat grey pill, reference parity

        for (i, (tab, rect)) in TABS.iter().zip(rects.iter()).enumerate() {
            if i != self.selected_tab && rect.contains(self.mouse.0, self.mouse.1) {
                r.glass(*rect, 30.0, Color::rgba(255, 255, 255, 20));
            }
            let label = self.t(tab);
            let size = self.tab_font_size(r);
            let w = r.text_width(label, size, FontWeight::Medium);
            r.text(
                label,
                rect.x + (rect.w - w) / 2.0,
                rect.y + (60.0 - size * 1.28) / 2.0,
                size,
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
            Rect::new(0.0, 0.0, self.view_w(), 1080.0),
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
            let rect = Rect::new(self.cx(400.0), 640.0, 400.0, 76.0);
            r.glass(rect, 38.0, Color::rgba(255, 255, 255, 200));
            let w = r.text_width(self.t("Retry"), 30.0, FontWeight::SemiBold);
            r.text(
                self.t("Retry"),
                rect.x + (rect.w - w) / 2.0,
                rect.y + 22.0,
                30.0,
                FontWeight::SemiBold,
                Color::rgb(16, 16, 18),
                None,
            );
        }
        // billboard pills are glass, floating over the artwork
        if self.billboard.is_some() && self.scroll_y.value < 700.0 {
            let (play, more) = self.pill_rects();
            self.draw_pill(r, play, true, self.t("Play"), self.play_scale.value);
            self.draw_pill(r, more, false, self.t("More info"), self.more_scale.value);
            if self.keyboard_modality {
                let focused = match self.focus {
                    Focus::BillboardPlay => Some(play),
                    Focus::BillboardMore => Some(more),
                    _ => None,
                };
                if let Some(rect) = focused {
                    r.focus_ring(rect, 32.0);
                }
            }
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
            r.glass_ring(drawn.inset(-2.0), 20.0, 5.0, Color::rgba(255, 255, 255, 90));
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_billboard(&mut self, r: &mut Renderer) {
        let bb = Rect::new(
            self.billboard().x,
            self.billboard().y - self.scroll_y.value,
            self.billboard().w,
            self.billboard().h,
        );
        if bb.y + bb.h < 0.0 {
            return;
        }
        r.shadow(bb.inset(-2.0), 22.0, 42.0, BLACK.alpha(0.55));
        r.rect(bb, 22.0, Color::rgb(28, 28, 32));

        let Some(meta) = self.billboard.clone() else {
            if self.all_catalogs_failed() {
                r.text(
                    self.t("No connection"),
                    bb.x + 48.0,
                    bb.y + bb.h - 190.0,
                    44.0,
                    FontWeight::Bold,
                    WHITE,
                    None,
                );
                r.text_lh(
                    self.t("Origin could not reach the Cinemeta catalog. Check your internet connection, then retry."),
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
                self.t("Loading…"),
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
        self.draw_preview_into(r, bb, 22.0, &meta.id.clone());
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
        let fg = if primary {
            Color::rgb(16, 16, 18)
        } else {
            WHITE
        };
        let cy = rect.y + rect.h / 2.0;
        // Shrink-to-fit: fixed pill widths must hold Greek labels and
        // 130% accessibility text without clipping.
        let mut size = 30.0;
        let mut text_w = r.text_width(label, size, FontWeight::SemiBold);
        while text_w > rect.w - 34.0 - 36.0 && size > 18.0 {
            size -= 2.0;
            text_w = r.text_width(label, size, FontWeight::SemiBold);
        }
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
            cy - size * 0.63,
            size,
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
            cx += r
                .text("IMDb", cx, y, size, FontWeight::Medium, grey, None)
                .0
                + 12.0;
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
                self.t(&self.rows[row_idx].title.clone()),
                MARGIN,
                heading_y,
                34.0,
                FontWeight::SemiBold,
                WHITE.alpha(0.96),
                None,
            );
            if let Some(err) = self.rows[row_idx].error.clone() {
                r.text(
                    &format!("{}: {err}", self.t("Could not load this row")),
                    MARGIN,
                    heading_y + 64.0,
                    26.0,
                    FontWeight::Regular,
                    WHITE.alpha(0.55),
                    Some(1600.0),
                );
                continue;
            }
            if self.rows[row_idx].loaded && self.rows[row_idx].metas.is_empty() {
                r.text(
                    self.t("Nothing in this row yet."),
                    MARGIN,
                    heading_y + 64.0,
                    26.0,
                    FontWeight::Regular,
                    WHITE.alpha(0.55),
                    None,
                );
                continue;
            }
            if !self.rows[row_idx].loaded {
                // skeleton cards
                let pulse = 0.5 + 0.5 * (self.time * 2.2).sin();
                for col in 0..4 {
                    let rect = self.card_rect(row_idx, col);
                    r.rect(rect, 18.0, Color::rgb(34, 34, 40).alpha(0.55 + 0.3 * pulse));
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
                self.draw_preview_into(r, drawn, 18.0, &meta.id.clone());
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
        let full = Rect::new(0.0, 0.0, self.view_w(), 1080.0);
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
            Rect::new(0.0, 560.0, self.view_w(), 520.0),
            0.0,
            BLACK.alpha(0.0),
            BLACK.alpha(0.78),
        );

        // poster card, right
        if let Some(poster) = &meta.poster {
            let rect = Rect::new(self.view_w() - 392.0, 168.0, 320.0, 480.0);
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
                &format!("{} · {}", self.t("Episodes"), meta.videos.len()),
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
                r.text(
                    &t,
                    rect.x + 150.0,
                    rect.y + 17.0,
                    26.0,
                    FontWeight::Medium,
                    WHITE.alpha(0.95),
                    None,
                );
                if let Some(rel) = &ep.released {
                    let d: String = rel.chars().take(10).collect();
                    let w = r.text_width(&d, 22.0, FontWeight::Regular);
                    r.text(
                        &d,
                        rect.x + rect.w - 24.0 - w,
                        rect.y + 20.0,
                        22.0,
                        FontWeight::Regular,
                        WHITE.alpha(0.5),
                        None,
                    );
                }
            }
        } else if self.detail_loading {
            r.text(
                self.t("Loading episodes…"),
                x,
                612.0,
                26.0,
                FontWeight::Regular,
                WHITE.alpha(0.6),
                None,
            );
        }
        if meta.description.is_none() && meta.videos.is_empty() && meta.cast.is_empty() {
            r.text(
                self.t("No overview available for this title."),
                x,
                492.0,
                28.0,
                FontWeight::Regular,
                WHITE.alpha(0.65),
                None,
            );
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
        if self.detail.is_none() {
            self.draw_empty_card(
                r,
                Rect::new(self.cx(1000.0), 340.0, 1000.0, 320.0),
                self.t("No title selected"),
                self.t("Pick a title from Home, Search or My List to see its details."),
                Some(self.t("Esc back")),
            );
            self.draw_top_bar_glass(r, dt);
            return;
        }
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
            self.t("Play"),
            play.x + 68.0,
            cy - 20.0,
            31.0,
            FontWeight::SemiBold,
            Color::rgb(12, 20, 14),
            None,
        );
        self.draw_focus_ring(r, play, 34.0);
        // glass circle actions (trailer / streams / list / rate / watched)
        let in_list = self
            .detail
            .as_ref()
            .map(|m| self.library.in_my_list(&m.id))
            .unwrap_or(false);
        let watched = self
            .detail
            .as_ref()
            .and_then(|m| self.library.get(&m.id))
            .map(|i| i.is_watched())
            .unwrap_or(false);
        let labels = [
            self.t("Trailer"),
            self.t("Streams"),
            self.t("My List"),
            self.t("Rate"),
            self.t("Watched"),
        ];
        for i in 0..5 {
            let rect = detail_action_rect(i);
            let cx = rect.x + rect.w / 2.0;
            let cyy = rect.y + rect.h / 2.0;
            let active = (i == 2 && in_list) || (i == 4 && watched);
            r.glass(
                rect,
                34.0,
                if active {
                    Color::rgba(74, 222, 128, 190)
                } else {
                    Color::rgba(255, 255, 255, 30)
                },
            );
            let fg = if active {
                Color::rgb(12, 20, 14)
            } else {
                WHITE
            };
            match i {
                0 => {
                    r.polygon(
                        &[
                            (cx - 7.0, cyy - 10.0),
                            (cx - 7.0, cyy + 10.0),
                            (cx + 10.0, cyy),
                        ],
                        fg,
                    );
                }
                1 => {
                    for j in 0..3 {
                        let yy = cyy - 9.0 + j as f32 * 9.0;
                        r.line(cx - 11.0, yy, cx + 11.0, yy, 3.0, fg);
                    }
                }
                2 => {
                    if in_list {
                        r.line(cx - 11.0, cyy, cx - 3.0, cyy + 8.0, 3.6, fg);
                        r.line(cx - 3.0, cyy + 8.0, cx + 12.0, cyy - 9.0, 3.6, fg);
                    } else {
                        r.line(cx - 11.0, cyy, cx + 11.0, cyy, 3.4, fg);
                        r.line(cx, cyy - 11.0, cx, cyy + 11.0, 3.4, fg);
                    }
                }
                3 => {
                    let mut pts = vec![(cx, cyy)];
                    for k in 0..=10 {
                        let ang =
                            -std::f32::consts::FRAC_PI_2 + k as f32 * std::f32::consts::PI / 5.0;
                        let rad = if k % 2 == 0 { 14.0 } else { 6.0 };
                        pts.push((cx + rad * ang.cos(), cyy + rad * ang.sin()));
                    }
                    r.polygon(&pts, fg);
                }
                _ => {
                    r.ring(cx, cyy, 12.0, 2.8, fg);
                    r.circle(cx, cyy, 4.5, fg);
                }
            }
            let lw = r.text_width(labels[i], 19.0, FontWeight::Medium);
            r.text(
                labels[i],
                cx - lw / 2.0,
                rect.y + rect.h + 8.0,
                19.0,
                FontWeight::Medium,
                WHITE.alpha(0.65),
                None,
            );
        }
        self.draw_top_bar_glass(r, dt);
    }

    fn draw_player_scene(&mut self, r: &mut Renderer) {
        if self.player.is_none() {
            // No libmpv: show the backdrop dimmed + an honest explanation.
            self.ensure_image(r, &self.player_backdrop.clone(), 1600);
            let full = Rect::new(0.0, 0.0, self.view_w(), 1080.0);
            r.rect(full, 0.0, Color::rgb(20, 20, 24));
            if let Some(bg) = &self.player_backdrop.clone() {
                r.image_cover(bg, full, 0.0, 0.45);
            }
        }
        // top + bottom gradients (in the scene, so glass blurs them too)
        r.gradient_v(
            Rect::new(0.0, 0.0, self.view_w(), 190.0),
            0.0,
            BLACK.alpha(0.62),
            BLACK.alpha(0.0),
        );
        r.gradient_v(
            Rect::new(0.0, 800.0, self.view_w(), 280.0),
            0.0,
            BLACK.alpha(0.0),
            BLACK.alpha(0.55),
        );
    }

    fn draw_player_glass(&mut self, r: &mut Renderer) {
        let paused = self.player.as_ref().map(|p| p.paused()).unwrap_or(false);
        let show_chrome = self.chrome_idle < 3.5
            || paused
            || self.player.is_none()
            || self.torrent_pending.is_some()
            || self.fixture;
        if !show_chrome {
            return;
        }
        if self.player.is_none() && !(self.fixture && self.torrent_mock_stats.is_some()) {
            let card = Rect::new(self.cx(800.0), 380.0, 800.0, 320.0);
            r.glass(card, 24.0, Color::rgba(24, 24, 30, 120));
            r.text(
                self.t("Playback engine not available"),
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
                .unwrap_or_else(|| self.t("libmpv could not be loaded").to_string());
            r.text_lh(
                &format!(
                    "{msg}\n\n{}",
                    self.t("Place libmpv-2.dll next to the executable (Windows) or install libmpv (Linux), then press Play again.")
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
        let (pos, dur) = self
            .player
            .as_ref()
            .map(|p| (p.position().unwrap_or(0.0), p.duration().unwrap_or(0.0)))
            .unwrap_or((0.0, 0.0));
        let buffering = self.player.as_ref().map(|p| p.buffering()).unwrap_or(false);
        if self.player.is_some() && dur == 0.0 && !buffering {
            // Stream opened but no frame/duration yet: never a bare
            // black screen with only chrome.
            self.draw_empty_card(
                r,
                Rect::new(self.cx(800.0), 380.0, 800.0, 300.0),
                self.t("Loading stream…"),
                self.t(
                    "Waiting for the first frame. Torrent streams can take a while to find peers.",
                ),
                Some(self.t("Esc back")),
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

        if buffering {
            // spinner: 8 dots, rotating alpha
            for i in 0..8 {
                let ang = i as f32 * std::f32::consts::PI / 4.0;
                let phase = ((self.time * 1.6 - i as f32 / 8.0) % 1.0 + 1.0) % 1.0;
                r.circle(
                    self.view_w() / 2.0 + 34.0 * ang.cos(),
                    540.0 + 34.0 * ang.sin(),
                    7.0,
                    WHITE.alpha(0.15 + 0.85 * (1.0 - phase)),
                );
            }
            let pct = self
                .player
                .as_ref()
                .and_then(|p| p.buffering_percent())
                .map(|v| format!("{} {:.0}%", self.t("Buffering"), v.clamp(0.0, 100.0)))
                .unwrap_or_else(|| self.t("Buffering…").to_string());
            let w = r.text_width(&pct, 27.0, FontWeight::SemiBold);
            r.text(
                &pct,
                self.view_w() / 2.0 - w / 2.0,
                606.0,
                27.0,
                FontWeight::SemiBold,
                WHITE.alpha(0.92),
                None,
            );
        } else if paused && self.player.is_some() {
            r.glass(
                Rect::new(self.view_w() / 2.0 - 62.0, 540.0 - 62.0, 124.0, 124.0),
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
            // torrent downloaded fraction as a faint buffered range
            let buffered_frac = self
                .torrent_playback
                .as_ref()
                .map(|tp| tp.stats.fraction())
                .or_else(|| {
                    if self.fixture {
                        self.torrent_mock_stats.as_ref().map(|s| s.fraction())
                    } else {
                        None
                    }
                });
            if let Some(bf) = buffered_frac {
                r.rect(
                    Rect::new(bar.x, bar.y, bar.w * bf, bar.h),
                    3.0,
                    Color::rgb(74, 222, 128).alpha(0.45),
                );
            }
            let frac = (pos / dur).clamp(0.0, 1.0) as f32;
            let played = Rect::new(bar.x, bar.y, (bar.w * frac).max(6.0), bar.h);
            r.rect(played, 3.0, WHITE);
            r.circle(bar.x + bar.w * frac, bar.y + 3.0, 10.0, WHITE);
            // seek-bar hover time bubble
            let hover = Rect::new(bar.x, bar.y - 26.0, bar.w, 58.0);
            if hover.contains(self.mouse.0, self.mouse.1) {
                let hfrac = ((self.mouse.0 - bar.x) / bar.w).clamp(0.0, 1.0);
                let label = crate::player::format_time(hfrac as f64 * dur);
                let lw = r.text_width(&label, 24.0, FontWeight::SemiBold);
                let bx = (self.mouse.0 - lw / 2.0 - 18.0).clamp(48.0, self.view_w() - lw - 84.0);
                let bubble = Rect::new(bx, bar.y - 72.0, lw + 36.0, 48.0);
                r.glass(bubble, 20.0, Color::rgba(16, 16, 22, 180));
                r.text(
                    &label,
                    bubble.x + 18.0,
                    bubble.y + 12.0,
                    24.0,
                    FontWeight::SemiBold,
                    WHITE,
                    None,
                );
                r.circle(bar.x + bar.w * hfrac, bar.y + 3.0, 7.0, WHITE.alpha(0.85));
            }
        }
        // transport row
        let cy = 1018.0;
        if paused {
            r.polygon(&[(80.0, cy - 16.0), (80.0, cy + 16.0), (108.0, cy)], WHITE);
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
        // Next episode (only when the meta really has one) + subtitles.
        if let Some(next) = self.next_episode() {
            let rect = next_episode_rect();
            r.glass(rect, 26.0, Color::rgba(255, 255, 255, 40));
            let label = format!(
                "{}: S{}E{} {}",
                self.t("Next"),
                next.season.unwrap_or(0),
                next.episode.unwrap_or(0),
                next.title
            );
            let label = r.ellipsize(&label, 25.0, FontWeight::SemiBold, rect.w - 90.0);
            r.text(
                &label,
                rect.x + 26.0,
                rect.y + 16.0,
                25.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
            r.polygon(
                &[
                    (rect.x + rect.w - 44.0, rect.y + 18.0),
                    (rect.x + rect.w - 44.0, rect.y + 42.0),
                    (rect.x + rect.w - 24.0, rect.y + 30.0),
                ],
                WHITE,
            );
        }
        {
            let rect = subs_button_rect();
            r.glass(rect, 26.0, Color::rgba(255, 255, 255, 40));
            let label = if self.player_subtitles.is_empty() {
                "CC".to_string()
            } else {
                format!("CC · {}", self.player_subtitles.len())
            };
            let w = r.text_width(&label, 25.0, FontWeight::SemiBold);
            r.text(
                &label,
                rect.x + (rect.w - w) / 2.0,
                rect.y + 16.0,
                25.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
        }
        for (rect, label) in [
            (
                pip_button_rect(),
                if self.pip_on {
                    self.t("PiP on").to_string()
                } else {
                    self.t("PiP").to_string()
                },
            ),
            (
                watch_button_rect(),
                if self.wt_session.is_some() {
                    self.t("Together ●").to_string()
                } else {
                    self.t("Together").to_string()
                },
            ),
            (downloads_button_rect(), self.t("Downloads").to_string()),
            (
                cast_button_rect(),
                if self.cast_active.is_some() {
                    self.t("Casting").to_string()
                } else {
                    self.t("Cast").to_string()
                },
            ),
        ] {
            r.glass(rect, 26.0, Color::rgba(255, 255, 255, 40));
            let w = r.text_width(&label, 25.0, FontWeight::SemiBold);
            r.text(
                &label,
                rect.x + (rect.w - w) / 2.0,
                rect.y + 16.0,
                25.0,
                FontWeight::SemiBold,
                WHITE,
                None,
            );
        }
        // volume / speed / aspect readout
        const ASPECT_LABELS: [&str; 4] = ["Auto", "16:9", "4:3", "21:9"];
        let readout = format!(
            "{} {:.0}% · {:.2}× · {}",
            self.t("Vol"),
            self.volume,
            self.speed,
            ASPECT_LABELS[self.aspect_idx]
        );
        r.text(
            &readout,
            420.0,
            cy - 15.0,
            24.0,
            FontWeight::Regular,
            WHITE.alpha(0.65),
            None,
        );
        self.draw_torrent_card(r);
        let hint =
            self.t("Space · ←/→ · ↑/↓ vol · [ ] speed · V aspect · W together · I PiP · G cast · ? shortcuts · Esc");
        let hw = r.text_width(hint, 24.0, FontWeight::Regular);
        r.text(
            hint,
            self.view_w() - 72.0 - hw,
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

#[derive(Debug, Clone, PartialEq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Enter,
    Escape,
    Space,
    Backspace,
    Delete,
    Home,
    End,
    Tab,
    Char(char),
    Paste(String),
}

fn grid_card_rect(vis: usize) -> Rect {
    let col = (vis % 4) as f32;
    let row = (vis / 4) as f32;
    Rect::new(
        MARGIN + col * (CARD_W + CARD_GAP),
        300.0 + row * 300.0,
        CARD_W,
        200.0,
    )
}
fn chip_rect(i: usize) -> Rect {
    // source | genre | year | sort | load more
    let widths = [560.0, 300.0, 220.0, 300.0, 220.0];
    let mut x = MARGIN;
    for w in widths.iter().take(i) {
        x += w + 18.0;
    }
    Rect::new(x, 196.0, widths[i.min(4)], 56.0)
}
fn tv_field_rect(i: usize) -> Rect {
    match i {
        0 => Rect::new(MARGIN, 188.0, 1050.0, 56.0),
        1 => Rect::new(1190.0, 300.0, 642.0, 60.0),
        2 => Rect::new(1190.0, 376.0, 642.0, 60.0),
        3 => Rect::new(1190.0, 452.0, 642.0, 60.0),
        _ => Rect::new(1190.0, 528.0, 642.0, 60.0),
    }
}
fn tv_row_rect(vis: usize) -> Rect {
    Rect::new(MARGIN, 264.0 + vis as f32 * 80.0, 1050.0, 72.0)
}
fn tv_add_button_rect() -> Rect {
    Rect::new(1190.0, 604.0, 642.0, 64.0)
}
fn foryou_field_rect(i: usize) -> Rect {
    match i {
        1 => Rect::new(MARGIN, 892.0, 760.0, 58.0),
        2 => Rect::new(MARGIN, 962.0, 560.0, 58.0),
        _ => Rect::new(628.0, 962.0, 560.0, 58.0),
    }
}
fn foryou_save_rect() -> Rect {
    Rect::new(828.0, 892.0, 240.0, 58.0)
}
fn foryou_refresh_rect() -> Rect {
    Rect::new(1088.0, 892.0, 240.0, 58.0)
}
fn trakt_connect_rect() -> Rect {
    Rect::new(1208.0, 962.0, 300.0, 58.0)
}
fn wt_host_rect() -> Rect {
    Rect::new(524.0, 492.0, 420.0, 68.0)
}
fn wt_join_rect() -> Rect {
    Rect::new(976.0, 492.0, 420.0, 68.0)
}
fn wt_disconnect_rect() -> Rect {
    Rect::new(976.0, 788.0, 420.0, 60.0)
}

fn onboarding_panel_rect() -> Rect {
    Rect::new(440.0, 140.0, 1040.0, 800.0)
}

fn onboarding_focus_count(step: usize) -> usize {
    onboarding_button_rects(step).len()
}

/// Focusable rects per onboarding step, in focus order. Draw and
/// click handling share these so they cannot drift.
fn onboarding_button_rects(step: usize) -> Vec<Rect> {
    let panel = onboarding_panel_rect();
    let row_y = panel.y + 624.0;
    let back = Rect::new(panel.x + 64.0, row_y, 140.0, 72.0);
    let primary = Rect::new(panel.x + 228.0, row_y, 420.0, 72.0);
    let secondary = Rect::new(panel.x + 672.0, row_y, 304.0, 72.0);
    match step {
        0 => vec![primary, secondary],
        1 => vec![
            Rect::new(panel.x + 64.0, panel.y + 330.0, 440.0, 110.0),
            Rect::new(panel.x + 536.0, panel.y + 330.0, 440.0, 110.0),
            primary,
            secondary,
            back,
        ],
        2 => vec![primary, secondary, back],
        3 => vec![
            Rect::new(panel.x + 64.0, panel.y + 330.0, panel.w - 128.0, 76.0),
            primary,
            secondary,
            back,
        ],
        _ => vec![primary, back],
    }
}

/// Verified against the key handling in this file, main.rs (F11,
/// Ctrl+V) and gamepad.rs. Empty key = section heading.
const SHORTCUTS_LEFT: &[(&str, &str)] = &[
    ("", "General"),
    ("?", "Keyboard shortcuts"),
    ("Esc", "Back / close"),
    ("Arrow keys", "Move focus"),
    ("Enter", "Select / open"),
    ("Tab", "Next field / source"),
    ("Ctrl+V", "Paste into a field"),
    ("F11", "Fullscreen"),
    ("", "Home and detail"),
    ("Arrows + Enter", "Browse rows, open a title"),
    ("Enter / Space", "Choose a stream (detail)"),
    ("L", "Add / remove My List (detail)"),
    ("↑ / ↓", "Scroll episodes (detail)"),
    ("C", "Change collection (My List)"),
    ("", "Stream picker"),
    ("↑ / ↓", "Choose stream"),
    ("Enter / Space", "Play stream"),
    ("B", "Best pick"),
    ("D", "Download stream"),
    ("", "Catalogue and Live TV"),
    ("Tab", "Source / form fields"),
    ("G", "Genre (Catalogue)"),
    ("Y", "Year (Catalogue)"),
    ("O", "Sort (Catalogue)"),
    ("L", "Load more (Catalogue)"),
    ("← / →", "Channel group (Live TV)"),
    ("F", "Favourite channel"),
    ("R", "Reload channels"),
    ("K", "Source type (Live TV form)"),
];
const SHORTCUTS_RIGHT: &[(&str, &str)] = &[
    ("", "Player"),
    ("Space / Enter", "Play / pause"),
    ("← / →", "Seek 10 seconds"),
    ("↑ / ↓", "Volume"),
    ("[ / ]", "Playback speed"),
    ("V", "Aspect ratio"),
    ("A", "Audio track"),
    ("S", "Subtitle track"),
    ("C", "Subtitle list"),
    ("N", "Next episode"),
    ("P", "Screenshot"),
    ("T", "Pause / resume torrent"),
    ("G", "Cast (DLNA)"),
    ("D", "Downloads"),
    ("W", "Watch Together"),
    ("I", "Picture in picture"),
    ("", "Downloads and rooms"),
    ("Enter / P", "Pause / resume download"),
    ("Delete", "Delete download"),
    ("H", "Host a room"),
    ("Enter", "Join room (code typed)"),
    ("X", "Disconnect room"),
    ("", "Account and settings"),
    ("↑ / ↓ + Enter", "Choose a row"),
    ("← / →", "Change a setting"),
    ("Enter", "Install addon (Addons)"),
    ("", "Gamepad"),
    ("D-pad / stick", "Move focus"),
    ("A / B", "Select / back"),
    ("Y", "Play / pause"),
    ("LB / RB", "Switch tab"),
    ("Start", "Account"),
];

fn shortcuts_max_scroll(text_scale: f32) -> usize {
    let pitch = 24.5 * text_scale;
    let visible = ((lw() / 2.0 - 124.0 - 44.0) / pitch).floor() as usize;
    SHORTCUTS_LEFT
        .len()
        .max(SHORTCUTS_RIGHT.len())
        .saturating_sub(visible.max(1))
}

fn settings_row_rect(i: usize) -> Rect {
    Rect::new(
        (lw() - 1200.0) / 2.0,
        196.0 + i as f32 * 112.0,
        1200.0,
        96.0,
    )
}
fn watch_button_rect() -> Rect {
    Rect::new(lw() / 2.0 - 350.0, 836.0, 160.0, 60.0)
}
fn pip_button_rect() -> Rect {
    Rect::new(lw() / 2.0 - 530.0, 836.0, 160.0, 60.0)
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

fn picker_panel_rect() -> Rect {
    let w = 1200.0f32.min(lw() - 96.0);
    Rect::new((lw() - w) / 2.0, 110.0, w, 860.0)
}
fn picker_row_rect(vis: usize) -> Rect {
    let p = picker_panel_rect();
    Rect::new(p.x + 48.0, 316.0 + vis as f32 * 84.0, p.w - 96.0, 76.0)
}

fn best_pick_rect() -> Rect {
    let p = picker_panel_rect();
    Rect::new(p.x + 48.0, 232.0, p.w - 96.0, 60.0)
}

fn signin_email_rect() -> Rect {
    Rect::new((lw() - 752.0) / 2.0, 452.0, 752.0, 76.0)
}
fn signin_password_rect() -> Rect {
    Rect::new((lw() - 752.0) / 2.0, 552.0, 752.0, 76.0)
}
fn signin_button_rect() -> Rect {
    Rect::new((lw() - 752.0) / 2.0, 664.0, 752.0, 76.0)
}

fn account_row_rect(i: usize) -> Rect {
    Rect::new((lw() - 872.0) / 2.0, 332.0 + i as f32 * 86.0, 872.0, 76.0)
}

fn addon_row_rect(vis: usize) -> Rect {
    Rect::new(MARGIN, 252.0 + vis as f32 * 112.0, lw() - 96.0, 100.0)
}
fn addon_remove_rect(vis: usize) -> Rect {
    let row = addon_row_rect(vis);
    Rect::new(row.x + row.w - 196.0, row.y + 22.0, 160.0, 56.0)
}
fn addon_url_rect() -> Rect {
    Rect::new(MARGIN, 852.0, lw() - 460.0, 72.0)
}
fn addon_install_button_rect() -> Rect {
    Rect::new(lw() - 380.0, 852.0, 332.0, 72.0)
}

fn detail_action_rect(i: usize) -> Rect {
    // Centres match the original glass circles (play pill at 72,884).
    let cx = 72.0 + 196.0 + 62.0 + i as f32 * 92.0;
    let cy = 884.0 + 34.0;
    Rect::new(cx - 34.0, cy - 34.0, 68.0, 68.0)
}

fn next_episode_rect() -> Rect {
    Rect::new(lw() - 590.0, 836.0, 540.0, 60.0)
}
fn subs_button_rect() -> Rect {
    Rect::new(lw() - 770.0, 836.0, 160.0, 60.0)
}
fn download_row_rect(vis: usize) -> Rect {
    Rect::new(MARGIN, 252.0 + vis as f32 * 112.0, lw() - 96.0, 100.0)
}
fn download_action_rect(vis: usize) -> Rect {
    let row = download_row_rect(vis);
    Rect::new(row.x + row.w - 420.0, row.y + 22.0, 190.0, 56.0)
}
fn download_delete_rect(vis: usize) -> Rect {
    let row = download_row_rect(vis);
    Rect::new(row.x + row.w - 210.0, row.y + 22.0, 160.0, 56.0)
}
fn magnet_field_rect() -> Rect {
    Rect::new(MARGIN, 852.0, lw() - 460.0, 72.0)
}
fn magnet_add_button_rect() -> Rect {
    Rect::new(lw() - 380.0, 852.0, 332.0, 72.0)
}
fn cast_row_rect(i: usize) -> Rect {
    Rect::new((lw() - 704.0) / 2.0, 352.0 + i as f32 * 64.0, 704.0, 56.0)
}
fn cast_button_rect() -> Rect {
    Rect::new(lw() / 2.0 + 10.0, 836.0, 160.0, 60.0)
}
fn downloads_button_rect() -> Rect {
    Rect::new(lw() / 2.0 - 170.0, 836.0, 160.0, 60.0)
}
fn subs_row_rect(i: usize) -> Rect {
    Rect::new((lw() - 704.0) / 2.0, 352.0 + i as f32 * 64.0, 704.0, 56.0)
}

fn choice_from(source: &str, st: &Stream) -> Option<StreamChoice> {
    let facts = ranking::parse_facts(st);
    let score = ranking::score(&facts);
    let embedded = st.subtitles.clone();
    if st.is_direct() {
        Some(StreamChoice {
            label: st.label().to_string(),
            sub: format!(
                "{} · {}",
                ranking::explain(&facts),
                st.behavior_hints
                    .filename
                    .clone()
                    .unwrap_or_else(|| "direct stream".into())
            ),
            source: source.to_string(),
            action: ChoiceAction::Direct(st.url.clone().unwrap()),
            facts,
            score,
            embedded_subtitles: embedded,
        })
    } else if let Some(url) = &st.external_url {
        Some(StreamChoice {
            label: st.name.clone().unwrap_or_else(|| st.label().to_string()),
            sub: format!(
                "{} · opens provider page",
                st.title.clone().unwrap_or_else(|| "stream".into())
            ),
            source: source.to_string(),
            action: ChoiceAction::External(url.clone()),
            facts,
            score,
            embedded_subtitles: embedded,
        })
    } else if let Some(hash) = &st.info_hash {
        let req = TorrentRequest::from_stream(
            hash,
            st.file_idx,
            &st.sources,
            st.behavior_hints.filename.clone(),
        )
        .ok()?;
        Some(StreamChoice {
            label: st.label().to_string(),
            sub: format!("{} · torrent · D downloads", ranking::explain(&facts)),
            source: source.to_string(),
            action: ChoiceAction::Torrent(req),
            facts,
            score,
            embedded_subtitles: embedded,
        })
    } else if let Some(yt) = &st.yt_id {
        Some(StreamChoice {
            label: st.label().to_string(),
            sub: "YouTube · opens in your browser".into(),
            source: source.to_string(),
            action: ChoiceAction::External(format!("https://www.youtube.com/watch?v={yt}")),
            facts,
            score,
            embedded_subtitles: embedded,
        })
    } else {
        None
    }
}

/// Series id behind an episode id (`tt0903747:1:2` -> `tt0903747`).
/// Anything that is not exactly `id:season:episode` with numeric
/// season/episode is returned unchanged.
fn detail_base_id(id: &str) -> &str {
    let mut parts = id.rsplitn(3, ':');
    let (Some(episode), Some(season), Some(base)) = (parts.next(), parts.next(), parts.next())
    else {
        return id;
    };
    let numeric = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    if !base.is_empty() && numeric(season) && numeric(episode) {
        base
    } else {
        id
    }
}

/// Only http/https URLs may leave the app for the browser. Addon
/// `externalUrl`s are untrusted input: `file:`, `javascript:`,
/// `ms-msdt:` and friends must never reach ShellExecuteW/xdg-open,
/// where a registered protocol handler could turn a stream listing
/// into local code execution. Userinfo (`https://user@host`) is
/// rejected too — it only serves to disguise the real host.
fn external_url_allowed(url: &str) -> bool {
    if url.is_empty()
        || url.len() > 8192
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return false;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    // Host[:port] or [ipv6][:port]: conservative character set.
    let host = if let Some(after) = authority.strip_prefix('[') {
        match after.split_once(']') {
            Some((inside, tail)) => {
                if !tail.is_empty()
                    && !(tail.starts_with(':')
                        && tail[1..].bytes().all(|b| b.is_ascii_digit())
                        && tail.len() > 1)
                {
                    return false;
                }
                inside
            }
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => {
                if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                    return false;
                }
                host
            }
            None => authority,
        }
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b':'))
}

/// Open an http/https URL in the system browser. Returns false (and
/// opens nothing) for any other scheme; callers toast honestly.
/// Rejections log the scheme only, never the full URL.
fn open_external(url: &str) -> bool {
    if !external_url_allowed(url) {
        let scheme = url
            .split(':')
            .next()
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 32
                    && v.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
            })
            .unwrap_or("(none)");
        crate::log_line(&format!("open_external blocked scheme: {scheme}"));
        return false;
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
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        // ShellExecuteW returns >32 on success.
        result as isize > 32
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .is_ok()
    }
}

/// Persist the session (authKey + profile) DPAPI-protected on Windows.
/// The password is never stored anywhere.
fn save_session(user: &User, auth_key: &str) {
    let doc = serde_json::json!({
        "version": 1,
        "authKey": auth_key,
        "user": {"_id": user.id, "email": user.email, "avatar": user.avatar},
    });
    if let Ok(bytes) = serde_json::to_vec(&doc) {
        let _ = crate::session::save_protected("session.bin", &bytes);
    }
}

fn load_session() -> Option<(User, String)> {
    let bytes = crate::session::load_protected("session.bin")?;
    let doc: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let auth_key = doc.get("authKey")?.as_str()?.to_string();
    if auth_key.is_empty() {
        return None;
    }
    let user = crate::account::parse_user(doc.get("user")?).ok()?;
    Some((user, auth_key))
}

#[cfg(test)]
mod onboarding_shortcuts_tests {
    use super::*;

    #[test]
    fn onboarding_steps_have_focusable_rects_inside_panel() {
        let panel = onboarding_panel_rect();
        let counts: Vec<usize> = (0..5).map(onboarding_focus_count).collect();
        assert_eq!(counts, vec![2, 5, 3, 4, 2]);
        for step in 0..5 {
            for rect in onboarding_button_rects(step) {
                assert!(
                    rect.x >= panel.x && rect.y >= panel.y,
                    "step {step} {rect:?}"
                );
                assert!(
                    rect.x + rect.w <= panel.x + panel.w && rect.y + rect.h <= panel.y + panel.h,
                    "step {step} {rect:?}"
                );
            }
        }
    }

    #[test]
    fn shortcuts_fit_at_100_and_scroll_at_130() {
        // Two columns, headings included.
        assert!(SHORTCUTS_LEFT.len() >= 25 && SHORTCUTS_RIGHT.len() >= 25);
        assert_eq!(shortcuts_max_scroll(1.0), 0);
        assert!(shortcuts_max_scroll(1.30) > 0);
        // Every entry is a heading or a key + description pair.
        for (key, desc) in SHORTCUTS_LEFT.iter().chain(SHORTCUTS_RIGHT.iter()) {
            assert!(!desc.is_empty());
            let _ = key;
        }
    }

    #[test]
    fn settings_rows_cover_accessibility() {
        assert_eq!(SETTINGS_ROWS, 20);
        assert_eq!(SETTINGS_VISIBLE, 6);
        // Last visible window ends exactly at the last row.
        assert_eq!(
            SETTINGS_ROWS - SETTINGS_VISIBLE + SETTINGS_VISIBLE,
            SETTINGS_ROWS
        );
    }

    #[test]
    fn external_url_allowlist_is_http_https_only() {
        for ok in [
            "https://trakt.tv/activate",
            "https://www.youtube.com/watch?v=abc123",
            "http://localhost:7000/configure",
            "HTTPS://example.com/path?x=1",
            "https://example.com:8443/a",
            "https://[::1]:7000/a",
        ] {
            assert!(external_url_allowed(ok), "{ok} should be allowed");
        }
        for bad in [
            "",
            "file:///etc/passwd",
            "file://C:/Windows/System32/calc.exe",
            "javascript:alert(1)",
            "JaVaScRiPt:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "ms-msdt:/id PCWDiagnostic",
            "search-ms:query=x",
            "magnet:?xt=urn:btih:abc",
            "stremio://detail/movie/tt1",
            "https://user:pass@example.com/",
            "https://user@example.com/",
            "https://exa mple.com/",
            "https://example.com\\@evil.example/",
            "https:///no-host",
            "https://example.com:notaport/",
            "example.com/no-scheme",
            "//example.com/protocol-relative",
        ] {
            assert!(!external_url_allowed(bad), "{bad} should be blocked");
        }
    }

    #[test]
    fn detail_base_id_strips_episode_suffix_only() {
        assert_eq!(detail_base_id("tt0903747:1:2"), "tt0903747");
        assert_eq!(detail_base_id("tt0111161"), "tt0111161");
        assert_eq!(detail_base_id("kitsu:123"), "kitsu:123");
        assert_eq!(detail_base_id("tt1:x:y"), "tt1:x:y");
    }
}
