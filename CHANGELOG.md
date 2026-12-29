# Changelog

All notable changes to Origin Rust are documented here. The format
follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
the project uses semantic versioning as far as a pre-1.0 client
honestly can: minor versions are feature phases, and every entry
states what was verified and what is still a blocker rather than
claiming parity that does not exist.

Origin Rust is unofficial and not affiliated with Stremio. It ships
empty: no account, no keys, no bundled addons beyond the public
Cinemeta catalog and WatchHub listings, no channel lists.

## [0.9.0] — 2026-12-29 — Widescreen, account addons, cache streaming, auto best source

- **Widescreen/fullscreen**: layout width follows window aspect (1080
  units tall), UI fills maximized/F11/windowed at 21:9, 16:9, 16:10,
  4:3 with no black bars; only video letterboxes for its own aspect.
- **Account addons just work**: sign-in loads every account addon;
  catalog addons become Home rows, search queries every searchable
  addon, meta tries addon sources then Cinemeta, streams/subtitles
  from all addons. Configured addons (config in URL path/query,
  AIOStreams/AIOMetadata shapes) parse leniently, never silently
  dropped — dropped/filtered addons are explained in UI.
- **Cache streaming like Stremio**: torrent pieces cached on disk,
  player reads via local HTTP Range, seek reprioritises, replay hits
  cache, cap+eviction. Magnet/deep links stream immediately;
  download only on explicit D.
- **Auto best source**: Play ranks all sources (seeders, quality,
  HDR/DV, cached, codec, size, prefs) and streams the best with
  transparent reason; dead swarm falls back to next source; manual
  picker override; Settings quality/max-size.
- **Update prompt**: startup check once/day, glass banner, verified
  download, install on confirm, opt-out respected.
- Parity pass vs stremio-origin reference (plain search icon, flat
  tab pill); extra Live TV/For You tabs documented deviation.

## [0.8.0] — 2026-12-29 — Deep links, Windows integration, backup

- **Deep links**: any non-flag argument (protocol-handler/browser
  launch) is validated by a pure parser before anything acts on it.
  `magnet:` links (v1, base32, hybrid) are rebuilt canonically and
  queued through the existing torrent-download flow; v2-only
  magnets get an honest "cannot be played yet" toast.
  `stremio://…/manifest.json` and `https://…/manifest.json` go
  through the existing addon install flow (URL never logged — its
  query may carry config secrets). `stremio://detail/<type>/<id>`
  opens the title (episode ids open the series) and fetches full
  meta. Hostile input (`javascript:`, `file:`, homograph schemes,
  traversal, userinfo, controls, oversized) is rejected with a
  toast; the raw argument never reaches a shell or a log.
- **Settings integration rows** (17 rows, scrollable): magnet and
  stremio protocol-handler toggles, start-with-Windows, tray icon,
  export settings, import settings, crash report bundle. Handlers
  and autostart are per-user (`HKCU`), **opt-in only** — nothing
  registers at startup or install; a registration owned by another
  app is shown honestly and taken over only after a second,
  confirming press, and turning off only removes our own.
- **Tray icon**: wired (Shell_NotifyIconW + window-procedure
  subclass for the callback, Show/Quit menu, explorer-restart
  re-add) but **default off** behind its Settings toggle.
- **Backup**: export writes secret-free `origin-rust-backup.json`
  to the download folder (addon manifest URLs sanitised). Import
  reads that fixed filename, previews first (dropped secret-field,
  warning and addon counts shown), applies only on a second press;
  addons are listed, never auto-installed. **Crash bundle** creates
  a local, redacted support folder (version/OS/GPU/settings/log
  tail) in the download folder — nothing is uploaded, no telemetry.
- **First-run onboarding, keyboard-shortcut overlay (`?`),
  accessibility settings** (text size 100/115/130%, high contrast,
  focus rings), Greek dictionary grown to 678 keys.
- **Security fix**: external links from addons open in the browser
  only for http/https; `file:`/`javascript:`/other schemes and
  userinfo URLs are blocked with an honest toast. Picker best-pick
  banner hint corrected to `B` (Enter plays the focused stream).
- Verified: `cargo test --release` 115/115, clippy correctness
  clean, Windows x64 cross-build links, Settings integration rows
  fixture screenshot inspected
  (`screenshots/verify-settings-0.8.0.png`, 1280×720). **Not yet
  verified on real Windows**: protocol handlers, autostart and the
  tray icon have never been enabled on the owner's PC (by design);
  first enablement there is the real test (docs/COMPATIBILITY.md).

