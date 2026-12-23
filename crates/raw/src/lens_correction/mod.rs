//! Lens corrections that the camera maker wrote into the RAW file.
//!
//! Each supported format is parsed into the same owned description: radial
//! curves over a normalized radius around the optical centre. Raw tag values
//! never leave this module.

mod dng;
mod dng_encode;
mod sony;

use rawler::formats::tiff::Value;
use rawler::formats::tiff::reader::{GenericTiffReader, TiffReader};
use serde::{Deserialize, Serialize};

pub(crate) use dng_encode::dng_opcodes;

/// Where an [`EmbeddedLensCorrection`] was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbeddedCorrectionSource {
    /// Sony ARW `DistortionCorrParams`, `ChromaticAberrationCorrParams` and
    /// `VignettingCorrParams`.
    SonyArw,
    /// DNG `WarpRectilinear` (OpcodeList3) and `FixVignetteRadial`
    /// (OpcodeList2).
    Dng,
}

impl EmbeddedCorrectionSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SonyArw => "Sony ARW",
            Self::Dng => "DNG",
        }
    }
}

/// The optical centre, and the radius that the curves call 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RadialFrame {
    /// The centre of the developed (cropped) frame; radius 1 is half its
    /// diagonal (Sony).
    FrameCenter,
    /// A centre given as fractions of the active area, from its top-left
    /// corner; radius 1 is the distance to its farthest corner (DNG).
    ActiveArea { center_x: f64, center_y: f64 },
}

/// A function of the normalized radius, as `(radius, value)` knots in
/// ascending radius. Values are interpolated linearly between knots and held
/// constant outside them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RadialCurve {
    pub knots: Vec<[f32; 2]>,
}

impl RadialCurve {
    /// Sample `value(radius)` at `count` evenly spaced radii from 0 to 1.
    fn sampled(count: usize, value: impl Fn(f64) -> f64) -> Self {
        let last = (count - 1) as f64;
        Self {
            knots: (0..count)
                .map(|index| {
                    let radius = index as f64 / last;
                    [radius as f32, value(radius) as f32]
                })
                .collect(),
        }
    }

    /// The value at `radius`.
    fn at(&self, radius: f64) -> f64 {
        let knot = |index: usize| self.knots[index].map(f64::from);
        let next = self
            .knots
            .partition_point(|[position, _]| f64::from(*position) <= radius);
        if next == 0 {
            return self
                .knots
                .first()
                .map_or(1.0, |[_, value]| f64::from(*value));
        }
        let [start, value] = knot(next - 1);
        if next == self.knots.len() {
            return value;
        }
        let [end, next_value] = knot(next);
        value + (next_value - value) * (radius - start) / (end - start)
    }

    fn is_finite(&self) -> bool {
        self.knots.iter().flatten().all(|value| value.is_finite())
    }
}

/// The chromatic aberration curves: the red and blue sample radius as a
/// multiple of the green one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChromaticCurves {
    pub red: RadialCurve,
    pub blue: RadialCurve,
}

/// The lens corrections the camera wrote into the file.
///
/// The radius of the distortion and chromatic aberration curves is the one
/// of a pixel of the corrected image; the curves give the radius it is
/// sampled from as a multiple of it. The vignetting curve is a gain the
/// uncorrected pixel at that radius is multiplied by.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedLensCorrection {
    pub source: EmbeddedCorrectionSource,
    pub frame: RadialFrame,
    pub distortion: Option<RadialCurve>,
    pub chromatic_aberration: Option<ChromaticCurves>,
    pub vignetting: Option<RadialCurve>,
}

impl EmbeddedLensCorrection {
    /// `None` when no correction is left, or a curve is not finite.
    fn usable(self) -> Option<Self> {
        let finite = self.distortion.as_ref().is_none_or(RadialCurve::is_finite)
            && self.vignetting.as_ref().is_none_or(RadialCurve::is_finite)
            && self
                .chromatic_aberration
                .as_ref()
                .is_none_or(|curves| curves.red.is_finite() && curves.blue.is_finite());
        let any = self.distortion.is_some()
            || self.chromatic_aberration.is_some()
            || self.vignetting.is_some();
        (finite && any).then_some(self)
    }
}

/// Read the embedded lens corrections of a TIFF-based RAW file, if it has
/// any this module understands.
pub(crate) fn read(tiff: &GenericTiffReader) -> Option<EmbeddedLensCorrection> {
    sony::read(tiff)
        .or_else(|| dng::read(tiff))
        .and_then(EmbeddedLensCorrection::usable)
}

fn tag_value(tiff: &GenericTiffReader, tag: u16) -> Option<&Value> {
    tiff.find_ifds_with_tag(tag)
        .into_iter()
        .find_map(|ifd| ifd.get_entry(tag))
        .map(|entry| &entry.value)
}

/// The 16-bit signed values of a tag, from the first IFD that has it. Some
/// writers type signed values as unsigned shorts, so those are reinterpreted.
fn signed_short_values(tiff: &GenericTiffReader, tag: u16) -> Option<Vec<i16>> {
    match tag_value(tiff, tag)? {
        Value::SShort(values) => Some(values.clone()),
        Value::Short(values) => Some(values.iter().map(|value| *value as i16).collect()),
        _ => None,
    }
}

/// The bytes of an `UNDEFINED` (or `BYTE`) tag, from the first IFD that has
/// it.
fn byte_values(tiff: &GenericTiffReader, tag: u16) -> Option<&[u8]> {
    match tag_value(tiff, tag)? {
        Value::Undefined(bytes) | Value::Byte(bytes) => Some(bytes),
        _ => None,
    }
}
