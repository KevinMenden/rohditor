# Rohditor

A Linux-first RAW photo editor: a deterministic CPU development pipeline, optional GPU previews, and non-destructive edits stored as recipes. Write "color", not "colour", in new code and docs.

## Language

### Image states

**Raw frame**:
The decoded sensor data and its metadata, immutable once decoded. One that holds a **Mosaic** can be saved as a DNG that develops like its source (`write_dng` in `rohditor-raw`, `write_dng_file` in `rohditor-core`).
_Avoid_: RAW image, raw buffer

**Mosaic**:
One sample per photosite, laid out in the Bayer color-filter pattern.
_Avoid_: sensor image, CFA image

**Linear raw**:
A **Raw frame** that is already demosaiced: three samples per pixel in the camera's primaries, as linear DNGs from phones and DNG converters store it. It is only normalized to **Camera-native RGB**, with no **Highlight handling** or **Demosaic** (`SensorLayout::Linear`, `LinearNormalization` in `rohditor-core`).
_Avoid_: linear DNG (that is one file format that holds it), demosaiced raw

**Camera-native RGB**:
A demosaiced **Scene-linear** image in the camera's own primaries, not yet white balanced.
_Avoid_: camera RGB, camera space

**Working space**:
Linear Rec.2020/D65, where every edit adjustment runs.
_Avoid_: working color space, internal space

**Scene-linear**:
Values proportional to light, with no transfer curve.
_Avoid_: scene-referred, raw linear

**Display RGB**:
An output-ready, display-referred image encoded for a display color space such as sRGB or Display P3.
_Avoid_: display-encoded, output RGB

**Extended linear RGB**:
A linear, display-referred image whose values may exceed 1.0, used for HDR output. The **GPU path** also renders it for the preview, for a frontend with an HDR surface to show (`GpuExtendedFrame` in `rohditor-gpu`); no app does yet.

### Merging photos

**Burst**:
Several **Raw frames** of the same scene, taken right after each other by one camera with the same exposure (`check_compatible` in `rohditor-merge`).
_Avoid_: series, stack (that is for focus or stars)

**Bracket**:
Several **Raw frames** of the same scene by one camera with different exposures (`check_bracket` in `rohditor-merge`).
_Avoid_: exposure series, burst (that has one exposure)

**Merge**:
Combining a **Burst** into one new **Raw frame** with less noise, before any editing (`BurstMerge` in `rohditor-merge`). The result is a **Mosaic** again, with its samples scaled to use 16 bits. The app saves it as a DNG beside the **Base photo**, with that photo's edits except for the noise reduction (`PhotoMerge` in `rohditor-engine`). A **Bracket** is combined by an **HDR merge** instead (`MergeMode` in `rohditor-engine`).
_Avoid_: stack, fuse

**HDR merge**:
Combining a **Bracket** into one new **Raw frame** with the highlights of its darkest frame and the clean shadows of its brightest one (`HdrMerge` in `rohditor-merge`). The result clips where the darkest frame does, so its samples are darker than those of the **Base photo**. The **Baseline exposure** says by how much.
_Avoid_: HDR (alone; that is also a kind of **Export**), exposure fusion (that blends finished pictures)

**Filled base**:
The **Base photo** during an **HDR merge**, with what clips in it taken from the darker frames (`FilledBase` in `rohditor-merge`). The other frames are compared with it.
_Avoid_: reference, reference frame

