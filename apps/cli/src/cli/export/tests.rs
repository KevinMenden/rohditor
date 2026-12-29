//! The batch from argument parsing to files on disk, with a decoder that
//! needs no RAW files.

// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser;
use rohditor_core::CpuPipeline;
use rohditor_edit::{EditRecipe, PluginEdit};
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::settings::AppSettings;
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, LevelPattern, PhotometricInterpretation,
    RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
};

use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::export_options::ExportKind;
use rohditor_engine::export_presets::{ExportPreset, ExportPresetStore};

use super::{ExportArguments, run, session_plugin_set};
use crate::cli::args::{Cli, Command};
use crate::cli::inputs::resolve_inputs;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

/// A scratch folder of stand-in RAW files, removed on drop.
struct Shoot(PathBuf);

impl Shoot {
    fn new(names: &[&str]) -> Self {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("rohditor-cli-export-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in names {
            fs::write(root.join(name), b"raw").unwrap();
        }
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn files(&self, extension: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| {
                Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext == extension)
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Shoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Decodes every file to the same tiny frame, except those named `bad*`.
struct FakeDecoder;

impl RawDecoder for FakeDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("bad"))
        {
            return Err(RawError::Corrupt {
                path: path.to_path_buf(),
                reason: "damaged fixture".to_owned(),
            });
        }
        Ok(Box::new(FakeSession))
    }
}

struct FakeSession;

impl RawSession for FakeSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(fake_frame().info)
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        Ok(fake_frame())
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        Ok(None)
    }
}

fn fake_frame() -> RawFrame {
    let (width, height) = (4, 4);
    // Asymmetric, so a wrong layout would show.
    let mosaic: Vec<u16> = (0..width * height)
        .map(|index| match (index / width % 2, index % width % 2) {
            (0, 0) => 20_000,
            (1, 1) => 40_000,
            _ => 30_000,
        })
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "CLI fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "CLI fixture".to_owned(),
            source_size_bytes: 3,
            source_identity: None,
            width,
            height,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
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
                values: vec![0.0; 4],
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            },
            white_levels: vec![u16::MAX.into()],
            as_shot_white_balance: [Some(1.0); 4],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}

fn parse(arguments: &[&str]) -> ExportArguments {
    let cli = Cli::try_parse_from(
        ["rohditor-cli", "export", "--processor", "cpu"]
            .into_iter()
            .chain(arguments.iter().copied()),
    )
    .unwrap();
    let Command::Export(arguments) = cli.command else {
        panic!("expected the export command");
    };
    arguments
}

/// Export with the fake decoder; the log is returned as text.
fn export(arguments: &[&str]) -> (anyhow::Result<()>, String) {
    export_with_presets(None, arguments)
}

/// Like [`export`], with the export presets of the configuration folder `config`.
fn export_with_presets(config: Option<&Path>, arguments: &[&str]) -> (anyhow::Result<()>, String) {
    export_with_plugins(&PluginRegistry::default(), config, arguments)
}

fn export_with_plugins(
    plugins: &PluginRegistry,
    config: Option<&Path>,
    arguments: &[&str],
) -> (anyhow::Result<()>, String) {
    let mut log = Vec::new();
    let arguments = parse(arguments);
    let result = resolve_inputs(&arguments.inputs, arguments.recursive).and_then(|files| {
        run(
            &arguments,
            &files,
            CpuPipeline::default().with_plugins(session_plugin_set(plugins)),
            plugins,
            Arc::new(FakeDecoder),
            config,
            &mut log,
        )
    });
    (result, String::from_utf8(log).unwrap())
}

#[test]
fn missing_plugin_edits_are_reported() {
    let shoot = Shoot::new(&["a.arw"]);
    let photo = rohditor_sidecar::PhotoId::original(shoot.path("a.arw"));
    let recipe = EditRecipe {
        plugins: vec![PluginEdit {
            instance_id: "missing".to_owned(),
            plugin_id: "missing.plugin".to_owned(),
            contribution: "gain".to_owned(),
            plugin_version: "1.0.0".to_owned(),
            enabled: true,
            params: Default::default(),
        }],
        ..EditRecipe::default()
    };
    rohditor_sidecar::save_recipe(&photo, &recipe).unwrap();

    let (result, log) = export(&[path_text(&shoot.path("a.arw"))]);
    result.unwrap();
    assert!(
        log.contains("The plugin missing.plugin is not installed"),
        "{log}"
    );
}

