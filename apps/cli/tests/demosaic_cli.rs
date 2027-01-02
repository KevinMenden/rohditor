//! End-to-end tests of the demosaic that `rohditor-cli develop` and `export` use, through the real
//! binary, on a synthetic DNG and installed neural models where a test installs them.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rohditor_edit::{DemosaicMethod, EditRecipe, NeuralModel};
use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_reference::dng;
use rohditor_sidecar::{PhotoId, load_recipe, save_recipe, sidecar_path};
use tempfile::TempDir;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const WIDTH: usize = 48;
const HEIGHT: usize = 32;
/// No test here needs a GPU.
const CPU: [&str; 2] = ["--processor", "cpu"];

/// A folder with one photo, whose saved edit names a demosaic method.
struct Shoot(TempDir);

impl Shoot {
    fn new(method: Option<DemosaicMethod>) -> TestResult<Self> {
        let shoot = Self(tempfile::tempdir()?);
        let samples = (0..WIDTH * HEIGHT)
            .map(|index| (index * 7 % 61) as f32 / 60.0)
            .collect();
        let mosaic = MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, samples)?;
        dng::write_mosaic_dng(&shoot.path("photo.dng"), &mosaic, [2.0, 1.0, 1.5])?;
        let recipe = EditRecipe {
            demosaic: method,
            ..EditRecipe::default()
        };
        save_recipe(&shoot.photo(), &recipe)?;
        Ok(shoot)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn photo(&self) -> PhotoId {
        PhotoId::original(self.path("photo.dng"))
    }

    fn cli(&self, arguments: &[&str]) -> TestResult<Output> {
        let home = self.path("home");
        let output = Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .current_dir(self.0.path())
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("XDG_CACHE_HOME", home.join("cache"))
            .args(arguments)
            .output()?;
        assert!(output.status.success(), "{arguments:?}: {}", log(&output));
        Ok(output)
    }

    /// The pixels that `develop` writes for the saved edit, and what it logs.
    fn develop(&self, extra: &[&str]) -> TestResult<(Vec<u8>, String)> {
        let sidecar = sidecar_path(&self.photo())?;
        let recipe = sidecar.to_str().ok_or("UTF-8 path")?;
        let arguments = ["develop", "photo.dng", "developed.png", "--force"];
        let output = self.cli(&[&arguments[..], &["--recipe", recipe], &CPU, extra].concat())?;
        Ok((self.pixels("developed.png")?, log(&output)))
    }

    /// The pixels that `export` writes for the saved edit, and what it logs.
    fn export(&self, extra: &[&str]) -> TestResult<(Vec<u8>, String)> {
        let arguments = ["export", "photo.dng", "--on-collision", "overwrite"];
        let output = self.cli(&[&arguments[..], &["--format", "png"], &CPU, extra].concat())?;
        Ok((self.pixels("photo-edited.png")?, log(&output)))
    }

    fn pixels(&self, name: &str) -> TestResult<Vec<u8>> {
        Ok(image::open(self.path(name))?.into_rgb8().into_raw())
    }
}

fn log(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn the_method_of_the_edit_is_used_unless_the_command_line_names_one() -> TestResult {
    let own = Shoot::new(Some(DemosaicMethod::Rcd))?;
    let none = Shoot::new(None)?;
    for run in [Shoot::develop, Shoot::export] {
        let (rcd, _) = run(&none, &["--demosaic", "rcd"])?;
        let (amaze, _) = run(&none, &["--demosaic", "amaze"])?;
        assert_ne!(rcd, amaze);
        assert_eq!(run(&own, &[])?.0, rcd);
        assert_eq!(run(&none, &[])?.0, amaze, "the default");
        assert_eq!(run(&own, &["--demosaic", "amaze"])?.0, amaze);
    }
    Ok(())
}

#[test]
fn neural_without_a_model_warns_and_uses_the_fallback() -> TestResult {
    let shoot = Shoot::new(Some(DemosaicMethod::Neural))?;
    for run in [Shoot::develop, Shoot::export] {
        let (amaze, text) = run(&shoot, &["--demosaic", "amaze"])?;
        assert!(!text.contains("neural"), "{text}");
        let (pixels, text) = run(&shoot, &[])?;
        assert_eq!(pixels, amaze);
        assert!(text.contains("no model loaded, so AMaZE is used"), "{text}");
    }
    let saved = load_recipe(&shoot.photo())?.ok_or("the edit")?;
    assert_eq!(saved.demosaic, Some(DemosaicMethod::Neural));
    Ok(())
}

fn tiny_model() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/neural/tests/data/tiny.onnx")
}

fn named_model(content_hash: String) -> DemosaicMethod {
    DemosaicMethod::NeuralModel(NeuralModel {
        name: "Tiny".to_owned(),
        content_hash,
    })
}

#[test]
fn a_missing_model_is_named_and_only_the_command_line_replaces_it() -> TestResult {
    let tiny = tiny_model();
    let tiny = tiny.to_str().ok_or("UTF-8 path")?;
    let shoot = Shoot::new(Some(named_model("0".repeat(64))))?;
    for run in [Shoot::develop, Shoot::export] {
        let (amaze, _) = run(&shoot, &["--demosaic", "amaze"])?;
        let (pixels, text) = run(&shoot, &[])?;
        assert_eq!(pixels, amaze);
        assert!(text.contains("Tiny") && text.contains("AMaZE"), "{text}");
        let (neural, _) = run(&shoot, &["--demosaic", "neural", "--neural-model", tiny])?;
        assert_ne!(neural, amaze);
        assert_eq!(run(&shoot, &["--neural-model", tiny])?.0, neural);
    }
    Ok(())
}

/// Linux only, like `model_cli.rs`: elsewhere a model cannot be installed into a scratch folder, and
/// would change what the other tests and the user of this machine have installed.
#[cfg(target_os = "linux")]
#[test]
fn an_installed_model_is_used_by_the_edits_that_name_it_only() -> TestResult {
    let tiny = tiny_model();
    let tiny = tiny.to_str().ok_or("UTF-8 path")?;
    let hash = rohditor_neural::ModelFile::id_of(&tiny_model())?.sha256_hex();
    let named = Shoot::new(Some(named_model(hash)))?;
    let missing = Shoot::new(Some(named_model("0".repeat(64))))?;
    for shoot in [&named, &missing] {
        shoot.cli(&["model", "install", tiny])?;
    }
    for run in [Shoot::develop, Shoot::export] {
        let (neural, _) = run(&named, &["--demosaic", "neural"])?;
        let (pixels, text) = run(&named, &[])?;
        assert_eq!(pixels, neural);
        assert!(!text.contains("not installed"), "{text}");
        let (amaze, _) = run(&missing, &["--demosaic", "amaze"])?;
        assert_eq!(run(&missing, &[])?.0, amaze);
    }
    Ok(())
}
