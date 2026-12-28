use std::path::PathBuf;

use rohditor_core::{CameraLook, NoiseProfile, default_recipe};
use rohditor_edit::{CameraProfileSelection, CameraTone};
use rohditor_look::ToneFit;

use super::*;
use crate::camera_look_cache::CameraLookCache;
use crate::coordinator::fake_frame;
use crate::noise_cache::NoiseCache;

fn document() -> OpenDocument {
    OpenDocument::opening(3, PathBuf::from("fixture.arw"), default_recipe(None), None)
}

#[test]
fn a_failure_of_a_superseded_preview_is_dropped() {
    let mut document = document();
    let stale = Some(document.edits.revision() + 1);
    document.preview.status = Some((document.edits.revision(), "rendering".to_owned()));
    document.job_failed(JobKind::Preview, stale, None, "late".to_owned());
    assert!(document.error.is_none());
    assert!(document.preview.status.is_some());
    document.job_failed(
        JobKind::Preview,
        Some(document.edits.revision()),
        None,
        "current".to_owned(),
    );
    assert_eq!(document.error.as_deref(), Some("current"));
    assert!(document.preview.status.is_none());
}

#[test]
fn a_failed_open_always_reports_and_clears_the_status() {
    let mut document = document();
    assert!(document.open_status.is_some());
    document.job_failed(JobKind::Open, None, None, "unreadable".to_owned());
    assert!(document.open_status.is_none());
    assert_eq!(document.error.as_deref(), Some("unreadable"));
}

#[test]
fn only_the_tracked_export_settles_the_document() {
    let mut document = document();
    document.export_started(ExportActivity {
        id: 5,
        recipe_revision: 0,
        detail: String::new(),
    });
    document.job_progress(JobKind::Export, None, None, Some(4), "other".to_owned());
    assert!(
        document
            .export_status
            .as_ref()
            .is_some_and(|job| job.detail.is_empty())
    );
    document.job_progress(JobKind::Export, None, None, Some(5), "encoding".to_owned());
    assert!(
        document
            .export_status
            .as_ref()
            .is_some_and(|job| job.detail == "encoding")
    );
    document.job_failed(JobKind::Export, None, Some(4), "other".to_owned());
    assert!(document.export_status.is_some() && document.error.is_none());
    document.job_failed(JobKind::Export, None, Some(5), "disk full".to_owned());
    assert!(document.export_status.is_none());
    assert_eq!(document.error.as_deref(), Some("disk full"));
}

#[test]
fn a_stopped_worker_clears_every_running_job() {
    let mut document = document();
    document.preview.status = Some((0, "rendering".to_owned()));
    document.export_started(ExportActivity {
        id: 1,
        recipe_revision: 0,
        detail: String::new(),
    });
    document.worker_stopped("gone".to_owned());
    assert!(document.open_status.is_none());
    assert!(document.preview.status.is_none());
    assert!(document.export_status.is_none());
    assert_eq!(document.error.as_deref(), Some("gone"));
}

/// A new photo with default noise reduction, before its frame arrives, and a coordinator that
/// keeps noise estimates and camera looks in `folder`.
fn opening(folder: &Path) -> (RenderCoordinator, OpenDocument) {
    let mut coordinator = RenderCoordinator::new(crate::wake::noop()).expect("worker starts");
    coordinator.use_noise_cache(NoiseCache::new(folder.join("noise")));
    coordinator.use_camera_look_cache(CameraLookCache::new(folder.join("looks")));
    let mut document = document();
    document.mark_new_photo(true);
    (coordinator, document)
}

/// The worker's tiny frame with a file identity, so that what is measured on it is stored.
fn identified_frame() -> Arc<RawFrame> {
    let mut frame = fake_frame();
    frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
        size_bytes: 4,
        modified_unix_nanos: Some(1),
        filesystem_device: Some(1),
        filesystem_inode: Some(1),
    });
    Arc::new(frame)
}

fn raw_ready(document_id: u64) -> WorkerEvent {
    WorkerEvent::RawReady {
        document_id,
        frame: identified_frame(),
    }
}

fn apply(
    document: &mut OpenDocument,
    coordinator: &RenderCoordinator,
    event: WorkerEvent,
) -> DocumentEvent {
    document.worker_event(event, coordinator, RenderOptions::default())
}

