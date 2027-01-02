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
use rohditor_edit::{DemosaicMethod, EditRecipe};
use rohditor_lut::shared_lut_path;
use rohditor_raw::{RawDecoder, RawError, RawFrame, RawSession, SourceIdentity};
use rohditor_sidecar::marks::PickFlag;
use rohditor_sidecar::{PhotoId, create_copy, save_recipe, update_marks};
use rohditor_smartpreview::{FORMAT_VERSION, read_smart_preview_metadata, smart_preview_path};

use super::{
    FolderEvent, FolderRun, FolderSummary, SmartPreviewWriter, SmartPreviews, outdated_in,
};
use crate::coordinator::test_support::{
    PathDecoder, flat_neural, flat_neural_of, named_model, sized_frame,
};
use crate::coordinator::{RenderCoordinator, WorkerEvent};
use crate::document::PreviewTicket;
use crate::luts::LutLibrary;
use crate::models::DemosaicModels;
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
        None.into(),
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
fn a_smart_preview_follows_the_method_of_the_edit() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let file = smart_preview_path(&raw_file).expect("path");
    let mut previews = previews();
    let write = |previews: &SmartPreviews| {
        let frame = Some(Arc::new(frame()));
        previews
            .write(&raw_file, frame, &CancellationToken::new())
            .expect("write");
        assert!(previews.is_current(&raw_file).expect("readable edit"));
        read_smart_preview_metadata(&file)
            .expect("metadata")
            .demosaic
    };
    let save = |method| {
        let recipe = EditRecipe {
            demosaic: Some(method),
            ..EditRecipe::default()
        };
        save_recipe(&PhotoId::original(&raw_file), &recipe).expect("save");
    };
    assert_eq!(write(&previews), "rcd");
    save(DemosaicMethod::MalvarHeCutler);
    assert!(!previews.is_current(&raw_file).expect("readable edit"));
    assert_eq!(write(&previews), "mhc");

    // Without a model the file names what really ran, and is not written again until there is one.
    save(DemosaicMethod::Neural);
    assert!(!previews.is_current(&raw_file).expect("readable edit"));
    assert_eq!(write(&previews), "amaze");
    previews.pipeline = CpuPipeline::default().with_neural(flat_neural());
    assert!(!previews.is_current(&raw_file).expect("readable edit"));
    assert!(write(&previews).starts_with("neural"));
}

#[test]
fn a_smart_preview_is_of_the_model_the_edit_names() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let (active, named) = (flat_neural_of(0.25), flat_neural_of(0.5));
    let models = DemosaicModels::new(true);
    models.set_all(vec![active.clone().into(), named.clone().into()]);
    let with = |models: &DemosaicModels| SmartPreviews {
        pipeline: CpuPipeline::default().with_neural_models(models.current()),
        ..previews()
    };
    let current = |previews: &SmartPreviews| previews.is_current(&raw_file).expect("readable");
    let save = |method| {
        let recipe = EditRecipe {
            demosaic: Some(method),
            ..EditRecipe::default()
        };
        save_recipe(&PhotoId::original(&raw_file), &recipe).expect("save");
    };
    let write = |previews: &SmartPreviews| {
        let frame = Some(Arc::new(frame()));
        (previews.write(&raw_file, frame, &CancellationToken::new())).expect("write");
    };

    // An edit that names no model has the file it had when there was only one.
    let mut single = previews();
    single.pipeline = CpuPipeline::default().with_neural(active);
    save(DemosaicMethod::Neural);
    write(&single);
    assert!(current(&with(&models)));

    save(named_model(&named));
    assert!(!current(&with(&models)));
    write(&with(&models));
    // Another active model leaves this file as it is; without the named one, AMaZE takes over.
    models.set_all(vec![named.into()]);
    assert!(current(&with(&models)));
    models.set_all(vec![flat_neural_of(0.25).into()]);
    assert!(!current(&with(&models)));
}

