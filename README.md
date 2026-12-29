# Origin (Rust)

[![CI](https://github.com/tianola/origin-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/tianola/origin-rust/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/tianola/origin-rust)](https://github.com/tianola/origin-rust/releases/latest)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue.svg)](LICENSE)

**Download:** [latest release](https://github.com/tianola/origin-rust/releases/latest)
— `origin-rust_X.Y.Z_windows_setup.exe` (per-user installer, no admin)
or `origin-rust_X.Y.Z_windows_portable.zip` (unzip anywhere).
Builds are currently **unsigned**, so Windows SmartScreen will warn
(More info → Run anyway); verify the SHA-256 in `SHA256SUMS.txt` /
the release asset digest. See [docs/SIGNING.md](docs/SIGNING.md).
Project page source: [`site/`](site/) (GitHub Pages-ready).

A reimplementation of **Origin** — the native Stremio client family
(Stremio Origin / betterstremio Origin) — in Rust, targeting Windows 11
first, developed and verified on Linux.

> **Unofficial.** This project is not affiliated with Stremio, and it is
> not an official Origin build. It ships empty: no account, no keys, no
> bundled addons beyond the public Cinemeta catalog used by the proof.
> Bring your own Stremio account and addons; signed out it runs against
> public catalogs with a local library.

Licence: **GPL-3.0-only** (see `LICENSE`), the same licence as the
reference apps. Bundled fonts are under the SIL Open Font License 1.1
(Inter, Noto Sans Arabic — see `assets/fonts/`).

![Home screen](screenshots/home.png)

Reference composition this proof matches (betterstremio Origin, GPL-3.0,
credited): `screenshots/reference-home.jpg`. Detail and player proofs:
`screenshots/detail.png`, `screenshots/player.png`.

## Status — 0.9.0, honestly (widescreen + account addons + cache streaming)

New in 0.9.0: layout fills any aspect (21:9/16:9/16:10/4:3, no UI black bars); account addons used everywhere on sign-in (Home rows, search, meta, streams, subtitles; configured AIOStreams/AIOMetadata shapes, dropped addons explained); torrent cache streaming like Stremio (disk cache, HTTP Range, seek priority, replay reuse; magnet streams, download only on D); auto best source with fallback; once/day update prompt. Tests 142/142.

Previously 0.8.0: validated deep links (`magnet:` → torrent download,
`stremio://…/manifest.json` → addon install, `stremio://detail/…`
→ title page; hostile schemes rejected, raw links never logged or
shelled), Settings rows for opt-in per-user `magnet:`/`stremio:`
protocol handlers and start-with-Windows (another app's
registration is shown honestly and taken over only after a second
confirming press; nothing registers at startup or install), a
tray icon behind a default-off Settings toggle (Show/Quit menu),
secret-free settings export/import (`origin-rust-backup.json` in
the download folder; import previews dropped-secret/warning/addon
counts and applies only on a second press, addons never
auto-install), a local redacted crash-report bundle (nothing
uploaded, no telemetry), first-run onboarding, `?` shortcut
overlay, accessibility settings (text size, high contrast), Greek
dictionary at 678 keys, and an http/https-only allowlist for
addon external links. Handlers/autostart/tray are cross-compiled
and unit-tested but have **never been enabled on a real Windows
machine yet** — see docs/COMPATIBILITY.md. Tests 115/115.

New in 0.7.0: NSIS per-user installer (Start Menu, optional desktop
shortcut, uninstaller, user data preserved), real auto-update
(Settings → Check for updates: downloads the setup/portable asset,
verifies SHA-256 against the GitHub release digest, installs only
when you press Enter, portable swap rolls back on failure, checks
can be turned off), CI/Dependabot/release automation (first CI run
after the owner's Actions minutes reset on 01/01/2027 — see
`.github/workflows/ci.yml`), contributor/security/support docs,
architecture/release/compatibility/privacy docs, third-party
notices, and a GitHub Pages-ready site in `site/`.

Everything from 0.7.0/0.6.0 below still applies.

What works today (verified, see "Verification" below):

- Home screen matching the reference composition: near-black background,
  top bar (profile avatar, search icon, centred tabs with the selected
  tab in a grey pill), large rounded billboard inset with title logo
  bottom-left, IMDb rating / year / runtime, white **Play** pill and
  glass **More info** pill, then *Continue Watching* and wide rounded
  cards, with more rows below (Popular Movies, Popular Shows, Top Rated
  Movies).
- **Search** (magnifier or type anywhere on the search screen):
  live Cinemeta movie + series search with glass field and results
  grid. Detail fetches the full meta: series show an **episode list**
  (season/episode, title, air date, wheel/arrow scroll).
- **Stremio account** (Phase 1): liquid-glass sign-in (email +
  masked password, Ctrl+V paste, wrong-password/offline error states),
  avatar → account screen, sign-out. The password is never stored;
  the session authKey and the addon collection (transportUrls can
  embed config secrets) are DPAPI-encrypted for the current Windows
  user — no plaintext fallback on Windows. Linux dev builds use a
  documented 0600-file fallback. Sign-in is to the **main profile**:
  Stremio's server profiles have no documented API yet, so profiles
  with PIN are an honest blocker, not faked (see PROGRESS.md).
- **Library sync**: Continue Watching is real (stremio-core predicate
  over the `libraryItem` datastore), My List screen, add/remove from
  the detail + circle (or `L`), watched toggle, playback progress +
  resume. Writes use `datastorePut` with read-back verification;
  signed out everything is local-first and syncs up on sign-in. A
  different account's library never merges into yours.
- **Addon management**: list (name/version/resources/host, official
  and protected flags), install by manifest URL with validation,
  remove. Signed in, installs/removals sync the whole account
  collection safely (fresh Get → edit → Set → read-back; never a Set
  after a failed Get, unknown descriptor fields preserved). Signed
  out, installs persist on this device. Query-configured addon URLs
  keep their query string on every resource request.
- **Stream picker**: Play opens a liquid-glass picker fed by WatchHub
  plus **every installed stream addon** in parallel (per-addon 8 s
  timeout, capability-filtered by type/idPrefix, grouped and labelled
  by addon), ranked by a transparent heuristic (direct play first,
  then quality/HDR/seeders/size parsed from addon text) with a
  ★ Best pick banner (`B` plays it). Torrent streams play through
  the built-in engine (below); `D` downloads the focused stream.
  Episode results land correctly (generation + request-id guard).
  Subtitle addons are queried too: press `C` while playing to pick a
  subtitle (embedded stream subtitles listed first). Next-episode
  button/`N` when the series meta has a next episode. Skip-intro has
  no data source yet — blocker, not faked.
  `ORIGIN_STREAM_ADDON` still works as a labelled local dev seed.
- **Torrent engine** (Phase 2): pure-Rust **librqbit 9.1.0**.
  Torrent streams (`infoHash`/`fileIdx`/`sources`) and pasted magnets
  stream to libmpv through a local HTTP Range server (token-guarded,
  206/416/HEAD) while downloading; glass buffering card shows
  peers/seeders/↓/↑/progress, `T` pauses/resumes the torrent.
  File selection: explicit `fileIdx`, else largest video file.
  Streaming cache is capped (default 20 GB,
  `ORIGIN_TORRENT_CACHE_GB`), oldest-first eviction, playing files
  protected; leaving the player pauses and keeps the cache.
- **Downloads**: picker `D` or a pasted magnet downloads torrent or
  direct streams to `~/Downloads/OriginRust`
  (`ORIGIN_DOWNLOAD_DIR` overrides). Downloads screen (account menu,
  player button) lists progress/speed with pause/resume/delete/play;
  direct downloads resume via HTTP Range; the list persists
  DPAPI-protected (URLs can embed tokens) and reopens paused.
- **Casting (DLNA)**: player `G`/Cast button discovers UPnP
  MediaRenderers (SSDP) and casts via SOAP AVTransport
  (torrent = LAN stream-server URL, direct = original URL; Space
  pauses/resumes the renderer). **Chromecast is not implemented**
  (CASTv2 needs Google receiver app registration; the only Rust
  crate is unmaintained) — documented blocker, never faked.
- **Previews**: when a meta addon provides a direct trailer URL, a
  muted looping preview plays in the billboard (2.5 s rest) and the
  hovered card (1.2 s rest). Cinemeta trailers are YouTube ids only,
  so with Cinemeta alone the artwork stays and the detail Trailer
  circle opens YouTube (torrent/direct trailers play in-app).
- **Player polish**: buffering spinner + cache %, seek-bar hover
  time, torrent buffered-range tint, volume (↑/↓), speed (`[` `]`),
  aspect (`V`), screenshot (`P`, to Downloads/OriginRust/screenshots),
  `A`/`S` audio/subtitle cycling with glass toasts.
- **Anime + Catalogue** (Phase 3): real grids. Anime = Cinemeta
  Animation genre (shows + movies) plus any installed addon catalog
  that declares itself anime; Catalogue = Cinemeta Popular / Top
  Rated / by-Year plus every installed addon catalog. Filters:
  source (Tab), genre (G), year (Y), sort (O: popular/rating/year/
  name), search within the catalogue, load-more pagination (L or
  scroll). My List gained collections (C: All/Movies/Shows/Watched
  with counts).
- **Live TV** (Phase 3): add your own M3U playlist URL or file, or
  an Xtream Codes login (server/username/password fields, DPAPI
  stored, never logged). Channel list with groups (←/→), search,
  favourites (F, ★ first), XMLTV EPG now/next (gzip guides
  supported, x-tvg-url honoured, Xtream xmltv.php automatic), HLS
  playback in mpv. Ships with **no channel lists** — bring your own
  legal source.
- **Watch Together** (Phase 3): host a room, share the code
  (IP-port-PIN), guest joins; play/pause/seek sync directly over
  TCP with drift correction. Works on the same network, Tailscale
  or VPN. Internet rooms need a relay server that does not exist
  yet — the screen says so instead of faking a cloud room.
  `W` in the player opens it.
- **For You** (Phase 3): paste **your own** TMDB API key (free at
  themoviedb.org; DPAPI stored, masked). Recommendations come from
  the genres in your library/history via TMDB discover; clicking a
  title resolves its IMDb id so detail + your stream addons work.
  No key = honest prompt, no bundled key.
- **Trakt** (Phase 3): register your own free Trakt app, paste its
  client ID + secret, Connect runs the OAuth device flow
  (trakt.tv/activate code). Playback then scrobbles
  start/pause/stop. No extracted client secret is bundled, ever.
- **Settings** (Phase 4, account menu): presentation mode
  (Auto/PBO/GDI/ANGLE/Swap, applies next launch), torrent cache
  cap, download folder, language (English/Ελληνικά — tabs, account,
  settings and all Phase 3/4 screens translated), update check
  (GitHub releases, notify only, never silent install), display/HDR
  detection report (Windows advanced-color state; HDR output also
  depends on the stream + mpv + Windows HDR toggle).
- **Gamepad** (Phase 4): XInput controller navigation — dpad/stick
  arrows, A select, B back, X search, Y play/pause, LB/RB cycle
  tabs, Start account. **PiP**: `I` or the PiP button shrinks the
  window always-on-top; again restores maximized.
- **Installer**: NSIS script in `installer/origin-rust.nsi`
  (per-user, no admin). makensis was not available in the build VM,
  so the setup .exe is not built yet; the portable zip is the
  release artifact. Unsigned (SmartScreen warning) until a signing
  certificate exists.
- **Offline honesty**: no connection shows a "No connection" billboard
  with a glass Retry button; addon timeouts say so; missing libmpv
  shows an explanatory card; panics land in `origin-rust.log`.
- **Live data** from the public Cinemeta addon
  (`https://v3-cinemeta.strem.io`): movie + series top catalogs and the
  IMDb-rating catalog. Billboard = first popular movie with artwork.
  Posters/backdrops/logos are downloaded, decoded, downscaled and cached
  on disk.
- Keyboard (arrows + Enter + Esc), mouse hover/click, wheel scrolling
  between rows, per-row horizontal scrolling, eased focus expansion with
  a white focus ring, frame-time measurement printed on exit.
- Detail view: backdrop, logo, meta line with genres, country, overview,
  cast, poster card, green Play pill and glass action circles.
- **Liquid glass material** (Apple/tvOS direction, 27/12/2026): every
  glass surface — tab pill, search button, Play/More info pills, detail
  action circles, player title chip + control panel + pause button,
  focused-card frame — samples a real blurred copy of the artwork
  behind it (quarter-resolution separable gaussian, never full-res),
  with edge refraction, saturation/brightness lift through the glass,
  a specular top rim, soft inner bottom shadow and a diagonal sheen.
  Motion is spring-based throughout: sliding tab pill, focus expansion,
  button hover/press, scrolling.
- Playback through **libmpv** (render API, video under the UI chrome):
  progress bar with click-to-seek, Space play/pause, ←/→ seek 10 s,
  F11 fullscreen, Esc back, A/S audio/subtitle cycling.
- Addon protocol module (manifest / catalog / meta / stream parsing,
  tolerant of real-world addon quirks) with unit tests.
- `--screenshot <path.png> [--screen home|detail|player]` renders under
  Xvfb (or a real display), saves a 1920×1080 PNG via `glReadPixels`
  and exits — used for the images in `screenshots/`.
- Windows x64 cross-build from Linux (`x86_64-pc-windows-gnu`,
  llvm-mingw clang as the mingw linker) producing
  `dist-windows/origin-rust.exe` +
  `libmpv-2.dll`.

What does **not** work yet (roadmap, in order):

1. Chromecast casting (DLNA works); see above.
2. Profiles with PIN: Stremio server-profile API is undocumented
   (main profile only for now); device-local profiles are planned
   only once they cannot mislead sync. QR/link sign-in, register,
   Facebook sign-in, ratings, skip-intro (no segment data source).
3. Watch Together internet relay (LAN/VPN direct sync works; a
   hosted relay needs a server + spend decision). Trakt/TMDB need
   the user's own free keys (by design, nothing bundled).
4. i18n beyond English/Greek (framework is in; Arabic RTL shaping
   already works via cosmic-text + bundled fonts).
5. Packaging: NSIS setup .exe build (script ready, makensis absent
   in the build VM), icon/version metadata, code signing, HDR
   output passthrough (detection/report works; output depends on
   mpv VO + Windows HDR).

## Architecture

The C apps are SDL2 + OpenGL with a custom UI in a 1920×1080 layout
space. This port mirrors that instead of embedding a web view:

| Module | Role |
|---|---|
| `src/main.rs` | winit event loop, glutin GL context, screenshot mode, frame stats |
| `src/app.rs` | screens (Home/Detail/Player), focus model, input, layout |
| `src/ui.rs` | glow OpenGL renderer: one shader, SDF rounded rects (fill/border/shadow), liquid-glass backdrop blur (blit downsample + separable gaussian at quarter res), cover-fit textures, gradients, glyph atlas, spring integrator |
| `src/text.rs` | cosmic-text shaping (harfrust) + swash rasterisation; bundled Inter + Noto Sans Arabic, no system fonts |
| `src/addon.rs` | Stremio addon protocol types + URL builders + tests |
| `src/account.rs` | api.strem.io client (login/getUser/logout, envelope, redacted errors) |
| `src/library.rs` | libraryItem model, Continue Watching/My List, datastore sync |
| `src/addons.rs` | installed addons, safe whole-collection account sync |
| `src/session.rs` | DPAPI-protected session/addon storage (Windows), dev fallback |
| `src/storage.rs` | data dir, atomic JSON, ISO timestamps |
| `src/ranking.rs` | transparent best-stream heuristic (quality/seeders/size) |
| `src/input.rs` / `src/clipboard.rs` | text fields (masked, paste) + clipboard read |
| `src/net.rs` | reqwest (blocking, rustls) fetching; image download/decode/downscale + disk cache |
| `src/player.rs` | hand-written libmpv FFI via `libloading`; render API into the default framebuffer under the UI |
| `src/torrent.rs` | librqbit engine, HTTP Range stream server, cache cap/eviction, magnet/file-selection helpers |
| `src/downloads.rs` | download list model/persistence, direct-download worker with Range resume |
| `src/cast.rs` | DLNA/UPnP discovery (SSDP) + SOAP AVTransport control |

### Why this stack

- **winit + glutin + glow, custom UI** — the reference look *is* a custom
  TV UI (billboard, focus rings, glass pills, video under chrome). A
  retained-mode toolkit would fight it. This also matches the C apps'
  architecture, so behaviour (focus, animation, layout units) can be
  ported 1:1, and the same code runs on Linux for verification.
- **vs egui/wgpu** — egui is excellent for tools, but its widget model
  and default look are wrong for a TV surface; every element here would
  be custom-painted anyway, while wgpu adds a large dependency and a
  shader translation layer for what is ultimately textured quads.
  OpenGL 3.3 is available on every target GPU (incl. the RX 580 this is
  developed for) and is what libmpv's render API speaks natively.
- **vs Tauri/WebView2** — a web UI could mimic the look, but video
  under a transparent UI, precise focus animation and 10-foot input are
  all harder through a browser engine, and WebView2 adds a runtime
  dependency and per-machine variance. The native route keeps one
  binary + `libmpv-2.dll`.
- **cosmic-text** — proper shaping/bidi (Greek, Arabic RTL) with font
  fallback, the Rust counterpart of the C apps' FreeType+HarfBuzz+FriBidi.
- **reqwest blocking + rustls** — addon traffic is simple HTTPS JSON;
  blocking threads + channels keep the UI loop trivially correct, and
  rustls avoids OpenSSL/Schannel variance between Linux and Windows.
- **libmpv via `libloading`** — no build-time mpv dependency; the same
  binary runs (with an explanatory player screen) where libmpv is
  absent, and picks up `libmpv-2.dll` next to the exe on Windows.
  `ORIGIN_MPV_LIB=/path/to/libmpv.so.2` overrides the search.

## Build and run

Prerequisites: Rust stable (rustup), and for playback a libmpv
(Windows: the `libmpv-2.dll` from an mpv dev build next to the exe;
Linux: your distro's `libmpv2` package or `ORIGIN_MPV_LIB`).

```sh
# Linux
cargo run --release
cargo test

# Screenshot proof (headless)
xvfb-run -s "-screen 0 1920x1080x24" \
  ./target/release/origin-rust --screenshot screenshots/home.png
./target/release/origin-rust --screenshot screenshots/detail.png --screen detail
./target/release/origin-rust --screenshot screenshots/player.png --screen player
# Phase-1 screens with labelled mock data (never touches real account data)
ORIGIN_FIXTURE=1 ./target/release/origin-rust --screenshot screenshots/signin.png --screen signin
```

### Windows x64 cross-build (from Linux)

```sh
rustup target add x86_64-pc-windows-gnu
# llvm-mingw (https://github.com/mstorsjo/llvm-mingw) provides the
# mingw-w64 linker/dlltool/C compiler; unpack it into ../toolchain/
# (tools/build-windows.sh expects that layout) and run:
./tools/build-windows.sh   # -> dist-windows/origin-rust.exe + libmpv-2.dll
# zig cc was tried first and cannot do the final link: rustc passes
# -nodefaultlibs, which stops zig generating mingw import libraries.
```

Presentation on Windows defaults to async PBO readback + GDI
(measured 58.8 fps on an RX 580, 29/12/2026). ANGLE (EGL ->
D3D11/DXGI, the route the reference apps ship; DLLs included) is
available via `ORIGIN_PRESENT=angle` but presented white on that
RX 580/driver despite drawing correctly, so it is not the default
yet. `ORIGIN_PRESENT=pbo|gdi|swap` also work; the chosen mode is
logged to `origin-rust.log`. The exe is unsigned, so SmartScreen will warn on
first run (More info -> Run anyway; verify the SHA-256). Nothing is
installed — it is a portable folder. Release zip:
`origin-rust_0.6.0_windows_portable.zip` (exe, libmpv-2.dll, ANGLE
DLLs, fonts, licences, README) with a `.sha256` sidecar.

## Verification

29/12/2026 (0.8.0, integration): `cargo test --release` 115/115
(deep-link hostile-input suite, registry quoting/ownership,
backup secret-drop + hostile import, crash-bundle redaction,
external-URL allowlist, i18n coverage, onboarding/shortcuts/a11y);
clippy correctness clean; Windows x64 cross-build links with the
tray subclass. Fixture screenshot of the Settings integration
rows inspected: `screenshots/verify-settings-0.8.0.png`
(1280×720, rows 11–16 in frame). Protocol handlers, autostart and
tray have not been enabled on real Windows yet — untested there,
by design.

29/12/2026 (0.6.0, Phase 3 content + Phase 4 polish, one run):
`cargo test --release` 63/63 (+ discover sources/filters, M3U/Xtream/
XMLTV/gzip-EPG, Watch Together two-endpoint sync + wrong-PIN refusal,
TMDB parse + invalid-key shape, Trakt device flow, settings, i18n,
gamepad mapping, HDR flags, update semver). Live checks: Cinemeta
Animation genre catalog returns real anime; TMDB invalid key returns
its real 401 message; `--selftest-watchtogether` PASS (hello, state
42.0 s, guest pause, wrong PIN refused); `--selftest-livetv` on the
public iptv-org Greek playlist parsed 76 channels / 14 groups, and a
local fixture verified gzip XMLTV EPG (2 programmes, now/next).
Fixture screenshots inspected:
`screenshots/verify-{anime,livetv,foryou,watch,settings,settings-el,account}-0.6.0.png`
(fixes from inspection: Live TV form overlap, Greek tab overflow,
Watch disconnect/hint overlap, fixture artwork id). Windows PE32+
x64 cross-build; PC deploy/bench evidence in PROGRESS.md.

29/12/2026 (0.4.0, Phase 2 playback): `cargo test --release` 41/41
(+ magnet parse, file selection, cache-cap eviction, range parsing,
download sanitize/resume state, DLNA SSDP/description/SOAP against a
mock renderer). Legal torrent end-to-end (Big Buck Bunny, CC-BY):
on the Windows PC `--selftest-torrent <magnet>` resolved metadata in
2.0 s, first HTTP byte 0.05 s, 206 range, 4 peers/4 seeders,
13.6 MiB/s, pause/resume OK; the build VM blocks UDP egress, so
there `--selftest-torrent-local <file>` seeds locally and streams
through the same engine/server (metadata 0.1 s, 206, 1 peer).
Fixture screenshots inspected:
`screenshots/verify-{downloads,buffering,picker,account,cast}-0.4.0.png`
+ `windows-downloads-0.4.0.png` from the PC. Windows PE32+ x64;
imports are system DLLs only (bcrypt = crypto-hash SHA-1 backend).

29/12/2026 (0.3.0, Phase 1 account+addons): `cargo test --release`
29/29 (login/envelope parse, datastore meta/merge/read-back,
manifest validation, never-Set-after-failed-Get, ranking, text
fields, DPAPI-dev session round-trip). Fixture screenshots
(`ORIGIN_FIXTURE=1`, labelled MOCK DATA) inspected:
`screenshots/verify-{signin,account,mylist,addons,picker,home}-0.3.0.png`.
Windows PE32+ x64 cross-build with CRYPT32/USER32 imports (DPAPI +
clipboard FFI linked). Live wrong-password probe and PC deploy/bench
evidence: see PROGRESS.md Phase 1 entry.

29/12/2026 (0.2.0): search/detail-episodes/home screenshots at
1920x1080, 1280x720 and 962x541 inspected (`screenshots/verify-*.png`,
live Cinemeta data; "matrix" search, series episode list, no clipped
pill text at small size after the glyph-scale fix). Windows PC
(RX 580) presentation bench + live capture: see PROGRESS.md in the
project notes and the release notes. `cargo test --release`: 6/6.

27/12/2026 (proof):

- Linux release build runs under Xvfb (Mesa llvmpipe, OpenGL 4.5 core):
  `screenshots/home.png`, `screenshots/detail.png`,
  `screenshots/player.png` (1920x1080, live Cinemeta data; billboard
  was "Ray Gunn", IMDb 7.5, 2026) next to `screenshots/reference-home.jpg`
  (betterstremio Origin reference, GPL). Player shot is a real decoded
  Big Buck Bunny frame (Mux public HLS test stream, paused at 0:50/10:34)
  under the glass chrome, via libmpv 0.42 render API.
- `cargo test --release`: 6 addon-protocol tests pass.
- Frame time, software GL on a throttled VM (not representative of a
  real GPU): bench 1920x1080 = 2.6 fps, frame avg 387 ms with liquid
  glass on (2.8 fps / 359 ms before glass); 1280x720 = 5.0 fps,
  215 ms (5.4 fps / 193 ms before). The quarter-resolution backdrop
  blur adds roughly 7-10% even on a software rasterizer; on an RX 580
  the blur targets are 480x270 and the cost is negligible. CPU draw
  submission was ~1.4 ms/frame at 1080p before image-decode contention.
- Windows: `dist-windows/origin-rust.exe` (24 MB) cross-compiled with
  llvm-mingw 20251216, verified `PE32+ executable (console) x86-64`;
  imports are Windows system DLLs + UCRT api-ms only (libunwind linked
  statically), `libmpv-2.dll` (118 MB, mpv 0.42) sits next to it and is
  loaded at runtime. First run on the target PC (RX 580) was
  28/12/2026; see above.

## Credits

- Stremio Origin / betterstremio Origin (GPL-3.0) — the reference apps
  this reimplementation follows in look and behaviour.
- Cinemeta addon (Stremio) — public catalog data and artwork URLs.
- mpv / libmpv (GPL), Inter and Noto Sans Arabic (OFL-1.1).
- Big Buck Bunny © Blender Foundation, CC-BY — public test stream.

> Note: font binaries (`assets/fonts/*.ttf`) and screenshot images are not
> stored in this repository. Run `tools/fetch-fonts.sh` once before building;
> screenshots can be regenerated with the `--screenshot` commands above.
