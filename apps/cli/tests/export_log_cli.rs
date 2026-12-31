//! `rohditor-cli export` with its log turned on, through the real binary on a synthetic photo.

use std::error::Error;
use std::process::Command;

use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_reference::dng;

const WIDTH: usize = 48;
const HEIGHT: usize = 32;

/// The batch logs from its own threads while the command reports to stderr, which must not block
/// them.
#[test]
fn an_export_logs_how_long_its_stages_took() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let samples = (0..WIDTH * HEIGHT)
        .map(|index| (index * 7 % 61) as f32 / 60.0)
        .collect();
    let mosaic = MosaicImage::new(WIDTH, HEIGHT, WIDTH, BayerPattern::Rggb, samples)?;
    dng::write_mosaic_dng(&folder.path().join("photo.dng"), &mosaic, [2.0, 1.0, 1.5])?;

    // An empty home directory, so that the settings of whoever runs the tests do not matter.
    let home = folder.path().join("home");
    let output = Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
        .current_dir(folder.path())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("RUST_LOG", "info")
        .env("NO_COLOR", "1")
        .args(["export", "--processor", "cpu", "photo.dng"])
        .output()?;
    let log = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{log}");
    for stage in ["demosaic: ", "encode_ms="] {
        assert!(log.contains(stage), "expected {stage:?} in:\n{log}");
    }
    Ok(())
}
