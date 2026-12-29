//! Copying settings and the preset tools, against the fixture shoot: `a.ARW` is saved at +1 EV
//! and turned upright, `b.ARW` and `day2/c.ARW` have no sidecar.

use std::path::PathBuf;
use std::sync::Arc;

use rmcp::model::GetPromptRequestParams;
use rohditor_edit::{EditRecipe, RecipeSection};
use rohditor_engine::presets::{PackListing, PackPreset, Preset, PresetStore};
use rohditor_image::Orientation;
use rohditor_sidecar::{load_recipe, save_recipe};
use serde_json::{Value, json};

use super::{Shoot, call, connect, error_text, structured};
use crate::HeadlessHost;

impl Shoot {
    /// The configuration directory the presets are kept in.
    pub(super) fn config(&self) -> PathBuf {
        self.root.parent().unwrap().join("config")
    }

    /// The headless host with the presets in [`Self::config`] and one pack preset, "Warm"
    /// (+0.4 vibrance) of the plugin "Film looks".
    pub(super) fn host_with_presets(&self) -> HeadlessHost {
        let mut recipe = EditRecipe::default();
        recipe.color.vibrance = 0.4;
        let warm = Preset::new("Warm", &recipe, &[RecipeSection::Saturation]).unwrap();
        let packs = PackListing {
            presets: vec![PackPreset {
                key: "plugin:film:looks:warm".to_owned(),
                plugin_name: "Film looks".to_owned(),
                preset: warm,
            }],
            ..PackListing::default()
        };
        self.host().with_presets(Some(self.config()), packs)
    }

    /// Save a user preset "Bright" (+1 EV, +0.2 contrast) to [`Self::config`].
    fn save_bright_preset(&self) {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 1.0;
        recipe.light.contrast = 0.2;
        let bright = Preset::new("Bright", &recipe, &[RecipeSection::Tone]).unwrap();
        PresetStore::load(Some(&self.config()))
            .save(bright)
            .unwrap();
    }

    pub(super) fn saved(&self, name: &str) -> EditRecipe {
        load_recipe(&rohditor_sidecar::PhotoId::original(self.root.join(name)))
            .unwrap()
            .unwrap()
    }
}

