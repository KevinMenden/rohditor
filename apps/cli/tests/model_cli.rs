//! End-to-end tests of `rohditor-cli model` (install, list, select, remove) through the real
//! binary, isolated into temporary XDG directories.
//!
//! Linux only: `rohditor-app-dirs` follows `XDG_CONFIG_HOME`/`XDG_DATA_HOME` there, but
//! macOS and Windows ignore them, so elsewhere the binary would read and write the real
//! user's directories instead of the temporary ones these tests inspect.
#![cfg(target_os = "linux")]

use std::error::Error;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type TestResult = Result<(), Box<dyn Error>>;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

struct Env {
    root: PathBuf,
    config: PathBuf,
    data: PathBuf,
}

impl Env {
    fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rohditor-cli-model-{label}-{}-{seq}",
            std::process::id()
        ));
        let config = root.join("config");
        let data = root.join("data");
        fs::create_dir_all(&config)?;
        fs::create_dir_all(&data)?;
        Ok(Self { root, config, data })
    }

    fn run(&self, args: &[&str]) -> Result<Output, std::io::Error> {
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .arg("model")
            .args(args)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("XDG_DATA_HOME", &self.data)
            .output()
    }

    fn write_dtmodel(
        &self,
        filename: &str,
        entries: &[(&str, &[u8])],
    ) -> Result<PathBuf, Box<dyn Error>> {
        let path = self.root.join(filename);
        let mut zip = ZipWriter::new(fs::File::create(&path)?);
        for (name, contents) in entries {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(contents)?;
        }
        zip.finish()?;
        Ok(path)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn tiny_onnx_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/neural/tests/data/tiny.onnx")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

const RAWDENOISE_CONFIG: &str = r#"{
    "id": "rawdenoise-nind",
    "name": "raw denoise nind",
    "description": "UtNet2 raw denoiser",
    "task": "rawdenoise",
    "arch": "utnet2",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "model_card": { "license": "GPL-3.0" },
    "attributes": {
        "input_sizes": [512],
        "model_bayer": { "input_kind": "bayer_v1", "wb_norm": "none" }
    }
}"#;

const UPSCALE_CONFIG: &str = r#"{
    "id": "upscale-bsrgan",
    "name": "upscale bsrgan",
    "description": "BSRGAN 2x",
    "task": "upscale",
    "arch": "bsrgan",
    "backend": "onnx",
    "version": "1.0",
    "tiling": true,
    "attributes": { "model_x2": { "input_sizes": [512] } }
}"#;

#[test]
fn model_install_list_select_and_remove_round_trip() -> TestResult {
    let env = Env::new("roundtrip")?;
    let tiny = fs::read(tiny_onnx_path())?;
    let tiny_str = tiny_onnx_path().to_string_lossy().into_owned();

    // Empty listing prints every role cleanly.
    let empty = env.run(&["list"])?;
    assert!(empty.status.success(), "{}", stderr(&empty));
    let text = stdout(&empty);
    assert!(text.contains("demosaic:\n    (none installed)"), "{text}");

    // Install Rohditor's .onnx demosaic model.
    let install_onnx = env.run(&["install", &tiny_str])?;
    assert!(install_onnx.status.success(), "{}", stderr(&install_onnx));
    assert!(stdout(&install_onnx).contains("rohditor-neural-demosaic"));

    // Install a .dtmodel demosaic package and an upscale package.
    let nind = env.write_dtmodel(
        "nind.dtmodel",
        &[
            ("rawdenoise-nind/config.json", RAWDENOISE_CONFIG.as_bytes()),
            ("rawdenoise-nind/model_bayer.onnx", &tiny),
        ],
    )?;
    let install_nind = env.run(&["install", &nind.to_string_lossy()])?;
    assert!(install_nind.status.success(), "{}", stderr(&install_nind));

    let bsrgan = env.write_dtmodel(
        "bsrgan.dtmodel",
        &[
            ("upscale-bsrgan/config.json", UPSCALE_CONFIG.as_bytes()),
            ("upscale-bsrgan/model_x2.onnx", &tiny),
        ],
    )?;
    let install_bsrgan = env.run(&["install", &bsrgan.to_string_lossy()])?;
    assert!(
        install_bsrgan.status.success(),
        "{}",
        stderr(&install_bsrgan)
    );

    // Before selecting, Rohditor's own model is active for demosaic; bsrgan is active for upscale.
    let list_before = env.run(&["list"])?;
    assert!(list_before.status.success(), "{}", stderr(&list_before));
    let text = stdout(&list_before);
    assert!(text.contains("* rohditor-neural-demosaic"), "{text}");
    assert!(
        text.contains("  rawdenoise-nind (raw denoise nind, version 1.0, GPL-3.0)"),
        "{text}"
    );
    assert!(
        text.contains("* upscale-bsrgan (upscale bsrgan, version 1.0)"),
        "{text}"
    );

    // Select rawdenoise-nind for demosaic and verify it persists in list & settings.json.
    let select = env.run(&["select", "rawdenoise-nind"])?;
    assert!(select.status.success(), "{}", stderr(&select));
    assert!(stdout(&select).contains("rawdenoise-nind is now the active demosaic model"));

    let list_after = env.run(&["list"])?;
    assert!(list_after.status.success(), "{}", stderr(&list_after));
    let text = stdout(&list_after);
    assert!(text.contains("* rawdenoise-nind"), "{text}");
    assert!(text.contains("  rohditor-neural-demosaic"), "{text}");

    let settings_json = fs::read_to_string(env.config.join("rohditor/settings.json"))?;
    assert!(
        settings_json.contains("\"demosaic\": \"rawdenoise-nind\""),
        "{settings_json}"
    );

    // Remove rawdenoise-nind and check list falls back to rohditor-neural-demosaic.
    let remove = env.run(&["remove", "rawdenoise-nind"])?;
    assert!(remove.status.success(), "{}", stderr(&remove));
    let list_removed = env.run(&["list"])?;
    let text = stdout(&list_removed);
    assert!(!text.contains("rawdenoise-nind"), "{text}");
    assert!(text.contains("* rohditor-neural-demosaic"), "{text}");

    Ok(())
}

#[test]
fn invalid_model_commands_exit_with_errors() -> TestResult {
    let env = Env::new("errors")?;

    let garbage = env.root.join("garbage.dtmodel");
    fs::write(&garbage, b"not a zip")?;
    let bad_install = env.run(&["install", &garbage.to_string_lossy()])?;
    assert!(!bad_install.status.success());
    assert!(stderr(&bad_install).contains("not a .dtmodel archive"));

    let missing_select = env.run(&["select", "nonexistent"])?;
    assert!(!missing_select.status.success());
    assert!(stderr(&missing_select).contains("no model 'nonexistent' is installed"));

    let missing_remove = env.run(&["remove", "nonexistent"])?;
    assert!(!missing_remove.status.success());
    assert!(stderr(&missing_remove).contains("no model 'nonexistent' is installed"));

    Ok(())
}
