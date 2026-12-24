//! Plugins through the real binary: `develop` and `export` run them like the desktop app does.
//!
//! The test of the reference plugin is ignored by default because it builds `sdk/`;
//! `scripts/check.sh` runs it when the `wasm32-wasip2` target is installed.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rohditor_core::{ExportSettings, RenderOptions};
use rohditor_edit::{
    EditRecipe, PluginEdit, PluginParamValue, RenderingProfileSelection, WhiteBalance,
};
use rohditor_engine::coordinator::{RenderCoordinator, WorkerEvent};
use rohditor_engine::export_metadata::ExportCredits;
use rohditor_engine::pipeline::session_plugin_set;
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::settings::AppSettings;
use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_plugin::{COMPONENT_FILE, MANIFEST_FILE};
use rohditor_raw::{RawDecoder, RawlerDecoder};
use rohditor_reference::dng;
use rohditor_sidecar::{PhotoId, save_recipe};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const WIDTH: usize = 96;
const HEIGHT: usize = 64;
const MIXER: &str = "rohditor.bw-mixer";

/// A folder with a synthetic photo, a plugins folder and an empty home directory, so that the
/// plugins and settings of whoever runs the tests do not matter.
struct Shoot(tempfile::TempDir);

impl Shoot {
    fn new() -> TestResult<Self> {
        let shoot = Self(tempfile::tempdir()?);
        fs::create_dir(shoot.path("home"))?;
        fs::create_dir(shoot.path("plugins"))?;
        let samples = (0..WIDTH * HEIGHT)
            .map(|index| {
                let (x, y) = (index % WIDTH, index / WIDTH);
                // The red, green and blue sites differ, so the photo is in color.
                let site = [0.9, 0.6, 0.6, 0.3][(y % 2) * 2 + x % 2];
                site * (0.2 + 0.6 * x as f32 / WIDTH as f32)
                    * (1.0 - 0.5 * y as f32 / HEIGHT as f32)
            })
            .collect();
        let mosaic = MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, samples)?;
        dng::write_mosaic_dng(&shoot.path("photo.dng"), &mosaic, [2.0, 1.0, 1.5])?;
        Ok(shoot)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn cli(&self, arguments: &[&str]) -> Result<Output, std::io::Error> {
        let home = self.path("home");
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .current_dir(self.0.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .args(arguments)
            .output()
    }

    /// Run a command that must succeed without a warning.
    fn run(&self, arguments: &[&str]) -> TestResult {
        let output = self.cli(arguments)?;
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?}: {text}");
        assert!(!text.contains("warning:"), "{arguments:?}: {text}");
        Ok(())
    }

    fn pixels(&self, name: &str) -> TestResult<Vec<u8>> {
        Ok(image::open(self.path(name))?.into_rgb8().into_raw())
    }

    /// Build the reference Black & White Channel Mixer and install it in the plugins folder.
    fn install_mixer(&self) -> TestResult {
        let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
        let status = Command::new(env!("CARGO"))
            .args(["build", "--release", "--locked"])
            .args(["--target", "wasm32-wasip2", "--manifest-path"])
            .arg(sdk.join("Cargo.toml"))
            .status()?;
        assert!(status.success(), "building sdk/ failed");
        let folder = self.path("plugins").join(MIXER);
        fs::create_dir(&folder)?;
        fs::copy(
            sdk.join("bw-mixer").join(MANIFEST_FILE),
            folder.join(MANIFEST_FILE),
        )?;
        fs::copy(
            sdk.join("target/wasm32-wasip2/release/rohditor_plugin_bw_mixer.wasm"),
            folder.join(COMPONENT_FILE),
        )?;
        Ok(())
    }

    /// Export the photo on the desktop app's export worker.
    fn desktop_export(&self, recipe: &EditRecipe, name: &str) -> TestResult {
        let plugins =
            PluginRegistry::discover(Some(&self.path("plugins")), None, &AppSettings::default());
        let (woken, wakes) = mpsc::channel();
        let coordinator = RenderCoordinator::new(Arc::new(move || {
            let _ = woken.send(());
        }))?;
        let photo = self.path("photo.dng");
        coordinator.export(
            1,
            1,
            0,
            self.path(name),
            Arc::new(RawlerDecoder::default().decode(&photo)?),
            recipe.clone(),
            ExportSettings::default(),
            RenderOptions::default(),
            false,
            None,
            PhotoId::original(&photo),
            ExportCredits::default(),
            session_plugin_set(&plugins),
        )?;
        loop {
            wakes.recv_timeout(Duration::from_secs(60))?;
            for event in coordinator.try_events() {
                match event {
                    WorkerEvent::ExportReady { .. } => return Ok(()),
                    WorkerEvent::Failed { message, .. } => return Err(message.into()),
                    _ => {}
                }
            }
        }
    }
}

