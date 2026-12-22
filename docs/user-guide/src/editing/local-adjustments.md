# Local adjustments

A mask limits adjustments to a part of the photo, such as the sky or a face.

![The Masks panel with a linear gradient over the sky, shown as a tint on the photo](../images/local-adjustments.png)

## How to use it

1. Press <kbd>M</kbd>, or click the mask icon at the top right.
2. Click the kind of mask you want at the top of the **Masks** panel.
3. Make the mask on the photo: drag a gradient, paint with the brush, or click a color.
4. Drag the sliders below the list. They change only what the mask covers.
5. Refine the mask with **Add, subtract or intersect**, which joins another shape to it.

## Which mask to use

| Mask | Good for |
| --- | --- |
| **Linear gradient** | Skies and foregrounds |
| **Radial gradient** | Faces, spots of light |
| **Brush** | Anything irregular |
| **Luminance range**, **color range** | Bright or dark areas, or one color |
| **Subject**, **Sky** | A model finds them for you |
| **Object** | Whatever you click |

Subject and Sky need a model: download it once under **Settings → Neural Models**. It runs on your
computer, and your photos stay there.

## Tips

- <kbd>O</kbd> shows or hides the tint that marks the mask.
- While painting, <kbd>[</kbd> and <kbd>]</kbd> change the brush size, and holding <kbd>Alt</kbd>
  erases.
- The invert button of a shape selects everything outside it.
- Double-click a mask's name to rename it. The eye turns the mask off without deleting it.
- Object selection has no download yet. You need to install a SAM 2.1 model yourself.
