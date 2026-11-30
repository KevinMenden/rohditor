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
use rohditor_image::Orientation;
use rohditor_raw::{
    CameraColorMatrix, CameraMatrixOrigin, CaptureMetadata, CfaPattern, EncodedPreview,
    LevelPattern, PhotometricInterpretation, RawDecoder, RawError, RawFileInfo, RawFrame,
    RawSession,
};

use super::{ExportArguments, run};
use crate::cli::args::{Cli, Command};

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
    let mut log = Vec::new();
    let result = run(
        &parse(arguments),
        CpuPipeline::default(),
        Arc::new(FakeDecoder),
        &mut log,
    );
    (result, String::from_utf8(log).unwrap())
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
    rohditor_engine::persistence::save_recipe(&shoot.path("other.arw"), &Default::default())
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
    ] {
        let mut arguments = vec![input.as_str()];
        arguments.extend_from_slice(options);
        let (result, _) = export(&arguments);
        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains(message), "{options:?}: {error}");
    }
    assert!(shoot.files("jpg").is_empty());
}
