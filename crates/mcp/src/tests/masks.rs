//! The mask tools, with a stub segmentation model: it selects the top half of the proxy, so a
//! mask that comes back flipped or transposed shows. `b.ARW` (landscape, no rotation, no
//! sidecar) is the photo, as if its upper half were sky.

use std::sync::atomic::{AtomicBool, Ordering};

use rohditor_edit::{AiMaskKind, MaskShape};
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_neural::{
    InteractiveSegmenter, MaskOutput, ModelId, NeuralError, SegmentationSpec, Segmenter,
    TileRunner, TileTensor,
};
use rohditor_sidecar::load_recipe;

use super::live::live_host;
use super::*;

/// What the stub model finds.
#[derive(Default)]
pub(super) struct StubMasks {
    /// The model is not installed.
    pub(super) missing: AtomicBool,
    /// The model selects nothing.
    pub(super) empty: AtomicBool,
}

struct TopHalf {
    empty: bool,
}

impl TileRunner for TopHalf {
    fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
        let size = input.height();
        let selected = if self.empty { 0.0 } else { 1.0 };
        let values = (0..size * size)
            .map(|index| {
                if index / size < size / 2 {
                    selected
                } else {
                    0.0
                }
            })
            .collect();
        TileTensor::new(1, size, size, values)
    }

    fn description(&self) -> String {
        "stub".to_owned()
    }
}

impl MaskModelProvider for StubMasks {
    fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
        if self.missing.load(Ordering::SeqCst) {
            return Err(NeuralError::ModelMissing {
                path: "/models/skyseg.onnx".to_owned(),
            });
        }
        let spec = SegmentationSpec {
            input_size: 8,
            output: MaskOutput::Probability,
            output_index: 0,
        };
        let id = ModelId {
            contract_version: 1,
            sha256: [7; 32],
        };
        let empty = self.empty.load(Ordering::SeqCst);
        Ok(Segmenter::new(Box::new(TopHalf { empty }), spec, id))
    }

    fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
        Err(NeuralError::Runtime {
            reason: "no interactive model in these tests".to_owned(),
        })
    }
}

/// A client of the headless host over `shoot`, with the stub models.
async fn client_with(shoot: &Shoot, masks: Arc<StubMasks>) -> RunningService<RoleClient, ()> {
    connect(Arc::new(shoot.host().with_mask_models(masks))).await
}

/// The mean of each half of a preview, top and bottom, per channel.
fn halves(result: &CallToolResult) -> [[f64; 3]; 2] {
    let image = result
        .content
        .iter()
        .find_map(|block| block.as_image())
        .unwrap();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&image.data)
        .unwrap();
    let image = image::load_from_memory(&bytes).unwrap().into_rgb8();
    let mut sums = [[0.0; 3]; 2];
    let mut counts = [0.0; 2];
    let middle = image.height() / 2;
    for (_, y, pixel) in image.enumerate_pixels() {
        // Leave out the rows around the edge of the mask.
        let half = match y {
            y if y + 4 < middle => 0,
            y if y > middle + 4 => 1,
            _ => continue,
        };
        for (sum, &value) in sums[half].iter_mut().zip(&pixel.0) {
            *sum += f64::from(value);
        }
        counts[half] += 1.0;
    }
    [0, 1].map(|half| sums[half].map(|sum| sum / counts[half]))
}

fn luminance(rgb: [f64; 3]) -> f64 {
    rgb.iter().sum::<f64>() / 3.0
}

