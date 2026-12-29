# Third-party notices & licence audit

Origin Rust is licensed **GPL-3.0-only** (see `LICENSE`). This file
records the third-party components it ships or builds with and the
state of the licence audit. It is deliberately honest about what is
verified and what is not: **do not quote a licence claim from here
that is marked unverified.**

Audit state as of 0.6.0 (29/12/2026): shipped DLLs and fonts are
identified and their licence texts ship in the portable zip
(`licenses/`). The Rust crate tree (498 packages in `Cargo.lock`)
has **not** yet had a full automated licence audit; the table below
lists direct dependencies with best-effort licence information and
marks confidence per row. Completing the audit with `cargo deny` /
`cargo about` and shipping generated notices in the zip is open
work (see docs/DEPENDENCIES.md).

## Project and reference

- **Origin Rust** — GPL-3.0-only.
- **Stremio Origin / betterstremio Origin** (GPL-3.0) — the
  reference apps this reimplementation follows in look and
  behaviour; credited in the README. No code from them is bundled
  in the Rust binary as far as the authors are aware; behaviour and
  composition were reimplemented. *Unverified by a formal code
  provenance audit.*
- **Cinemeta / WatchHub** — public Stremio addons queried at
  runtime for catalog/provider data and artwork URLs. Data and
  artwork remain their owners'; nothing is redistributed in the zip.
- **Big Buck Bunny** © Blender Foundation, CC-BY — public test
  stream used in verification only; not shipped.

## libmpv / mpv / FFmpeg — read this carefully

Upstream mpv is primarily LGPLv2.1-or-later (with optional GPL
parts), and libmpv is commonly described as LGPL. **That is not the
whole story for the DLL we ship:**

- The pinned DLL is the shinchiro mpv-winbuild-cmake build
  `mpv-dev-x86_64-20261210-git-afd386480c` (mpv
  v0.42.0-269-gafd386480), `libmpv-2.dll` SHA-256
  `0cdea144d82472c0fa7b74e6184d30cbea123d2bcad9f4f8dec9bded4fccb62a`.
- Project notes record that shinchiro builds FFmpeg with
  `--enable-gpl --enable-version3`, making **this DLL GPLv3** as a
  combined work. That is compatible with this GPL-3.0-only project,
  but it means "libmpv is LGPL, dynamically linked and replaceable"
  must **not** be claimed for the shipped artifact without
  re-verifying the exact build configuration.
- The DLL is loaded dynamically at runtime (`libloading`) from
  beside the exe, and `ORIGIN_MPV_LIB` can point at a different
  build; in that technical sense it is replaceable. Replaceability
  does not change the licence of the build we distribute.
- **Open audit item:** obtain/record the exact FFmpeg/mpv build
  configuration and licence texts for the pinned shinchiro build,
  and ship them in `licenses/` alongside the Chromium notices.
  Until then, treat the DLL as GPLv3 and this paragraph as the
  notice. Corresponding source for mpv/FFmpeg is available from
  their upstreams and the shinchiro build project; this project
  distributes the unmodified DLL.

## ANGLE / Chromium

- `libEGL.dll` + `libGLESv2.dll` are ANGLE (OpenGL ES → D3D11),
  taken from the pinned Electron 43.8.3 release.