#[test]
fn the_writer_follows_the_neural_model_that_is_active() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let recipe = EditRecipe {
        demosaic: Some(DemosaicMethod::Neural),
        ..EditRecipe::default()
    };
    save_recipe(&PhotoId::original(&raw_file), &recipe).expect("save");
    let demosaic_models = DemosaicModels::new(true);
    let writer = SmartPreviewWriter::start_with(
        Arc::new(PathDecoder::default()),
        None,
        LutLibrary::default(),
        demosaic_models.clone(),
        CpuPipeline::default,
    )
    .expect("start writer");
    let open = Arc::new(frame());
    let models = [None, Some(flat_neural_of(0.25)), Some(flat_neural_of(0.5))];
    for model in models {
        demosaic_models.set(model.clone().map(Into::into));
        writer.refresh(raw_file.clone(), Some(&open), options(), true);
        let mut current = previews();
        if let Some(model) = model {
            current.pipeline = CpuPipeline::default().with_neural(model);
        }
        let deadline = Instant::now() + TIMEOUT;
        while !current.is_current(&raw_file).expect("readable edit") {
            assert!(Instant::now() < deadline, "not written with this model");
            thread::sleep(Duration::from_millis(5));
        }
    }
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
    let writer = SmartPreviewWriter::start_with(
        decoder,
        None,
        luts.clone(),
        None.into(),
        CpuPipeline::default,
    )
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
            rohditor_core::PluginSet::default(),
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

/// Write a current smart preview of `raw_file`, and the RAW file that has to be there.
fn write_current(raw_file: &Path) -> PathBuf {
    std::fs::write(raw_file, "RAW").expect("write the RAW");
    let frame = Some(Arc::new(frame()));
    (previews().write(raw_file, frame, &CancellationToken::new())).expect("write");
    smart_preview_path(raw_file).expect("path")
}

/// Save an edit that the smart preview of `raw_file` was not developed with.
fn make_outdated(raw_file: &Path) {
    let mut recipe = EditRecipe::default();
    recipe.noise_reduction.luminance = 0.5;
    save_recipe(&PhotoId::original(raw_file), &recipe).expect("save");
}

/// Write `version` as the format version in the header of `smart_preview`, after its magic.
fn set_format_version(smart_preview: &Path, version: u32) {
    let mut bytes = std::fs::read(smart_preview).expect("read");
    let current = FORMAT_VERSION.to_le_bytes();
    let position = (bytes.windows(4).position(|window| window == current)).expect("a version");
    bytes[position..position + 4].copy_from_slice(&version.to_le_bytes());
    std::fs::write(smart_preview, bytes).expect("write");
}

#[test]
fn a_folder_lists_the_smart_previews_the_phone_cannot_use() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let photo = |name: &str| folder.path().join(name);
    write_current(&photo("current.ARW"));
    write_current(&photo("edited.ARW"));
    make_outdated(&photo("edited.ARW"));
    set_format_version(&write_current(&photo("old.ARW")), FORMAT_VERSION - 1);
    set_format_version(&write_current(&photo("new.ARW")), FORMAT_VERSION + 1);
    std::fs::write(write_current(&photo("damaged.ARW")), "damaged").expect("damage");
    write_current(&photo("gone.ARW"));
    make_outdated(&photo("gone.ARW"));
    std::fs::remove_file(photo("gone.ARW")).expect("remove the RAW");
    write_current(&photo("unreadable.ARW"));
    std::fs::write(photo("unreadable.ARW.rohdit"), "damaged").expect("damage");
    std::fs::write(photo("without.ARW"), "RAW").expect("write the RAW");

    let outdated = outdated_in(folder.path()).expect("list");
    assert_eq!(
        outdated,
        ["damaged.ARW", "edited.ARW", "old.ARW"].map(photo)
    );

    // The phone does not know the editor's settings, so they make nothing out of date.
    let mut other = previews();
    other.automatic_noise_reduction = false;
    assert!(!other.is_current(&photo("current.ARW")).expect("no edit"));
}

