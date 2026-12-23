//! The catalog worker with edited photos, on a small synthetic RAW.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use rohditor_catalog::{Thumbnail, ThumbnailCache};
use rohditor_edit::{EditRecipe, NormalizedCropRect};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, EncodedPreviewFormat, LevelPattern,
    PhotometricInterpretation, RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
};

use super::test_directory::TestDirectory;
use super::{CatalogCoordinator, CatalogEvent, CatalogSource, ThumbnailResult};
use crate::luts::LutLibrary;
use rohditor_sidecar::save_recipe;

const WIDTH: usize = 64;
const HEIGHT: usize = 32;
const CAPTURED_AT: &str = "2026:01:02 03:04:05";

/// Gives every file the same flat gray photo, with a red camera JPEG of another size to tell
/// the two apart. Records which files had their sensor decoded.
#[derive(Default)]
struct FlatDecoder {
    decoded: Arc<Mutex<Vec<PathBuf>>>,
    /// Decodes wait while this is held.
    gate: Arc<Mutex<()>>,
    started: Arc<AtomicUsize>,
}

struct FlatSession {
    path: PathBuf,
    decoded: Arc<Mutex<Vec<PathBuf>>>,
    gate: Arc<Mutex<()>>,
    started: Arc<AtomicUsize>,
}

impl RawDecoder for FlatDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        Ok(Box::new(FlatSession {
            path: path.to_path_buf(),
            decoded: Arc::clone(&self.decoded),
            gate: Arc::clone(&self.gate),
            started: Arc::clone(&self.started),
        }))
    }
}

impl RawSession for FlatSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(info())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        drop(self.gate.lock().expect("gate"));
        self.decoded.lock().expect("log").push(self.path.clone());
        Ok(RawFrame {
            info: info(),
            row_stride: WIDTH,
            mosaic: Arc::from(vec![200_u16; WIDTH * HEIGHT]),
        })
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        let image = RgbImage::from_pixel(30, 20, Rgb([200, 0, 0]));
        let mut bytes = Vec::new();
        JpegEncoder::new(&mut bytes)
            .encode_image(&image)
            .expect("encode the camera JPEG");
        Ok(Some(EncodedPreview {
            width: 30,
            height: 20,
            color_type: "Rgb8".to_owned(),
            format: EncodedPreviewFormat::Jpeg,
            bytes: Arc::from(bytes),
            is_original_encoding: true,
        }))
    }
}

fn info() -> RawFileInfo {
    RawFileInfo {
        format: "synthetic".to_owned(),
        make: "Rohditor".to_owned(),
        model: "Flat fixture".to_owned(),
        clean_make: "Rohditor".to_owned(),
        clean_model: "Flat fixture".to_owned(),
        source_size_bytes: 0,
        source_identity: None,
        width: WIDTH,
        height: HEIGHT,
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
            values: vec![0.0],
            repeat_width: 1,
            repeat_height: 1,
            components_per_pixel: 1,
        },
        white_levels: vec![1000.0],
        as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
        xyz_to_camera: [[0.0; 3]; 4],
        color_matrices: vec![CameraColorMatrix {
            illuminant: "D65".to_owned(),
            values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
            origin: CameraMatrixOrigin::DecoderDatabase,
        }],
        orientation: Orientation::Normal,
        capture: CaptureMetadata {
            captured_at: Some(CAPTURED_AT.to_owned()),
            ..CaptureMetadata::default()
        },
        embedded_preview: None,
        embedded_lens_correction: None,
        baseline_exposure: None,
    }
}

struct Fixture {
    directory: TestDirectory,
    catalog: CatalogCoordinator,
    luts: LutLibrary,
    decoded: Arc<Mutex<Vec<PathBuf>>>,
    gate: Arc<Mutex<()>>,
    started: Arc<AtomicUsize>,
}

impl Fixture {
    fn new() -> Self {
        let directory = TestDirectory::new();
        let decoder = FlatDecoder::default();
        let (decoded, gate) = (Arc::clone(&decoder.decoded), Arc::clone(&decoder.gate));
        let started = Arc::clone(&decoder.started);
        let luts = LutLibrary::new(Some(directory.path()));
        let cache = ThumbnailCache::new(directory.path().join("thumbs"));
        let catalog = CatalogCoordinator::new_with_parts(
            crate::wake::noop(),
            Arc::new(decoder),
            Some(cache),
            luts.clone(),
        )
        .expect("start catalog coordinator");
        Self {
            directory,
            catalog,
            luts,
            decoded,
            gate,
            started,
        }
    }

