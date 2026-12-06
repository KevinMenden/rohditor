<!-- TODO(icon): the new app icon goes here, centered, ~128 px wide:
<p align="center"><img src="assets/icon.svg" width="128" alt="Rohditor"></p>
-->

# Rohditor

**A fast, non-destructive RAW photo editor for Linux, written in Rust.**

Rohditor develops RAW files from the sensor up: your original is never touched, and every edit is a small, versioned recipe stored next to the photo. A GPU-accelerated preview keeps sliders responsive, and a deterministic CPU pipeline gives the same result everywhere.

<!-- TODO(hero): main window with a finished edit, ~1600 px wide, saved as docs/images/hero.png:
<p align="center"><img src="docs/images/hero.png" alt="Rohditor editing a photo" width="900"></p>
-->

> **Status:** early and moving fast. The basics work well, many features are still missing, and nothing is stable yet. Wayland only for now.

## Features

- **Careful RAW development.** Highlight handling, AMaZE, RCD or Malvar-He-Cutler demosaicing, Lensfun lens corrections (distortion, vignetting, chromatic aberration) and camera color profiles (DCP).
- **Editing in a wide-gamut linear working space.** Exposure and tone sliders, parametric tone curve, white balance, HSL mixer, color grading wheels, noise reduction, defringe and capture sharpening.
- **Local adjustments.** Linear and radial gradients, brush, and luminance and color range masks, each with its own set of adjustments.
- **Non-destructive by design.** Edits are saved as a recipe sidecar, with undo/redo, before/after comparison, copy and paste of settings, and presets.
- **Built for many photos.** Folder browser, albums, filmstrip and batch export to JPEG, PNG and TIFF (8 or 16 bit).
- **Responsive.** The RAW is developed once and cached, so slider edits only re-run the adjustment stages on a preview-size image, on the GPU when one is available.
- **Modular.** The processing lives in reusable crates, separate from the UI. A headless CLI uses the same pipeline.

<!-- TODO(screenshots): a row of 2-3 shots (docs/images/*.png), e.g. masks, color grading, library:
<p align="center">
  <img src="docs/images/masks.png" width="32%" alt="Local adjustments with a brush mask">
  <img src="docs/images/grading.png" width="32%" alt="Color grading wheels">
  <img src="docs/images/library.png" width="32%" alt="Folder browser and filmstrip">
</p>
-->

<!-- TODO(video): 20-30 s clip or GIF of a full edit, uploaded via a GitHub issue/PR comment and the URL pasted on its own line here -->

## Getting started

You need a recent Rust toolchain (pinned in `rust-toolchain.toml`) and a Wayland session.

```console
cargo run --release -p rohditor-desktop                  # open the editor
cargo run --release -p rohditor-desktop -- ~/Photos      # open a RAW file or folder
```

`--processor auto|gpu|cpu` picks the preview renderer; `--help` lists the rest.

### Command line

```console
cargo run -p rohditor-cli -- inspect photo.ARW              # metadata
cargo run --release -p rohditor-cli -- develop photo.ARW out.png
```

The CLI can also extract embedded previews, generate quality crops and verify decoding against LibRaw.

## How it works

Opening a RAW shows the embedded JPEG immediately, then replaces it with a developed preview. The expensive sensor stages run once at full resolution and are cached in layers, so an edit only re-runs what it invalidates.

```mermaid
flowchart LR
    A["Decode<br/>RAW mosaic"] --> B["Highlights<br/>+ demosaic"]
    B --> C["Optics<br/>corrections"]
    C --> D["White balance<br/>+ color profile"]
    D --> E["Edit<br/>adjustments"]
    E --> F["Output<br/>sRGB"]
```

The full stage-by-stage diagram is in [docs/pipeline.md](docs/pipeline.md); terms are defined in [GLOSSARY.md](GLOSSARY.md).

## Project layout

Each layer depends only on the ones below it, so a frontend can enter the stack at any level.

| Layer | Crates | Role |
|---|---|---|
| Building blocks | `raw`, `demosaic`, `highlight`, `optics`, `color`, `edit`, `mask`, `detail`, `gpu`, … | Algorithms and data types |
| Default pipeline | `core` | CPU pipeline and recipe-level editing math |
| App runtime | `engine` | Workers, caches, undo, sidecars, settings; toolkit-free |
| Apps | `apps/desktop`, `apps/cli` | GPUI desktop editor and headless CLI |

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

## License

Rohditor is licensed under the GNU General Public License, version 3 or (at your option) any later version. See [LICENSE](LICENSE). Third-party notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
