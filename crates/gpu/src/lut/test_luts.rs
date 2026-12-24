//! The LUTs of the CPU/GPU parity tests, shared by preview and export.

use std::fmt::Write as _;
use std::sync::Arc;

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, LutLook};
use rohditor_lut::CubeLut;

/// Every output channel mixes the input channels differently, so swapped axes show. Values reach
/// past 1.0, where the pipeline clips them.
fn asymmetric([r, g, b]: [f32; 3]) -> [f32; 3] {
    [
        0.75 * r + 0.35 * b * b,
        0.08 + 0.8 * g - 0.25 * r * b,
        0.9 * b.max(0.0).sqrt() * (1.0 - 0.4 * g) + 0.1 * r,
    ]
}

/// The contents of a `.cube` file of `size` over the given domain.
fn cube(size: usize, low: [f32; 3], high: [f32; 3]) -> String {
    let [a, b, c] = low;
    let [x, y, z] = high;
    let mut text = format!("LUT_3D_SIZE {size}\nDOMAIN_MIN {a} {b} {c}\nDOMAIN_MAX {x} {y} {z}\n");
    for index in 0..size * size * size {
        let grid = [index % size, index / size % size, index / (size * size)];
        let [r, g, b] = asymmetric(std::array::from_fn(|axis| {
            low[axis] + (high[axis] - low[axis]) * grid[axis] as f32 / (size - 1) as f32
        }));
        writeln!(text, "{r} {g} {b}").expect("writing to a string");
    }
    text
}

fn hash(size: usize) -> String {
    format!("{size:064x}")
}

/// The sizes in [`test_luts`]: a coarse table whose domain differs per axis and ends inside the
/// range of colors, and the largest table there is.
pub(crate) const LUT_SIZES: [usize; 2] = [4, 65];

/// One LUT for each of [`LUT_SIZES`].
pub(crate) fn test_luts() -> LutSet {
    let files = [
        cube(LUT_SIZES[0], [-0.1, 0.0, 0.05], [1.0, 1.2, 0.9]),
        cube(LUT_SIZES[1], [0.0; 3], [1.0; 3]),
    ];
    LUT_SIZES
        .into_iter()
        .zip(files)
        .fold(LutSet::default(), |luts, (size, file)| {
            let lut = CubeLut::parse(file.as_bytes()).expect("valid file");
            luts.with_lut(hash(size), Arc::new(lut))
        })
}

/// `recipe` with `amount` of the LUT of `size`.
pub(crate) fn with_lut(mut recipe: EditRecipe, size: usize, amount: f32) -> EditRecipe {
    recipe.lut = Some(LutLook {
        name: format!("{size} points"),
        content_hash: hash(size),
        amount,
    });
    recipe
}
