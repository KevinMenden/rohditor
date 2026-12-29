<p align="center"><img src="assets/app-icons/violet.svg" width="128" alt="Rohditor"></p>

<h1 align="center">Rohditor</h1>

<p align="center"><strong>A fast, modern RAW photo editor that stays out of your way.</strong></p>

<p align="center">
  <a href="https://github.com/KevinMenden/rohditor/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/KevinMenden/rohditor/ci.yml?branch=main&label=CI&style=flat-square&labelColor=100f1a" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-9d8cff?style=flat-square&labelColor=100f1a" alt="License: GPL-3.0-or-later"></a>
  <a href="rust-toolchain.toml"><img src="https://img.shields.io/badge/Rust-2024_edition-ffb86b?logo=rust&logoColor=white&style=flat-square&labelColor=100f1a" alt="Rust 2024 edition"></a>
  <img src="https://img.shields.io/badge/platform-Linux_%C2%B7_macOS_%C2%B7_Windows-7c5cff?style=flat-square&labelColor=100f1a" alt="Platform: Linux, macOS, Windows">
  <a href="https://www.gpui.rs"><img src="https://img.shields.io/badge/built_with-GPUI-ff5fa2?style=flat-square&labelColor=100f1a" alt="Built with GPUI"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="https://kevinmenden.github.io/rohditor/">User guide</a> ·
  <a href="#supported-cameras">Supported cameras</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#development">Development</a>
</p>

