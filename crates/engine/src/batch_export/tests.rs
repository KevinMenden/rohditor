// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#![allow(clippy::unwrap_used)]

mod demosaic;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rohditor_core::{
    CollisionPolicy, CpuPipeline, ExportFolder, ExportFormat, ExportNaming, ExportSettings,
    FileNameTemplate, PhotoNameInfo, RenderOptions,
};
use rohditor_edit::EditRecipe;
use rohditor_gpu::ExportBackend;
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, LevelPattern, PhotometricInterpretation,
    RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
};
use rohditor_sidecar::photo_metadata::PhotoMetadata;

use super::runner::BatchRunner;
use super::*;
use crate::coordinator::test_support::fixture_export_format;
use crate::export_metadata::ExportCredits;

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

/// A scratch folder holding stand-ins for RAW files. The fake decoder never
/// reads them; they only need to exist so the sidecar lives next to them.
pub(crate) struct TestDirectory(PathBuf);

impl TestDirectory {
    pub(crate) fn new() -> Self {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("rohditor-batch-export-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub(crate) fn photo(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, b"raw").unwrap();
        path
    }

    pub(crate) fn output(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn files_with_extension(&self, extension: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == extension))
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Decodes every path to the same tiny frame, except the names it is told to
/// fail on (or to panic on).
#[derive(Default)]
pub(crate) struct FakeDecoder {
    failing: Vec<&'static str>,
    panicking: Vec<&'static str>,
    /// What every file holds instead of [`fake_frame`] without a preview.
    photo: Option<(RawFrame, EncodedPreview)>,
    /// Opening this file waits until the flag is set.
    waiting: Option<(&'static str, Arc<AtomicBool>)>,
    decoded: Mutex<Vec<String>>,
    decodes: AtomicUsize,
}

impl FakeDecoder {
    pub(crate) fn failing(names: &[&'static str]) -> Self {
        Self {
            failing: names.to_vec(),
            ..Self::default()
        }
    }

    fn decoded(&self) -> Vec<String> {
        self.decoded.lock().unwrap().clone()
    }
}

impl RawDecoder for FakeDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        self.decoded.lock().unwrap().push(name.clone());
        self.decodes.fetch_add(1, Ordering::Relaxed);
        if let Some((_, open)) = (self.waiting.as_ref()).filter(|(waiting, _)| *waiting == name) {
            wait_until(|| open.load(Ordering::Relaxed));
        }
        if self.panicking.contains(&name.as_str()) {
            panic!("decoder bug on {name}");
        }
        if self.failing.contains(&name.as_str()) {
            return Err(RawError::Corrupt {
                path: path.to_path_buf(),
                reason: "damaged fixture".to_owned(),
            });
        }
        let (frame, preview) = match &self.photo {
            Some((frame, preview)) => (frame.clone(), Some(preview.clone())),
            None => (fake_frame(), None),
        };
        Ok(Box::new(FakeSession { frame, preview }))
    }
}

fn wait_until(condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !condition() {
        assert!(Instant::now() < deadline, "nothing happened for a minute");
        std::thread::sleep(Duration::from_millis(2));
    }
}

struct FakeSession {
    frame: RawFrame,
    preview: Option<EncodedPreview>,
}

impl RawSession for FakeSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(self.frame.info.clone())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        Ok(self.frame.clone())
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        Ok(self.preview.clone())
    }
}

pub(super) fn fake_frame() -> RawFrame {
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
            model: "Batch fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Batch fixture".to_owned(),
            source_size_bytes: 4,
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
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}

fn naming(collision: CollisionPolicy) -> ExportNaming {
    ExportNaming {
        collision,
        ..ExportNaming::default()
    }
}

/// Plan `photos` as `BatchExport::start` does and run the batch on this
/// thread. `on_event` sees every event as it is emitted.
fn run_with(
    decoder: &Arc<FakeDecoder>,
    naming: ExportNaming,
    photos: &[PathBuf],
    cancel: &AtomicBool,
    on_event: impl FnMut(&BatchEvent) + Send,
) -> (Vec<BatchEvent>, BatchSummary) {
    run_with_settings(
        decoder,
        ExportSettings::default(),
        naming,
        photos,
        cancel,
        on_event,
    )
}

fn run_with_settings(
    decoder: &Arc<FakeDecoder>,
    settings: ExportSettings,
    naming: ExportNaming,
    photos: &[PathBuf],
    cancel: &AtomicBool,
    mut on_event: impl FnMut(&BatchEvent) + Send,
) -> (Vec<BatchEvent>, BatchSummary) {
    let request = BatchRequest {
        photos: photos
            .iter()
            .map(|photo| PhotoNameInfo::from_path(photo))
            .collect(),
        settings,
        naming,
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };
    let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
    let runner = BatchRunner::new(
        decoder.clone(),
        CpuPipeline::default(),
        prepared.settings,
        prepared.recipe,
        request.render_options,
        false,
        ExportBackend::Cpu,
        None,
        None,
        None,
        request.credits,
        request.luts,
    );
    let mut events = Vec::new();
    let summary = runner.run(prepared.sources, prepared.plans, cancel, &mut |event| {
        on_event(&event);
        events.push(event);
    });
    (events, summary)
}

fn run(
    decoder: &Arc<FakeDecoder>,
    naming: ExportNaming,
    photos: &[PathBuf],
) -> (Vec<BatchEvent>, BatchSummary) {
    run_with(decoder, naming, photos, &AtomicBool::new(false), |_| {})
}

fn outcomes(summary: &BatchSummary) -> Vec<&FileOutcome> {
    summary.files.iter().map(|file| &file.outcome).collect()
}

fn exported(outcome: &FileOutcome) -> bool {
    matches!(outcome, FileOutcome::Exported { .. })
}

