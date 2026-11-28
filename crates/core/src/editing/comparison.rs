//! The "before" of a before/after comparison.

use rohditor_edit::EditRecipe;

/// The recipe a before/after comparison shows as "before": the photo's
/// `default` development, with the settings of `current` that the two images
/// must share.
///
/// - Geometry and optics, so both images frame the same pixels and a split
///   view lines up.
/// - The RAW-stage and detail settings (highlight reconstruction, false
///   colour, noise reduction, capture sharpening, defringe), so both renders
///   share one reconstruction instead of doubling the sensor work.
///
/// What remains different is the development itself: white balance, camera
/// profile, rendering, light, colour, presence and mask layers. The fitted
/// camera look is kept when both use the same camera profile, as it was fitted
/// for that profile and the default would otherwise fall back to the typical look.
#[must_use]
pub fn comparison_reference(current: &EditRecipe, default: EditRecipe) -> EditRecipe {
    let mut reference = EditRecipe {
        raw: current.raw,
        optics: current.optics.clone(),
        false_color: current.false_color,
        noise_reduction: current.noise_reduction,
        capture_sharpening: current.capture_sharpening,
        defringe: current.defringe,
        geometry: current.geometry.clone(),
        ..default
    };
    if reference.rendering.camera_tone.is_none()
        && reference.color.camera_profile == current.color.camera_profile
    {
        reference.rendering.camera_tone = current.rendering.camera_tone.clone();
        reference.rendering.camera_chroma = current.rendering.camera_chroma;
    }
    reference
}

#[cfg(test)]
mod tests {
    use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
    use rohditor_edit::{
        CameraProfileSelection, HighlightMethod, LensProfileSelection, NormalizedCropRect,
        WhiteBalance,
    };
    use rohditor_image::Orientation;

    use super::*;
    use crate::default_recipe;

    fn matrix_profile() -> MatrixCameraProfile {
        MatrixCameraProfile {
            format_version: 1,
            source_sha256: "c".repeat(64),
            name: "Comparison fixture".to_owned(),
            camera_model: "Camera".to_owned(),
            copyright: None,
            calibrations: vec![MatrixCalibration {
                illuminant: CalibrationIlluminant::D65,
                xyz_to_camera: [[1.1, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                forward_camera_to_xyz_d50: None,
                hue_sat_map: None,
            }],
            look_table: None,
            tone_curve: None,
        }
    }

    fn edited() -> EditRecipe {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = 1.25;
        recipe.color.saturation = -0.3;
        recipe.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 7_100.0,
            tint: 0.15,
        };
        recipe.raw.highlights.method = HighlightMethod::Opposed;
        recipe.noise_reduction.luminance = 0.4;
        recipe.optics.profile = LensProfileSelection::Off;
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.1,
            top: 0.05,
            right: 0.8,
            bottom: 0.9,
        });
        recipe.geometry.orientation_override = Some(Orientation::Rotate90);
        recipe
    }

    #[test]
    fn the_reference_keeps_framing_and_reconstruction_but_not_the_development() {
        let current = edited();
        let default = default_recipe(None);
        let reference = comparison_reference(&current, default.clone());

        assert_eq!(reference.geometry, current.geometry);
        assert_eq!(reference.optics, current.optics);
        assert_eq!(reference.raw, current.raw);
        assert_eq!(reference.noise_reduction, current.noise_reduction);

        assert_eq!(reference.light, default.light);
        assert_eq!(reference.color, default.color);
        assert_eq!(reference.rendering, default.rendering);
        assert_ne!(reference, current);
    }

    #[test]
    fn an_unedited_photo_is_its_own_reference() {
        let default = default_recipe(None);
        assert_eq!(comparison_reference(&default, default.clone()), default);
    }

    #[test]
    fn the_fitted_camera_look_is_kept_only_for_the_same_camera_profile() {
        let mut current = edited();
        current.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        let reference = comparison_reference(&current, default_recipe(None));
        assert_eq!(
            reference.rendering.camera_tone,
            current.rendering.camera_tone
        );

        current.color.camera_profile = CameraProfileSelection::Matrix(matrix_profile());
        let reference = comparison_reference(&current, default_recipe(None));
        assert_eq!(reference.rendering.camera_tone, None);
    }
}
