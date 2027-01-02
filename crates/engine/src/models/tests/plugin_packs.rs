//! Model-pack integration through real plugin discovery, the registry and ONNX Runtime.

use std::fs;

use super::*;
use crate::plugins::{PluginRegistry, PluginStatus};

fn bundle(scratch: &Scratch, id: &str, path: &str) -> PathBuf {
    let directory = scratch.0.join("plugins").join(id);
    fs::create_dir_all(&directory).expect("bundle");
    fs::write(
        directory.join("rohditor-plugin.toml"),
        format!(
            r#"
id = "{id}"
name = "Fixture models"
version = "1.0.0"
api_version = "0.1"
[[models]]
id = "upscale"
path = "{path}"
"#
        ),
    )
    .expect("manifest");
    directory
}

fn unpacked(directory: &Path) {
    fs::create_dir_all(directory).expect("model directory");
    fs::write(directory.join("config.json"), UPSCALE_CONFIG).expect("config");
    fs::write(directory.join("model_x2.onnx"), tiny_model()).expect("onnx");
}

fn discover(scratch: &Scratch, settings: &AppSettings) -> PluginRegistry {
    PluginRegistry::discover(
        Some(&scratch.0.join("plugins")),
        Some(&scratch.0.join("cache")),
        settings,
    )
}

#[test]
fn data_only_pack_is_selectable_read_only_and_disappears_when_disabled_or_removed() {
    let scratch = Scratch::new("plugin-model-lifecycle");
    let directory = bundle(&scratch, "example.pack", "weights");
    unpacked(&directory.join("weights"));
    let mut settings = AppSettings::default();
    let mut plugins = discover(&scratch, &settings);
    assert_eq!(
        plugins.get("example.pack").expect("plugin").status(),
        PluginStatus::Enabled
    );
    assert!(!directory.join("plugin.wasm").exists());
    let registry = scratch.registry().with_plugins(plugins.models());
    let worker_registry = registry.clone();
    let listing = registry.available();
    assert!(listing.broken.is_empty(), "{:?}", listing.broken);
    assert_eq!(listing.models.len(), 1);
    let model = &listing.models[0];
    assert_eq!(model.id, "plugin:example.pack:upscale");
    assert_eq!(model.role, ModelRole::Upscale);
    assert_eq!(model.upscale_factors(), [UpscaleFactor::X2]);
    let ModelSource::Plugin(owner) = &model.source else {
        panic!("plugin attribution")
    };
    assert_eq!(owner.id, "example.pack");
    assert_eq!(owner.manifest.id, "upscale-bsrgan");
    settings.set_active_model(ModelRole::Upscale, model.id.clone());
    assert_eq!(
        registry.active(ModelRole::Upscale, &settings).as_ref(),
        Some(model)
    );
    assert!(registry.remove(&model.id).is_err());
    assert!(
        registry.list().models.is_empty(),
        "never copied into user models"
    );
    assert!(directory.join("weights/model_x2.onnx").exists());

    settings.set_plugin_enabled("example.pack", false);
    plugins.apply(&settings);
    assert!(
        worker_registry.available().models.is_empty(),
        "cloned worker sees disable"
    );
    assert_eq!(
        settings.active_model(ModelRole::Upscale),
        Some(model.id.as_str()),
        "retain the saved choice"
    );
    settings.set_plugin_enabled("example.pack", true);
    plugins.apply(&settings);
    assert_eq!(registry.available().models, listing.models);
    fs::remove_dir_all(directory).expect("remove plugin");
    assert!(worker_registry.available().models.is_empty());
}

