//! Export formats of plugins, written like the built-in ones: transactionally, by the host.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use rohditor_core::{
    CollisionPolicy, DescriptiveMetadata, ExportError, ExportFormat, ExportImage,
    ExportMetadataPolicy, ExportReport, ExportSettings, ExportSource, OutputBitDepth, PluginFormat,
    PluginSet, export_image, export_image_with_plugins,
};
use rohditor_edit::PluginParamValue;
use rohditor_image::{
    CameraColorMatrix, CameraMatrixOrigin, DisplayColorSpace, DisplayRgbImage, Orientation,
};
use rohditor_plugin::{Manifest, PluginHost};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo,
    SUPPORTED_EXTENSIONS, UNSUPPORTED_RAW_EXTENSIONS,
};

fn plugins() -> PluginSet {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/export-plugin");
    PluginSet::default().with_plugin(Arc::new(PluginHost::new(None).unwrap().load(&dir).unwrap()))
}

fn settings(plugins: &PluginSet, id: &str) -> ExportSettings {
    let (plugin_id, export) = plugins
        .export_formats()
        .find(|(_, export)| export.id == id)
        .unwrap();
    ExportSettings {
        format: ExportFormat::Plugin(PluginFormat::new(plugin_id, export)),
        ..ExportSettings::default()
    }
}

fn image() -> ExportImage {
    let data = (1..=18).collect();
    ExportImage::Rgb8(DisplayRgbImage::new(3, 2, 9, DisplayColorSpace::SRGB, data).unwrap())
}

fn export(
    plugins: &PluginSet,
    destination: &Path,
    settings: &ExportSettings,
) -> Result<ExportReport, ExportError> {
    let info = source_info();
    let words = DescriptiveMetadata {
        title: "Tide".to_owned(),
        ..DescriptiveMetadata::default()
    };
    let source = ExportSource {
        info: &info,
        descriptive: Some(&words),
    };
    export_image_with_plugins(destination, &image(), source, settings, plugins, &|| false)
}

#[test]
fn a_plugin_encodes_the_pixels_and_the_metadata_the_user_allows() {
    let folder = tempfile::tempdir().unwrap();
    let plugins = plugins();
    let mut settings = settings(&plugins, "dump");
    if let ExportFormat::Plugin(format) = &mut settings.format {
        let level = PluginParamValue::Number(7.0);
        format.params.insert("level".to_owned(), level);
    }
    // Any declared extension will do.
    let destination = folder.path().join("photo.DMP");
    let report = export(&plugins, &destination, &settings).unwrap();
    let file = fs::read(&destination).unwrap();
    assert_eq!(report.bytes_written, file.len() as u64);
    assert!(report.metadata_embedded);
    let text = String::from_utf8_lossy(&file);
    assert!(text.starts_with("DUMP 3x2 8 srgb icc="), "{text}");
    assert!(text.contains("level=7 fast=false mode=1\n"), "{text}");
    assert!(text.contains("Plugin fixture camera"), "the EXIF: {text}");
    assert!(text.contains("Tide"), "the XMP: {text}");
    assert!(file.ends_with(&(1..=18).collect::<Vec<u8>>()));

    settings.metadata = ExportMetadataPolicy::None;
    settings.descriptive_metadata = false;
    settings.collision = CollisionPolicy::Overwrite;
    let report = export(&plugins, &destination, &settings).unwrap();
    assert!(!report.metadata_embedded);
    let file = fs::read(&destination).unwrap();
    assert!(String::from_utf8_lossy(&file).contains(" exif=None xmp=None "));
}

#[test]
fn a_failed_encode_changes_no_file() {
    let folder = tempfile::tempdir().unwrap();
    let plugins = plugins();
    let destination = folder.path().join("photo.ref");
    fs::write(&destination, b"earlier").unwrap();
    let mut settings = settings(&plugins, "refuse");
    assert!(matches!(
        export(&plugins, &destination, &settings),
        Err(ExportError::AlreadyExists { .. })
    ));
    settings.collision = CollisionPolicy::Overwrite;
    let error = export(&plugins, &destination, &settings).unwrap_err();
    assert!(error.to_string().contains("deliberate refusal"), "{error}");
    assert_eq!(fs::read(&destination).unwrap(), b"earlier");
    // No temporary file is left either.
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
}

#[test]
fn choices_the_plugin_cannot_take_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    let plugins = plugins();
    let settings = settings(&plugins, "refuse");
    let ExportFormat::Plugin(format) = &settings.format else {
        panic!("a plugin format");
    };
    let check = |change: fn(&mut PluginFormat)| {
        let mut format = format.clone();
        change(&mut format);
        plugins.check_format(&ExportFormat::Plugin(format))
    };
    assert!(check(|_| {}).is_ok());
    let changes: [fn(&mut PluginFormat); 5] = [
        |format| format.plugin_id = "other".to_owned(),
        |format| format.contribution = "other".to_owned(),
        |format| format.extensions = vec!["jpg".to_owned()],
        |format| format.bit_depth = OutputBitDepth::Sixteen,
        |format| {
            let on = PluginParamValue::Toggle(true);
            format.params.insert("unknown".to_owned(), on);
        },
    ];
    for change in changes {
        assert!(matches!(
            check(change),
            Err(ExportError::PluginFormatUnavailable { .. })
        ));
    }

    // The extension must be one of the format's, and the plain export has no plugins.
    assert!(export(&plugins, &folder.path().join("photo.jpg"), &settings).is_err());
    let destination = folder.path().join("photo.ref");
    assert!(matches!(
        export_image(&destination, &image(), &source_info(), &settings),
        Err(ExportError::PluginFormatUnavailable { .. })
    ));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn no_format_can_have_the_extension_of_a_raw_file_or_a_sidecar() {
    let manifest = |extension: &str| {
        Manifest::parse(&format!(
            r#"
            id = "p"
            name = "P"
            version = "1"
            api_version = "0.1"

            [[export]]
            id = "e"
            label = "E"
            extensions = ["{extension}"]
            bit_depths = [8]
            "#
        ))
    };
    assert!(manifest("webp").is_ok());
    let raw = SUPPORTED_EXTENSIONS
        .iter()
        .chain(UNSUPPORTED_RAW_EXTENSIONS);
    for extension in raw.chain(&["rohdit", "rohsmart", "xmp"]) {
        let error = manifest(extension).unwrap_err().to_string();
        assert!(error.contains("reserved"), "{extension}: {error}");
    }
}

fn source_info() -> RawFileInfo {
    RawFileInfo {
        format: "ARW".to_owned(),
        make: "Plugin fixture".to_owned(),
        model: "Plugin fixture camera".to_owned(),
        clean_make: "Plugin fixture".to_owned(),
        clean_model: "Plugin fixture camera".to_owned(),
        source_size_bytes: 42,
        source_identity: None,
        width: 2,
        height: 2,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
        decoded_bits_per_sample: 16,
        compression: Some("compressed".to_owned()),
        active_area: None,
        crop_area: None,
        photometric_interpretation: PhotometricInterpretation::Cfa {
            pattern: CfaPattern {
                name: "RGGB".to_owned(),
                width: 2,
                height: 2,
            },
        },
        black_levels: LevelPattern {
            values: vec![512.0; 4],
            repeat_width: 2,
            repeat_height: 2,
            components_per_pixel: 1,
        },
        white_levels: vec![16_383.0],
        as_shot_white_balance: [Some(1.0); 4],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0; 9],
            origin: CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Rotate270,
        capture: CaptureMetadata {
            iso: Some(640),
            ..CaptureMetadata::default()
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}
