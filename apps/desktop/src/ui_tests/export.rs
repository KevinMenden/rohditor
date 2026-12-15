//! The export dialog.

use rohditor_engine::export_options::{ExportKind, SizeMode};

use super::*;

fn options(harness: &mut Harness) -> (ExportKind, SizeMode, bool) {
    harness.with_session(|session, _| {
        let options = session.export_options();
        (options.kind, options.size_mode, options.overwrite)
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