fn path_text(path: &Path) -> &str {
    path.to_str().unwrap()
}

#[test]
fn a_folder_is_exported_next_to_the_sources_by_default() {
    let shoot = Shoot::new(&["b.arw", "a.arw", "notes.txt"]);

    let (result, log) = export(&[path_text(&shoot.0)]);

    result.unwrap();
    assert_eq!(shoot.files("jpg"), ["a-edited.jpg", "b-edited.jpg"]);
    assert!(log.contains("[1/2] exported a.arw"), "{log}");
    assert!(
        log.contains("Exported 2, skipped 0, failed 0 of 2 files."),
        "{log}"
    );
}

#[test]
fn format_destination_and_template_decide_the_output() {
    let shoot = Shoot::new(&["a.arw", "b.arw"]);
    let out = shoot.path("out");
    fs::create_dir(&out).unwrap();

    let (result, _) = export(&[
        path_text(&shoot.path("a.arw")),
        path_text(&shoot.path("b.arw")),
        "--format",
        "png",
        "--destination",
        path_text(&out),
        "--name-template",
        "shot-{seq:3}-{name}",
    ]);

    result.unwrap();
    let mut written: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    written.sort();
    assert_eq!(written, ["shot-001-a.png", "shot-002-b.png"]);
}

/// A configuration folder with the export preset "Contact sheet": a PNG named `sheet-{name}`.
fn config_with_preset() -> tempfile::TempDir {
    let config = tempfile::tempdir().unwrap();
    let mut choices = ExportChoices::default();
    choices.options.kind = ExportKind::Png;
    choices.naming.template = "sheet-{name}".to_owned();
    ExportPresetStore::load(Some(config.path()))
        .save(ExportPreset::new("Contact sheet", choices).unwrap())
        .unwrap();
    config
}

#[test]
fn a_preset_decides_the_format_and_naming_and_the_destination_still_applies() {
    let config = config_with_preset();
    let shoot = Shoot::new(&["a.arw"]);
    let input = path_text(&shoot.path("a.arw")).to_owned();

    let (result, _) =
        export_with_presets(Some(config.path()), &[&input, "--preset", "contact SHEET"]);
    result.unwrap();
    assert_eq!(shoot.files("png"), ["sheet-a.png"]);

    let out = shoot.path("out");
    fs::create_dir(&out).unwrap();
    let (result, _) = export_with_presets(
        Some(config.path()),
        &[
            &input,
            "--preset",
            "Contact sheet",
            "--destination",
            path_text(&out),
        ],
    );
    result.unwrap();
    assert!(out.join("sheet-a.png").is_file());
}

#[test]
fn an_unknown_preset_is_rejected_before_anything_is_exported() {
    let config = config_with_preset();
    let shoot = Shoot::new(&["a.arw"]);
    let input = path_text(&shoot.path("a.arw")).to_owned();

    let (result, _) = export_with_presets(Some(config.path()), &[&input, "--preset", "Web"]);
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("Web") && error.contains("Contact sheet"),
        "{error}"
    );
    assert!(shoot.files("jpg").is_empty() && shoot.files("png").is_empty());
}

#[test]
fn a_preset_cannot_be_combined_with_the_options_it_replaces() {
    for option in [
        ["--format", "png"],
        ["--jpeg-quality", "80"],
        ["--name-template", "x"],
    ] {
        let parsed = Cli::try_parse_from(
            ["rohditor-cli", "export", "a.arw", "--preset", "Web"]
                .into_iter()
                .chain(option),
        );
        assert!(parsed.is_err(), "{option:?}");
    }
}

