# Project guidelines

Read [GLOSSARY.md](GLOSSARY.md) first: the glossary of project terms (image states, pipeline stages,
recipe, masks, profiles, CPU/GPU). Use its canonical terms in code, comments, docs, issues and PRs,
and update it in the same PR when you introduce or change a concept.

Focus on good maintainabiliy when writing code. Create crates or modules where suitable. 
Make modules if that's a good fit. Split files where they get too long.
Write multiple functions where it makes sense to split up a bigger one.
Make things modular where this can benefit in the long term.
Add comments in the code where it could be helpful.

The goal of this project is to slowly and deliberately create a nice RAW-editor. It will stay focused on the basic functionality at first, but the plan is to build it out with a lot of features. Therefore, we need to think about code structure when adding things.
Keep things modular, so they are understandable when regarding on their own: create crates where plausible, create extra files where there is clearly bundled functionality, create folders/subfolder where apprpriate. Create abstractions where it makes sense. The goal is to make it easier to understand a specific part of the codebase, without having to look at the entire codebase, which will eventually be large.


## Architecture

A frontend can enter the stack at any level; each level only depends on the ones below it.

1. **Building blocks** (`crates/raw`, `image`, `demosaic`, `highlight`, `optics`, `color`,
   `camera-profile`, `edit`, `look`, `lightroom-preset`, `gainmap`, `merge`, `catalog`, `sidecar`, `smartpreview`, `cloud`, `plugin`, `gpu`): algorithms and data types. An app can compose
   its own pipeline from these.
2. **Default pipeline** (`crates/core`): `CpuPipeline`, the public stage functions, and
   recipe-level editing math that needs more than the recipe types (auto tone, white-balance
   picking, default recipes). `rohditor-gpu` adds GPU rendering plus the shared
   GPU-with-CPU-fallback export (`FallbackExporter`).
3. **App runtime** (`crates/engine`, `rohditor-engine`): what an interactive frontend needs on top
   of 1 and 2: render/export workers with preview scheduling (`coordinator/`), preview caches
   (`preview_cache/`), undo-aware edit sessions (`document.rs`), the per-document preview
   runtime with resident GPU frames and CPU fallback (`preview/`), toolkit-neutral zoom/pan
   (`view.rs`), background recipe saving (`persistence.rs`, over `rohditor-sidecar`), noticing
   sidecars that somebody else changed (`sidecar_watcher.rs`) and smart preview writing
   (`smart_previews/`), settings,
   session and camera-profile storage, and the catalog thumbnail worker. It is toolkit-free: frontends are woken through a plain callback (`WakeFn`), receive
   plain pixel buffers, inject their own wgpu device/adapter, and pass configuration directories
   in explicitly. The engine does not wrap or re-export the lower crates, and nothing below it
   may depend on it.
   `crates/mcp` (`rohditor-mcp`) sits beside the engine: the MCP server for AI agents, its tools
   written against the `PhotoHost` trait. The MCP SDK and its tokio runtime stay inside it.
   `crates/agent` (`rohditor-agent`) sits there too: the ACP client that starts the user's agent
   and holds its threads, woken through a callback like the engine. The ACP SDK stays inside it,
   and it depends on no other Rohditor crate.
   `crates/phone` (`rohditor-phone`) is what the phone app needs on top of 1 and 2: folders,
   thumbnails, the open photo with undo, sharing and cloud sync. It knows no
   UI and no app. Its feature `uniffi` exports it to Swift.
4. **Apps** (`apps/cli`, `apps/desktop`, `apps/ios`, `apps/mobile`): rendering, widgets, and toolkit glue only. The desktop
   app is built on GPUI from crates.io, pinned exactly (`=0.3.0`); its wgpu renderer
   (`gpui_renderer_wgpu`, same version) is vendored in `apps/desktop/vendor` with local changes
   marked `ROHDITOR`, and it must not hold GPUI's wgpu instance or device strongly past GPUI's
   shutdown. A GPUI bump re-vendors the renderer and reads GPUI's `RELEASE_NOTES.md`.
   The **Phone app** exists twice. `apps/ios` is the one for the iPhone, in Swift and SwiftUI, with
   everything but its screens in the Swift package `RohditorKit` there; UniFFI connects it to
   `rohditor-phone`. `apps/mobile` is the older one in Flutter (Dart), which stays for Android and gets
   no new features; its Rust crate `rohditor-mobile` in `apps/mobile/rust` is a thin bridge from
   `rohditor-phone` to Dart through `flutter_rust_bridge`. Both use only crates without RawTherapee or darktable derived code, so never
   `raw`, `demosaic`, `highlight`, `optics`, `gpu` or `engine`. `rohditor-phone` uses `rohditor-core`
   without its default `raw` feature, which leaves those crates out.

