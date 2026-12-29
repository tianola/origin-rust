# Compatibility — honest matrix

Origin Rust is developed on Linux and shipped for Windows x64. It
has been verified on **exactly one Windows machine class** so far.
This page separates *verified*, *expected to work*, and *untested*
so nobody has to guess. If your hardware is in the untested column,
a careful report (see SUPPORT.md) genuinely moves this page.

Last updated for 0.8.0 (29/12/2026).

## Verified

| Area | Verified configuration | Evidence |
|---|---|---|
| OS | Windows 11 x64 (owner's PC) | Interactive launches, desktop captures, selftests across 0.2.0–0.6.0 |
| GPU / driver | AMD Radeon RX 580, driver 26.5.2 (`Radeon RX 580 Series`, OpenGL 3.3.0 Core) | Presentation bench + captures, 29/12/2026 |
| Presentation (default) | Async PBO readback + GDI: **58.8 fps**, frame avg 17.0 ms, draw 0.46 ms (962×541 window, `--bench 8`) | 0.2.0 bench; presentation code unchanged since |
| Presentation (GDI sync) | 58.8 fps on the same machine | 0.2.0 bench |
| Window sizes | 1920×1080, 1280×720, 962×541 screenshots inspected (live Cinemeta data, no clipped pill text after the glyph-scale fix) | 0.2.0 verification |
| Playback | libmpv 0.42 render API, video under glass chrome; Big Buck Bunny (CC-BY) torrent end-to-end on the PC: metadata 2.0 s, first byte 0.05 s, 13.6 MiB/s, pause/resume | 0.4.0 verification |
| Live TV parsing | Public iptv-org Greek playlist: 76 channels / 14 groups; gzip XMLTV EPG fixture (now/next) | 0.6.0 selftests (VM + PC) |
| Watch Together | Two-endpoint sync selftest PASS (hello, state, guest pause, wrong-PIN refusal) | 0.6.0 selftests (VM + PC) |
| Linux (dev only) | Release build under Xvfb (Mesa llvmpipe, OpenGL 4.5 core), screenshots + `cargo test` 115/115 at 0.8.0 (63/63 at 0.6.0) | Every release |
| Binary | PE32+ x64, imports are Windows system DLLs + UCRT only; libmpv/ANGLE loaded at runtime | Checked per release |

Software-GL frame times from the Linux VM (llvmpipe, throttled) are
**not** representative of any real GPU and are not quoted here as
performance claims.

## Known-broken on the verified machine

| Area | State |
|---|---|
| ANGLE presentation (`ORIGIN_PRESENT=angle`) | Draws correctly (back buffer pixel-perfect, screenshot mode perfect, bench 58.8 fps) but **presents a white window** interactively on the RX 580 / driver 26.5.2, even with alpha=8 config. Opt-in only; not the default |
| WGL `SwapBuffers` (`ORIGIN_PRESENT=swap`) | Back buffer correct, `swap_ok=true`, but nothing reaches DWM (white/black window); 32.6 fps bench. Diagnosis mode only on this driver |
| PBO speckle | Minor white speckle artifact observed at the billboard bottom-right from async readback. Cosmetic, known |
| HDR output | Detection/report works (Settings shows Windows advanced-colour state). **HDR passthrough output is unverified** — depends on stream + mpv VO + Windows HDR toggle |
| Chromecast | Not implemented (DLNA casting works; mock-renderer tested, 0 real renderers found on test LANs so far) |
| Server profiles / PIN | Not supported (undocumented Stremio API); main profile only |

## Untested (no claim either way)

| Area | State |
|---|---|
| NVIDIA GPUs (any) | **Untested.** No NVIDIA hardware has run this app. WGL/ANGLE behaviour there is unknown; PBO/GDI default is the safest first try |
| Intel GPUs / iGPUs (any) | **Untested**, same as above |
| Newer/older AMD GPUs and drivers | Untested beyond RX 580 + 26.5.2. ANGLE might present correctly on other AMD drivers — unknown |
| Windows 10 | **Untested.** Target is Windows 11 first. The binary is a plain x64 PE with system-DLL imports, so it may well run, but nobody has verified launch, presentation, DPAPI, XInput or libmpv on Windows 10. Do not report it as supported until someone does |
| Windows on ARM | Unsupported/untested. x64 binary + x64 DLLs only |
| 4K displays | **Unverified.** Layout is 1920×1080 units letterboxed/scaled; screenshots verified up to 1920×1080. PBO readback cost at 4K is unmeasured; 4K video decode (HEVC/VP9/AV1 hardware vs software) through the pinned libmpv is unverified. RX 580 note from research: H.264/HEVC 10-bit hardware decode, no VP9/AV1 hardware decode — but that is a datasheet statement, not a measured result in this app |
| HDR displays / HDR streams | Detection only; passthrough unverified (above) |
| High-refresh (120 Hz+) displays | Untested. Pacing is manual ~16.6 ms in PBO/GDI modes, i.e. ~60 fps by design today |
| Multi-monitor | **Untested.** One monitor only on the verified machine. Window clamping to the current monitor and maximized default are implemented; moving between monitors, spanning, and monitor disconnect/reconnect have never been exercised |
| DPI scaling (100%/125%/150%/200%, mixed-DPI monitors) | **Untested.** Layout is 1920×1080 units letterboxed/scaled to the window; screenshots verified at 1920×1080, 1280×720 and 962×541 window sizes on one display at its default scaling. Per-monitor DPI awareness, text sharpness at 125–200%, and dragging between differently-scaled monitors are unverified — blurry or mis-scaled UI there would be a bug report we want, not a surprise we deny |
| Protocol handlers (`magnet:`/`stremio:`) + autostart (0.8.0) | Wired into Settings rows 10–12 (opt-in Enter/click only, per-user HKCU, another app's registration shown honestly and taken over only after a second confirming press, unregister removes only our own), cross-compiled and unit-tested (quoting, registry paths, ownership, deep-link hostile inputs); **never enabled on a real Windows machine yet**, by design. First verification must cover: opt-in register, browser link click reaches the app (magnet queues a download, stremio installs/opens detail), autostart at sign-in, unregister leaves another client's handler intact |
| Tray icon (0.8.0) | Wired behind a **default-off** Settings toggle (row 13): `Shell_NotifyIconW` icon, winit window-procedure subclass for the callback message, Show/Quit popup menu, `TaskbarCreated` re-add; message decoding unit-tested and the Windows build links. **Untested on real Windows** — first enablement must cover icon appears/disappears with the toggle, left-click restore, right-click menu, Quit exits cleanly, explorer restart re-adds |
| Settings backup export/import, crash bundle (0.8.0) | Wired into Settings rows 14–16: export/import via `origin-rust-backup.json` in the download folder (import previews dropped-secret/warning/addon counts, applies on second press, addons never auto-installed), crash bundle is a local redacted folder (version/OS/GPU/settings/log tail, nothing uploaded). Logic unit-tested incl. hostile imports and planted-secret redaction; no real support round-trip yet, and the Windows download-folder paths are unverified on a real machine |
| Real DLNA renderer (TV) | Code verified against a mock renderer; no real TV found on the test LANs yet |
| Real Stremio account sign-in | Code + fixture/mock tests verified; live sign-in with a real account is the owner's step and had not been done as of 0.6.0 notes. Wrong-password/offline states are implemented |
| Gamepad hardware | XInput mapping implemented and unit-tested; treat specific controllers as unverified until reported |
| Installer | NSIS script exists; setup exe not built/installed/uninstalled on real Windows yet (0.7.0 work) |

## What "supported" means here

- **Supported** = verified above, or fixed promptly when broken.
  Today that is: Windows 11 x64 + RX 580-class AMD with the default
  PBO presentation, portable zip.
- **Expected to work** = same code paths, no known blocker, but no
  measurement. Most Windows 11 x64 machines with a discrete GPU
  probably land here — "probably" is doing real work in that
  sentence.
- **Untested** = the table above. Reports welcome; claims are not
  made.

## How to report your hardware

Open a bug/compatibility issue with: Windows version + build, GPU +
driver version, app version, presentation mode tried
(`pbo`/`gdi`/`angle`/`swap`), `--bench 8` fps if it runs, and the
`present=`/GL renderer lines from `origin-rust.log` beside the exe
(scrubbed — see SUPPORT.md). "Works on my RTX … at 58 fps, PBO" is
exactly the kind of sentence this page needs, with evidence.