#[test]
fn the_photos_words_and_the_editors_credits_are_written_unless_left_out() {
    use rohditor_engine::export_metadata::ExportCredits;
    use rohditor_engine::settings;
    use rohditor_sidecar::photo_metadata::PhotoMetadata;

    let shoot = Shoot::new(&["a.ARW"]);
    let config = tempfile::tempdir().unwrap();
    let mut saved = settings::AppSettings::default();
    saved.set_export_credits(ExportCredits {
        creator: "Zoë".to_owned(),
        copyright: String::new(),
    });
    settings::save(Some(config.path()), &saved).unwrap();
    rohditor_sidecar::update_photo_metadata(
        &rohditor_sidecar::PhotoId::original(shoot.path("a.ARW")),
        |_| PhotoMetadata {
            title: "Dawn".to_owned(),
            ..PhotoMetadata::default()
        },
    )
    .unwrap();

    let written = |options: &[&str]| {
        let photo = shoot.path("a.ARW");
        let arguments = [&[path_text(&photo), "--on-collision", "overwrite"], options].concat();
        export_with_presets(Some(config.path()), &arguments)
            .0
            .unwrap();
        let bytes = fs::read(shoot.path("a-edited.jpg")).unwrap();
        ["Dawn", "Zoë", "CLI fixture"].map(|text| {
            bytes
                .windows(text.len())
                .any(|window| window == text.as_bytes())
        })
    };
    assert_eq!(written(&[]), [true, true, true]);
    assert_eq!(written(&["--no-description"]), [false, false, true]);
    assert_eq!(written(&["--metadata", "none"]), [false, false, false]);
}

#[test]
fn a_failed_photo_is_reported_and_fails_the_command_but_not_the_others() {
    let shoot = Shoot::new(&["a.arw", "bad.arw", "c.arw"]);

    let (result, log) = export(&[path_text(&shoot.0)]);

    let error = result.unwrap_err().to_string();
    assert_eq!(error, "1 of 3 files failed");
    assert_eq!(shoot.files("jpg"), ["a-edited.jpg", "c-edited.jpg"]);
    assert!(log.contains("[2/3] FAILED bad.arw"), "{log}");
    assert!(log.contains("failed: "), "failures are listed again: {log}");
}

#[test]
fn collisions_skip_rename_or_overwrite_as_asked() {
    let shoot = Shoot::new(&["a.arw"]);
    let existing = shoot.path("a-edited.jpg");
    fs::write(&existing, b"keep me").unwrap();
    let input = path_text(&shoot.path("a.arw")).to_owned();

    // Skipping is not a failure.
    let (result, log) = export(&[&input]);
    result.unwrap();
    assert!(log.contains("skipped a.arw"), "{log}");
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");

    let (result, _) = export(&[&input, "--on-collision", "rename"]);
    result.unwrap();
    assert_eq!(shoot.files("jpg"), ["a-edited-1.jpg", "a-edited.jpg"]);
    assert_eq!(fs::read(&existing).unwrap(), b"keep me");

    let (result, _) = export(&[&input, "--on-collision", "overwrite"]);
    result.unwrap();
    assert_ne!(fs::read(&existing).unwrap(), b"keep me");
}

#[test]
fn a_fixed_recipe_is_used_in_place_of_the_sidecars() {
    let shoot = Shoot::new(&["a.arw"]);
    // A damaged sidecar would fail the photo if it were read.
    fs::write(shoot.path("a.arw.rohdit"), b"not json").unwrap();
    let recipe = shoot.path("look.rohdit");
    rohditor_sidecar::save_recipe(
        &rohditor_sidecar::PhotoId::original(shoot.path("other.arw")),
        &Default::default(),
    )
    .unwrap();
    fs::rename(shoot.path("other.arw.rohdit"), &recipe).unwrap();

    let (result, log) = export(&[
        path_text(&shoot.path("a.arw")),
        "--recipe",
        path_text(&recipe),
    ]);

    result.unwrap();
    assert!(log.contains("--recipe"), "{log}");
    assert_eq!(shoot.files("jpg"), ["a-edited.jpg"]);
}

#[test]
fn bad_options_are_rejected_before_anything_is_exported() {
    let shoot = Shoot::new(&["a.arw"]);
    let input = path_text(&shoot.path("a.arw")).to_owned();

    for (options, message) in [
        (
            &["--jpeg-quality", "90", "--format", "png"][..],
            "--jpeg-quality",
        ),
        (&["--bit-depth", "16"][..], "--bit-depth"),
        (&["--tiff-compression", "lzw"][..], "--tiff-compression"),
        (&["--name-template", "{nope}"][..], "--name-template"),
        (&["--recipe", "/nonexistent/look.rohdit"][..], "--recipe"),
        (&["--upscale-model", "/tmp/pkg"][..], "--upscale"),
    ] {
        let mut arguments = vec![input.as_str()];
        arguments.extend_from_slice(options);
        let (result, _) = export(&arguments);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains(message), "{options:?}: {error}");
    }
    assert!(shoot.files("jpg").is_empty());
}