#[test]
fn photos_are_exported_in_order_with_ordered_events() {
    let directory = TestDirectory::new();
    let photos = ["c.arw", "a.arw", "b.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder::default());

    let (events, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    assert_eq!(decoder.decoded(), ["c.arw", "a.arw", "b.arw"]);
    assert_eq!(summary.total, 3);
    assert_eq!((summary.exported(), summary.failed()), (3, 0));
    assert!(!summary.cancelled);
    assert_eq!(
        directory.files_with_extension("png"),
        ["a-edited.png", "b-edited.png", "c-edited.png"]
    );
    assert_eq!(
        summary
            .files
            .iter()
            .map(|file| file.source.clone())
            .collect::<Vec<_>>(),
        photos
    );

    // Per photo: started, some progress, finished; then one summary at the end.
    let mut shape = Vec::new();
    for event in &events {
        match event {
            BatchEvent::FileStarted { index, total, .. } => {
                assert_eq!(*total, 3);
                shape.push(format!("start {index}"));
            }
            BatchEvent::FileProgress { index, .. } => shape.push(format!("progress {index}")),
            BatchEvent::FileFinished { index, .. } => shape.push(format!("finish {index}")),
            BatchEvent::Finished(_) => shape.push("done".to_owned()),
        }
    }
    let starts: Vec<&String> = shape.iter().filter(|s| s.starts_with("start")).collect();
    assert_eq!(starts, ["start 0", "start 1", "start 2"]);
    assert_eq!(shape.last().map(String::as_str), Some("done"));
    let first_finish = shape.iter().position(|s| s == "finish 0").unwrap();
    let second_start = shape.iter().position(|s| s == "start 1").unwrap();
    assert!(first_finish < second_start, "photos never overlap");
    assert!(matches!(events.last(), Some(BatchEvent::Finished(last)) if *last == summary));
}

#[test]
fn exports_carry_the_sidecars_words_and_the_default_credits() {
    let directory = TestDirectory::new();
    let [described, bare] = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    rohditor_sidecar::update_photo_metadata(
        &rohditor_sidecar::PhotoId::original(&described),
        |_| PhotoMetadata {
            title: "Dawn".to_owned(),
            keywords: Some(vec!["heron".to_owned()]),
            copyright: "CC BY 4.0".to_owned(),
            ..PhotoMetadata::default()
        },
    )
    .unwrap();
    let export = |settings: ExportSettings| {
        let request = BatchRequest {
            photos: [&described, &bare]
                .map(|photo| PhotoNameInfo::from_path(photo))
                .to_vec(),
            settings,
            naming: naming(CollisionPolicy::Overwrite),
            render_options: RenderOptions::default(),
            ignore_recipe_demosaic: false,
            backend: ExportBackend::Cpu,
            recipe: RecipeSource::Sidecar,
            noise_cache: None,
            camera_look_cache: None,
            upscaler: None,
            credits: ExportCredits {
                creator: "Zoë".to_owned(),
                copyright: "© Zoë".to_owned(),
            },
            luts: LutStore::default(),
        };
        let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
        let runner = BatchRunner::new(
            Arc::new(FakeDecoder::default()),
            CpuPipeline::default(),
            prepared.settings,
            prepared.recipe,
            request.render_options,
            false,
            ExportBackend::Cpu,
            None,
            None,
            None,
            request.credits,
            request.luts,
        );
        let summary = runner.run(
            prepared.sources,
            prepared.plans,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        assert_eq!(summary.exported(), 2, "{summary:?}");
        ["a-edited.jpg", "b-edited.jpg"].map(|name| {
            let bytes = fs::read(directory.0.join(name)).unwrap();
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let jpeg = ExportSettings {
        format: ExportFormat::Jpeg { quality: 90 },
        ..ExportSettings::default()
    };

    let [described_file, bare_file] = export(jpeg.clone());
    for text in ["Dawn", "heron", "CC BY 4.0", "Zoë"] {
        assert!(described_file.contains(text), "no {text}");
    }
    assert!(!described_file.contains("© Zoë"), "the photo has its own");
    assert!(bare_file.contains("© Zoë"));

    let [described_file, bare_file] = export(ExportSettings {
        descriptive_metadata: false,
        ..jpeg.clone()
    });
    assert!(!described_file.contains("Dawn") && !bare_file.contains("Zoë"));
}

#[test]
fn a_batch_can_export_hdr_gain_map_jpegs() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder::default());
    let settings = ExportSettings {
        format: ExportFormat::GainMapJpeg {
            quality: 90,
            headroom_stops: 2,
        },
        ..ExportSettings::default()
    };

    let (_, summary) = run_with_settings(
        &decoder,
        settings,
        naming(CollisionPolicy::Skip),
        &photos,
        &AtomicBool::new(false),
        |_| {},
    );

    assert_eq!(
        (summary.exported(), summary.failed()),
        (2, 0),
        "{summary:?}"
    );
    assert_eq!(
        directory.files_with_extension("jpg"),
        ["a-edited.jpg", "b-edited.jpg"]
    );
    // The gain map is a second JPEG appended after the base.
    let bytes = fs::read(directory.output("a-edited.jpg")).unwrap();
    let starts = bytes
        .windows(3)
        .filter(|w| *w == [0xFF, 0xD8, 0xFF])
        .count();
    assert!(starts >= 2, "base and gain map: {starts} JPEG starts");
}

#[test]
fn a_failing_photo_in_the_middle_does_not_stop_the_batch() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "broken.arw", "c.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder::failing(&["broken.arw"]));

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    let results = outcomes(&summary);
    assert!(exported(results[0]));
    assert!(
        matches!(results[1], FileOutcome::Failed { reason } if reason.contains("damaged fixture")),
        "the reason names the problem: {:?}",
        results[1]
    );
    assert!(exported(results[2]));
    assert_eq!((summary.exported(), summary.failed()), (2, 1));
    assert_eq!(
        directory.files_with_extension("png"),
        ["a-edited.png", "c-edited.png"]
    );
}

#[test]
fn a_panic_in_one_photo_is_reported_and_the_batch_carries_on() {
    let directory = TestDirectory::new();
    let photos = ["boom.arw", "ok.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder {
        panicking: vec!["boom.arw"],
        ..FakeDecoder::default()
    });

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    let results = outcomes(&summary);
    assert!(matches!(results[0], FileOutcome::Failed { reason } if reason.contains("decoder bug")));
    assert!(exported(results[1]));
}

#[test]
fn a_damaged_sidecar_fails_its_photo_instead_of_exporting_defaults() {
    let directory = TestDirectory::new();
    let photos = ["bad.arw", "good.arw"].map(|name| directory.photo(name));
    fs::write(
        rohditor_sidecar::sidecar_path(&rohditor_sidecar::PhotoId::original(&photos[0])).unwrap(),
        b"not json",
    )
    .unwrap();
    let decoder = Arc::new(FakeDecoder::default());

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    let results = outcomes(&summary);
    assert!(
        matches!(results[0], FileOutcome::Failed { reason } if reason.contains("recipe")),
        "{:?}",
        results[0]
    );
    assert!(exported(results[1]));
    assert_eq!(directory.files_with_extension("png"), ["good-edited.png"]);
}

#[test]
fn a_missing_sidecar_uses_the_default_recipe_and_says_so() {
    let directory = TestDirectory::new();
    let edited = directory.photo("edited.arw");
    let plain = directory.photo("plain.arw");
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    rohditor_sidecar::save_recipe(&rohditor_sidecar::PhotoId::original(&edited), &recipe).unwrap();
    let decoder = Arc::new(FakeDecoder::default());

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &[edited, plain]);

    let origins: Vec<RecipeOrigin> = summary
        .files
        .iter()
        .map(|file| match &file.outcome {
            FileOutcome::Exported { recipe, .. } => *recipe,
            other => panic!("not exported: {other:?}"),
        })
        .collect();
    assert_eq!(origins, [RecipeOrigin::Saved, RecipeOrigin::Default]);
    // The saved +1 EV must reach the file: the two renders of the same
    // sensor data differ.
    assert_ne!(
        fs::read(directory.output("edited-edited.png")).unwrap(),
        fs::read(directory.output("plain-edited.png")).unwrap()
    );
}

/// A gray ramp from black to white, and a camera JPEG of it that is brighter than a neutral
/// rendering.
fn ramp_with_a_bright_preview() -> (RawFrame, EncodedPreview) {
    let (width, height) = (192_u32, 128_u32);
    let level = |x: u32| f64::from(x) / f64::from(width - 1);
    let mut frame = fake_frame();
    (frame.info.width, frame.info.height) = (width as usize, height as usize);
    frame.row_stride = width as usize;
    frame.mosaic = (0..height)
        .flat_map(|_| (0..width).map(|x| (level(x).powi(2) * 65_535.0) as u16))
        .collect();
    let image = image::RgbImage::from_fn(width, height, |x, _| {
        image::Rgb([(level(x).powf(0.6) * 255.0) as u8; 3])
    });
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode_image(&image)
        .unwrap();
    let preview = EncodedPreview {
        width,
        height,
        color_type: "Rgb8".to_owned(),
        format: rohditor_raw::EncodedPreviewFormat::Jpeg,
        bytes: Arc::from(bytes),
        is_original_encoding: true,
    };
    (frame, preview)
}

#[test]
fn the_camera_look_is_fitted_where_the_edit_does_not_hold_one() {
    let directory = TestDirectory::new();
    let photos = ["plain", "edited", "fitted", "neutral"]
        .map(|name| directory.photo(&format!("{name}.arw")));
    let save = |photo: &Path, recipe: &EditRecipe| {
        rohditor_sidecar::save_recipe(&rohditor_sidecar::PhotoId::original(photo), recipe).unwrap();
    };
    let mut recipe = rohditor_core::default_recipe(None);
    recipe.light.exposure_ev = 0.5;
    save(&photos[1], &recipe);
    let own = rohditor_edit::CameraTone::static_fallback();
    recipe.rendering.camera_tone = Some(own.clone());
    save(&photos[2], &recipe);
    recipe.rendering.camera_tone = None;
    recipe.rendering.profile = rohditor_edit::RenderingProfileSelection::NEUTRAL;
    save(&photos[3], &recipe);
    let (frame, preview) = ramp_with_a_bright_preview();
    let look = rohditor_core::match_camera_look(
        &CpuPipeline::default(),
        &frame,
        &preview,
        &recipe.color.camera_profile,
        &rohditor_core::CancellationToken::new(),
    )
    .expect("the fixture can be fitted");
    let decoder = Arc::new(FakeDecoder {
        photo: Some((frame, preview)),
        ..FakeDecoder::default()
    });

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    let tones: Vec<_> = outcomes(&summary)
        .into_iter()
        .map(|outcome| match outcome {
            FileOutcome::Exported { edit_recipe, .. } => edit_recipe.rendering.camera_tone.clone(),
            other => panic!("not exported: {other:?}"),
        })
        .collect();
    let fitted = Some(look.tone.tone);
    assert_eq!(tones, [fitted.clone(), fitted, Some(own), None]);
}

#[test]
fn a_camera_look_goes_into_the_cache_and_is_not_fitted_again() {
    let directory = TestDirectory::new();
    let source = directory.photo("a.arw");
    let (mut frame, preview) = ramp_with_a_bright_preview();
    frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
        size_bytes: 4,
        modified_unix_nanos: Some(1),
        filesystem_device: Some(1),
        filesystem_inode: Some(1),
    });
    let cache = crate::camera_look_cache::CameraLookCache::new(source.with_extension("looks"));
    let tone = |photo| {
        let decoder = Arc::new(FakeDecoder {
            photo,
            ..FakeDecoder::default()
        });
        let runner = BatchRunner::new(
            decoder.clone(),
            CpuPipeline::default(),
            ExportSettings::default(),
            RecipeSource::Sidecar,
            RenderOptions::default(),
            false,
            ExportBackend::Cpu,
            None,
            Some(cache.clone()),
            None,
            ExportCredits::default(),
            LutStore::default(),
        );
        let mut recipe = rohditor_core::default_recipe(None);
        let mut session = decoder.open(&source).expect("the fixture opens");
        runner.fit_missing_look(&source, session.as_mut(), &frame, &mut recipe);
        recipe.rendering.camera_tone
    };
    let fitted = tone(Some((frame.clone(), preview)));
    assert!(fitted.is_some());
    // This decoder has no preview, so only the cache can know the look.
    assert_eq!(tone(None), fitted);
}

