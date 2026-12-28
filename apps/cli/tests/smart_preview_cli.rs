//! End-to-end tests of `rohditor-cli smart-preview` through the real binary, on a synthetic DNG.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rohditor_core::unedited_recipe;
use rohditor_edit::HighlightMethod;
use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_reference::dng;
use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{PhotoId, save_recipe, update_marks};
use rohditor_smartpreview::{read_smart_preview, smart_preview_path};

type TestResult = Result<(), Box<dyn Error>>;

const WIDTH: usize = 48;
const HEIGHT: usize = 32;

fn write_photo(path: &Path) -> TestResult {
    let samples = (0..WIDTH * HEIGHT)
        .map(|index| (index * 7 % 61) as f32 / 60.0)
        .collect();
    let mosaic = MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, samples)?;
    dng::write_mosaic_dng(path, &mosaic, [2.0, 1.0, 1.5])?;
    Ok(())
}

/// The demosaic is always named, so that the settings of whoever runs the tests do not matter.
fn run(folder: &Path, demosaic: &str, extra: &[&str]) -> Result<Output, std::io::Error> {
    Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
        .arg("smart-preview")
        .arg(folder)
        .args(["--demosaic", demosaic])
        .args(extra)
        .output()
}

fn assert_summary(output: &Output, summary: &str) {
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains(summary), "expected {summary:?} in:\n{text}");
}

fn preview_file(photo: &Path) -> PathBuf {
    smart_preview_path(photo).expect("the photo has a file name")
}

#[test]
fn only_missing_and_outdated_smart_previews_are_written() -> TestResult {
    let folder = tempfile::tempdir()?;
    let photo = folder.path().join("photo.dng");
    write_photo(&photo)?;
    let raw = fs::read(&photo)?;
    let id = PhotoId::original(&photo);

    let output = run(folder.path(), "rcd", &[])?;
    assert_summary(
        &output,
        "Wrote 1, up to date 0, rejected 0, failed 0 of 1 photos.",
    );
    assert!(output.status.success());
    let preview = read_smart_preview(&preview_file(&photo))?;
    assert_eq!(preview.metadata().demosaic, "rcd");
    assert_eq!(preview.metadata().source_width, WIDTH);

    assert_summary(&run(folder.path(), "rcd", &[])?, "Wrote 0, up to date 1");
    assert_summary(&run(folder.path(), "rcd", &["--force"])?, "Wrote 1");

    // Another demosaic.
    assert_summary(&run(folder.path(), "amaze", &[])?, "Wrote 1");
    let preview = read_smart_preview(&preview_file(&photo))?;
    assert_eq!(preview.metadata().demosaic, "amaze");

    // The phone applies the exposure itself.
    let mut recipe = unedited_recipe(preview.metadata().starting_chroma);
    recipe.light.exposure_ev = 1.0;
    save_recipe(&id, &recipe)?;
    assert_summary(&run(folder.path(), "amaze", &[])?, "Wrote 0, up to date 1");

    recipe.raw.highlights.method = HighlightMethod::Clip;
    save_recipe(&id, &recipe)?;
    assert_summary(&run(folder.path(), "amaze", &[])?, "Wrote 1");
    assert_summary(&run(folder.path(), "amaze", &[])?, "Wrote 0, up to date 1");

    assert_eq!(fs::read(&photo)?, raw, "the RAW is never changed");
    Ok(())
}

#[test]
fn a_damaged_photo_fails_the_run_but_not_the_other_photos() -> TestResult {
    let folder = tempfile::tempdir()?;
    let damaged = folder.path().join("a.ARW");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/synthetic/corrupt/not-a-raw.ARW"),
        &damaged,
    )?;
    let photo = folder.path().join("b.dng");
    write_photo(&photo)?;

    let output = run(folder.path(), "rcd", &[])?;
    assert!(!output.status.success());
    assert_summary(
        &output,
        "Wrote 1, up to date 0, rejected 0, failed 1 of 2 photos.",
    );
    assert!(preview_file(&photo).exists());
    assert!(!preview_file(&damaged).exists());
    Ok(())
}

#[test]
fn subfolders_are_optional_and_rejected_photos_are_skipped() -> TestResult {
    let folder = tempfile::tempdir()?;
    let day = folder.path().join("day");
    fs::create_dir(&day)?;
    let (top, below) = (folder.path().join("a.dng"), day.join("b.dng"));
    let rejected = day.join("rejected.dng");
    for photo in [&top, &below, &rejected] {
        write_photo(photo)?;
    }
    update_marks(&PhotoId::original(&rejected), |mut marks| {
        marks.flag = PickFlag::Rejected;
        marks
    })?;

    let output = run(folder.path(), "rcd", &[])?;
    assert_summary(&output, "Wrote 1, up to date 0, rejected 0, failed 0 of 1");
    assert!(!preview_file(&below).exists());
    let output = run(folder.path(), "rcd", &["--recursive"])?;
    assert_summary(&output, "Wrote 1, up to date 1, rejected 1, failed 0 of 3");
    assert!(output.status.success());
    assert!(preview_file(&below).exists());
    assert!(!preview_file(&rejected).exists());
    Ok(())
}

#[test]
fn a_folder_without_photos_is_an_error() -> TestResult {
    let folder = tempfile::tempdir()?;
    let output = run(folder.path(), "rcd", &[])?;
    assert!(!output.status.success());
    assert_summary(&output, "no supported RAW files");
    Ok(())
}
