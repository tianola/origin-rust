# Security audit — 0.8.0 (piece B)

Date: 29/12/2026. Scope: the new Windows-integration surface
(`src/deeplink.rs`, `src/win_integration.rs`, `src/backup.rs`,
`src/crashbundle.rs`, NSIS opt-in components) plus an inventory of
`unsafe` and dependencies across the whole crate. Method: code
reading, hostile-input unit tests (38 new tests, all passing in a
standalone harness; Windows target cross-checked), grep inventories.
**Not** done, and not claimed: penetration testing, fuzzing with a
real fuzzer, `cargo audit` (see Dependencies), or running the new
registry/tray code on a real Windows machine — registration was
deliberately never enabled on the owner's PC for this work.

## What was added, and its security rules

### Deep links (`deeplink.rs`)
Externally supplied URIs (browser clicks on `magnet:`/`stremio:`,
argv) are parsed by a pure, tested function before anything acts on
them. Rejected: oversized input (>16 KiB), control characters and
interior whitespace, non-ASCII/homograph schemes (`mаgnet:` with a
Cyrillic а), every scheme except `magnet`, `stremio`, `https`
manifest, and `http` manifest on localhost only — so `javascript:`,
`file:`, `data:`, `ms-msdt:` etc. can never reach a handler. Magnets
require a valid v1 (40-hex/32-base32) or v2 (`urn:btmh:1220…`)
infohash; trackers are scheme-filtered (udp/http/https/ws/wss),
deduplicated and capped at 50; `ws=`/`xs=` web-seed parameters are
dropped. Manifest/detail links reject `..` traversal (raw and
percent-encoded), userinfo, fragments, raw-unicode hosts and bad
ports. The canonical magnet is rebuilt from validated parts; the raw
string is never handed to a shell or the torrent engine.

### Windows integration (`win_integration.rs` + NSIS)
- **Opt-in only.** Installer components for `magnet:` handler,
  `stremio:` handler and autostart are unchecked by default (`/o`);
  silent upgrade never adds/removes them. Nothing registers itself.
- **Per-user only:** `HKCU\Software\Classes\<scheme>` and the HKCU
  `Run` key. No admin, no HKLM, no services.
- **Quoting:** the registered command is `"<exe>" "%1"` with
  C-runtime quoting (spaces, embedded quotes, trailing backslashes
  unit-tested). Exe paths containing quotes/controls are refused.
  Residual risk, stated plainly: Windows substitutes the clicked URI
  for `%1` inside the quotes, so a URI containing a raw `"` could in
  principle break out of the quoting. Browsers percent-encode quotes
  in protocol URLs, and `deeplink::parse` rejects control/space
  abuse, but argv must still be treated as hostile (parse, never
  execute) — that is the integration contract in the module docs.
- **Unregister never clobbers:** removal (app and uninstaller alike)
  first checks the stored command points at this exe; another app's
  handler is left exactly as found.
- **Tray icon:** real `Shell_NotifyIconW` add/modify/delete wrapper
  with pure message decoding. It owns no window/loop; wiring into
  winit's window procedure is documented in the module and not yet
  done, so no tray icon appears today. Untested on real Windows.

### Settings backup (`backup.rs`)
Export contains only the five non-secret settings fields plus
optional addon name + sanitised manifest URL (query/fragment/
userinfo stripped; `config_omitted` flags when that changed the URL).
Never exported: Stremio `authKey`/password, TMDB key, Trakt client
secret and tokens, Xtream login, raw addon `transportUrl`s, download
URLs — i.e. everything in the DPAPI stores (`session.bin`,
`addons.bin`, `downloads.bin`, `livetv.bin`, `services.bin`). Import
is size-capped (1 MiB), schema/version-checked, wrong types rejected,
values clamped with warnings, and secret-named fields anywhere in
the file are dropped and reported by name only (values never read,
applied, or echoed). Hostile-import tests cover all of this,
including re-export after hostile import leaking nothing.

### Crash bundle (`crashbundle.rs`)
Local folder only; **no network code**. Log tail (≤500 lines /
256 KiB), system/GPU strings and the secret-free settings summary
are passed through `redact()`: credential key=value/JSON pairs,
bearer tokens, URL query strings, emails, and home-path usernames
(including JSON-escaped `C:\\Users\\…`) are scrubbed, with fixture
tests using planted secrets. Redaction is defence-in-depth — the
bundle README tells the user to read every file before sharing, and
nothing is ever sent automatically.

## `unsafe` FFI inventory

78 lines containing `unsafe` across `src/` (grep, 29/12/2026, after
piece B). All of it is FFI to system libraries or GL; there is no
`unsafe` in the pure parsing modules (`deeplink`, `backup`,
`crashbundle` redaction logic).