#[test]
fn an_existing_file_is_skipped_and_left_alone_under_the_skip_policy() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let taken = directory.output("a-edited.png");
    fs::write(&taken, b"earlier export").unwrap();
    let decoder = Arc::new(FakeDecoder::default());

    let (_, summary) = run(&decoder, naming(CollisionPolicy::Skip), &photos);

    assert!(matches!(
        outcomes(&summary)[0],
        FileOutcome::SkippedExisting { destination } if *destination == taken
    ));
    assert!(exported(outcomes(&summary)[1]));
    assert_eq!((summary.exported(), summary.skipped()), (1, 1));
    assert_eq!(fs::read(&taken).unwrap(), b"earlier export");
    assert_eq!(decoder.decodes.load(Ordering::Relaxed), 1, "no work wasted");
}

#[test]
fn collisions_rename_or_overwrite_as_the_policy_says() {
    let directory = TestDirectory::new();
    let photos = [directory.photo("a.arw")];
    fs::write(directory.output("a-edited.png"), b"earlier export").unwrap();
    let decoder = Arc::new(FakeDecoder::default());

    let (_, renamed) = run(&decoder, naming(CollisionPolicy::AutoRename), &photos);
    assert!(matches!(
        outcomes(&renamed)[0],
        FileOutcome::Exported { destination, .. } if destination.ends_with("a-edited-1.png")
    ));
    assert_eq!(
        fs::read(directory.output("a-edited.png")).unwrap(),
        b"earlier export"
    );

    let (_, replaced) = run(&decoder, naming(CollisionPolicy::Overwrite), &photos);
    assert!(exported(outcomes(&replaced)[0]));
    assert_ne!(
        fs::read(directory.output("a-edited.png")).unwrap(),
        b"earlier export"
    );
}

