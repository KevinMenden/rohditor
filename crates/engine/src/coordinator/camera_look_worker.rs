//! Camera-look fitting on its own thread, so the one-off CPU render and JPEG
//! decode never delay interactive previews.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::thread;

use rohditor_edit::CameraProfileSelection;
use rohditor_raw::RawFrame;

use super::*;
use crate::camera_look::camera_look;
use crate::camera_look_cache::CameraLookCacheEntry;

/// Everything the fit needs. The embedded preview is read from `path` on the
/// worker thread, so the frontend only hands over cheap shared state.
#[derive(Debug)]
pub struct CameraLookJob {
    pub(super) document_id: u64,
    pub(super) path: PathBuf,
    pub(super) frame: Arc<RawFrame>,
    pub(super) camera_profile: CameraProfileSelection,
    /// Where the fit is stored; `None` does not store it.
    pub(super) cache: Option<CameraLookCacheEntry>,
    /// The fit of a photo that was closed is not started, or stops.
    pub(super) liveness: range_jobs::Liveness,
}

pub(super) fn start(
    pipeline: CpuPipeline,
    decoder: Arc<dyn RawDecoder>,
    sink: EventSink<WorkerEvent>,
) -> Option<mpsc::Sender<Box<CameraLookJob>>> {
    let (requests, receiver) = mpsc::channel::<Box<CameraLookJob>>();
    let worker = thread::Builder::new()
        .name("rohditor-camera-look-worker".to_owned())
        .spawn(move || run(&receiver, &pipeline, decoder.as_ref(), &sink));
    match worker {
        Ok(_) => Some(requests),
        Err(error) => {
            tracing::warn!(%error, "could not start camera look worker");
            None
        }
    }
}

/// Fit the waiting jobs in order: the open photo and the candidate it is compared with.
fn run(
    receiver: &mpsc::Receiver<Box<CameraLookJob>>,
    pipeline: &CpuPipeline,
    decoder: &dyn RawDecoder,
    sink: &EventSink<WorkerEvent>,
) {
    while let Ok(job) = receiver.recv() {
        if job.liveness.is_stale() {
            continue;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            camera_look(
                job.cache.as_ref(),
                pipeline,
                &job.frame,
                || decoder.embedded_preview(&job.path),
                &job.camera_profile,
                &job.liveness.cancellation,
            )
        }))
        .unwrap_or_else(|payload| {
            Err(format!(
                "Camera look fit failed: {}",
                panic_message(payload.as_ref())
            ))
        });
        if job.liveness.is_stale() {
            continue;
        }
        sink.send(WorkerEvent::CameraLookReady {
            document_id: job.document_id,
            camera_profile: job.camera_profile,
            result: result.map(Box::new),
        });
    }
}

/// Hand `job` to the camera-look worker, or report at once that it is unavailable.
pub(super) fn submit(
    worker: &Option<mpsc::Sender<Box<CameraLookJob>>>,
    job: Box<CameraLookJob>,
    sink: &EventSink<WorkerEvent>,
) {
    let (document_id, camera_profile) = (job.document_id, job.camera_profile.clone());
    if !worker
        .as_ref()
        .is_some_and(|worker| worker.send(job).is_ok())
    {
        sink.send(WorkerEvent::CameraLookReady {
            document_id,
            camera_profile,
            result: Err("The camera look worker is unavailable".to_owned()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coordinator::test_support::PathDecoder;

    #[test]
    fn waiting_fits_run_in_order_except_those_of_closed_documents() {
        let documents = range_jobs::RangeJobControl::default();
        let (requests, receiver) = mpsc::channel();
        for document_id in [1, 2, 3] {
            let job = CameraLookJob {
                document_id,
                path: PathBuf::from("fixture.raw"),
                frame: Arc::new(crate::coordinator::fake_frame()),
                camera_profile: CameraProfileSelection::Automatic,
                cache: None,
                liveness: documents.sample(document_id),
            };
            requests.send(Box::new(job)).expect("queue job");
        }
        documents.cancel_document(2);
        drop(requests);

        let (events, results) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        // Its files have no preview, so every fit that runs fails at once.
        let decoder = PathDecoder::default().with("fixture.raw", crate::coordinator::fake_frame());
        run(&receiver, &CpuPipeline::default(), &decoder, &sink);
        drop(sink);
        let fitted: Vec<_> = results
            .iter()
            .map(|event| match event {
                WorkerEvent::CameraLookReady { document_id, .. } => document_id,
                _ => panic!("the camera look worker only reports fits"),
            })
            .collect();
        assert_eq!(fitted, [1, 3]);
    }
}