#[test]
fn upscale_flag_scales_2x_and_4x_outputs_and_rejects_missing_variant() {
    let shoot = Shoot::new(&["a.arw"]);
    let pkg = shoot.path("upscale-pkg");
    fs::create_dir(&pkg).unwrap();
    let config = r#"{
        "id": "cli-upscale-fixture",
        "name": "cli upscale fixture",
        "description": "synthetic nearest-neighbor resize fixture",
        "task": "upscale",
        "backend": "onnx",
        "version": "1.0",
        "tiling": true,
        "attributes": {
            "model_x2": { "input_sizes": [64] },
            "model_x4": { "input_sizes": [48] }
        }
    }"#;
    fs::write(pkg.join("config.json"), config).unwrap();
    fs::write(pkg.join("model_x2.onnx"), resize_onnx(64, 2)).unwrap();
    fs::write(pkg.join("model_x4.onnx"), resize_onnx(48, 4)).unwrap();

    let (result, _) = export(&[
        path_text(&shoot.path("a.arw")),
        "--format",
        "png",
        "--upscale",
        "2x",
        "--upscale-model",
        path_text(&pkg),
        "--neural-cpu",
        "--name-template",
        "{name}-x2",
    ]);
    result.unwrap();
    let img_x2 = image::open(shoot.path("a-x2.png")).unwrap();
    assert_eq!((img_x2.width(), img_x2.height()), (8, 8));

    let (result, _) = export(&[
        path_text(&shoot.path("a.arw")),
        "--format",
        "png",
        "--upscale",
        "4x",
        "--upscale-model",
        path_text(&pkg),
        "--neural-cpu",
        "--name-template",
        "{name}-x4",
    ]);
    result.unwrap();
    let img_x4 = image::open(shoot.path("a-x4.png")).unwrap();
    assert_eq!((img_x4.width(), img_x4.height()), (16, 16));

    // A 2x-only package rejects `--upscale 4x` without writing output files.
    let only_x2 = shoot.path("upscale-x2-only");
    fs::create_dir(&only_x2).unwrap();
    fs::write(
        only_x2.join("config.json"),
        r#"{
            "id": "cli-x2-only",
            "name": "x2 only",
            "description": "2x only",
            "task": "upscale",
            "backend": "onnx",
            "version": "1.0",
            "tiling": true,
            "attributes": { "model_x2": { "input_sizes": [64] } }
        }"#,
    )
    .unwrap();
    fs::write(only_x2.join("model_x2.onnx"), resize_onnx(64, 2)).unwrap();
    let (result, _) = export(&[
        path_text(&shoot.path("a.arw")),
        "--format",
        "png",
        "--upscale",
        "4x",
        "--upscale-model",
        path_text(&only_x2),
        "--neural-cpu",
        "--name-template",
        "{name}-missing",
    ]);
    assert!(result.is_err());
    assert!(!shoot.path("a-missing.png").exists());
}

fn resize_onnx(tile_size: usize, scale: usize) -> Vec<u8> {
    fn varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let byte = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                break;
            }
            out.push(byte | 0x80);
        }
    }
    fn field_varint(out: &mut Vec<u8>, field: u32, v: u64) {
        varint(out, u64::from(field << 3));
        varint(out, v);
    }
    fn field_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
        varint(out, u64::from((field << 3) | 2));
        varint(out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }
    fn str_attr(name: &str, val: &[u8]) -> Vec<u8> {
        let mut attr = Vec::new();
        field_bytes(&mut attr, 1, name.as_bytes());
        field_bytes(&mut attr, 4, val);
        field_varint(&mut attr, 20, 3);
        attr
    }
    fn value_info(name: &str, dims: [usize; 4]) -> Vec<u8> {
        let mut shape = Vec::new();
        for dim in dims {
            let mut d = Vec::new();
            field_varint(&mut d, 1, dim as u64);
            field_bytes(&mut shape, 1, &d);
        }
        let mut tt = Vec::new();
        field_varint(&mut tt, 1, 1);
        field_bytes(&mut tt, 2, &shape);
        let mut tp = Vec::new();
        field_bytes(&mut tp, 1, &tt);
        let mut vi = Vec::new();
        field_bytes(&mut vi, 1, name.as_bytes());
        field_bytes(&mut vi, 2, &tp);
        vi
    }

    let mut scales_init = Vec::new();
    field_varint(&mut scales_init, 1, 4);
    field_varint(&mut scales_init, 2, 1);
    field_bytes(&mut scales_init, 8, b"scales");
    let raw: Vec<u8> = [1.0_f32, 1.0, scale as f32, scale as f32]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    field_bytes(&mut scales_init, 9, &raw);

    let mut node = Vec::new();
    field_bytes(&mut node, 1, b"x");
    field_bytes(&mut node, 1, b"");
    field_bytes(&mut node, 1, b"scales");
    field_bytes(&mut node, 2, b"y");
    field_bytes(&mut node, 4, b"Resize");
    field_bytes(&mut node, 5, &str_attr("mode", b"nearest"));
    field_bytes(&mut node, 5, &str_attr("nearest_mode", b"floor"));
    field_bytes(
        &mut node,
        5,
        &str_attr("coordinate_transformation_mode", b"asymmetric"),
    );

    let out_tile = tile_size * scale;
    let mut graph = Vec::new();
    field_bytes(&mut graph, 1, &node);
    field_bytes(&mut graph, 2, b"upscale");
    field_bytes(&mut graph, 5, &scales_init);
    field_bytes(
        &mut graph,
        11,
        &value_info("x", [1, 3, tile_size, tile_size]),
    );
    field_bytes(&mut graph, 12, &value_info("y", [1, 3, out_tile, out_tile]));

    let mut opset = Vec::new();
    field_bytes(&mut opset, 1, b"");
    field_varint(&mut opset, 2, 13);

    let mut model = Vec::new();
    field_varint(&mut model, 1, 8);
    field_bytes(&mut model, 7, &graph);
    field_bytes(&mut model, 8, &opset);
    model
}