/// A mix, a rendering and a white balance that no default gives.
fn mixed_recipe() -> EditRecipe {
    let mut recipe = EditRecipe {
        plugins: vec![PluginEdit {
            instance_id: "mix".to_owned(),
            plugin_id: MIXER.to_owned(),
            contribution: "bw-mixer".to_owned(),
            plugin_version: "0.1.0".to_owned(),
            enabled: true,
            params: [
                ("red".to_owned(), PluginParamValue::Number(0.8)),
                ("tint_amount".to_owned(), PluginParamValue::Number(0.25)),
            ]
            .into(),
        }],
        ..EditRecipe::default()
    };
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.9,
    };
    recipe
}

#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn the_reference_mixer_gives_the_pixels_of_a_desktop_export() -> TestResult {
    let shoot = Shoot::new()?;
    shoot.install_mixer()?;
    let recipe = mixed_recipe();
    shoot.desktop_export(&recipe, "desktop.png")?;
    let desktop = shoot.pixels("desktop.png")?;

    // `assert!` rather than `assert_eq!`, which would print every pixel.
    // With the plugin edit in the sidecar.
    save_recipe(&PhotoId::original(shoot.path("photo.dng")), &recipe)?;
    let export = ["export", "photo.dng", "--format", "png", "--plugins-dir"];
    shoot.run(&[&export[..], &["plugins"]].concat())?;
    assert!(shoot.pixels("photo-edited.png")? == desktop, "export");
    let develop = ["develop", "photo.dng", "--plugins-dir", "plugins"];
    let saved = ["saved.png", "--recipe", "photo.dng.rohdit"];
    shoot.run(&[&develop[..], &saved].concat())?;
    assert!(shoot.pixels("saved.png")? == desktop, "develop --recipe");

    // With the plugin edit from the command line.
    let edits = [
        "--rendering-profile",
        "neutral",
        "--white-balance",
        "1.2,1,0.9",
    ];
    let typed = [
        "typed.png",
        "--plugin",
        "rohditor.bw-mixer:red=0.8,tint_amount=0.25",
    ];
    shoot.run(&[&develop[..], &typed, &edits].concat())?;
    assert!(shoot.pixels("typed.png")? == desktop, "develop --plugin");

    // The plugin did change the picture. Both are CPU renders, so nothing else differs.
    let plain = ["plain.png", "--processor", "cpu"];
    shoot.run(&[&develop[..], &plain, &edits].concat())?;
    assert!(shoot.pixels("plain.png")? != desktop);
    Ok(())
}

/// Without the plugin, a saved edit is only a warning, but one asked for by name is an error.
#[test]
fn a_missing_plugin_is_a_warning_in_a_recipe_and_an_error_in_an_option() -> TestResult {
    let shoot = Shoot::new()?;
    save_recipe(&PhotoId::original(shoot.path("photo.dng")), &mixed_recipe())?;
    let develop = [
        "develop",
        "photo.dng",
        "out.png",
        "--plugins-dir",
        "plugins",
    ];
    let stderr = |extra: &[&str]| -> TestResult<(bool, String)> {
        let output = shoot.cli(&[&develop[..], extra].concat())?;
        let text = String::from_utf8(output.stderr)?;
        Ok((output.status.success(), text))
    };

    let (succeeded, text) = stderr(&["--plugin", MIXER])?;
    assert!(!succeeded && text.contains("no such plugin"), "{text}");
    assert!(!shoot.path("out.png").exists());

    let (succeeded, text) = stderr(&["--recipe", "photo.dng.rohdit"])?;
    assert!(succeeded && text.contains("is not installed"), "{text}");
    assert!(shoot.path("out.png").exists());
    Ok(())
}

#[test]
fn a_plugins_folder_that_does_not_exist_is_an_error() -> TestResult {
    let shoot = Shoot::new()?;
    for command in [
        &["plugin", "list"][..],
        &["develop", "photo.dng", "out.png"],
        &["export", "photo.dng"],
    ] {
        let output = shoot.cli(&[command, &["--plugins-dir", "nowhere"]].concat())?;
        let text = String::from_utf8(output.stderr)?;
        assert!(!output.status.success(), "{command:?}");
        assert!(text.contains("--plugins-dir nowhere"), "{text}");
    }
    Ok(())
}