## [0.7.0] — 2026-12-29 — Foundations, installer, auto-update

- NSIS per-user installer actually built and verified on Windows
  (silent install/upgrade/uninstall in a sandbox dir, user data
  preserved, Start Menu + optional desktop shortcut, uninstaller).
- Real auto-update: GitHub Releases check, setup/portable download,
  SHA-256 verification against the release asset digest (refuses
  unverified assets), install only on explicit user action,
  portable swap with rollback, opt-out in Settings.
- CI + release workflows (gated on repository variable CI_ENABLED;
  first run after Actions minutes reset 01/01/2027), Dependabot
  grouped weekly (cargo + actions), cargo-deny policy, rustfmt /
  clippy correctness gates, actionlint-clean workflows.
- CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, SUPPORT/FAQ, architecture
  / release-process / compatibility / privacy / dependencies /
  signing docs, THIRD-PARTY-NOTICES (libmpv build is GPL-3.0),
  issue/PR templates, GitHub Pages-ready site in `site/`.
- Pinned binary dependencies with hashes (`deps.lock.json`,
  `tools/fetch-deps.sh`): libmpv, ANGLE (Electron 43.8.3), fonts.
- Tests 68/68. Still unsigned: SignPath application is the owner's
  step (docs/SIGNING.md).

## [0.6.0] — 2026-12-29 — Phase 3 content + Phase 4 polish

Phase 3 and Phase 4 were implemented in one sequential run and
shipped together as 0.6.0 (0.5.0 features are inside this release;
see the 0.5.0 entry). Portable zip
`origin-rust_0.6.0_windows_portable.zip` with `.sha256` sidecar,
unsigned (SmartScreen warning).

### Added

- **Anime + Catalogue** tabs: real grids from Cinemeta (Animation
  genre, Popular / Top Rated / by Year) plus every installed addon
  catalog; source/genre/year/sort/search-within filters, load-more
  pagination. My List collections (All/Movies/Shows/Watched).
- **Live TV**: your own M3U URL/file or Xtream Codes login
  (DPAPI-stored, never logged), groups/search/favourites, XMLTV EPG
  now/next (gzip guides, `x-tvg-url`, Xtream `xmltv.php`), HLS
  playback in mpv. Ships with no channel lists.
- **Watch Together**: direct LAN/VPN TCP sync, room code
  (IP-port-PIN), play/pause/seek with drift correction. No internet
  relay exists yet; the screen says so.
- **For You**: recommendations from your library genres via TMDB
  discover, using **your own** TMDB API key (DPAPI-stored); IMDb-id
  resolution so detail + your stream addons work.
- **Trakt**: your own free Trakt app ID/secret, OAuth device flow,
  playback scrobbling (start/pause/stop). No extracted secret bundled.
- **Settings** (account menu): presentation mode
  (Auto/PBO/GDI/ANGLE/Swap, next launch), torrent cache cap,
  download folder, language **English/Ελληνικά**, update check
  (GitHub releases, notify only, never silent install),
  display/HDR detection report.
- **Gamepad** (XInput): dpad/stick, A select, B back, X search,
  Y play/pause, LB/RB tabs, Start account. **PiP**: `I` shrinks to
  an always-on-top mini window; again restores maximized.
- **Installer script**: NSIS, per-user, no admin
  (`installer/origin-rust.nsi`). The setup `.exe` itself is **not**
  built/shipped in 0.6.0 (makensis unavailable in the build VM);
  the portable zip is the release artifact.

### Verified

- `cargo test --release` 63/63.
- `--selftest-watchtogether` PASS (hello, state, guest pause,
  wrong-PIN refusal); `--selftest-livetv` on the public iptv-org
  Greek playlist parsed 76 channels / 14 groups; gzip XMLTV EPG
  fixture PASS; Cinemeta Animation genre and TMDB invalid-key (real
  401) live checks.
- Fixture screenshots inspected (anime/livetv/foryou/watch/settings/
  settings-el/account); fixes from inspection included.
- Windows PE32+ x64 cross-build; PBO presentation default
  (58.8 fps measured on RX 580 in 0.2.0; ANGLE still opt-in and
  presents white on that driver).

### Known limitations

