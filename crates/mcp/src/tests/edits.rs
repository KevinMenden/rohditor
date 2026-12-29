//! The tools that read and change edits, against the fixture shoot: `a.ARW` is saved at +1 EV
//! and turned upright, `b.ARW` has no sidecar.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use rmcp::model::ReadResourceRequestParams;
use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
use rohditor_core::CancellationToken;
use rohditor_edit::{CameraProfileSelection, EditRecipe, RecipeSection, WhiteBalance};
use rohditor_engine::batch_export::BatchSummary;
use rohditor_engine::presets::Preset;
use rohditor_sidecar::{load_recipe, sidecar_path};
use serde_json::{Value, json};

use super::{Shoot, call, connect, error_text, structured};
use crate::{
    ChangedEdits, ExportRequest, HeadlessHost, HostError, PARAMETERS_URI, PhotoEdits, PhotoHost,
    PhotoListing, PhotoRecord, PresetListing, PreviewVariant, RenderedPhoto,
};

/// The entry for `name` in a `get_edits` report.
fn parameter<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

fn sections(value: &Value) -> Vec<&str> {
    (value.as_array().unwrap().iter())
        .map(|section| section.as_str().unwrap())
        .collect()
}

/// The photo's sidecar as it is on disk, or `None` without one.
fn sidecar(shoot: &Shoot, name: &str) -> Option<Vec<u8>> {
    fs::read(sidecar_path(&rohditor_sidecar::PhotoId::original(shoot.root.join(name))).unwrap())
        .ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_parameter_catalogue_is_a_tool_and_a_resource() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let catalogue = structured(call(&client, "describe_parameters", json!({})).await);
    assert_eq!(catalogue["api_version"], "1.2");
    let opacity = (catalogue["mask_parameters"].as_array().unwrap().iter())
        .find(|entry| entry["name"] == "mask.opacity")
        .unwrap();
    assert_eq!(opacity["neutral"], 1.0);
    let exposure = (catalogue["parameters"].as_array().unwrap().iter())
        .find(|entry| entry["name"] == "light.exposure")
        .unwrap();
    assert_eq!(exposure["section"], "tone");
    assert_eq!(exposure["unit"], "ev");
    assert!(
        exposure["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    let radius = (catalogue["parameters"].as_array().unwrap().iter())
        .find(|entry| entry["name"] == "capture-sharpening.radius")
        .unwrap();
    assert_eq!(radius["depends_on"], "capture-sharpening.amount");
    let section_names: Vec<_> = (catalogue["sections"].as_array().unwrap().iter())
        .map(|section| section["name"].as_str().unwrap())
        .collect();
    assert_eq!(section_names.len(), RecipeSection::ALL.len());
    assert!(section_names.contains(&"white_balance"));

    let resources = client.list_all_resources().await.unwrap();
    assert!(
        resources
            .iter()
            .any(|resource| resource.uri == PARAMETERS_URI)
    );
    let read = client
        .read_resource(ReadResourceRequestParams::new(PARAMETERS_URI))
        .await
        .unwrap();
    let rmcp::model::ResourceContents::TextResourceContents { text, .. } = &read.contents[0] else {
        panic!("not text: {read:?}");
    };
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), catalogue);
}

#[tokio::test(flavor = "multi_thread")]
async fn get_edits_reports_values_defaults_and_what_changed() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let report = structured(call(&client, "get_edits", json!({"path": "a.ARW"})).await);
    assert_eq!(report["path"], shoot.path("a.ARW"));
    assert_eq!(report["edited"], true);
    let exposure = parameter(&report, "light.exposure");
    assert_eq!(
        (
            &exposure["value"],
            &exposure["default"],
            &exposure["changed"]
        ),
        (&json!(1.0), &json!(0.0), &json!(true))
    );
    assert_eq!(exposure["minimum"], -5.0);
    let changed = sections(&report["changed_sections"]);
    assert!(
        changed.contains(&"tone") && changed.contains(&"geometry"),
        "{changed:?}"
    );
    assert_eq!(
        report["other"]["geometry"]["orientation_override"],
        "rotate90"
    );
    // Sharpening is off, so its radius has no effect.
    assert_eq!(
        parameter(&report, "capture-sharpening.radius")["in_effect"],
        false
    );

    let report = structured(call(&client, "get_edits", json!({"path": "b.ARW"})).await);
    assert_eq!(report["edited"], false);
    assert_eq!(report["changed_sections"], json!([]));
    assert!(
        (report["parameters"].as_array().unwrap().iter()).all(|entry| entry["changed"] == false)
    );
    assert_eq!(report["other"]["white_balance_mode"], "temperature_tint");
    assert_eq!(report["other"]["black_and_white"], false);
    let blue = parameter(&report, "color.black-and-white.blue");
    assert_eq!(blue["in_effect"], false, "the mode is off");
}