- ANGLE and the Chromium components in those DLLs are under
  BSD-style and other permissive licences. The authoritative,
  complete notices are **`licenses/LICENSES.chromium.html.gz`**,
  shipped in every portable zip (generated from the Electron
  release's `LICENSES.chromium.html` at package time). That file,
  not this summary, is the licence notice for these DLLs.
- DLL SHA-256 values are pinned in docs/DEPENDENCIES.md.

## Fonts

- **Inter** 4.1 (Regular/Medium/SemiBold/Bold) — SIL Open Font
  License 1.1. Licence text shipped as
  `licenses/Inter-LICENSE.txt` (source: `assets/fonts/`).
- **Noto Sans Arabic** (Regular/Bold) — SIL Open Font License 1.1.
  Licence text shipped as `licenses/NotoSansArabic-LICENSE.txt`.
- Font binaries are fetched by `tools/fetch-fonts.sh` and are not
  stored in git; they are embedded/shipped unmodified. OFL reserved
  font names apply; the fonts are not sold separately.

## Rust crates (direct dependencies)

Versions are the `Cargo.lock` resolutions at 0.6.0. Licence column:
only widely-known, confident expressions are stated; everything
else is marked **unverified** and must be confirmed from the crate's
own metadata (`cargo deny` / `cargo about` / crates.io) before
being relied on. Transitive dependencies (the bulk of the 498
packages) are **not listed here and not yet audited** — that is the
main open item.

| Crate | Version | Licence (confidence) |
|---|---|---|
| cosmic-text | 0.19.0 | MIT OR Apache-2.0 *(confident, standard for this ecosystem; verify)* |
| fontdb | 0.23.0 | MIT *(unverified — confirm)* |
| glow | 0.18.0 | MIT OR Apache-2.0 *(confident; verify)* |
| glutin | 0.32.3 | Apache-2.0 *(unverified — confirm; glutin has historically been Apache-2.0)* |
| glutin-winit | 0.5.0 | Apache-2.0 *(unverified — confirm)* |
| image | 0.25.10 | MIT OR Apache-2.0 *(confident; verify)* |
| libloading | 0.9.1 | ISC *(unverified — confirm)* |
| raw-window-handle | 0.6.2 | MIT OR Apache-2.0 OR Zlib *(unverified — confirm)* |
| reqwest | 0.13.5 | MIT OR Apache-2.0 *(confident; verify)* |
| rustls | 0.23.49 | Apache-2.0 OR ISC OR MIT *(unverified — confirm exact expression)* |
| serde | 1.0.230 | MIT OR Apache-2.0 *(confident; verify)* |
| serde_json | 1.0.157 | MIT OR Apache-2.0 *(confident; verify)* |
| winit | 0.30.13 | Apache-2.0 *(unverified — confirm)* |
| librqbit | 9.1.0 | **Unverified — must confirm.** Torrent engine; check librqbit/librqbit-core/librqbit-sha1-wrapper licence expressions and GPL-compatibility explicitly |
| librqbit-core | 9.1.0 | **Unverified — must confirm** (as above) |
| librqbit-sha1-wrapper | 9.1.0 | **Unverified — must confirm** (as above) |
| flate2 | 1.1.11 | MIT OR Apache-2.0 *(confident; verify)* |
| tokio | 1.55.0 | MIT *(confident; verify)* |

Notes:

- "Confident" means the expression is the crate's long-standing,
  widely-known licence; it is still not a substitute for reading the
  locked version's metadata during the audit.
- Permissive licences above (MIT/Apache-2.0/ISC/Zlib/BSD-style) are
  compatible with distributing the combined work under GPL-3.0-only,
  provided their notice/attribution terms are honoured — which is
  why generated notices must ship in the zip once the audit runs.
- Any copyleft, weak-copyleft (e.g. MPL), or non-OSI licence found
  in the transitive tree during the audit needs an explicit
  compatibility decision recorded here before the next release
  claims a clean audit.

## Build-only tools (not shipped)

llvm-mingw (LLVM/clang + mingw-w64; permissive licences), Rust
toolchain (MIT OR Apache-2.0), NSIS (zlib-style licence) and 7-Zip
are build-time tools; their licences do not attach to the shipped
binary beyond the runtime components already covered. *Summary only;
consult each tool's own licence files.*

## How to complete this audit

1. `cargo install cargo-deny cargo-about` (or equivalent), run over
   the locked `Cargo.lock`, review every licence expression and
   every crate without one.
2. Record the librqbit-family licences and any copyleft findings
   above with a compatibility decision.
3. Generate a full notices file and ship it in the portable zip
   (`licenses/RUST-CRATES-NOTICES` or similar) via
   `tools/package-windows.sh`; add the libmpv/FFmpeg build config +
   licence texts to `licenses/` at the same time.
4. Update this file's audit-state paragraph with the date and tool
   versions used. Until step 4 happens, the honest claim is:
   "shipped DLL/font notices included; crate audit in progress."
