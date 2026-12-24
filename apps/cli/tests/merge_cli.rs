//! End-to-end tests of `rohditor-cli merge` through the real binary, on synthetic DNGs.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rohditor_core::write_dng_file;
use rohditor_image::{BayerPattern, MosaicImage};
use rohditor_raw::{RationalValue, RawDecoder, RawFrame, RawlerDecoder};
use rohditor_reference::dng;

type TestResult = Result<(), Box<dyn Error>>;

const WIDTH: usize = 192;
const HEIGHT: usize = 128;

/// A folder of photos of the same scene that differ by their noise.
struct Burst(tempfile::TempDir);

impl Burst {
    /// `a.dng`, `b.dng` and so on.
    fn new(photos: u64) -> Result<Self, Box<dyn Error>> {
        let burst = Self(tempfile::tempdir()?);
        for (seed, name) in (0..photos).zip('a'..) {
            burst.write(&format!("{name}.dng"), seed, WIDTH, |_| {})?;
        }
        Ok(burst)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Writes a photo whose frame is changed by `change` first.
    fn write(
        &self,
        name: &str,
        seed: u64,
        width: usize,
        change: impl FnOnce(&mut RawFrame),
    ) -> TestResult {
        let samples = (0..width * HEIGHT)
            .map(|i| scene(i % width, i / width) + 0.1 * (noise(i as u64, seed) - 0.5))
            .collect();
        let mosaic = MosaicImage::new(width, HEIGHT, width, BayerPattern::Rggb, samples)?;
        let plain = self.path("plain.tmp.dng");
        dng::write_mosaic_dng(&plain, &mosaic, [2.0, 1.0, 1.5])?;
        let mut frame = RawlerDecoder::default().decode(&plain)?;
        fs::remove_file(plain)?;
        frame.info.capture.iso = Some(1600);
        frame.info.capture.exposure_time = Some(ratio(1, 50));
        frame.info.capture.aperture = Some(ratio(28, 10));
        change(&mut frame);
        write_dng_file(&self.path(name), &frame, None, false)?;
        Ok(())
    }

    fn merge(&self, arguments: &[&str]) -> Result<Output, std::io::Error> {
        Command::new(env!("CARGO_BIN_EXE_rohditor-cli"))
            .current_dir(self.0.path())
            .arg("merge")
            .args(arguments)
            .output()
    }

    /// Runs a merge that must be refused, checks that it wrote nothing and returns its message.
    fn refusal(&self, arguments: &[&str]) -> Result<String, Box<dyn Error>> {
        let before = self.files()?;
        let output = self.merge(arguments)?;
        assert!(!output.status.success(), "{arguments:?} was accepted");
        assert_eq!(self.files()?, before, "{arguments:?} changed the folder");
        Ok(String::from_utf8(output.stderr)?)
    }

    /// Every file with its contents, in name order.
    fn files(&self) -> Result<Vec<(PathBuf, Vec<u8>)>, std::io::Error> {
        let mut files = Vec::new();
        for entry in fs::read_dir(self.0.path())? {
            let path = entry?.path();
            let bytes = fs::read(&path)?;
            files.push((path, bytes));
        }
        files.sort();
        Ok(files)
    }
}

const fn ratio(numerator: u32, denominator: u32) -> RationalValue {
    RationalValue {
        numerator,
        denominator,
    }
}

fn scene(x: usize, y: usize) -> f32 {
    0.4 + 0.2 * (x as f32 / 17.0).sin() * (y as f32 / 11.0).cos()
}

/// A pseudo-random number from 0 to 1 (SplitMix64).
fn noise(index: u64, seed: u64) -> f32 {
    let mut z = (index + (seed << 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1_u32 << 24) as f32
}

/// The root mean square distance of a photo from the scene without noise.
fn error(photo: &Path) -> Result<f64, Box<dyn Error>> {
    let frame = RawlerDecoder::default().decode(photo)?;
    let black = frame.info.black_levels.values[0];
    let range = frame.info.white_levels[0] - black;
    let sum: f64 = frame
        .mosaic
        .iter()
        .enumerate()
        .map(|(i, &sample)| {
            let light = (f32::from(sample) - black) / range;
            f64::from(light - scene(i % WIDTH, i / WIDTH)).powi(2)
        })
        .sum();
    Ok((sum / frame.mosaic.len() as f64).sqrt())
}

#[test]
fn a_burst_becomes_one_photo_with_less_noise() -> TestResult {
    let burst = Burst::new(4)?;
    let before = burst.files()?;

    let output = burst.merge(&["a.dng", "b.dng", "c.dng", "d.dng", "--base", "./b.dng"])?;

    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Merged 4 photos"));
    let merged = burst.path("b-merged.dng");
    let (left, single) = (error(&merged)?, error(&burst.path("b.dng"))?);
    // The ideal for four photos is 0.5.
    assert!(left < 0.62 * single, "{left} of {single}");
    let info = RawlerDecoder::default().probe(&merged)?;
    assert_eq!(info.capture.iso, Some(1600));
    // The photos are as they were.
    let mut after = burst.files()?;
    after.retain(|(path, _)| *path != merged);
    assert_eq!(after, before);
    Ok(())
}

#[test]
fn the_sharpest_photo_is_the_base() -> TestResult {
    let burst = Burst::new(1)?;
    burst.write("sharp.dng", 5, WIDTH, |frame| {
        // Stripes that the shaken photo lost.
        let mut mosaic = frame.mosaic.to_vec();
        for (i, sample) in mosaic.iter_mut().enumerate() {
            if i % WIDTH % 32 < 16 {
                *sample += *sample / 4;
            }
        }
        frame.mosaic = mosaic.into();
    })?;
    let output = burst.merge(&["*.dng"])?;
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert!(burst.path("sharp-merged.dng").exists(), "{text}");
    Ok(())
}

#[test]
fn photos_that_do_not_belong_together_are_named() -> TestResult {
    let burst = Burst::new(2)?;
    burst.write("camera.dng", 7, WIDTH, |frame| {
        frame.info.model = "Other".to_owned();
        frame.info.clean_model = "Other".to_owned();
    })?;
    burst.write("size.dng", 7, WIDTH - 32, |_| {})?;
    burst.write("exposure.dng", 7, WIDTH, |frame| {
        frame.info.capture.exposure_time = Some(ratio(1, 13));
    })?;
    burst.write("layout.dng", 7, WIDTH, |frame| {
        if let rohditor_raw::PhotometricInterpretation::Cfa { pattern } =
            &mut frame.info.photometric_interpretation
        {
            pattern.name = "BGGR".to_owned();
        }
    })?;
    for (photo, reason) in [
        ("camera.dng", "another camera"),
        ("size.dng", "160x128 instead of 192x128"),
        ("exposure.dng", "exposure differs by 1.9 stops"),
        ("layout.dng", "sensor layout"),
    ] {
        let message = burst.refusal(&["a.dng", photo, "b.dng"])?;
        assert!(message.contains(photo), "{message}");
        assert!(message.contains(reason), "{message}");
    }
    Ok(())
}

/// The photo at the scene's own exposure, and with 2 stops less and 2 stops more.
fn bracket() -> Result<Burst, Box<dyn Error>> {
    let bracket = Burst::new(0)?;
    for (name, seed, exposure, time) in [
        ("bright.dng", 1, 4.0, ratio(4, 50)),
        ("middle.dng", 2, 1.0, ratio(1, 50)),
        ("dark.dng", 3, 0.25, ratio(1, 200)),
    ] {
        bracket.write(name, seed, WIDTH, |frame| {
            let black = frame.info.black_levels.values[0];
            let white = frame.info.white_levels[0];
            // Half of the scene clips in the middle photo.
            let expose = |&sample: &u16| {
                let light = f32::from(sample) - black;
                (black + 2.5 * exposure * light).clamp(0.0, white) as u16
            };
            frame.mosaic = frame.mosaic.iter().map(expose).collect();
            frame.info.capture.exposure_time = Some(time);
            frame.info.baseline_exposure = Some(0.5);
        })?;
    }
    Ok(bracket)
}

#[test]
fn a_bracket_becomes_one_photo_with_its_highlights() -> TestResult {
    let bracket = bracket()?;
    let output = bracket.merge(&["*.dng", "--mode", "hdr"])?;

    let text = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("2.0 stops more highlights"), "{stdout}");
    let merged = RawlerDecoder::default().decode(&bracket.path("middle-merged.dng"))?;
    // The merge adds to the half stop of the base photo.
    let stops = merged.info.baseline_exposure.ok_or("no exposure")? - 0.5;
    assert!((stops - 2.0).abs() < 0.02, "{stops}");
    let (black, white) = (
        merged.info.black_levels.values[0],
        merged.info.white_levels[0],
    );
    let mut brightest = 0;
    for (i, sample) in merged.mosaic.iter().enumerate() {
        let truth = 2.5 * scene(i % WIDTH, i / WIDTH);
        let light = (f32::from(*sample) - black) / (white - black) * stops.exp2();
        assert!((light - truth).abs() < 0.3, "{light} instead of {truth}");
        brightest += usize::from(light > 1.2);
    }
    assert!(brightest > 1_000, "{brightest}");
    Ok(())
}

#[test]
fn the_darkest_photo_as_the_base_promises_no_highlights() -> TestResult {
    let bracket = bracket()?;
    let output = bracket.merge(&["bright.dng", "dark.dng", "--mode", "hdr"])?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success());
    assert!(stdout.contains("dark-merged.dng"), "{stdout}");
    assert!(!stdout.contains("more highlights"), "{stdout}");
    Ok(())
}

