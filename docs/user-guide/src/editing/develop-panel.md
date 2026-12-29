# Develop panel

The Develop panel holds every adjustment for the whole photo: light, color, detail, effects,
camera and lens.

![The Develop panel with the Tone and Color sliders next to a photo](../images/develop-panel.png)

## How to use it

1. Open a photo and press <kbd>E</kbd>, or click the sliders icon at the top right.
2. Click **Auto** next to **Tone** to set the tone from the photo itself, or start from the defaults.
3. Set **Exposure** first, then bring back detail with **Highlights** and **Shadows**.
4. Fix the color under **White balance**: click its pipette (<kbd>W</kbd>), then something gray in
   the photo.
5. Work down the panel. Click the title of a section or a whole group to open or close it.

## What is where

| Group | Use it for |
| --- | --- |
| **Light** | Brightness, contrast, [tone curve](tone-curve.md), texture, clarity and dehaze |
| **Color** | White balance, saturation, single colors (Color mixer), color grading, [LUTs](luts.md) and [black and white](black-and-white.md) |
| **Detail** | [Demosaic](demosaic.md), noise reduction, sharpening and false color |
| **Effects** | Vignette and film grain |
| **Camera & lens** | Color profile, highlight reconstruction, lens corrections and color fringes |
| **Plugins** | The [adjustments of plugins](../plugins/plugin-adjustments.md), once one is installed |
| **Photo** | [Presets](presets-and-copy-paste.md), [snapshots](snapshots.md), [metadata](../library/photo-metadata.md) and how the photo was taken |

## Tips

- Drag anywhere on a slider. Hold <kbd>Shift</kbd> to drag finer, or click the number to type it.
- Double-click a slider to reset it. The arrow in a section's title resets the section, and
  **Reset** the whole photo.
- A dot marks each section you changed, and a closed group with changes in it. **Edited only** hides
  everything else.
- Some sliders and switches only appear once they do something, such as the sharpening **Radius**
  when **Amount** is above 0. The search finds them before that too.
- <kbd>Ctrl</kbd>+<kbd>F</kbd> searches the adjustments by name.
- Blown highlights are rebuilt from the colors around them (**Method**: **Reconstruct**, under
  **Highlight reconstruction**). Choose **Clip** to cut them to plain white instead.
- Judge noise reduction and sharpening at full size (<kbd>Ctrl</kbd>+<kbd>1</kbd>).
- To change only a part of the photo, use [local adjustments](local-adjustments.md).
