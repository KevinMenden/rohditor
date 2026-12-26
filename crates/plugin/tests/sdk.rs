//! The plugins under `sdk/` (the starter template and the reference plugins)
//! build with the plugin SDK, load in the plugin host and compute what they promise.
//!
//! Ignored by default: it builds `sdk/` for `wasm32-wasip2`, which needs that target
//! (`rustup target add wasm32-wasip2`). `scripts/check.sh` runs it when the target is installed.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use rohditor_image::{DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{
    COMPONENT_FILE, CaptureInfo, CommandPhoto, ExportInput, ExportSamples, Limits, MANIFEST_FILE,
    ParamValue, Plugin, PluginHost, RunOptions, SettingChange,
};

fn sdk_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk")
}

/// Build every plugin under `sdk/` once, in release, as the template tells authors to.
fn build_sdk() {
    static BUILT: OnceLock<()> = OnceLock::new();
    BUILT.get_or_init(|| {
        let status = Command::new(env!("CARGO"))
            .args([
                "build",
                "--release",
                "--locked",
                "--target",
                "wasm32-wasip2",
            ])
            .arg("--manifest-path")
            .arg(sdk_dir().join("Cargo.toml"))
            .status()
            .unwrap();
        assert!(
            status.success(),
            "building sdk/ failed (is the target installed? rustup target add wasm32-wasip2)"
        );
    });
}

/// Bundle the plugin in `sdk/<folder>` (its manifest and its built component) and load it.
fn load(host: &PluginHost, bundle: &Path, folder: &str, wasm: &str) -> Plugin {
    build_sdk();
    let sdk = sdk_dir();
    std::fs::copy(
        sdk.join(folder).join(MANIFEST_FILE),
        bundle.join(MANIFEST_FILE),
    )
    .unwrap();
    std::fs::copy(
        sdk.join("target/wasm32-wasip2/release").join(wasm),
        bundle.join(COMPONENT_FILE),
    )
    .unwrap();
    host.load(bundle).unwrap()
}

/// An asymmetric frame with negative samples and samples above 1.
fn frame(width: usize, height: usize) -> LinearRgbImage<f32> {
    let mut data = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            data.push(x as f32 * 0.03 - 0.2);
            data.push(y as f32 * 0.05 + 0.1);
            data.push(((x * 7 + y * 3) % 11) as f32 * 0.4);
        }
    }
    LinearRgbImage::new(width, height, width * 3, LinearRgbSpace::Rec2020D65, data).unwrap()
}

fn options() -> RunOptions {
    RunOptions {
        threads: 2,
        tile_size: 16,
        limits: Limits::default(),
    }
}

/// The pixel at `(x, y)`.
fn px(image: &LinearRgbImage<f32>, x: usize, y: usize) -> [f32; 3] {
    image.pixel(x, y).unwrap().try_into().unwrap()
}

fn number(id: &str, value: f32) -> (String, ParamValue) {
    (id.to_owned(), ParamValue::Number(value))
}