fn changed(results: &Value) -> Vec<bool> {
    (results["photos"].as_array().unwrap().iter())
        .map(|photo| photo["changed"].as_bool().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_settings_copies_the_look_and_keeps_each_photos_own_sections() {
    let shoot = Shoot::new();
    let mut reference = shoot.saved("a.ARW");
    reference.presence.clarity = 0.3;
    save_recipe(
        &rohditor_sidecar::PhotoId::original(shoot.root.join("a.ARW")),
        &reference,
    )
    .unwrap();
    let client = shoot.client().await;

    let arguments = json!({"from": "a.ARW", "to": ["b.ARW", "day2/c.ARW"]});
    let results = structured(call(&client, "copy_settings", arguments.clone()).await);
    assert_eq!(changed(&results), [true, true]);
    let sections = results["sections"].as_array().unwrap();
    assert!(sections.contains(&json!("tone")));
    assert!(!sections.contains(&json!("geometry")));
    assert!(!sections.contains(&json!("white_balance")));
    for name in ["b.ARW", "day2/c.ARW"] {
        let saved = shoot.saved(name);
        assert_eq!(saved.light.exposure_ev, 1.0, "{name}");
        assert_eq!(saved.presence.clarity, 0.3, "{name}");
        assert_eq!(saved.geometry.orientation_override, None, "{name}");
    }

    // Copying again changes nothing.
    let again = structured(call(&client, "copy_settings", arguments).await);
    assert_eq!(changed(&again), [false, false]);
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_settings_copies_only_the_sections_asked_for() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"from": "a.ARW", "to": ["b.ARW"], "sections": ["geometry"]});
    let results = structured(call(&client, "copy_settings", arguments).await);
    assert_eq!(results["sections"], json!(["geometry"]));
    let saved = shoot.saved("b.ARW");
    assert_eq!(
        saved.geometry.orientation_override,
        Some(Orientation::Rotate90)
    );
    assert_eq!(saved.light.exposure_ev, 0.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_settings_answers_for_each_photo_and_refuses_bad_requests() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"from": "a.ARW", "to": ["missing.ARW", "b.ARW"]});
    let results = structured(call(&client, "copy_settings", arguments).await);
    let photos = results["photos"].as_array().unwrap();
    assert!(
        photos[0]["error"]
            .as_str()
            .unwrap()
            .contains("does not exist")
    );
    assert_eq!(photos[1]["changed"], true);

    for (arguments, expected) in [
        (json!({"from": "a.ARW", "to": []}), "paths is empty"),
        (
            json!({"from": "a.ARW", "to": ["b.ARW"], "sections": []}),
            "sections is empty",
        ),
        (
            json!({"from": "missing.ARW", "to": ["b.ARW"]}),
            "does not exist",
        ),
    ] {
        let message = error_text(call(&client, "copy_settings", arguments).await);
        assert!(message.contains(expected), "{message}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_presets_shows_the_users_presets_and_the_packs() {
    let shoot = Shoot::new();
    shoot.save_bright_preset();
    let client = connect(Arc::new(shoot.host_with_presets())).await;
    let listing = structured(call(&client, "list_presets", json!({})).await);
    assert_eq!(
        listing,
        json!({"presets": [
            {"id": "Bright", "name": "Bright", "sections": ["tone"]},
            {"id": "plugin:film:looks:warm", "name": "Warm", "sections": ["saturation"],
             "plugin": "Film looks"},
        ]})
    );

    // A host without a configuration directory lists only what it was given.
    let client = shoot.client().await;
    let listing = structured(call(&client, "list_presets", json!({})).await);
    assert_eq!(listing, json!({"presets": []}));
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_preset_applies_at_an_amount() {
    let shoot = Shoot::new();
    shoot.save_bright_preset();
    let client = connect(Arc::new(shoot.host_with_presets())).await;

    let arguments = json!({"paths": ["b.ARW"], "preset": "Bright", "amount": 0.5});
    let results = structured(call(&client, "apply_preset", arguments.clone()).await);
    assert_eq!(results["sections"], json!(["tone"]));
    assert_eq!(changed(&results), [true]);
    let saved = shoot.saved("b.ARW");
    assert_eq!(saved.light.exposure_ev, 0.5);
    assert!((saved.light.contrast - 0.1).abs() < 1.0e-6);
    // The amount blends from the current values, so a second half goes halfway again.
    structured(call(&client, "apply_preset", arguments).await);
    assert_eq!(shoot.saved("b.ARW").light.exposure_ev, 0.75);
    // All of it twice changes nothing the second time.
    let arguments = json!({"paths": ["b.ARW"], "preset": "Bright"});
    let results = structured(call(&client, "apply_preset", arguments.clone()).await);
    assert_eq!(changed(&results), [true]);
    let again = structured(call(&client, "apply_preset", arguments).await);
    assert_eq!(changed(&again), [false]);
    assert_eq!(shoot.saved("b.ARW").light.exposure_ev, 1.0);

    // A pack preset, by its key, keeps the tone of a.ARW.
    let arguments = json!({"paths": ["a.ARW"], "preset": "plugin:film:looks:warm"});
    structured(call(&client, "apply_preset", arguments).await);
    let saved = shoot.saved("a.ARW");
    assert_eq!(saved.color.vibrance, 0.4);
    assert_eq!(saved.light.exposure_ev, 1.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preset_with_auto_tone_first_takes_the_tone_from_the_photo() {
    let shoot = Shoot::new();
    let mut look = EditRecipe::default();
    look.light.exposure_ev = 3.0;
    look.light.contrast = 0.2;
    let look = (Preset::new("Look", &look, &[RecipeSection::Tone]).unwrap()).with_auto_tone(true);
    let mut store = PresetStore::load(Some(&shoot.config()));
    store.save(look).unwrap();
    let client = connect(Arc::new(shoot.host_with_presets())).await;
    let listing = structured(call(&client, "list_presets", json!({})).await);
    assert_eq!(listing["presets"][0]["auto_tone_first"], true, "{listing}");

    // The two photos hold the same picture, so auto tone alone finds the same for them.
    let apply = |amount: f32| json!({"paths": ["b.ARW"], "preset": "Look", "amount": amount});
    let tone = json!({"paths": ["day2/c.ARW"]});
    structured(call(&client, "auto_adjust", tone).await);
    let expected = shoot.saved("day2/c.ARW").light;
    for amount in [0.5, 1.0] {
        let results = structured(call(&client, "apply_preset", apply(amount)).await);
        assert_eq!(changed(&results), [true], "{results}");
        let light = shoot.saved("b.ARW").light;
        assert_eq!(light.exposure_ev, expected.exposure_ev);
        assert_eq!(light.shadows, expected.shadows);
    }
    assert_eq!(shoot.saved("b.ARW").light.contrast, 0.2);
    let again = structured(call(&client, "apply_preset", apply(1.0)).await);
    assert_eq!(changed(&again), [false], "{again}");
}

#[tokio::test(flavor = "multi_thread")]
async fn apply_preset_refuses_bad_requests() {
    let shoot = Shoot::new();
    shoot.save_bright_preset();
    let client = connect(Arc::new(shoot.host_with_presets())).await;
    for (arguments, expected) in [
        (
            json!({"paths": ["b.ARW"], "preset": "Missing"}),
            "no preset \"Missing\"",
        ),
        (
            json!({"paths": ["b.ARW"], "preset": "Bright", "amount": 1.5}),
            "amount must be 0 to 1",
        ),
        (
            json!({"paths": ["b.ARW"], "preset": "Bright", "sections": ["effects"]}),
            "covers none of the sections",
        ),
        (json!({"paths": [], "preset": "Bright"}), "paths is empty"),
    ] {
        let message = error_text(call(&client, "apply_preset", arguments).await);
        assert!(message.contains(expected), "{message}");
    }
    assert_eq!(
        load_recipe(&rohditor_sidecar::PhotoId::original(
            shoot.root.join("b.ARW")
        ))
        .unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn save_preset_saves_the_changed_sections_that_are_not_photo_specific() {
    let shoot = Shoot::new();
    let client = connect(Arc::new(shoot.host_with_presets())).await;
    let arguments = json!({"path": "a.ARW", "name": "My look"});
    let saved = structured(call(&client, "save_preset", arguments.clone()).await);
    assert_eq!(saved["id"], "My look");
    let sections = saved["sections"].as_array().unwrap();
    assert!(sections.contains(&json!("tone")), "{saved}");
    assert!(!sections.contains(&json!("geometry")), "{saved}");

    // The editor finds it, and it applies.
    let store = PresetStore::load(Some(&shoot.config()));
    assert_eq!(store.presets()[0].name(), "My look");
    let arguments_apply = json!({"paths": ["b.ARW"], "preset": "My look"});
    structured(call(&client, "apply_preset", arguments_apply).await);
    assert_eq!(shoot.saved("b.ARW").light.exposure_ev, 1.0);

    // An existing preset is never replaced.
    let message = error_text(call(&client, "save_preset", arguments).await);
    assert!(message.contains("already taken"), "{message}");

    // Chosen sections, here one the photo did not change.
    let arguments = json!({"path": "a.ARW", "name": "Upright", "sections": ["geometry"]});
    let saved = structured(call(&client, "save_preset", arguments).await);
    assert_eq!(saved["sections"], json!(["geometry"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn save_preset_refuses_what_it_cannot_save() {
    let shoot = Shoot::new();
    let client = connect(Arc::new(shoot.host_with_presets())).await;
    // b.ARW is not edited, so there is nothing to save by default.
    let message = error_text(
        call(
            &client,
            "save_preset",
            json!({"path": "b.ARW", "name": "Nothing"}),
        )
        .await,
    );
    assert!(message.contains("name the sections"), "{message}");
    let message = error_text(
        call(
            &client,
            "save_preset",
            json!({"path": "a.ARW", "name": "  "}),
        )
        .await,
    );
    assert!(message.contains("not saved"), "{message}");

    // Without a configuration directory there is nowhere to save.
    let client = shoot.client().await;
    let arguments = json!({"path": "a.ARW", "name": "My look"});
    let message = error_text(call(&client, "save_preset", arguments).await);
    assert!(message.contains("no configuration directory"), "{message}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_edit_like_reference_prompt_names_the_photos_and_the_loop() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let prompts = client.list_all_prompts().await.unwrap();
    let listed = (prompts.iter())
        .find(|prompt| prompt.name == "edit_like_reference")
        .unwrap();
    assert!(
        listed
            .description
            .as_ref()
            .is_some_and(|text| !text.is_empty())
    );
    let mut arguments: Vec<_> = (listed.arguments.iter().flatten())
        .map(|argument| (argument.name.as_str(), argument.required))
        .collect();
    arguments.sort();
    assert_eq!(
        arguments,
        [("photos", Some(true)), ("reference", Some(true))]
    );

    let Value::Object(arguments) = json!({"reference": "a.ARW", "photos": "b.ARW, day2/c.ARW"})
    else {
        unreachable!()
    };
    let request = GetPromptRequestParams::new("edit_like_reference").with_arguments(arguments);
    let prompt = client.get_prompt(request).await.unwrap();
    let text = serde_json::to_string(&prompt.messages).unwrap();
    for expected in [
        "a.ARW",
        "b.ARW, day2/c.ARW",
        "copy_settings",
        "set_parameters",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
}
