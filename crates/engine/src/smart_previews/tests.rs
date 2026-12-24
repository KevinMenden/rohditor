use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{
    CancellationToken, CpuPipeline, NoiseProfile, OutputPolicy, PreviewOptions, RenderOptions,
    unedited_recipe, upstream_hash,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_lut::shared_lut_path;
use rohditor_raw::{RawDecoder, RawError, RawFrame, RawSession, SourceIdentity};
use rohditor_sidecar::{PhotoId, create_copy, save_recipe};
use rohditor_smartpreview::{read_smart_preview_metadata, smart_preview_path};

use super::{SmartPreviewWriter, SmartPreviews};
use crate::coordinator::test_support::{PathDecoder, sized_frame};
use crate::coordinator::{RenderCoordinator, WorkerEvent};
use crate::document::PreviewTicket;
use crate::luts::LutLibrary;
use crate::noise_cache::NoiseCache;

const DEMOSAIC: DemosaicAlgorithm = DemosaicAlgorithm::Rcd;
const TIMEOUT: Duration = Duration::from_secs(30);

fn frame() -> RawFrame {
    sized_frame(32, 24)
}

fn writer(decoder: impl RawDecoder + 'static) -> SmartPreviewWriter {
    SmartPreviewWriter::start_with(
        Arc::new(decoder),
        None,
        LutLibrary::default(),
        CpuPipeline::default,
    )
    .expect("start writer")
}

/// Not the default output, which must not matter for finding a photo in the noise cache.
fn options() -> RenderOptions {
    RenderOptions {
        demosaic: DEMOSAIC,
        output_policy: OutputPolicy::ChromaCompressToSrgb,
        ..RenderOptions::default()
    }
}

fn previews() -> SmartPreviews {
    SmartPreviews {
        pipeline: CpuPipeline::default(),
        decoder: Arc::new(PathDecoder::default()),
        render_options: options(),
        automatic_noise_reduction: true,
        noise_cache: None,
        luts: LutLibrary::default(),
    }
}

fn wait_until_current(raw_file: &Path) {
    let deadline = Instant::now() + TIMEOUT;
    while !previews().is_current(raw_file).expect("readable edit") {
        assert!(Instant::now() < deadline, "no smart preview was written");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Reports each decode and holds it until the test lets it go on.
struct GatedDecoder {
    started: Sender<PathBuf>,
    release: Mutex<Receiver<()>>,
}

fn gated_decoder() -> (GatedDecoder, Receiver<PathBuf>, Sender<()>) {
    let (started, starts) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let decoder = GatedDecoder {
        started,
        release: Mutex::new(released),
    };
    (decoder, starts, release)
}

impl RawDecoder for GatedDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let _ = self.started.send(path.to_owned());
        let _ = self.release.lock().expect("gate").recv();
        let name = path.to_str().expect("UTF-8 path");
        PathDecoder::default().with(name, frame()).open(path)
    }
}

#[test]
fn an_edit_that_changes_the_pixels_before_the_smart_preview_rewrites_it() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let file = smart_preview_path(&raw_file).expect("path");
    let open = Arc::new(frame());
    // The open photo is not decoded again: this decoder knows no photo.
    let writer = writer(PathDecoder::default());

    writer.refresh(raw_file.clone(), Some(&open), options(), true);
    wait_until_current(&raw_file);
    let first = read_smart_preview_metadata(&file).expect("metadata");
    // The phone compares an unedited photo with this recipe.
    let unedited = unedited_recipe(first.starting_chroma);
    assert_eq!(
        first.upstream_hash,
        upstream_hash(&unedited, &first.demosaic)
    );

    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = 1.0;
    save_recipe(&PhotoId::original(&raw_file), &recipe).expect("save");
    assert!(previews().is_current(&raw_file).expect("readable edit"));

    recipe.noise_reduction.luminance = 0.5;
    save_recipe(&PhotoId::original(&raw_file), &recipe).expect("save");
    assert!(!previews().is_current(&raw_file).expect("readable edit"));
    writer.refresh(raw_file.clone(), Some(&open), options(), true);
    wait_until_current(&raw_file);
    let second = read_smart_preview_metadata(&file).expect("metadata");
    assert_ne!(first.upstream_hash, second.upstream_hash);
}