#[test]
fn photos_with_the_same_name_never_overwrite_each_other() {
    let directory = TestDirectory::new();
    let other = TestDirectory::new();
    let photos = [directory.photo("same.arw"), other.photo("same.arw")];
    let destination = TestDirectory::new();
    let naming = ExportNaming {
        destination: rohditor_core::ExportDestination {
            folder: ExportFolder::Fixed(destination.0.clone()),
            subfolder: None,
        },
        collision: CollisionPolicy::Overwrite,
        ..ExportNaming::default()
    };
    let decoder = Arc::new(FakeDecoder::default());

    let (_, summary) = run(&decoder, naming, &photos);

    assert_eq!(summary.exported(), 2);
    assert_eq!(
        destination.files_with_extension("png"),
        ["same-edited-1.png", "same-edited.png"]
    );
}

#[test]
fn the_sequence_number_follows_the_position_in_the_batch() {
    let directory = TestDirectory::new();
    let photos = ["x.arw", "broken.arw", "z.arw"].map(|name| directory.photo(name));
    let naming = ExportNaming {
        template: FileNameTemplate::parse("shot-{seq:3}").unwrap(),
        ..ExportNaming::default()
    };
    let decoder = Arc::new(FakeDecoder::failing(&["broken.arw"]));

    run(&decoder, naming, &photos);

    assert_eq!(
        directory.files_with_extension("png"),
        ["shot-001.png", "shot-003.png"]
    );
}

#[test]
fn cancelling_between_photos_leaves_the_rest_untouched() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw", "c.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder::default());
    let cancel = AtomicBool::new(false);

    let (_, summary) = run_with(
        &decoder,
        naming(CollisionPolicy::Skip),
        &photos,
        &cancel,
        |event| {
            if matches!(event, BatchEvent::FileFinished { index: 0, .. }) {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    );

    assert!(summary.cancelled);
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.exported(), 1);
    assert_eq!(summary.not_exported_after_cancel(), 2);
    // The next photo may be in work already when the first one is finished, but nothing comes of it.
    assert!(!decoder.decoded().contains(&"c.arw".to_owned()));
    assert_eq!(directory.files_with_extension("png"), ["a-edited.png"]);
}

#[test]
fn cancelling_inside_a_photo_leaves_no_output_for_it() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let decoder = Arc::new(FakeDecoder::default());
    let cancel = AtomicBool::new(false);

    let (_, summary) = run_with(
        &decoder,
        naming(CollisionPolicy::Skip),
        &photos,
        &cancel,
        |event| {
            // After the first photo is developed, before it is written.
            if matches!(
                event,
                BatchEvent::FileProgress {
                    index: 0,
                    stage: BatchStage::Developing
                }
            ) {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    );

    assert!(summary.cancelled);
    assert_eq!(outcomes(&summary), [&FileOutcome::Cancelled]);
    assert_eq!(summary.not_exported_after_cancel(), 2);
    assert!(directory.files_with_extension("png").is_empty());
    // Nothing partial either: the transactional write leaves no temporary file.
    let leftovers = fs::read_dir(&directory.0)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "a.arw" && name != "b.arw")
        .collect::<Vec<_>>();
    assert!(leftovers.is_empty(), "unexpected files: {leftovers:?}");
}

#[test]
fn a_write_can_fail_while_the_next_photo_is_developing() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let first_failed = Arc::new(AtomicBool::new(false));
    // The second photo is only opened to the end once the failure of the first is reported.
    let decoder = Arc::new(FakeDecoder {
        waiting: Some(("b.arw", Arc::clone(&first_failed))),
        ..FakeDecoder::default()
    });
    let taken = directory.output("a-edited.png");

    let (events, summary) = run_with(
        &decoder,
        naming(CollisionPolicy::Skip),
        &photos,
        &AtomicBool::new(false),
        |event| match event {
            // Taken by someone else after the planning.
            BatchEvent::FileStarted { index: 0, .. } => {
                fs::write(&taken, b"written meanwhile").unwrap();
            }
            BatchEvent::FileFinished { index: 0, .. } => {
                first_failed.store(true, Ordering::Relaxed);
            }
            _ => {}
        },
    );

    assert!(matches!(
        outcomes(&summary)[0],
        FileOutcome::Failed { reason } if reason.contains("already exists")
    ));
    assert!(exported(outcomes(&summary)[1]));
    assert!(!summary.cancelled);
    assert_eq!(fs::read(&taken).unwrap(), b"written meanwhile");
    let position = |wanted: fn(&BatchEvent) -> bool| events.iter().position(wanted).unwrap();
    let finished = position(|event| matches!(event, BatchEvent::FileFinished { index: 0, .. }));
    let started = position(|event| matches!(event, BatchEvent::FileStarted { index: 1, .. }));
    assert!(finished < started, "events come in photo order");
}

