# Rohditor glossary

The shared language of the codebase. Use these words in code, comments, docs, issues and PRs.
When a term here has a rejected synonym, use the canonical one. If you need a concept that is
missing or a definition is wrong, change this file in the same PR.

Spelling: write **color** in new code and docs (the codebase has both, and some public items
use "colour"). Do not rename existing items just for this.

## Image states

A pixel buffer has a typed state. Never pass one state where another is expected, and never
describe a buffer without saying which state it is in.

- **Raw frame**: the decoded sensor data plus metadata, immutable once decoded
  (`RawFrame`, `crates/raw`). _Avoid_: RAW image, raw buffer.
- **Mosaic**: one sample per photosite, laid out in the color-filter array (Bayer) pattern
  (`MosaicImage`, `crates/image`). The raw frame holds a `u16` mosaic; development works on a
  normalized `f32` one. _Avoid_: sensor image, CFA image.
- **Camera-native linear RGB**: demosaiced, scene-linear, in the camera's own primaries and
  not yet white balanced (`LinearRgbSpace::CameraNative`). _Avoid_: camera RGB, camera space.
- **Working space**: linear Rec.2020/D65. Every edit adjustment runs here
  (`LinearRgbSpace::Rec2020D65`, `crates/color`). _Avoid_: working color space, internal space.
- **Scene-linear**: values proportional to light, no transfer curve, not tied to a display.
  Camera-native and working-space images are scene-linear. _Avoid_: scene-referred, raw linear.
- **Display RGB**: output-ready, display-referred, encoded with a transfer function and a
  display color space such as sRGB or Display P3 (`DisplayRgbImage`). The base rendering turns
  scene-linear into display-referred. _Avoid_: display-encoded, output RGB, sRGB image (sRGB is
  one display color space, not the state).
- **Extended linear RGB**: linear, display-referred, values above 1.0 up to a headroom, for
  HDR output (`ExtendedLinearRgbImage`, `crates/image`, used by `crates/gainmap`). Not scene-linear.

## Pipeline

Order: normalize, highlight handling, demosaic, capture sharpening, optics, area reduction,
white balance and camera color, adjustments, output conversion.

- **Develop**: turn a raw frame into a viewable image, i.e. the whole pipeline. **Render**:
  the part from a developed base to display RGB (adjustments plus output). Use "develop" for
  sensor to image and "render" for base to display. _Avoid_: process, convert, as verbs for either.
- **Normalize**: crop to the active area, subtract black level, scale to the white level, giving
  an `f32` mosaic (`crates/core/src/cpu/normalize.rs`).
- **Highlight handling**: the RAW-stage treatment of clipped sensor channels, chosen by
  `HighlightMethod` (Clip by default, Off, Opposed) (`crates/edit`), implemented in `crates/highlight`. It is destructive and runs
  before demosaic. _Avoid_: highlight reconstruction, highlight recovery, for the stage; the
  `Highlights` tone slider is a different thing (see Edit model).
- **Clipping**: sensor or output values at their maximum. The display **clipping mask**
  (`ClippingMask`, `crates/core/src/analysis`) marks such output pixels. A second type of the
  same name in `crates/highlight` records which sensor sites highlight handling changed, for
  diagnostics; say which one you mean. Neither is a mask layer or the Clip highlight method.
  In UI text say "clipping overlay".
- **Demosaic**: mosaic to camera-native linear RGB (`crates/demosaic`). Algorithms:
  AMaZE (default), RCD, MHC, bilinear, and neural joint demosaic and denoise (`crates/neural`).
- **Capture sharpening**: optional deconvolution on camera-native RGB before optics.
  Distinct from **output sharpening** (final, size-dependent) and from the Presence
  sliders (texture, clarity).
- **Optics**: lens-profile correction of distortion, vignetting and transverse chromatic
  aberration (`crates/optics`). _Avoid_: lens correction as a module or stage name (it is a
  user-facing label only).
- **Area reduction**: exact box-filter downscale from sensor size to preview or export size
  (`crates/core/src/resample.rs`). _Avoid_: downsample, resize, in pipeline code.
- **Base**: the cached, edit-independent result of everything up to and including white
  balance and camera color conversion (`DemosaicedBase`). Slider edits rerun only the stages
  after it. _Avoid_: base image.
- **Developed frame**: the image as it enters the adjustment stage, after optics and before
  orientation and crop. Mask coordinates are normalized to it.
- **Output conversion**: working space to a display color space, including gamut mapping.
  **Output policy** and **export settings** describe it for preview and export.

## Edit model

- **Recipe**: the validated, versioned, serializable set of edits for one photo
  (`EditRecipe`, `crates/edit`). It never contains pixels. _Avoid_: edit settings, adjustments
  (as the whole), history state.
- **Adjustments**: a group of recipe fields for one stage (`LightAdjustments`,
  `ColorAdjustments`). Only the plural, grouped meaning; a single field is a **setting**,
  and a UI control for it is a **slider**.
- **Section**: the unit in which a recipe is reset, copied, pasted and blended
  (`RecipeSection`). _Avoid_: group, panel, tab, for this meaning.