Placement rules:
- Algorithms and editing math go in the lower crates, expressed as pure functions over
  `EditRecipe` (return the new recipe; the caller owns undo and revisions).
- Frontend-agnostic interactive behaviour (scheduling, caching, undo, persistence) goes in the
  app runtime, not in a UI.
- Only toolkit-specific code stays in `apps/*` (e.g. GPUI image upload in
  `apps/desktop/src/atlas_image.rs`). The per-platform config, data and cache directories are
  chosen by `crates/app-dirs`, which the apps share and the lower crates never depend on.
- Plugins are the one pluggable part of the pipeline, and only through the boundary in
  [docs/decisions/0001-plugin-architecture.md](docs/decisions/0001-plugin-architecture.md):
  sandboxed WebAssembly components behind versioned WIT contracts in `wit/`, run by the
  building-block crate `crates/plugin`, with no plugin UI code and no access beyond declared
  capabilities. `crates/plugin` follows the building-block rules (no dependency on `core`, `gpu`,
  `engine`, `app-dirs` or a UI toolkit), and the apps pass plugin directories in explicitly. Add
  no other pluggable-pipeline abstraction until a real second frontend needs one.

`scripts/check.sh` enforces the dependency direction (lower crates never depend on `core`, `gpu`,
`engine` or an app; `rohditor-engine` never depends on an app and has no `pub use rohditor_*`
re-exports; `rohditor-mcp` depends on no app and no crate below the apps depends on it;
`rohditor-agent` depends on no other workspace crate; no crate
under `crates/` depends on `gpui` or another UI toolkit; `rohditor-cli` never depends on
`rohditor-desktop`; `rohditor-phone` and `rohditor-mobile` depend on no other app and none of the
crates they must leave out).

## Picking up work (issue labels)

Open issues carry labels that say whether an agent or person may start on them. This is the whole
work queue; there is no separate tracking issue.

- `ready`: scoped, unblocked, fits one PR. Only pick issues with this label.
- `in-progress`: someone has claimed it. Never pick an issue that has it.
- `blocked`: waiting on hardware (RX 9070 XT), a private corpus, model weights, or another
  issue. The reason is in a comment.
- `needs-decision`: Kevin has to decide something first. The question is in a comment.
- `p1`, `p2`, `p3`: order among `ready` issues. Take `p1` before `p2` before `p3`, and the oldest
  first within a priority.
- `postponed`: Kevin deferred it on purpose. Never pick it, and never add `ready`, `p1`, `p2` or `p3`
  to it, even when its blockers are gone; only Kevin removes `postponed`.
- `goldkuh`: reserved for Goldkuh (iPhone work that needs a Mac). Only Goldkuh, or Goldkuh's own
  agents, pick these issues, even when they are `ready`. Scheduled runs and other agents never pick
  them, and they do not count toward the ready minimum of the triage run.

