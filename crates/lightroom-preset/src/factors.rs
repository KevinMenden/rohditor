//! How strongly a Lightroom slider acts in Rohditor: the one table of all conversion factors.
//!
//! **Every number here is an estimate**, judged by eye on a few photos and not measured against
//! Lightroom. To replace one, export a photo from Lightroom with only that slider moved and fit
//! the factor to the picture. Copying the numbers one to one is known to look bad: Rohditor's
//! highlights, shadows and grain are much stronger.

/// Recipe units for one unit of a slider that goes from -100 to 100.
const fn per_hundred(factor: f32) -> f32 {
    factor / 100.0
}

pub(crate) const CONTRAST: f32 = per_hundred(0.5);
pub(crate) const HIGHLIGHTS: f32 = per_hundred(0.5);
pub(crate) const SHADOWS: f32 = per_hundred(0.5);
pub(crate) const WHITES: f32 = per_hundred(0.5);
pub(crate) const BLACKS: f32 = per_hundred(0.5);

pub(crate) const TEXTURE: f32 = per_hundred(0.5);
pub(crate) const CLARITY: f32 = per_hundred(0.5);
pub(crate) const DEHAZE: f32 = per_hundred(0.5);

/// Added to 1, the neutral saturation.
pub(crate) const SATURATION: f32 = per_hundred(1.0);
pub(crate) const VIBRANCE: f32 = per_hundred(1.0);

/// Of the color mixer.
pub(crate) const MIXER_HUE: f32 = per_hundred(0.7);
pub(crate) const MIXER_SATURATION: f32 = per_hundred(1.0);
pub(crate) const MIXER_LUMINANCE: f32 = per_hundred(1.0);
pub(crate) const BLACK_AND_WHITE_MIX: f32 = per_hundred(0.7);

/// From the saturation of a tint (0 to 100) to the distance from the middle of our wheel.
pub(crate) const GRADING: f32 = per_hundred(1.5);

pub(crate) const GRAIN_AMOUNT: f32 = per_hundred(0.4);
pub(crate) const GRAIN_SIZE: f32 = per_hundred(1.0);
pub(crate) const GRAIN_ROUGHNESS: f32 = per_hundred(1.0);

/// Of a vignette that brightens. One that darkens has a formula of its own (`vignette_amount`).
pub(crate) const VIGNETTE_BRIGHTEN: f32 = per_hundred(0.5);
/// Midpoint, roundness, feather and highlights.
pub(crate) const VIGNETTE_SHAPE: f32 = per_hundred(1.0);
