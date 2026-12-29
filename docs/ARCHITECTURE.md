# Architecture

Origin Rust reimplements the Origin client family (Stremio Origin /
betterstremio Origin) in Rust. The reference apps are SDL2 + OpenGL
with a custom TV UI in a 1920×1080 layout space; this port mirrors
that instead of embedding a web view. Windows 11 x64 is the shipped
target; the same code builds and is verified on Linux (Xvfb
screenshots, unit tests), which is how most development happens.

Unofficial, GPL-3.0-only, ships empty: no account, no keys, no
bundled addons beyond the public Cinemeta catalog and WatchHub
listings, no channel lists. The user brings their own Stremio
account, addons, and (for Live TV / TMDB / Trakt) their own sources
and keys.

## Shape of the app

- One binary (`origin-rust.exe`) plus runtime DLLs beside it:
  `libmpv-2.dll` (playback), `libEGL.dll` + `libGLESv2.dll`
  (ANGLE, opt-in presentation). Fonts are fetched at build time
  (`tools/fetch-fonts.sh`) and shipped in `assets/fonts/`; no system
  fonts are loaded, so text rendering is identical on Linux/Windows.
- Custom OpenGL UI: winit event loop + glutin context + glow
  renderer. One shader draws SDF rounded rects (fill/border/shadow),
  cover-fit textures, gradients and a glyph atlas. The liquid-glass
  material samples a real blurred copy of the artwork behind each
  glass surface (quarter-resolution separable gaussian, never
  full-res) with edge refraction, saturation/brightness lift,
  specular top rim, inner bottom shadow and a diagonal sheen.
  Motion is spring-based (tab pill, focus expansion, hover/press,
  scrolling).
- Video renders *under* the UI chrome: libmpv's render API draws
  into the default framebuffer, then the glass player chrome is
  drawn over it — the same "video plane under a transparent UI"
  model as the TV apps.
- Networking is reqwest (blocking, rustls with the ring provider) on
  background threads, delivered to the UI thread over channels.
  Blocking threads + channels keep the UI loop trivially correct;
  rustls avoids OpenSSL/Schannel variance between Linux and Windows.
- Text is cosmic-text (harfrust shaping, fontdb, swash
  rasterisation) with bundled Inter (covers Greek) and Noto Sans
  Arabic (RTL fallback). No system fonts.

Why not egui/wgpu or Tauri/WebView2: the reference look *is* a custom
TV UI (billboard, focus rings, glass pills, video under chrome).
A retained-mode toolkit or browser engine fights that; OpenGL 3.3 is
available on every target GPU and is what libmpv's render API speaks
natively. (Longer rationale in the README.)

## Module map (`src/`)

