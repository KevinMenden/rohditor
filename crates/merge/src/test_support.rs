//! Synthetic bursts: a scene that is photographed from a moved and turned camera. The
//! benchmark uses this file too.

use std::sync::Arc;

use rohditor_image::Orientation;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};

/// Levels of a 14-bit camera.
pub(crate) const BLACK: f32 = 512.0;
pub(crate) const WHITE: f32 = 16_383.0;
/// The raw value of a sample outside the active area. It holds no light and must never reach a merge.
const MASKED: u16 = 0;

/// Where the active area of a synthetic photo lies and what black level each site has.
#[derive(Clone, Copy)]
pub(crate) struct Layout {
    /// The active area; the whole sensor when `None`.
    pub(crate) active: Option<ImageRect>,
    /// The black level of the four sites of a 2x2 block: top left, top right, bottom left and
    /// bottom right, counted from the sensor's corner.
    pub(crate) black: [f32; 4],
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            active: None,
            black: [BLACK; 4],
        }
    }
}

/// Deterministic Gaussian noise (SplitMix64 and Box-Muller).
pub(crate) struct Gauss(pub(crate) u64);

impl Gauss {
    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        (mixed(self.0) >> 11) as f64 / (1_u64 << 53) as f64
    }

    pub(crate) fn next(&mut self) -> f32 {
        let (u, v) = (self.uniform().max(1e-12), self.uniform());
        ((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()) as f32
    }
}

fn mixed(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// One photo of the synthetic scene. Lengths are in photosites.
#[derive(Clone, Copy)]
pub(crate) struct Scene {
    /// How far the image moved on the sensor.
    pub(crate) shift: [f32; 2],
    /// How far it turned around its center.
    pub(crate) degrees: f32,
    /// The standard deviation of the noise at white. It falls with the square root of the light.
    pub(crate) noise: f32,
    pub(crate) seed: u64,
    /// Length of a horizontal camera shake.
    pub(crate) shake: f32,
    /// How strongly the scene varies; 0 is an even gray.
    pub(crate) contrast: f32,
    /// Center of a disc that is not part of the scene.
    pub(crate) disc: Option<[f32; 2]>,
    pub(crate) disc_light: f32,
    /// How far the part of the scene inside [`PATCH`] moved on its own.
    pub(crate) patch_shift: [f32; 2],
    /// How much light falls on the scene; above 1, parts of it clip.
    pub(crate) light: f32,
}

/// A part of the scene that can move: its left, top, right and bottom edges.
pub(crate) const PATCH: [f32; 4] = [180.0, 260.0, 500.0, 460.0];

pub(crate) const DISC_RADIUS: f32 = 40.0;

impl Default for Scene {
    fn default() -> Self {
        Self {
            shift: [0.0, 0.0],
            degrees: 0.0,
            noise: 0.0,
            seed: 1,
            shake: 0.0,
            contrast: 1.0,
            disc: None,
            disc_light: 0.7,
            patch_shift: [0.0, 0.0],
            light: 1.0,
        }
    }
}

impl Scene {
    /// Where the thing at (`x`, `y`) in the unmoved photo is in this one.
    pub(crate) fn moved(&self, [x, y]: [f32; 2], width: usize, height: usize) -> [f32; 2] {
        let center = [width as f32 / 2.0, height as f32 / 2.0];
        let (sin, cos) = self.degrees.to_radians().sin_cos();
        let (x, y) = (x - center[0], y - center[1]);
        [
            cos * x - sin * y + center[0] + self.shift[0],
            sin * x + cos * y + center[1] + self.shift[1],
        ]
    }

    /// The photo as an RGGB mosaic with the default layout.
    pub(crate) fn frame(&self, width: usize, height: usize) -> RawFrame {
        self.frame_with(width, height, Layout::default())
    }

    /// The photo as an RGGB mosaic. Samples outside the active area are masked.
    pub(crate) fn frame_with(&self, width: usize, height: usize, layout: Layout) -> RawFrame {
        let active = layout.active.unwrap_or(ImageRect {
            x: 0,
            y: 0,
            width,
            height,
        });
        let mut gauss = Gauss(self.seed);
        let mosaic: Arc<[u16]> = self
            .samples(width, height)
            .enumerate()
            .map(|(i, light)| {
                // The noise is drawn for masked samples too, so that the photo's noise does not
                // depend on its layout.
                let noisy = light + self.noise * light.max(0.01).sqrt() * gauss.next();
                let (x, y) = (i % width, i / width);
                if !is_active(active, x, y) {
                    return MASKED;
                }
                let black = layout.black[y % 2 * 2 + x % 2];
                // The sensor clips at white.
                (black + noisy * (WHITE - black)).round().clamp(0.0, WHITE) as u16
            })
            .collect();
        RawFrame {
            info: info(width, height, active, layout.black),
            row_stride: width,
            mosaic,
        }
    }

    /// The light on every photosite, without noise or clipping.
    pub(crate) fn samples(&self, width: usize, height: usize) -> impl Iterator<Item = f32> + '_ {
        let center = [width as f32 / 2.0, height as f32 / 2.0];
        let (sin, cos) = self.degrees.to_radians().sin_cos();
        let steps = self.shake.ceil().max(1.0) as usize;
        (0..width * height).map(move |i| {
            let (x, y) = (i % width, i / width);
            // Back to the unmoved scene.
            let moved_x = x as f32 + 0.5 - center[0] - self.shift[0];
            let moved_y = y as f32 + 0.5 - center[1] - self.shift[1];
            let own = [
                cos * moved_x + sin * moved_y + center[0],
                cos * moved_y - sin * moved_x + center[1],
            ];
            let own = self.behind_patch(own);
            let channel = x % 2 + y % 2;
            let light = (0..steps)
                .map(|step| self.light_at([own[0] + step as f32, own[1]], channel))
                .sum::<f32>();
            self.light * light / steps as f32
        })
    }

    /// The place of the unmoved scene that is seen at a position once the patch has moved.
    fn behind_patch(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let source = [x - self.patch_shift[0], y - self.patch_shift[1]];
        let [left, top, right, bottom] = PATCH;
        if (left..right).contains(&source[0]) && (top..bottom).contains(&source[1]) {
            source
        } else {
            [x, y]
        }
    }

    fn light_at(&self, [x, y]: [f32; 2], channel: usize) -> f32 {
        if let Some([center_x, center_y]) = self.disc
            && (x - center_x).hypot(y - center_y) < DISC_RADIUS
        {
            return self.disc_light;
        }
        // Broad shapes down to details of a few photosites.
        let texture = 0.5 * bumps(x / 90.0, y / 90.0, 1)
            + 0.3 * bumps(x / 25.0, y / 25.0, 2)
            + 0.2 * bumps(x / 8.0, y / 8.0, 3);
        let gain = [0.5, 1.0, 0.7][channel];
        gain * (0.35 + self.contrast * 0.6 * (texture - 0.5))
    }
}

