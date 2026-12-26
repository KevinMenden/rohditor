//! `rohditor-cli command` through the real binary, with the command plugin of the plugin host's
//! tests on synthetic photos.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rohditor_edit::EditRecipe;
use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_plugin::{COMPONENT_FILE, MANIFEST_FILE};
use rohditor_reference::dng;
use rohditor_sidecar::{PhotoId, load_recipe, save_recipe};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const WIDTH: usize = 48;
const HEIGHT: usize = 32;

/// Two photos, the plugin and an empty home directory, so that the settings and plugins of whoever
/// runs the tests do not matter.
struct Shoot(tempfile::TempDir);

impl Shoot {
    fn new() -> TestResult<Self> {
        let shoot = Self(tempfile::tempdir()?);
        for folder in ["home", "photos", "plugins/test.command"] {
            fs::create_dir_all(shoot.0.path().join(folder))?;
        }
        for name in ["a.dng", "b.dng"] {
            let samples = (0..WIDTH * HEIGHT)
                .map(|index| (index * 7 % 61) as f32 / 60.0)
                .collect();
            let mosaic = MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, samples)?;
            dng::write_mosaic_dng(&shoot.photo(name), &mosaic, [2.0, 1.0, 1.5])?;
        }
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../crates/plugin/tests/fixtures/command-plugin");
        for file in [MANIFEST_FILE, COMPONENT_FILE] {
            let installed = shoot.0.path().join("plugins/test.command").join(file);
            fs::copy(fixture.join(file), installed)?;
        }
        Ok(shoot)
    }

    fn photo(&self, name: &str) -> PathBuf {
        self.0.path().join("photos").join(name)
    }

    fn recipe(&self, name: &str) -> TestResult<Option<EditRecipe>> {
        Ok(load_recipe(&PhotoId::original(self.photo(name)))?)
    }

    fn run(&self, command: &str, inputs: &[&str]) -> Result<Output, std::io::Error> {
        let home = self.0.path().join("home");
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .current_dir(self.0.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .args(["command", command, "--plugins-dir", "plugins"])
            .args(inputs)
            .output()
    }
}

fn assert_says(output: &Output, expected: &str) {
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(text.contains(expected), "expected {expected:?} in:\n{text}");
}

#[test]
fn a_command_edits_every_photo_from_its_saved_edits() -> TestResult {
    let shoot = Shoot::new()?;
    let mut edited = EditRecipe::default();
    edited.light.exposure_ev = 0.5;
    edited.light.shadows = 0.3;
    save_recipe(&PhotoId::original(shoot.photo("a.dng")), &edited)?;
    let raw = fs::read(shoot.photo("a.dng"))?;

    let output = shoot.run("test.command/brighten", &["photos"])?;
    assert_says(&output, "Changed 2, unchanged 0, failed 0 of 2 photos.");
    assert!(output.status.success());

    let first = shoot.recipe("a.dng")?.expect("saved");
    assert_eq!((first.light.exposure_ev, first.light.shadows), (1.5, 0.3));
    let second = shoot.recipe("b.dng")?.expect("saved");
    assert_eq!(second.light.exposure_ev, 1.0);
    // The rest is what the editor opens the photo with.
    assert_eq!(
        second.rendering.profile,
        rohditor_edit::RenderingProfileSelection::MATCHED
    );
    assert_eq!(fs::read(shoot.photo("a.dng"))?, raw);
    Ok(())
}

#[test]
fn a_photo_the_command_does_not_change_gets_no_sidecar() -> TestResult {
    let shoot = Shoot::new()?;
    let output = shoot.run("test.command/nothing", &["photos/a.dng"])?;
    assert_says(&output, "Changed 0, unchanged 1");
    assert!(output.status.success());

    for (command, reason) in [
        ("refuse", "deliberate refusal"),
        ("unknown-setting", "light.sparkle"),
    ] {
        let output = shoot.run(&format!("test.command/{command}"), &["photos"])?;
        assert_says(&output, reason);
        assert_says(&output, "failed 2 of 2 photos");
        assert!(!output.status.success());
    }
    // A crash is not tried again on the next photo.
    let output = shoot.run("test.command/trap", &["photos"])?;
    assert_says(&output, "[1/2] FAILED");
    assert_says(&output, "Changed 0, unchanged 0, failed 1 of 2 photos.");
    assert_says(&output, "1 of 2 photos were left alone");
    assert!(!output.status.success());
    let output = shoot.run("test.command/trap", &["photos/a.dng"])?;
    assert_says(&output, "1 of 1 photos failed");
    for name in ["a.dng", "b.dng"] {
        assert_eq!(shoot.recipe(name)?, None);
    }
    Ok(())
}

#[test]
fn an_unknown_command_is_refused_with_the_known_ones() -> TestResult {
    let shoot = Shoot::new()?;
    // Data only, so it is enabled but never runs.
    let presets = shoot.0.path().join("plugins/test.presets");
    fs::create_dir_all(presets.join("presets"))?;
    fs::write(
        presets.join(MANIFEST_FILE),
        "id = \"test.presets\"\nname = \"Presets\"\nversion = \"1\"\napi_version = \"0.1\"\n\
         [[presets]]\nid = \"pack\"\npath = \"presets\"\n",
    )?;
    for (command, reason) in [
        ("test.presets", "test.presets has no commands"),
        ("missing.plugin", "no plugin \"missing.plugin\""),
        ("test.command", "name one of its commands"),
        ("test.command/nope", "it has"),
    ] {
        let output = shoot.run(command, &["photos"])?;
        assert_says(&output, reason);
        assert!(!output.status.success());
    }
    Ok(())
}
