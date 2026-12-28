//! `match_tone`, against pairs of one scene: a well-lit reference with a look, and the same
//! scene with half the light. Same framing, so the renders can be compared pixel by pixel.

use std::fs;
use std::path::Path;

use rohditor_core::CancellationToken;
use rohditor_edit::{EditRecipe, ToneCurve};
use rohditor_image::DisplayRgbImage;
use rohditor_look::{Proxy, ProxyDifference, compare_proxies};
use rohditor_sidecar::{load_recipe, save_recipe};
use serde_json::json;

use super::{Shoot, call, error_text, structured};
use crate::{PhotoHost as _, PreviewVariant};

impl Shoot {
    /// A shoot whose `b.ARW` got half the light, with `look` as the edits of `a.ARW`.
    fn with_dim_photo(look: impl FnOnce(&mut EditRecipe)) -> Self {
        let shoot = Self::new();
        fs::write(shoot.root.join("b.ARW"), b"dim").unwrap();
        let mut recipe = rohditor_core::default_recipe(None);
        look(&mut recipe);
        save_recipe(
            &rohditor_sidecar::PhotoId::original(shoot.root.join("a.ARW")),
            &recipe,
        )
        .unwrap();
        shoot
    }

    fn render(&self, name: &str) -> DisplayRgbImage<u8> {
        let cancel = CancellationToken::new();
        (self.host())
            .render(Path::new(name), PreviewVariant::Edited, 96, &cancel)
            .unwrap()
            .image
    }

    /// How far apart the renders of the two photos are, pixel by pixel.
    fn difference(&self) -> ProxyDifference {
        let (a, b) = Proxy::pair(&self.render("b.ARW"), &self.render("a.ARW")).unwrap();
        compare_proxies(&a, &b).unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn match_tone_gets_closer_to_the_reference_than_copied_settings_alone() {
    let looks: [fn(&mut EditRecipe); 3] = [
        |recipe| recipe.light.exposure_ev = 0.7,
        |recipe| recipe.light.contrast = 0.4,
        |recipe| recipe.light.tone_curve = ToneCurve::through(&[[0.2, 0.3], [0.7, 0.75]]),
    ];
    for (index, look) in looks.into_iter().enumerate() {
        let shoot = Shoot::with_dim_photo(look);
        let client = shoot.client().await;
        let copy = json!({"from": "a.ARW", "to": ["b.ARW"]});
        structured(call(&client, "copy_settings", copy).await);
        let copied = shoot.difference();
        let copied_recipe = shoot.saved("b.ARW");

        let arguments = json!({"paths": ["b.ARW"], "reference": "a.ARW"});
        let results = structured(call(&client, "match_tone", arguments).await);
        let photo = &results["photos"][0];
        assert_eq!(photo["changed"], true, "look {index}: {photo}");
        let difference = |name: &str| photo[name].as_f64().unwrap();
        assert!(
            difference("difference_after") < 0.2 * difference("difference_before"),
            "look {index}: {photo}"
        );
        let matched = shoot.difference();
        // The tones match closely. The fixture's strong colors, which a tone curve on
        // luminance does not match, only get closer.
        assert!(
            matched.luminance_rms < 0.2 * copied.luminance_rms
                && matched.mean_color_error < copied.mean_color_error,
            "look {index}: {matched:?} against {copied:?} with copied settings"
        );

        // Only the tone curve changed.
        let mut saved = shoot.saved("b.ARW");
        assert_eq!(
            photo["curve"].as_array().unwrap().len(),
            saved.light.tone_curve.points.len()
        );
        saved.light.tone_curve = copied_recipe.light.tone_curve.clone();
        assert_eq!(saved, copied_recipe, "look {index}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn match_tone_answers_for_each_photo_and_leaves_the_reference_alone() {
    let shoot = Shoot::with_dim_photo(|recipe| recipe.light.contrast = 0.4);
    let reference = shoot.saved("a.ARW");
    let client = shoot.client().await;
    let arguments = json!({"paths": ["a.ARW", "missing.ARW", "b.ARW"], "reference": "a.ARW"});
    let results = structured(call(&client, "match_tone", arguments).await);
    let error = |index: usize| results["photos"][index]["error"].as_str().unwrap();
    assert!(error(0).contains("it is the reference"), "{results}");
    assert!(error(1).contains("does not exist"), "{results}");
    assert_eq!(results["photos"][2]["changed"], true, "{results}");
    assert_eq!(shoot.saved("a.ARW"), reference);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_photo_that_cannot_be_matched_stays_as_it_was() {
    // Five stops down, the reference is almost black: no tones to match.
    let shoot = Shoot::with_dim_photo(|recipe| recipe.light.exposure_ev = -5.0);
    let client = shoot.client().await;
    let arguments = json!({"paths": ["b.ARW"], "reference": "a.ARW"});
    let results = structured(call(&client, "match_tone", arguments).await);
    let error = results["photos"][0]["error"].as_str().unwrap();
    assert!(
        error.contains("the reference image has too little tonal range"),
        "{error}"
    );
    assert_eq!(
        load_recipe(&rohditor_sidecar::PhotoId::original(
            shoot.root.join("b.ARW")
        ))
        .unwrap(),
        None
    );

    for (arguments, expected) in [
        (json!({"paths": [], "reference": "a.ARW"}), "paths is empty"),
        (
            json!({"paths": ["b.ARW"], "reference": "no.ARW"}),
            "does not exist",
        ),
    ] {
        let message = error_text(call(&client, "match_tone", arguments).await);
        assert!(message.contains(expected), "{message}");
    }
}
