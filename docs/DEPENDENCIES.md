# Dependencies — pins, hashes, update policy

Everything Origin Rust ships or builds with, pinned. Versions below
are as of 0.6.0 (the last shipped release); check `Cargo.toml` /
`Cargo.lock` and `tools/*.sh` for the live truth. Where a hash was
not recorded, this page says so instead of inventing one.

## Shipped runtime DLLs (Windows portable zip)

| Component | Pin | SHA-256 | Licence |
|---|---|---|---|
| libmpv (`libmpv-2.dll`, 118 MB) | shinchiro mpv-winbuild-cmake release `20261210`, `mpv-dev-x86_64-20261210-git-afd386480c` — mpv v0.42.0-269-gafd386480, client API 2.7. Plain x86_64 build (not `-v3`/AVX2) | Archive: `9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5` (verified against GitHub digest at fetch). DLL: `0cdea144d82472c0fa7b74e6184d30cbea123d2bcad9f4f8dec9bded4fccb62a` | See THIRD-PARTY-NOTICES.md — **this build is GPLv3** (FFmpeg `--enable-gpl --enable-version3`), not plain LGPL mpv |
| ANGLE (`libEGL.dll`, `libGLESv2.dll`) | Electron 43.8.3 pin, DLLs + `LICENSES.chromium.html` taken from that Electron release | `libEGL.dll`: `6684bb1655fd78a3fc448cc1c7e9ce2bd4d5a0cf318fe458fbf75340d95e5554`. `libGLESv2.dll`: `7d4828964cd058ca6f355f5dd85e4e65a8c673ea342c992586dd285e14bd3094`. The Electron archive hash itself was verified at fetch time but **not recorded in the notes — unknown, do not quote one** | BSD-style (ANGLE/Chromium); full notices shipped as `licenses/LICENSES.chromium.html.gz` in the zip |
| Fonts (`assets/fonts/*.ttf`) | Inter 4.1 (Regular/Medium/SemiBold/Bold) from rsms/inter releases; Noto Sans Arabic Regular/Bold via Fontsource CDN | **No hashes recorded.** Worse: `tools/fetch-fonts.sh` fetches Noto Sans Arabic from a `@latest` Fontsource URL, i.e. that half is **not pinned** today. Pinning it (exact version + SHA-256 check in the script) is known unfinished work | SIL OFL 1.1 (both); licence texts shipped in `licenses/` |

The exe itself imports only Windows system DLLs + UCRT; libmpv and
ANGLE are loaded at runtime from beside the exe. Replacing
`libmpv-2.dll` with another build is possible (`ORIGIN_MPV_LIB`
overrides the search) but unsupported, and the replacement's licence
is then your responsibility.

## Build toolchain (not shipped)

| Piece | Pin | SHA-256 |
|---|---|---|
| Rust | stable (rustup), edition 2021, target `x86_64-pc-windows-gnu` | n/a — record `rustc --version` per release |
| llvm-mingw | `llvm-mingw-20251216-ucrt-ubuntu-22.04-x86_64` (linker, dlltool, C compiler for ring; `tools/mingw-cc.sh` translates `-lgcc`/`-lgcc_eh` to static libunwind) | Archive: `db561734a05eb4a0695d5e901aadd6c1cda74bba4c9e102b677f81c6fd59849a` |
| zig | 0.17.1 — **not used for the final link** (rustc `-nodefaultlibs` stops zig generating mingw import libraries; spike-proven). Wrapper scripts remain for reference | Archive: `3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a` |
| NSIS | `makensis` 3.x for `installer/origin-rust.nsi` | Not yet used in a shipped release; no pin recorded |
| 7-Zip (extraction only, dev VM) | 26.06 | `2b539cf067b2ad48e1baa5093dbaa8818b73542d1222a0ffde9dc5f2922ea62e` |

SDL2/libcurl were evaluated during the original C-port exploration
and are **not** dependencies of the Rust app; do not add them back
without a design decision.

## Rust crates (direct dependencies)

Exact versions are locked in `Cargo.lock` (498 packages total at
0.6.0 including transitive deps). Direct dependencies from
`Cargo.toml`, with the versions `Cargo.lock` resolved at 0.6.0:

| Crate | Version | Used for |
|---|---|---|
| cosmic-text | 0.19.0 | Text shaping/layout (harfrust, swash) |
| fontdb | 0.23.0 | Font database for cosmic-text |
| glow | 0.18.0 | OpenGL bindings |
| glutin | 0.32.3 | GL context creation (WGL + EGL/ANGLE) |
| glutin-winit | 0.5.0 | glutin/winit integration |
| image | 0.25.10 | Poster/backdrop decode (png/jpeg/webp only) |
| libloading | 0.9.1 | Runtime loading of libmpv, XInput |
| raw-window-handle | 0.6.2 | Window handle interop |
| reqwest | 0.13.5 | HTTPS client (blocking, rustls-no-provider, gzip) |
| rustls | 0.23.49 | TLS (ring provider, TLS 1.2+) |
| serde / serde_json | 1.0.230 / 1.0.157 | JSON everywhere (addon protocol, account API, storage) |
| winit | 0.30.13 | Window + event loop |
| librqbit | 9.1.0 | Torrent engine (pure Rust) |
| librqbit-core | 9.1.0 | librqbit core, `sha1-crypto-hash` backend |
| librqbit-sha1-wrapper | 9.1.0 | SHA-1 backend selection (see below) |
| flate2 | 1.1.11 | gzip (XMLTV guides), rust backend |
| tokio | 1.55.0 | Async runtime under librqbit |

### Feature-selection traps (do not "fix" these)

- **librqbit** is built with `default-features = false` and no
  `rust-tls`/`default-tls`. Those features select `sha1-ring`,
  which despite the name is aws-lc-rs: it needs NASM and does not
  cross-compile to `x86_64-pc-windows-gnu` with llvm-mingw here
  (spike-proven). The shipped backend is `sha1-crypto-hash`
  (BCrypt on Windows, OpenSSL on Linux), selected via the direct
  `librqbit-core` + `librqbit-sha1-wrapper` dependencies.
- **reqwest** uses `rustls-no-provider` with the ring provider
  installed by the app; do not enable a default TLS backend.
- **image** is restricted to png/jpeg/webp; **flate2** to the rust
  backend. Keep default features off unless a change is justified
  and cross-build-tested.

Hand-rolled Win32 FFI (DPAPI, clipboard, XInput, display/HDR) is
deliberate: zero new dependencies for small, stable OS surfaces,
and it cross-compiles cleanly. Prefer it over a crate for similar
surfaces.

## Update policy

- **Pins move deliberately, one at a time, with evidence.** A
  dependency bump PR states: old → new version, why, licence change
  (if any), `cargo test --release` result, Windows cross-build
  result, and — for libmpv/ANGLE/presentation-affecting bumps — a
  real-Windows launch/bench or an explicit "untested on Windows".
- **Security fixes** in TLS/network/parsing crates (rustls, reqwest,
  image, serde_json, librqbit) are prioritised and can justify a
  patch release on their own.
- **libmpv/ANGLE bumps** require: new archive hash verified against
  the publisher, new DLL hashes recorded here and in
  RELEASE-PROCESS.md, licence re-check (especially the libmpv
  GPL-build question in THIRD-PARTY-NOTICES.md), and playback +
  presentation verification on real hardware. Never bump libmpv to
  a `-v3` (AVX2) build as the default; older CPUs must keep working.
- **Fonts**: pin exact versions and verify SHA-256 in
  `tools/fetch-fonts.sh` (the Noto `@latest` URL is the known gap).
  Font changes need screenshot inspection including Greek and
  Arabic text.
- **New dependencies** need justification in the PR: what it
  replaces, licence, maintenance status, binary-size impact, and
  proof it cross-compiles to `x86_64-pc-windows-gnu` with
  llvm-mingw. Prefer the standard library, existing deps, or
  hand-rolled FFI for small surfaces.
- **Licence audit**: crate licences are *not* fully audited yet
  (see THIRD-PARTY-NOTICES.md). Before claiming otherwise, run a
  real audit (`cargo deny` / `cargo about`) over `Cargo.lock`,
  review every licence expression, and ship the generated notices
  in the release zip.
- No dependency may introduce telemetry, bundled keys/secrets, or a
  phone-home behaviour. That is a hard rejection criterion, not a
  trade-off.