#[test]
fn a_folder_is_renewed_after_the_photos_the_user_opens() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let photo = |name: &str| folder.path().join(name);
    for name in ["a.ARW", "b.ARW"] {
        write_current(&photo(name));
        make_outdated(&photo(name));
    }
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    let started = || starts.recv_timeout(TIMEOUT).expect("a job started");

    writer.renew_outdated(folder.path().to_owned(), options(), true);
    assert_eq!(started(), photo("a.ARW"));
    // Showing the folder again does not add its photos twice.
    writer.renew_outdated(folder.path().to_owned(), options(), true);
    writer.refresh(photo("opened.ARW"), None, options(), true);
    for _ in 0..3 {
        release.send(()).expect("release a job");
    }
    assert_eq!(started(), photo("opened.ARW"));
    assert_eq!(started(), photo("b.ARW"));
    wait_until_current(&photo("b.ARW"));
    assert!(outdated_in(folder.path()).expect("list").is_empty());
    assert!(starts.try_recv().is_err(), "each photo is developed once");
}

#[test]
fn cancelling_stops_the_renewal_of_a_folder() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let photo = |name: &str| folder.path().join(name);
    for name in ["a.ARW", "b.ARW"] {
        write_current(&photo(name));
        make_outdated(&photo(name));
    }
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    writer.renew_outdated(folder.path().to_owned(), options(), true);
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("a.ARW")));
    writer.cancel_all();
    writer.refresh(photo("c.ARW"), None, options(), true);
    for _ in 0..2 {
        release.send(()).expect("release a job");
    }
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("c.ARW")));
    wait_until_current(&photo("c.ARW"));
    assert!(starts.try_recv().is_err());
    let outdated = outdated_in(folder.path()).expect("list");
    assert_eq!(outdated, ["a.ARW", "b.ARW"].map(photo));
}

#[test]
fn the_folder_shown_last_is_renewed_first() {
    let scratch = tempfile::tempdir().expect("scratch folder");
    let [earlier, later] = ["earlier", "later"].map(|name| scratch.path().join(name));
    for folder in [&earlier, &later] {
        std::fs::create_dir(folder).expect("photo folder");
        for name in ["a.ARW", "b.ARW"] {
            write_current(&folder.join(name));
            make_outdated(&folder.join(name));
        }
    }
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    let started = || starts.recv_timeout(TIMEOUT).expect("a job started");

    writer.renew_outdated(earlier.clone(), options(), true);
    assert_eq!(started(), earlier.join("a.ARW"));
    writer.renew_outdated(later.clone(), options(), true);
    for _ in 0..4 {
        release.send(()).expect("release a job");
    }
    let rest = [started(), started(), started()];
    let expected = [
        later.join("a.ARW"),
        later.join("b.ARW"),
        earlier.join("b.ARW"),
    ];
    assert_eq!(rest, expected);
}

/// Wait for the end of `run`. Returns the progress reported on the way too.
fn finish(run: &FolderRun) -> (Vec<(usize, usize)>, Result<FolderSummary, String>) {
    let mut progress = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    loop {
        for event in run.try_events() {
            match event {
                FolderEvent::Progress { done, total } => progress.push((done, total)),
                FolderEvent::Finished(result) => return (progress, result),
            }
        }
        assert!(Instant::now() < deadline, "the run did not end");
        thread::sleep(Duration::from_millis(5));
    }
}

fn has_smart_preview(raw_file: &Path) -> bool {
    smart_preview_path(raw_file).expect("path").exists()
}

/// Empty RAW files `names` below `folder`, whose subfolders are made too.
fn write_raws<const N: usize>(folder: &Path, names: [&str; N]) -> [PathBuf; N] {
    names.map(|name| {
        let raw_file = folder.join(name);
        std::fs::create_dir_all(raw_file.parent().expect("a folder")).expect("photo folder");
        std::fs::write(&raw_file, "RAW").expect("write the RAW");
        raw_file
    })
}