#[test]
fn a_batch_without_photos_or_with_a_bad_subfolder_does_not_start() {
    let pipeline = || CpuPipeline::default();
    let decoder: Arc<dyn RawDecoder> = Arc::new(FakeDecoder::default());
    let request = |photos: Vec<PhotoNameInfo>, subfolder: Option<&str>| BatchRequest {
        photos,
        settings: ExportSettings::default(),
        naming: ExportNaming {
            destination: rohditor_core::ExportDestination {
                folder: ExportFolder::NextToSource,
                subfolder: subfolder.map(str::to_owned),
            },
            ..ExportNaming::default()
        },
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };

    let none = BatchExport::start(
        request(Vec::new(), None),
        pipeline(),
        decoder.clone(),
        crate::wake::noop(),
    );
    assert!(matches!(none, Err(BatchError::NoPhotos)));

    let photos = vec![PhotoNameInfo::from_path(Path::new("/x/a.arw"))];
    let bad = BatchExport::start(
        request(photos, Some("../escape")),
        pipeline(),
        decoder,
        crate::wake::noop(),
    );
    assert!(matches!(bad, Err(BatchError::Naming(_))));
}

fn wait_until_finished(batch: &BatchExport, events: &mut Vec<BatchEvent>) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !matches!(events.last(), Some(BatchEvent::Finished(_))) {
        events.extend(batch.try_events());
        assert!(Instant::now() < deadline, "the batch did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_started_batch_reports_events_and_wakes_the_frontend() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let wakes = Arc::new(AtomicUsize::new(0));
    let wake: WakeFn = {
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::Relaxed);
        })
    };
    let request = BatchRequest {
        photos: photos
            .iter()
            .map(|photo| PhotoNameInfo::from_path(photo))
            .collect(),
        settings: ExportSettings::default(),
        naming: ExportNaming::default(),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };

    let batch = BatchExport::start(
        request,
        CpuPipeline::default(),
        Arc::new(FakeDecoder::default()),
        wake,
    )
    .unwrap();
    // Keep every event, not just the last one.
    let mut events = Vec::new();
    wait_until_finished(&batch, &mut events);
    let Some(BatchEvent::Finished(summary)) = events.last().cloned() else {
        unreachable!("the loop ends on Finished");
    };
    let finished = events
        .iter()
        .filter(|event| matches!(event, BatchEvent::Finished(_)))
        .count();
    assert_eq!(finished, 1, "Finished comes once, and last");
    let finishes: Vec<usize> = events
        .iter()
        .filter_map(|event| match event {
            BatchEvent::FileFinished { index, .. } => Some(*index),
            _ => None,
        })
        .collect();
    assert_eq!(finishes, [0, 1]);

    assert_eq!(summary.exported(), 2);
    assert!(wakes.load(Ordering::Relaxed) > 0);
    assert_eq!(
        directory.files_with_extension("png"),
        ["a-edited.png", "b-edited.png"]
    );
}

#[test]
fn a_file_that_appears_after_planning_is_not_overwritten() {
    let directory = TestDirectory::new();
    let photo = directory.photo("a.arw");
    let request = BatchRequest {
        photos: vec![PhotoNameInfo::from_path(&photo)],
        settings: ExportSettings::default(),
        naming: naming(CollisionPolicy::Skip),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };
    // Planned while the destination is free ...
    let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
    // ... and taken by someone else before the photo's turn.
    let taken = directory.output("a-edited.png");
    fs::write(&taken, b"written meanwhile").unwrap();
    let runner = BatchRunner::new(
        Arc::new(FakeDecoder::default()),
        CpuPipeline::default(),
        prepared.settings,
        prepared.recipe,
        request.render_options,
        false,
        ExportBackend::Cpu,
        None,
        None,
        None,
        request.credits,
        request.luts,
    );

    let summary = runner.run(
        prepared.sources,
        prepared.plans,
        &AtomicBool::new(false),
        &mut |_| {},
    );

    assert!(matches!(
        outcomes(&summary)[0],
        FileOutcome::Failed { reason } if reason.contains("already exists")
    ));
    assert_eq!(fs::read(&taken).unwrap(), b"written meanwhile");
}

#[test]
fn a_fixed_recipe_replaces_every_sidecar() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    // Neither the damaged sidecar nor the saved one may matter.
    fs::write(
        rohditor_sidecar::sidecar_path(&rohditor_sidecar::PhotoId::original(&photos[0])).unwrap(),
        b"not json",
    )
    .unwrap();
    let mut saved = EditRecipe::default();
    saved.light.exposure_ev = -2.0;
    rohditor_sidecar::save_recipe(&rohditor_sidecar::PhotoId::original(&photos[1]), &saved)
        .unwrap();
    let mut fixed = EditRecipe::default();
    fixed.light.exposure_ev = 1.0;

    let render = |recipe: &RecipeSource, photo: &Path, name: &str| {
        let request = BatchRequest {
            photos: vec![PhotoNameInfo::from_path(photo)],
            settings: ExportSettings::default(),
            naming: ExportNaming {
                template: FileNameTemplate::parse(name).unwrap(),
                ..ExportNaming::default()
            },
            render_options: RenderOptions::default(),
            ignore_recipe_demosaic: false,
            backend: ExportBackend::Cpu,
            recipe: recipe.clone(),
            noise_cache: None,
            camera_look_cache: None,
            upscaler: None,
            credits: ExportCredits::default(),
            luts: LutStore::default(),
        };
        let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
        let summary = BatchRunner::new(
            Arc::new(FakeDecoder::default()),
            CpuPipeline::default(),
            prepared.settings,
            prepared.recipe,
            request.render_options,
            false,
            request.backend,
            None,
            None,
            None,
            ExportCredits::default(),
            LutStore::default(),
        )
        .run(
            prepared.sources,
            prepared.plans,
            &AtomicBool::new(false),
            &mut |_| {},
        );
        summary.files.into_iter().next().unwrap().outcome
    };

    let fixed_source = RecipeSource::Fixed(Box::new(fixed));
    for (index, photo) in photos.iter().enumerate() {
        let outcome = render(&fixed_source, photo, &format!("fixed{index}"));
        assert!(
            matches!(
                outcome,
                FileOutcome::Exported {
                    recipe: RecipeOrigin::Fixed,
                    ..
                }
            ),
            "{outcome:?}"
        );
    }
    // Both photos got the +1 EV render, not their own (or a broken) sidecar.
    let first = fs::read(directory.output("fixed0.png")).unwrap();
    assert_eq!(first, fs::read(directory.output("fixed1.png")).unwrap());
    render(&RecipeSource::Sidecar, &photos[1], "saved");
    assert_ne!(first, fs::read(directory.output("saved.png")).unwrap());
}

