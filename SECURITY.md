# Security Policy

Origin Rust is an unofficial, GPL-3.0-only client. It handles things
worth protecting — a Stremio session token, addon URLs that can embed
config secrets, Live TV / TMDB / Trakt credentials the user pastes in,
and torrent/download activity — so security reports are taken
seriously even though this is a small, volunteer project.

## Reporting a vulnerability

**Do not open a public issue for a security problem.**

Report privately through GitHub:

1. Go to the repository on GitHub
   (https://github.com/tianola/origin-rust).
2. Open the **Security** tab → **Advisories** →
   **Report a vulnerability** (private vulnerability reporting).
3. Describe the issue: affected version, what an attacker can do,
   reproduction steps, and any log excerpt (scrubbed — see below).

That channel is the only reporting route. There is no security email
address for this project; do not send reports to addresses you find
elsewhere, and never post a vulnerability, exploit, or secret in a
public issue, pull request, or discussion to "get attention faster".

Please allow a reasonable time for a fix and a release before public
disclosure. You will be credited in the release notes/advisory unless
you ask not to be.

## What counts as a security issue here

Examples (not exhaustive):

- Secrets leaking: `authKey`, password, addon `transportUrl`, Xtream /
  TMDB / Trakt credentials, or token-bearing download URLs appearing
  in `origin-rust.log`, the UI, error messages, crash output, or
  network requests to the wrong host.
- DPAPI storage bypasses, plaintext fallback on Windows, or session
  data readable by another Windows user.
- DLL planting / search-path hijacking (the app loads
  `libmpv-2.dll`, `libEGL.dll`, `libGLESv2.dll` and `xinput1_4.dll`
  at runtime), or unsafe handling of a replaced DLL.
- Remote code execution or path traversal via addon responses, M3U /
  XMLTV playlists, torrent metadata, magnets, subtitles, images, or
  the local torrent stream server (it is token-guarded; a bypass is
  a security bug).
- The update check being trickable into downloading/installing
  something other than a genuine GitHub release (it is notify-only
  today; anything that makes it silently install is a bug).
- Addon-collection or library sync destroying/overwriting account
  data (e.g. a Set after a failed Get).

Not security issues (use normal issues / SUPPORT.md): SmartScreen
warnings on the unsigned exe (documented, expected until signing
exists), a white/black window on untested GPUs, an addon you
installed behaving badly with data you gave it, or Stremio/TMDB/Trakt
service outages.

## Supported versions

Only the latest release is supported with security fixes. There are
no long-term-support branches.

| Version | Supported |
|---|---|
| Latest release (currently 0.6.0) | ✅ |
| Older releases (0.2.0–0.5.0) | ❌ — please update |
| Unreleased / main branch | Fixes land here first; no support promise |

If you are on an older portable zip, download the current release
from GitHub Releases and verify its `.sha256` sidecar before running
it. Your data in `%LOCALAPPDATA%\OriginRust\data` carries over.

## Secrets: never in issues, PRs or logs you share

- Never paste a real `authKey`, password, API key, client secret,
  Xtream login, playlist URL with credentials, or an addon transport
  URL containing config into any issue, PR, screenshot or log excerpt.
- The app is designed so `origin-rust.log` (beside the exe) never
  contains secrets — but **check before you share it anyway**, and
  scrub anything personal. If you find a secret in the log, that is
  itself a vulnerability: report it privately as above, and rotate
  the exposed credential.
- If you accidentally posted a secret publicly: rotate/revoke it
  first (change password / regenerate key / reconfigure the addon),
  then ask a maintainer to edit/remove the post. Editing alone does
  not un-leak it.

## How the app protects your data (summary)

Full detail: [docs/PRIVACY.md](docs/PRIVACY.md) and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

- Passwords are never stored; only the session `authKey` is kept.
- On Windows, session material, the addon collection, download list
  (URLs may embed tokens) and pasted credentials are encrypted with
  DPAPI (`CryptProtectData`, current-user scope,
  `CRYPTPROTECT_UI_FORBIDDEN`). There is no plaintext fallback on
  Windows: if DPAPI fails, nothing is stored. (Linux dev builds use
  a documented 0600-file fallback; Linux is not a shipped target.)
- The app ships empty: no bundled keys, accounts, channel lists or
  pirate addons. TMDB/Trakt/Xtream use your own credentials.
- No telemetry. The only update behaviour is a notify-only check
  against the GitHub releases API; nothing installs silently.
- Releases are unsigned portable zips with a published SHA-256
  sidecar and an in-zip `MANIFEST.sha256`. Verify the hash; that is
  your integrity check until code signing exists.
