use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{CpuPipeline, PreviewOptions, default_recipe, upstream_hash};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::{RawDecoder, RawError, RawFrame, RawSession};
use rohditor_sidecar::{PhotoId, save_recipe};
use rohditor_smartpreview::{read_smart_preview_metadata, smart_preview_path};

use super::{SmartPreviewWriter, SmartPreviews};
use crate::coordinator::test_support::{PathDecoder, sized_frame};
use crate::coordinator::{RenderCoordinator, WorkerEvent};
use crate::document::PreviewTicket;

const DEMOSAIC: DemosaicAlgorithm = DemosaicAlgorithm::Rcd;
const TIMEOUT: Duration = Duration::from_secs(30);

fn frame() -> RawFrame {
    sized_frame(32, 24)
}

fn writer(decoder: impl RawDecoder + 'static) -> SmartPreviewWriter {
    SmartPreviewWriter::start_with(Arc::new(decoder), CpuPipeline::default).expect("start writer")
}

fn previews() -> SmartPreviews {
    SmartPreviews {
        pipeline: CpuPipeline::default(),
        decoder: Arc::new(PathDecoder::default()),
        demosaic: DEMOSAIC,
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

    writer.refresh(raw_file.clone(), Some(&open), DEMOSAIC);
    wait_until_current(&raw_file);
    let first = read_smart_preview_metadata(&file).expect("metadata");
    // The phone compares an unedited photo with this recipe.
    let unedited = default_recipe(None);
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
    writer.refresh(raw_file.clone(), Some(&open), DEMOSAIC);
    wait_until_current(&raw_file);
    let second = read_smart_preview_metadata(&file).expect("metadata");
    assert_ne!(first.upstream_hash, second.upstream_hash);
}

#[test]
fn a_preview_does_not_wait_for_a_smart_preview() {
    let folder = tempfile::tempdir().expect("scratch folder");
    let raw_file = folder.path().join("a.ARW");
    let (decoder, starts, release) = gated_decoder();
    let writer = writer(decoder);
    writer.refresh(raw_file.clone(), None, DEMOSAIC);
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
    writer.refresh(photo("a.ARW"), None, DEMOSAIC);
    assert_eq!(starts.recv_timeout(TIMEOUT), Ok(photo("a.ARW")));

    writer.refresh(photo("b.ARW"), None, DEMOSAIC);
    writer.cancel_all();
    for name in ["c.ARW", "d.ARW", "c.ARW"] {
        writer.refresh(photo(name), None, DEMOSAIC);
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