**Baseline exposure**:
How many stops brighter than its samples a photo is meant to open, from the `BaselineExposure` tag of a DNG (`baseline_exposure` in `RawFileInfo`). An **HDR merge** writes it. Developing applies it with the camera color, before any edit (`resolve_camera_color` in `rohditor-core`), so highlights above the display's white stay there for the Exposure slider. Negative values are ignored, since they would turn clipped highlights gray (`baseline_gain` in `rohditor-image`).
_Avoid_: exposure compensation, Exposure (that is the user's adjustment)

**Base photo**:
The frame of a **Burst** or **Bracket** that a **Merge** aligns the others to. The result shows its moment: what does not match it is left out. The sharpest frame makes the best one (`sharpness` in `rohditor-merge`), for an **HDR merge** the one in the middle of the exposures.
_Avoid_: reference frame, base (that is the pipeline's **Base**)

**Site plane**:
The samples of one of the four sites of a mosaic's 2x2 blocks, as an image of half the width and height. A **Merge** shifts frames by whole site-plane pixels, so the colors of the **Mosaic** never mix.
_Avoid_: channel, color plane

### Pipeline

**Develop**:
Turn a **Raw frame** into a viewable image, from sensor to **Display RGB**.
_Avoid_: process, convert

**Render**:
Turn a **Base** into **Display RGB** by applying adjustments and output conversion.

**Base**:
The cached image after demosaic, white balance and camera color conversion, with the **Retouch spots** applied; every adjustment starts from it.
_Avoid_: base image

**Developed frame**:
The image as it enters the adjustment stage, after optics and before orientation and crop.

**Output geometry**:
The map from each displayed (oriented, keystoned, straightened, cropped) pixel to the point of the **Developed frame** it shows: one 3×3 homography that every renderer samples through, CPU and GPU (`OutputGeometry` in `rohditor-core`). Pixels are read with a Catmull-Rom sampler in linear light, and directly wherever the map lands on pixel centres, as orientation and crop always do (`Homography`, `resample` in `rohditor-image`).
_Avoid_: transform, warp

**Straighten**:
Turning the oriented photo by a small angle (±45°, clockwise for a positive one) around the centre of its canvas, which keeps its size; the crop is drawn in that canvas. Lightroom-style, the crop must stay inside the turned photo, so there are never empty corners: straightening without a crop chooses the largest one at the photo's aspect, and a crop of the user's own shrinks just enough to fit (`GeometryAdjustments::straightened`, `TransformedCanvas` in `rohditor-edit`). The line tool sets the angle that makes a drawn line level or plumb.
_Avoid_: rotate (that is the quarter turns of the orientation), level, tilt

**Keystone**:
Correcting the perspective of the oriented photo before it is straightened, with a Vertical and a Horizontal amount (-100 to 100, stored as -1 to 1): a projective warp about the photo's centre that makes converging verticals or horizontals parallel. The canvas keeps its size, and the crop follows the same rules as for **Straighten**: it stays inside the warped photo, a convex quadrilateral, with the largest crop at the photo's aspect chosen when there is none (`Keystone`, `GeometryAdjustments::keystoned`, `TransformedCanvas` in `rohditor-edit`). The guides tool sets both the amount and the straighten angle from two lines drawn along edges that should be parallel verticals (or horizontals).
_Avoid_: perspective transform, upright (that is the automatic correction, which does not exist yet)

**Highlight handling**:
The destructive treatment of clipped sensor channels before demosaic.
_Avoid_: highlight reconstruction, highlight recovery

**Clipping**:
Sensor or output values at their maximum, shown to the user as the "clipping overlay".

**Demosaic**:
Turn a **Mosaic** into **Camera-native RGB**. A **Recipe** can name the method (`DemosaicMethod` in `rohditor-edit`: Malvar-He-Cutler, RCD, AMaZE or Neural); without one, the app's setting is the **default demosaic**. Neural either follows the active model of the **Model registry** or names one (`NeuralModel`: its name and the SHA-256 of its content, as for a **LUT look**). `resolve_demosaic` in `rohditor-core` decides between them for every render, and lets AMaZE take the place of Neural while the model it asks for is not installed or does not load (`DemosaicWarning`), without changing the recipe. A model that a recipe names is never replaced by another neural model.

**Capture sharpening**:
Optional deconvolution on **Camera-native RGB**, distinct from output sharpening and the Presence sliders.

**Noise profile**:
The estimated noise of one image plane, `sigma^2 = a * x + b` over the signal level `x` (`NoiseProfile` in `rohditor-detail`), measured on the flattest tiles of the finest detail band. It is **confident** when most of those tiles look like noise rather than texture; a photo of dense texture (foliage, gravel) has no flat tiles, its estimate measures texture, and the default recipe leaves noise reduction off for it.

**Optics**:
Lens-profile correction of distortion, vignetting and chromatic aberration. A profile has one of two sources: the corrections the camera wrote into the RAW file (**embedded**: Sony ARW correction tags, the DNG `WarpRectilinear` and `FixVignetteRadial` opcodes), which are radial curves over the distance from the optical centre (`EmbeddedLensCorrection` in `rohditor-raw`, `EmbeddedProfile` and its `RadialTable` in `rohditor-optics`), or a **Lensfun** profile matched from the camera and lens metadata. The Automatic choice takes the embedded corrections when the file has them, and the matching Lensfun profile otherwise.
_Avoid_: lens correction (user-facing label only), lens profile for the embedded data alone

**Defringe**:
Removal of purple and green fringes (axial chromatic aberration) next to strong luminance edges, on **Camera-native RGB** after **Optics**. Green is corrected only where it is thin: the green coverage (the share of a 15×15 window that is green) tells a fringe of 1–3 pixels from a green object such as a leaf.

**Area reduction**:
The exact downscale from sensor size to preview or export size.
_Avoid_: downsample, resize

**Gamut mapping**:
Compressing out-of-gamut chroma into the output color space.
_Avoid_: clipping

**Output color space**:
The display color space an **Export** is encoded in and tagged with by its embedded ICC profile: sRGB (the default) or Display P3. **Gamut mapping** targets it. Previews are always sRGB (`ExportColorSpace` in `rohditor-core`).

### Edit model

**Recipe**:
The validated, versioned set of edits for one photo. It holds no image pixels; the only embedded data is the low-resolution map of a raster **Component**.
_Avoid_: edit settings, history state

**Adjustments**:
A group of recipe fields for one stage, made of settings the user changes with sliders.

**Black and white**:
The mode that turns the photo gray, with a mixer of eight amounts, one per color band of the HSL mixer, that set how bright each color becomes. While it is on it takes the place of saturation, vibrance and the HSL mixer in the per-pixel adjustments. A pixel becomes its **Working space** luminance times a gain for its hue, up to two stops either way for a fully saturated color and none for a gray one, and color grading still runs after it, which tones the photo. The color amounts of a **Mask layer** run before it, so a layer's saturation changes how strongly the mixer acts there. Switching it off keeps the amounts. In the Develop panel it is the **Color** / **Black & white** choice above the color sections, and its mixer is listed in place of the sections it replaces (`BlackAndWhiteAdjustments` in `rohditor-edit`, `apply_black_and_white` in `rohditor-core`).
_Avoid_: monochrome, grayscale (an export with one channel, which does not exist), desaturate

**LUT**:
A 3D lookup table from a `.cube` file, applied as a creative look: the last per-pixel adjustment, after color grading and before the **Plugin stage**, **Presence** and **Effects**. It maps sRGB-encoded sRGB to the same (`CubeLut` in `rohditor-lut`, `LutStage` in `rohditor-core`), so colors outside sRGB are clipped before the lookup; the extended rendition of a **Gain-map JPEG** scales values above 1.0 into its range and back instead. The **Recipe** holds the LUT's name, the SHA-256 of its file and an amount (`LutLook` in `rohditor-edit`), as a **Section** of its own, never the table. Imported files live in `<config directory>/luts/` and are found by that hash (`LutStore` in `rohditor-engine`); the desktop app and its workers share one store (`LutLibrary`). The pipeline is handed the loaded ones (`LutSet`). A LUT that is not installed or whose file cannot be read stays in the recipe, is not applied and is reported (`LutWarning`, and a note in the **LUT** section of the Develop panel). The **GPU path** does the same lookup from a texture of the table (`GpuPreviewProcessor::set_luts`), which stays uploaded while the LUT is the same.
_Avoid_: 3D look, color lookup, film profile, DCP look table (part of a **Camera profile**)

**Presence**:
Texture, clarity and dehaze: the spatial sliders that run on the whole image after the per-pixel adjustments. A **Mask layer** adds its own amounts to the global ones where it covers the photo. The **GPU path** never stores the adjusted image for them: it keeps a coarse haze grid for dehaze and one blurred luma plane each for clarity and texture (`crates/gpu/src/presence/`).

**Effects**:
The post-crop vignette and film grain: applied after every other adjustment, just before output conversion, in output coordinates (after crop and any export resize), so the vignette is centred on the crop and the grain looks the same in the preview, at 1:1 and in a downscaled export (`EffectsAdjustments`, `EffectsField` in `rohditor-edit`). The lens vignetting correction of **Optics** is a different thing.
_Avoid_: post-crop vignetting (user-facing label only), film effects

**Retouch spot**:
One spot of the spot heal and clone tool, stored in the **Recipe**: a target, the source offset it takes its pixels from, feather, opacity and a mode, **Heal** or **Clone**. The target is a circle (a click) or a painted stroke (a drag) in the representation of the brush mask, in **Developed frame** coordinates like mask **Components**, so it stays on its content when the crop, straighten or keystone changes. The spots are applied in order to the **Base**, in the **Working space** before every adjustment, so every slider still applies on top. A spot placed without a source gets the nearby patch whose surroundings and texture match the target's surroundings best (`RetouchSpot` in `rohditor-edit`, `apply_spots` and `auto_source` in `rohditor-retouch`). The GPU twin (`GpuRetouchProcessor` in `rohditor-gpu`) applies the same placed spots in preview and export: a recipe with a visible spot converts its camera-native source to the **Working space** first and renders from that, so a change of white balance or camera profile converts it again (`WorkingBase`).
The **Retouch** tool places and moves the spots on the photo (`RetouchToolSession` in `rohditor-engine`); a new one joins the recipe once the worker has found its source (`OpenDocument::place_spot`).
_Avoid_: spot removal, healing brush, patch

**Heal**:
The **Retouch spot** mode that copies the source's texture and matches its color and brightness to the target's surroundings: the ratio of target to source, known around the spot, is filled in smoothly across it (a membrane on its logarithm) and applied to the source.
_Avoid_: content-aware fill (that would make up new content)

**Clone**:
The **Retouch spot** mode that copies the source as it is, blended in with the spot's feathered alpha and opacity.

**Section**:
The unit in which a **Recipe** is reset, copied, pasted and blended.
_Avoid_: group, panel, tab

**Parameter name**:
The stable name of one number of a **Recipe** that a slider sets, for agents and command plugins: dot-separated, lowercase, kebab-case words, the area first (`light.exposure`, `color.hsl.red.hue`). It does not follow the recipe's JSON layout, so the recipe can change without breaking a tool. Each has a description, a unit and a range; values are recipe values, unscaled. A patch of `(name, value)` pairs sets them, clamped, and reports unknown names instead of failing (`Parameter::name`, `apply_parameter_patch` in `rohditor-edit`). `PARAMETER_API_VERSION` gets a minor bump for a new name and a major bump for a renamed or removed one. The numbers of one **Mask layer** have names too: a slider that also exists for the whole photo keeps the global name (`light.exposure`), with its meaning inside a mask in its description, and those only a mask has are `mask.*` (`LocalParameter`, `apply_local_parameter_patch`).
_Avoid_: parameter id, path

**Preset**:
A named partial **Recipe** covering some **Sections**, applied at a strength. It can also cover only single values of a section (by **Parameter name**, and black and white mode), and the rest of that section then stays as it is in the photo (`Covered` in `rohditor-engine`); imported **Lightroom presets** do. Saved by the user, or read-only from a **Preset pack**. With **Auto tone first** on, Auto tone runs on the photo before: it decides exposure, highlights, shadows and blacks, whatever the strength, and the preset adds everything else. Auto tone then measures the photo without the look, that is with its own four values and the applied sections at their starting values, so a dark look stays dark and applying the preset again finds the same tone (`Preset::auto_tone`, `Preset::without_look`). That takes a small render, which `presets::batch` in `rohditor-engine` does in the background, for the open photo or for many.

**Copied edit**:
The look of one photo's edit, to paste it to others in the iPhone app (`CopiedEdit` in `rohditor-phone`): the **Sections** for light, color, **LUT** and **Effects**. Not what belongs to one photo, such as the crop and masks, nor what the phone cannot apply. A LUT is only pasted to a photo whose folder has it as a **Shared LUT**. A paste to photos that are not open can be undone for all of them at once (`PastedEdit`).
_Avoid_: preset (that one has a name and is kept)

**Lightroom preset**:
A develop preset of Adobe Lightroom, an `.xmp` file or an older `.lrtemplate`, that is converted to **Recipe** values (`read_preset` in `rohditor-lightroom-preset`). It covers single parameters (see **Parameter name**) besides whole **Sections**, so what it does not set stays as it is in the photo. The factors its sliders are converted with are estimates, all in one table, so the result is similar to Lightroom's and not the same. What has no counterpart is listed (`LeftOut`). The desktop app imports files as **Presets** (`PresetStore::import_lightroom` in `rohditor-engine`): a name that is taken gets a number, a preset with nothing to take over is refused, and a list says what each one lost.
_Avoid_: preset (alone, for this file), XMP sidecar

**Snapshot**:
A named version of one photo's edit to go back to: a complete **Recipe**, crop and masks included, stored in the photo's **Sidecar** beside its current recipe and never in it. Unlike the undo history it stays when the photo is closed. Applying one is an undo step; copying, presets and exports ignore them. A photo has at most 20, and beyond that only one kept because the edit **Changed on disk** (`Snapshot`, `MAX_SNAPSHOTS` in `rohditor-engine`).
_Avoid_: version, virtual copy (that is a **Virtual copy**), preset, history state

**Virtual copy**:
Another version of one photo with its own **Recipe**, **Rating**, **Color label**, **Pick flag** and **Photo metadata**, without copying the RAW file. Identified by its source path plus a copy number starting at 2 (`PhotoId` in `rohditor-sidecar`; `None` is the photo itself). Each copy lives in its own **Sidecar** beside the RAW (`photo.ARW.copy-2.rohdit`), and exists while that file does (`list_copies`, `create_copy`, `delete_copy` in `rohditor-sidecar`). A folder scan lists copies directly after their photo, and thumbnails and the **Index** key on the identity. **XMP sidecars** belong to the photo itself: copies neither read nor write them.
_Avoid_: duplicate, version (say **Snapshot** for a saved state inside one sidecar)

**Sidecar**:
The `.rohdit` file beside the RAW that stores its **Recipe**, its **Rating**, **Color label** and **Pick flag**, its **Photo metadata** and its **Snapshots**. Each part may be missing: a photo that was only rated has no recipe yet (`rohditor-sidecar`, which the phone app can use too). It says when it was last written (`modified`). One that a newer version of Rohditor wrote is read-only: its edit is shown as far as this version understands it (`load_edit`), and every change to the file is refused, so nothing in it is lost.
_Avoid_: project file, XMP

**Unreadable copy**:
A **Sidecar** that could not be read (damaged, half copied, or with an invalid **Recipe**), kept unchanged beside the photo when an edit is saved over it, as `photo.ARW.rohdit.unreadable`, or `photo.ARW.rohdit.2.unreadable` if there is one with other contents (`UNREADABLE_SUFFIX` in `rohditor-sidecar`). If it cannot be written, the save fails. Rohditor never reads it again, and **Sync** leaves it on the device.
_Avoid_: backup, conflict copy

**Changed on disk**:
What the open photo's edit is when somebody else (a cloud drive, another program) saved another **Recipe** in its **Sidecar**. Without unsaved edits the **Document** loads it as one undo step; otherwise the user's edit is saved, and the other one is kept as a **Snapshot** with this name. Over one that a newer version wrote nothing is saved: the photo is read-only at once and unsaved edits only stay on screen. A change of anything but the recipe does not count, nor does deleting the file (`DiskEdit`, `SidecarWatcher` in `rohditor-engine`, `save_recipe_over` in `rohditor-sidecar`).
_Avoid_: conflict (that is a term of the **Sidecar merge**)

**Sidecar merge**:
Combining two versions of one photo's **Sidecar** that were edited on two devices while offline, using the version both started from (the merge base). `merge_recipes` in `rohditor-edit` merges the **Recipes**: a top-level recipe field, or a **Mask layer** matched by id, that one side changed comes from that side, and one that both changed differently is a **conflict**, which the side the caller prefers wins. Two layers added under the same id are different layers and both stay. `merge_sidecars` in `rohditor-sidecar` merges the whole file: it prefers the side that was written later, merges the **Photo metadata** field by field and the **Snapshots** by id with the same rules, and returns the losing side's file for a **Conflict copy**. The library marks (**Rating**, **Color label**, **Pick flag**) never conflict: the last writer wins.
_Avoid_: sync (that is the whole exchange with the cloud), Merge Photos (that combines a burst)

**Conflict copy**:
The other version of a **Sidecar** that two devices changed differently, kept whole beside the one in use. **Sync** makes one for the losing side of a **Sidecar merge** with a conflict, `<name>.conflict-<device>.rohdit`, where the device is the one that merged (`conflict_copy_path` in `rohditor-sidecar`). The sync apps of others (OneDrive, Dropbox, Nextcloud, Syncthing) make them too, under names of their own such as `photo.ARW-laptop-safeBackup-0001.rohdit`. One rule covers them all: a sidecar name that goes on after the name of a RAW file or its **Virtual copy** (`parse_conflict_copy_name`). **Sync** brings conflict copies to the other devices and never changes them. They are not photos or **Virtual copies**, so the library does not list them. The **Phone app** marks their photo with a badge, and it and the desktop app show a notice while the photo is open. There the user compares the versions, which trade places (`use_conflict_copy`), and keeps one, which deletes the others (`delete_conflict_copies`). The **Rating**, **Color label**, **Pick flag** and **Snapshots** of the photo stay then; those in a sync app's file, which no **Sidecar merge** has seen, are deleted with it. The **Photo metadata** switches with its version and is deleted with it. Deleting a **Virtual copy** deletes its conflict copies too (`delete_copy`).
_Avoid_: duplicate, backup, virtual copy

**Sync**:
Keeping a folder of **Sidecars**, **Smart previews** and **Shared LUTs** on a device the same as a folder in the cloud, with all its subfolders (`SyncFolder` in `rohditor-cloud`). A renamed or moved folder or photo takes its files on the device along, also an edit that is not in the cloud yet. Sidecars go both ways, with a **Sidecar merge** for a photo that was edited on both sides; Smart previews are only downloaded, into a cache with a size limit and those of the folder on the screen first (`SyncFolder::open_folder`), and Shared LUTs too, all of them. What the device remembers between two syncs is the `SyncState`, with each sidecar as it was synced last; a sidecar that differs from that is waiting to be pushed, however long the device is offline. The state is also saved after every push, because an app that is stopped in the middle would otherwise take its own pushed edit for one of another device. Files are known by their id in the cloud and named by their path in the folder. A cloud provider is an implementation of `CloudStorage`; `OneDrive` is the first, and `OneDriveFolders` lists the folders to pick one from.
_Avoid_: backup, upload (one direction only)

**XMP sidecar**:
The `.xmp` file another editor keeps beside a RAW (`photo.xmp` for Lightroom and Capture One, `photo.ARW.xmp` for darktable), not Rohditor's own **Sidecar**. Rohditor reads the **Rating** (xmp:Rating, -1 is Rejected), **Color label** (xmp:Label) and keywords (dc:subject, lr:hierarchicalSubject flattened) from it while a photo has no marks of its own, and the first mark changed here takes them over (`xmp_imported` in the Sidecar), so clearing them does not bring the XMP file's back. With the setting "Write ratings, labels and keywords to XMP sidecars" (off by default) it also merges changes back into that file (ratings, labels and keywords; a `lr:hierarchicalSubject` path goes when its last part is no longer a keyword), changing only those properties and keeping the rest, such as darktable's history, byte for byte; it creates `photo.xmp` when there is none. The **Recipe** never goes into it (`xmp` in `rohditor-sidecar`).
_Avoid_: sidecar (alone, for this file), XMP file

**Selection**:
A choice among options stored in the **Recipe**, such as the rendering profile.
_Avoid_: using it for a mask or a set of photos

**Tone curve**:
The free curve on luminance after the Light sliders, through up to 16 points on sRGB-encoded axes (`ToneCurve` in `rohditor-edit`). Its two **end points** start at (0, 0) and (1, 1); they can be moved, which lifts black or lowers white for a faded look, but not removed. The red, green and blue **channel curves** work the same way on one channel each.
_Avoid_: point curve; base curve (that is the **Rendering profile**)

**Tone targeting**:
Dragging up or down on the photo to adjust the tone under the pointer: a point of the **Tone curve** (an end point only for tones at or beyond it), or the Light slider (Blacks, Shadows, Highlights or Whites) that moves that tone most (`ToneTargetDrag` in `rohditor-engine`, `tone_slider_at` in `rohditor-edit`).
_Avoid_: TAT

### Color and profiles

**Camera profile**:
How **Camera-native RGB** becomes **Working space**: the decoder's matrix or an installed DCP.
Its calibrations (usually tungsten and daylight) are blended for the photo's white balance.
_Avoid_: color profile, input profile, ICC profile

**Rendering profile**:
The base tone rendering applied after camera color: Neutral, Standard, or Matched. The tone curve works on RGB, not on luminance, so contrast adds saturation.
_Avoid_: base curve, film profile

**Camera look**:
The per-photo tone fitted to the camera's own JPEG for the Matched rendering. Color is not taken from the JPEG.
_Avoid_: matched look, JPEG look

**White balance**:
Temperature and tint, or manual multipliers, relative to As Shot.

**Auto white balance**:
The white balance estimated from the whole photo (`auto_white_balance` in `rohditor-core`): the average of the camera-native pixels that are not clipped, not near black and not strongly colored, taken as neutral, and corrected only up to a bounded cast so a scene of one color does not swing it. It is the **Auto** link of the White balance section and the `white_balance` option of the agent's `auto_adjust`; the estimate is turned into a **White balance** like a picked sample.

### Masks

**Mask layer**:
One named mask built from **Components**, with opacity, edge refinement and its own sliders.
_Avoid_: selection, region, adjustment layer

**Component**:
One shape in a **Mask layer**, combined by Add, Subtract or Intersect and optionally inverted.
_Avoid_: sub-mask, element

**Local adjustments**:
All **Mask layers** of a **Recipe** with their sliders.

**Local detail**:
A **Mask layer**'s own noise reduction, moiré suppression and sharpening. The photo is developed once more with those settings, and the layer blends this copy in where it covers the photo; layers with the same settings share one. The **GPU path** takes up to two copies at full resolution (`crates/gpu/src/local_detail/`) and leaves more, or ones that do not fit its memory, to the CPU. While such a photo is open it keeps the demosaiced image where that fits, so a slider step repeats only the detail stage (`DemosaicedImage` in `rohditor-engine`). The **CPU reference** keeps them as 16-bit floats when they would not fit its memory otherwise, and for exports that still would not fit (without range masks) blends each copy into the base one at a time.
_Avoid_: local denoise, detail mask

**Range mask**:
A **Component** selected by luminance or color from the **Working space** pixels.

**AI mask**:
A raster **Component** produced by a segmentation model from a **Proxy**: Subject or Sky, found by the model on its own, or Object, made by **Object selection**. It records its kind in the **Recipe**, so reopening a photo runs no model and "Detect again" knows which one to use (`AiMaskKind`, `RasterMask` in `rohditor-edit`).

**Object selection**:
Making an Object **AI mask** by clicking on the photo: a click adds what is there, an Alt-click leaves it out. The interactive model (SAM 2.1) encodes the **Proxy** once per photo and model, which is cached, and every click then only runs its small decoder on all clicks so far. The first answer adds a **Mask layer** named "Object" and each later one replaces its raster, so each click is one undo step and nothing needs committing; after an undo the next click continues from what is left (`OpenDocument::click_object`, `MaskService::select` in `rohditor-engine`).
_Avoid_: select subject (that is the Subject AI mask), magic wand

### Execution

**CPU reference**:
The deterministic CPU implementation that defines correct output, which the **GPU path** must match.
_Avoid_: CPU path, software path

**GPU path**:
The wgpu implementation of the same stages.

**Parity tolerance**:
How far a **GPU path** result may differ from the **CPU reference** in a test. Every one is an entry in one table (`test_support/tolerances.rs` in `rohditor-gpu`) with its reason and the issue that set it; *rounding* entries allow only float rounding, *bounded* ones a known wider divergence (a flipped discrete decision, a different precision path).

**Fallback**:
Running a request on the CPU because the GPU cannot, always observable and never silent.

**Preview**:
The interactive developed image, shown fitted to the window or at source scale (1:1).

**Comparison**:
Showing a photo's **Preview** next to another picture: a second render of it (the **Before**, or the current edit developed with another **Demosaic** method), or another photo, a **Candidate**. The engine renders both through the same pipeline and delivers them as separate results (`ComparisonPreview` in `rohditor-engine`). The viewport shows it in one of four modes (`ComparisonMode`): **Before** replaces the edit (the "after") with the Before (a tap of its key toggles it, holding the key shows it only while held), **Split** shows the Before left and the edit right of a draggable divider, **Split top/bottom** the Before above and the edit below it, and **Side by side** gives each its own half of the viewport. Both sides share one zoom and pan (a **linked** view), except that a Candidate's can be **unlinked** to move on its own; the divider is a share of the viewport's width (or height), and overlays act on the edit's side only. The Before is always the fitted frame, so at Source 1:1 it is scaled into the edit's place; a Candidate and the edit with another demosaic are rendered at source scale too (`ComparisonView` in `rohditor-engine`). The edit with another demosaic (`BeforeBaseline::Demosaic`) follows every edit and needs a sensor development of its own, which the worker keeps apart from the edit's as it does a Candidate's (`ComparedDevelopment` in `rohditor-engine`) and renders on the CPU. Its neural pass runs in the background behind the edit's; until it has finished, that side says so and never shows the classic stand-in.
_Avoid_: compare mode, A/B

**Before**:
The recipe a **Comparison** renders as the other side. It takes the development of a baseline (the photo's default recipe, or the recipe it was opened with) and the framing and detail settings of the current edit: geometry, optics, the demosaic method, highlight handling, false color, noise reduction, capture sharpening and defringe. Both renders then line up and share one sensor reconstruction. So the Before is not literally the old recipe when the user changed one of those settings (`before_recipe` in `rohditor-core`). The user chooses the baseline (`BeforeBaseline` in `rohditor-engine`, which also offers the demosaic methods: that other side is the current edit, not a Before); in the desktop the choice belongs to the session like the comparison mode, so it stays for the next comparison and the next photo. On the GPU the Before is rendered from the same resident source as the edit, without any work of the background worker; where that source cannot serve it, the CPU renders it and the diagnostics say why (`ComparisonRoute`).
_Avoid_: original, reference (**CPU reference** is a different thing)

**Candidate**:
Another photo shown as the other side of a **Comparison**, instead of the Before. It is a **Document** of its own, held by the open one, with its own recipe, so it looks as it does when opened; edits of the open photo never change it (`OpenDocument::set_candidate` in `rohditor-engine`). The desktop compares photos selected in the library this way, always **Side by side**, with the Candidate on the left; the arrow keys replace it with the next or previous photo. One of the two is the **active side** (`PhotoSide`), which the rating, label and flag keys mark. While linked, its view shows the same zoom relative to fit and the same relative place as the edit's, also for a photo of another size or shape, and it is rendered at Source 1:1 when the edit is; unlinked, it has a Source 1:1 of its own. Where its source-scale frame cannot be rendered, it is shown from the fitted one, and the view says so.
_Avoid_: reference photo, second photo

**Preview lane**:
One of a document's two preview streams: the edit's, or the **Comparison**'s (the **Before** or a **Candidate**). Each lane has its own **Ticket** sequence, revisions and cached CPU levels (a Candidate, being another photo, has a cache of its own), so a result can only answer its own lane, and the edit's lane is scheduled first (`PreviewLane` in `rohditor-engine`).

**Embedded preview**:
The camera JPEG inside the RAW, shown first as a placeholder.
_Avoid_: thumbnail, proxy

**Format qualification**:
The checklist a camera format or body must pass before Rohditor supports it (`crates/raw/QUALIFICATION.md`). `rohditor-cli qualify-format` runs its automatic checks on a set of real files and writes a pass/fail report plus each file's develop next to its **Embedded preview** for the visual review; the format is supported once its files pass both.
_Avoid_: certification, validation

**Export**:
A full-resolution **Render** written to a file transactionally.

**Export preset**:
A named set of **Export** choices: the format, quality, bit depth, size, color space, sharpening and metadata of the export dialog plus the file naming of a batch (`ExportChoices`, `ExportPreset` in `rohditor-engine`), one JSON file each in `<config directory>/export_presets/`. Not a **Preset**: it holds no edits. The export dialogs (single and batch) list them as chips, fill the dialog from the chosen one, and save, replace, rename and delete them inline. The choices of the user's last export are remembered the same way (`export.json`), and every way of exporting starts from them: `rohditor-cli export --preset <name>`, and the **MCP server**'s `export` tool (its `preset` argument, else the last export; what the agent passes wins, and it never upscales or replaces files).

**Publish**:
To **Export** the photos of an **Album** that are new or changed since the last time to the folder the album is linked to (`Publisher` in `rohditor-engine`). It goes one way and never reads edits back, unlike **Sync**. A photo keeps the file name it was first published under, only files that a publish wrote and nobody changed since are replaced, and nothing is deleted. Whether a photo changed is decided by a fingerprint of its **Recipe** with whether its LUT can be used and which versions of its **Plugins** and which neural model run, the metadata and options it is exported with, and the size and time of the RAW file.
_Avoid_: sync, upload, share

**Publish target**:
The link from an **Album** to where it is published: the folder, an **Export preset** by name, a file name template of its own, and an id that never changes (`PublishTarget` in `rohditor-engine`). It is stored in the album's file, so it survives a rename. The preset gives the format, size, color and metadata; its folder and file naming are not used. The desktop proposes a folder in the main folder of the settings, and calls the target the album's link.
_Avoid_: destination (alone), published folder (that is only its folder)

**Publish record**:
What was published through one **Publish target**: for each file its photo, its path, the fingerprint of what went into it and a hash to recognize it by, in `<data directory>/publish/<id>.json`. It is saved after every photo, so a publish that was stopped goes on from there.
_Avoid_: publish history, publish log

**Gain-map JPEG**:
An HDR **Export**: an 8-bit SDR base JPEG (the normal export of the recipe) with a second, grayscale JPEG appended that stores per pixel how many stops brighter the **Extended linear RGB** rendition is, up to a headroom chosen at export time. HDR displays apply it; every other viewer shows the base. It carries ISO 21496-1 and Ultra HDR metadata and an MPF index (`ExportFormat::GainMapJpeg`, `render_gain_map_export`, `export_gain_map_image` in `rohditor-core`; the map itself in `rohditor-gainmap`). The **GPU path** renders both renditions from one developed source, reads the HDR one back as f32 and computes the map on the CPU with the same code, `gain_map_export_image` (`GpuExportProcessor::render_gain_map`, with **Fallback** through `FallbackExporter::render_gain_map`, in `rohditor-gpu`).
_Avoid_: HDR JPEG, Ultra HDR (that is one of its two metadata forms)

**Headroom overlay**:
A preview-resolution view aid that marks where the **Extended linear RGB** rendition exceeds diffuse white (1.0), shaded in one-stop bands up to the chosen headroom ceiling (`HeadroomMap`, `CpuPipeline::render_headroom_overlay_from_base` in `rohditor-core`; band colors and overlay orchestration in `rohditor-engine`). It shares the **Base** cache and uses the same headroom setting as **Gain-map JPEG** export.

**AI upscale**:
Optional 2× or 4× neural spatial upscaling applied to sRGB **Display RGB** during **Export** only, before final **Output color space** conversion, output sharpening, and quantization (`Upscaler`, `UpscaleFactor` in `rohditor-neural`, `upscale_export_image` in `rohditor-core`). Previews never run it.

**Proxy**:
A small stand-in image, such as the one fed to a segmentation model: a neutral (unedited), upright render of the **Developed frame** of at most 1024 px on the long edge (`MaskProxy` in `rohditor-core`).

**Shared LUT**:
A copy of an installed **LUT** in the folder of the photos that use it, for the phone app: the `.cube` file unchanged, as `<SHA-256>.rohlut` (`shared_lut_path` in `rohditor-lut`). The desktop writes it along with the **Smart previews** (`SmartPreviews::share_luts` in `rohditor-engine`), for the edit of a photo and of its **Virtual copies**, and never deletes it. **Sync** only downloads it. The phone app reads it with its photo (`lut` in `rohditor-phone`), and names the LUT while the file is not there.

**Smart preview**:
A small developed copy of a photo that the phone app edits instead of the RAW: the photo after **Highlight handling**, **Demosaic**, **Optics** and **Area reduction** to at most 2560 px on the long edge, as **Camera-native RGB**, with the camera color data and as-shot **White balance** a **Render** needs (`SmartPreview` in `rohditor-smartpreview`). It is stored as lossy JPEG XL, about 2 MB per photo, in `<raw name>.rohsmart` beside the RAW and its **Sidecar**. The desktop develops it with the **CPU reference** (`CpuPipeline::develop_smart_preview` in `rohditor-core`) from the edit saved in the photo's own **Sidecar**, which its **Virtual copies** share: in the background for each photo that is opened or edited, when the setting "Write smart previews" is on (`SmartPreviewWriter` in `rohditor-engine`), which also renews the outdated ones of a folder that is shown, for a folder and its subfolders, without the rejected photos, when the user chooses **Write Smart Previews** on it (`SmartPreviewWriter::write_folder`), or for a folder with `rohditor-cli smart-preview`. An edit is **Rendered** from it by the same stages as from a **Base** (`render_from_smart_preview`), also in a build of `rohditor-core` without its `raw` feature, as the phone app uses. It holds no edits, only the name of the **Demosaic** that ran and a hash of that and the recipe settings that ran before this stage (`upstream_hash`), which tells when it is out of date. For a photo without a saved edit it also holds the automatic noise reduction it was developed with (`starting_chroma`), from which the phone starts the first edit (`unedited_recipe`). It is not called a proxy because a **Proxy** is a throwaway input for a model, already rendered for viewing; a smart preview is a file to keep editing from.
_Avoid_: proxy, small copy, preview (alone, that is the **Preview** on screen)

**Model package**:
An installed directory (or `.dtmodel` archive) containing a `config.json` manifest and one or more ONNX files (`ModelPackage`, `ModelManifest` in `rohditor-neural`).

**WGSL graph**:
A static `graph.json` and `weights.bin` conversion of a built-in segmentation ONNX model (`ml/rohditor_ml/masks/graph_export.py`), executed on the app's wgpu device by `WgslRunner` (`rohditor-neural-gpu`) as an optional fast path alongside permanent ONNX Runtime support. It records its source `model.onnx` SHA-256 and is only loaded when the installed file still matches, under its own `ModelId` namespace (`WGSL_GRAPH_CONTRACT_VERSION`), so cached masks from WGSL and ONNX Runtime never mix.

**Model registry**:
The task-indexed collection of installed Rohditor `.onnx` models and `.dtmodel` **Model packages** under `<data_dir>/models/`, plus enabled plugins' read-only **Model packs**, keyed by `ModelRole` (`Demosaic`, `Upscale`, `InteractiveMask`, `SubjectMask`, `SkyMask`). The active model per selectable role is stored in `AppSettings` (`ModelRegistry`, `ModelRole` in `rohditor-engine`). Everything that develops photos in a session shares the installed demosaic models (`DemosaicModels`, which the pipeline asks through `NeuralModels` in `rohditor-core`): the active one for photos that name none, and any other by the content hash a **Recipe** names. Choosing, installing or removing one counts from the next photo or preview on. A model is loaded in the background when a photo first needs it (`LazyDemosaicer` in `rohditor-neural`), and the two used last stay loaded, so that a **Comparison** of two models loads neither again.

**Model download**:
Fetching one of Rohditor's own models (the Subject and Sky mask models, the default upscale model) into the **Model registry** when the user asks for it in Settings, never on first use. Each file is pinned to a URL and SHA-256 and is checked and loaded before it is moved into place (`ModelDownload`, `ModelRegistry::download` in `rohditor-engine`).

**Ticket**:
The identity on every async preview request, used to drop stale results. It names the document, the **Preview lane**, the revision and the sequence.

### Plugins

**Plugin**:
A bundle with a **Plugin manifest** and contributions, without any UI code. Code contributions use a sandboxed WebAssembly component (`wasm32-wasip2`) through versioned WIT contracts in `wit/`; data-only **Model packs** and **Preset packs** need no component. Its Wasm code on the CPU is the **CPU reference** for what it does; a faster **GPU path** for it must match it. See `docs/decisions/0001-plugin-architecture.md`.
_Avoid_: extension, add-on, module

**Plugin bundle snapshot**:
An immutable copy of a **Plugin** bundle used by loaded runtimes and queued **Model pack** listings. Regular files live in a content-addressed plugin-cache directory, or a temporary directory when no cache is available; each user keeps the snapshot alive so an update or removal cannot change its assets. Wasmtime's compilation cache is separate. This is unrelated to a photo **Snapshot**.

**Model pack**:
A data-only **Plugin contribution** declared with `[[models]]`, an `id` and a bundle-relative `path` to a `.dtmodel` archive or unpacked **Model package**. The host validates and runs it with ONNX Runtime, not Wasm. A plugin containing only model packs needs no `plugin.wasm`. Enabled packs appear in the **Model registry** as read-only choices attributed to their plugin, with ids `plugin:<plugin-id>:<contribution-id>`; disabling or removing the plugin withdraws those choices without changing recipes or already generated masks. Archives are extracted into the plugin cache, not the user model directory.

**Preset pack**:
A data-only **Plugin contribution** declared with `[[presets]]`, an `id` and a bundle-relative `path` to one **Preset** `.json` file or a folder of them, in the same format as the user's own preset files (read with `Preset::from_json`, so a file that fails the schema or `EditRecipe::validate` is skipped and reported, not fatal). A plugin containing only preset packs needs no `plugin.wasm`. Enabled packs list their presets next to the user's, read-only and attributed to their plugin, with the key `plugin:<plugin-id>:<contribution-id>[:<file name>]`; they are never saved into the user's presets folder. Disabling or removing the plugin hides them, and photos that took one keep its edits, because applying a preset copies values into the **Recipe** (`PluginRegistry::preset_packs` in `rohditor-engine`). A `path` with a `SKILL.md`, or a folder with one directly inside `path`, is a **Style skill** the pack shares with agents; its `preset.json` is not listed as a preset.

**Plugin manifest**:
The `rohditor-plugin.toml` of a **Plugin**: its id, version, the API version it targets, its **Capabilities** and its **Plugin contributions** with their declared controls.
_Avoid_: plugin config, plugin.json

**Plugin host**:
The part of Rohditor that loads, validates and runs **Plugins** with Wasmtime: manifest checks, tiling, time and memory limits, cancellation and disabling a faulty plugin (`crates/plugin`, `rohditor-plugin`).
_Avoid_: plugin runtime, plugin manager

**Plugin registry**:
The installed **Plugins** the app runtime found in the plugins folder (`<data dir>/plugins/<id>/`, the folder named after the plugin's id), each with its status: enabled, disabled by the user (saved in the settings; a new plugin starts enabled), **Approval required** until its capabilities are accepted, unable to load (with the reason), or off for the rest of the session after a fault (`PluginRegistry` in `rohditor-engine`).
_Avoid_: plugin list, plugin manager

**Plugin SDK**:
The Rust library plugin authors build **Plugins** with (`sdk/rohditor-plugin-sdk`, `rohditor-plugin-sdk`): bindings for the WIT contract, tile and parameter helpers, `export_plugin!`, which dispatches each call to an adjustment by its **Plugin contribution** id, and `export_formats!` and `export_commands!`, which do the same for an **Export format plugin** and a **Command plugin**. It lives in its own `wasm32-wasip2` workspace under `sdk/` with the starter template and the reference plugins, outside the host workspace.
_Avoid_: guest library, plugin API crate

**Plugin contribution**:
One extension point a **Plugin** provides, declared as a table in its **Plugin manifest** with its own `id`: an adjustment, command, export format, preset pack or model pack. One plugin can make several.
_Avoid_: plugin feature, hook

**Export format plugin**:
A **Plugin** with an `[[export]]` contribution: a file format for **Export** beyond the built-in ones, with a label, file extensions, bit depths and declared controls. It gets the finished image, the ICC profile and the metadata the user allows, and returns the bytes of the file (`Plugin::encode` in `rohditor-plugin`); Rohditor writes them, so the plugin never touches the disk and a failed or cancelled export leaves no file. It can decline a photo with a message without being switched off. Export settings and presets keep the plugin's id, the contribution and the option values (`PluginFormat` in `rohditor-core`), and an export whose plugin is missing, off or has changed the format does not start.
_Avoid_: export plugin, encoder plugin, codec

**Command plugin**:
A **Plugin** with a `[[command]]` contribution: a named action that looks at a photo and changes its settings, never its pixels. It gets the values of the photo's numbers by **Parameter name**, its capture data and a **Scene proxy**, and returns a patch of `(name, value)` pairs (`Plugin::run_command` in `rohditor-plugin`). The patch is applied as a whole or not at all, on top of edits made while the command ran, as one undo step (`command_photo` and `apply_changes` in `rohditor-engine`). It runs in the background from the command palette, or over several photos with `rohditor-cli command`, one photo per call, and can decline a photo with a message without being switched off.
_Avoid_: macro, script, action plugin

**Scene proxy**:
The small picture a **Command plugin** measures: the whole photo upright and uncropped, at most 1024 px on the long edge, **Scene-linear** in the **Working space** with the edit's white balance and RAW settings but no later one (`render_scene_proxy` in `rohditor-core`).
_Avoid_: thumbnail, preview

**Plugin edit**:
One use of a plugin adjustment in a **Recipe**: its instance id (unique in the recipe, so the same adjustment can be used twice), the plugin's id, the **Plugin contribution**, the plugin version it was made with, whether it is on, and its parameter values (`PluginEdit` in `rohditor-edit`). The recipe keeps them in execution order and never drops one: an edit whose plugin is missing, not running, of another version or unable to use the stored values stays as it is, and the engine warns about it (`PluginEditWarning`, `PluginRegistry::check_recipe` in `rohditor-engine`). The Develop panel shows each one as a section with the declared controls, in the **Plugins** group. Together they are the Plugins **Section**; a blend mixes the numbers of the same instance and switches everything else at half strength. The **Before** takes them from the baseline.
_Avoid_: plugin instance, plugin layer, plugin settings

**Plugin stage**:
Where in the pipeline a plugin adjustment runs, declared by its `stage` field. The only one so far is `rendered`: **Working space** tiles after the per-pixel global and local adjustments (including base rendering) and before **Presence** and **Effects**, so it sees rendered values, not **Scene-linear** ones. `scene-linear` and `display` are reserved. It runs on the CPU only (`PluginSet` on `CpuPipeline`, `apply_plugin_edits` in `rohditor-core`): a recipe with a switched-on **Plugin edit** counts as a CPU-only stage (`cpu_only_stage_reason`), so its preview and **Export** take the CPU path. A GPU render never silently drops an active plugin: it runs it, or makes an observable **Fallback** (a GPU-required export fails). A plugin that faults stops its current render before partial output is published, then is skipped on subsequent renders. During a gesture (dragging a slider, mask or brush), a fit **Preview** with two or more running **Plugin edits** runs them at half its size (`PluginSet::for_dragging`), and the exact one follows when it ends. A fit **Preview** keeps the frame before the stage and one inside the chain (`PluginStageCache`), so while one plugin parameter keeps changing, the plugins before it do not run again.
_Avoid_: plugin slot, hook point

**Capability**:
Access beyond pure computation that a **Plugin** declares in its **Plugin manifest** and the user accepts before installation or when an update adds it. Accepted stable names are stored per plugin in `AppSettings`; a discovered plugin with unaccepted capabilities has an **Approval required** status and none of its contributions load. The default is none; so far only `bundle-read` (read-only access to the plugin's own folder) exists.
_Avoid_: permission, entitlement

### Library

**Document**:
The engine's open photo, with its edit session, decoded frame and preview state.
_Avoid_: project, file (say "photo" in user-facing text)

**Catalog**:
Folder scanning and thumbnails. The thumbnail of an unedited photo is its **Embedded preview**, so browsing never decodes a sensor; only an **Edited thumbnail** does.

**Edited thumbnail**:
The thumbnail of a photo whose **Sidecar** holds a **Recipe**: a small CPU **Render** of it, without the detail settings that cannot be seen at that size, and with **Optics** applied after the reduction instead of before it (`CpuPipeline::render_thumbnail` in `rohditor-core`). The catalog worker makes it in the background, photos on screen first, and shows the **Embedded preview** until then. It is cached by a fingerprint of the recipe, so undoing an edit finds the earlier thumbnail again (`EditFingerprint` in `rohditor-catalog`).

**Rating**:
Zero to five stars a photo is given in the library, with the keys 0 to 5 or by clicking its stars. Like the **Color label** it is library metadata, not an edit: it is stored in the **Sidecar** beside the **Recipe** but never in it, so it stays out of rendering and the preview cache (`PhotoMarks` in `rohditor-sidecar`).
_Avoid_: score, stars (in code)

**Color label**:
One of Red, Yellow, Green, Blue or Purple given to a photo in the library (keys 6 to 9 for the first four; the same key again takes it away). The library can show only the photos with at least some stars and a given label (`MarksFilter` in `rohditor-catalog`).
_Avoid_: color tag, flag

**Pick flag**:
Whether culling kept a photo (Picked, key P), dropped it (Rejected, key X) or has not decided yet (Unflagged, key U). Library metadata like the **Rating**, stored with it in the **Sidecar** (`PickFlag` in `PhotoMarks`). Rejected photos are faded in the filmstrip, and the marks filter can show only one flag. Nothing is deleted: rejected photos are only marked. Rejected photos are faded in the gallery too. With auto-advance on (a setting, on by default), rating, labelling or flagging a single photo by key moves on to the next photo shown, so a shoot is culled with one key per photo: the editor opens it, the gallery puts its cursor on it; a multi-selection is marked in place (`LibraryState::after_marking` and `after_marking_cursor` in `rohditor-engine`).
_Avoid_: pick, reject flag, keep/discard

**Photo metadata**:
What the user wrote about a photo: title, caption, **Keywords**, creator and copyright. Library metadata like the **Rating**, stored with it in the **Sidecar** and never in the **Recipe** (`PhotoMetadata`, `load_photo_metadata` and `update_photo_metadata` in `rohditor-sidecar`). The Metadata section of the develop panel edits it, for all selected photos at once: it shows what they have in common (`SharedMetadata`), and a change sets a text on all of them but only adds and removes **Keywords**, so that each photo keeps its others (`MetadataChange`, `describe_photos`). An **Export** writes it as XMP Dublin Core properties and as the matching EXIF tags, unless its choices leave it out; where the photo names no creator or copyright, the defaults from the settings (`ExportCredits`) are used. The capture fields of the RAW file (camera, lens, exposure) are a separate choice.
_Avoid_: tags, IPTC data, description (that is one name of the caption)

**Keyword**:
One word or phrase of the **Photo metadata** that says what is in a photo; the **Index** searches them. Kept once each, whatever the case. A photo whose keywords were never set here shows those of its **XMP sidecar**; from then on its own win, even when they are all taken away.
_Avoid_: tag

**Library folder**:
A root folder the user added to the library (in Settings or the file tree) whose subfolders are scanned in the background to populate the **Index** (`LibraryFile::roots` in `rohditor-engine`). A folder that is not mounted at the moment (such as an unplugged drive) stays in the list and keeps its indexed rows until it comes back or the user removes the root.
_Avoid_: watched folder, watched directory

**Index**:
The rebuildable SQLite cache (`catalog.sqlite` in the app data directory, `AppDirs::catalog_index`) storing file paths, size and modification stamps, capture metadata read from RAW headers (with no sensor decode), and marks and keywords read from **Sidecars** (`CatalogIndex`, `IndexQuery` in `rohditor-catalog`, background worker `IndexCoordinator` in `rohditor-engine`). Sidecars remain the source of truth: deleting the database or changing its schema rebuilds it from the **Library folders** and sidecars with no loss.
_Avoid_: catalog database (as a separate concept from the sidecars), metadata store

**Album**:
A named list of photos from any folder that only refers to them. It can be linked to a folder by a **Publish target**. The Albums tab lists each album with its photos below it, as a tree (`AlbumTree` in `rohditor-engine`).

**Smart collection**:
A named search query (`IndexQuery`) saved in `<config>/smart_collections/` (`SmartCollection`, `SmartCollectionStore` in `rohditor-engine`), listed beside **Albums**. It runs against the **Index** and refreshes automatically whenever the index changes, showing its matching photos in the **Gallery** like a folder or album.
_Avoid_: saved search, dynamic album, virtual album

**Gallery**:
The folder, album, search or **Smart collection** shown as a grid of thumbnails in the main area, instead of the editor with its viewport and filmstrip; `G` shows it, and `E`, Enter or a double click opens the photo at the cursor in the editor. The selection, filter and order are the library's, shared with the filmstrip. The cursor is the photo last clicked, or else the open one; the arrow keys move it in rows and select the photo it lands on (`GalleryPanel` in the desktop app, `grid_step` and `LibraryState::step_cursor` in `rohditor-engine`).
_Avoid_: grid view, library view, contact sheet

### Agents

**MCP server**:
Rohditor's tools for AI agents over the Model Context Protocol (`crates/mcp`, `rohditor-mcp`), started with `rohditor-cli mcp`, or `rohditor-desktop mcp` for the running app: list photos (including the desktop's active photo and selection), read their metadata, render previews and measure them, read and change their edits by named parameter, copy **Sections** from one photo to others, fit photos' tone curves to a reference photo's tones (`match_tone`, with `match_tone_curve` in `rohditor-look`), list, apply and save **Presets**, step `undo`/`redo` through its own edits on a live host, and **Export** photos once the user has confirmed (MCP elicitation; a client that cannot ask is refused unless the server was started with `--allow-export`). Existing files are skipped or renamed, never replaced. Its prompt `edit_like_reference` tells an agent how to edit photos like a reference photo with these tools, and its **Editing skill** teaches how to approach any edit. Its tools are written against a **Photo host**. When the desktop app has "Allow agents to edit photos" turned on, it listens on a per-user local socket (`AppDirs::mcp_socket`, `SocketServer`) and `rohditor-cli mcp` forwards to it instead of starting a separate headless host. `rohditor-desktop mcp` opens no window and only forwards, so it fails when the app is not listening.
_Avoid_: agent API, AI server

**Editing skill**:
The general skill `edit-photos` built into the **MCP server** (`crates/mcp/skills/edit-photos/SKILL.md`), which teaches an agent how to edit photos with its tools: look first, the order to work in, how to read `photo_stats`, which tool fits which job, editing a series, and when to stop. An agent gets it through MCP's Skills extension (`skills/list`, `skills/get`; the resource `rohditor://skills/edit-photos/SKILL.md`) or, where its client does not support that, as the same text from the tool `get_editing_guide`. Unlike a **Style skill** it holds no look and no settings, and the user cannot change it.
_Avoid_: photo-editing skill, tutorial, system prompt

**Style skill**:
A named look an agent can find and apply: a folder `<config directory>/style-skills/<name>/` in the open Agent Skills layout, with `SKILL.md` (front matter `name`, which is the folder's name, and `description`; then the instructions on when to use it and what to keep per photo), `preset.json` (a **Preset**) and an `examples/` folder of before/after images. A folder that fails a check is skipped and reported, never fatal (`StyleSkills` in `rohditor-engine`). The **MCP server** lists them with `list_style_skills`, reads one with `get_style_skill`, applies one with `apply_style` (like `apply_preset`), and serves each as the prompt `style-<name>` as the resources `rohditor://style-skills/<name>/...`, and through MCP's Skills extension beside the **Editing skill** (one whose front matter is not valid YAML, or whose files are larger than 16 MiB together, is left out there only). The agent makes a new one from one to four edited photos with `save_style_skill` (guided by the prompt `create_style_skill`): the **Preset** is the average of the photos' **Sections** (`average_sections` in `rohditor-edit`), the examples are the photos rendered before and after, and an existing skill is never replaced. Enabled **Preset packs** share style skills too, read-only; one whose name is already taken is skipped and reported.
_Avoid_: look pack, agent skill (that is the general format)

**Photo host**:
Where the **MCP server**'s tools find photos (`PhotoHost` in `rohditor-mcp`): it lists them, reads their metadata, **Sidecar** marks and **Recipe**, renders them, gives each photo's default recipe, lists the user's **Presets** with those of enabled **Preset packs** and saves new ones (the headless host uses the editor's presets folder), and exports photos (the headless host through the engine's batch export, `check_export` and `export`). The tools name a **Virtual copy** by its photo's path plus `.copy-<n>` (`photo_path`), and it is a photo of its own to them: a path never stands for whichever version is open. A tool changes a photo only by handing the host a pure function from the current recipe to the next one, which the host validates and keeps (`change_recipe`). The headless host (`HeadlessHost`, `Roots`) serves the RAW files below the root folders given on the command line and saves to their **Sidecars**; the live host (`LiveHost`, `LiveApp`) inside the desktop app applies changes to the active **Document** through `EditSession` as labelled undo steps (and writes **Sidecars** for non-open photos through the app so the two never overwrite each other).
_Avoid_: backend, photo provider

**Agent**:
An AI agent program that speaks the Agent Client Protocol (ACP) over its stdin and stdout, which Rohditor starts so the user can chat with it about their photos: Claude, Codex or Gemini CLI through their ACP adapters, or a command of the user's own (`known_agents`, `AgentServer` in `rohditor-agent`; the choice is saved in the settings). Rohditor gives it the **MCP server** as its tools and a short system prompt, and no file system or terminal (`AgentConnection`).
_Avoid_: assistant, bot, AI client

**Agent thread**:
One conversation with an **Agent** (an ACP session), modelled on Zed's agent threads: the user's messages, the agent's streamed replies and reasoning, its tool calls with their status and the permission requests the user answers, and its plan (`AgentThread` in `rohditor-agent`). A thread can be resumed later when the agent supports it (`session/load`).
_Avoid_: chat, conversation, session (that is the agent's own record of it)

### Desktop app

**Photo tab**:
One open photo in the tab bar above the viewport (`OpenTabs` in `rohditor-engine`). Only the active tab's photo is loaded as the **Document**; activating another tab saves the current edits and reloads that photo, so inactive tabs cost no memory.
_Avoid_: open file, buffer

**Agent panel**:
The dock right of the left dock (files and albums) where the user chats with an **Agent** about their photos, laid out like Zed's agent panel: the **Agent thread** with its messages, foldable reasoning and tool calls (a run of calls in a row shares one card that folds to a summary line once the run is over; the previews the agent rendered stay shown inline), the permission requests to answer, the plan above the message box, the agent to use, and a list of threads to switch to or resume (`AgentPanel` in `rohditor-desktop`). It starts the agent the first time it is shown, with `rohditor-desktop mcp` as the agent's **MCP server**, and so needs "Allow agents to edit photos" on; it asks for that and for the choice of agent first. A status bar button and Ctrl+? (⌘? on macOS) show and hide it, apart from the left dock.
_Avoid_: chat panel, assistant, sidebar

**Color theme**:
The desktop's palette: the hue its panels and text lean toward, its accent color, and the app icon shown in the title bar (the installed desktop icon is always Violet). Violet (the default), Ocean, Citrus or Ember. It never tints the photo's neutral surround (`ColorTheme` in `rohditor-engine`'s settings).
_Avoid_: skin, color scheme

### Phone app

**Phone app**:
The app for viewing photos and making light edits on a phone. There are two: the Swift app in `apps/ios` for the iPhone, and the older Flutter app in `apps/mobile` for Android, which gets no new features. The state of the Swift app is in the Swift package `RohditorKit`, and its views in `App/`. The names below are the same in both unless a folder is given. The Rust crate `rohditor-phone` does all image work, reached through UniFFI from Swift and through `rohditor-mobile` from Dart; Swift and Dart only draw the UI and the finished pixels. It shows a folder of **Smart previews**, **Sidecars** and **Shared LUTs**, not RAW files: a library with a page for each folder, which has the subfolders with their cover and photo count at the top and the folder's own photos whole in rows below (`FolderContents` in `rohditor-phone`, read by `FolderReader`), and a viewer that opens one photo at a time, where it is edited with the sliders of its **Adjustment sections** (`AdjustmentSlider` in `apps/ios/App/Edit/Adjust`), on Android with the **Dial**. A photo grows out of its place in the library when it opens and goes back there when it closes, also under the finger that swipes it down (the zoom transition of iOS, and `PhotoFlight` in `apps/mobile/lib/viewer`). A swipe or the **Phone filmstrip** goes to the other photos of the open folder, in the order of the library; only the open photo and the two beside it are in memory (`ViewedPhoto`). It does not show the **Rating** and **Color label**, and leaves them as they are in the **Sidecar**. Photos and **Virtual copies** whose own **Pick flag** is rejected are not listed, and count in no folder. A folder without a photo at any depth is not listed either. It is called a folder, not an **Album**, which can hold photos from any folder. Holding a finger on the open photo shows its **Before** against the default recipe, labeled "Original". What it can change are all settings that apply after the **Smart preview** (`Adjustment` in `rohditor-phone`), on the iPhone also the crop, **Straighten**, quarter turns and mirroring (`CropTool` in `RohditorKit`, `CropCanvas` in `rohditor-phone`); the rest of the **Recipe** passes through unchanged. A photo, or several that are selected in the library, can also be shared to other apps as JPEGs at the size of their **Smart previews**. Every change is saved to the **Sidecar** at once. It signs in to OneDrive in the browser and lets the user choose the folder that holds the photos (`OneDriveAccount`), for **Sync**. While the app is open, `PhotoSync` keeps that folder synced: when the app opens or comes back, after a change to a photo, when the library is pulled down, and again after a failure. While it is not, the phone runs the same in the background (`BackgroundSync`): once after the app was left, on Android as soon as there is a connection, and then every few hours, on Android on Wi-Fi and on iOS when the system allows it, for a few seconds each time. One sync is a `CloudSync` in `rohditor-phone`. A **Smart preview** beyond the space the user gives them stays in the cloud until its photo or its folder is opened, and then takes the place of those not used for longest, whose photos keep their last thumbnail (`KeptThumbnails`). The open photo is read again when a sync brought another edit of it. Rust does not know the sign-in: it gets an access token from the app.
_Avoid_: mobile client, companion app

**Phone filmstrip**:
The row of small thumbnails below the open photo in the viewer of the **Phone app** (`Filmstrip` in `apps/mobile/lib/viewer` and in `apps/ios/App/Viewer`), with the open photo larger in the middle. It moves along with a swipe, and dragging it or tapping a thumbnail goes to another photo. A photo whose **Smart preview** is still in the cloud is only downloaded once it stays open for a moment.

**Adjustment section**:
One of the parts that the iPhone app shows its adjustments in, each with a place in the bar of the edit page (`AdjustmentSection` in `RohditorKit`): Light (exposure, contrast, highlights, shadows, whites, blacks), Color (temperature, tint, saturation, vibrance, the color mixer in a panel of its own, which has the sliders of one color at a time, and the switch for black and white) and Effects (texture, clarity, dehaze, vignette). It is only for the layout and its reset, and not a **Section** of the **Recipe**: the **Effects** there have no presence sliders.
_Avoid_: tab, group

**Dial**:
The control for one value at a time in the **Phone app**: for **Straighten** on the iPhone, and for the adjustments on Android (`Dial` in `apps/ios/App/Edit` and in `apps/mobile/lib/edit`): a ruler that moves with the finger under a fixed mark, relative to where the value is. It gives a haptic tick for each line, and catches at the value that a reset gives (`AdjustmentState::initial` for an adjustment).
_Avoid_: slider, wheel