#[test]
fn an_old_data_only_listing_owns_its_temporary_snapshot() {
    let scratch = Scratch::new("plugin-model-temporary-snapshot");
    let directory = bundle(&scratch, "example.pack", "weights");
    unpacked(&directory.join("weights"));
    let settings = AppSettings::default();
    let mut plugins = PluginRegistry::discover(Some(&scratch.0.join("plugins")), None, &settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    let listing = registry.available();
    assert_eq!(listing.models.len(), 1);
    let old_path = listing.models[0].path.clone();
    assert!(!old_path.starts_with(&directory));

    fs::remove_dir_all(&directory).expect("remove source bundle");
    plugins.reload(&settings, "example.pack");
    assert!(registry.available().models.is_empty());
    assert_eq!(
        fs::read_to_string(old_path.join("config.json")).expect("old snapshot remains usable"),
        UPSCALE_CONFIG
    );
    let queued = listing.models[0].clone();
    drop(listing);
    ModelRegistry::load_upscaler(&queued, UpscaleFactor::X2, Backend::Cpu)
        .expect("a queued export retains its snapshot");
    drop(queued);
    assert!(
        !old_path.exists(),
        "the last owner releases the temporary snapshot"
    );
}

#[test]
fn archived_pack_is_cached_and_invalid_siblings_are_nonfatal() {
    let scratch = Scratch::new("plugin-model-archive");
    let directory = bundle(&scratch, "example.archive", "weights.dtmodel");
    let archive = scratch.archive(
        "pack.dtmodel",
        &[
            ("upscale-bsrgan/config.json", UPSCALE_CONFIG.as_bytes()),
            ("upscale-bsrgan/model_x2.onnx", &tiny_model()),
        ],
    );
    fs::copy(archive, directory.join("weights.dtmodel")).expect("bundle archive");
    let bad = bundle(&scratch, "example.bad", "broken");
    unpacked(&bad.join("broken"));
    fs::remove_file(bad.join("broken/model_x2.onnx")).expect("incomplete package");
    let settings = AppSettings::default();
    let plugins = discover(&scratch, &settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    let listing = registry.available();
    assert_eq!(listing.models.len(), 1);
    assert_eq!(listing.broken.len(), 1);
    assert!(listing.broken[0].is_plugin());
    assert!(listing.broken[0].reason.contains("example.bad"));
    assert!(registry.remove(&listing.broken[0].id).is_err());
    let path = &listing.models[0].path;
    assert!(
        path.starts_with(
            scratch
                .0
                .join("cache/model-packs")
                .canonicalize()
                .expect("cache")
        )
    );
    assert!(path.join("config.json").is_file());
    let again = discover(&scratch, &settings);
    assert_eq!(
        scratch.registry().with_plugins(again.models()).available(),
        listing
    );
    fs::remove_dir_all(directory).expect("remove source bundle");
    assert!(
        registry.available().models.is_empty(),
        "cache alone does not register models"
    );
    assert!(path.is_dir(), "loaded jobs may still use the cache");
}

#[test]
fn equal_package_ids_do_not_shadow_user_models_or_other_plugins() {
    let scratch = Scratch::new("plugin-model-ids");
    for id in ["example.a", "example.b"] {
        let directory = bundle(&scratch, id, "weights");
        unpacked(&directory.join("weights"));
    }
    let registry = scratch.registry();
    unpacked(&registry.directory().join("upscale-bsrgan"));
    let plugins = discover(&scratch, &AppSettings::default());
    let registry = registry.with_plugins(plugins.models());
    let ids: Vec<_> = registry
        .available()
        .models
        .into_iter()
        .map(|model| model.id)
        .collect();
    assert_eq!(
        ids,
        [
            "plugin:example.a:upscale",
            "plugin:example.b:upscale",
            "upscale-bsrgan"
        ]
    );
}

#[test]
fn missing_malformed_or_unsafe_packs_are_diagnostics_not_startup_errors() {
    let scratch = Scratch::new("plugin-model-invalid");
    bundle(&scratch, "example.missing", "absent");
    let bad = bundle(&scratch, "example.config", "weights");
    unpacked(&bad.join("weights"));
    fs::write(bad.join("weights/config.json"), b"{}").expect("invalid config");
    let zip = bundle(&scratch, "example.zip", "bad.dtmodel");
    let archive = scratch.archive("bad.dtmodel", &[("../escape", b"no")]);
    fs::copy(archive, zip.join("bad.dtmodel")).expect("bad archive");
    let plugins = discover(&scratch, &AppSettings::default());
    let listing = scratch
        .registry()
        .with_plugins(plugins.models())
        .available();
    assert!(listing.models.is_empty());
    assert_eq!(listing.broken.len(), 3);
    assert!(!scratch.0.join("escape").exists());
}

#[cfg(unix)]
#[test]
fn model_pack_symlinks_are_refused_including_config_and_onnx_files() {
    for linked in ["weights", "config.json", "model_x2.onnx"] {
        let scratch = Scratch::new("plugin-model-symlink");
        let directory = bundle(&scratch, "example.link", "weights");
        unpacked(&directory.join("weights"));
        let path = if linked == "weights" {
            directory.join(linked)
        } else {
            directory.join("weights").join(linked)
        };
        let outside = scratch.0.join("outside");
        fs::rename(&path, &outside).expect("move outside");
        std::os::unix::fs::symlink(outside, path).expect("symlink");
        let plugins = discover(&scratch, &AppSettings::default());
        let listing = scratch
            .registry()
            .with_plugins(plugins.models())
            .available();
        assert!(listing.models.is_empty(), "{linked}");
        assert_eq!(listing.broken.len(), 1);
        assert!(
            listing.broken[0].reason.contains("symlink"),
            "{:?}",
            listing.broken
        );
    }
}

#[test]
fn plugin_demosaic_loads_via_the_host_and_disabled_startup_does_not_read_weights() {
    let scratch = Scratch::new("plugin-model-demosaic");
    let directory = bundle(&scratch, "example.raw", "weights");
    fs::create_dir(directory.join("weights")).expect("weights");
    fs::write(
        directory.join("weights/config.json"),
        rawdenoise_config("rawdenoise-test", "1.0"),
    )
    .expect("config");
    fs::write(directory.join("weights/model_bayer.onnx"), tiny_model()).expect("onnx");
    let mut settings = AppSettings::default();
    settings.set_cpu_only(true);
    settings.set_plugin_enabled("example.raw", false);
    let mut plugins = discover(&scratch, &settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    assert!(registry.available().models.is_empty());
    settings.set_plugin_enabled("example.raw", true);
    plugins.apply(&settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    let active = (registry.active(ModelRole::Demosaic, &settings)).expect("the pack's model");
    let model = ModelRegistry::load_demosaicer(&active, Backend::Cpu).expect("host ONNX loader");
    assert!(matches!(
        model.contract(),
        rohditor_neural::NeuralDemosaicContract::BayerV1(_)
    ));
    let mosaic = rohditor_image::MosaicImage::new(
        31,
        19,
        33,
        rohditor_image::BayerPattern::Grbg,
        (0..33 * 19).map(|i| (i % 97) as f32 / 100.0).collect(),
    )
    .expect("asymmetric padded mosaic");
    let rgb = model
        .reconstruct(&mosaic, [1.5, 1.0, 1.2], &|| false)
        .expect("host inference");
    assert_eq!((rgb.width(), rgb.height()), (31, 19));
    assert!(rgb.data().iter().all(|sample| sample.is_finite()));
}

#[test]
fn interactive_mask_provider_uses_the_live_plugin_model_choices() {
    let scratch = Scratch::new("plugin-model-mask");
    let directory = bundle(&scratch, "example.mask", "weights");
    fs::create_dir(directory.join("weights")).expect("weights");
    fs::write(
        directory.join("weights/config.json"),
        br#"{
        "id": "mask-fixture", "name": "Mask fixture", "description": "Registry fixture",
        "task": "mask", "arch": "sam2", "backend": "onnx", "version": "1.0", "tiling": false
    }"#,
    )
    .expect("config");
    for name in ["encoder.onnx", "decoder.onnx"] {
        fs::write(directory.join("weights").join(name), tiny_model()).expect("ONNX");
    }
    let mut settings = AppSettings::default();
    let mut plugins = discover(&scratch, &settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    let model = registry
        .active(ModelRole::InteractiveMask, &settings)
        .expect("interactive choice");
    let provider = crate::mask_inference::installed_mask_models_with_plugins(
        Some(&scratch.0.join("data")),
        true,
        plugins.models(),
    );
    // These are valid ONNX files, but deliberately not SAM tensors: reaching the
    // contract check proves the provider found the plugin package, not user models.
    let error = provider
        .load_interactive(Some(&model.id))
        .expect_err("not SAM tensors");
    assert!(
        !matches!(error, NeuralError::ModelMissing { .. }),
        "{error}"
    );
    settings.set_plugin_enabled("example.mask", false);
    plugins.apply(&settings);
    assert!(matches!(
        provider.load_interactive(Some(&model.id)),
        Err(NeuralError::ModelMissing { .. })
    ));
}

#[test]
fn mixed_plugin_keeps_valid_packs_when_one_is_broken_and_withdraws_them_after_a_fault() {
    let scratch = Scratch::new("plugin-model-mixed");
    let directory = bundle(&scratch, "test.fixture", "weights");
    unpacked(&directory.join("weights"));
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    fs::copy(fixture.join("plugin.wasm"), directory.join("plugin.wasm")).expect("component");
    let manifest = fs::read_to_string(fixture.join("rohditor-plugin.toml")).expect("manifest");
    fs::write(directory.join("rohditor-plugin.toml"), format!("{manifest}\n[[models]]\nid = \"upscale\"\npath = \"weights\"\n[[models]]\nid = \"broken\"\npath = \"missing\"\n")).expect("mixed manifest");
    let mut settings = AppSettings::default();
    settings.set_accepted_plugin_capabilities(
        "test.fixture",
        std::collections::BTreeSet::from(["bundle-read".to_owned()]),
    );
    let plugins = discover(&scratch, &settings);
    let registry = scratch.registry().with_plugins(plugins.models());
    let available = registry.available();
    assert_eq!(
        available.models.len(),
        1,
        "status: {:?}; listing: {available:?}",
        plugins.get("test.fixture").map(|plugin| plugin.status())
    );
    assert_eq!(available.broken.len(), 1);
    let runtime = plugins
        .get("test.fixture")
        .expect("plugin")
        .enabled_plugin()
        .expect("runtime");
    let frame = rohditor_image::LinearRgbImage::new(
        3,
        2,
        9,
        rohditor_image::LinearRgbSpace::Rec2020D65,
        vec![0.5; 18],
    )
    .expect("frame");
    runtime
        .run(
            "trap",
            &frame,
            &std::collections::BTreeMap::new(),
            &rohditor_plugin::RunOptions::default(),
            &|| false,
        )
        .expect_err("trap");
    assert!(registry.available().models.is_empty());
    assert!(registry.available().broken.is_empty());
}
