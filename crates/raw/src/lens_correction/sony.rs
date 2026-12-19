//! Sony ARW lens correction tags (in the RAW SubIFD).
//!
//! Each `*CorrParams` tag starts with its knot count, followed by one value
//! per knot (two blocks, red then blue, for chromatic aberration). The value
//! encodings and the knot radii follow darktable's embedded-metadata lens
//! correction (`src/iop/lens.cc`, `_init_coeffs_md_v2`, GPL like Rohditor).

use rawler::formats::tiff::reader::GenericTiffReader;

use super::{
    ChromaticCurves, EmbeddedCorrectionSource, EmbeddedLensCorrection, RadialCurve, RadialFrame,
    signed_short_values,
};

const VIGNETTING_CORRECTION: u16 = 0x7031;
const VIGNETTING_PARAMS: u16 = 0x7032;
const CHROMATIC_ABERRATION_CORRECTION: u16 = 0x7034;
const CHROMATIC_ABERRATION_PARAMS: u16 = 0x7035;
const DISTORTION_CORRECTION: u16 = 0x7036;
const DISTORTION_PARAMS: u16 = 0x7037;

/// The most knots a Sony curve has.
const MAX_KNOTS: usize = 16;

/// The on/off tag values that say the camera wrote no parameters.
const NO_VIGNETTING_PARAMS: i16 = 511;
const NO_PARAMS: i16 = 255;

/// The raw tag values, before they are decoded.
#[derive(Debug, Default)]
pub(super) struct SonyTags {
    pub(super) distortion: Option<Vec<i16>>,
    pub(super) chromatic_aberration: Option<Vec<i16>>,
    pub(super) vignetting: Option<Vec<i16>>,
}

pub(super) fn read(tiff: &GenericTiffReader) -> Option<EmbeddedLensCorrection> {
    let present = |switch: u16, absent: i16, params: u16| {
        let switch = signed_short_values(tiff, switch);
        let disabled = switch.is_some_and(|values| values.first() == Some(&absent));
        (!disabled)
            .then(|| signed_short_values(tiff, params))
            .flatten()
    };
    parse(&SonyTags {
        distortion: present(DISTORTION_CORRECTION, NO_PARAMS, DISTORTION_PARAMS),
        chromatic_aberration: present(
            CHROMATIC_ABERRATION_CORRECTION,
            NO_PARAMS,
            CHROMATIC_ABERRATION_PARAMS,
        ),
        vignetting: present(
            VIGNETTING_CORRECTION,
            NO_VIGNETTING_PARAMS,
            VIGNETTING_PARAMS,
        ),
    })
}

/// Decode the tags. The distortion tag sets the knot count; a chromatic
/// aberration or vignetting tag with another count is ignored.
pub(super) fn parse(tags: &SonyTags) -> Option<EmbeddedLensCorrection> {
    let distortion = tags.distortion.as_deref()?;
    let count = usize::try_from(*distortion.first()?).ok()?;
    if !(2..=MAX_KNOTS).contains(&count) || distortion.len() <= count {
        return None;
    }
    let radius = |index: usize| (index as f32 + 0.5) / (count - 1) as f32;
    let curve = |values: &[i16], decode: &dyn Fn(f32) -> f32| RadialCurve {
        knots: values
            .iter()
            .enumerate()
            .map(|(index, value)| [radius(index), decode(f32::from(*value))])
            .collect(),
    };

    let distortion_curve = curve(&distortion[1..=count], &|value| {
        value * 2.0_f32.powi(-14) + 1.0
    });
    let chromatic_aberration = tags
        .chromatic_aberration
        .as_deref()
        .filter(|values| {
            values
                .first()
                .and_then(|first| usize::try_from(*first).ok())
                == Some(2 * count)
                && values.len() > 2 * count
        })
        .map(|values| {
            let ratio = |value: f32| value * 2.0_f32.powi(-21) + 1.0;
            ChromaticCurves {
                red: curve(&values[1..=count], &ratio),
                blue: curve(&values[count + 1..=2 * count], &ratio),
            }
        });
    let vignetting = tags
        .vignetting
        .as_deref()
        .filter(|values| {
            values
                .first()
                .and_then(|first| usize::try_from(*first).ok())
                == Some(count)
                && values.len() > count
        })
        .map(|values| {
            // darktable divides by 2^(0.5 - 2^(v / 2^13 - 1)).
            curve(&values[1..=count], &|value| {
                2.0_f32.powf(2.0_f32.powf(value * 2.0_f32.powi(-13) - 1.0) - 0.5)
            })
        });
    Some(EmbeddedLensCorrection {
        source: EmbeddedCorrectionSource::SonyArw,
        frame: RadialFrame::FrameCenter,
        distortion: Some(distortion_curve),
        chromatic_aberration,
        vignetting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_count(count: i16, values: impl IntoIterator<Item = i16>) -> Option<Vec<i16>> {
        Some(std::iter::once(count).chain(values).collect())
    }

    #[test]
    fn knots_are_decoded_and_placed_like_darktable() {
        let tags = SonyTags {
            distortion: with_count(16, (0..16).map(|index| index * -64)),
            chromatic_aberration: with_count(
                32,
                (0..16).map(|_| 2048).chain((0..16).map(|_| -1024)),
            ),
            vignetting: with_count(16, (0..16).map(|index| index * 256)),
        };
        let correction = parse(&tags).expect("valid tags");
        assert_eq!(correction.source, EmbeddedCorrectionSource::SonyArw);
        assert_eq!(correction.frame, RadialFrame::FrameCenter);

        let distortion = correction.distortion.expect("distortion");
        assert_eq!(distortion.knots.len(), 16);
        assert_eq!(distortion.knots[0], [0.5 / 15.0, 1.0]);
        // -960 / 2^14 + 1
        assert_eq!(distortion.knots[15], [15.5 / 15.0, 1.0 - 960.0 / 16_384.0]);

        let chromatic = correction
            .chromatic_aberration
            .expect("chromatic aberration");
        assert_eq!(chromatic.red.knots[3][1], 1.0 + 2048.0 / 2_097_152.0);
        assert_eq!(chromatic.blue.knots[3][1], 1.0 - 1024.0 / 2_097_152.0);

        let vignetting = correction.vignetting.expect("vignetting");
        assert_eq!(vignetting.knots[0][1], 1.0);
        // v = 3840: 2^(2^(3840 / 8192 - 1) - 0.5) brightens the corner.
        let corner = vignetting.knots[15][1];
        assert!((corner - 2.0_f32.powf(2.0_f32.powf(3840.0 / 8192.0 - 1.0) - 0.5)).abs() < 1e-6);
        assert!(corner > 1.0);
    }

    #[test]
    fn mismatched_counts_drop_only_that_correction() {
        let tags = SonyTags {
            distortion: with_count(11, [0; 11]),
            chromatic_aberration: with_count(32, [0; 32]),
            vignetting: with_count(16, [0; 16]),
        };
        let correction = parse(&tags).expect("distortion is valid");
        assert_eq!(
            correction.distortion.map(|curve| curve.knots.len()),
            Some(11)
        );
        assert!(correction.chromatic_aberration.is_none());
        assert!(correction.vignetting.is_none());
    }

    #[test]
    fn short_or_missing_distortion_is_refused() {
        let short = SonyTags {
            distortion: with_count(16, [0; 8]),
            ..SonyTags::default()
        };
        assert!(parse(&short).is_none());
        let too_many = SonyTags {
            distortion: with_count(17, [0; 17]),
            ..SonyTags::default()
        };
        assert!(parse(&too_many).is_none());
        assert!(parse(&SonyTags::default()).is_none());
    }
}
