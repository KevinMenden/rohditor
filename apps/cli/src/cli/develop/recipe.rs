//! The edit recipe the `develop` arguments describe, before the RAW file is decoded.

use anyhow::{Context, Result, bail};
use rohditor_camera_profile::parse_dcp_file;
use rohditor_edit::{
    CameraProfileSelection, CaptureSharpening, Defringe, EditRecipe, FalseColorSuppression,
    HIGHLIGHT_THRESHOLD_RANGE, HighlightMethod, NoiseReduction, ToneCurve,
};

use super::DevelopArguments;
use super::arguments::{optics_adjustments, white_balance_from_arguments};

/// Map `arguments` onto a validated recipe. The white balance is relative to an unknown as-shot
/// balance here; `develop` resolves it once the RAW file is decoded. Validating now reports
/// malformed input as a recipe error even when the RAW file itself is unreadable.
pub(super) fn recipe_from_arguments(arguments: &DevelopArguments) -> Result<EditRecipe> {
    if arguments.white_balance.is_some()
        && (arguments.temperature.is_some() || arguments.tint != 0.0)
    {
        bail!("--white-balance cannot be combined with --temperature or --tint");
    }
    let mut recipe = EditRecipe {
        optics: optics_adjustments(arguments)?,
        ..EditRecipe::default()
    };
    let camera_profile = arguments
        .camera_profile
        .as_deref()
        .map(parse_dcp_file)
        .transpose()
        .with_context(|| "could not parse the requested camera profile")?;
    if let Some(profile) = camera_profile {
        recipe.color.camera_profile = CameraProfileSelection::Matrix(profile);
    }
    recipe.false_color = FalseColorSuppression {
        steps: arguments.false_color_steps,
    };
    recipe.defringe = Defringe {
        purple_amount: arguments.defringe_purple,
        purple_hue: arguments.defringe_purple_hue,
        green_amount: arguments.defringe_green,
        green_hue: arguments.defringe_green_hue,
    };
    recipe.noise_reduction = NoiseReduction {
        chroma: arguments.chroma_nr,
        luminance: arguments.luma_nr,
        luminance_detail: arguments.luma_nr_detail,
        neural: arguments.neural_denoise,
    };
    recipe.capture_sharpening = CaptureSharpening {
        enabled: arguments.capture_sharpening,
        amount: arguments.capture_amount,
        radius: arguments.capture_radius,
        noise_protection: arguments.capture_noise_protection,
    };
    recipe.rendering.profile = arguments.rendering_profile.into();
    recipe.light.exposure_ev = arguments.exposure;
    recipe.light.contrast = arguments.contrast;
    recipe.light.highlights = arguments.highlights;
    recipe.light.shadows = arguments.shadows;
    recipe.light.whites = arguments.whites;
    recipe.light.blacks = arguments.blacks;
    recipe.light.tone_curve = ToneCurve::through(&arguments.tone_points);
    recipe.color.saturation = arguments.saturation;
    recipe.color.vibrance = arguments.vibrance;
    set_highlight_reconstruction(&mut recipe, arguments);
    recipe.geometry.orientation_override = arguments.orientation.map(Into::into);
    recipe.color.white_balance = white_balance_from_arguments(arguments, None);
    recipe
        .validate()
        .context("could not validate the development recipe")?;
    Ok(recipe)
}

/// The highlight method and its thresholds; the detection threshold only applies to Opposed.
fn set_highlight_reconstruction(recipe: &mut EditRecipe, arguments: &DevelopArguments) {
    let highlights = &mut recipe.raw.highlights;
    highlights.method = arguments.highlight_reconstruction.into();
    highlights.clip.threshold = arguments
        .highlight_clip_threshold
        .unwrap_or(HIGHLIGHT_THRESHOLD_RANGE.neutral);
    match highlights.method {
        HighlightMethod::Opposed => {
            highlights.opposed.detection_threshold = arguments
                .highlight_detection_threshold
                .unwrap_or(HIGHLIGHT_THRESHOLD_RANGE.neutral);
        }
        HighlightMethod::Off | HighlightMethod::Clip => {}
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use rohditor_edit::{HighlightMethod, RenderingProfileSelection};

    use super::*;
    use crate::cli::args::{Cli, Command};

    fn parse(flags: &[&str]) -> DevelopArguments {
        let arguments = ["rohditor-cli", "develop", "input.arw", "output.jpg"]
            .iter()
            .chain(flags);
        let Command::Develop(arguments) = Cli::try_parse_from(arguments)
            .expect("develop arguments should parse")
            .command
        else {
            panic!("expected develop command");
        };
        arguments
    }

    /// The arguments become a recipe without any RAW file.
    #[test]
    fn arguments_map_onto_the_recipe_without_a_raw_file() {
        let recipe = recipe_from_arguments(&parse(&[
            "--exposure",
            "0.5",
            "--contrast",
            "-0.25",
            "--tone-point",
            "0.25,0.2",
            "--chroma-nr",
            "0.3",
            "--capture-sharpening",
            "--rendering-profile",
            "neutral",
            "--highlight-reconstruction",
            "opposed",
            "--highlight-detection-threshold",
            "0.8",
        ]))
        .expect("valid recipe");
        assert_eq!(recipe.light.exposure_ev, 0.5);
        assert_eq!(recipe.light.contrast, -0.25);
        assert_eq!(recipe.light.tone_curve, ToneCurve::through(&[[0.25, 0.2]]));
        assert_eq!(recipe.noise_reduction.chroma, 0.3);
        assert!(recipe.capture_sharpening.enabled);
        assert_eq!(recipe.rendering.profile, RenderingProfileSelection::NEUTRAL);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
    }

    #[test]
    fn tone_points_at_the_edges_move_the_ends() {
        let faded = ["--tone-point", "0,0.1", "--tone-point", "1,0.9"];
        let recipe = recipe_from_arguments(&parse(&faded)).expect("valid recipe");
        assert_eq!(recipe.light.tone_curve.points, [[0.0, 0.1], [1.0, 0.9]]);
    }

    /// Relative multipliers and an absolute temperature are two different white balances.
    #[test]
    fn relative_and_absolute_white_balance_conflict() {
        let error = recipe_from_arguments(&parse(&[
            "--white-balance",
            "1,1,1.1",
            "--temperature",
            "5000",
        ]))
        .expect_err("conflicting white balance");
        assert!(error.to_string().contains("--white-balance"));
    }

    /// A value outside its range fails recipe validation before any decoding.
    #[test]
    fn out_of_range_values_fail_validation() {
        assert!(recipe_from_arguments(&parse(&["--exposure", "9"])).is_err());
    }
}
