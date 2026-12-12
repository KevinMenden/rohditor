# ADR 0001: Plugins as sandboxed WebAssembly components

- Status: accepted (Kevin, 2026-12-12)
- Issues: #365 (this record), epic #364, follow-ups #366 to #381 and #395

## Context

Rohditor should stay a focused RAW developer while other people can extend it: image
processing, export formats, commands, presets and models. The high-value extension points in a
photo editor are pixels, encoders, presets and recipe edits, not UI panels.

Until now `AGENTS.md` said "No pluggable-pipeline abstraction until a real second frontend needs
one". A plugin system is a pluggable pipeline, so adopting one needs that rule revised, and the
boundary has to keep the existing layering: lower crates stay pure, nothing below the app
runtime depends on it, and the UI stays replaceable.

Rohditor ships on Linux, macOS (Apple Silicon) and Windows (x86_64), and the workspace sets
`unsafe_code = "forbid"`.

## Decision

A **Plugin** is a WebAssembly component built for `wasm32-wasip2` and run inside Rohditor by
Wasmtime. The host and plugins talk through versioned WIT contracts under `wit/`; the guest side
is generated with `wit-bindgen`, the host side by Wasmtime. Each plugin ships a
`rohditor-plugin.toml` **Plugin manifest** that names the API version it targets, and the
**Plugin host** picks the matching binding at load time, so older plugins keep loading across
app releases.

### Pixel adjustments run on the CPU, in tiles

- A pixel adjustment runs on the CPU over host-managed tiles of the **Working space** frame
  (linear Rec.2020/D65 `f32`, unbounded: values may be below 0 or above 1). It never receives the
  whole frame: a 24 to 45 MP float frame would be copied twice across the Canonical ABI and can
  exhaust 32-bit Wasm memory.
- Each adjustment declares the halo `margin` it needs; the host pads tiles, dispatches them in
  parallel over a pool of Wasmtime stores, checks returned lengths and rejects `NaN` and `Inf`.
- v0.1 has one **Plugin stage**, `rendered`: after the per-pixel global and local adjustments
  (including base rendering) and before **Presence** and **Effects**. The **Fallback** routing must
  account for active plugins, so a GPU export never silently drops one.
- Timeouts use Wasmtime epoch interruption, memory is capped per call with a `ResourceLimiter`,
  and user cancellation stops dispatch without disabling the plugin. A trap, timeout, out of
  memory or invalid output disables that plugin for the session with a non-fatal warning.

### Sandbox and UI

- Plugins have no custom GPUI panels and, by default, no filesystem, network, clock or
  randomness access. UI controls are declared as data in the manifest and the host draws them
  with its native widgets, so they keep reset, undo, **Comparison**, presets and copy/paste.
- Extra access comes only through a **Capability** declared in the manifest. v0.1 accepts only
  `bundle-read`: read-only access to the plugin's own folder.

### Layering

- The plugin host is a new building-block crate, `crates/plugin` (`rohditor-plugin`). It does not
  depend on `rohditor-core`, `rohditor-gpu`, `rohditor-engine`, `rohditor-app-dirs` or any UI
  toolkit.
- `rohditor-engine` and `rohditor-plugin` never depend on `rohditor-app-dirs`. The apps
  (`apps/desktop`, `apps/cli`) resolve `<data dir>/plugins` and `<cache dir>/plugins` and pass the
  paths in explicitly, as they do for every other directory.
- The SDK (`rohditor-plugin-sdk`) and guest plugins stay outside the host workspace members (for
  example under `sdk/`), with their own `wasm32-wasip2` CI.

### Open check: `unsafe_code = "forbid"`

