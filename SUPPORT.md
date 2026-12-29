# Support & FAQ

Origin Rust is an unofficial, GPL-3.0-only reimplementation of the
Origin client family. It is not affiliated with Stremio, and Stremio
support cannot help with it. Support happens in this repository's
GitHub issues. Before opening one, check this page — most first-run
questions are answered here, honestly, including the rough edges.

Latest release: **0.6.0** (portable zip, Windows x64). The app ships
empty: no account, no keys, no bundled channel lists or addons beyond
the public Cinemeta catalog and WatchHub listings. Bring your own
Stremio account and addons.

## "Windows protected your PC" (SmartScreen) on first run

Expected. The exe is **unsigned** — there is no code-signing
certificate yet — so SmartScreen warns on first run. If you
downloaded the zip from this project's GitHub Releases:

1. Verify the SHA-256: compare the downloaded zip against the
   published `.sha256` sidecar (PowerShell:
   `Get-FileHash .\origin-rust_<version>_windows_portable.zip`).
   The zip also contains `MANIFEST.sha256` with per-file hashes.
2. Then: **More info → Run anyway**.

If the hash does not match, do not run it — re-download from GitHub
Releases. Never download this app from a third-party "free download"
site; there is no other official source.

Nothing is installed by the portable zip: unzip anywhere and run
`origin-rust.exe`. (An NSIS installer script exists in the repo; a
built setup `.exe` is not part of the 0.6.0 release.)

## Black or white window, or the UI never appears

This is the known presentation risk area, so here is the honest
picture. On the one verified machine (AMD RX 580, Windows 11,
driver 26.5.2) the WGL `SwapBuffers` path and the ANGLE path both
*drew* correctly but presented a white/black window; the shipped
default is therefore **async PBO readback + GDI**, measured at
58.8 fps on that RX 580. Other GPUs/drivers are untested — see
[docs/COMPATIBILITY.md](docs/COMPATIBILITY.md).

If you get a black/white window:

1. Make sure you are on the latest release and that
   `libmpv-2.dll`, `libEGL.dll` and `libGLESv2.dll` are still beside
   `origin-rust.exe` (don't move the exe out of its folder alone).
2. Try another presentation mode. In **Settings → Presentation**
   (applies next launch), or for one launch from a terminal:
   `set ORIGIN_PRESENT=gdi` (or `pbo`, `angle`, `swap`) then run the
   exe. `pbo` is the default; `angle` is opt-in and is exactly the
   mode that presents white on the test RX 580, so don't start there
   on AMD.
3. Check `origin-rust.log` beside the exe — it records the chosen
   presentation mode and the GL vendor/renderer/version.
4. Still broken? Open a bug report with: Windows version, GPU +
   driver version, app version, which modes you tried, and the
   relevant log lines. A report from NVIDIA/Intel hardware is
   genuinely valuable; that matrix is currently empty.

A related case: the window opens but catalogs say **"No
connection"** with a Retry button — that is the offline state, not a
rendering bug. Check your connection/firewall and retry.

## "libmpv missing" / player shows an explanatory card

Playback uses libmpv, loaded at runtime from `libmpv-2.dll` beside
the exe. If that DLL is missing, moved, or blocked, the rest of the
app still runs and the player explains itself instead of crashing.
Fix: restore the full portable folder from the zip (exe + all three
DLLs + `assets/fonts/`). Advanced users can point
`ORIGIN_MPV_LIB` at another libmpv build; the pinned build is
documented in [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md), and
replacing the DLL with a different build is at your own risk
(licence note in THIRD-PARTY-NOTICES.md).

## Account and addons

- **Sign-in** is your normal Stremio email + password (avatar →
  Sign in). The password is never stored; the session is
  DPAPI-encrypted for your Windows user. Wrong-password and offline
  states are shown as such.
- **Main profile only.** Stremio server profiles (with PIN) have no
  documented API yet, so they are not supported and not faked.
  QR/link sign-in, registration and Facebook sign-in are also not
  implemented.
- **Library sync**: Continue Watching and My List sync with your
  Stremio library when signed in; signed out, everything is
  local-first and syncs up on sign-in. A different account's library
  never merges into yours.
- **Addons**: install by manifest URL from the Addons screen.
  Signed in, installs/removals sync your whole account collection
  (safely: the app never overwrites your addons after a failed
  fetch). Signed out, installs stay on this device. Query-configured
  addon URLs keep their query string. Addon URLs can embed secrets —
  never paste yours into an issue or screenshot.
- **No streams?** Cinemeta is a catalog, not a stream source.
  WatchHub lists rent/buy providers; playable streams come from
  stream addons *you* install. The app bundles no pirate addons,
  and support cannot recommend or configure sources for pirated
  content.

## Torrent streams and downloads

- Torrent streams from your addons, and pasted magnet links, play
  through the built-in pure-Rust engine (librqbit) while downloading,
  with a buffering card showing peers/seeders/speed. `T` pauses/
  resumes the torrent; leaving the player pauses and keeps the cache.
- The streaming cache is capped (default 20 GB; Settings, or
  `ORIGIN_TORRENT_CACHE_GB`), oldest-first eviction, playing files
  protected. It lives with the app data (below).
- **Downloads**: `D` on a focused stream, or paste a magnet, in the
  Downloads screen. Files go to `~/Downloads/OriginRust`
  (`ORIGIN_DOWNLOAD_DIR` overrides; also changeable in Settings).
  The list persists across restarts and reopens paused; direct
  downloads resume via HTTP Range.
- Slow or stuck at buffering usually means few/no seeders for that
  torrent, or your network blocking peer traffic — the buffering
  card's peer/seeder counts tell you which. You are responsible for
  the legality of what you stream/download in your jurisdiction.

## Live TV is empty

By design. Live TV ships with **no channel lists**. Add your own
legal source: an M3U playlist URL or file, or an Xtream Codes login
(server/username/password; DPAPI-stored, never logged). Groups,
search, favourites (`F`) and XMLTV EPG now/next (gzip guides
supported) then work over your list. Support cannot provide
playlists, Xtream logins, or help circumventing pay-TV.

## Watch Together, For You, Trakt, casting — honest limits

- **Watch Together** syncs play/pause/seek directly over TCP with a
  room code (IP-port-PIN). It works on the same network, Tailscale
  or a VPN. There is **no internet relay server** yet; the screen
  says so instead of faking a cloud room.
- **For You** needs **your own** free TMDB API key (themoviedb.org);
  **Trakt** needs **your own** free Trakt app ID/secret and runs the
  OAuth device flow. No keys are bundled, ever. Both are stored
  DPAPI-encrypted.
- **Casting** is DLNA/UPnP only (player `G`/Cast button).
  **Chromecast is not implemented** (documented blocker).
- **Skip-intro** has no data source yet. **HDR**: Settings reports
  display advanced-colour detection; actual HDR output passthrough
  is unverified and depends on the stream, mpv and the Windows HDR
  toggle.

## Where are my data, cache and logs?

- **Data**: `%LOCALAPPDATA%\OriginRust\data` (session/addons/
  credentials DPAPI-encrypted; library and settings JSON).
  `ORIGIN_DATA_DIR` overrides. Delete that folder to reset the app
  to a fresh, signed-out state.
- **Log**: `origin-rust.log` beside `origin-rust.exe` — chosen
  presentation mode, GL renderer, panics. It is designed to never
  contain secrets, but check before sharing (see SECURITY.md).
- **Downloads**: `~/Downloads/OriginRust` by default.
- **Torrent cache**: under the app data area, capped as above.
- **Image cache**: downloaded posters/backdrops are cached on disk
  so restarts are instant; it is safe to delete, it will refill.

## How to report a bug (so it can actually be fixed)

Open a GitHub issue using the bug-report template and include:

1. App version (e.g. 0.6.0) and where you got it.
2. Windows version (10/11, build if you know it), GPU + driver.
3. Presentation mode if it's a display problem (Settings, or the
   log's `present=` line).
4. Exact steps to reproduce, what you expected, what happened.
5. The relevant excerpt of `origin-rust.log` — **scrubbed**: no
   passwords, keys, `authKey`, addon URLs with config, Xtream
   logins or playlist URLs. If a secret is in your log at all,
   don't post it: that's a security issue, see SECURITY.md.
6. A screenshot if it's visual (check it for personal data first).

Feature requests: use the feature template, and check the README's
"What does not work yet" list first — Chromecast, profiles/PIN,
skip-intro and the Watch Together relay are known blockers, and a
+1 with your use case helps prioritise more than a duplicate.

Security problems never go in public issues — see
[SECURITY.md](SECURITY.md). Conduct concerns: see
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).