#[test]
fn the_luts_of_a_photo_and_its_virtual_copies_are_copied_beside_it() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let (config, photos) = (folder.path().join("config"), folder.path().join("photos"));
    std::fs::create_dir(&photos).expect("photo folder");
    let luts = LutLibrary::new(Some(&config));
    let import = |name: &str, red: &str| {
        let path = folder.path().join(name);
        let cube = format!("LUT_3D_SIZE 2\n{}", format!("{red} 0 0\n").repeat(8));
        std::fs::write(&path, cube).expect("write");
        luts.import(&[path]).remove(0).expect("import")
    };
    let (film, warm) = (import("Film.cube", "0.1"), import("Warm.cube", "0.2"));
    let unused = import("Unused.cube", "0.3");
    let mut gone = unused.look();
    gone.content_hash = "0".repeat(64);

    let raw_file = photos.join("a.ARW");
    let photo = PhotoId::original(&raw_file);
    let save = |id: &PhotoId, lut| {
        let recipe = EditRecipe {
            lut: Some(lut),
            ..EditRecipe::default()
        };
        save_recipe(id, &recipe).expect("save");
    };
    let mut off = unused.look();
    off.amount = 0.0;
    save(&photo, film.look());
    for lut in [warm.look(), gone, off] {
        save(&create_copy(&photo).expect("copy"), lut);
    }

    let open = Arc::new(frame());
    let decoder = Arc::new(PathDecoder::default());
    let writer = SmartPreviewWriter::start_with(decoder, None, luts.clone(), CpuPipeline::default)
        .expect("start writer");
    let shared = shared_lut_path(&photos, &film.content_hash);
    // The second time it repairs a damaged copy.
    for _ in 0..2 {
        writer.refresh(raw_file.clone(), Some(&open), options(), true);
        let deadline = Instant::now() + TIMEOUT;
        while std::fs::read(&shared).ok() != std::fs::read(&film.path).ok() {
            assert!(Instant::now() < deadline, "the LUT was not copied");
            thread::sleep(Duration::from_millis(5));
        }
        wait_until_current(&raw_file);
        std::fs::write(&shared, "damaged").expect("damage");
    }
    let mut copied: Vec<_> = (std::fs::read_dir(&photos).expect("list"))
        .map(|entry| entry.expect("entry").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "rohlut")
        })
        .collect();
    copied.sort();
    let mut expected = [shared, shared_lut_path(&photos, &warm.content_hash)];
    expected.sort();
    assert_eq!(copied, expected);

    // One that cannot be replaced does not hold back the others.
    let [first, second] = [&film, &warm].map(|lut| shared_lut_path(&photos, &lut.content_hash));
    for file in [&first, &second] {
        std::fs::remove_file(file).expect("remove");
    }
    std::fs::create_dir(&first).expect("block");
    let previews = SmartPreviews { luts, ..previews() };
    let error = previews.share_luts(&raw_file).expect_err("blocked");
    assert!(error.to_string().contains("\"Film\""), "{error}");
    assert!(second.exists());
}

#[test]
fn an_unedited_photo_is_developed_with_its_automatic_noise_reduction() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let id = PhotoId::original(&raw_file);
    let mut photo = frame();
    photo.info.source_identity = Some(SourceIdentity {
        size_bytes: 4,
        modified_unix_nanos: Some(1),
        filesystem_device: Some(1),
        filesystem_inode: Some(1),
    });
    // The frame is too small to profile, so its noise comes from the cache.
    let cache = NoiseCache::new(folder.path().join("noise"));
    let noisy = NoiseProfile {
        a: 2.2e-4,
        b: 0.0,
        bins: 16,
        confident: true,
    };
    (cache.entry(&raw_file, &photo.info, options()))
        .expect("identity is known")
        .store(Some(&noisy));
    let photo = Arc::new(photo);
    let mut previews = previews();
    previews.noise_cache = Some(cache);
    let write = |previews: &SmartPreviews| {
        assert!(!previews.is_current(&raw_file).expect("readable edit"));
        let frame = Some(Arc::clone(&photo));
        (previews.write(&raw_file, frame, &CancellationToken::new())).expect("write");
        assert!(previews.is_current(&raw_file).expect("readable edit"));
        let file = smart_preview_path(&raw_file).expect("path");
        read_smart_preview_metadata(&file).expect("metadata")
    };

    let chroma = write(&previews).starting_chroma;
    assert!(chroma > Some(0.0));

    // The setting changes.
    previews.automatic_noise_reduction = false;
    assert_eq!(write(&previews).starting_chroma, None);
    previews.automatic_noise_reduction = true;
    assert_eq!(write(&previews).starting_chroma, chroma);

    // The first edit on the phone starts from it, so the file still fits.
    let mut recipe = unedited_recipe(chroma);
    recipe.light.exposure_ev = 1.0;
    save_recipe(&id, &recipe).expect("save");
    assert!(previews.is_current(&raw_file).expect("readable edit"));
    recipe.noise_reduction.chroma = 0.0;
    save_recipe(&id, &recipe).expect("save");
    assert_eq!(write(&previews).starting_chroma, None);
}

#[test]
fn a_preview_does_not_wait_for_a_smart_preview() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    writer.refresh(raw_file.clone(), None, options(), true);
    starts.recv_timeout(TIMEOUT).expect("the job started");

    // The job is held, so this preview can only arrive if it does not wait for it.
    let coordinator = RenderCoordinator::new(crate::wake::noop()).expect("coordinator");
    let ticket = PreviewTicket::edited(1, 1, 1);
    coordinator
        .preview(
            ticket,
            Arc::new(frame()),
            EditRecipe::default(),
            PreviewOptions::default(),
        )
        .expect("queue preview");
    let deadline = Instant::now() + TIMEOUT;
    while !coordinator.try_events().any(
        |event| matches!(event, WorkerEvent::PreviewReady { ticket: ready, .. } if ready == ticket),
    ) {
        assert!(Instant::now() < deadline, "the preview waited");
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!previews().is_current(&raw_file).expect("readable edit"));

    release.send(()).expect("release the job");
    wait_until_current(&raw_file);
}

#[test]
fn waiting_photos_are_checked_once_and_cancelling_drops_them() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let photo = |name: &str| folder.path().join(name);
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    writer.refresh(photo("a.ARW"), None, options(), true);
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("a.ARW")));

    writer.refresh(photo("b.ARW"), None, options(), true);
    writer.cancel_all();
    for name in ["c.ARW", "d.ARW", "c.ARW"] {
        writer.refresh(photo(name), None, options(), true);
    }
    for _ in 0..3 {
        release.send(()).expect("release a job");
    }
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("d.ARW")));
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("c.ARW")));
    wait_until_current(&photo("c.ARW"));
    assert!(starts.try_recv().is_err(), "each photo is decoded once");
    for cancelled in ["a.ARW", "b.ARW"] {
        let file = smart_preview_path(&photo(cancelled)).expect("path");
        assert!(!file.exists(), "{cancelled} was cancelled");
    }
}