#[tokio::test(flavor = "multi_thread")]
async fn set_parameters_saves_absolute_and_relative_changes() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({
        "paths": ["a.ARW", "b.ARW"],
        "parameters": {
            "light.exposure": {"add": 0.3},
            "white-balance.temperature": 6500,
            "light.contrast": 5,
            "highlight-reconstruction.clip-threshold": 0.9,
            "light.sparkle": 1,
        },
    });
    let results = structured(call(&client, "set_parameters", arguments).await);
    let photos = results["photos"].as_array().unwrap();
    assert_eq!(photos.len(), 2);
    for (photo, name, exposure) in [(&photos[0], "a.ARW", 1.3), (&photos[1], "b.ARW", 0.3)] {
        assert_eq!(photo["path"], shoot.path(name));
        assert_eq!(photo["changed"], true, "{photo}");
        assert_eq!(photo["values"]["light.exposure"], exposure, "{photo}");
        assert_eq!(photo["values"]["white-balance.temperature"], 6500.0);
        // Clamped to the range.
        assert_eq!(photo["values"]["light.contrast"], 1.0);
        assert_eq!(photo["adjusted"], json!(["light.contrast"]));
        // The Clip threshold does nothing while the Opposed method is selected.
        assert_eq!(
            photo["no_effect"],
            json!(["highlight-reconstruction.clip-threshold"])
        );
        assert_eq!(
            photo["ignored"],
            json!([{"name": "light.sparkle", "reason": "no parameter has this name"}])
        );

        // The sidecar on disk holds the change.
        let saved = load_recipe(&rohditor_sidecar::PhotoId::original(shoot.root.join(name)))
            .unwrap()
            .unwrap();
        assert!((saved.light.exposure_ev - exposure as f32).abs() < 1.0e-6);
        assert!(matches!(
            saved.color.white_balance,
            WhiteBalance::TemperatureTint { temperature, .. } if temperature == 6500.0
        ));
    }
    // The photo's other edits are kept.
    let report = structured(call(&client, "get_edits", json!({"path": "a.ARW"})).await);
    assert_eq!(
        report["other"]["geometry"]["orientation_override"],
        "rotate90"
    );
    assert_eq!(parameter(&report, "light.exposure")["value"], 1.3);
}