#[test]
fn a_photo_is_exported_with_its_lut_or_reported_when_it_is_not_installed() {
    let directory = TestDirectory::new();
    let photo = directory.photo("a.arw");
    // Turns every color into the same red.
    let cube = format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8));
    let file = directory.output("Red.cube");
    fs::write(&file, cube).unwrap();
    let config = tempfile::tempdir().unwrap();
    let mut store = LutStore::open(Some(config.path()));
    let recipe = EditRecipe {
        lut: Some(store.import(&file).unwrap().look()),
        ..EditRecipe::default()
    };

    let export = |luts: LutStore, name: &str| {
        let output = directory.output(name);
        let runner = BatchRunner::new(
            Arc::new(FakeDecoder::default()),
            CpuPipeline::default(),
            ExportSettings::default(),
            RecipeSource::Fixed(Box::new(recipe.clone())),
            RenderOptions::default(),
            false,
            ExportBackend::Cpu,
            None,
            None,
            None,
            ExportCredits::default(),
            luts,
        );
        let summary = runner.run(
            vec![rohditor_sidecar::PhotoId::original(photo.clone())],
            vec![Ok(PlannedExport::Write(output.clone()))],
            &AtomicBool::new(false),
            &mut |_| {},
        );
        let FileOutcome::Exported { lut_warning, .. } = summary.files[0].outcome.clone() else {
            panic!("{summary:?}");
        };
        (image::open(output).unwrap().to_rgb8(), lut_warning)
    };
    let (with, warning) = export(store, "with.png");
    assert_eq!(warning, None);
    let is_red = |image::Rgb([r, g, b]): &image::Rgb<u8>| *r > 240 && *g < 15 && *b < 15;
    assert!(with.pixels().all(is_red));
    let (without, warning) = export(LutStore::default(), "without.png");
    assert_eq!(warning, Some(LutWarning::Missing { name: "Red".into() }));
    assert!(!without.pixels().all(is_red));
}

#[test]
fn an_invalid_fixed_recipe_stops_the_batch_before_it_starts() {
    let directory = TestDirectory::new();
    let photo = directory.photo("a.arw");
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 99.0;
    let request = BatchRequest {
        photos: vec![PhotoNameInfo::from_path(&photo)],
        settings: ExportSettings::default(),
        naming: ExportNaming::default(),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Fixed(Box::new(recipe)),
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };

    assert!(matches!(
        Prepared::new(&request, &PluginSet::default()),
        Err(BatchError::Recipe(_))
    ));
}

#[test]
fn a_photo_without_a_sidecar_uses_and_fills_the_noise_cache() {
    let root =
        std::env::temp_dir().join(format!("rohditor-batch-noise-cache-{}", std::process::id()));
    drop(fs::remove_dir_all(&root));
    let cache = crate::noise_cache::NoiseCache::new(&root);
    let runner = |cache: Option<crate::noise_cache::NoiseCache>| {
        BatchRunner::new(
            Arc::new(FakeDecoder::default()),
            CpuPipeline::default(),
            ExportSettings::default(),
            RecipeSource::Sidecar,
            RenderOptions::default(),
            false,
            ExportBackend::Cpu,
            cache,
            None,
            None,
            ExportCredits::default(),
            LutStore::default(),
        )
    };
    let mut frame = fake_frame();
    frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
        size_bytes: 4,
        modified_unix_nanos: Some(1),
        filesystem_device: Some(1),
        filesystem_inode: Some(1),
    });
    let source = PathBuf::from("/photos/a.ARW");
    let entry = cache
        .entry(&source, &frame.info, RenderOptions::default())
        .expect("identity is known");

    // Estimated (the fixture is too small to profile) and stored.
    let estimated = runner(Some(cache.clone())).default_recipe(&source, &frame);
    assert_eq!(estimated.noise_reduction.chroma, 0.0);
    assert_eq!(entry.load(), Some(None));

    // A stored estimate is used instead of estimating.
    let noisy = rohditor_core::NoiseProfile {
        a: 2.2e-4,
        b: 0.0,
        bins: 16,
        confident: true,
    };
    entry.store(Some(&noisy));
    let cached = runner(Some(cache.clone())).default_recipe(&source, &frame);
    assert!(cached.noise_reduction.chroma > 0.0);
    // Without the cache the same photo is estimated again.
    let uncached = runner(None).default_recipe(&source, &frame);
    assert_eq!(uncached.noise_reduction.chroma, 0.0);
    drop(fs::remove_dir_all(root));
}