    fn show(&self) {
        let folder = self.directory.path().to_path_buf();
        (self.catalog.show(CatalogSource::Folder(folder))).expect("request catalog scan");
    }

    /// Save an edit as the editor does.
    fn edit(&self, photo: &Path, recipe: &EditRecipe) {
        let id = rohditor_sidecar::PhotoId::original(photo);
        save_recipe(&id, recipe).expect("save the edit");
        (self.catalog.sidecar_saved(id)).expect("announce the edit");
    }

    /// Wait for `count` thumbnails.
    fn thumbnails(&self, count: usize) -> Vec<(PathBuf, Thumbnail)> {
        let mut thumbnails = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while thumbnails.len() < count {
            assert!(Instant::now() < deadline, "only got {}", thumbnails.len());
            for event in self.catalog.try_events() {
                if let CatalogEvent::ThumbnailReady {
                    id,
                    outcome: ThumbnailResult::Ready(thumbnail),
                    captured_at,
                    ..
                } = event
                {
                    assert_eq!(captured_at.as_deref(), Some(CAPTURED_AT));
                    thumbnails.push((id.path, thumbnail));
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        thumbnails
    }

    fn sizes(&self, count: usize) -> Vec<(u32, u32)> {
        let thumbnails = self.thumbnails(count);
        let size = |(_, thumbnail): &(_, Thumbnail)| (thumbnail.width(), thumbnail.height());
        thumbnails.iter().map(size).collect()
    }

    fn decodes(&self) -> usize {
        self.decoded.lock().expect("log").len()
    }

    /// Wait until the worker began `count` sensor decodes.
    fn wait_for_start(&self, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.started.load(Ordering::SeqCst) < count {
            assert!(Instant::now() < deadline, "no decode started");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

const CAMERA: (u32, u32) = (30, 20);
const FULL: (u32, u32) = (64, 32);

fn left_half() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.0,
        right: 0.5,
        bottom: 1.0,
    });
    recipe
}

#[test]
fn edited_photos_show_the_edit_and_others_never_decode_the_sensor() {
    let fixture = Fixture::new();
    let edited = fixture.directory.create_arw("edited.arw");
    fixture.directory.create_arw("plain.arw");
    save_recipe(&rohditor_sidecar::PhotoId::original(&edited), &left_half())
        .expect("save the edit");
    fixture.show();
    // Both camera pictures first, then the edit.
    assert_eq!(fixture.sizes(3), [CAMERA, CAMERA, (32, 32)]);
    assert_eq!(*fixture.decoded.lock().expect("log"), [edited]);
}

#[test]
fn a_saved_edit_replaces_the_thumbnail_and_undoing_it_finds_the_old_one() {
    let fixture = Fixture::new();
    let photo = fixture.directory.create_arw("a.arw");
    fixture.show();
    assert_eq!(fixture.sizes(1), [CAMERA]);
    fixture.edit(&photo, &EditRecipe::default());
    assert_eq!(fixture.sizes(1), [FULL]);
    fixture.edit(&photo, &left_half());
    assert_eq!(fixture.sizes(1), [(32, 32)]);
    assert_eq!(fixture.decodes(), 2);

    // The camera's picture does not come back in between, and nothing is rendered again.
    fixture.edit(&photo, &EditRecipe::default());
    assert_eq!(fixture.sizes(1), [FULL]);
    // An edit that cannot be seen does nothing.
    let mut denoised = EditRecipe::default();
    denoised.noise_reduction.luminance = 0.5;
    fixture.edit(&photo, &denoised);
    fixture.edit(&photo, &left_half());
    assert_eq!(fixture.sizes(1), [(32, 32)]);
    assert_eq!(fixture.decodes(), 2);
}

#[test]
fn a_thumbnail_follows_its_lut_being_installed_and_removed() {
    let fixture = Fixture::new();
    let photo = fixture.directory.create_arw("a.arw");
    let other = fixture.directory.create_arw("b.arw");
    let file = fixture.directory.path().join("Red.cube");
    let cube = format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8));
    std::fs::write(&file, cube).expect("write the LUT");
    fixture.show();
    fixture.thumbnails(2);

    // Edited where the LUT was installed.
    let elsewhere = tempfile::tempdir().expect("folder");
    let lut = LutLibrary::new(Some(elsewhere.path())).import(std::slice::from_ref(&file));
    let recipe = EditRecipe {
        lut: Some(lut[0].as_ref().expect("a valid LUT").look()),
        ..EditRecipe::default()
    };
    fixture.edit(&photo, &recipe);
    fixture.edit(&other, &left_half());
    let without = fixture.thumbnails(2);

    let installed = fixture.luts.import(&[file]);
    let installed = installed[0].as_ref().expect("a valid LUT");
    fixture.catalog.luts_changed().expect("announce the LUT");
    let with = fixture.thumbnails(1);
    assert_eq!(with[0].0, photo, "the other photo has no LUT");
    let before = without.iter().find(|(path, _)| *path == photo);
    assert_ne!(before, Some(&with[0]));
    assert_eq!(fixture.decodes(), 3);

    (fixture.luts.remove(&installed.content_hash)).expect("remove the LUT");
    fixture
        .catalog
        .luts_changed()
        .expect("announce the removal");
    assert_eq!(before, Some(&fixture.thumbnails(1)[0]));
    assert_eq!(fixture.decodes(), 3, "from the cache");
}

#[test]
fn a_lut_installed_during_a_render_does_not_spoil_the_cache() {
    let fixture = Fixture::new();
    let photo = fixture.directory.create_arw("a.arw");
    let file = fixture.directory.path().join("Red.cube");
    let cube = format!("LUT_3D_SIZE 2\n{}", "1 0 0\n".repeat(8));
    std::fs::write(&file, cube).expect("write the LUT");
    let elsewhere = tempfile::tempdir().expect("folder");
    let lut = LutLibrary::new(Some(elsewhere.path())).import(std::slice::from_ref(&file));
    let look = lut[0].as_ref().expect("a valid LUT").look();
    fixture.show();
    fixture.thumbnails(1);

    let gate = fixture.gate.lock().expect("gate");
    let recipe = EditRecipe {
        lut: Some(look.clone()),
        ..EditRecipe::default()
    };
    fixture.edit(&photo, &recipe);
    fixture.wait_for_start(1);
    fixture.luts.import(&[file]);
    drop(gate);
    let with = fixture.thumbnails(1);

    (fixture.luts.remove(&look.content_hash)).expect("remove the LUT");
    fixture
        .catalog
        .luts_changed()
        .expect("announce the removal");
    assert_ne!(fixture.thumbnails(1), with, "made without the LUT");
    assert_eq!(fixture.decodes(), 2);
}

#[test]
fn a_batch_renders_the_photos_on_screen_first() {
    let fixture = Fixture::new();
    let photos =
        ["a.arw", "b.arw", "c.arw", "d.arw"].map(|name| fixture.directory.create_arw(name));
    fixture.show();
    fixture.thumbnails(4);
    fixture.catalog.set_paused(true);
    for photo in &photos {
        fixture.edit(photo, &left_half());
    }
    fixture
        .catalog
        .set_visible(HashSet::from([rohditor_sidecar::PhotoId::original(
            &photos[2],
        )]));
    fixture.catalog.set_paused(false);
    fixture.thumbnails(4);
    let [a, b, c, d] = photos;
    assert_eq!(*fixture.decoded.lock().expect("log"), [c, a, b, d]);
}

#[test]
fn pausing_stops_a_running_render_and_resuming_starts_it_over() {
    let fixture = Fixture::new();
    let photo = fixture.directory.create_arw("a.arw");
    fixture.show();
    fixture.thumbnails(1);
    let gate = fixture.gate.lock().expect("gate");
    fixture.edit(&photo, &left_half());
    fixture.wait_for_start(1);
    fixture.catalog.set_paused(true);
    drop(gate);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(fixture.catalog.try_events().count(), 0);
    assert_eq!(fixture.decodes(), 1);

    fixture.catalog.set_paused(false);
    assert_eq!(fixture.sizes(1), [(32, 32)]);
    assert_eq!(fixture.decodes(), 2);
}