#[tokio::test(flavor = "multi_thread")]
async fn setting_the_current_value_saves_nothing() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"paths": ["b.ARW"], "parameters": {"light.exposure": 0}});
    let results = structured(call(&client, "set_parameters", arguments).await);
    assert_eq!(results["photos"][0]["changed"], false);
    assert_eq!(sidecar(&shoot, "b.ARW"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_photo_that_fails_does_not_stop_the_others() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let outside = shoot.root.parent().unwrap().join("outside.ARW");
    let arguments = json!({
        "paths": [outside, "b.ARW"],
        "parameters": {"light.exposure": 0.5},
    });
    let results = structured(call(&client, "set_parameters", arguments).await);
    let photos = results["photos"].as_array().unwrap();
    assert!(
        photos[0]["error"]
            .as_str()
            .is_some_and(|error| error.contains("outside the folders")),
        "{}",
        photos[0]
    );
    assert_eq!(photos[1]["changed"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_patches_are_refused_and_change_nothing() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let before = sidecar(&shoot, "a.ARW").unwrap();

    let arguments = json!({"paths": ["a.ARW", "b.ARW"], "parameters": {"light.sparkle": 1}});
    let message = error_text(call(&client, "set_parameters", arguments).await);
    assert!(message.contains("no known parameter"), "{message}");
    let arguments = json!({"paths": [], "parameters": {"light.exposure": 1}});
    let message = error_text(call(&client, "set_parameters", arguments).await);
    assert!(message.contains("paths is empty"), "{message}");
    let message = error_text(
        call(
            &client,
            "reset",
            json!({"paths": ["a.ARW"], "sections": []}),
        )
        .await,
    );
    assert!(message.contains("sections is empty"), "{message}");

    assert_eq!(sidecar(&shoot, "a.ARW").unwrap(), before);
    assert_eq!(sidecar(&shoot, "b.ARW"), None);
}

#[test]
fn the_host_refuses_a_recipe_that_does_not_validate() {
    let shoot = Shoot::new();
    let host = shoot.host();
    let before = sidecar(&shoot, "a.ARW").unwrap();
    let mut change = |edits: &PhotoEdits| {
        let mut recipe = edits.recipe().clone();
        recipe.light.exposure_ev = f32::NAN;
        recipe
    };
    let result = host.change_recipe(
        Path::new("a.ARW"),
        "test",
        &mut change,
        &CancellationToken::new(),
    );
    assert!(
        matches!(result, Err(HostError::InvalidRecipe { .. })),
        "{result:?}"
    );
    assert_eq!(sidecar(&shoot, "a.ARW").unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_restores_the_chosen_sections_only() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"paths": ["a.ARW"], "sections": ["tone"]});
    let results = structured(call(&client, "reset", arguments.clone()).await);
    let photo = &results["photos"][0];
    assert_eq!(photo["changed"], true);
    let changed = sections(&photo["changed_sections"]);
    assert!(
        !changed.contains(&"tone") && changed.contains(&"geometry"),
        "{changed:?}"
    );
    let saved = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("a.ARW"),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(saved.light.exposure_ev, 0.0);
    assert!(saved.geometry.orientation_override.is_some());

    // Nothing is left to reset.
    let results = structured(call(&client, "reset", arguments).await);
    assert_eq!(results["photos"][0]["changed"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_adjust_sets_tone_once() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"paths": ["b.ARW"]});
    let results = structured(call(&client, "auto_adjust", arguments.clone()).await);
    let photo = &results["photos"][0];
    assert_eq!(photo["changed"], true, "{photo}");
    let saved = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();
    let exposure = photo["values"]["light.exposure"].as_f64().unwrap();
    assert!((f64::from(saved.light.exposure_ev) - exposure).abs() < 1.0e-4);
    for name in ["light.shadows", "light.highlights", "light.blacks"] {
        assert!(photo["values"][name].is_number(), "{photo}");
    }

    // Auto tone takes its own result into account, so a second run changes nothing.
    let results = structured(call(&client, "auto_adjust", arguments).await);
    assert_eq!(results["photos"][0]["changed"], false, "{results}");
}

#[test]
fn a_cancelled_change_stops_before_decoding() {
    let shoot = Shoot::new();
    let host = shoot.host();
    let cancel = CancellationToken::new();
    cancel.cancel();
    // A file the decoder would fail on shows that it was never decoded.
    fs::write(shoot.root.join("b.ARW"), b"damaged").unwrap();
    let result = host.change_recipe(
        Path::new("b.ARW"),
        "test",
        &mut |edits| edits.recipe().clone(),
        &cancel,
    );
    assert!(matches!(result, Err(HostError::Cancelled)), "{result:?}");
    let result = host.edits(Path::new("b.ARW"), &cancel);
    assert!(matches!(result, Err(HostError::Cancelled)), "{result:?}");
}

/// A camera profile whose matrix differs from the fixture's, so the As Shot gains have other
/// Temperature/Tint coordinates under it.
fn other_profile() -> CameraProfileSelection {
    CameraProfileSelection::Matrix(MatrixCameraProfile {
        format_version: 1,
        source_sha256: "a".repeat(64),
        name: "Other profile".to_owned(),
        camera_model: "ILCE-7M3".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [[1.4, 0.1, 0.0], [0.0, 1.0, 0.0], [0.0, 0.1, 0.7]],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        }],
        look_table: None,
        tone_curve: None,
    })
}

#[test]
fn a_white_balance_left_as_shot_follows_the_camera_profile() {
    let shoot = Shoot::new();
    let host = shoot.host();
    let cancel = CancellationToken::new();
    let set_profile = |edits: &PhotoEdits| {
        let mut recipe = edits.recipe().clone();
        recipe.color.camera_profile = other_profile();
        recipe
    };

    // b.ARW is unedited: its balance is the As Shot one, and moves to the new profile's.
    let before = host.edits(Path::new("b.ARW"), &cancel).unwrap();
    let result = host
        .change_recipe(
            Path::new("b.ARW"),
            "test",
            &mut set_profile.clone(),
            &cancel,
        )
        .unwrap();
    let after = &result.edits;
    assert_eq!(
        after.recipe().color.white_balance,
        after.defaults.color.white_balance
    );
    assert_ne!(
        after.recipe().color.white_balance,
        before.recipe().color.white_balance,
        "the profiles should give other As Shot coordinates"
    );

    // A balance chosen by hand stays as it is.
    let chosen = WhiteBalance::TemperatureTint {
        temperature: 4_000.0,
        tint: 0.1,
    };
    let mut set_balance = |edits: &PhotoEdits| {
        let mut recipe = edits.recipe().clone();
        recipe.color.white_balance = chosen;
        recipe
    };
    host.change_recipe(Path::new("a.ARW"), "test", &mut set_balance, &cancel)
        .unwrap();
    let result = host
        .change_recipe(
            Path::new("a.ARW"),
            "test",
            &mut set_profile.clone(),
            &cancel,
        )
        .unwrap();
    assert_eq!(result.edits.recipe().color.white_balance, chosen);
}