/// The installed plugins: the fixture with export formats.
fn export_plugins(folder: &Shoot) -> PluginRegistry {
    let installed = folder.path("plugins/test.export");
    fs::create_dir_all(&installed).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../crates/plugin/tests/fixtures/export-plugin");
    for file in ["rohditor-plugin.toml", "plugin.wasm"] {
        fs::copy(fixture.join(file), installed.join(file)).unwrap();
    }
    PluginRegistry::discover(Some(&folder.path("plugins")), None, &AppSettings::default())
}

#[test]
fn a_plugins_format_takes_its_options_from_the_command_line() {
    let folder = Shoot::new(&["a.arw"]);
    let photo = folder.path("a.arw");
    let plugins = export_plugins(&folder);
    let run = |arguments: &[&str]| {
        let photo = ["--on-collision", "overwrite", photo.to_str().unwrap()];
        export_with_plugins(&plugins, None, &[arguments, &photo].concat()).0
    };
    run(&["--format", "test.export:dump"]).unwrap();
    let file = fs::read(folder.path("a-edited.dump")).unwrap();
    let text = String::from_utf8_lossy(&file);
    assert!(text.starts_with("DUMP 4x4 8 srgb "), "{text}");
    assert!(text.contains(" level=2.5 fast=false mode=1\n"), "{text}");

    run(&[
        "--format",
        "test.export:dump",
        "--bit-depth",
        "16",
        "--format-option",
        "level=4",
        "--format-option",
        "fast=true",
        "--format-option",
        "mode=plain",
    ])
    .unwrap();
    let file = fs::read(folder.path("a-edited.dump")).unwrap();
    let text = String::from_utf8_lossy(&file);
    assert!(text.starts_with("DUMP 4x4 16 srgb "), "{text}");
    assert!(text.contains(" level=4 fast=true mode=0\n"), "{text}");
}

#[test]
fn a_format_the_plugins_cannot_provide_names_the_problem() {
    let folder = Shoot::new(&["a.arw"]);
    let photo = folder.path("a.arw");
    let plugins = export_plugins(&folder);
    for (arguments, problem) in [
        (&["--format", "other:dump"][..], "other"),
        (&["--format", "test.export:other"], "other"),
        (
            &["--format", "test.export:dump", "--format-option", "speed=1"],
            "speed",
        ),
        (
            &["--format", "test.export:dump", "--format-option", "fast=7"],
            "fast",
        ),
        (
            &["--format", "test.export:refuse", "--bit-depth", "16"],
            "bit",
        ),
        (&["--format", "png", "--format-option", "level=1"], "format"),
    ] {
        let arguments = [arguments, &[photo.to_str().unwrap()]].concat();
        let error = export_with_plugins(&plugins, None, &arguments)
            .0
            .unwrap_err();
        assert!(format!("{error:#}").contains(problem), "{error:#}");
    }
    assert_eq!(folder.files("dump"), [""; 0]);
}
