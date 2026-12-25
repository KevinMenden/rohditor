use rohditor_edit::{LensProfileSelection, OpticsAdjustments};
use rohditor_image::LinearRgbImage;
use rohditor_optics::{
    Cancellation, CorrectionComponents, EMBEDDED_PROFILE_ID, EmbeddedProfile, LensCorrectionPlan,
    OpticsError, OpticsExecution, OpticsProvenance, OpticsQuery, OpticsService, ProfileRequest,
};
use rohditor_raw::{EmbeddedLensCorrection, RadialFrame, RawFileInfo};

use crate::{CancellationToken, PipelineError, RawCropPolicy};

pub(crate) struct OpticsApplication {
    pub(crate) image: LinearRgbImage<f32>,
    pub(crate) provenance: Option<OpticsProvenance>,
    pub(crate) output_bytes: usize,
    pub(crate) scratch_bytes: usize,
}

impl Cancellation for CancellationToken {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled()
    }
}

/// Convert normalized RAW metadata into the optics domain query.
#[must_use]
pub fn optics_query_from_info(info: &RawFileInfo) -> OpticsQuery {
    OpticsQuery {
        camera_make: info.make.clone(),
        camera_model: info.model.clone(),
        camera_clean_make: info.clean_make.clone(),
        camera_clean_model: info.clean_model.clone(),
        lens_make: info.capture.lens_make.clone(),
        lens_model: info.capture.lens_model.clone(),
        focal_length_mm: info
            .capture
            .focal_length
            .and_then(|value| value.as_f64())
            .map(|value| value as f32),
        aperture_f_number: info
            .capture
            .aperture
            .and_then(|value| value.as_f64())
            .map(|value| value as f32),
        focus_distance_m: info
            .capture
            .focus_distance
            .and_then(|value| value.as_f64())
            .map(|value| value as f32),
    }
}

/// The lens corrections the camera wrote into the photo, for the frame that
/// optics corrects (the recommended RAW crop, which optics requires).
#[must_use]
pub fn embedded_lens_profile(info: &RawFileInfo) -> Option<EmbeddedProfile> {
    let correction = info.embedded_lens_correction.as_ref()?;
    let (center, radius) = embedded_frame(info, correction)?;
    Some(EmbeddedProfile {
        source: correction.source.label().to_owned(),
        camera: format!("{} {}", info.clean_make, info.clean_model),
        center,
        radius,
        distortion: correction
            .distortion
            .as_ref()
            .map(|curve| curve.knots.clone()),
        chromatic_aberration: correction
            .chromatic_aberration
            .as_ref()
            .map(|curves| [curves.red.knots.clone(), curves.blue.knots.clone()]),
        vignetting: correction
            .vignetting
            .as_ref()
            .map(|curve| curve.knots.clone()),
    })
}

/// The optical centre as fractions of the cropped frame, and the radius the
/// curves call 1 in half-diagonals of that frame.
fn embedded_frame(
    info: &RawFileInfo,
    correction: &EmbeddedLensCorrection,
) -> Option<([f64; 2], f64)> {
    let RadialFrame::ActiveArea { center_x, center_y } = correction.frame else {
        return Some(([0.5, 0.5], 1.0));
    };
    let sensor = crate::pipeline::sensor::crop_region;
    let active = sensor(info, RawCropPolicy::ActiveArea).ok()?;
    let crop = sensor(info, RawCropPolicy::Recommended).ok()?;
    let (left, top) = (active.x as f64, active.y as f64);
    let (width, height) = (active.width as f64, active.height as f64);
    let (axis_x, axis_y) = (left + center_x * width, top + center_y * height);
    // DNG normalizes by the farthest corner of the (active-area) image.
    let corners = [
        (left, top),
        (left + width, top),
        (left, top + height),
        (left + width, top + height),
    ];
    let reach = corners
        .into_iter()
        .map(|(x, y)| (x - axis_x).hypot(y - axis_y))
        .fold(0.0, f64::max);
    let (crop_width, crop_height) = (crop.width as f64, crop.height as f64);
    let center = [
        (axis_x - crop.x as f64) / crop_width,
        (axis_y - crop.y as f64) / crop_height,
    ];
    Some((center, reach / (crop_width / 2.0).hypot(crop_height / 2.0)))
}

