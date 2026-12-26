# Working with pixels

This page is for adjustments. The exact rules are in [the contract](../../wit/README.md).

## What a pixel is

Each pixel is three `f32` numbers, red, green and blue, in linear Rec.2020 with a D65 white point.
Linear means that twice the number is twice the light: middle gray is near 0.18, white is 1.0.

Numbers are **not limited to 0 to 1**:

- **Below 0**: very saturated colors. `powf`, `sqrt` and `ln` turn these into `NaN`, so take care of
  them first, for example with `v.max(0.0)` or by keeping the sign apart:
  `v.abs().powf(p).copysign(v)`.
- **Above 1**: bright parts in an HDR export or in the Neutral profile. Do not clamp to 1, or you remove
  them.

One `NaN` or infinite number in your answer counts as a [fault](testing-and-sharing.md#faults).
`luminance(rgb)` from the SDK gives the brightness of a pixel.

An HDR export runs your code twice, once for the normal picture and once for the brighter one, with the
same controls. Below 0.5 both pictures are the same, so your answer has to be the same there too. It is
if a pixel's result depends only on its own color and the controls. A blur also reads highlights, which
differ between the two, so darker pixels next to them can come out differently and get a halo in HDR.

## Tiles

Rohditor cuts the photo into tiles of up to 256 × 256 pixels and calls your function for each one, on
several threads and in any order. Your answer must depend only on the tile and the controls. Do not
remember anything between calls, apart from things like a table you loaded once.

`tile.map_core(…)` is right for most code. If you write the loop yourself, return the
`width * height * 3` numbers of the tile, row by row and without its margin.

## Looking at neighboring pixels

Code that reads other pixels, such as a blur, declares how far it looks with
[`margin`](manifest.md#adjustments). The tile then has that many extra pixels on every side. At the edge
of the photo they repeat the last pixel. `tile.padded(px, py)` counts from the corner of the margin, so
pixel `(cx, cy)` of the tile is at `(cx + margin, cy + margin)`.

## Same look at every size

The preview is a small version of the photo, and an export is the full one. A blur of 10 pixels is
strong in the first and hardly visible in the second. So give sizes as a share of the photo's long edge:

```rust
use rohditor_plugin_sdk::{Params, Rgb, Tile, export_plugin};

/// Mixes in the average of the pixels around. The manifest declares `margin = 32` and two
/// sliders from 0 to 1, `radius` and `strength`.
fn soften(tile: &Tile, params: &Params) -> Result<Vec<f32>, String> {
    let long_edge = tile.full_width.max(tile.full_height) as f32;
    let ideal = params.number("radius")? * 0.004 * long_edge;
    // Never read past the margin, and fade out where the radius is less than a pixel.
    let radius = ideal.round().clamp(1.0, tile.margin as f32) as u32;
    let strength = params.number("strength")? * ideal.min(1.0);

    let count = ((2 * radius + 1) * (2 * radius + 1)) as f32;
    Ok(tile.map_core(|rgb, x, y| {
        let (px, py) = (x - tile.x + tile.margin, y - tile.y + tile.margin);
        let mut sum: Rgb = [0.0; 3];
        for qy in py - radius..=py + radius {
            for qx in px - radius..=px + radius {
                let near = tile.padded(qx, qy);
                sum = [0, 1, 2].map(|c| sum[c] + near[c]);
            }
        }
        [0, 1, 2].map(|c| rgb[c] + strength * (sum[c] / count - rgb[c]))
    }))
}

export_plugin!("soften" => soften);
```

The largest margin is 64 pixels, so on a large photo a wide radius reaches the limit and looks smaller
than in the preview. Choose the largest radius with that in mind. This loop is short, not fast: blur
rows and columns one after the other for a real plugin.

For a position in the photo, use `(x as f32 + 0.5) / tile.full_width as f32`. The photo is still uncropped and
not yet turned upright at this point, so a vignette made this way does not follow the crop.

## Speed

An adjustment runs on the processor for every change of a slider. Work that is the same for each
pixel, such as reading `params`, belongs before `map_core`.