| Module | Role |
|---|---|
| `main.rs` | winit event loop, glutin GL context (WGL + ANGLE/EGL), presentation modes, CLI (`--screenshot`, `--bench`, `--selftest-*`, `--start`, `--console`), keyboard translation, panic hook → `origin-rust.log`, frame stats |
| `app.rs` | Application state and all screens (Home/Detail/Player/Search/My List/Account/Sign-in/Addons/Downloads/Anime/Catalogue/Live TV/Watch Together/For You/Settings), focus model, input, 1920×1080 layout |
| `ui.rs` | glow OpenGL renderer: SDF rounded rects, liquid-glass backdrop blur, cover-fit textures, gradients, glyph atlas, spring integrator |
| `text.rs` | cosmic-text shaping + swash rasterisation; bundled Inter + Noto Sans Arabic. GL-free: produces glyph layouts/alpha bitmaps for `ui.rs` |
| `addon.rs` | Stremio addon protocol types + URL builders + parsing tests (manifest/catalog/meta/stream, tolerant of real-world quirks) |
| `account.rs` | api.strem.io client (login/getUser/logout, result/error envelope, redacted errors) |
| `library.rs` | `libraryItem` model, Continue Watching predicate, My List, datastore sync with read-back verification; unknown fields preserved verbatim |
| `addons.rs` | Installed addons: account collection + device-local installs; safe whole-collection sync (fresh Get → edit → Set → read-back; never Set after a failed Get; unknown descriptor fields preserved) |
| `session.rs` | Secret storage: DPAPI on Windows (see below), documented 0600-file fallback on Linux dev |
| `storage.rs` | Data directory resolution, atomic JSON writes (tmp + rename; corrupt file → `.bak`, treated as absent), ISO timestamps |
| `ranking.rs` | Transparent best-stream heuristic: parses quality/HDR/seeders/size from addon text, deterministic score, parsed facts shown next to "Best pick" |
| `input.rs` | Single-line text field (cursor, paste sanitising, maskable; only the masked string ever reaches the renderer for passwords) |
| `clipboard.rs` | Clipboard read for Ctrl+V: hand-rolled Win32 `CF_UNICODETEXT`; Linux dev via `wl-paste`/`xclip`/`xsel` |
| `net.rs` | reqwest fetching; image download/decode/downscale + on-disk cache; catalog fetches on background threads |
| `player.rs` | Hand-written libmpv FFI via `libloading`; render API into the default framebuffer under the UI; track listing, subtitles, previews (second mpv instance) |
| `torrent.rs` | librqbit engine facade + token-guarded local HTTP Range stream server (206/416/HEAD) feeding libmpv (and, on the LAN address, a DLNA renderer); magnet/file-selection helpers; cache cap + oldest-first eviction |
| `downloads.rs` | Download list model/persistence (DPAPI-protected: URLs may embed tokens), direct-download worker with HTTP Range resume; torrent downloads run on the shared librqbit session |
| `cast.rs` | DLNA/UPnP from the wire protocols: SSDP discovery, device description, SOAP AVTransport. Chromecast not implemented (documented blocker) |
| `discover.rs` | Anime/Catalogue: Cinemeta catalogs (top/year/imdbRating, genre/search/skip extras) + installed addon catalogs; filters and pagination |
| `livetv.rs` | Live TV: M3U parsing, Xtream Codes, XMLTV EPG (gzip guides, `x-tvg-url`); ships empty; credentials never logged, error strings never embed credential-bearing URLs |
| `watchtogether.rs` | Direct LAN/VPN sync over TCP: host listens, room code = IP + port + 4-digit PIN, JSON-line hello/state/play/pause/seek/bye, host authoritative, drift > 1.5 s corrected by seek. No relay server exists |
| `recommendations.rs` | For You (user's own TMDB key: library-genre discover, IMDb-id resolution) + Trakt (user's own app: OAuth device flow, scrobbling). Nothing bundled |
| `settings.rs` | User settings as plain JSON (no secrets): presentation mode, torrent cache cap, download folder, language, update check, HDR report inputs |
| `i18n.rs` | English source strings as keys, Greek dictionary; `tr(lang, "Live TV")`. Coverage: tabs, account, settings, Phase 3/4 screens, primary chrome |
| `gamepad.rs` | XInput navigation (Windows): `xinput1_4.dll` loaded dynamically so the app starts without it; dpad/stick → arrows, A/B/X/Y, LB/RB tabs, Start account. No-op off Windows |
| `display.rs` | Display/HDR detection report (read-only): Windows advanced-colour state via DisplayConfig. Detection only — HDR output passthrough is unverified |
| `update.rs` | Update check: GitHub releases API for `tianola/origin-rust`, semver compare, **notify only, never silent install** |

`app.rs` is by far the largest module (all screens + focus/layout).
Protocol, parsing, sync-safety and engine logic live in their own
modules with unit tests; that split is deliberate and new code should
follow it.

## Presentation: PBO / GDI / ANGLE / swap

Getting pixels to the screen on Windows turned out to be the hardest
platform problem in the project, so it is documented plainly.