Rohditor is a RAW photo editor for people who want a calm, fast tool. Inspired by [Zed](https://zed.dev), it brings the low-chrome craft of a modern code editor to RAW photography.

- **Native, not a web view.** The app is Rust and [GPUI](https://www.gpui.rs), with no Electron and no browser engine. The preview runs on the GPU, so sliders stay immediate.
- **A developed look, not just sliders.** Every RAW is developed from the sensor up: highlight reconstruction, demosaicing, lens corrections and camera color profiles, with the camera's own look as the starting point.
- **AI masks that run on your machine.** Click to select the sky or a subject. You download the models once from Settings, and they run locally; your photos never leave your computer.
- **HDR export.** Gain-map HDR JPEG (ISO 21496-1 / Ultra HDR), next to JPEG, PNG and TIFF.
- **Non-destructive.** Your RAW is never touched. Edits are small, versioned recipes saved next to the photo.
- **A stack of reusable crates.** Decoding, color, the pipeline and a headless CLI are separate from the UI, so you can build on them.

<p align="center"><img src="assets/rohditor_general.png" alt="Rohditor editing a photo of a bee on pink asters, with the folder browser, filmstrip and develop panel" width="900"></p>

> [!NOTE]
> Rohditor is early and moving fast. The basics work well, many features are still missing, and nothing is stable yet.

## Features

- **Careful RAW development.** Highlight handling, AMaZE, RCD or Malvar-He-Cutler demosaicing (plus optional local neural demosaicing and AI upscaling), Lensfun lens corrections (distortion, vignetting, chromatic aberration) and camera color profiles (DCP).
- **Editing in a wide-gamut linear working space.** Exposure and tone sliders, parametric tone curve, white balance, HSL mixer, color grading wheels, noise reduction, defringe, capture sharpening, and geometry tools (crop, rotate/flip, straighten and perspective correction).
- **Local adjustments.** Linear and radial gradients, brush, luminance and color range masks, and click-to-select Sky and Subject AI masks (models download from Settings and run locally), each with its own set of adjustments.
- **Non-destructive by design.** Edits are saved as a recipe sidecar, with undo/redo, before/after comparison, copy and paste of settings, and presets.
- **Built for many photos.** Folder browser, albums, star ratings, color labels, filmstrip and batch export to JPEG, PNG, TIFF (8 or 16 bit), Display P3 and gain-map HDR JPEG (ISO 21496-1 / Ultra HDR).
- **Responsive.** The RAW is developed once and cached, so slider edits only re-run the adjustment stages on a preview-size image, on the GPU when one is available.
- **Modular and extensible.** The processing lives in reusable crates, separate from the UI, with a headless CLI using the same pipeline and sandboxed WebAssembly [plugins](docs/plugins/README.md) that add adjustments, commands and export formats.

<p align="center">
  <img src="assets/readme/masks.png" width="32%" alt="A radial gradient mask that brightens and warms red rock towers and their reflection, with its own sliders">
  <img src="assets/readme/grading.png" width="32%" alt="Color grading wheels for shadows, midtones and highlights on a sunset photo">
  <img src="assets/readme/library.png" width="32%" alt="The gallery with the folder tree, star ratings and color labels">
</p>

<p align="center"><img src="assets/readme/before-after.jpg" width="900" alt="A valley at low sun, split down the middle: the RAW as opened on the left, after editing on the right"></p>

<p align="center"><sub>Left: the RAW as opened. Right: after a few moves of the Exposure, Contrast, Highlights, Shadows and Clarity sliders.</sub></p>

https://github.com/user-attachments/assets/ee6f9e99-6461-4976-b5ea-7e50fc18d6bc

<p align="center"><sub>A quick look at Rohditor in action.</sub></p>

## Getting started

Download the latest build for your platform from [GitHub Releases](https://github.com/KevinMenden/rohditor/releases), or [build from source](#build-from-source) below. The [user guide](https://kevinmenden.github.io/rohditor/) shows how to use the app.

Every release lists the SHA-256 of each package in `SHA256SUMS`, and the packages carry a build
attestation from CI. To check a download, run `grep <file> SHA256SUMS | sha256sum -c` (on macOS, `shasum -a 256 -c`) and
`gh attestation verify <file> --repo KevinMenden/rohditor`.

### Linux

Rohditor runs on Wayland and X11. Release builds for x86_64 need glibc 2.39 or newer (Ubuntu 24.04,
Debian 13, Fedora 40 or later), `libxkbcommon-x11` and, for the file dialogs, a desktop portal
(`xdg-desktop-portal`). Most desktops have the last two.

The tarball is laid out like an install prefix. Extract it into `~/.local` (or `/usr/local`), which
puts the app on the desktop menu:

```console
mkdir -p ~/.local
tar -xzf rohditor-<version>-linux-x86_64.tar.gz -C ~/.local --strip-components=1
```

If Rohditor is not in the menu, `~/.local/bin` is not on your `PATH` yet. Many systems add it at the
next login once the folder exists.

To install a local build instead, run `./scripts/install-desktop.sh`.

### macOS

Rohditor runs on Apple Silicon Macs. Download the `.dmg` from a release (or build one with
`./scripts/package-macos.sh`). The app is not notarized, so macOS blocks it on first launch: open
System Settings → Privacy & Security and click "Open Anyway" (on macOS 14 and older, right-click
the app → Open also works), or run `xattr -dr com.apple.quarantine /Applications/Rohditor.app`.

### Windows

Rohditor runs on 64-bit Windows. Download the `.zip` from a release (or build one with
`./scripts/package-windows.sh` in Git Bash), extract the folder anywhere and run
`rohditor-desktop.exe`; keep the DLLs beside it. The app is not code-signed, so SmartScreen warns on
first launch: click "More info", then "Run anyway". The release build opens no console window, so
`--help` and error messages print nothing in a terminal; build with `cargo run -p rohditor-desktop`
(a debug build) when you need them.

### Build from source

You need a recent Rust toolchain (pinned in `rust-toolchain.toml`), CMake and a C++ compiler (for
libjxl, which writes the smart previews). On Debian/Ubuntu, install `cmake`, `g++`,
`libfontconfig-dev`, `libwayland-dev`, `libxcb1-dev`, `libxkbcommon-dev` and
`libxkbcommon-x11-dev`.

```console
cargo run --release -p rohditor-desktop                  # open the editor
cargo run --release -p rohditor-desktop -- ~/Photos      # open a RAW file or folder
```

`--processor auto|gpu|cpu` picks the preview renderer; `--help` lists the rest.

### Command line

```console
cargo run -p rohditor-cli -- inspect photo.ARW              # metadata
cargo run --release -p rohditor-cli -- develop photo.ARW out.png
cargo run --release -p rohditor-cli -- merge burst/*.ARW      # one DNG with less noise
cargo run --release -p rohditor-cli -- lut import film.cube    # then: develop --lut film
```

The CLI can also extract embedded previews, generate quality crops and verify decoding against LibRaw.

### AI agents (MCP)

AI agents can look at and edit your photos through Rohditor's
[MCP](https://modelcontextprotocol.io) server. The user guide shows how to
[connect an agent](https://kevinmenden.github.io/rohditor/agents/mcp-server.html), or how to chat
with one in the app's [Agent panel](https://kevinmenden.github.io/rohditor/agents/agent-panel.html).

## Supported cameras

Rohditor develops RAW files from Sony (ARW), Canon (CR2, CR3), Nikon (NEF) and Panasonic (RW2) cameras, and Adobe DNG files. The user guide lists the [formats and their limits](https://kevinmenden.github.io/rohditor/reference/supported-cameras.html). How each format was checked is in [crates/raw/QUALIFICATION.md](crates/raw/QUALIFICATION.md).

## How it works

Opening a RAW shows the embedded JPEG immediately, then replaces it with a developed preview. The expensive sensor stages run once at full resolution and are cached in layers, so an edit only re-runs what it invalidates.

<p align="center"><img src="assets/readme/pipeline.svg" width="900" alt="The pipeline: Decode, Highlights + demosaic, Optics, White balance + color profile, Edit adjustments, Output. The first four stages run once at full resolution and are cached as the Base; each edit re-runs only the last two, at preview size, on the GPU when available."></p>

The full stage-by-stage diagram is in [docs/pipeline.md](docs/pipeline.md); terms are defined in [GLOSSARY.md](GLOSSARY.md).

## Project layout

Each layer depends only on the ones below it, so a frontend can enter the stack at any level.

<p align="center"><img src="assets/readme/layers.svg" width="900" alt="Four layers, top to bottom: Apps (apps/desktop, apps/cli, app-dirs), App runtime (engine), Default pipeline (core, gpu), Building blocks (raw, image, demosaic, highlight, optics, color, camera-profile, edit, mask, detail, look, gainmap, catalog, neural, plugin)."></p>

## Development

```console
cargo build --workspace
./scripts/check.sh                                       # format, lint, tests, layering rules
cargo bench -p rohditor-core --bench pipeline_stages
```

The private camera corpus is not checked in. Opt-in validation against it:

```console
cargo test --release --workspace --tests -- --ignored --nocapture
cargo test --release -p rohditor-gpu -- --ignored --nocapture
```

Contributor and agent guidelines live in [AGENTS.md](AGENTS.md).

## Acknowledgments

Rohditor builds on the work of the open-source photography and Rust communities. In particular, its AMaZE and RCD demosaicing implementations are ported from [RawTherapee](https://github.com/RawTherapee/RawTherapee) and [darktable](https://github.com/darktable-org/darktable), RAW decoding uses [rawler](https://github.com/dnglab/dnglab), lens corrections use [Lensfun](https://lensfun.github.io/) via [lensfun-rs](https://github.com/vdavid/lensfun-rs), and the UI is built with [GPUI](https://www.gpui.rs). Full attribution and license details are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## License

Rohditor is licensed under the GNU General Public License, version 3 or (at your option) any later version. See [LICENSE](LICENSE).

The phone app (`apps/ios` and `apps/mobile`) and the crates it shares with the desktop app are licensed under the Mozilla Public License 2.0 instead. See [LICENSE-MPL-2.0](LICENSE-MPL-2.0). Each of these directories has its own `LICENSE` file that says so: `camera-profile`, `cloud`, `color`, `core`, `detail`, `edit`, `image`, `lut`, `mask`, `neural`, `phone`, `plugin`, `retouch`, `sidecar` and `smartpreview` in `crates/`. The desktop app and the command line combine them with GPL code, so those programs as a whole are under the GPL.

The plugin interface (`wit/`) and the plugin SDK (`sdk/`) are licensed under MIT or Apache 2.0. See [Compatibility and licensing](docs/plugins/compatibility-and-licensing.md) for plugin authors.

Contributions are licensed under the license of the directory they change.