| File | Count | What it is | Justification |
|---|---|---|---|
| `player.rs` | 26 | libmpv C API via `libloading`: fn-pointer types, create/command/property/render calls, `unsafe impl Send` | libmpv has no safe Rust binding in the dependency set; hand-rolled FFI is the established pattern. Handles are owned by `Player` and freed in drop order |
| `win_integration.rs` | 16 | advapi32 registry, shell32 `SHChangeNotify`/`Shell_NotifyIconW`, user32 `LoadIconW`, `mem::zeroed` NOTIFYICONDATA | New in 0.8.0. Zero new dependencies (same precedent as DPAPI/clipboard). Registry strings are NUL-terminated UTF-16 built in safe code; key handles RAII-closed; value reads size-capped (64 KiB) |
| `main.rs` | 15 | WGL/GDI presentation (PBO readback, StretchDIBits), glutin display/context, mpv proc-address callback | The measured presentation path on RX 580; locked design. Raw pointers come from glutin/winit handles with documented lifetimes |
| `ui.rs` | 11 | glow OpenGL calls | glow's API is `unsafe` by design; all calls go through the renderer's owned context |
| `gamepad.rs` | 4 | XInput via `libloading` | Optional DLL, loaded defensively; absence = no gamepad |
| `session.rs` | 3 | DPAPI `CryptProtectData`/`CryptUnprotectData`, `LocalFree` | Current-user scope, UI-forbidden, no plaintext fallback on Windows |
| `display.rs` | 1 | `GetDisplayConfigBufferSizes` et al. (HDR/advanced-colour query) | Read-only display query |
| `clipboard.rs` | 1 | Win32 clipboard read (CF_UNICODETEXT) | Paste into sign-in; size from `GlobalSize` |
| `app.rs` | 1 | `ShellExecuteW` in `open_external` | See remaining findings — needs a scheme allowlist |

Notable absence: no `transmute`, no raw-pointer arithmetic outside
FFI struct setup, no `unsafe` in network/parsing code paths.

## Dependencies

- `cargo audit` and `cargo deny` are **not installed** in the
  project toolchain (verified 29/12/2026), and installing them was
  out of scope for this piece. So: **no advisory-database check has
  been run for 0.8.0.** This is the single biggest gap in this audit.
- What was checked instead: `Cargo.lock` holds 508 packages; 507
  resolve from the crates.io registry index and 1 is the root
  package — no git dependencies, no path dependencies, no unknown
  registries. `deny.toml` already encodes the intended policy
  (vulnerabilities/yanked = deny, unknown sources = deny, licence
  allowlist) for when `cargo deny` runs in CI.
- Direct dependencies (19): cosmic-text, fontdb, glow, glutin,
  glutin-winit, image (png/jpeg/webp only), libloading,
  raw-window-handle, reqwest (blocking, rustls-no-provider, gzip —
  no native-tls), rustls (ring), serde, serde_json, winit, librqbit
  + core + sha1-wrapper (default-features off, sha1-crypto-hash),
  flate2 (rust backend), tokio (rt/time/io/fs/net/sync), sha2, zip
  (deflate only). Piece B adds **zero** new dependencies.
- The 508-package transitive tree is mostly librqbit/tokio/reqwest.
  That is a large audit surface for a desktop app; the mitigation
  today is feature-trimming (above) and the lockfile. Running
  `cargo audit` + `cargo deny check` before the 0.8.0 release, and
  in CI thereafter, is a release-blocking recommendation.

## Criticals fixed in this piece

None found pre-existing at critical severity in the audited surface.
The new surface was built hostile-first (above) rather than fixed
after the fact. Specifically prevented by design+tests: protocol
handler command injection via unquoted paths, deep-link scheme
smuggling, backup files leaking DPAPI-store secrets, crash bundles
leaking log secrets, installer silently stealing `magnet:`.

## Remaining findings (honest list)

1. **`open_external` has no scheme allowlist** (`app.rs`, not owned
   by this piece). It passes a URL — including addon-supplied
   `externalUrl` — straight to `ShellExecuteW`/`xdg-open`. A hostile
   addon could supply `file:` or another protocol handler URI and a
   user click would launch it. Fix: allow only `https://` (and
   `http://` if needed) before calling, reusing the validation style
   in `deeplink.rs`. Severity: medium (requires user click on
   attacker-controlled addon content).
2. **No `cargo audit`/`cargo deny` run** (above). Unknown advisory
   exposure in 507 crates. Release-blocking recommendation.
3. **Unsigned installer/exe** — SmartScreen warning, and no
   authenticity guarantee for downloads beyond the published
   SHA-256. Known, tracked in docs/SIGNING.md (owner step).
4. **Torrent stream server binds `0.0.0.0`** (all interfaces) so a
   DLNA renderer on the LAN can reach it; the unguessable token path
   is the only guard. Documented in code and PRIVACY.md. Anyone on
   the LAN who learns the token URL can stream that file while it
   plays. Accepted design trade-off; revisit if casting is dropped.
5. **`%1` substitution quoting** residual risk (above). Mitigated by
   browser percent-encoding + hostile argv parsing; not eliminable
   within the Windows protocol-handler mechanism.
6. **New registry/tray code is cross-compiled and unit-tested only.**
   It has never run on real Windows, by instruction (no registry
   changes on the owner's PC). First real run must verify: register
   → click a magnet link in a browser → app receives it; unregister
   leaves another client's handler intact; tray add/callback/remove.
7. **Redaction is best-effort.** A secret in an unrecognised format
   in the log would survive `redact()`. Mitigated by the app never
   logging secrets by design + the bundle README review step.
8. **Addon install over `http://localhost`** is allowed (local addon
   development, pre-existing behaviour). A local process could serve
   a manifest; installing it still requires explicit user action.
9. **V2-only magnets cannot play yet** (`torrent::parse_magnet` is
   v1-only). `deeplink` parses them and flags `is_v2_only()` so the
   UI can say so honestly instead of failing obscurely.