#[test]
fn a_photo_that_does_not_belong_to_the_chosen_base_is_the_one_refused() -> TestResult {
    let bracket = bracket()?;
    bracket.write("other.dng", 7, WIDTH - 2, |frame| {
        frame.info.capture.exposure_time = Some(ratio(1, 800));
    })?;
    let message = bracket.refusal(&[
        "other.dng",
        "*k.dng",
        "middle.dng",
        "--mode",
        "hdr",
        "--base",
        "middle.dng",
    ])?;
    assert!(
        message.contains("other.dng cannot be merged with middle.dng"),
        "{message}"
    );
    Ok(())
}

#[test]
fn photos_that_are_no_bracket_are_refused() -> TestResult {
    let burst = Burst::new(2)?;
    let message = burst.refusal(&["a.dng", "b.dng", "--mode", "hdr"])?;
    assert!(message.contains("same exposure"), "{message}");
    burst.write("unknown.dng", 7, WIDTH, |frame| {
        frame.info.capture.iso = None;
    })?;
    for photos in [["a.dng", "unknown.dng"], ["unknown.dng", "a.dng"]] {
        let message = burst.refusal(&[&photos[..], &["--mode", "hdr"]].concat())?;
        assert!(message.contains("unknown.dng: its exposure"), "{message}");
    }
    let message = burst.refusal(&["a.dng", "b.dng", "--mode", "hdr", "--strength", "0.5"])?;
    assert!(message.contains("less-noise"), "{message}");
    Ok(())
}