#[test]
fn a_folder_is_written_with_its_subfolders_but_without_rejected_photos() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let names = [
        "a.ARW",
        "rejected.ARW",
        "damaged.ARW",
        "day 2/b.ARW",
        "day 10/night/c.ARW",
    ];
    let photos = write_raws(folder.path(), names);
    let [a, rejected, damaged, b, c] = &photos;
    let old = write_current(rejected);
    make_outdated(rejected);
    let kept = std::fs::read(&old).expect("read");
    update_marks(&PhotoId::original(rejected), |mut marks| {
        marks.flag = PickFlag::Rejected;
        marks
    })
    .expect("reject");

    let mut decoder = PathDecoder::default();
    for photo in [a, rejected, b, c] {
        decoder = decoder.with(photo.to_str().expect("UTF-8 path"), frame());
    }
    let writer = writer(decoder);
    let run = |writer: &SmartPreviewWriter| {
        let folder = folder.path().to_owned();
        finish(&writer.write_folder(folder, options(), true, crate::wake::noop()))
    };
    let (progress, summary) = run(&writer);
    let summary = summary.expect("the folder can be read");
    assert_eq!(progress, [(0, 5), (1, 5), (2, 5), (3, 5), (4, 5), (5, 5)]);
    assert_eq!((summary.written, summary.up_to_date), (3, 0));
    assert_eq!((summary.rejected, summary.failed.len()), (1, 1));
    assert_eq!(&summary.failed[0].0, damaged);
    assert!(!summary.cancelled);
    assert!([a, b, c].into_iter().all(|photo| has_smart_preview(photo)));
    assert_eq!(std::fs::read(&old).expect("read"), kept);

    // Nothing is written twice.
    let (_, again) = run(&writer);
    let again = again.expect("the folder can be read");
    assert_eq!((again.written, again.up_to_date), (0, 3));

    let gone = folder.path().join("gone");
    let run = writer.write_folder(gone, options(), true, crate::wake::noop());
    assert!(finish(&run).1.is_err());
}

#[test]
fn opened_photos_go_before_the_rest_of_a_folder_and_a_cancelled_one_can_go_on() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let trip = folder.path().join("trip");
    let [a, b, c] = write_raws(&trip, ["a.ARW", "b.ARW", "c.ARW"]);
    let opened = folder.path().join("opened.ARW");
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    let started = || starts.recv_timeout(TIMEOUT).expect("a job started");
    let go_on = || release.send(()).expect("release a job");

    let run = writer.write_folder(trip.clone(), options(), true, crate::wake::noop());
    assert_eq!(started(), a);
    // Turning the setting off must not stop it.
    writer.cancel_all();
    writer.refresh(opened.clone(), None, options(), true);
    go_on();
    assert_eq!(started(), opened);
    go_on();
    assert_eq!(started(), b);
    run.cancel();
    go_on();
    let (_, summary) = finish(&run);
    let summary = summary.expect("the folder can be read");
    assert!(summary.cancelled);
    assert_eq!((summary.done(), summary.total), (1, 3));
    assert!(has_smart_preview(&a) && !has_smart_preview(&b));

    let run = writer.write_folder(trip, options(), true, crate::wake::noop());
    assert_eq!(started(), b);
    go_on();
    assert_eq!(started(), c);
    go_on();
    let summary = finish(&run).1.expect("the folder can be read");
    assert_eq!((summary.written, summary.up_to_date), (2, 1));
    assert!(!summary.cancelled);
}

#[test]
fn a_folder_cancelled_before_its_photos_are_found_counts_as_cancelled() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let trip = folder.path().join("trip");
    let [photo] = write_raws(&trip, ["day/a.ARW"]);
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    writer.refresh(folder.path().join("opened.ARW"), None, options(), true);
    starts.recv_timeout(TIMEOUT).expect("a job started");

    let run = writer.write_folder(trip, options(), true, crate::wake::noop());
    run.cancel();
    release.send(()).expect("release the job");
    let summary = finish(&run).1.expect("the folder can be read");
    assert!(summary.cancelled);
    assert!(!has_smart_preview(&photo));
}

#[test]
fn shutting_down_stops_a_folder() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let [a, _] = write_raws(folder.path(), ["a.ARW", "b.ARW"]);
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    let path = folder.path().to_owned();
    let _run = writer.write_folder(path, options(), true, crate::wake::noop());
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(a.clone()));
    writer.shut_down();
    release.send(()).expect("release the job");
    // The decoder goes away with the worker.
    assert!(starts.recv_timeout(TIMEOUT).is_err());
    assert!(!has_smart_preview(&a));
}
