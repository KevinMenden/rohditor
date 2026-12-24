//! The export dialog.

use std::path::PathBuf;

use rohditor_engine::export_options::{ExportKind, SizeMode};

use super::*;

fn options(harness: &mut Harness) -> (ExportKind, SizeMode, bool) {
    harness.with_session(|session, _| {
        let options = session.export_options();
        (options.kind.clone(), options.size_mode, options.overwrite)
    })
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn the_export_dialog_offers_the_options_of_the_format() {
    let Some((mut harness, ..)) = opened("export-dialog") else {
        return;
    };
    harness.wait_until("the full-resolution frame", Session::export_ready);
    let defaults = options(&mut harness);
    harness.keys("secondary-e");
    harness.find("export-dialog");

    // JPEG has a quality, PNG a bit depth.
    harness.find("choice:format:JPEG");
    assert_eq!(harness.lookup("choice:depth:16-bit"), None);
    harness.click("choice:format:PNG");
    harness.click("choice:depth:16-bit");
    harness.find("choice:depth:8-bit");

    // Every format offers the output color space.
    harness.click("choice:color-space:Display P3");
    harness.find("choice:color-space:sRGB");

    // Sharpening strength only matters once sharpening is on.
    assert_eq!(harness.lookup("choice:sharpening-strength:High"), None);
    harness.click("choice:sharpening:Matte");
    harness.click("choice:sharpening-strength:High");
    harness.click("choice:size:Long edge");
    harness.click("toggle:overwrite");
    harness.capture("export-dialog");

    // Closing without exporting keeps the options of the last export.
    harness.keys("escape");
    harness.draw();
    assert_eq!(harness.lookup("export-dialog"), None);
    assert_eq!(options(&mut harness), defaults);
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn a_file_the_chooser_asked_about_is_replaced() {
    let Some((mut harness, first, _)) = opened("export-replace") else {
        return;
    };
    harness.wait_until("the full-resolution frame", Session::export_ready);
    let mut export = |chosen: PathBuf| {
        harness.with_session(|session, _| {
            let id = session.document().expect("a photo is open").id;
            session.export_to(id, chosen);
        });
        harness.wait_until("the export", |session| {
            session
                .document()
                .is_some_and(|document| document.export_status.is_none())
        });
        harness.with_session(|session, _| {
            let document = session.document().expect("a photo is open");
            document.error.clone()
        })
    };
    let existing = first.with_extension("jpg");
    std::fs::write(&existing, b"an earlier export").expect("scratch");

    // Without an extension the chooser asked about another name, so the file stays.
    let error = export(first.with_extension("")).expect("the file is not replaced");
    assert!(error.contains("already exists"), "{error}");
    assert_eq!(
        std::fs::read(&existing).expect("scratch"),
        b"an earlier export"
    );

    assert_eq!(export(existing.clone()), None);
    image::image_dimensions(existing).expect("the photo was exported");
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn the_hdr_format_offers_a_headroom_and_hides_what_it_cannot_do() {
    let trip = super::files::scratch_tree("export-hdr");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.click_secondary("file:a.arw");
    harness.keys("secondary-shift-e");
    harness.find("export-dialog");

    // A plain JPEG has no headroom, but can be upscaled and sharpened.
    harness.find("choice:upscale:Off");
    harness.find("choice:sharpening:Off");
    assert_eq!(harness.lookup("choice:hdr-headroom:2 stops"), None);

    // A gain-map JPEG has a headroom and neither of the other two.
    harness.click("choice:format:HDR (gain map)");
    harness.find("export-hdr-note");
    harness.click("choice:hdr-headroom:3 stops");
    assert_eq!(harness.lookup("choice:upscale:Off"), None);
    assert_eq!(harness.lookup("choice:sharpening:Off"), None);
    harness.capture("export-hdr");

    // Going back remembers nothing of the headroom's place, but the choices are there again.
    harness.click("choice:format:JPEG");
    harness.find("choice:upscale:Off");
    assert_eq!(harness.lookup("choice:hdr-headroom:3 stops"), None);
}

/// An installed plugin's format is offered with the controls its manifest declares.
#[test]
#[ignore = "requires a wgpu adapter"]
fn a_plugin_format_is_offered_with_its_declared_options() {
    use super::presets::type_text;
    use rohditor_core::OutputBitDepth;
    use rohditor_edit::PluginParamValue;

    let config = scratch_config();
    let plugin = config.join("data/plugins/test.export");
    std::fs::create_dir_all(&plugin).expect("plugin folder");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/plugin/tests/fixtures/export-plugin");
    for file in ["rohditor-plugin.toml", "plugin.wasm"] {
        std::fs::copy(fixture.join(file), plugin.join(file)).expect("fixture");
    }
    let mut harness = Harness::start_in(
        config.clone(),
        size(px(1440.0), px(1000.0)),
        device::engine_context,
        None,
        None,
    );
    harness.open_folder(&super::files::scratch_tree("export-plugin"));
    harness.click_secondary("file:a.arw");
    harness.keys("secondary-shift-e");
    harness.find("export-dialog");
    assert_eq!(harness.lookup("toggle:plugin-fast"), None);

    harness.click("choice:format:Dump");
    harness.click("choice:depth:16-bit");
    harness.click("toggle:plugin-fast");
    harness.click("choice:plugin-mode:Plain");
    harness.capture("export-plugin-format");

    // What the dialog shows is what a preset keeps, typed numbers included.
    harness.keys("escape");
    harness.draw();
    harness.keys("secondary-shift-e");
    harness.click("choice:format:Dump");
    harness.click("toggle:plugin-fast");
    harness.keys("tab");
    type_text(&mut harness, "dump");
    harness.click("button:preset-save");
    let kind = harness
        .with_session(|session, _| session.export_presets()[0].choices().options.kind.clone());
    let ExportKind::Plugin(format) = kind else {
        panic!("a plugin format, not {kind:?}");
    };
    assert_eq!(format.bit_depth, OutputBitDepth::Eight);
    assert_eq!(
        format.params.into_iter().collect::<Vec<_>>(),
        [
            ("fast".to_owned(), PluginParamValue::Toggle(true)),
            ("level".to_owned(), PluginParamValue::Number(2.5)),
        ]
    );
    assert_eq!(harness.lookup("export-error"), None);

    // Without the plugin, a dialog that would start with its format says why it does not.
    let options = harness.with_session(|session, _| session.export_presets()[0].choices().clone());
    drop(harness);
    std::fs::remove_dir_all(&plugin).expect("plugin removed");
    rohditor_engine::export_choices::save_last(Some(&config), &options).expect("last export");
    let mut harness = Harness::start_in(
        config,
        size(px(1440.0), px(1000.0)),
        device::engine_context,
        None,
        None,
    );
    harness.open_folder(&super::files::scratch_tree("export-plugin"));
    harness.click_secondary("file:a.arw");
    harness.keys("secondary-shift-e");
    harness.find("export-error");
    harness.click("choice:format:PNG");
    assert_eq!(harness.lookup("export-error"), None);
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn upscale_options_reflect_installed_packages() {
    use rohditor_engine::models::ModelRole;
    use rohditor_neural::UpscaleFactor;

    let trip = super::files::scratch_tree("export-upscale");
    let mut harness = Harness::new();
    harness.open_folder(&trip);

    // Select one photo so the batch export dialog opens without requiring a decoded RAW.
    harness.click_secondary("file:a.arw");
    let open_batch_export = |harness: &mut Harness| {
        harness.keys("secondary-shift-e");
        harness.find("export-dialog");
    };

    // Without an upscale model installed, both 2x and 4x are unavailable.
    open_batch_export(&mut harness);
    harness.find("choice:upscale:Off");
    harness.find("export-upscale-note");
    harness.click("choice:upscale:2×");
    harness.click("choice:upscale:4×");
    harness.capture("export-upscale-unavailable");
    harness.keys("escape");
    harness.draw();

    // Install a 2x-only package: 2x becomes selectable while 4x stays unavailable.
    std::fs::create_dir_all(&harness.config).expect("scratch");
    let tiny = std::fs::read(super::settings::tiny_model()).expect("tiny.onnx");
    let only_x2_path = harness.config.join("upscale-bsrgan.dtmodel");
    super::settings::write_dtmodel(
        &only_x2_path,
        &[
            (
                "upscale-bsrgan/config.json",
                br#"{
                    "id": "upscale-bsrgan",
                    "name": "BSRGAN 2x",
                    "description": "2x upscaler",
                    "task": "upscale",
                    "arch": "bsrgan",
                    "backend": "onnx",
                    "version": "1.0",
                    "tiling": true,
                    "attributes": { "model_x2": { "input_sizes": [512] } }
                }"#,
            ),
            ("upscale-bsrgan/model_x2.onnx", &tiny),
        ],
    );
    harness.with_session(|session, cx| session.install_neural_model(only_x2_path, cx));
    harness.wait_until("2x upscale installed", |session| {
        session
            .models()
            .models
            .iter()
            .any(|model| model.id == "upscale-bsrgan")
    });

    open_batch_export(&mut harness);
    harness.click("choice:upscale:2×");
    harness.click("choice:upscale:4×");
    harness.capture("export-upscale-2x");
    harness.keys("escape");
    harness.draw();

    // Install a 2x+4x package and select it: both 2x and 4x are selectable.
    let both_path = harness.config.join("upscale-realplksr.dtmodel");
    super::settings::write_dtmodel(
        &both_path,
        &[
            (
                "upscale-realplksr/config.json",
                br#"{
                    "id": "upscale-realplksr",
                    "name": "RealPLKSR",
                    "description": "2x and 4x upscaler",
                    "task": "upscale",
                    "arch": "realplksr",
                    "backend": "onnx",
                    "version": "1.0",
                    "tiling": true,
                    "attributes": {
                        "model_x2": { "input_sizes": [512] },
                        "model_x4": { "input_sizes": [256] }
                    }
                }"#,
            ),
            ("upscale-realplksr/model_x2.onnx", &tiny),
            ("upscale-realplksr/model_x4.onnx", &tiny),
        ],
    );
    harness.with_session(|session, cx| session.install_neural_model(both_path, cx));
    harness.wait_until("2x+4x upscale installed", |session| {
        session
            .models()
            .models
            .iter()
            .any(|model| model.id == "upscale-realplksr")
    });
    harness.with_session(|session, cx| {
        session.select_model(ModelRole::Upscale, "upscale-realplksr".to_owned(), cx);
    });
    assert_eq!(
        harness.with_session(|session, _| {
            session
                .active_upscale_model()
                .map(|model| model.upscale_factors())
        }),
        Some(vec![UpscaleFactor::X2, UpscaleFactor::X4])
    );

    open_batch_export(&mut harness);
    harness.click("choice:upscale:4×");
    harness.capture("export-upscale-4x");
    harness.keys("escape");
    harness.draw();
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn export_presets_are_saved_chosen_and_managed_in_the_dialog() {
    use super::presets::type_text;

    let trip = super::files::scratch_tree("export-presets");
    let mut harness = Harness::new();
    harness.open_folder(&trip);
    harness.click_secondary("file:a.arw");
    harness.keys("secondary-shift-e");
    harness.find("export-dialog");
    harness.find("export-presets-none");

    // Save what the dialog shows. Enter in the name field saves, it does not export.
    harness.click("choice:format:PNG");
    harness.click("choice:depth:16-bit");
    harness.click("choice:color-space:Display P3");
    // The name field is the first stop of the dialog.
    harness.keys("tab");
    type_text(&mut harness, "archive");
    harness.keys("enter");
    harness.draw();
    harness.find("export-dialog");
    harness.find("choice:export-preset:archive");
    assert_eq!(harness.lookup("export-presets-none"), None);
    let saved = harness.with_session(|session, _| {
        session
            .export_presets()
            .iter()
            .map(|preset| {
                (
                    preset.name().to_owned(),
                    preset.choices().options.kind.clone(),
                )
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(saved, [("archive".to_owned(), ExportKind::Png)]);

    // Choosing it fills the dialog again: JPEG has no bit depth, PNG has.
    harness.click("choice:format:JPEG");
    assert_eq!(harness.lookup("choice:depth:16-bit"), None);
    harness.click("choice:export-preset:archive");
    harness.find("choice:depth:16-bit");
    harness.capture("export-presets");

    // Saving under the same name replaces the preset; a typed name renames the chosen one.
    harness.click("choice:format:TIFF");
    harness.click("button:preset-save");
    let replaced = harness.with_session(|session, _| {
        let presets = session.export_presets();
        (presets.len(), presets[0].choices().options.kind.clone())
    });
    assert_eq!(replaced, (1, ExportKind::Tiff));
    // The Save button was pressed; the name field is the stop before it.
    harness.keys("shift-tab secondary-a");
    type_text(&mut harness, "print");
    harness.click("button:preset-rename");
    harness.find("choice:export-preset:print");
    assert_eq!(harness.lookup("choice:export-preset:archive"), None);

    // Deleting asks once more.
    harness.click("button:preset-delete");
    harness.find("choice:export-preset:print");
    harness.click("button:preset-delete-confirm");
    harness.find("export-presets-none");
    assert!(harness.with_session(|session, _| session.export_presets().is_empty()));
}