/// The headless host, except that the photo's exposure changes while its tone is measured, as when the
/// editor saves the photo during an auto tone.
struct ChangingHost(HeadlessHost);

impl PhotoHost for ChangingHost {
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError> {
        self.0.list_photos(folder)
    }

    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError> {
        self.0.photo(photo)
    }

    fn auto_tone(
        &self,
        photo: &Path,
        recipe: &EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<Option<EditRecipe>, HostError> {
        let toned = self.0.auto_tone(photo, recipe, cancel)?;
        let mut brighten = |edits: &PhotoEdits| {
            let mut recipe = edits.recipe().clone();
            recipe.light.exposure_ev += 0.5;
            recipe
        };
        self.0.change_recipe(photo, "test", &mut brighten, cancel)?;
        Ok(toned)
    }

    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<RenderedPhoto, HostError> {
        self.0.render(photo, variant, max_long_edge, cancel)
    }

    fn edits(&self, photo: &Path, cancel: &CancellationToken) -> Result<PhotoEdits, HostError> {
        self.0.edits(photo, cancel)
    }

    fn change_recipe(
        &self,
        photo: &Path,
        label: &str,
        change: &mut dyn FnMut(&PhotoEdits) -> EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<ChangedEdits, HostError> {
        self.0.change_recipe(photo, label, change, cancel)
    }

    fn presets(&self) -> Result<PresetListing, HostError> {
        self.0.presets()
    }

    fn save_preset(&self, preset: Preset) -> Result<(), HostError> {
        self.0.save_preset(preset)
    }

    fn check_export(&self, request: &ExportRequest) -> Result<ExportRequest, HostError> {
        self.0.check_export(request)
    }

    fn export(
        &self,
        request: &ExportRequest,
        cancel: &CancellationToken,
    ) -> Result<BatchSummary, HostError> {
        self.0.export(request, cancel)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_adjust_leaves_edits_that_changed_while_it_measured() {
    let shoot = Shoot::new();
    let client = connect(Arc::new(ChangingHost(shoot.host()))).await;
    let results = structured(call(&client, "auto_adjust", json!({"paths": ["b.ARW"]})).await);
    let photo = &results["photos"][0];
    assert_eq!(photo["changed"], false, "{photo}");
    assert!(
        photo["note"]
            .as_str()
            .is_some_and(|note| note.contains("changed")),
        "{photo}"
    );
    // Only the other change is saved.
    let saved = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(saved.light.exposure_ev, 0.5);
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_adjust_sets_the_white_balance_only_when_asked() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let path = shoot.root.join("b.ARW");

    // Auto tone alone leaves the white balance as it is.
    let tone = structured(call(&client, "auto_adjust", json!({"paths": ["b.ARW"]})).await);
    let started = load_recipe(&rohditor_sidecar::PhotoId::original(&path))
        .unwrap()
        .unwrap()
        .color
        .white_balance;
    assert!(tone["photos"][0]["values"]["white-balance.temperature"].is_null());

    let arguments = json!({"paths": ["b.ARW"], "white_balance": true, "tone": false});
    let results = structured(call(&client, "auto_adjust", arguments.clone()).await);
    let photo = &results["photos"][0];
    assert_eq!(photo["changed"], true, "{photo}");
    let saved = load_recipe(&rohditor_sidecar::PhotoId::original(&path))
        .unwrap()
        .unwrap();
    assert_ne!(saved.color.white_balance, started);
    let WhiteBalance::TemperatureTint { temperature, tint } = saved.color.white_balance else {
        panic!("{:?}", saved.color.white_balance);
    };
    let reported = &photo["values"];
    assert!(
        (reported["white-balance.temperature"].as_f64().unwrap() - f64::from(temperature)).abs()
            < 1.0
    );
    assert!((reported["white-balance.tint"].as_f64().unwrap() - f64::from(tint)).abs() < 1.0e-3);
    // Tone was not asked for, so none is reported.
    assert!(reported["light.exposure"].is_null(), "{photo}");

    // The estimate does not depend on the balance it replaces, so a second run changes nothing.
    let results = structured(call(&client, "auto_adjust", arguments).await);
    assert_eq!(results["photos"][0]["changed"], false, "{results}");
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_adjust_with_nothing_to_adjust_is_refused() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let arguments = json!({"paths": ["b.ARW"], "white_balance": false, "tone": false});
    let result = call(&client, "auto_adjust", arguments).await;
    assert_eq!(result.is_error, Some(true), "{result:?}");
}