pub(super) async fn preview(
    client: &RunningService<RoleClient, ()>,
    arguments: Value,
) -> [[f64; 3]; 2] {
    let result = call(client, "render_preview", arguments).await;
    assert_ne!(result.is_error, Some(true), "{result:?}");
    halves(&result)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_adds_a_sky_mask_and_darkens_the_sky() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    let before = preview(&client, json!({"path": path})).await;

    let added = structured(call(&client, "add_mask", json!({"path": path, "kind": "sky"})).await);
    assert_eq!(added["layer"], 0);
    assert_eq!(added["name"], "Sky");
    assert_eq!(added["coverage_percent"], 50.0);
    // A new layer adjusts nothing yet.
    assert_eq!(
        luminance(preview(&client, json!({"path": path})).await[0]),
        luminance(before[0])
    );

    let set = structured(
        call(
            &client,
            "set_mask_parameters",
            json!({"path": path, "layer": 0, "parameters": {"light.exposure": -1.5}}),
        )
        .await,
    );
    assert_eq!(set["changed"], true);
    assert_eq!(set["values"]["light.exposure"], -1.5);

    // Saved as a raster component made by the sky model, with the layer's exposure.
    let recipe = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();
    let layer = recipe.local.layer(0).unwrap();
    assert_eq!(layer.settings.exposure_ev, -1.5);
    let MaskShape::Raster(raster) = &layer.components[0].shape else {
        panic!("not a raster: {layer:?}");
    };
    assert_eq!(raster.source, Some(AiMaskKind::Sky));

    // The sky (top) is darker; the rest of the photo is as it was.
    let after = preview(&client, json!({"path": path})).await;
    assert!(
        luminance(after[0]) < luminance(before[0]) - 15.0,
        "sky {:?} -> {:?}",
        before[0],
        after[0]
    );
    assert!(
        (luminance(after[1]) - luminance(before[1])).abs() < 3.0,
        "ground {:?} -> {:?}",
        before[1],
        after[1]
    );

    // get_edits lists the layer with what it is made of and what it changes.
    let report = structured(call(&client, "get_edits", json!({"path": path})).await);
    assert_eq!(
        report["other"]["masks"],
        json!([{
            "id": 0,
            "name": "Sky",
            "enabled": true,
            "components": ["Sky"],
            "parameters": {"light.exposure": -1.5},
        }])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mask_overlay_shows_what_the_mask_covers() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    structured(call(&client, "add_mask", json!({"path": path, "kind": "sky"})).await);

    let plain = preview(&client, json!({"path": path})).await;
    let tinted = preview(&client, json!({"path": path, "mask_layer": 0})).await;
    // Red over the sky only.
    let redness = |rgb: [f64; 3]| rgb[0] - (rgb[1] + rgb[2]) / 2.0;
    assert!(
        redness(tinted[0]) > redness(plain[0]) + 40.0,
        "{plain:?} -> {tinted:?}"
    );
    assert!(
        (redness(tinted[1]) - redness(plain[1])).abs() < 3.0,
        "{plain:?} -> {tinted:?}"
    );

    let missing = call(
        &client,
        "render_preview",
        json!({"path": path, "mask_layer": 3}),
    )
    .await;
    assert!(
        error_text(missing).contains("no mask layer with the id 3"),
        "unknown layer"
    );
    let camera = call(
        &client,
        "render_preview",
        json!({"path": path, "mask_layer": 0, "variant": "camera"}),
    )
    .await;
    assert!(error_text(camera).contains("edited variant"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mask_that_cannot_be_made_changes_nothing() {
    let shoot = Shoot::new();
    let masks = Arc::new(StubMasks::default());
    let client = client_with(&shoot, Arc::clone(&masks)).await;
    let path = shoot.path("b.ARW");
    let add = json!({"path": path, "kind": "sky"});

    masks.missing.store(true, Ordering::SeqCst);
    let text = error_text(call(&client, "add_mask", add.clone()).await);
    assert!(text.contains("Sky mask model is not installed"), "{text}");
    assert!(text.contains("Settings"), "{text}");

    masks.missing.store(false, Ordering::SeqCst);
    masks.empty.store(true, Ordering::SeqCst);
    let text = error_text(call(&client, "add_mask", add).await);
    assert!(text.contains("found no sky"), "{text}");

    assert_eq!(
        load_recipe(&rohditor_sidecar::PhotoId::original(
            shoot.root.join("b.ARW")
        ))
        .unwrap(),
        None
    );

    // A server without the models says so.
    let without = shoot.client().await;
    let text = error_text(
        call(
            &without,
            "add_mask",
            json!({"path": path, "kind": "subject"}),
        )
        .await,
    );
    assert!(text.contains("without the mask models"), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mask_parameters_are_relative_clamped_and_checked() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    structured(
        call(
            &client,
            "add_mask",
            json!({"path": path, "kind": "subject"}),
        )
        .await,
    );

    let set = |parameters: Value| {
        let client = &client;
        let path = path.clone();
        async move {
            call(
                client,
                "set_mask_parameters",
                json!({"path": path, "layer": 0, "parameters": parameters}),
            )
            .await
        }
    };
    let first = structured(set(json!({"color.saturation": 0.25, "mask.opacity": 0.5})).await);
    assert_eq!(
        first["values"],
        json!({"color.saturation": 0.25, "mask.opacity": 0.5})
    );

    // Relative to the current value, clamped to the range; unknown names are reported.
    let second = structured(
        set(json!({
            "color.saturation": {"add": 2.0},
            "mask.opacity": {"add": -0.25},
            "color.vibrance": 0.5,
        }))
        .await,
    );
    assert_eq!(
        second["values"],
        json!({"color.saturation": 1.0, "mask.opacity": 0.25})
    );
    assert_eq!(second["adjusted"], json!(["color.saturation"]));
    assert_eq!(second["ignored"][0]["name"], "color.vibrance");

    let report = structured(call(&client, "get_edits", json!({"path": path})).await);
    assert_eq!(
        report["other"]["masks"][0]["parameters"],
        json!({"color.saturation": 1.0, "mask.opacity": 0.25})
    );

    // In a transparent layer, only the opacity has an effect.
    let hidden = structured(set(json!({"mask.opacity": 0.0, "light.exposure": 1.0})).await);
    assert_eq!(hidden["no_effect"], json!(["light.exposure"]));

    let unknown = error_text(set(json!({"color.vibrance": 0.5})).await);
    assert!(unknown.contains("no known mask parameter"), "{unknown}");
    let no_layer = error_text(
        call(
            &client,
            "set_mask_parameters",
            json!({"path": path, "layer": 9, "parameters": {"light.exposure": 1.0}}),
        )
        .await,
    );
    assert!(
        no_layer.contains("no mask layer with the id 9"),
        "{no_layer}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn inverting_a_mask_selects_the_other_half() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    let before = preview(&client, json!({"path": path})).await;

    structured(call(&client, "add_mask", json!({"path": path, "kind": "sky"})).await);
    structured(
        call(
            &client,
            "set_mask_parameters",
            json!({"path": path, "layer": 0, "parameters": {"light.exposure": -1.5}}),
        )
        .await,
    );
    let inverted = structured(
        call(
            &client,
            "set_mask_inverted",
            json!({"path": path, "layer": 0, "inverted": true}),
        )
        .await,
    );
    assert_eq!(inverted["changed"], true);
    assert_eq!(inverted["component"], 0);
    assert_eq!(inverted["inverted"], true);

    // Inverting a second time to the same value is a no-op.
    let again = structured(
        call(
            &client,
            "set_mask_inverted",
            json!({"path": path, "layer": 0, "inverted": true}),
        )
        .await,
    );
    assert_eq!(again["changed"], false);

    // Now the bottom half (ground) is darkened and the top half (sky) is untouched.
    let after = preview(&client, json!({"path": path})).await;
    assert!(
        (luminance(after[0]) - luminance(before[0])).abs() < 3.0,
        "sky {:?} -> {:?}",
        before[0],
        after[0]
    );
    assert!(
        luminance(after[1]) < luminance(before[1]) - 15.0,
        "ground {:?} -> {:?}",
        before[1],
        after[1]
    );

    // get_edits marks the component as inverted.
    let report = structured(call(&client, "get_edits", json!({"path": path})).await);
    assert_eq!(
        report["other"]["masks"][0]["components"],
        json!(["Sky (inverted)"])
    );

    // Bad layer and out-of-range component are refused.
    let missing = error_text(
        call(
            &client,
            "set_mask_inverted",
            json!({"path": path, "layer": 7, "inverted": true}),
        )
        .await,
    );
    assert!(missing.contains("no mask layer with the id 7"), "{missing}");
    let bad_component = error_text(
        call(
            &client,
            "set_mask_inverted",
            json!({"path": path, "layer": 0, "component": 2, "inverted": false}),
        )
        .await,
    );
    assert!(bad_component.contains("no component 2"), "{bad_component}");
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_mask_keeps_the_other_layers_unchanged() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    for kind in ["sky", "subject"] {
        structured(call(&client, "add_mask", json!({"path": path, "kind": kind})).await);
    }
    structured(
        call(
            &client,
            "set_mask_parameters",
            json!({"path": path, "layer": 1, "parameters": {"light.exposure": -0.75}}),
        )
        .await,
    );
    let before = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();

    let removed = structured(call(&client, "remove_mask", json!({"path": path, "layer": 0})).await);
    assert_eq!(removed["path"], shoot.path("b.ARW"));
    assert_eq!(removed["layer"], 0);
    assert_eq!(removed["name"], "Sky");
    assert_eq!(removed["remaining"], 1);

    let after = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();
    let mut expected = before;
    expected.local.remove_layer(0).unwrap();
    assert_eq!(after, expected);
    assert_eq!(after.local.layers.len(), 1);
    assert_eq!(after.local.layers[0].id, 1);
    assert_eq!(after.local.layers[0].settings.exposure_ev, -0.75);
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_an_unknown_mask_changes_nothing() {
    let shoot = Shoot::new();
    let client = client_with(&shoot, Arc::default()).await;
    let path = shoot.path("b.ARW");
    structured(call(&client, "add_mask", json!({"path": path, "kind": "sky"})).await);
    let before = load_recipe(&rohditor_sidecar::PhotoId::original(
        shoot.root.join("b.ARW"),
    ))
    .unwrap()
    .unwrap();

    let missing = error_text(call(&client, "remove_mask", json!({"path": path, "layer": 9})).await);
    assert!(missing.contains("no mask layer with the id 9"), "{missing}");
    assert_eq!(
        load_recipe(&rohditor_sidecar::PhotoId::original(
            shoot.root.join("b.ARW")
        ))
        .unwrap()
        .unwrap(),
        before
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_live_mask_is_one_undo_step() {
    let shoot = Shoot::new();
    let (_app, live) = live_host(&shoot);
    let live = Arc::into_inner(live).unwrap();
    let host = Arc::new(live.with_mask_models(Arc::new(StubMasks::default())));
    let client = connect(host).await;
    let path = shoot.path("a.ARW");
    structured(call(&client, "add_mask", json!({"path": path, "kind": "sky"})).await);
    // A later edit must survive undoing the removal, rather than being undone with it.
    structured(
        call(
            &client,
            "set_parameters",
            json!({"paths": [path], "parameters": {"light.exposure": 0.4}}),
        )
        .await,
    );

    let removed = structured(call(&client, "remove_mask", json!({"path": path, "layer": 0})).await);
    assert_eq!(removed["remaining"], 0);
    let report = structured(call(&client, "get_edits", json!({"path": path})).await);
    assert_eq!(report["other"]["masks"], json!([]));

    let undone = structured(call(&client, "undo", json!({"path": path})).await);
    assert_eq!(undone["changed"], true);
    assert_eq!(undone["label"], "Agent: remove mask");
    let report = structured(call(&client, "get_edits", json!({"path": path})).await);
    assert_eq!(report["other"]["masks"].as_array().unwrap().len(), 1);
    assert_eq!(report["other"]["masks"][0]["id"], 0);
    let exposure = report["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|parameter| parameter["name"] == "light.exposure")
        .unwrap();
    assert_eq!(exposure["value"], 0.4);
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_mask_is_marked_destructive() {
    let shoot = Shoot::new();
    let client = shoot.client().await;
    let tools = client.list_all_tools().await.unwrap();
    let remove = tools
        .iter()
        .find(|tool| tool.name == "remove_mask")
        .unwrap();
    let hints = remove.annotations.as_ref().unwrap();
    assert_eq!(hints.destructive_hint, Some(true));
}
