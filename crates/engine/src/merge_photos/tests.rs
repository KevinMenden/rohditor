#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rohditor_core::{CpuPipeline, RenderOptions, write_dng_file};
use rohditor_edit::EditRecipe;
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_merge::MergeStrength;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RationalValue,
    RawDecoder, RawFileInfo, RawFrame, RawlerDecoder,
};
use rohditor_sidecar::{PhotoId, load_recipe, save_recipe};

use super::*;

const WIDTH: usize = 192;
const HEIGHT: usize = 128;

/// A folder with photos of the same scene that differ by their noise.
struct Burst(tempfile::TempDir);

impl Burst {
    /// `a.dng`, `b.dng` and so on.
    fn new(photos: u64) -> Self {
        let burst = Self(tempfile::tempdir().unwrap());
        for (seed, name) in (0..photos).zip('a'..) {
            burst.write(&format!("{name}.dng"), &frame(seed));
        }
        burst
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, frame: &RawFrame) {
        write_dng_file(&self.path(name), frame, None, false).unwrap();
    }

    fn request(&self, names: &[&str]) -> MergeRequest {
        MergeRequest {
            photos: names
                .iter()
                .map(|name| PhotoId::original(self.path(name)))
                .collect(),
            base: Some(1),
            mode: MergeMode::LessNoise(MergeStrength::default()),
            render_options: RenderOptions::default(),
        }
    }

    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(self.0.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn frame(seed: u64) -> RawFrame {
    let samples = (0..WIDTH * HEIGHT).map(|i| {
        let (x, y) = ((i % WIDTH) as f32, (i / WIDTH) as f32);
        let light = 0.4 + 0.2 * (x / 17.0).sin() * (y / 11.0).cos();
        let noisy = light + 0.1 * (noise(i as u64, seed) - 0.5);
        (512.0 + noisy * 15_000.0) as u16
    });
    RawFrame {
        info: info(),
        row_stride: WIDTH,
        mosaic: samples.collect(),
    }
}

/// A pseudo-random number from 0 to 1 (SplitMix64).
fn noise(index: u64, seed: u64) -> f32 {
    let mut z = (index + (seed << 32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 40) as f32 / (1_u32 << 24) as f32
}

const fn ratio(numerator: u32, denominator: u32) -> RationalValue {
    RationalValue {
        numerator,
        denominator,
    }
}

fn info() -> RawFileInfo {
    RawFileInfo {
        format: "TEST".to_owned(),
        make: "Test".to_owned(),
        model: "Camera".to_owned(),
        clean_make: "Test".to_owned(),
        clean_model: "Camera".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width: WIDTH,
        height: HEIGHT,
        components_per_pixel: 1,
        source_bits_per_sample: Some(14),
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
            values: vec![512.0],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 1,
        },
        white_levels: vec![16_383.0],
        as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Normal,
        capture: CaptureMetadata {
            iso: Some(1600),
            exposure_time: Some(ratio(1, 50)),
            aperture: Some(ratio(28, 10)),
            ..CaptureMetadata::default()
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

/// Runs `request` to its end, calling `on_step` for each step.
fn run_with(
    request: &MergeRequest,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    mut on_step: impl FnMut(MergeStep),
) -> Result<MergeOutcome, MergePhotosError> {
    job::run(
        request,
        &RawlerDecoder::default(),
        CpuPipeline::default,
        is_cancelled,
        &mut on_step,
    )
}

fn merge(request: &MergeRequest) -> PathBuf {
    match run_with(request, &|| false, |_| {}).unwrap() {
        MergeOutcome::Merged {
            path,
            edits_error: None,
        } => path,
        other => panic!("unexpected outcome {other:?}"),
    }
}

/// Edits that are not the defaults, with noise reduction set by hand.
fn edits() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 0.75;
    recipe.noise_reduction.luminance = 0.9;
    recipe.noise_reduction.chroma = 0.9;
    recipe
}

#[test]
fn the_merged_photo_has_the_edits_of_its_base_without_the_noise_reduction() {
    let burst = Burst::new(3);
    save_recipe(&PhotoId::original(burst.path("b.dng")), &edits()).unwrap();
    let mut other = edits();
    other.light.exposure_ev = -1.0;
    save_recipe(&PhotoId::original(burst.path("a.dng")), &other).unwrap();
    let before = fs::read(burst.path("b.dng")).unwrap();

    let path = merge(&burst.request(&["a.dng", "b.dng", "c.dng"]));

    assert_eq!(path, burst.path("b-merged.dng"));
    let recipe = load_recipe(&PhotoId::original(&path)).unwrap().unwrap();
    assert_eq!(recipe.light.exposure_ev, 0.75);
    assert_eq!(recipe.noise_reduction.luminance, 0.0);
    assert_ne!(recipe.noise_reduction.chroma, 0.9);
    // It opens like any other photo, and the originals are as they were.
    let merged = RawlerDecoder::default().decode(&path).unwrap();
    assert_eq!((merged.info.width, merged.info.height), (WIDTH, HEIGHT));
    assert_eq!(fs::read(burst.path("b.dng")).unwrap(), before);
}

#[test]
fn a_base_without_edits_leaves_the_merged_photo_without_a_sidecar() {
    let burst = Burst::new(2);
    merge(&burst.request(&["a.dng", "b.dng"]));
    assert_eq!(burst.files(), ["a.dng", "b-merged.dng", "b.dng"]);
}

#[test]
fn a_virtual_copy_as_the_base_gives_its_own_edits() {
    let burst = Burst::new(2);
    let copy = PhotoId::virtual_copy(burst.path("b.dng"), 2);
    save_recipe(&copy, &edits()).unwrap();
    let mut request = burst.request(&["a.dng", "b.dng"]);
    request.photos[1] = copy;
    let path = merge(&request);
    let recipe = load_recipe(&PhotoId::original(path)).unwrap().unwrap();
    assert_eq!(recipe.light.exposure_ev, 0.75);
}

#[test]
fn a_bracket_becomes_an_hdr_photo_on_its_middle_exposure() {
    let burst = Burst::new(0);
    // Not in the order of their exposures.
    for (name, seed, exposure, time) in [
        ("bright.dng", 1, 2.0, ratio(1, 25)),
        ("dark.dng", 2, 0.5, ratio(1, 100)),
        ("middle.dng", 3, 1.0, ratio(1, 50)),
    ] {
        let mut photo = frame(seed);
        let expose = |sample: &u16| {
            let light = (f32::from(*sample) - 512.0) * 2.0 * exposure;
            (512.0 + light).min(16_383.0) as u16
        };
        photo.mosaic = photo.mosaic.iter().map(expose).collect();
        photo.info.capture.exposure_time = Some(time);
        burst.write(name, &photo);
    }
    save_recipe(&PhotoId::original(burst.path("middle.dng")), &edits()).unwrap();
    let mut request = burst.request(&["bright.dng", "dark.dng", "middle.dng"]);
    request.base = None;
    request.mode = MergeMode::Hdr;

    let path = merge(&request);

    assert_eq!(path, burst.path("middle-merged.dng"));
    let merged = RawlerDecoder::default().decode(&path).unwrap();
    let stops = merged.info.baseline_exposure.unwrap();
    assert!((stops - 1.0).abs() < 0.05, "{stops}");
    let recipe = load_recipe(&PhotoId::original(&path)).unwrap().unwrap();
    assert_eq!(recipe.light.exposure_ev, 0.75);

    // Photos of one exposure are no bracket.
    let burst = Burst::new(2);
    let mut request = burst.request(&["a.dng", "b.dng"]);
    request.mode = MergeMode::Hdr;
    let error = run_with(&request, &|| false, |_| {}).unwrap_err();
    assert!(matches!(error, MergePhotosError::SameExposure), "{error}");
}

#[test]
fn a_photo_and_its_copies_are_one_file() {
    let copy = PhotoId::virtual_copy("a.dng", 2);
    let photos = vec![
        copy.clone(),
        PhotoId::original("a.dng"),
        PhotoId::original("b.dng"),
    ];
    assert_eq!(distinct_files(photos), [copy, PhotoId::original("b.dng")]);
}

#[test]
fn neither_a_file_nor_left_over_edits_are_reused() {
    let burst = Burst::new(2);
    fs::write(burst.path("b-merged.dng"), b"mine").unwrap();
    // The edits of a merged photo that was deleted.
    save_recipe(&PhotoId::original(burst.path("b-merged-1.dng")), &edits()).unwrap();

    let path = merge(&burst.request(&["a.dng", "b.dng"]));

    assert_eq!(path, burst.path("b-merged-2.dng"));
    assert_eq!(fs::read(burst.path("b-merged.dng")).unwrap(), b"mine");
}

#[test]
fn a_cancel_at_any_step_leaves_no_file() {
    let burst = Burst::new(3);
    save_recipe(&PhotoId::original(burst.path("b.dng")), &edits()).unwrap();
    let before = burst.files();
    let mut request = burst.request(&["a.dng", "b.dng", "c.dng"]);
    request.base = None;
    let mut steps = Vec::new();
    // Without a base: three measurements, two merges and the save.
    for cancelled_at in 0..6 {
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let result = run_with(&request, &|| cancel.load(Ordering::Relaxed), |step| {
            if seen == cancelled_at {
                steps.push(step);
                cancel.store(true, Ordering::Relaxed);
            }
            seen += 1;
        });
        assert!(
            matches!(result, Err(MergePhotosError::Cancelled)),
            "{result:?}"
        );
        assert_eq!(seen, cancelled_at + 1, "went on after the cancel");
        assert_eq!(burst.files(), before);
    }
    assert_eq!(steps.last(), Some(&MergeStep::Saving));
}

#[test]
fn what_cannot_be_merged_is_named_and_leaves_no_file() {
    let burst = Burst::new(2);
    let mut brighter = frame(7);
    brighter.info.capture.exposure_time = Some(ratio(1, 25));
    burst.write("brighter.dng", &brighter);
    fs::write(burst.path("broken.dng"), b"not a photo").unwrap();
    burst.write("edited.dng", &frame(8));
    fs::write(burst.path("edited.dng.rohdit"), b"not a sidecar").unwrap();
    let before = burst.files();

    for (photos, reason) in [
        (
            &["a.dng", "b.dng", "brighter.dng"][..],
            "brighter.dng cannot be merged with b.dng: its exposure differs by 1.0 stops",
        ),
        (&["broken.dng", "b.dng"], "broken.dng"),
        (&["a.dng", "edited.dng"], "could not load the edits"),
    ] {
        let error = run_with(&burst.request(photos), &|| false, |_| {}).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(burst.files(), before);
    }
    let mut alone = burst.request(&["a.dng"]);
    alone.base = None;
    assert!(matches!(
        run_with(&alone, &|| false, |_| {}),
        Err(MergePhotosError::TooFewPhotos)
    ));
}

/// Waits for the end of `merge` and returns every event.
fn events(merge: &PhotoMerge) -> Vec<MergeEvent> {
    let mut events = Vec::new();
    for _ in 0..6_000 {
        events.extend(merge.try_events());
        if matches!(events.last(), Some(MergeEvent::Finished(_))) {
            return events;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the merge did not end: {events:?}");
}

#[test]
fn a_merge_in_the_background_reports_its_steps_and_takes_the_sharpest_base() {
    let burst = Burst::new(2);
    // Without contrast, `flat.dng` is the least sharp.
    let mut flat = frame(9);
    flat.mosaic = flat
        .mosaic
        .iter()
        .map(|sample| 6_000 + sample / 100)
        .collect();
    burst.write("flat.dng", &flat);
    let mut request = burst.request(&["flat.dng", "a.dng"]);
    request.base = None;
    let wakes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&wakes);

    let merge = PhotoMerge::start(
        request,
        Arc::new(RawlerDecoder::default()),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    let events = events(&merge);

    let expected = [
        MergeEvent::Progress(MergeStep::MeasuringSharpness {
            number: 1,
            total: 2,
        }),
        MergeEvent::Progress(MergeStep::MeasuringSharpness {
            number: 2,
            total: 2,
        }),
        MergeEvent::Progress(MergeStep::Merging {
            number: 1,
            total: 1,
        }),
        MergeEvent::Progress(MergeStep::Saving),
        MergeEvent::Finished(MergeOutcome::Merged {
            path: burst.path("a-merged.dng"),
            edits_error: None,
        }),
    ];
    assert_eq!(events, expected);
    assert!(wakes.load(Ordering::Relaxed) >= 1);
}

/// A decoder with a bug.
struct Panicking;

impl RawDecoder for Panicking {
    fn open(&self, _: &Path) -> Result<Box<dyn rohditor_raw::RawSession>, rohditor_raw::RawError> {
        panic!("decoder bug");
    }
}

#[test]
fn a_panic_ends_the_merge_as_a_failure() {
    let burst = Burst::new(2);
    let request = burst.request(&["a.dng", "b.dng"]);
    let merge = PhotoMerge::start(request, Arc::new(Panicking), Arc::new(|| {})).unwrap();
    assert!(matches!(
        events(&merge)[..],
        [MergeEvent::Finished(MergeOutcome::Failed(_))]
    ));
}
