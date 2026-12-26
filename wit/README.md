# Rohditor Plugin WIT Contract (`v0.1`)

This directory defines the WebAssembly Interface Types (WIT) contract between the Rohditor **Plugin host** and sandboxed `wasm32-wasip2` **Plugins** (`rohditor-plugin.wit`, `package rohditor:plugin@0.1.0;`).

New to plugins? Start with [Write your first plugin](../docs/plugins/README.md).

See [ADR 0001](../docs/decisions/0001-plugin-architecture.md) for the overall architecture and [GLOSSARY.md](../GLOSSARY.md) for canonical project terms.

---

## 1. Worlds and Plugin Contributions

`rohditor:plugin@0.1.0` separates shared types (`interface types`) and host imports (`interface host`) from each **Plugin contribution** kind's `world`:

- `world adjustment` (v0.1): pixel adjustments declared via `[[adjustment]]` tables in the **Plugin manifest** (`rohditor-plugin.toml`).
- `world export-format` (v0.1): file formats for the finished image, declared via `[[export]]` tables (see [Export Formats](#7-export-formats)).
- `world command` (v0.1): commands that change a photo's settings, declared via `[[command]]` tables (see [Commands](#8-commands)).

A component that provides several kinds exports the function of each. New worlds are added alongside them while sharing `types` and `host`, so adding a new plugin kind never bumps or breaks existing plugins.

One component can provide several `[[adjustment]]` contributions. On every call to `process-tile`, the host passes the manifest contribution's `id` as `contribution` so the component can dispatch to the right implementation.

---

## 2. Plugin Stages

Every `[[adjustment]]` table in `rohditor-plugin.toml` must declare a `stage`:

| Stage | Status in v0.1 | Position in pipeline |
| --- | --- | --- |
| `rendered` | **Supported** | On the **Developed frame** (before orientation, **Keystone**, **Straighten**, crop, and export resize), after per-pixel global and **Local adjustments** (exposure, local white balance, base rendering, Light tone, tone curve, RGB channel curves, saturation/vibrance and HSL or black and white, color grading, **LUT**) and before **Presence** (texture, clarity, dehaze) and **Effects** (post-crop vignette and film grain). |
| `scene-linear` | **Reserved** | Before base rendering on **Scene-linear** **Working space** pixels. Rejected at load time until implemented. |
| `display` | **Reserved** | Post-crop effects in output coordinates. Rejected at load time until implemented. |

Any `stage` other than `rendered` (whether reserved or unknown) is rejected during manifest validation.

---

## 3. Pixel Format and Renditions

### Working Space Pixel Format

All pixels passed into and returned from `process-tile` are in Rohditor's **Working space**:

- Color space: linear Rec.2020/D65 (`Y = 0.2627 * R + 0.6780 * G + 0.0593 * B`).
- Encoding: `f32`, 3 interleaved floats `(R, G, B)` per pixel, row-major.
- **Unbounded domain**: values are not clamped to `[0.0, 1.0]`.
  - Inputs may contain **negative** samples (wide-gamut colors outside the Rec.2020 triangle or resampling overshoot). Plugins must guard operations such as `sqrt`, `powf`, `log`, and divisions so negative or zero values never produce `NaN` or `±Inf`.
  - Inputs may contain values **`> 1.0`** (in the `Neutral` rendering profile or in the Extended HDR rendition). Plugins must not hard-clamp outputs to `[0.0, 1.0]` unless clipping is explicitly part of the effect.

### SDR vs. Extended (HDR) Renditions

At the `rendered` **Plugin stage**, base rendering has already run:

- **SDR rendition** (interactive **Preview**, SDR **Export**, and the SDR base of HDR gain-map exports): under `Standard` and `Matched` rendering profiles, values are tone-mapped linear with diffuse white at `1.0`, middle gray near `0.18` (in `Standard`), and a soft highlight shoulder approaching `1.0`. Under `Neutral`, base rendering is the identity, so values can exceed `1.0`.
- **Extended (HDR) rendition** (the second full-resolution render performed during HDR gain-map export): identical to the SDR rendition up to `HDR_SHOULDER_KNEE` (`0.5` linear, ~1.5 stops above middle gray). Above `0.5`, the base rendering shoulder rises smoothly toward a linear `headroom >= 1.0` (e.g., `8.0` for 3 stops) and Light tone continues smoothly above `1.0`.

**Dual-rendition invariant**: when exporting an HDR gain map, every active `rendered` plugin runs in **both** the SDR and Extended renditions with the exact same `params`. `tile` intentionally carries no rendition flag: well-behaved adjustments produce identical output below `0.5` in both renditions (keeping the gain map `1×` in shadows and midtones, matching Rohditor's built-in **Presence** stage) while handling values above `1.0` smoothly without clamping.

### Host Output Validation

The `list<f32>` returned from `process-tile` must satisfy:

1. Exact length `input.width * input.height * 3`.
2. Every `f32` sample is finite (`v.is_finite()` — no `NaN`, `+Inf`, or `-Inf`).

Any length mismatch or non-finite sample is treated as a plugin fault (see [Fault Isolation](#fault-isolation-and-cancellation)).

---

## 4. Tile and Halo (`margin`) Geometry

The **Plugin host** partitions the `(full-width, full-height)` frame into non-overlapping core tiles (default core size `256 × 256` pixels; edge tiles may be smaller, down to `1 × 1`), satisfying:

- `width >= 1`, `height >= 1`
- `x + width <= full-width`, `y + height <= full-height`

Each `[[adjustment]]` declares a non-negative `margin` in `rohditor-plugin.toml` (`0` if omitted), subject to the host limit:

- **`MAX_TILE_MARGIN = 64` pixels** (`0..=64` in v0.1). Manifests declaring `margin > 64` are rejected at load time. Algorithms requiring wider neighborhoods belong to a future whole-image `prepare` phase rather than huge per-tile halos.

### Symmetric Clamp-to-Edge Padding

`input.pixels` always has padded dimensions:

```text
padded_width  = width  + 2 * margin
padded_height = height + 2 * margin
```

This holds uniformly for every tile, including tiles touching frame borders and frames smaller than `margin`. Each padded pixel `(px, py)` for `0 <= px < padded_width` and `0 <= py < padded_height` samples source frame coordinate:

```text
src_x = clamp(x as i64 + px as i64 - margin as i64, 0, full_width as i64 - 1)
src_y = clamp(y as i64 + py as i64 - margin as i64, 0, full_height as i64 - 1)
```

Core pixel `(cx, cy)` (`0 <= cx < width`, `0 <= cy < height`) sits at `(cx + margin, cy + margin)` in `input.pixels`, starting at float offset `((cy + margin) * padded_width + (cx + margin)) * 3`.

### Core-Only Output

`process-tile` returns **only the core pixels** (`width * height * 3` floats, row-major), never the padded halo. Output pixel `(cx, cy)` corresponds to padded input pixel `(cx + margin, cy + margin)` and frame pixel `(x + cx, y + cy)`.

Returning core-only pixels avoids wasted computation in discarded border samples and eliminates copying redundant halo bytes back across the Canonical ABI.

### Parallel Execution and Purity

The host dispatches tiles across a bounded pool of Wasmtime `Store` instances in parallel and in arbitrary order. `process-tile` must be a pure, deterministic function of `(contribution, input, params)` and any immutable bundled assets loaded via `read-asset`. Plugins must not accumulate mutable per-tile or per-frame state across calls (caching immutable parsed assets in linear memory across tiles on the same `Store` instance is encouraged).

---

## 5. Spatial Resolution Independence

Fitted **Previews** render at an area-reduced size (typically `2560` px on the long edge, or smaller during interactive dragging of stacked plugins), while 1:1 inspection and **Export** render at the full **Developed frame** size (and resized exports may occur downstream, after crop).

- **Neighborhood radii**: scale spatial radii as a fraction of the current frame's long edge (`long_edge = full_width.max(full_height) as f32`), matching Rohditor's **Presence** stage:
  - `ideal_radius = radius_fraction * long_edge`
  - Clamp the working kernel radius to `<= input.margin as f32` so it never reads outside the provided halo.
  - When `ideal_radius < 1.0` on small previews, attenuate the adjustment strength smoothly rather than silently dropping the effect.
- **Position-dependent math**: compute normalized frame coordinates `u = (x + cx + 0.5) / full_width as f32`, `v = (y + cy + 0.5) / full_height as f32`. Note that `rendered` runs on the unoriented, uncropped **Developed frame**; effects anchored to the cropped output frame belong to the reserved `display` stage.

---

## 6. Parameters

The host passes every parameter declared for the contribution in `rohditor-plugin.toml` (in manifest declaration order, using each parameter's declared default if absent from the recipe). Before calling the plugin, the host validates that numeric values are finite and within manifest bounds and that choice indices are within range.

Guest plugins should look up parameters by `id` rather than positional index and ignore any unrecognized parameter IDs.

---

## 7. Export Formats

An `[[export]]` table offers one file format next to the built-in ones:

```toml
[[export]]
id = "webp"
label = "WebP (lossless)"
extensions = ["webp"] # the first is used for new files
bit_depths = [8]      # 8, 16 or both; the first is the default

[[export.param]]      # the same controls as an adjustment's
id = "smaller"
label = "Smaller file"
kind = "toggle"
default = true
```

`encode(contribution, input, metadata, params)` gets the finished image and returns the bytes of the whole file:

- **Samples**: interleaved RGB, row-major and without padding, `rgb8` or `rgb16` as the user chose from `bit_depths`, already encoded with the transfer function of `color-space`. Color space, size and output sharpening are done.
- **Metadata**: `icc-profile` always describes the samples. `exif` (a TIFF structure) and `xmp` (a packet) are present only when the user's export settings allow them. Embed what the format can carry.
- **Extensions**: those of RAW files and of sidecars (`rohdit`, `xmp`) are rejected at load time, so an export cannot replace a photo or its edits.
- **Parameters**: as in [Parameters](#6-parameters).
- **Files**: the plugin never sees the destination. The host writes the returned bytes to a temporary file and renames it when it is complete, so a failure or cancellation leaves no partial file.
- **`err(message)`**: the photo cannot be written in this format, for example because it is too large. That export fails with the message and the plugin **stays enabled**, unlike an `err` from `process-tile`. An empty file counts as `err`.
- **Limits**: each call gets a fresh instance. Its time and memory limits grow with the image: 60 s plus 2 s per MiB of samples, and 256 MiB plus 4 times the samples, up to the 4 GiB a 32-bit component can address. Exceeding them is a plugin fault.

---

## 8. Commands

A `[[command]]` table adds an entry to the command palette and to `rohditor-cli command`:

```toml
[[command]]
id = "midtones"
label = "Expose for the midtones"
```

`run(contribution, input)` looks at one photo and returns the settings to change. It never changes pixels:

- **One photo per call**: a command that runs on several photos is called once for each, with a fresh instance.
- **Settings**: `input.settings` has every number of the photo's edit under its stable name, with its value, default and range. [named-parameters.md](named-parameters.md) lists them with their units. Look them up by name and ignore names you do not know: new ones are added over time.
- **Picture**: `input.pixels` is a small copy of the whole photo, at most 1024 px on the long edge, upright and without the edit's crop. It is **Scene-linear** in the [Working space](#working-space-pixel-format), with the edit's white balance and RAW settings but without exposure or any later setting. Measurements on it therefore do not depend on exposure or later settings. They do depend on the white balance and RAW settings, so a command that changes one of those must work out the new value from the current one in `input.settings`, or it drifts on every run.
- **Changes**: settings that are not returned stay as they are, and an empty list changes nothing. Values outside a setting's range are moved into it. An unknown name or a value that is not finite refuses the whole answer, so a photo never gets a part of it. The rest is one undo step in the app.
- **`err(message)`**: the command cannot do anything with this photo, for example because it is black. The user sees the message, nothing changes and the plugin **stays enabled**.
- **Limits**: 30 s and 256 MiB for each call. Exceeding them is a plugin fault. Commands run in the background and the user can cancel them.

Commands have no controls of their own yet, and cannot set masks, curves, crops or the parameters of plugin adjustments.

---

## 9. Host Imports, WASI Sandbox Policy, and Fault Isolation

### `host` Interface

- `host.log(level, message)`: forwards rare diagnostic messages to the host's log stream. Do not call it per pixel or per tile; the host may truncate or rate-limit messages.
- `host.read-asset(name) -> result<list<u8>, string>`: reads a file from the plugin's own bundle directory.
  - **Capability gate**: requires `capabilities = ["bundle-read"]` in `rohditor-plugin.toml`. Without `bundle-read`, `read-asset` returns `err(...)` (it does not trap).
  - **Path safety**: `name` must be a relative UTF-8 path using `/` separators. The host rejects empty paths, leading `/` or `\`, backslashes, Windows drive prefixes, `.` and `..` components, NUL bytes, and any symlink anywhere along the path (using canonical boundary checks inside the plugin's folder).
  - **Size limit**: each asset read is capped (default **16 MiB**, `16 * 1024 * 1024` bytes). Cache parsed asset data (e.g., LUT tables) inside component memory across `process-tile` calls rather than re-reading on every tile.

### Unused WASI Imports and Sandbox Policy

Standard `wasm32-wasip2` toolchains (Rust `std`, `wasi-sdk`, TinyGo, etc.) emit imports for WASI interfaces (`wasi:io/*`, `wasi:cli/*`, `wasi:clocks/*`, `wasi:random/*`, `wasi:filesystem/*`) even when user code never calls them. Requiring import-free components would prevent using standard `cargo build --target wasm32-wasip2` or non-Rust toolchains.

Therefore, Rohditor uses **strict load-time import validation combined with trap stubs for unused `wasi:*` imports**:

1. **Load-time import validation**: before linking a component, the **Plugin host** inspects every import declared by the `.wasm` component. Each import must either match a host interface provided for the plugin's declared `api_version` and world (in v0.1: `host`, `types`, `export-types` and `command-types` of `rohditor:plugin@0.1.0`) or belong to the `wasi:*` namespace. Any unrecognized import (including an unsupported `rohditor:plugin/*` version or third-party host interface) causes a non-fatal load failure with a diagnostic message.
2. **Trap stubs for `wasi:*`**: all `wasi:*` imports are satisfied using trap stubs (`Linker::define_unknown_imports_as_traps` scoped strictly to validated `wasi:*` imports), granting **zero** filesystem, network, clock, randomness, environment, or stdio capabilities. Import-free components (those with no `wasi:*` imports) also load cleanly.
3. **Runtime behavior & author guidance**: if a plugin actually invokes any WASI-backed operation at runtime — including `std::time`, `std::fs`, `std::env`, `println!`/`eprintln!`, or `std::collections::HashMap` (whose default `RandomState` seeds from `wasi:random`) — the stub traps immediately and disables the plugin for the session. Use `BTreeMap` (or a deterministic hasher), `host.log`, and `host.read-asset` instead.

### Fault Isolation and Cancellation

- **Limits**: calls run under Wasmtime epoch-based timeouts and per-instance `ResourceLimiter` memory caps.
- **User cancellation**: cancels pending tiles and bumps the epoch to stop in-flight calls cleanly. Cancellation returns a cancelled status and **keeps the plugin enabled**.
- **Plugin faults**: any Wasm trap (including hitting a `wasi:*` trap stub), timeout, out-of-memory error, `err(message)` return from `process-tile`, wrong output length, or non-finite pixel sample (`NaN`/`±Inf`) aborts the render and **disables the plugin for the current session** with a non-fatal diagnostic warning.

---

## 10. API Versioning and Compatibility Policy

Each `rohditor-plugin.toml` declares `api_version = "<major>.<minor>"` (in v0.1: `api_version = "0.1"`), selecting the `rohditor:plugin@<major>.<minor>.0` WIT contract family. `api_version` is independent of the plugin's own `version` and Rohditor's recipe schema version.

### Version Window

- **Pre-1.0 (`0.x`)**: the WIT contract may introduce breaking changes across minor versions (`0.1`, `0.2`, ...). The host ships bindings for and supports only the **current** and the **immediately previous** minor version. For example, once `0.2` is introduced, both `0.1` and `0.2` plugins load; once `0.3` is introduced, `0.1` is dropped with a clear load-time diagnostic asking to update the plugin.
- **From `1.0` onward**: long-term backwards compatibility is promised within a major version (`1.x`), and breaking changes require bumping `<major>`.
- **Unsupported versions**: a plugin targeting an unsupported `api_version` fails cleanly at load time without crashing startup, reporting both the declared `api_version` and the host's supported range.

### How the Contract Evolves Without Unnecessary Breakage

1. **Additive `host` imports**: new functions in `interface host` can be offered by newer hosts to components built against an older minor contract. New plugins requiring the new import bump `api_version` minor so older hosts reject them cleanly at load time.
2. **Separate worlds per kind**: adding a world, as `world export-format` and `world command` were, shares `types` and `host` without disturbing `world adjustment`.
3. **Optional exports**: future lifecycle hooks — such as a whole-image `prepare(proxy, params) -> state` pass or `migrate-params(from-version, params)` for upgrading recipe parameters — are added as optional exports probed dynamically by the host; plugins that do not export them continue using default behavior.
4. **Extending `param-value`**: adding new variants (planned: `curve`, `color`, `point`, `region`, `asset`) requires a minor version bump (`0.1` -> `0.2` pre-1.0), while the host keeps the previous minor binding active during the compatibility window so existing plugins continue loading unchanged.

---

## 11. Licensing

The WIT definitions and documentation in `wit/` are dual-licensed under **MIT OR Apache-2.0** (see [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE)), as decided in [ADR 0001](../docs/decisions/0001-plugin-architecture.md).

The desktop app and the command line remain licensed under `GPL-3.0-or-later` as a whole, without a GPL plugin exception. The plugin host and the other crates shared with the phone app are MPL-2.0 (see the License section of the [main README](../README.md)). See [ADR 0001](../docs/decisions/0001-plugin-architecture.md) for details on third-party plugin licensing considerations.