Chromecast, server profiles/PIN (main profile only), live sign-in
with a real account (owner's hands), Watch Together internet relay,
NSIS setup build, code signing, HDR output passthrough, ANGLE
presentation on the test RX 580.

## [0.5.0] — 2026-12-29 — Phase 3 content (shipped inside 0.6.0)

0.5.0 was **not shipped as a separate binary**. Phase 3 and Phase 4
were implemented in one sequential run per the owner's order, so all
0.5.0 features are in the 0.6.0 portable zip. This entry exists so
the version history has no silent gap; release notes were kept
separately (`dist-windows/RELEASE-NOTES-0.5.0.md`).

### Added (all delivered in 0.6.0)

- Anime + Catalogue grids and filters; My List collections.
- Live TV (M3U/Xtream/XMLTV EPG, favourites, HLS), ships empty.
- Watch Together direct LAN/VPN sync.
- For You via user's own TMDB key; Trakt via user's own app +
  device flow.

## [0.4.0] — 2026-12-29 — Phase 2 playback

Portable zip `origin-rust_0.4.0_windows_portable.zip` + `.sha256`,
unsigned.

### Added

- **Torrent engine** (pure-Rust librqbit 9.1.0): torrent streams
  (`infoHash`/`fileIdx`/`sources`) and pasted magnets stream to
  libmpv through a token-guarded local HTTP Range server
  (206/416/HEAD) while downloading; glass buffering card
  (peers/seeders/↓/↑/progress), `T` pause/resume. File selection:
  explicit `fileIdx`, else largest video file. Streaming cache
  capped (default 20 GB, `ORIGIN_TORRENT_CACHE_GB`), oldest-first
  eviction, playing files protected; leaving the player pauses and
  keeps the cache.
- **Downloads**: picker `D` or a pasted magnet; torrent or direct
  streams to `~/Downloads/OriginRust` (`ORIGIN_DOWNLOAD_DIR`
  overrides). Downloads screen with progress/speed,
  pause/resume/delete/play; direct downloads resume via HTTP Range;
  list persists DPAPI-protected and reopens paused.
- **DLNA casting**: player `G`/Cast button discovers UPnP
  MediaRenderers (SSDP) and casts via SOAP AVTransport.
  **Chromecast is not implemented** (CASTv2 needs Google receiver
  app registration; the only Rust crate is unmaintained) —
  documented blocker, never faked.
- **Previews**: muted looping trailer preview on billboard/card rest
  when a meta addon provides a direct trailer URL. Cinemeta
  trailers are YouTube ids only, so with Cinemeta alone the artwork
  stays and the detail Trailer circle opens YouTube.
- **Player polish**: buffering spinner + cache %, seek-bar hover
  time, torrent buffered-range tint, volume (↑/↓), speed (`[` `]`),
  aspect (`V`), screenshot (`P`), `A`/`S` audio/subtitle cycling
  with glass toasts.

### Verified

- `cargo test --release` 41/41 (magnet parse, file selection,
  cache-cap eviction, range parsing, download resume state, DLNA
  against a mock renderer).
- Legal torrent end-to-end (Big Buck Bunny, CC-BY) on the Windows
  PC: metadata 2.0 s, first HTTP byte 0.05 s, 206 range,
  4 peers/4 seeders, 13.6 MiB/s, pause/resume OK. (The build VM
  blocks UDP egress; there a local-seed selftest covers the same
  engine/server path.)
- Fixture screenshots inspected (downloads/buffering/picker/
  account/cast) plus a Windows downloads screenshot.
- Windows PE32+ x64; imports are system DLLs only.

### Known limitations

Chromecast, profiles/PIN, skip-intro (no data source), ANGLE
presentation white on RX 580 (PBO default), no installer/signing yet.

## [0.3.0] — 2026-12-29 — Phase 1: account + addons

Portable zip `origin-rust_0.3.0_windows_portable.zip` + `.sha256`,
unsigned.

### Added

- **Stremio account**: liquid-glass sign-in (email + masked
  password, Ctrl+V paste, wrong-password/offline error states),
  avatar → account screen, sign-out, session restored on launch.
  Password never stored; session `authKey` and addon collection
  DPAPI-encrypted for the current Windows user, no plaintext
  fallback on Windows. **Main profile only**: server profiles/PIN
  have no documented API yet — honest blocker, not faked.
- **Library sync**: real Continue Watching (stremio-core predicate
  over the `libraryItem` datastore), My List screen, add/remove
  from detail (circle or `L`), watched toggle, playback progress +
  resume. Writes use `datastorePut` with read-back verification;
  signed out everything is local-first and syncs up on sign-in; a
  different account's library never merges into yours.
- **Addon management**: list (name/version/resources/host, official
  and protected flags), install by manifest URL with validation,
  remove. Signed in, installs/removals sync the whole account
  collection safely (fresh Get → edit → Set → read-back; never a
  Set after a failed Get; unknown descriptor fields preserved).
  Signed out, installs persist on this device. Query-configured
  addon URLs keep their query string on every resource request.
- **Stream picker**: Play opens a liquid-glass picker fed by
  WatchHub plus **every installed stream addon** in parallel
  (per-addon 8 s timeout, capability-filtered, grouped/labelled by
  addon), ranked by a transparent heuristic with a ★ Best pick
  banner (`B` plays it). Subtitle addons queried too (`C` while
  playing; embedded subtitles first). Next-episode button/`N`.
  Skip-intro has no data source — blocker, not faked. Torrent
  streams labelled (engine landed in 0.4.0).

### Verified

- `cargo test --release` 29/29 (login/envelope parse, datastore
  merge/read-back, manifest validation, never-Set-after-failed-Get,
  ranking, text fields, session round-trip).
- Fixture screenshots (labelled MOCK DATA) inspected:
  signin/account/mylist/addons/picker/home.
- Windows PE32+ x64 cross-build with DPAPI/clipboard FFI linked.
- Presentation unchanged: PBO default, 58.8 fps measured on RX 580
  in 0.2.0.

### Known limitations

Torrent playback (landed in 0.4.0), profiles/PIN, QR sign-in,
ratings, skip-intro, Anime/Catalogue/Live TV (landed in 0.6.0),
settings/gamepad (0.6.0), installer/code signing, ANGLE white on
the test RX 580.

## [0.2.0] — 2026-12-29 — Online-ready proof

First portable release:
`origin-rust_0.2.0_windows_portable.zip` (61 MB) + `.sha256`
sidecar and in-zip `MANIFEST.sha256` (exe, `libmpv-2.dll`, ANGLE
DLLs, fonts, licences, README). Unsigned; SmartScreen warns.

### Added

- Home screen matching the reference composition with the
  **liquid-glass material** (real backdrop blur at quarter
  resolution, edge refraction, specular rim, spring motion) on
  every glass surface; live Cinemeta catalogs (public
  `https://v3-cinemeta.strem.io`), poster/backdrop/logo download,
  decode, downscale and disk cache.
- **Search**: live Cinemeta movie + series search, glass field,
  results grid. **Detail** fetches full meta; series show an
  episode list (season/episode, title, air date).
- **Stream picker** (initial): WatchHub provider listings plus a
  labelled local dev seed (`ORIGIN_STREAM_ADDON`); torrent streams
  listed, engine not yet present.
- **Player** through libmpv (render API, video under the UI
  chrome): progress bar with click-to-seek, Space play/pause,
  ←/→ seek 10 s, F11 fullscreen, Esc back, `A`/`S` audio/subtitle
  cycling.
- **Presentation modes** (`ORIGIN_PRESENT=pbo|gdi|angle|swap`):
  async PBO readback + GDI is the default after WGL `SwapBuffers`
  and ANGLE both presented white/black on the test RX 580 despite
  drawing correctly. Chosen mode logged to `origin-rust.log`.
- Window maximized by default with a minimum size; console hidden
  on normal launch; first frame is a loading UI, not black.
- **Offline honesty**: "No connection" billboard with glass Retry,
  addon timeout states, missing-libmpv explanatory card, panic
  hook writing to `origin-rust.log`.
- Keyboard/mouse/wheel input, eased focus expansion with white
  focus ring, frame-time measurement on exit, `--screenshot` and
  `--bench` modes used for verification.
- Addon protocol module (manifest/catalog/meta/stream parsing,
  tolerant of real-world addon quirks) with unit tests.
- Windows x64 cross-build from Linux (`x86_64-pc-windows-gnu`,
  llvm-mingw linker) producing `origin-rust.exe` + `libmpv-2.dll`.

### Verified

- `cargo test --release` 6/6.
- Presentation bench on the Windows PC (RX 580, driver 26.5.2,
  962×541 window): **PBO 58.8 fps** (frame avg 17.0 ms, draw
  0.46 ms), GDI 58.8 fps, ANGLE 58.8 fps after pacing fix but
  **presents white on screen**, WGL swap 32.6 fps and white.
  Desktop capture of the default PBO launch inspected: full Home
  UI, liquid glass, no console.
- Search/detail-episodes/home screenshots at 1920×1080, 1280×720
  and 962×541 inspected with live Cinemeta data; small-size text
  clipping fixed.

### Known limitations

Everything in later phases (account, addons UI, torrent, downloads,
casting, Live TV, Watch Together, settings, i18n, gamepad) plus
ANGLE presentation, installer and code signing.