- **Default: async PBO readback + GDI.** The GL back buffer is read
  back through double-buffered pixel buffer objects (present the
  previous frame, no CPU row flip — a bottom-up DIB matches GL row
  order), then blitted with GDI (`SetDIBitsToDevice`), with manual
  ~16.6 ms pacing and no `glFinish` stall. Measured **58.8 fps**
  (frame avg 17.0 ms, draw 0.46 ms) on an AMD RX 580, Windows 11,
  driver 26.5.2, 962×541 window. A minor white speckle artifact at
  the billboard edge has been observed from the async readback.
- **GDI (sync)** — synchronous `glReadPixels` + `StretchDIBits`;
  also measured 58.8 fps on the same machine. Kept as a fallback.
- **ANGLE (opt-in, `ORIGIN_PRESENT=angle`)** — glutin EGL over
  `libEGL.dll`/`libGLESv2.dll` (pinned from Electron; see
  DEPENDENCIES.md), GLES 3.0 → D3D11/DXGI, the route the reference
  apps ship. On the test RX 580/driver it draws correctly (back
  buffer pixel-perfect, screenshot mode perfect, bench 58.8 fps
  after a DontWait pacing fix) but **presents a white window** in
  interactive use, even with an alpha=8 config. It is therefore not
  the default. ANGLE also matters beyond presentation: libmpv
  hardware-decode interop on Windows wants ANGLE, so fixing this
  remains a goal — on hardware where it presents correctly.
- **WGL swap (`ORIGIN_PRESENT=swap`)** — plain `SwapBuffers`.
  On the test RX 580 the back buffer was pixel-perfect and
  `swap_ok=true`, yet nothing reached DWM (white/black window);
  bench 32.6 fps (two-vsync block). Kept for diagnosis/other drivers.
- **Linux** uses plain `swap_buffers` with vsync; presentation modes
  are a Windows concern.

Mode selection: Settings → Presentation (Auto/PBO/GDI/ANGLE/Swap,
applies next launch) or `ORIGIN_PRESENT=pbo|gdi|angle|swap` for one
launch. The chosen mode and GL vendor/renderer/version are logged to
`origin-rust.log`. See COMPATIBILITY.md for the honest hardware
matrix — everything except the RX 580 is untested.

## Data directories and files

- **Data dir**: `ORIGIN_DATA_DIR` override, else
  `%LOCALAPPDATA%\OriginRust\data` on Windows,
  `$XDG_DATA_HOME/origin-rust` / `~/.local/share/origin-rust`
  elsewhere. Holds library/settings JSON and the DPAPI-protected
  blobs (session, addon collection, download list, pasted
  credentials). Writes are atomic (tmp + rename); a corrupt file is
  renamed to `.bak` and treated as absent — never a panic, never a
  silent overwrite. Deleting the data dir resets the app.
- **Log**: `origin-rust.log` beside the exe (append-only diagnostic:
  presentation mode, GL renderer, panics). Designed to never contain
  secrets.
- **Downloads**: `~/Downloads/OriginRust` by default
  (`ORIGIN_DOWNLOAD_DIR` / Settings override); player screenshots go
  to `Downloads/OriginRust/screenshots`.
- **Torrent streaming cache**: with the app data, capped (default
  20 GB; `ORIGIN_TORRENT_CACHE_GB` / Settings), oldest-first
  eviction, currently-playing files protected.
- **Image cache**: decoded-source artwork cached on disk
  (`ORIGIN_CACHE_DIR` override) so restarts are instant; safe to
  delete.
- **Installer** (script only so far): per-user install to
  `%LOCALAPPDATA%\Programs\OriginRust`, no admin; uninstall keeps
  user data on purpose.

Useful environment overrides: `ORIGIN_PRESENT`, `ORIGIN_DATA_DIR`,
`ORIGIN_CACHE_DIR`, `ORIGIN_DOWNLOAD_DIR`, `ORIGIN_TORRENT_CACHE_GB`,
`ORIGIN_MPV_LIB`, `ORIGIN_LANG`, `ORIGIN_STREAM_ADDON` (labelled dev
seed), `ORIGIN_FIXTURE=1` (labelled mock data for screenshots/tests;
never touches a real account).