- **Preset**: a named, partial recipe covering some sections, applied at a strength
  (`crates/engine/src/presets`). **Sidecar**: the `.rohdit` file beside the RAW holding the
  recipe (`crates/engine/src/persistence.rs`). _Avoid_: project file, XMP.
- **Light** (exposure, contrast, highlights, shadows, whites, blacks) is the tone slider group.
  `highlights` there is a slider, not highlight handling.
- **Revision**: the recipe's edit counter in an edit session; **undo step** and **gesture**
  (a drag that records one step) belong to the same session (`EditSession`).
- **Selection** (in `*Selection` types): a choice among options stored in the recipe, such as
  `RenderingProfileSelection`. It never means a mask or a set of photos.

## Color and profiles

"Profile" is overloaded. Always qualify it.

- **Camera profile**: how camera-native RGB becomes working space: the decoder's matrix (Automatic) or an
  installed DCP, chosen by `CameraProfileSelection` (`crates/edit`; DCP parsing in `crates/camera-profile`). _Avoid_: color profile,
  input profile, ICC profile (ICC profiles are only embedded in exports, never used as a camera profile).
- **Rendering profile**: the fixed base tone and color rendering applied after camera color:
  **Neutral** (identity), **Standard** (default curve), **Matched** (fitted per photo to the
  camera's own JPEG) (`RenderingProfileSelection`). _Avoid_: base curve, film profile.
- **Camera look**: the per-photo fitted tone and chroma that the Matched rendering uses
  (`CameraLook` in `crates/core`, fitted by `crates/look`). _Avoid_: matched look in new code, JPEG look.
- **Lens profile**: a Lensfun entry used by optics. **Noise profile**: the estimated noise
  model for a photo (`NoiseProfile`).
- **White balance**: temperature and tint, or manual multipliers, relative to **As Shot**.
  **Camera calibration** is the compact per-camera metadata needed to resolve it
  (`CameraCalibration`).
- **Gamut mapping**: compressing out-of-gamut chroma into the output space
  (`compress_chroma`). Not "clipping".

## Masks

- **Local adjustments**: all mask layers of a recipe with their sliders (`LocalAdjustments`).
- **Mask layer**: one named mask built from components, with opacity, edge refinement and its
  own sliders (`MaskLayer`). Say "mask" for a layer and "alpha" for its per-pixel result.
  _Avoid_: selection, region, adjustment layer, brush layer.
- **Component**: one shape in a layer, combined by **mode** Add, Subtract or Intersect, and
  optionally inverted (`MaskComponent`). **Shape** kinds: linear gradient, radial gradient,
  brush, luminance range, color range, raster. _Avoid_: sub-mask, element.
- **Range mask**: a luminance or color range component; it reads the **reference** pixels of
  the working space (`crates/mask/src/reference.rs`). In prose "reference" alone is ambiguous:
  say "range reference", or "CPU reference" for the other meaning (below).
- **AI mask**: a raster component produced by a segmentation model from a proxy render
  (`crates/neural`, `crates/engine/src/mask_inference`).
- **Mask overlay**: the tinted view of a layer shown while editing it
  (`render_mask_overlay_*`). **Edge refinement**: edge-aware snapping of a layer's alpha.

## Execution

- **CPU reference**: the deterministic CPU implementation (`CpuPipeline`, `crates/core`). It
  defines correct output; the GPU path must match it. _Avoid_: CPU path, software path, for
  this meaning; say "CPU fallback" only where a stage actually falls back.
- **GPU path**: the wgpu implementation of the same stages (`crates/gpu`). **Fallback**: running
  a request on the CPU because the GPU cannot (`cpu_only_stage_reason`, `FallbackExporter`),
  always observable and never silent.
- **Preview**: the interactive developed image, area-reduced to a bounded size (**Fit**) or
  shown at **source scale** (1:1). The **embedded preview** is the camera JPEG inside the RAW,
  shown first as a placeholder; it is not a developed preview. Where the shown image came from
  is its **preview source** (`PreviewSource`).
- **Export**: a full-resolution render written to a file through a transactional write
  (`ExportSettings`, `crates/core/src/export`). **Batch export** exports many photos.
- **Ticket**: the (document, revision, sequence) identity on every async preview request and
  result; results with a stale ticket are dropped (`PreviewTicket`).
- **Preview cache**: four keyed levels: decoded, reconstructed, demosaiced, adjusted
  (`crates/engine/src/preview_cache`). A **resident** frame is one kept on the GPU between
  requests.
- **Proxy**: a small stand-in image. In `crates/look` it is a 96 px comparison image; for AI
  masks it is a reduced render fed to a segmentation model. Say which.

## App runtime and library

- **Document**: the engine's open photo with its session, decoded frame and preview state
  (`OpenDocument`). _Avoid_: project, file, image, when you mean the open photo; use **photo**
  in user-facing text and for things on disk.
- **Catalog**: scanning and thumbnails of folders (`crates/catalog`); **library** is what a
  frontend shows on top of it (folder tree, albums, selection). **Album**: a named list of
  photos from any folder that only refers to them. **Thumbnail**: a small image from the
  embedded preview, never from a sensor decode.
- **Frontend**: any app that sits on `crates/engine` (`apps/desktop`, `apps/cli`). **Wake**:
  the plain callback that tells a frontend the engine has something to drain.
