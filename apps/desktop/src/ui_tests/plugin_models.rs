//! Data-only model packs in Settings and the existing export model choice.

use rohditor_engine::models::{ModelRole, ModelSource};

use super::*;

fn install_pack(plugins: &Path) {
    let bundle = plugins.join("example.models");
    std::fs::create_dir_all(&bundle).expect("bundle");
    std::fs::write(
        bundle.join("rohditor-plugin.toml"),
        r#"
id = "example.models"
name = "Example model collection"
version = "1.2.0"
api_version = "0.1"
[[models]]
id = "first"
path = "first"
[[models]]
id = "second"
path = "second.dtmodel"
[[models]]
id = "broken"
path = "missing"
"#,
    )
    .expect("manifest");
    let config = br#"{
        "id": "upscale-fixture", "name": "Fixture 2x upscale",
        "description": "A model contributed by a data-only plugin",
        "task": "upscale", "arch": "bsrgan", "backend": "onnx",
        "version": "1.0", "tiling": true,
        "model_card": { "license": "MIT", "author": "Fixture author" },
        "attributes": { "model_x2": { "input_sizes": [512] } }
    }"#;
    let tiny = std::fs::read(settings::tiny_model()).expect("tiny ONNX");
    std::fs::create_dir(bundle.join("first")).expect("first");
    std::fs::write(bundle.join("first/config.json"), config).expect("config");
    std::fs::write(bundle.join("first/model_x2.onnx"), &tiny).expect("onnx");
    settings::write_dtmodel(
        &bundle.join("second.dtmodel"),
        &[
            ("upscale-fixture/config.json", config),
            ("upscale-fixture/model_x2.onnx", &tiny),
        ],
    );
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn plugin_model_packs_are_read_only_selectable_and_toggle_live() {
    let config = scratch_config();
    install_pack(&config.join("data/plugins"));
    let mut harness = Harness::start_in(
        config,
        size(px(1440.0), px(1800.0)),
        device::engine_context,
        None,
        None,
    );
    harness.keys("secondary-,");
    harness.click("settings-section:Neural Models");
    harness.find("plugin-card:example.models");
    harness.find("model-card:plugin:example.models:first");
    harness.find("model-card:plugin:example.models:second");
    assert_eq!(
        harness.lookup("button:remove-model:plugin:example.models:first"),
        None
    );
    assert_eq!(
        harness.lookup("button:remove-model:plugin:example.models:broken"),
        None
    );
    let models = harness.with_session(|session, _| session.models().clone());
    assert_eq!(models.models.len(), 2);
    assert_eq!(models.broken.len(), 1);
    assert!(models.broken[0].reason.contains("example.models"));
    assert!(matches!(models.models[0].source, ModelSource::Plugin(_)));
    let scroll_at = harness.find("settings-dialog").center();
    let select = harness
        .find("button:select-model:plugin:example.models:second")
        .center();
    // Bring the second card's button into the fixed-height Settings viewport before clicking it.
    harness.scroll(scroll_at, point(px(0.0), scroll_at.y - select.y));
    harness.click("button:select-model:plugin:example.models:second");
    let (selected, export_model) = harness.with_session(|session, _| {
        (
            session
                .settings()
                .active_model(ModelRole::Upscale)
                .map(str::to_owned),
            session.active_upscale_model().cloned(),
        )
    });
    assert_eq!(selected.as_deref(), Some("plugin:example.models:second"));
    // Export uses this exact model, including its materialized archive path.
    assert_eq!(
        export_model.map(|model| model.id).as_deref(),
        Some("plugin:example.models:second")
    );
    harness.capture("plugin-model-packs-enabled");
    // The plugin owner switch is at the top of the list.
    harness.scroll(scroll_at, point(px(0.0), px(1_000.0)));
    harness.click("toggle:plugin-enabled:example.models");
    let (models, has_export_model, selected) = harness.with_session(|session, _| {
        (
            session.models().clone(),
            session.active_upscale_model().is_some(),
            session
                .settings()
                .active_model(ModelRole::Upscale)
                .map(str::to_owned),
        )
    });
    assert!(models.models.is_empty());
    assert!(models.broken.is_empty());
    assert!(!has_export_model);
    assert_eq!(selected.as_deref(), Some("plugin:example.models:second"));
    assert_eq!(
        harness.lookup("model-card:plugin:example.models:first"),
        None
    );
    harness.find("plugin-card:example.models");
    harness.capture("plugin-model-packs-disabled");
    harness.click("toggle:plugin-enabled:example.models");
    harness.find("model-card:plugin:example.models:second");
    let restored = harness.with_session(|session, _| session.active_upscale_model().cloned());
    assert_eq!(
        restored.map(|model| model.id).as_deref(),
        Some("plugin:example.models:second")
    );
}