## Secret storage (DPAPI)

- Passwords are **never stored** — not in memory beyond submit, not
  on disk. The masked display string is the only thing handed to
  the renderer, so the real password never enters the glyph cache.
- What is stored: Stremio session `authKey`, the addon collection
  (`transportUrl`s can embed config/debrid secrets), the download
  list (URLs can embed tokens), and user-pasted credentials
  (Xtream login, TMDB key, Trakt client ID/secret + tokens).
- Windows: DPAPI `CryptProtectData`/`CryptUnprotectData`,
  current-user scope (no `CRYPTPROTECT_LOCAL_MACHINE`),
  `CRYPTPROTECT_UI_FORBIDDEN`, fixed app entropy, direct crypt32
  FFI. **No plaintext fallback on Windows**: if DPAPI fails, nothing
  is stored. Secrets are never logged and never shown in full in
  the UI; error strings are summarised/redacted.
- Linux dev builds use a documented 0600-file fallback. Linux is a
  development/verification platform, not a shipped target; do not
  treat that fallback as a security promise.

## Ships-empty / no-keys design

- No bundled account, API keys, client secrets, channel lists, or
  addons beyond public Cinemeta + WatchHub listings. Signed out, the
  app runs against public catalogs with a local library.
- TMDB (For You), Trakt, Xtream/Live TV and stream addons all use
  the **user's own** credentials/sources. There is no extracted
  client secret anywhere in the project and there never will be;
  a PR adding one will be rejected.
- Features that cannot work honestly yet say so in the UI:
  Chromecast, server profiles/PIN, skip-intro (no segment data
  source), Watch Together internet relay, HDR passthrough.

## Addon protocol

An addon is an HTTP service. Given its base URL (manifest URL minus
the trailing `/manifest.json`):

```
{base}/manifest.json
{base}/catalog/{type}/{id}.json        (+ /{extra}.json)
{base}/meta/{type}/{id}.json
{base}/stream/{type}/{id}.json
{base}/subtitles/{type}/{id}.json
```

- `addon.rs` parses manifest/catalog/meta/stream documents
  tolerantly (real-world addons deviate; e.g. Cinemeta episode
  titles arrive as `name`, not `title`).
- Query-configured addon URLs keep their query string on every
  resource request (a real bug, fixed and tested in 0.3.0).
- The stream picker queries WatchHub plus every installed stream
  addon in parallel (per-addon 8 s timeout, capability-filtered by
  type/idPrefix), groups/labels results by addon, and ranks with
  the transparent heuristic in `ranking.rs`. Subtitle addons are
  queried the same way; embedded stream subtitles list first.
  Episode results are guarded by generation + request-id so a slow
  addon cannot land results on the wrong episode.
- Account sync of the addon collection is whole-collection and
  defensive: fresh Get → edit → Set → Get read-back; never a Set
  after a failed Get; unknown descriptor fields (e.g.
  `transportName`, future fields) preserved verbatim. Library items
  get the same treatment (unknown fields, watched bitfield, etc.
  round-trip untouched; writes verified by read-back).
- Stremio account API: `POST https://api.strem.io/api/{method}`
  with a JSON body; success is `{"result": …}`, failure is
  `{"error": {"message", "code"}}` and commonly arrives with
  HTTP 200 — the envelope decides, not the status. Sign-in is to
  the main profile only; server profiles have no documented API.

## Torrent / streaming data path

Picker torrent stream (`infoHash`/`fileIdx`/`sources`) or pasted
magnet → librqbit session (DHT + trackers; `dht:` pseudo-sources
dropped) → token-guarded local HTTP Range server → libmpv.
File selection: explicit `fileIdx`, else largest video file.
The same server, on the LAN address, feeds a DLNA renderer when
casting a torrent. Leaving the player pauses the torrent and keeps
the cache. librqbit feature selection is deliberate (no
aws-lc-rs/native-tls; SHA-1 via crypto-hash/BCrypt) — see
DEPENDENCIES.md before touching it.
