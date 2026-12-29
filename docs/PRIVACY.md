# Privacy

Origin Rust is an unofficial, GPL-3.0-only client that ships empty:
no account, no keys, no bundled addons beyond the public Cinemeta
catalog and WatchHub listings, no channel lists. This page states
exactly what network traffic the app generates and what it stores,
as of 0.8.0. If code and this page ever disagree, that is a bug —
report it (privately if it leaks secrets, see SECURITY.md).

## No telemetry

- **No analytics, no tracking, no crash reporting, no ads.** The app
  sends no usage data to the project or anyone else. There is no
  project server to send it to.
- **Crash/support bundle: local only, manual sharing.** The app can
  prepare a support bundle folder on your PC (app version, OS/GPU
  strings, a secret-free settings summary, and the tail of
  `origin-rust.log`). Emails, tokens, credential-looking values, URL
  query strings and your Windows username are scrubbed automatically,
  and the bundle's README tells you to read every file before
  sharing. **Nothing is uploaded, ever**: there is no network code in
  the bundle builder and no project server to send it to. You attach
  it to an issue yourself, or you don't. Panics land only in the
  local `origin-rust.log` beside the exe.
- The project page (`site/`) is static HTML/CSS with no external
  assets, fonts, scripts or trackers.

## Network calls the app makes

Only these, and only for the feature named. All HTTPS unless the
user's own source says otherwise; the User-Agent identifies the app
(`origin-rust/<version>`).

| When | Where | What is sent |
|---|---|---|
| Always (signed out too) | `https://v3-cinemeta.strem.io` (public Cinemeta addon) | Catalog/meta/search requests for Home, Search, Anime, Catalogue, Detail. No account data |
| Opening the stream picker | `https://watchhub.strem.io` (WatchHub) + **every stream/subtitle addon you installed** | The title/episode id being played, to each addon, in parallel. Your addons see what you ask them about — that is how the addon protocol works |
| Artwork | Image hosts named by catalog/addon metadata (e.g. `images.metahub.space`, TMDB image CDN when using For You) | Poster/backdrop/logo downloads; cached on disk |
| Sign-in / library / addon sync (only when you sign in) | `https://api.strem.io` | Your Stremio credentials **to Stremio** at sign-in (password never stored locally), then session-authenticated library/addon-collection sync |
| For You (only with your key) | `https://api.themoviedb.org` | Your own TMDB API key + genre/discover queries derived from your library |
| Trakt (only if you connect it) | `https://api.trakt.tv`, `https://trakt.tv/activate` | Your own Trakt app credentials, OAuth device flow, playback scrobbles (what you play/pause/stop) |
| Live TV (only sources you add) | Your M3U URL / Xtream server / XMLTV guide URL | Playlist/guide fetches; Xtream requests carry your Xtream login to *your* server; channel streams play from your source |
| Torrent streaming/downloads (only torrents you start) | BitTorrent swarm: trackers named by the stream/magnet + DHT + peers | Standard BitTorrent behaviour: peers/trackers see your IP address and the infohash. This is inherent to torrents; use a VPN if that matters to you. The local stream server is token-guarded and serves libmpv (and a DLNA renderer on your LAN when you cast) |
| Direct streams/downloads | The stream URL from your addon | Playback/download requests to that host; URLs may embed tokens issued by your addon/debrid service |
| DLNA casting (only when you cast) | Your LAN (SSDP multicast + renderer HTTP/SOAP) | Discovery and playback control; torrent casts expose the token-guarded LAN stream URL to the renderer |
| Watch Together (only rooms you host/join) | Direct TCP to the other participant (LAN/Tailscale/VPN) | Room code (host IP + port + PIN), playback state (position, paused, title). No relay server exists; nothing goes to the project |
| Update check (Settings) | `https://api.github.com/repos/tianola/origin-rust/releases/latest` | A plain releases-API query; notify only, never silent install |
| Trailer circle (Cinemeta YouTube trailers) | Your browser → YouTube | Only when you click it; direct/torrent trailers play in-app instead |

Nothing else phones home. In particular: no fingerprinting, no
device identifiers, no advertising IDs, no "anonymous usage
statistics".

## What is stored, and where

Data dir: `%LOCALAPPDATA%\OriginRust\data` on Windows
(`ORIGIN_DATA_DIR` overrides). Deleting it resets the app.

- **Never stored:** your Stremio password.
- **DPAPI-encrypted (current Windows user, no plaintext fallback):**
  session `authKey`, addon collection (transport URLs can embed
  config secrets), download list (URLs can embed tokens), Xtream
  login, TMDB key, Trakt client ID/secret and tokens.
- **Plain JSON (no secrets):** library (Continue Watching/My List,
  also synced to your Stremio account when signed in), settings
  (presentation mode, cache cap, download folder, language),
  Live TV favourites/groups metadata.
- **Caches:** artwork image cache; torrent streaming cache (capped,
  default 20 GB, oldest-first eviction). Both safe to delete.
- **Downloads:** `~/Downloads/OriginRust` by default — files you
  explicitly downloaded.
- **Log:** `origin-rust.log` beside the exe (presentation mode, GL
  renderer, panics). Designed to never contain secrets; check
  before sharing it in an issue anyway.

Linux dev builds store the "protected" items in a 0600-permission
file instead of DPAPI. Linux is a development platform, not a
shipped target; that fallback is documented, not a promise.

## Third parties you choose

Addons, Live TV sources, TMDB, Trakt, Stremio and torrent peers are
third parties *you* configure. Their privacy policies apply to what
you send them (e.g. a stream addon necessarily learns which title
you requested; Trakt scrobbling sends your viewing activity to
Trakt). This project cannot see or control that traffic, bundles no
credentials for any of them, and recommends only installing addons
and sources you trust. Addon transport URLs can embed secrets —
treat them like passwords and never paste them into issues or
screenshots.

## Children / accounts

The app has no accounts of its own. Stremio, TMDB, Trakt and Xtream
accounts are governed by those services' terms, including any age
requirements.

## Windows integration (opt-in only)

- **Protocol handlers and autostart are off by default.** The
  installer offers unchecked components to open `magnet:` and
  `stremio:` links with Origin Rust and to start it at sign-in;
  Settings offers the same toggles. Nothing registers itself, silent
  updates never change these registrations, and uninstalling removes
  them only if they still point at Origin Rust (another app's handler
  is never touched). All registrations are per-user (`HKCU`); no
  admin rights, no services.
- A clicked `magnet:`/`stremio:` link is parsed and validated locally
  before anything happens. A magnet then behaves like any torrent you
  start yourself (peers/trackers see your IP and the infohash, as
  described above); a `stremio:` addon link fetches that addon's
  manifest, exactly like installing it by pasting the URL.
- **Settings backup export** contains only non-secret settings (and
  optionally addon names with query-stripped manifest URLs). Your
  Stremio authKey/password, TMDB key, Trakt credentials, Xtream login
  and addon transport URLs are never exported. Importing a backup
  drops any secret-named fields found in the file instead of applying
  them.
