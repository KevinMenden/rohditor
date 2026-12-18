//! Lens corrections the camera wrote into the RAW file, as an alternative to
//! a Lensfun profile.
//!
//! The camera's data are radial curves (knots over a normalized radius), not
//! one of the Lensfun polynomial models, and they map an output radius to a
//! source radius directly, so no inversion is needed. A plan resamples them
//! into one [`RadialTable`] that the CPU correction and the GPU twin both
//! read, with the same linear interpolation.

use std::sync::Arc;

use crate::catalog::{hash_f32, hash_text};
use crate::plan::{
    DistortionModel, FingerprintInput, MappingContext, TcaModel, VignettingModel, find_scale,
    plan_fingerprint, validate_dimensions,
};
use crate::{
    CorrectionComponents, DatabaseProvenance, LensCorrectionPlan, LensProfileSummary, OpticsError,
};

/// The profile ID of the embedded corrections in plans and provenance.
pub const EMBEDDED_PROFILE_ID: &str = "embedded";

/// Knots of a [`RadialTable`], evenly spaced from radius 0 to 1.
pub const RADIAL_TABLE_KNOTS: usize = 65;

/// A function of the normalized radius, as `(radius, value)` knots in
/// ascending radius: linear between knots, constant outside them.
pub type RadialKnots = Vec<[f32; 2]>;

/// The lens corrections embedded in one photo, independent of the resolution
/// it is corrected at.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedProfile {
    /// Where the data came from, such as "Sony ARW".
    pub source: String,
    /// The camera, for presentation.
    pub camera: String,
    /// The optical centre as fractions of the frame's width and height.
    pub center: [f64; 2],
    /// The radius the curves call 1, in half-diagonals of the frame.
    pub radius: f64,
    /// Source radius as a multiple of the output radius.
    pub distortion: Option<RadialKnots>,
    /// Red and blue source radius as a multiple of the green one, at the
    /// output radius.
    pub chromatic_aberration: Option<[RadialKnots; 2]>,
    /// The gain a source pixel at a radius is multiplied by.
    pub vignetting: Option<RadialKnots>,
}

impl EmbeddedProfile {
    #[must_use]
    pub const fn available(&self) -> CorrectionComponents {
        CorrectionComponents {
            distortion: self.distortion.is_some(),
            vignetting: self.vignetting.is_some(),
            chromatic_aberration: self.chromatic_aberration.is_some(),
        }
    }

    /// The profile as the frontends list it.
    #[must_use]
    pub fn summary(&self) -> LensProfileSummary {
        LensProfileSummary {
            id: EMBEDDED_PROFILE_ID.to_owned(),
            camera: self.camera.clone(),
            lens: "Camera (embedded)".to_owned(),
            mount: self.source.clone(),
            available: self.available(),
        }
    }

    /// The correction of a `width` × `height` frame.
    pub fn plan(
        &self,
        requested: CorrectionComponents,
        width: usize,
        height: usize,
    ) -> Result<LensCorrectionPlan, OpticsError> {
        validate_dimensions(width, height)?;
        let half_diagonal = (width as f64 / 2.0).hypot(height as f64 / 2.0);
        let radius = self.radius * half_diagonal;
        if !radius.is_finite() || radius <= 0.0 || !self.center.iter().all(|c| c.is_finite()) {
            return Err(OpticsError::InvalidParameter {
                field: "embedded.frame",
                reason: "the optical centre and radius must be finite".to_owned(),
            });
        }
        let norm_scale = 1.0 / radius;
        // Pixel centres sit at integer coordinates, so the frame spans
        // -0.5 ..= width - 0.5.
        let center_x = (self.center[0] * width as f64 - 0.5) * norm_scale;
        let center_y = (self.center[1] * height as f64 - 0.5) * norm_scale;

        let distortion = self.distortion.as_ref().filter(|_| requested.distortion);
        let chromatic = self
            .chromatic_aberration
            .as_ref()
            .filter(|_| requested.chromatic_aberration);
        let vignetting = self.vignetting.as_ref().filter(|_| requested.vignetting);
        let applied = CorrectionComponents {
            distortion: distortion.is_some(),
            vignetting: vignetting.is_some(),
            chromatic_aberration: chromatic.is_some(),
        };
        let table = applied
            .any()
            .then(|| Arc::new(RadialTable::new(distortion, chromatic, vignetting)));
        let distortion = distortion.map(|_| DistortionModel::Embedded);
        let tca = chromatic.map(|_| TcaModel::Embedded);
        let vignetting = vignetting.map(|_| VignettingModel::Embedded);

        let scale = if distortion.is_some() || tca.is_some() {
            find_scale(
                width,
                height,
                MappingContext {
                    norm_scale,
                    norm_unscale: radius,
                    center_x,
                    center_y,
                    scale: 1.0,
                    distortion,
                    tca,
                    table: table.as_deref(),
                },
            )?
        } else {
            1.0
        };
        let database = DatabaseProvenance {
            source: "embedded".to_owned(),
            snapshot: self.source.clone(),
            fingerprint: self.fingerprint(),
        };
        let content_fingerprint = plan_fingerprint(FingerprintInput {
            profile_id: EMBEDDED_PROFILE_ID,
            database_fingerprint: database.fingerprint,
            requested,
            applied,
            width,
            height,
            scale,
            norm_scale,
            center_x,
            center_y,
            distortion,
            tca,
            vignetting,
            table: table.as_deref(),
            fallback: false,
        });
        Ok(LensCorrectionPlan {
            profile: self.summary(),
            database,
            requested,
            applied,
            used_infinity_distance_fallback: false,
            content_fingerprint,
            width,
            height,
            norm_scale,
            norm_unscale: radius,
            center_x,
            center_y,
            scale,
            distortion,
            tca,
            vignetting,
            radial_table: table,
        })
    }

    fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325_u64;
        hash_text(&mut hash, &self.source);
        hash_text(&mut hash, &format!("{:?}{:?}", self.center, self.radius));
        let curves = [
            self.distortion.as_ref(),
            self.chromatic_aberration.as_ref().map(|[red, _]| red),
            self.chromatic_aberration.as_ref().map(|[_, blue]| blue),
            self.vignetting.as_ref(),
        ];
        for curve in curves {
            hash_text(&mut hash, if curve.is_some() { "curve" } else { "none" });
            for value in curve.into_iter().flatten().flatten() {
                hash_f32(&mut hash, *value);
            }
        }
        hash
    }
}

/// The embedded curves of one plan on a uniform radius grid: per knot the
/// distortion multiplier, the red and blue chromatic aberration ratios and
/// the vignetting gain. A curve that is not applied is 1 throughout.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialTable {
    knots: [[f32; 4]; RADIAL_TABLE_KNOTS],
}

impl RadialTable {
    fn new(
        distortion: Option<&RadialKnots>,
        chromatic_aberration: Option<&[RadialKnots; 2]>,
        vignetting: Option<&RadialKnots>,
    ) -> Self {
        let curves = [
            distortion,
            chromatic_aberration.map(|[red, _]| red),
            chromatic_aberration.map(|[_, blue]| blue),
            vignetting,
        ];
        let knots = std::array::from_fn(|index| {
            let radius = index as f32 / (RADIAL_TABLE_KNOTS - 1) as f32;
            curves.map(|curve| curve.map_or(1.0, |knots| evaluate(knots, radius)))
        });
        Self { knots }
    }

    /// The knots, from radius 0 to 1.
    #[must_use]
    pub const fn knots(&self) -> &[[f32; 4]; RADIAL_TABLE_KNOTS] {
        &self.knots
    }

    /// The four curves at a radius, linearly interpolated, and held at the
    /// last knot past radius 1. The GPU shader repeats this arithmetic.
    #[must_use]
    pub fn sample(&self, radius: f32) -> [f32; 4] {
        let last = (RADIAL_TABLE_KNOTS - 1) as f32;
        let position = (radius * last).clamp(0.0, last);
        let index = (position as usize).min(RADIAL_TABLE_KNOTS - 2);
        let blend = position - index as f32;
        let low = self.knots[index];
        let high = self.knots[index + 1];
        std::array::from_fn(|column| low[column] + (high[column] - low[column]) * blend)
    }
}

/// A piecewise-linear curve at `radius`, constant beyond its first and last
/// knots (darktable's `_interpolate_linear_spline`).
fn evaluate(knots: &[[f32; 2]], radius: f32) -> f32 {
    let (Some(first), Some(last)) = (knots.first(), knots.last()) else {
        return 1.0;
    };
    if radius <= first[0] {
        return first[1];
    }
    knots
        .windows(2)
        .find(|pair| radius <= pair[1][0])
        .map_or(last[1], |pair| {
            let [low, high] = [pair[0], pair[1]];
            let span = high[0] - low[0];
            if span <= 0.0 {
                return high[1];
            }
            low[1] + (high[1] - low[1]) * (radius - low[0]) / span
        })
}

#[cfg(test)]
mod tests;
