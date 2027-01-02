//! The **Before** of a before/after comparison.

use rohditor_edit::EditRecipe;

/// The recipe a before/after comparison shows as "before": the development of
/// `baseline` (the photo's default recipe, or the recipe it was opened with),
/// with the settings of `current` that the two images must share.
///
/// - Geometry and optics, so both images frame the same pixels and a split
///   view lines up.
/// - The RAW-stage and detail settings (highlight handling, demosaic method, false color, noise
///   reduction, capture sharpening, defringe), so both renders share one
///   reconstruction instead of doubling the sensor work.
///
/// What comes from `baseline` is the development itself: white balance, camera
/// profile, rendering, light, color, presence, mask layers, retouch spots and
/// plugin adjustments. The fitted
/// camera look is kept when both use the same camera profile, as it was fitted
/// for that profile and `baseline` would otherwise fall back to the typical
/// look.
///
/// So the before is not literally the old recipe when the user changed a
/// shared setting: it shows the photo as it looked with the baseline's
/// development but the current framing and detail work.
#[must_use]
pub fn before_recipe(current: &EditRecipe, baseline: EditRecipe) -> EditRecipe {
    let mut before = EditRecipe {
        raw: current.raw,
        demosaic: current.demosaic.clone(),
        optics: current.optics.clone(),
        false_color: current.false_color,
        noise_reduction: current.noise_reduction,
        capture_sharpening: current.capture_sharpening,
        defringe: current.defringe,
        geometry: current.geometry.clone(),
        ..baseline
    };
    if before.rendering.camera_tone.is_none()
        && before.color.camera_profile == current.color.camera_profile
    {
        before.rendering.camera_tone = current.rendering.camera_tone.clone();
    }
    before
}

#[cfg(test)]
mod tests {
    use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
    use rohditor_edit::{
        CameraProfileSelection, DemosaicMethod, HighlightMethod, LensProfileSelection,
        LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint, MaskShape,
        NormalizedCropRect, PluginEdit, PluginParamValue, RenderingProfileSelection, RetouchMode,
        RetouchSpot, WhiteBalance,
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
        recipe.raw.highlights.method = HighlightMethod::Clip;
        recipe.demosaic = Some(DemosaicMethod::Rcd);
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
    fn the_before_keeps_framing_and_reconstruction_but_not_the_development() {
        let current = edited();
        let default = default_recipe(None);
        let before = before_recipe(&current, default.clone());

        assert_eq!(before.geometry, current.geometry);
        assert_eq!(before.optics, current.optics);
        assert_eq!(before.raw, current.raw);
        assert_eq!(before.demosaic, current.demosaic);
        assert_eq!(before.noise_reduction, current.noise_reduction);

        assert_eq!(before.light, default.light);
        assert_eq!(before.color, default.color);
        assert_eq!(before.rendering, default.rendering);
        assert_ne!(before, current);
    }

    #[test]
    fn an_unedited_photo_is_its_own_before() {
        let default = default_recipe(None);
        assert_eq!(before_recipe(&default, default.clone()), default);
    }

    #[test]
    fn the_fitted_camera_look_is_kept_only_for_the_same_camera_profile() {
        let mut current = edited();
        current.rendering.camera_tone = Some(rohditor_edit::CameraTone::static_fallback());
        let before = before_recipe(&current, default_recipe(None));
        assert_eq!(before.rendering.camera_tone, current.rendering.camera_tone);

        current.color.camera_profile = CameraProfileSelection::Matrix(matrix_profile());
        let before = before_recipe(&current, default_recipe(None));
        assert_eq!(before.rendering.camera_tone, None);
    }

    /// `current` and `baseline` differ in every group, so each assertion says which side
    /// a group comes from.
    #[test]
    fn every_group_comes_from_the_side_that_owns_it() {
        let mut current = edited();
        current.optics.profile = LensProfileSelection::Automatic;
        current.false_color.steps = 2;
        current.capture_sharpening.enabled = true;
        current.defringe.purple_amount = 0.5;
        current.presence.clarity = 0.4;
        current.local.layers.push(layer(1));
        current.retouch.spots.push(RetouchSpot {
            mode: RetouchMode::Heal,
            points: vec![MaskPoint { x: 0.3, y: 0.4 }],
            radius: 0.02,
            feather: 0.5,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.1, y: 0.0 },
        });

        let mut baseline = default_recipe(None);
        baseline.light.exposure_ev = -0.5;
        baseline.color.saturation = 0.2;
        baseline.color.white_balance = WhiteBalance::TemperatureTint {
            temperature: 4_800.0,
            tint: -0.1,
        };
        baseline.rendering.profile = RenderingProfileSelection::RohditorNeutral;
        baseline.presence.texture = 0.3;
        baseline.local.layers.push(layer(2));
        baseline.raw.highlights.method = HighlightMethod::Off;
        baseline.noise_reduction.luminance = 0.9;
        baseline.optics.profile = LensProfileSelection::Off;
        baseline.geometry.crop = None;

        let before = before_recipe(&current, baseline.clone());

        // Shared with the edit.
        assert_eq!(before.raw, current.raw);
        assert_eq!(before.optics, current.optics);
        assert_eq!(before.geometry, current.geometry);
        assert_eq!(before.false_color, current.false_color);
        assert_eq!(before.noise_reduction, current.noise_reduction);
        assert_eq!(before.capture_sharpening, current.capture_sharpening);
        assert_eq!(before.defringe, current.defringe);

        // The development of the baseline.
        assert_eq!(before.light, baseline.light);
        assert_eq!(before.color, baseline.color);
        assert_eq!(before.rendering, baseline.rendering);
        assert_eq!(before.presence, baseline.presence);
        assert_eq!(before.local, baseline.local);
        assert_eq!(before.retouch, baseline.retouch);
        assert_eq!(before.schema_version, baseline.schema_version);
    }

    #[test]
    fn plugin_adjustments_come_from_the_baseline() {
        let plugin = |instance_id: &str, gain: f32| PluginEdit {
            instance_id: instance_id.to_owned(),
            plugin_id: "bw.mixer".to_owned(),
            contribution: "mixer".to_owned(),
            plugin_version: "1.0".to_owned(),
            enabled: true,
            params: [("gain".to_owned(), PluginParamValue::Number(gain))].into(),
        };
        let mut current = edited();
        current.plugins = vec![plugin("added", 0.9), plugin("kept", 0.7)];
        let mut baseline = default_recipe(None);
        baseline.plugins = vec![plugin("kept", 0.2)];

        assert_eq!(
            before_recipe(&current, baseline.clone()).plugins,
            baseline.plugins
        );
        // A baseline without plugins shows the photo without them.
        assert!(
            before_recipe(&current, default_recipe(None))
                .plugins
                .is_empty()
        );
    }

    fn layer(id: u32) -> MaskLayer {
        MaskLayer {
            id,
            name: format!("Layer {id}"),
            enabled: true,
            opacity: 1.0,
            refine: Default::default(),
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Linear(LinearGradient {
                    start: MaskPoint { x: 0.2, y: 0.5 },
                    end: MaskPoint { x: 0.8, y: 0.5 },
                }),
            }],
            settings: LocalSettings::default(),
        }
    }
}
