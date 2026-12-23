//! Frames of a bracket on one scale: the light they recorded, where 1 clips in the base.

use rayon::prelude::*;
use rohditor_image::allocate_zeroed_f32;

use crate::MergeError;
use crate::site_planes::SitePlanes;
use crate::tiles::{TILE, TILE_SAMPLES, TILE_STEP};

/// Between these fractions of white a frame hands over to the darker ones. Noise makes a part of
/// the samples clip a little below white, which leaves the others too dark on average.
pub(super) const FULL_TRUST: f32 = 0.85;
const NO_TRUST: f32 = 0.97;

/// The light on the four photosites of a 2x2 block.
pub(super) type Light = [f32; 4];

/// How far a block can be used, from 0 to 1, by its brightest sample as a fraction of white. One
/// clipped sample rules out the whole block, or its color would change.
pub(super) fn trust(light: Light, white: f32) -> f32 {
    let brightest = light.into_iter().fold(0.0, f32::max) / white;
    ((NO_TRUST - brightest) / (NO_TRUST - FULL_TRUST)).clamp(0.0, 1.0)
}

/// A frame other than the base.
pub(super) struct Exposed<'a> {
    pub(super) planes: &'a SitePlanes<'a>,
    /// How many times brighter it was exposed than the base.
    pub(super) exposure: f32,
    /// The sample that clips, below 1 when its white level is lower than that of the base.
    pub(super) clipping: f32,
}

impl Exposed<'_> {
    /// The brightest light it can record.
    pub(super) fn white(&self) -> f32 {
        self.clipping / self.exposure
    }

    /// The light in tile (`column`, `row`), `shift` away, and whether the block lies in the frame.
    /// Outside, the blocks at the edge of the frame repeat.
    pub(super) fn tile(&self, at: [usize; 2], shift: [i32; 2]) -> [(Light, bool); TILE_SAMPLES] {
        let [left, top] = [0, 1].map(|axis| {
            (at[axis] * TILE_STEP) as isize - TILE_STEP as isize + shift[axis] as isize
        });
        let clamped = |position: isize, length: usize| position.clamp(0, length as isize - 1);
        let across: [isize; TILE] =
            std::array::from_fn(|x| clamped(left + x as isize, self.planes.width()));
        let (first, count) = (across[0], (across[TILE - 1] - across[0]) as usize + 1);
        let mut tile = [([0.0; 4], false); TILE_SAMPLES];
        for (y, blocks) in (top..).zip(tile.as_chunks_mut::<TILE>().0) {
            let own_y = clamped(y, self.planes.height());
            for site in 0..4 {
                let mut samples = [0.0; TILE];
                let row = self.planes.row(site, first as usize, own_y as usize, count);
                for (sample, value) in samples.iter_mut().zip(row) {
                    *sample = value / self.exposure;
                }
                for ((light, _), x) in blocks.iter_mut().zip(across) {
                    light[site] = samples[(x - first) as usize];
                }
            }
            for ((_, inside), (x, own_x)) in blocks.iter_mut().zip((left..).zip(across)) {
                *inside = x == own_x && y == own_y;
            }
        }
        tile
    }
}

/// What is known of one block of the scene.
#[derive(Clone, Copy)]
pub(super) struct Block {
    pub(super) light: Light,
    /// How far the light is known, from 0 where every frame so far clipped to 1.
    pub(super) trust: f32,
    /// The brightest light that the frame it comes from can record.
    pub(super) white: f32,
}

const FIELDS: usize = 6;

impl Block {
    fn load(fields: &[f32; FIELDS]) -> Self {
        let [a, b, c, d, trust, white] = *fields;
        Self {
            light: [a, b, c, d],
            trust,
            white,
        }
    }

    fn store(self, fields: &mut [f32; FIELDS]) {
        let [a, b, c, d] = self.light;
        *fields = [a, b, c, d, self.trust, self.white];
    }

    /// Whether the sample of `site` clipped, so that it says only that there was more light.
    /// Some sensors clip a little below their white level.
    pub(super) fn is_clipped(&self, site: usize) -> bool {
        self.light[site] >= NO_TRUST * self.white
    }

    /// Whether the sample of `site` is so bright that there may have been more light.
    pub(super) fn may_be_clipped(&self, site: usize) -> bool {
        self.light[site] >= FULL_TRUST * self.white
    }
}

/// What the other frames are compared with: the base, and where it clips the darker frames.
pub(super) struct FilledBase {
    blocks: Vec<f32>,
    width: usize,
    height: usize,
}

impl FilledBase {
    pub(super) fn new(base: &SitePlanes) -> Result<Self, MergeError> {
        let (width, height) = (base.width(), base.height());
        let mut blocks = allocate_zeroed_f32(width * height * FIELDS)?;
        (blocks.par_chunks_mut(width * FIELDS).enumerate()).for_each(|(y, row)| {
            let row = row.as_chunks_mut::<FIELDS>().0;
            for site in 0..4 {
                for (block, sample) in row.iter_mut().zip(base.row(site, 0, y, width)) {
                    block[site] = sample;
                }
            }
            for fields in row {
                let light = Block::load(fields).light;
                Block {
                    light,
                    trust: trust(light, 1.0),
                    white: 1.0,
                }
                .store(fields);
            }
        });
        Ok(Self {
            blocks,
            width,
            height,
        })
    }

    /// The blocks of tile (`column`, `row`). `None` for one outside the frame.
    pub(super) fn tile(&self, [column, row]: [usize; 2]) -> [Option<Block>; TILE_SAMPLES] {
        std::array::from_fn(|i| {
            let x = (column * TILE_STEP + i % TILE).checked_sub(TILE_STEP)?;
            let y = (row * TILE_STEP + i / TILE).checked_sub(TILE_STEP)?;
            (x < self.width && y < self.height).then(|| self.block(x, y))
        })
    }

    pub(super) fn block(&self, x: usize, y: usize) -> Block {
        Block::load(&self.blocks.as_chunks::<FIELDS>().0[y * self.width + x])
    }

    /// Replaces every block by `change` of its position and itself.
    pub(super) fn update(&mut self, change: impl Fn(usize, usize, Block) -> Block + Sync) {
        self.blocks
            .par_chunks_mut(self.width * FIELDS)
            .enumerate()
            .for_each(|(y, row)| {
                for (x, fields) in row.as_chunks_mut::<FIELDS>().0.iter_mut().enumerate() {
                    change(x, y, Block::load(fields)).store(fields);
                }
            });
    }
}