#[test]
fn an_existing_file_is_replaced_only_when_told_to() -> TestResult {
    let burst = Burst::new(2)?;
    fs::write(burst.path("a-merged.dng"), b"kept")?;
    let photos = ["a.dng", "b.dng", "--base", "a.dng"];
    let message = burst.refusal(&photos)?;
    assert!(message.contains("already exists"), "{message}");

    let output = burst.merge(&[&photos[..], &["--force"]].concat())?;
    assert!(output.status.success());
    assert!(fs::metadata(burst.path("a-merged.dng"))?.len() > 1_000);
    Ok(())
}

#[test]
fn arguments_that_cannot_work_are_refused() -> TestResult {
    let burst = Burst::new(3)?;
    fs::write(burst.path("damaged.dng"), b"not a photo")?;
    for (arguments, reason) in [
        (&["a.dng", "./a.dng"][..], "at least two"),
        (&["a.dng", "b.dng", "--base", "c.dng"], "not one of"),
        (
            &["a.dng", "b.dng", "--output", "b.dng", "--force"],
            "refusing to replace",
        ),
        (&["a.dng", "b.dng", "--output", "merged.jpg"], ".dng"),
        (&["a.dng", "b.dng", "--strength", "1.5"], "from 0 to 1"),
        (&["a.dng", "damaged.dng"], "damaged.dng"),
        (&["a.dng", "missing.dng"], "does not exist"),
    ] {
        let message = burst.refusal(arguments)?;
        assert!(message.contains(reason), "{message}");
    }
    Ok(())
}