#[test]
fn what_is_stored_for_a_photo_is_in_its_first_preview() {
    let folder = tempfile::tempdir().expect("folder");
    let (coordinator, mut document) = opening(folder.path());
    let info = &identified_frame().info;
    let noise = NoiseProfile {
        a: 2.2e-4,
        b: 0.0,
        bins: 16,
        confident: true,
    };
    (coordinator.noise_cache().expect("in use"))
        .entry(&document.path, info, RenderOptions::default())
        .expect("identity is known")
        .store(Some(&noise));
    let look = CameraLook {
        tone: ToneFit {
            tone: CameraTone {
                knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
            },
            distribution_error: 0.01,
        },
    };
    (coordinator.camera_look_cache().expect("in use"))
        .entry(&document.path, info, &CameraProfileSelection::Automatic)
        .expect("identity is known")
        .store(Ok(&look));

    let next = apply(&mut document, &coordinator, raw_ready(3));
    assert!(matches!(next, DocumentEvent::QueueFirstPreview));
    assert!(document.frame.is_some() && document.open_status.is_none());
    // Both are in the recipe before the frontend queues the preview.
    let recipe = document.edits.recipe();
    assert!(recipe.noise_reduction.chroma_active());
    assert_eq!(recipe.rendering.camera_tone, Some(look.tone.tone));
    // So nothing is left to estimate after it, and no second preview is asked for.
    assert!(!document.start_default_noise_estimate(&coordinator, RenderOptions::default()));
    assert!(!document.awaits_default_noise());
}

#[test]
fn the_noise_of_an_unknown_photo_is_estimated_after_the_first_preview() {
    let folder = tempfile::tempdir().expect("folder");
    let (coordinator, mut document) = opening(folder.path());

    let next = apply(&mut document, &coordinator, raw_ready(3));
    assert!(matches!(next, DocumentEvent::QueueFirstPreview));
    assert!(!document.awaits_default_noise());
    assert!(!document.start_default_noise_estimate(&coordinator, RenderOptions::default()));
    assert!(document.awaits_default_noise());

    let estimated = WorkerEvent::NoiseProfileReady {
        document_id: 3,
        result: Ok(None),
    };
    let next = apply(&mut document, &coordinator, estimated);
    assert!(matches!(
        next,
        DocumentEvent::NoiseEstimated {
            recipe_changed: false
        }
    ));
    assert!(!document.awaits_default_noise());
}

#[test]
fn events_of_another_document_are_ignored() {
    let folder = tempfile::tempdir().expect("folder");
    let (coordinator, mut document) = opening(folder.path());
    let foreign_ticket = PreviewTicket {
        document_id: 4,
        ..document.ticket()
    };
    let foreign = [
        raw_ready(4),
        WorkerEvent::NeuralDemosaicReady { document_id: 4 },
        WorkerEvent::Failed {
            document_id: 4,
            job: JobKind::Open,
            revision: None,
            export_id: None,
            message: "unreadable".to_owned(),
        },
        WorkerEvent::GpuSpatialFailed {
            ticket: foreign_ticket,
            message: "no memory".to_owned(),
            routing: false,
        },
        WorkerEvent::MaskProxyFailed {
            ticket: foreign_ticket,
            message: "no image".to_owned(),
        },
    ];
    for event in foreign {
        let next = apply(&mut document, &coordinator, event);
        assert!(matches!(next, DocumentEvent::Handled));
    }
    assert!(document.frame.is_none() && document.error.is_none());
    assert!(document.open_status.is_some() && !document.preview.neural_ready);
}

#[test]
fn a_crashed_plugin_is_reported_for_every_document_but_the_answer_only_for_its_own() {
    let folder = tempfile::tempdir().expect("folder");
    let (coordinator, mut document) = opening(folder.path());
    let finished = |result| WorkerEvent::CommandFinished {
        document_id: 4,
        run: 1,
        result,
    };
    let next = apply(
        &mut document,
        &coordinator,
        finished(Err("trapped".to_owned())),
    );
    assert!(matches!(next, DocumentEvent::PluginCrashed));
    let next = apply(&mut document, &coordinator, finished(Ok(Vec::new())));
    assert!(matches!(next, DocumentEvent::Handled));
}