/// The plan for the recipe's profile choice. `Automatic` takes the
/// embedded corrections when the photo has them, and Lensfun otherwise.
fn resolve_plan(
    service: Option<&OpticsService>,
    info: &RawFileInfo,
    adjustments: &OpticsAdjustments,
    width: usize,
    height: usize,
) -> Result<Option<LensCorrectionPlan>, PipelineError> {
    let requested = requested_components(adjustments);
    let embedded = || embedded_lens_profile(info);
    let request = match &adjustments.profile {
        LensProfileSelection::Off => return Ok(None),
        LensProfileSelection::Embedded => {
            let profile = embedded().ok_or_else(|| PipelineError::Optics {
                reason: "the photo has no embedded lens corrections".to_owned(),
            })?;
            return profile
                .plan(requested, width, height)
                .map(Some)
                .map_err(map_error);
        }
        LensProfileSelection::Automatic => {
            if let Some(profile) = embedded() {
                return profile
                    .plan(requested, width, height)
                    .map(Some)
                    .map_err(map_error);
            }
            ProfileRequest::Automatic
        }
        LensProfileSelection::Lensfun { profile_id } => ProfileRequest::Explicit {
            profile_id: profile_id.clone(),
        },
    };
    let service = service.ok_or_else(|| PipelineError::Optics {
        reason: "the Lensfun database is unavailable; optics must be disabled".to_owned(),
    })?;
    service
        .resolve_plan(
            &optics_query_from_info(info),
            request,
            requested,
            width,
            height,
        )
        .map(Some)
        .map_err(map_error)
}

pub(crate) fn requested_components(adjustments: &OpticsAdjustments) -> CorrectionComponents {
    CorrectionComponents {
        distortion: adjustments.distortion,
        vignetting: adjustments.vignetting,
        chromatic_aberration: adjustments.chromatic_aberration,
    }
}

pub(crate) fn cache_provenance(
    service: Option<&OpticsService>,
    frame: &rohditor_raw::RawFrame,
    recipe: &rohditor_edit::EditRecipe,
    options: crate::RenderOptions,
) -> Option<OpticsProvenance> {
    if matches!(recipe.optics.profile, LensProfileSelection::Off) {
        return None;
    }
    let (width, height) =
        crate::cpu::raw_crop_dimensions(&frame.info, options.raw_crop_policy).ok()?;
    resolve_plan(service, &frame.info, &recipe.optics, width, height)
        .ok()
        .flatten()
        .map(|plan| plan.provenance())
}

pub(crate) fn apply_cancellable(
    service: Option<&OpticsService>,
    info: &RawFileInfo,
    adjustments: &OpticsAdjustments,
    image: LinearRgbImage<f32>,
    cancellation: &CancellationToken,
) -> Result<OpticsApplication, PipelineError> {
    let execution = resolve_execution(service, info, adjustments, image.width(), image.height())?;
    apply_execution_cancellable(execution.as_ref(), image, false, cancellation)
}

pub(crate) fn resolve_execution(
    service: Option<&OpticsService>,
    info: &RawFileInfo,
    adjustments: &OpticsAdjustments,
    width: usize,
    height: usize,
) -> Result<Option<OpticsExecution>, PipelineError> {
    Ok(resolve_plan(service, info, adjustments, width, height)?.map(|plan| plan.execution()))
}

/// `execution` for a shrunk copy of its frame.
pub(crate) fn reduce_execution(
    execution: &OpticsExecution,
    width: usize,
    height: usize,
) -> Result<OpticsExecution, PipelineError> {
    execution.reduced(width, height).map_err(map_error)
}

/// `by_channel` needs a third of the output memory and more time, for the same pixels.
pub(crate) fn apply_execution_cancellable(
    execution: Option<&OpticsExecution>,
    image: LinearRgbImage<f32>,
    by_channel: bool,
    cancellation: &CancellationToken,
) -> Result<OpticsApplication, PipelineError> {
    let Some(execution) = execution else {
        return Ok(OpticsApplication {
            image,
            provenance: None,
            output_bytes: 0,
            scratch_bytes: 0,
        });
    };
    let result = if by_channel {
        execution.apply_by_channel(image, cancellation)
    } else {
        execution.apply_cancellable(image, cancellation)
    }
    .map_err(map_error)?;
    Ok(OpticsApplication {
        image: result.image,
        provenance: Some(result.provenance),
        output_bytes: result.output_bytes,
        scratch_bytes: result.scratch_bytes,
    })
}

fn map_error(error: OpticsError) -> PipelineError {
    match error {
        OpticsError::Cancelled => PipelineError::Cancelled,
        other => PipelineError::Optics {
            reason: other.to_string(),
        },
    }
}

pub(crate) fn matches_recipe(
    provenance: Option<&OpticsProvenance>,
    adjustments: &OpticsAdjustments,
) -> bool {
    match (&adjustments.profile, provenance) {
        (LensProfileSelection::Off, None) => true,
        (LensProfileSelection::Off, Some(_)) => false,
        (_, None) => false,
        (LensProfileSelection::Automatic, Some(provenance)) => {
            provenance.requested == requested_components(adjustments)
        }
        (LensProfileSelection::Embedded, Some(provenance)) => {
            provenance.profile.id == EMBEDDED_PROFILE_ID
                && provenance.requested == requested_components(adjustments)
        }
        (LensProfileSelection::Lensfun { profile_id }, Some(provenance)) => {
            provenance.profile.id == *profile_id
                && provenance.requested == requested_components(adjustments)
        }
    }
}

pub(crate) fn optics_enabled(adjustments: &OpticsAdjustments) -> bool {
    !matches!(adjustments.profile, LensProfileSelection::Off)
}

#[cfg(test)]
#[path = "optics_tests.rs"]
mod tests;