fn assert_close(actual: [f32; 3], expected: [f32; 3], at: (usize, usize)) {
    for (a, e) in actual.iter().zip(expected) {
        assert!(
            (a - e).abs() <= 1e-5 * e.abs().max(1.0),
            "pixel {at:?}: {actual:?} != {expected:?}"
        );
    }
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn template_scales_by_stops() {
    let bundle = tempfile::tempdir().unwrap();
    let plugin = load(
        &PluginHost::new(None).unwrap(),
        bundle.path(),
        "template",
        "rohditor_plugin_template.wasm",
    );
    let input = frame(37, 21);
    let params = BTreeMap::from([number("stops", 1.0)]);
    let output = plugin
        .run("exposure", &input, &params, &options(), &|| false)
        .unwrap();
    let expected: Vec<f32> = input.data().iter().map(|v| v * 2.0).collect();
    assert_eq!(output.data(), expected);
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn bw_mixer_defaults_to_rec2020_luminance() {
    let bundle = tempfile::tempdir().unwrap();
    let plugin = load(
        &PluginHost::new(None).unwrap(),
        bundle.path(),
        "bw-mixer",
        "rohditor_plugin_bw_mixer.wasm",
    );
    let input = frame(37, 21);
    let output = plugin
        .run("bw-mixer", &input, &BTreeMap::new(), &options(), &|| false)
        .unwrap();
    for y in 0..21 {
        for x in 0..37 {
            let [r, g, b] = px(&input, x, y);
            // The default weights sum to 1, so normalizing leaves them as they are.
            let luma = (0.2627 * r + 0.678 * g + 0.0593 * b) / (0.2627 + 0.678 + 0.0593);
            assert_close(px(&output, x, y), [luma; 3], (x, y));
        }
    }
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn bw_mixer_follows_the_channel_weights_and_tints() {
    let bundle = tempfile::tempdir().unwrap();
    let plugin = load(
        &PluginHost::new(None).unwrap(),
        bundle.path(),
        "bw-mixer",
        "rohditor_plugin_bw_mixer.wasm",
    );
    let input = frame(29, 13);

    // Blue only, normalized: the gray value is the blue channel.
    let blue = BTreeMap::from([
        number("red", 0.0),
        number("green", 0.0),
        number("blue", 2.0),
    ]);
    let output = plugin
        .run("bw-mixer", &input, &blue, &options(), &|| false)
        .unwrap();
    for y in 0..13 {
        for x in 0..29 {
            let b = px(&input, x, y)[2];
            assert_close(px(&output, x, y), [b; 3], (x, y));
        }
    }

    // A warm tint changes the hue but keeps the Rec.2020 luminance of the gray value.
    let tinted = BTreeMap::from([number("tint_hue", 35.0), number("tint_amount", 0.5)]);
    let output = plugin
        .run("bw-mixer", &input, &tinted, &options(), &|| false)
        .unwrap();
    let [r, g, b] = px(&output, 20, 10);
    let [ir, ig, ib] = px(&input, 20, 10);
    let gray = 0.2627 * ir + 0.678 * ig + 0.0593 * ib;
    assert!(gray > 0.0 && r > g && g > b, "warm tint: {:?}", [r, g, b]);
    assert!((0.2627 * r + 0.678 * g + 0.0593 * b - gray).abs() < 1e-4);
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn bw_mixer_applies_contrast_without_normalizing() {
    let bundle = tempfile::tempdir().unwrap();
    let plugin = load(
        &PluginHost::new(None).unwrap(),
        bundle.path(),
        "bw-mixer",
        "rohditor_plugin_bw_mixer.wasm",
    );
    let input = frame(29, 13);
    let params = BTreeMap::from([
        number("red", 0.5),
        number("green", 1.0),
        number("blue", 0.0),
        ("normalize".to_owned(), ParamValue::Toggle(false)),
        number("contrast", 0.5),
    ]);
    let output = plugin
        .run("bw-mixer", &input, &params, &options(), &|| false)
        .unwrap();
    for y in 0..13 {
        for x in 0..29 {
            let [r, g, _] = px(&input, x, y);
            // Unnormalized weights, then a power curve of exponent 1.5 through middle gray,
            // mirrored for negative values.
            let gray: f32 = 0.5 * r + g;
            let expected = 0.18 * (gray.abs() / 0.18).powf(1.5).copysign(gray);
            assert_close(px(&output, x, y), [expected; 3], (x, y));
        }
    }
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2; scripts/check.sh runs it with the target installed"]
fn the_webp_export_writes_a_file_and_declines_an_image_webp_cannot_hold() {
    let bundle = tempfile::tempdir().unwrap();
    let host = PluginHost::new(None).unwrap();
    let plugin = load(
        &host,
        bundle.path(),
        "webp-export",
        "rohditor_plugin_webp_export.wasm",
    );
    let encode = |width: usize| {
        let data = (0..width * 6).map(|index| index as u8).collect();
        let image =
            DisplayRgbImage::new(width, 2, width * 3, DisplayColorSpace::SRGB, data).unwrap();
        let input = ExportInput {
            samples: ExportSamples::Rgb8(&image),
            icc_profile: b"profile",
            exif: Some(b"exif data"),
            xmp: Some(b"<xmp/>"),
        };
        plugin.encode("webp", &input, &BTreeMap::new(), None, &|| false)
    };
    let file = encode(40).unwrap();
    assert!(file.starts_with(b"RIFF") && &file[8..12] == b"WEBP");
    for part in [&b"profile"[..], b"exif data", b"<xmp/>"] {
        assert!(file.windows(part.len()).any(|window| window == part));
    }

    let error = encode(16_385).unwrap_err();
    assert!(error.to_string().contains("16384"), "{error}");
    assert!(encode(40).is_ok(), "declining a photo keeps the plugin on");
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2; scripts/check.sh runs it with the target installed"]
fn the_auto_exposure_commands_measure_the_photo() {
    let bundle = tempfile::tempdir().unwrap();
    let plugin = load(
        &PluginHost::new(None).unwrap(),
        bundle.path(),
        "auto-exposure",
        "rohditor_plugin_auto_exposure.wasm",
    );
    // Three gray pixels: the median is two stops under middle gray, the brightest a stop over
    // diffuse white.
    let levels = [2.0_f32, 0.01, 0.045];
    let proxy = LinearRgbImage::new(
        3,
        1,
        9,
        LinearRgbSpace::Rec2020D65,
        levels.iter().flat_map(|&level| [level; 3]).collect(),
    )
    .unwrap();
    let photo = CommandPhoto {
        settings: Vec::new(),
        capture: CaptureInfo::default(),
        proxy,
    };
    for (command, stops) in [("midtones", 2.0), ("highlights", -1.0)] {
        let changes = plugin.run_command(command, &photo, None, &|| false);
        let expected = SettingChange {
            name: "light.exposure".to_owned(),
            value: stops,
        };
        assert_eq!(changes, Ok(vec![expected]));
    }
}
