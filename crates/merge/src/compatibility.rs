//! Which photos can be merged with each other.

use rohditor_raw::{CaptureMetadata, RationalValue, RawFileInfo};
use thiserror::Error;

/// Exposures further apart than this many stops are not the same. Cameras store rounded
/// values, and frames of one burst repeat them exactly.
const SAME_EXPOSURE_STOPS: f64 = 0.1;

/// Why a photo cannot be merged with the base photo.
#[derive(Debug, Clone, PartialEq, Error)]
pub enum Mismatch {
    #[error("it was taken with another camera ({other} instead of {base})")]
    Camera { base: String, other: String },
    #[error("its size is {}x{} instead of {}x{}", other.0, other.1, base.0, base.1)]
    Size {
        base: (usize, usize),
        other: (usize, usize),
    },
    #[error("its sensor layout differs")]
    SensorLayout,
    #[error("its samples have {other} bits instead of {base}")]
    BitDepth { base: usize, other: usize },
    #[error("its exposure differs by {stops:.1} stops")]
    Exposure { stops: f64 },
}

/// Checks that `other` can be merged with `base` for less noise: the same camera, size, sensor
/// layout, bit depth and exposure. A bit depth or exposure missing from either file is not compared.
///
/// # Errors
/// The first [`Mismatch`] found.
pub fn check_compatible(base: &RawFileInfo, other: &RawFileInfo) -> Result<(), Mismatch> {
    let camera = |info: &RawFileInfo| format!("{} {}", info.clean_make, info.clean_model);
    if camera(base) != camera(other) {
        return Err(Mismatch::Camera {
            base: camera(base),
            other: camera(other),
        });
    }
    if (base.width, base.height) != (other.width, other.height) {
        return Err(Mismatch::Size {
            base: (base.width, base.height),
            other: (other.width, other.height),
        });
    }
    if base.active_area != other.active_area
        || base.photometric_interpretation != other.photometric_interpretation
    {
        return Err(Mismatch::SensorLayout);
    }
    // The merge relies on the same light giving the same raw value. Some cameras drop from 14 to
    // 12 bits when they shoot fast.
    if let (Some(base), Some(other)) = (base.source_bits_per_sample, other.source_bits_per_sample)
        && base != other
    {
        return Err(Mismatch::BitDepth { base, other });
    }
    if let (Some(a), Some(b)) = (exposure(&base.capture), exposure(&other.capture)) {
        let stops = (b / a).log2().abs();
        if stops > SAME_EXPOSURE_STOPS {
            return Err(Mismatch::Exposure { stops });
        }
    }
    Ok(())
}

/// How bright the camera recorded the scene, up to a constant: time x ISO / aperture².
fn exposure(capture: &CaptureMetadata) -> Option<f64> {
    let positive = |value: Option<RationalValue>| value?.as_f64().filter(|value| *value > 0.0);
    let time = positive(capture.exposure_time)?;
    let iso = capture.iso.filter(|iso| *iso > 0)?;
    // A lens without electronic contacts reports no aperture, in every frame alike.
    let aperture = positive(capture.aperture).unwrap_or(1.0);
    Some(time * f64::from(iso) / (aperture * aperture))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::Scene;

    fn info() -> RawFileInfo {
        let mut info = Scene::default().frame(64, 48).info;
        info.capture.iso = Some(1600);
        info.capture.exposure_time = Some(ratio(1, 50));
        info.capture.aperture = Some(ratio(28, 10));
        info
    }

    fn ratio(numerator: u32, denominator: u32) -> RationalValue {
        RationalValue {
            numerator,
            denominator,
        }
    }

    #[test]
    fn frames_of_one_burst_are_compatible() {
        assert_eq!(check_compatible(&info(), &info()), Ok(()));
        // Half the time at twice the sensitivity is as bright.
        let mut other = info();
        other.capture.iso = Some(3200);
        other.capture.exposure_time = Some(ratio(1, 100));
        assert_eq!(check_compatible(&info(), &other), Ok(()));
        // Nothing to compare.
        other.capture = CaptureMetadata::default();
        assert_eq!(check_compatible(&info(), &other), Ok(()));
    }

    #[test]
    fn each_mismatch_is_named() {
        let mut other = info();
        other.clean_model = "Other".to_owned();
        assert!(matches!(
            check_compatible(&info(), &other),
            Err(Mismatch::Camera { .. })
        ));

        let mut other = info();
        other.width = 62;
        assert_eq!(
            check_compatible(&info(), &other).unwrap_err().to_string(),
            "its size is 62x48 instead of 64x48"
        );

        let mut other = info();
        other.active_area.as_mut().unwrap().x += 2;
        assert_eq!(
            check_compatible(&info(), &other),
            Err(Mismatch::SensorLayout)
        );

        let mut other = info();
        other.source_bits_per_sample = Some(12);
        assert_eq!(
            check_compatible(&info(), &other).unwrap_err().to_string(),
            "its samples have 12 bits instead of 14"
        );

        let mut other = info();
        other.capture.exposure_time = Some(ratio(1, 25));
        assert_eq!(
            check_compatible(&info(), &other).unwrap_err().to_string(),
            "its exposure differs by 1.0 stops"
        );
    }
}