/// Smooth random bumps from 0 to 1, about one per unit.
fn bumps(x: f32, y: f32, seed: u64) -> f32 {
    let (column, row) = (x.floor(), y.floor());
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (u, v) = (smooth(x - column), smooth(y - row));
    let corner = |dx: i64, dy: i64| {
        let key = (column as i64 + dx).wrapping_mul(73_856_093)
            ^ (row as i64 + dy).wrapping_mul(19_349_663);
        (mixed(key as u64 ^ (seed << 48)) >> 48) as f32 / 65_535.0
    };
    let top = corner(0, 0) * (1.0 - u) + corner(1, 0) * u;
    let bottom = corner(0, 1) * (1.0 - u) + corner(1, 1) * u;
    top * (1.0 - v) + bottom * v
}

fn is_active(area: ImageRect, x: usize, y: usize) -> bool {
    (area.x..area.x + area.width).contains(&x) && (area.y..area.y + area.height).contains(&y)
}

fn info(width: usize, height: usize, active: ImageRect, black: [f32; 4]) -> RawFileInfo {
    // One black level stays one value, as most cameras record it.
    let black_levels = if black.iter().all(|level| *level == black[0]) {
        LevelPattern {
            values: vec![black[0]],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 1,
        }
    } else {
        LevelPattern {
            values: black.to_vec(),
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        }
    };
    RawFileInfo {
        format: "TEST".to_owned(),
        make: "Test".to_owned(),
        model: "Camera".to_owned(),
        clean_make: "Test".to_owned(),
        clean_model: "Camera".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width,
        height,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
        decoded_bits_per_sample: 16,
        compression: None,
        active_area: Some(active),
        crop_area: None,
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: "RGGB".to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels,
        white_levels: vec![WHITE],
        as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: Vec::new(),
        orientation: Orientation::Normal,
        capture: CaptureMetadata::default(),
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}