`wasmtime::component::bindgen!` derives `unsafe trait`s (`ComponentType`, `Lift`, `Lower`) on WIT
records and variants, and `Component::deserialize` of precompiled blobs is `unsafe`. The host must
never deserialize precompiled blobs; it uses Wasmtime's disk compilation cache instead. The Phase 0
spike (#366) verifies the cleanest way to keep the lint: typed functions over primitive tuples or
dynamic `Val`s, or `bindgen!` confined to a tiny generated-bindings crate. If none works, the spike
reports it and this record is revisited before Phase 1.

### Licensing

- `wit/`, `rohditor-plugin-sdk` and the plugin template are dual-licensed `MIT OR Apache-2.0`, so
  plugin authors can use them as openly as possible (Kevin, 2026-12-12).
- No GPL plugin exception is adopted for now (Kevin, 2026-12-12). A GPLv3 additional permission
  (section 7) can only be granted by the copyright holders for their own code, and parts of
  Rohditor were built with reference to other GPL projects, so an exception could not cleanly
  cover the whole program. `LICENSE` stays plain `GPL-3.0-or-later`. Whether a non-GPL plugin that
  only uses the permissive SDK and WIT is fine is left to its author and not promised by the
  project; revisit with licensing expertise if it becomes a real need. #380 documents this for
  authors.

## Extension principles

v0.1 builds only pixel adjustments, but the contract is shaped so more can be added without
breaking published plugins or shared **Sidecars**:

1. **Plugins never ship UI code.** The host renders a declarative widget set that grows over time.
2. **The Wasm CPU code is always the reference implementation.** A faster path, such as an
   optional WGSL twin, must match it within a stated tolerance.
3. **Capabilities are declared and consented to.** The manifest lists them, the user accepts them
   at install time, and the default is none.
4. **The plugin API is a stable facade.** Plugins never see `EditRecipe` JSON or internal crate
   types; commands edit photos through a versioned set of named parameters.
5. **New features arrive as new host imports, new worlds or optional exports**, so a plugin built
   against an older 0.x contract keeps loading.

A plugin can make several **Plugin contributions** through manifest tables (`[[adjustment]]`,
`[[command]]`, `[[export]]`, `[[presets]]`, `[[models]]`), each with its own `id`. Pixel
adjustments come first (Phases 0 to 2); commands, export formats, preset packs and model packs
follow in Phase 3.

## Reserved, not planned

Each item gets its own issue when it is picked up.

| Item | What it adds |
| --- | --- |
| `scene-linear` stage | Adjustments before base rendering (tone mappers, film emulation) |
| `display` stage | Post-crop effects (grain, borders, vignettes) in output coordinates |
| Optional WGSL twin | GPU preview for an adjustment; needs its own trust rule, since a GPU hang cannot be time-limited like Wasm |
| `prepare` phase | `prepare(proxy, params) -> state` run once before the tiles, for whole-image algorithms |
| Masks on plugin adjustments | A plugin adjustment inside a **Mask layer**; the host mixes by the layer mask |
| `mask-provider` contribution | A plugin returns a raster mask |
| `import` contribution | File bytes in, mosaic or RGB plus metadata out |
| `metadata` contribution | Metadata readers, tagging and export, behind catalog capabilities |
| `run-model` host import | Wasm code runs an installed model through the host's ONNX Runtime |

## Alternatives considered

| Option | Why not |
| --- | --- |
| Rust dynamic library (`libloading`) | No stable Rust ABI, needs `unsafe` (against `unsafe_code = "forbid"`), and a plugin crash kills the app |
| Embedded script (Lua, Rhai) | Too slow for per-pixel loops; maybe later for automation only |
| Separate process (IPC) | Copying float frames across processes is costly, and process lifecycles add complexity |

## Consequences

- Plugins are sandboxed and portable: one `.wasm` runs on every platform, and a fault cannot
  crash the app.
- Plugin pixel code is CPU-only and slower than native SIMD; the Phase 0 spike (#366) measures
  whether CPU-routed previews stay interactive with one, three and five stacked plugins, and is a
  go/no-go gate.
- Wasmtime adds build time and binary size, which #366 also measures.
- `EditRecipe` will store ordered, version-pinned plugin entries (#371), so the recipe schema and
  **Sidecars** gain a plugin section.