#[test]
fn batch_upscaling_scales_outputs_validates_settings_and_cancels() {
    use rohditor_neural::{
        ModelId, NeuralError, PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, UpscaleFactor,
        Upscaler,
    };

    struct DoubleRunner;
    impl TileRunner for DoubleRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (in_h, in_w) = (input.height(), input.width());
            let (out_h, out_w) = (in_h * 2, in_w * 2);
            let mut data = vec![0.0_f32; 3 * out_h * out_w];
            let plane = out_h * out_w;
            for c in 0..3 {
                let src = input.plane(c);
                let dst = &mut data[c * plane..(c + 1) * plane];
                for sy in 0..in_h {
                    for sx in 0..in_w {
                        let v = src[sy * in_w + sx];
                        for dy in 0..2 {
                            for dx in 0..2 {
                                dst[(sy * 2 + dy) * out_w + sx * 2 + dx] = v;
                            }
                        }
                    }
                }
            }
            TileTensor::new(3, out_h, out_w, data)
        }
    }

    struct CancellingRunner(Arc<AtomicBool>);
    impl TileRunner for CancellingRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            self.0.store(true, Ordering::Relaxed);
            DoubleRunner.run_tile(input)
        }
    }

    let directory = TestDirectory::new();
    let photo = directory.photo("a.arw");
    let upscaler = Arc::new(
        Upscaler::new(
            Box::new(DoubleRunner),
            ModelId {
                contract_version: PACKAGE_CONTRACT_VERSION,
                sha256: [3; 32],
            },
            UpscaleFactor::X2,
            48,
        )
        .unwrap(),
    );

    // Mismatched / missing upscaler combinations are rejected before starting.
    let base_request = || BatchRequest {
        photos: vec![PhotoNameInfo::from_path(&photo)],
        settings: ExportSettings {
            upscale: Some(UpscaleFactor::X2),
            ..ExportSettings::default()
        },
        naming: ExportNaming::default(),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: Some(Arc::clone(&upscaler)),
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };
    let mut missing_model = base_request();
    missing_model.upscaler = None;
    assert!(matches!(
        Prepared::new(&missing_model, &PluginSet::default()),
        Err(BatchError::Upscaler(_))
    ));
    let mut disabled = base_request();
    disabled.settings.upscale = None;
    assert!(matches!(
        Prepared::new(&disabled, &PluginSet::default()),
        Err(BatchError::Upscaler(_))
    ));
    let mut wrong_factor = base_request();
    wrong_factor.settings.upscale = Some(UpscaleFactor::X4);
    assert!(matches!(
        Prepared::new(&wrong_factor, &PluginSet::default()),
        Err(BatchError::Upscaler(_))
    ));

    // Normal 2x batch upscale emits BatchStage::Upscaling and 8x8 PNG.
    let request = base_request();
    let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
    let mut stages = Vec::new();
    let summary = BatchRunner::new(
        Arc::new(FakeDecoder::default()),
        CpuPipeline::default(),
        prepared.settings,
        prepared.recipe,
        request.render_options,
        false,
        ExportBackend::Cpu,
        None,
        None,
        request.upscaler,
        ExportCredits::default(),
        LutStore::default(),
    )
    .run(
        prepared.sources,
        prepared.plans,
        &AtomicBool::new(false),
        &mut |event| {
            if let BatchEvent::FileProgress { stage, .. } = event {
                stages.push(stage);
            }
        },
    );
    assert!(stages.contains(&BatchStage::Upscaling), "{stages:?}");
    let FileOutcome::Exported { report, .. } = outcomes(&summary)[0] else {
        panic!("expected exported outcome");
    };
    assert_eq!((report.width, report.height), (8, 8));
    let decoded = image::open(directory.output("a-edited.png")).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (8, 8));

    // Cancellation during upscaling leaves no file and marks Cancelled.
    let directory_cancel = TestDirectory::new();
    let cancel_photo = directory_cancel.photo("c.arw");
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cancelling_upscaler = Arc::new(
        Upscaler::new(
            Box::new(CancellingRunner(Arc::clone(&cancel_flag))),
            ModelId {
                contract_version: PACKAGE_CONTRACT_VERSION,
                sha256: [4; 32],
            },
            UpscaleFactor::X2,
            48,
        )
        .unwrap(),
    );
    let cancel_req = BatchRequest {
        photos: vec![PhotoNameInfo::from_path(&cancel_photo)],
        settings: ExportSettings {
            upscale: Some(UpscaleFactor::X2),
            ..ExportSettings::default()
        },
        naming: ExportNaming::default(),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: Some(cancelling_upscaler),
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };
    let prepared_cancel = Prepared::new(&cancel_req, &PluginSet::default()).unwrap();
    let cancel_summary = BatchRunner::new(
        Arc::new(FakeDecoder::default()),
        CpuPipeline::default(),
        prepared_cancel.settings,
        prepared_cancel.recipe,
        cancel_req.render_options,
        false,
        ExportBackend::Cpu,
        None,
        None,
        cancel_req.upscaler,
        ExportCredits::default(),
        LutStore::default(),
    )
    .run(
        prepared_cancel.sources,
        prepared_cancel.plans,
        &cancel_flag,
        &mut |_| {},
    );
    assert!(cancel_summary.cancelled);
    assert_eq!(outcomes(&cancel_summary), [&FileOutcome::Cancelled]);
    assert!(directory_cancel.files_with_extension("png").is_empty());
}

