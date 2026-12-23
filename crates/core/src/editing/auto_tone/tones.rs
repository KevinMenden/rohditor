//! The display codes Auto tone reasons about: those of the histogram, as they were before the
//! recipe's LUT.

use rohditor_color::{linear_srgb_to_srgb, srgb_to_linear_srgb};
use rohditor_edit::EditRecipe;
use rohditor_lut::CubeLut;

use crate::analysis::luminance;
use crate::{Histogram, LutSet};

/// The percentiles of a histogram without the LUT, which is a creative look like a matte black
/// that Auto must not work against.
///
/// A histogram has no colors, so a code is taken to come from a gray.
pub(super) struct Tones<'a> {
    histogram: &'a Histogram,
    luminance: Option<GrayAxis>,
    brightest_channel: Option<GrayAxis>,
}

impl<'a> Tones<'a> {
    /// `luts` are those the histogram was rendered with.
    pub(super) fn new(recipe: &EditRecipe, histogram: &'a Histogram, luts: &LutSet) -> Self {
        let grays = luts.active(recipe).map(|(lut, amount)| {
            std::array::from_fn::<_, 256, _>(|code| look_of_gray(lut, amount, code as u8))
        });
        let axis = |code: fn([u8; 3]) -> u8| grays.and_then(|grays| GrayAxis::new(grays.map(code)));
        Self {
            histogram,
            luminance: axis(|[red, green, blue]| luminance(red, green, blue)),
            brightest_channel: axis(|[red, green, blue]| red.max(green).max(blue)),
        }
    }

    pub(super) fn luminance_percentile(&self, fraction: f32) -> u8 {
        before(
            self.luminance.as_ref(),
            self.histogram.luminance_percentile(fraction),
        )
    }

    /// White whenever the LUT makes the same of white: a LUT that clips hides how bright the photo
    /// was, and Exposure must not take that for room to rise.
    pub(super) fn brightest_channel_percentile(&self, fraction: f32) -> u8 {
        let code = self.histogram.brightest_channel_percentile(fraction);
        match &self.brightest_channel {
            Some(axis) if axis.may_be_white(code) => u8::MAX,
            axis => before(axis.as_ref(), code),
        }
    }
}

fn before(axis: Option<&GrayAxis>, code: u8) -> u8 {
    axis.map_or(code, |axis| axis.before(code))
}

/// The display color the LUT stage makes of a gray.
fn look_of_gray(lut: &CubeLut, amount: f32, code: u8) -> [u8; 3] {
    let gray = f32::from(code) / 255.0;
    let linear = srgb_to_linear_srgb(gray);
    lut.sample([gray; 3]).map(|value| {
        let target = srgb_to_linear_srgb(value.clamp(0.0, 1.0));
        let mixed = linear + amount * (target - linear);
        (linear_srgb_to_srgb(mixed) * 255.0).round() as u8
    })
}

/// What the LUT makes of every gray, never falling, so that it can be undone.
struct GrayAxis([u8; 256]);

impl GrayAxis {
    /// `None` for a LUT that does not get brighter from black to white, like one that inverts,
    /// which is not undone.
    fn new(mut codes: [u8; 256]) -> Option<Self> {
        if codes[255] <= codes[0] {
            return None;
        }
        for index in 1..codes.len() {
            codes[index] = codes[index].max(codes[index - 1]);
        }
        Some(Self(codes))
    }

    fn may_be_white(&self, code: u8) -> bool {
        code >= self.0[255]
    }

    /// The darkest gray that becomes at least `code`; white when none does.
    fn before(&self, code: u8) -> u8 {
        self.0.partition_point(|after| *after < code).min(255) as u8
    }
}
