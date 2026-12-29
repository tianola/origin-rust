# Contributing to Origin Rust

Origin Rust is an unofficial, GPL-3.0-only reimplementation of the
Origin (Stremio Origin / betterstremio Origin) client family in Rust,
targeting Windows 11 first and developed/verified on Linux. It is not
affiliated with Stremio. Contributions are welcome — bug reports,
compatibility reports from hardware we do not own, translations,
documentation and code.

By participating you agree to the [Code of Conduct](CODE_OF_CONDUCT.md).
By submitting a contribution you agree it is licensed under
GPL-3.0-only, the project's licence (see `LICENSE`).

## Ground rules (non-negotiable)

These come from the project's design and are not up for negotiation in
a pull request:

- **Ships empty.** No bundled accounts, API keys, client secrets,
  channel lists, or addons beyond the public Cinemeta catalog and
  WatchHub listings. Features that need a key (TMDB, Trakt, Xtream,
  Live TV playlists) must use the user's own key/credentials, stored
  DPAPI-encrypted on Windows. Never commit a real key, token,
  `authKey`, addon `transportUrl` with config secrets, or personal
  data — not in code, tests, fixtures, screenshots or issues. Test
  fixtures must be obviously labelled mock data.
- **Never fake a feature.** If something cannot work yet (Chromecast,
  server profiles with PIN, skip-intro, Watch Together internet
  relay, HDR passthrough), the UI and docs must say so plainly.
  A labelled blocker beats a convincing fake.
- **No secrets in logs.** `authKey`, passwords, addon transport URLs,
  download URLs that may embed tokens, Xtream/TMDB/Trakt credentials:
  never logged, never shown in full in the UI, never put in an error
  string. Passwords are never stored at all; session material is
  DPAPI-encrypted for the current Windows user with no plaintext
  fallback on Windows.
- **Verify against reality.** "It compiles" is not done. Behaviour
  changes need a test, a selftest, or a screenshot you actually
  looked at. Claims in docs/PRs must name their evidence (test count,
  hardware, measured fps) or be marked unverified.
- **Liquid glass stays.** The Apple/tvOS-style glass material
  (backdrop blur, edge refraction, specular rim, spring motion) and
  the 1920×1080 layout space are the design. New screens reuse the
  existing glass surfaces and springs; no flat placeholder UI.

## Getting set up

Prerequisites: Rust stable (via rustup), git. For playback, a libmpv:
on Windows the `libmpv-2.dll` shipped beside the exe; on Linux your
distro's libmpv or `ORIGIN_MPV_LIB=/path/to/libmpv.so.2`.

```sh
git clone https://github.com/tianola/origin-rust.git
cd origin-rust
./tools/fetch-fonts.sh   # Inter + Noto Sans Arabic (OFL); font
                         # binaries are not stored in git
cargo test --release
cargo run --release      # Linux dev build
```

Screenshot proofs (also how UI changes are reviewed):

```sh
xvfb-run -s "-screen 0 1920x1080x24" \
  ./target/release/origin-rust --screenshot /tmp/home.png
./target/release/origin-rust --screenshot /tmp/detail.png --screen detail
# Fixture screens use labelled MOCK DATA and never touch a real account:
ORIGIN_FIXTURE=1 ./target/release/origin-rust \
  --screenshot /tmp/signin.png --screen signin
```

Windows x64 cross-build from Linux: see
[docs/RELEASE-PROCESS.md](docs/RELEASE-PROCESS.md) for the full
toolchain (llvm-mingw, pinned libmpv/ANGLE DLLs). The short version:

```sh
rustup target add x86_64-pc-windows-gnu
./tools/build-windows.sh     # -> dist-windows/origin-rust.exe + DLLs
./tools/package-windows.sh   # -> portable zip + .sha256 sidecar
```

Note the build script expects the project-local layout described in
the release-process doc (`../toolchain/`, `../deps/`); a fresh clone
needs those pinned pieces fetched first. That gap is known and
documented there, not hidden.

## Making a change

1. Open or find an issue first for anything larger than a typo, so
   the approach can be agreed before you spend hours. Small fixes
   can go straight to a PR.
2. Keep the change scoped: one topic per PR. Match the existing
   module layout (see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)) —
   protocol/parsing logic in its own module with unit tests, screens
   in `src/app.rs`, rendering in `src/ui.rs`.
3. Add or update tests. The suite is plain `cargo test --release`;
   addon-protocol, sync-safety, torrent, Live TV parsing and similar
   logic all have unit tests — follow those patterns. Mock servers
   and labelled fixtures are preferred over live network in tests.
4. Run `cargo test --release` and, for UI changes, capture and
   *inspect* screenshots (including a small size such as 962×541 —
   clipped pill text at small sizes has bitten us before).
5. If you touched presentation, playback, or anything GPU/driver
   specific, say exactly what hardware/driver/OS you tested on, or
   say "untested on Windows" plainly. See
   [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) for what is and is
   not verified today.
6. Update docs in the same PR when behaviour changes: README status,
   CHANGELOG under *Unreleased*, and the relevant `docs/` page.
   Never claim a feature shipped before it is in a release.

## Pull requests

Use the PR template. In particular:

- Describe what changed, why, and how you verified it (commands,
  test counts, screenshots, hardware).
- Call out anything unverified or known-broken in the PR itself.
- No drive-by reformatting of untouched code; keep diffs reviewable.
- New dependencies need justification: what it replaces, licence,
  maintenance status, and whether it cross-compiles to
  `x86_64-pc-windows-gnu` with llvm-mingw. (Example of why: librqbit's
  default TLS features pull aws-lc-rs, which needs NASM and does not
  cross-compile here — feature selection is deliberate, see
  `Cargo.toml` comments and [docs/DEPENDENCIES.md](docs/DEPENDENCIES.md).)
- Hand-rolled Win32 FFI with zero new dependencies is an established
  pattern in this codebase (DPAPI, clipboard, XInput, display/HDR);
  prefer it over a crate for small, stable OS surfaces.

## Reporting bugs and asking for features

Use the issue templates. For bugs, the single most useful artefact is
`origin-rust.log` (beside the exe) — **check it first and remove
anything personal**; it should never contain secrets by design, but
verify before posting. Include your Windows version, GPU + driver,
app version, and presentation mode if relevant. See
[SUPPORT.md](SUPPORT.md) for the FAQ and what to include.

Security problems do **not** go in public issues — see
[SECURITY.md](SECURITY.md).

## Translations

English is the source language; Greek (Ελληνικά) is translated.
Strings live in `src/i18n.rs` (English source string as key). To add
or fix a language, extend that dictionary and check the UI at small
sizes — tab overflow with longer Greek labels was a real bug. Arabic
RTL shaping already works via cosmic-text and the bundled Noto Sans
Arabic font, but there is no Arabic translation yet.

## Compatibility reports are contributions

The app is verified on exactly one Windows machine class so far
(AMD RX 580, Windows 11 — see docs/COMPATIBILITY.md). A careful
report from NVIDIA/Intel/Windows 10/4K/HDR hardware — works, white
window, fps from `--bench`, log excerpt — is as valuable as code.