#[test]
fn virtual_copies_export_distinct_names_and_recipes() {
    let directory = TestDirectory::new();
    let photo = directory.photo("shot.arw");
    let original = rohditor_sidecar::PhotoId::original(&photo);
    let copy2 = rohditor_sidecar::PhotoId::virtual_copy(&photo, 2);

    let mut orig_recipe = EditRecipe::default();
    orig_recipe.light.exposure_ev = -1.0;
    rohditor_sidecar::save_recipe(&original, &orig_recipe).unwrap();

    let mut copy_recipe = EditRecipe::default();
    copy_recipe.light.exposure_ev = 2.0;
    rohditor_sidecar::save_recipe(&copy2, &copy_recipe).unwrap();

    let decoder = Arc::new(FakeDecoder::default());
    let request = BatchRequest {
        photos: vec![
            photo_info_for(decoder.as_ref(), &original),
            photo_info_for(decoder.as_ref(), &copy2),
        ],
        settings: ExportSettings::default(),
        naming: ExportNaming {
            template: FileNameTemplate::parse("{name}").unwrap(),
            collision: CollisionPolicy::Skip,
            ..ExportNaming::default()
        },
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    };
    let prepared = Prepared::new(&request, &PluginSet::default()).unwrap();
    let summary = BatchRunner::new(
        decoder,
        CpuPipeline::default(),
        prepared.settings,
        prepared.recipe,
        request.render_options,
        false,
        ExportBackend::Cpu,
        None,
        None,
        None,
        ExportCredits::default(),
        LutStore::default(),
    )
    .run(
        prepared.sources,
        prepared.plans,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    assert_eq!(summary.files.len(), 2);
    assert!(
        summary
            .files
            .iter()
            .all(|file| matches!(file.outcome, FileOutcome::Exported { .. })),
        "{:?}",
        summary.files
    );
    assert_eq!(
        directory.files_with_extension("png"),
        ["shot-copy-2.png", "shot.png"]
    );
    let orig_bytes = fs::read(directory.output("shot.png")).unwrap();
    let copy_bytes = fs::read(directory.output("shot-copy-2.png")).unwrap();
    assert_ne!(orig_bytes, copy_bytes, "copy renders its own recipe");
}

/// Export `photos` through [`BatchExport`] as the fixture plugin's format `id`, and return how it
/// ended. The batch is cancelled as soon as the first photo is being encoded when `cancel` is set.
fn run_plugin_format(id: &str, photos: &[PathBuf], cancel: bool) -> BatchSummary {
    let (plugins, format) = fixture_export_format(id);
    let request = plugin_format_request(format, photos);
    let batch = BatchExport::start(
        request,
        CpuPipeline::default().with_plugins(plugins),
        Arc::new(FakeDecoder::default()),
        Arc::new(|| {}),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        for event in batch.try_events() {
            match event {
                BatchEvent::Finished(summary) => return summary,
                BatchEvent::FileProgress {
                    stage: BatchStage::Encoding,
                    ..
                } if cancel => batch.cancel(),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "the batch did not end");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn plugin_format_request(format: rohditor_core::PluginFormat, photos: &[PathBuf]) -> BatchRequest {
    BatchRequest {
        photos: (photos.iter())
            .map(|photo| PhotoNameInfo::from_path(photo))
            .collect(),
        settings: ExportSettings {
            format: ExportFormat::Plugin(format),
            ..ExportSettings::default()
        },
        naming: naming(CollisionPolicy::Skip),
        render_options: RenderOptions::default(),
        ignore_recipe_demosaic: false,
        backend: ExportBackend::Cpu,
        recipe: RecipeSource::Sidecar,
        noise_cache: None,
        camera_look_cache: None,
        upscaler: None,
        credits: ExportCredits::default(),
        luts: LutStore::default(),
    }
}

#[test]
fn a_batch_exports_a_plugins_format() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let summary = run_plugin_format("dump", &photos, false);
    assert_eq!(summary.exported(), 2, "{summary:?}");
    assert_eq!(
        directory.files_with_extension("dump"),
        ["a-edited.dump", "b-edited.dump"]
    );
    let file = fs::read(directory.output("b-edited.dump")).unwrap();
    assert!(file.starts_with(b"DUMP 4x4 8 srgb "));
}

#[test]
fn a_photo_the_plugin_declines_fails_alone_and_leaves_no_file() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let summary = run_plugin_format("refuse", &photos, false);
    assert_eq!(summary.failed(), 2, "{summary:?}");
    for file in &summary.files {
        assert!(
            matches!(&file.outcome, FileOutcome::Failed { reason } if reason.contains("deliberate refusal")),
            "{file:?}"
        );
    }
    // Neither an output nor a temporary file.
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 2);
}

#[test]
fn cancelling_a_batch_interrupts_a_plugin_that_is_encoding() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw"].map(|name| directory.photo(name));
    let summary = run_plugin_format("spin", &photos, true);
    assert!(summary.cancelled);
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.files[0].outcome, FileOutcome::Cancelled);
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 2);
}

#[test]
fn cancelling_while_a_plugin_encodes_drops_the_photo_that_waits_for_it() {
    let directory = TestDirectory::new();
    let photos = ["a.arw", "b.arw", "c.arw"].map(|name| directory.photo(name));
    // Encoding with this format only ends when it is cancelled.
    let (plugins, format) = fixture_export_format("spin");
    let decoder = Arc::new(FakeDecoder::default());
    let batch = BatchExport::start(
        plugin_format_request(format, &photos),
        CpuPipeline::default().with_plugins(plugins),
        decoder.clone(),
        Arc::new(|| {}),
    )
    .unwrap();
    wait_until(|| decoder.decoded().contains(&"b.arw".to_owned()));
    batch.cancel();

    let mut events = Vec::new();
    wait_until_finished(&batch, &mut events);
    let Some(BatchEvent::Finished(summary)) = events.last() else {
        unreachable!("the wait ends on Finished");
    };
    assert!(summary.cancelled);
    assert_eq!(outcomes(summary), [&FileOutcome::Cancelled]);
    assert_eq!(summary.not_exported_after_cancel(), 3);
    assert!(
        !(events.iter()).any(|event| matches!(event, BatchEvent::FileStarted { index: 1, .. })),
        "the second photo is not reported"
    );
    assert!(!decoder.decoded().contains(&"c.arw".to_owned()));
    // Only the three photos: neither an output nor a temporary file.
    assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 3);
}

#[test]
fn a_batch_does_not_start_without_the_plugin_of_its_format() {
    let directory = TestDirectory::new();
    let (plugins, mut format) = fixture_export_format("dump");
    let photos = [directory.photo("a.arw")];
    let request = plugin_format_request(format.clone(), &photos);
    assert!(Prepared::new(&request, &plugins).is_ok());
    assert!(matches!(
        Prepared::new(&request, &PluginSet::default()),
        Err(BatchError::Settings(
            ExportError::PluginFormatUnavailable { .. }
        ))
    ));
    // Saved before an update of the plugin changed the format.
    format.extensions = vec!["old".to_owned()];
    assert!(Prepared::new(&plugin_format_request(format, &photos), &plugins).is_err());
}
