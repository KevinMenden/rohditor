//! Exit codes and messages of `rohditor-cli export` through the real binary.
//!
//! Successful exports need a decodable RAW and are covered with a fake decoder
//! in the CLI's unit tests; here only damaged or already exported files are used.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

type TestResult = Result<(), Box<dyn Error>>;

/// A scratch folder holding `not-a-raw.ARW` (copied from the corrupt fixtures)
/// and any other files the test adds, removed on drop.
struct Shoot(PathBuf);

impl Shoot {
    fn new(name: &str) -> Result<Self, Box<dyn Error>> {
        let root =
            std::env::temp_dir().join(format!("rohditor-cli-export-{name}-{}", std::process::id()));
        fs::create_dir_all(&root)?;
        Ok(Self(root))
    }

    fn corrupt_photo(&self) -> TestResult {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/synthetic/corrupt/not-a-raw.ARW");
        fs::copy(fixture, self.0.join("not-a-raw.ARW"))?;
        Ok(())
    }

    fn export(&self, arguments: &[&str]) -> Result<Output, std::io::Error> {
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .arg("export")
            .args(["--processor", "cpu"])
            .arg(&self.0)
            .args(arguments)
            .output()
    }
}

impl Drop for Shoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_damaged_photo_fails_the_run_and_leaves_no_output() -> TestResult {
    let shoot = Shoot::new("damaged")?;
    shoot.corrupt_photo()?;

    let output = shoot.export(&[])?;

    assert!(!output.status.success());
    let text = stderr(&output);
    assert!(text.contains("[1/1] FAILED not-a-raw.ARW"), "{text}");
    assert!(text.contains("1 of 1 files failed"), "{text}");
    assert!(output.stdout.is_empty());
    assert!(!shoot.0.join("not-a-raw-edited.jpg").exists());
    Ok(())
}

#[test]
fn partial_failure_exits_non_zero_while_a_skipped_collision_does_not() -> TestResult {
    let shoot = Shoot::new("partial")?;
    shoot.corrupt_photo()?;
    fs::write(shoot.0.join("taken.ARW"), b"raw")?;
    fs::write(shoot.0.join("taken-edited.jpg"), b"keep me")?;

    let output = shoot.export(&[])?;

    assert!(!output.status.success());
    let text = stderr(&output);
    assert!(text.contains("FAILED not-a-raw.ARW"), "{text}");
    assert!(text.contains("skipped taken.ARW"), "{text}");
    assert!(
        text.contains("Exported 0, skipped 1, failed 1 of 2 files."),
        "{text}"
    );
    assert_eq!(fs::read(shoot.0.join("taken-edited.jpg"))?, b"keep me");

    // Without the damaged photo only the skip is left: still a success.
    fs::remove_file(shoot.0.join("not-a-raw.ARW"))?;
    let output = shoot.export(&[])?;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stderr(&output).contains("Exported 0, skipped 1, failed 0 of 1 files."));
    assert_eq!(fs::read(shoot.0.join("taken-edited.jpg"))?, b"keep me");
    Ok(())
}

#[test]
fn inputs_that_find_no_photos_are_usage_errors() -> TestResult {
    let shoot = Shoot::new("empty")?;
    let missing = shoot.0.join("missing.ARW");

    let output = Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
        .arg("export")
        .arg(&missing)
        .output()?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("does not exist"),
        "{}",
        stderr(&output)
    );

    let output = shoot.export(&[])?;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no supported RAW files"),
        "{}",
        stderr(&output)
    );

    let output = Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
        .arg("export")
        .output()?;
    assert!(!output.status.success(), "INPUT is required");
    Ok(())
}
