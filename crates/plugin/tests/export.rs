//! End-to-end tests of export formats against a real component (`tests/fixtures/export-plugin`,
//! built from `tests/fixtures/export-guest` by `tests/fixtures/build.sh`).

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use rohditor_image::{DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace};
use rohditor_plugin::{
    COMPONENT_FILE, ExportInput, ExportSamples, Limits, LoadError, MANIFEST_FILE, ParamValue,
    Plugin, PluginFault, PluginHost, RunError, RunOptions,
};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

fn plugin() -> Plugin {
    PluginHost::new(None)
        .unwrap()
        .load(&Path::new(FIXTURES).join("export-plugin"))
        .unwrap()
}

/// 3 x 2 with a different value for every sample.
fn image8(color_space: DisplayColorSpace) -> DisplayRgbImage<u8> {
    DisplayRgbImage::new(3, 2, 9, color_space, (10..28).collect()).unwrap()
}

fn input(samples: ExportSamples<'_>) -> ExportInput<'_> {
    ExportInput {
        samples,
        icc_profile: b"ICC",
        exif: None,
        xmp: None,
    }
}

/// Encode the 8-bit image with the format `id`.
fn encode(plugin: &Plugin, id: &str, limits: Option<Limits>) -> Result<Vec<u8>, RunError> {
    let image = image8(DisplayColorSpace::SRGB);
    let input = input(ExportSamples::Rgb8(&image));
    plugin.encode(id, &input, &BTreeMap::new(), limits, &|| false)
}

#[test]
fn an_encoder_gets_the_pixels_profile_metadata_and_options() {
    let plugin = plugin();
    let image = image8(DisplayColorSpace::SRGB);
    let file = plugin
        .encode(
            "dump",
            &ExportInput {
                exif: Some(b"EXIF"),
                xmp: Some(b"<xmp>"),
                ..input(ExportSamples::Rgb8(&image))
            },
            &BTreeMap::from([
                ("level".to_owned(), ParamValue::Number(4.0)),
                ("fast".to_owned(), ParamValue::Toggle(true)),
            ]),
            None,
            &|| false,
        )
        .unwrap();
    let mut expected =
        b"DUMP 3x2 8 srgb icc=3 exif=Some(4) xmp=Some(5) level=4 fast=true mode=1\nICCEXIF<xmp>"
            .to_vec();
    expected.extend(10..28);
    assert_eq!(file, expected);

    // 16-bit samples arrive whole, and absent metadata as none.
    let data: Vec<u16> = (0..18).map(|value| value * 3_000 + 1).collect();
    let image = DisplayRgbImage::new(2, 3, 6, DisplayColorSpace::DISPLAY_P3, data.clone()).unwrap();
    let input = input(ExportSamples::Rgb16(&image));
    let file = plugin
        .encode("dump", &input, &BTreeMap::new(), None, &|| false)
        .unwrap();
    let mut expected =
        b"DUMP 2x3 16 display-p3 icc=3 exif=None xmp=None level=2.5 fast=false mode=1\nICC"
            .to_vec();
    expected.extend(data.iter().flat_map(|sample| sample.to_be_bytes()));
    assert_eq!(file, expected);
}

#[test]
fn one_component_can_have_adjustments_and_export_formats() {
    let plugin = plugin();
    let frame = LinearRgbImage::new(
        2,
        1,
        6,
        LinearRgbSpace::Rec2020D65,
        vec![0.1_f32, 0.2, 0.3, -0.4, 0.5, 2.0],
    )
    .unwrap();
    let options = RunOptions::default();
    let output = plugin
        .run("double", &frame, &BTreeMap::new(), &options, &|| false)
        .unwrap();
    assert_eq!(output.data(), [0.2, 0.4, 0.6, -0.8, 1.0, 4.0]);
    assert!(encode(&plugin, "dump", None).is_ok());
    // The two kinds do not answer for each other.
    assert_eq!(
        encode(&plugin, "double", None),
        Err(RunError::UnknownContribution("double".to_owned()))
    );
}

#[test]
fn a_declined_photo_leaves_the_plugin_enabled() {
    let plugin = plugin();
    assert_eq!(
        encode(&plugin, "refuse", None),
        Err(RunError::Refused("deliberate refusal".to_owned()))
    );
    assert!(matches!(
        encode(&plugin, "empty", None),
        Err(RunError::Refused(_))
    ));
    assert_eq!(plugin.fault(), None);
}

#[test]
fn cancelling_interrupts_the_encoder_and_keeps_the_plugin_enabled() {
    let plugin = plugin();
    let image = image8(DisplayColorSpace::SRGB);
    let input = input(ExportSamples::Rgb8(&image));
    let polls = AtomicU32::new(0);
    let result = plugin.encode("spin", &input, &BTreeMap::new(), None, &|| {
        polls.fetch_add(1, Ordering::Relaxed) > 5
    });
    assert_eq!(result, Err(RunError::Cancelled));
    assert_eq!(plugin.fault(), None);
}

#[test]
fn a_hung_greedy_or_escaping_encoder_is_disabled() {
    let limits = Limits {
        call_timeout: Duration::from_millis(100),
        memory_bytes: 16 * 1024 * 1024,
        ..Limits::default()
    };
    for (id, fault) in [
        ("spin", PluginFault::TimedOut(limits.call_timeout)),
        ("grow", PluginFault::OutOfMemory(limits.memory_bytes)),
    ] {
        let plugin = plugin();
        assert_eq!(
            encode(&plugin, id, Some(limits)),
            Err(RunError::Fault(fault.clone()))
        );
        assert_eq!(
            encode(&plugin, "dump", None),
            Err(RunError::Disabled(fault))
        );
    }

    // No file system: the attempt traps, and nothing is written.
    let plugin = plugin();
    assert!(matches!(
        encode(&plugin, "write-file", None),
        Err(RunError::Fault(PluginFault::Trap(_)))
    ));
    assert!(!Path::new("stolen.txt").exists());
}

#[test]
fn images_the_format_did_not_declare_are_refused_before_the_plugin_runs() {
    let plugin = plugin();
    let deep = DisplayRgbImage::new(1, 1, 3, DisplayColorSpace::SRGB, vec![1_u16; 3]).unwrap();
    let padded = DisplayRgbImage::new(1, 2, 4, DisplayColorSpace::SRGB, vec![1_u8; 8]).unwrap();
    for (id, samples) in [
        ("refuse", ExportSamples::Rgb16(&deep)),
        ("dump", ExportSamples::Rgb8(&padded)),
    ] {
        let result = plugin.encode(id, &input(samples), &BTreeMap::new(), None, &|| false);
        assert!(matches!(result, Err(RunError::Frame(_))), "{result:?}");
    }
    assert_eq!(plugin.fault(), None);
}

/// The component of the pixel-adjustment fixture has no `encode`.
#[test]
fn a_component_without_the_declared_export_function_does_not_load() {
    let bundle = tempfile::tempdir().unwrap();
    let fixtures = Path::new(FIXTURES);
    std::fs::copy(
        fixtures.join("export-plugin").join(MANIFEST_FILE),
        bundle.path().join(MANIFEST_FILE),
    )
    .unwrap();
    std::fs::copy(
        fixtures.join("test-plugin").join(COMPONENT_FILE),
        bundle.path().join(COMPONENT_FILE),
    )
    .unwrap();
    assert!(matches!(
        PluginHost::new(None).unwrap().load(bundle.path()),
        Err(LoadError::Incompatible(_))
    ));
}
