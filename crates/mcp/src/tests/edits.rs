//! The tools that read and change edits, against the fixture shoot: `a.ARW` is saved at +1 EV
//! and turned upright, `b.ARW` has no sidecar.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use rmcp::model::ReadResourceRequestParams;
use rohditor_core::CpuPipeline;
use rohditor_edit::{RecipeSection, WhiteBalance};
use rohditor_engine::persistence::{load_recipe, sidecar_path};
use serde_json::{Value, json};

use super::{FixtureDecoder, Shoot, call, error_text, structured};
use crate::{HeadlessHost, HostError, PARAMETERS_URI, PhotoHost, Roots};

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
    fs::read(sidecar_path(&shoot.root.join(name)).unwrap()).ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_parameter_catalogue_is_a_tool_and_a_resource() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let catalogue = structured(call(&client, "describe_parameters", json!({})).await);
    assert_eq!(catalogue["api_version"], "1.0");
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
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].uri, PARAMETERS_URI);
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
            "highlight-reconstruction.detection-threshold": 0.9,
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
        // The Opposed threshold does nothing while the Clip method is selected.
        assert_eq!(
            photo["no_effect"],
            json!(["highlight-reconstruction.detection-threshold"])
        );
        assert_eq!(
            photo["ignored"],
            json!([{"name": "light.sparkle", "reason": "no parameter has this name"}])
        );

        // The sidecar on disk holds the change.
        let saved = load_recipe(&shoot.root.join(name)).unwrap().unwrap();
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
    let roots = Roots::new([shoot.root.clone()]).unwrap();
    let host = HeadlessHost::new(
        roots,
        Arc::new(FixtureDecoder),
        CpuPipeline::without_optics(),
    );
    let before = sidecar(&shoot, "a.ARW").unwrap();
    let result = host.change_recipe(Path::new("a.ARW"), &mut |edits| {
        let mut recipe = edits.recipe().clone();
        recipe.light.exposure_ev = f32::NAN;
        recipe
    });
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
    let saved = load_recipe(&shoot.root.join("a.ARW")).unwrap().unwrap();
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
    let saved = load_recipe(&shoot.root.join("b.ARW")).unwrap().unwrap();
    let exposure = photo["values"]["light.exposure"].as_f64().unwrap();
    assert!((f64::from(saved.light.exposure_ev) - exposure).abs() < 1.0e-4);
    for name in ["light.shadows", "light.highlights", "light.blacks"] {
        assert!(photo["values"][name].is_number(), "{photo}");
    }

    // Auto tone takes its own result into account, so a second run changes nothing.
    let results = structured(call(&client, "auto_adjust", arguments).await);
    assert_eq!(results["photos"][0]["changed"], false, "{results}");
}
