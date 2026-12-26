# Named Parameters

The settings a **Command plugin** gets in `photo.settings` and can return as `change`s (see
[Commands](README.md#8-commands)). Values are those of the **Recipe**: a panel can show them scaled,
for example contrast `0.25` as `+25`. A name keeps its meaning when Rohditor changes how it saves
edits.

`crates/edit` has a test that fails when a row here is missing or out of date.

| Name | Range | Unit | What it does |
| --- | --- | --- | --- |
| `white-balance.temperature` | 2000 to 25000 | kelvin | White balance temperature the photo is corrected for: higher values make it warmer. |
| `white-balance.tint` | -1 to 1 |  | White balance tint: positive is more magenta, negative more green. |
| `light.exposure` | -5 to 5 | stops | Overall brightness change in stops. |
| `light.contrast` | -1 to 1 |  | Tonal contrast around the midtones. |
| `light.highlights` | -1 to 1 |  | Brightens or recovers the bright tones. |
| `light.shadows` | -1 to 1 |  | Brightens or deepens the dark tones. |
| `light.whites` | -1 to 1 |  | Moves the white point: the brightest tones. |
| `light.blacks` | -1 to 1 |  | Moves the black point: the darkest tones. |
| `presence.texture` | -1 to 1 |  | Local contrast of fine detail; negative softens it. |
| `presence.clarity` | -1 to 1 |  | Local contrast of midtone structure; negative softens it. |
| `presence.dehaze` | -1 to 1 |  | Removes haze; negative adds it. |
| `color.saturation` | 0 to 2 |  | Saturation of every color: 0 is black and white, 1 unchanged. |
| `color.vibrance` | -1 to 1 |  | Saturation weighted toward the muted colors, sparing skin tones. |
| `highlight-reconstruction.clip-threshold` | 0.5 to 1.5 |  | Level, relative to the sensor's white level, above which the Clip highlight method clips; used only when that method is selected. |
| `highlight-reconstruction.detection-threshold` | 0.5 to 1.5 |  | Level, relative to the sensor's white level, above which the Opposed highlight method treats a sample as clipped; used only when that method is selected. |
| `noise-reduction.chroma` | 0 to 1 |  | Strength of color noise reduction. |
| `noise-reduction.luminance` | 0 to 1 |  | Strength of luminance noise reduction. |
| `noise-reduction.luminance-detail` | 0 to 1 |  | How much fine texture luminance noise reduction keeps; needs luminance noise reduction above 0. |
| `noise-reduction.neural` | 0 to 1 |  | How much of the noise the neural demosaic removed stays removed: 1 all of it, 0 none; used only with the neural demosaic. |
| `capture-sharpening.amount` | 0 to 1 |  | Strength of capture sharpening; 0 switches it off. |
| `capture-sharpening.radius` | 0.3 to 1.2 | source pixels | Size of the detail capture sharpening restores; needs an amount above 0. |
| `capture-sharpening.noise-protection` | 0 to 1 |  | How much capture sharpening spares noisy flat areas; needs an amount above 0. |
| `false-color.steps` | 0 to 5 | whole number | Passes of false-color (moiré) suppression; each removes more color from fine patterns. |
| `defringe.purple.amount` | 0 to 1 |  | Strength of removing purple fringes along edges. |
| `defringe.purple.hue-start` | 0 to 360 | degrees | Start of the hue range treated as purple fringing; the range spans 10° to 90°. |
| `defringe.purple.hue-end` | 0 to 360 | degrees | End of the hue range treated as purple fringing; the range spans 10° to 90°. |
| `defringe.green.amount` | 0 to 1 |  | Strength of removing green fringes along edges. |
| `defringe.green.hue-start` | 0 to 360 | degrees | Start of the hue range treated as green fringing; the range spans 10° to 90°. |
| `defringe.green.hue-end` | 0 to 360 | degrees | End of the hue range treated as green fringing; the range spans 10° to 90°. |
| `effects.vignette.amount` | -1 to 1 |  | Post-crop vignette: negative darkens the edges, positive brightens them. |
| `effects.vignette.midpoint` | 0 to 1 |  | Where the vignette falloff is half way, from near the centre (0) to past the edges (1). |
| `effects.vignette.roundness` | -1 to 1 |  | Vignette shape: -1 a rounded rectangle, 0 an ellipse following the frame, 1 a circle. |
| `effects.vignette.feather` | 0 to 1 |  | Width of the vignette falloff, from hard (0) to gradual (1). |
| `effects.vignette.highlight-protection` | 0 to 1 |  | How much a darkening vignette spares bright areas. |
| `effects.grain.amount` | 0 to 1 |  | Strength of the film grain. |
| `effects.grain.size` | 0 to 1 |  | Size of the film grain, from finest (0) to coarsest (1). |
| `effects.grain.roughness` | 0 to 1 |  | Roughness of the film grain, from smooth (0) to rough (1). |
| `color.hsl.red.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.red.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.red.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.orange.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.orange.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.orange.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.yellow.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.yellow.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.yellow.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.green.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.green.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.green.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.aqua.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.aqua.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.aqua.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.blue.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.blue.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.blue.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.purple.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.purple.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.purple.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.hsl.magenta.hue` | -1 to 1 |  | Hue shift of one color mixer color: ±1 moves it 45° toward its neighbouring hues. |
| `color.hsl.magenta.saturation` | -1 to 1 |  | Saturation of one color mixer color. |
| `color.hsl.magenta.luminance` | -1 to 1 |  | Brightness of one color mixer color. |
| `color.grading.shadows.red` | -1 to 1 |  | Strength of one RGB channel in the tint of the shadows. |
| `color.grading.midtones.red` | -1 to 1 |  | Strength of one RGB channel in the tint of the midtones. |
| `color.grading.highlights.red` | -1 to 1 |  | Strength of one RGB channel in the tint of the highlights. |
| `color.grading.shadows.green` | -1 to 1 |  | Strength of one RGB channel in the tint of the shadows. |
| `color.grading.midtones.green` | -1 to 1 |  | Strength of one RGB channel in the tint of the midtones. |
| `color.grading.highlights.green` | -1 to 1 |  | Strength of one RGB channel in the tint of the highlights. |
| `color.grading.shadows.blue` | -1 to 1 |  | Strength of one RGB channel in the tint of the shadows. |
| `color.grading.midtones.blue` | -1 to 1 |  | Strength of one RGB channel in the tint of the midtones. |
| `color.grading.highlights.blue` | -1 to 1 |  | Strength of one RGB channel in the tint of the highlights. |
| `color.black-and-white.red` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.orange` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.yellow` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.green` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.aqua` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.blue` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.purple` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
| `color.black-and-white.magenta` | -1 to 1 |  | How bright one color becomes in black and white: positive lighter, negative darker; used only while black and white mode is on. |
