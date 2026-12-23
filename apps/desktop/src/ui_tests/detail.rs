//! Noise reduction, sharpening, moiré and defringe.

use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, Parameter};
use rohditor_engine::open_document::NoiseSuggestion;

use super::*;

fn recipe(harness: &mut Harness) -> EditRecipe {
    harness.with_session(|session, _| {
        let document = session.document().expect("a photo is open");
        document.edits.recipe().clone()
    })
}

/// High enough to show all sections, with the photo's noise estimated.
fn opened_tall(name: &str) -> Option<Harness> {
    let (mut harness, ..) = opened_in(size(px(1440.0), px(1800.0)), name)?;
    harness.wait_until("the noise estimate", |session| {
        settled(session)
            && session.document().is_some_and(|document| {
                matches!(
                    document.noise_suggestion(),
                    NoiseSuggestion::Suggested { .. }
                )
            })
    });
    Some(harness)
}

fn drag(harness: &mut Harness, parameter: Parameter, x: f32) {
    let start = harness.find(&format!("adjustment:{parameter:?}")).center();
    harness.press(start, 1);
    harness.drag_to(start + point(px(x), px(0.0)));
    harness.release(start + point(px(x), px(0.0)));
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn auto_restores_the_suggested_noise_reduction() {
    let Some(mut harness) = opened_tall("noise") else {
        return;
    };
    let chroma = |harness: &mut Harness| recipe(harness).noise_reduction.chroma;
    let suggested = chroma(&mut harness);
    let edited = Parameter::ChromaNoiseReduction;
    drag(&mut harness, edited, 60.0);
    drag(&mut harness, Parameter::LuminanceNoiseReduction, 60.0);
    assert!(chroma(&mut harness) > suggested);
    let before = recipe(&mut harness);
    harness.click("button:auto-noise");
    assert_eq!(chroma(&mut harness), suggested);
    assert!(recipe(&mut harness).noise_reduction.luminance > 0.0);
    harness.keys("secondary-z");
    assert_eq!(recipe(&mut harness), before, "it is one undo step");
    harness.wait_until("the edited preview", settled);
    harness.capture("noise");
}

/// The neural denoise slider is listed only while the neural demosaic is selected (a
/// setting, not part of the recipe), and lowers the strength.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_neural_denoise_slider_needs_the_neural_demosaic() {
    let Some(mut harness) = opened_tall("neural-denoise") else {
        return;
    };
    harness.find("adjustment:ChromaNoiseReduction");
    assert_eq!(harness.lookup("adjustment:NeuralDenoise"), None);
    harness.with_session(|session, cx| {
        session.change_settings(
            |settings| settings.set_demosaic(DemosaicAlgorithm::Neural),
            cx,
        );
    });
    harness.draw();
    drag(&mut harness, Parameter::NeuralDenoise, -100.0);
    let strength = recipe(&mut harness).noise_reduction.neural;
    assert!(strength < 1.0, "{strength}");
    harness.wait_until("the edited preview", settled);
    harness.capture("neural-denoise");
}

/// Dragging the strength changes the shown photo: the resident GPU base was made at
/// another strength, so it must be rebuilt (it was reused, and nothing changed).
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_neural_denoise_slider_changes_the_preview() {
    let Some((photo, _)) = scratch_photos("neural-preview") else {
        return;
    };
    let mut harness = Harness::with_neural_model(size(px(1440.0), px(1800.0)));
    harness.open(photo);
    harness.wait_until("the neural preview", |session| {
        settled(session)
            && session
                .document()
                .is_some_and(|document| document.preview.neural_ready)
    });
    let area = harness.find("viewport");
    let before = harness.capture("neural-denoised");
    drag(&mut harness, Parameter::NeuralDenoise, -200.0);
    assert!(recipe(&mut harness).noise_reduction.neural < 1.0);
    harness.wait_until("the edited preview", settled);
    let after = harness.capture("neural-grain");
    let scale = before.width() as f32 / 1440.0;
    let pixel = |logical: Pixels| (logical.as_f32() * scale) as u32;
    let changed = (pixel(area.top())..pixel(area.bottom()))
        .flat_map(|y| (pixel(area.left())..pixel(area.right())).map(move |x| (x, y)))
        .filter(|&(x, y)| before.get_pixel(x, y) != after.get_pixel(x, y))
        .count();
    assert!(changed > 1000, "only {changed} viewport pixels changed");
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn detail_sliders_change_the_photo() {
    let Some(mut harness) = opened_tall("detail") else {
        return;
    };
    harness.click("section:FalseColor");
    harness.click("section:Defringe");
    let before = recipe(&mut harness);
    // What does nothing yet is listed once it does, or when it is searched.
    const RADIUS: &str = "adjustment:CaptureRadius";
    assert_eq!(harness.lookup(RADIUS), None);
    harness.keys("secondary-f r a d i u s");
    harness.find(RADIUS);
    harness.keys("escape escape");
    assert_eq!(harness.lookup(RADIUS), None);
    drag(&mut harness, Parameter::CaptureAmount, 100.0);
    harness.find(RADIUS);
    drag(&mut harness, Parameter::CaptureRadius, 40.0);
    drag(&mut harness, Parameter::FalseColorSteps, 100.0);
    drag(&mut harness, Parameter::DefringePurpleAmount, 100.0);
    drag(&mut harness, Parameter::DefringePurpleHueStart, -100.0);
    let after = recipe(&mut harness);
    assert!(after.capture_sharpening.enabled);
    assert!(after.capture_sharpening.radius > before.capture_sharpening.radius);
    assert!((1..5).contains(&after.false_color.steps));
    let [start, end] = after.defringe.purple_hue;
    assert!(
        start < 270.0 && end < 330.0 && end > start,
        "the other end follows"
    );
    harness.find("changed:Defringe");
    harness.wait_until("the edited preview", settled);
    harness.capture("detail");

    // Whole steps by key; the first press only continues from the drag.
    drag(&mut harness, Parameter::FalseColorSteps, 0.0);
    harness.keys("left");
    assert_eq!(
        recipe(&mut harness).false_color.steps,
        after.false_color.steps - 1
    );
    harness.keys("secondary-z");
    harness.click("button:reset-Defringe");
    assert_eq!(recipe(&mut harness).defringe, before.defringe);

    harness.keys("secondary-f m o i r e");
    harness.find("adjustment:FalseColorSteps");
    assert_eq!(harness.lookup(EXPOSURE), None);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_effects_are_listed_right_below_their_group() {
    let Some(mut harness) = opened_tall("effects") else {
        return;
    };
    const VIGNETTE: &str = "adjustment:VignetteAmount";
    const FEATHER: &str = "adjustment:VignetteFeather";
    assert_eq!(harness.lookup(VIGNETTE), None, "it starts collapsed");
    harness.click("group:Effects");
    harness.find(VIGNETTE);
    assert_eq!(harness.lookup("section:Effects"), None);
    assert_eq!(harness.lookup(FEATHER), None);
    let before = recipe(&mut harness);
    drag(&mut harness, Parameter::VignetteAmount, -60.0);
    harness.find(FEATHER);
    harness.wait_until("the edited preview", settled);
    harness.capture("effects");
    harness.click("button:reset-Effects");
    assert_eq!(recipe(&mut harness).effects, before.effects);
    assert_eq!(harness.lookup(FEATHER), None);
}
