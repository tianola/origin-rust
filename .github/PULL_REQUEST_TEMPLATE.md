<!--
Thanks for contributing. Read CONTRIBUTING.md first, especially the
ground rules: ships empty (no bundled keys/accounts/channel lists),
never fake a feature, no secrets in code/tests/logs, verify against
reality. By submitting you agree your contribution is GPL-3.0-only.
-->

## What changed

<!-- One topic per PR. What and why, in plain words. Link the issue. -->

Closes #

## How it was verified

<!-- Evidence, not intentions. Delete lines that don't apply, but
     "untested on Windows" must be said out loud when true. -->

- [ ] `cargo test --release` — result: ___/___ passing
- [ ] Screenshots captured **and inspected** (attach; include 962×541 for UI changes; fixture/mock data labelled)
- [ ] Windows cross-build (`tools/build-windows.sh`) — PE32+ x64 verified
- [ ] Real Windows run — OS / GPU / driver: ___ ; presentation mode: ___
- [ ] `--bench 8` fps (presentation/playback changes): ___
- [ ] Selftests run: `--selftest-torrent` / `--selftest-livetv` / `--selftest-watchtogether` / `--selftest-dlna`
- [ ] **Untested on Windows** (say so plainly if the boxes above don't cover it)

## Honesty checklist

- [ ] No feature is claimed shipped/working beyond the evidence above; blockers are labelled, not faked.
- [ ] No secrets, keys, tokens, real addon URLs, or personal data in code, tests, fixtures, screenshots or logs. Fixtures are labelled mock data.
- [ ] Ships-empty preserved: no bundled account/key/channel list/addon; user-key features use the user's own key, DPAPI-stored.
- [ ] Nothing new logs or displays secrets (`authKey`, passwords, transport URLs, Xtream/TMDB/Trakt credentials, token-bearing URLs).
- [ ] New/changed dependencies justified (licence, maintenance, size) and cross-compile to `x86_64-pc-windows-gnu` with llvm-mingw; librqbit/reqwest feature traps in docs/DEPENDENCIES.md respected.
- [ ] Docs updated in this PR where behaviour changed (README status, CHANGELOG *Unreleased*, `docs/` page). Unreleased work is not described as shipped.
- [ ] Diff is scoped: no drive-by reformatting of untouched code.

## Notes for the reviewer

<!-- Anything unverified, known-broken, or needing hardware you don't
     have (NVIDIA/Intel, Windows 10, 4K/HDR, real DLNA TV, real
     account sign-in). -->