The current focus is the [Launch milestone](https://github.com/KevinMenden/rohditor/milestone/1):
the first public release. Its issues get `p1`; work outside it is at most `p2`. Agent support (epic
#466) is `p2`; the plugin system (epic #364) is `p3`.

Find the next issue with `label:ready -label:in-progress -label:postponed -label:goldkuh` (for example
`gh api -X GET repos/kevinmenden/rohditor/issues -f labels=ready -f state=open -f sort=created -f direction=asc`,
then skip any that also has `in-progress`, `postponed` or `goldkuh`, and take `p1` before `p2` before `p3`). Also skip epics and issues with an open PR or an existing branch named for the issue (`<N>-<slug>`, or the older `claude/<N>-<slug>`).

To claim an issue, add `in-progress` and leave a comment saying who is working on it, before you
start. When the PR merges (or you give up), remove `in-progress`; a PR that closes the issue does
the rest. Name the branch after the issue, starting with its number: `<N>-<short-slug>` (for example
`173-subject-sky-masks`). If you find an issue is not actually ready, remove `ready`, add `blocked` or
`needs-decision`, and explain why in a comment. A PR that only does part of an issue says "Part of
#N" and leaves the issue open.

## Rules

- The phone app (`apps/ios` and `apps/mobile`) and the crates it uses are MPL-2.0; the rest is GPL-3.0-or-later
  (see the License section of the README). Never copy, port or move GPL code (RawTherapee,
  darktable, or our own GPL crates) into an MPL-2.0 directory. A crate the phone app starts to use
  needs `license = "MPL-2.0"`, a `LICENSE` file like the others, a mention in the README, and the
  agreement of everyone who wrote it.
-  Lower layers must not depend on the desktop UI. We want to be able to essentialy replace the UI if we wish to do so, still using the processing functionalities
   of Rohditor
- Keep RAW data immutable. Represent edits as a validated, versioned recipe
- Preserve typed image states (sensor mosaic, linear RGB, display RGB), checked
  dimension/byte arithmetic, cancellation, and transactional output writes.
- Run `./scripts/check.sh` before handing off code. Use the ignored private and
  GPU suites when changing decoder, full-resolution, or GPU behavior:
  `cargo test --release --workspace --tests -- --ignored --nocapture` and
  `cargo test --release -p rohditor-gpu -- --ignored --nocapture`.
  Use `--release` for running the full tests, as debug is too slow.
  On a software Vulkan adapter (lavapipe), `check.sh` also runs the ignored `rohditor-gpu` tests
  except those named `private_*` (RAW corpus), `hardware_*` (timings, memory, or beyond
  lavapipe's precision) and `slow_*` (large CPU references); name new GPU tests accordingly.
- When changing the desktop UI, verify it visually with the `rohditor-ui-testing` skill
  (`.agents/skills/`): headless GPUI tests and a scripted driver that write screenshots, and a
  `--screenshot` flag for the real window. They are ignored by default (need a wgpu adapter):
  `cargo test --release -p rohditor-desktop -- --ignored`.
- For `#[gpui::test]`, test seeds and parking failures use the `gpui-test` skill; for benchmarks
  of GPUI code (`#[gpui::bench]`, frame timing, hangs) use `gpui-bench`. Both are copied from
  GPUI's repository into `.agents/skills/` (which `.claude/skills` links to).
- Benchmark image-processing changes on representative dimensions and add
  small asymmetric correctness tests. Keep UI rendering performance separate
  from image-processing performance.
- Don't bump the version in a PR; Kevin bumps it occasionally on its own. All crates share the
  single `[workspace.package] version` in the root `Cargo.toml` (never give a crate its own
  version).
- Keep the user guide (`docs/user-guide`, an mdBook) up to date: a PR that changes what users see or
  do (a new feature, a changed control, default, setting or shortcut) updates or adds its guide page
  in the same PR. An internal change does not. Start a new page from `src/_template.md`, list it in
  `src/SUMMARY.md`, keep it under about 300 words (split it rather than let it grow), and retake a
  screenshot that no longer matches the app (`screenshots.txt` says how). Check it with
  `mdbook build docs/user-guide && ./scripts/check-user-guide.py`.
- Apart from the user guide, don't create extra documentation unless you are asked to do so.
- Don't add "Generated with Claude Code" lines, `Co-Authored-By` trailers or session links to commit messages or PR descriptions.
- This is currently pre-release and not stable. We don't need to be backwards compatible in anyway. Breaking changes and API changes are okay and the better option.

- Think Before Coding
  Don't assume. Don't hide confusion. Surface tradeoffs.
  Before implementing:
  State your assumptions explicitly. If uncertain, ask.
  If multiple interpretations exist, present them - don't pick silently.
  If a simpler approach exists, say so. Push back when warranted.
  If something is unclear, stop. Name what's confusing. Ask.
- Simplicity First
  Minimum code that solves the problem. Nothing speculative.
      No features beyond what was asked.
      No abstractions for single-use code.
      No "flexibility" or "configurability" that wasn't requested.
      No error handling for impossible scenarios.
      If you write 200 lines and it could be 50, rewrite it.
  Ask yourself: "Would a senior engineer say this is overcomplicated?" If yes, simplify.
