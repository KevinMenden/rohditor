//! Camera-native white-balance and calibration application stages.

use rayon::prelude::*;
use rohditor_edit::{TEMPERATURE_RANGE, TINT_RANGE, WHITE_BALANCE_MULTIPLIER_RANGE, WhiteBalance};
use rohditor_image::{LinearRgbImage, LinearRgbSpace, WhiteBalanceGains};
#[cfg(feature = "raw")]
use rohditor_raw::RawFileInfo;

use super::common::require_space;
use crate::color::CameraColorTransform;
#[cfg(feature = "raw")]
use crate::color::camera_color_transform;
use crate::white_balance::camera_gains_from_as_shot_coordinates;
use crate::{CancellationToken, PipelineError};

/// Resolve As Shot, relative Manual multipliers, or absolute camera-calibrated
/// Temperature/Tint coordinates into effective camera gains.
#[cfg(feature = "raw")]
pub fn white_balance_gains(
    info: &RawFileInfo,
    selection: WhiteBalance,
) -> Result<WhiteBalanceGains, PipelineError> {
    let unbalanced_camera_to_xyz = if matches!(selection, WhiteBalance::TemperatureTint { .. }) {
        camera_color_transform(info)?.unbalanced_camera_to_xyz
    } else {
        // As-shot and manual relative multipliers do not require a camera
        // matrix. Keep this public helper useful for demosaic-only callers;
        // full pipeline entry points validate the transform separately.
        crate::Matrix3::identity()
    };
    white_balance_gains_from_calibration(
        info.as_shot_white_balance,
        unbalanced_camera_to_xyz,
        selection,
    )
}

/// Resolve white balance using as-shot gains and the selected camera
/// calibration. The compact calibration form is suitable for preview/GPU
/// boundaries that need to evaluate many recipes without retaining RAW
/// metadata or rebuilding image pixels.
pub fn white_balance_gains_from_calibration(
    as_shot_white_balance: [Option<f32>; 4],
    unbalanced_camera_to_xyz: crate::Matrix3,
    selection: WhiteBalance,
) -> Result<WhiteBalanceGains, PipelineError> {
    validate_white_balance_selection(selection)?;
    let as_shot_gains = || {
        let [red, green, blue, _] = as_shot_white_balance;
        if [red, green, blue].iter().all(Option::is_none) {
            return Ok(None);
        }
        let values = [red, green, blue]
            .map(|value| value.filter(|number| number.is_finite() && *number > 0.0));
        let [Some(red), Some(green), Some(blue)] = values else {
            return Err(PipelineError::InvalidMetadata {
                field: "as_shot_white_balance",
                reason: "finite positive R, G, and B multipliers are required".to_owned(),
            });
        };
        Ok(Some(WhiteBalanceGains {
            red: red / green,
            green: 1.0,
            blue: blue / green,
        }))
    };
    let gains = match selection {
        WhiteBalance::TemperatureTint { temperature, tint } => {
            // Without As Shot metadata, retain the same identity-gain
            // anchor as As Shot/Manual and project it through calibration.
            let reference = as_shot_gains()?.unwrap_or_else(WhiteBalanceGains::identity);
            camera_gains_from_as_shot_coordinates(
                unbalanced_camera_to_xyz,
                reference,
                crate::WhiteBalanceCoordinates { temperature, tint },
            )?
        }
        WhiteBalance::AsShot | WhiteBalance::ManualMultipliers { .. } => {
            let mut gains = as_shot_gains()?.unwrap_or_else(WhiteBalanceGains::identity);
            if let WhiteBalance::ManualMultipliers { red, green, blue } = selection {
                gains.red *= red;
                gains.green *= green;
                gains.blue *= blue;
            }
            gains
        }
    };
    gains.validate()?;
    Ok(gains)
}

fn validate_white_balance_selection(selection: WhiteBalance) -> Result<(), PipelineError> {
    let valid = match selection {
        WhiteBalance::AsShot => true,
        WhiteBalance::ManualMultipliers { red, green, blue } => [red, green, blue]
            .into_iter()
            .all(|value| WHITE_BALANCE_MULTIPLIER_RANGE.contains(value)),
        WhiteBalance::TemperatureTint { temperature, tint } => {
            TEMPERATURE_RANGE.contains(temperature) && TINT_RANGE.contains(tint)
        }
    };
    if valid {
        Ok(())
    } else {
        Err(PipelineError::InvalidRecipe {
            field: "color.white_balance",
            reason: "white-balance values are outside their declared finite ranges".to_owned(),
        })
    }
}

pub(crate) fn apply_camera_color_transform_cancellable(
    image: &mut LinearRgbImage<f32>,
    transform: &CameraColorTransform,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    let span = tracing::info_span!(
        "cpu.color_conversion",
        width = image.width(),
        height = image.height(),
        target = "linear Rec.2020/D65"
    );
    let _guard = span.enter();
    cancellation.checkpoint()?;
    require_space(image, LinearRgbSpace::CameraNative)?;
    let width_samples = image.width() * 3;
    let row_stride = image.row_stride();
    image.data_mut().par_chunks_mut(row_stride).try_for_each(
        |row| -> Result<(), PipelineError> {
            cancellation.checkpoint()?;
            for pixel in row[..width_samples].as_chunks_mut::<3>().0 {
                let mut converted = transform
                    .camera_to_linear_rec2020
                    .transform([pixel[0], pixel[1], pixel[2]]);
                if let Some(look) = &transform.profile_look {
                    converted = look.apply(converted);
                }
                pixel.copy_from_slice(&converted);
            }
            Ok(())
        },
    )?;
    cancellation.checkpoint()?;
    image.set_space(LinearRgbSpace::Rec2020D65);
    Ok(())
}

pub(crate) fn apply_white_balance_cancellable(
    image: &mut LinearRgbImage<f32>,
    gains: WhiteBalanceGains,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    cancellation.checkpoint()?;
    gains.validate()?;
    require_space(image, LinearRgbSpace::CameraNative)?;
    let width_samples = image.width() * 3;
    let row_stride = image.row_stride();
    image.data_mut().par_chunks_mut(row_stride).try_for_each(
        |row| -> Result<(), PipelineError> {
            cancellation.checkpoint()?;
            for pixel in row[..width_samples].as_chunks_mut::<3>().0 {
                pixel[0] *= gains.red;
                pixel[1] *= gains.green;
                pixel[2] *= gains.blue;
            }
            Ok(())
        },
    )?;
    cancellation.checkpoint()
}
