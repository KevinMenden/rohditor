//! The background worker: its requests and the loop that runs them. Each kind of job has its own
//! module; `handle` is the frontend's side, and `events` is what comes back.

use std::any::Any;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, mpsc};

use rohditor_core::CpuPipeline;
use rohditor_raw::RawDecoder;

use super::scheduler::{PreviewCompletion, PreviewMailbox, ScheduledPreview};
use crate::document::PreviewLane;
use crate::luts::LutLibrary;
use crate::models::DemosaicModels;
use crate::preview_cache::PreviewCache;
use crate::wake::EventSink;

#[path = "camera_look_worker.rs"]
mod camera_look_worker;
#[path = "command_job.rs"]
mod command_job;
#[path = "compared_development.rs"]
mod compared_development;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "events.rs"]
mod events;
#[path = "export_worker.rs"]
mod export_worker;
#[path = "gpu_base_job.rs"]
mod gpu_base_job;
#[path = "handle.rs"]
mod handle;
#[path = "headroom_job.rs"]
mod headroom_job;
#[path = "local_detail.rs"]
mod local_detail;
#[path = "mask_proxy.rs"]
mod mask_proxy;
#[path = "mixer_sample.rs"]
mod mixer_sample;
#[path = "neural_worker.rs"]
mod neural_worker;
#[path = "noise_worker.rs"]
mod noise_worker;
#[path = "open_job.rs"]
mod open_job;
#[path = "preview_job.rs"]
mod preview_job;
#[path = "range_jobs.rs"]
mod range_jobs;
#[path = "retouch_source.rs"]
mod retouch_source;
#[path = "tone_sample.rs"]
mod tone_sample;
#[path = "white_balance_job.rs"]
mod white_balance_job;

pub use camera_look_worker::CameraLookJob;
pub use command_job::CommandJob;
pub use diagnostics::WorkerPreviewDiagnostics;
pub use events::{JobKind, WorkerEvent, WorkerImage};
pub use export_worker::{ExportJob, UpscalerSource};
pub use gpu_base_job::PreparedGpuSource;
pub use handle::RenderCoordinator;
pub use headroom_job::HeadroomOverlayJob;
pub use mask_proxy::{MASK_PROXY_LONG_EDGE, MaskProxyJob};
pub use mixer_sample::MixerSampleJob;
pub use neural_worker::NeuralResult;
pub use noise_worker::NoiseProfileJob;
pub use open_job::OpenJob;
pub use preview_job::{
    DEVELOPING_NEURAL, Development, PreviewBackend, PreviewJob, PreviewResolution,
};
pub use range_jobs::{ColorSampleJob, MaskOverlayJob};
pub use retouch_source::RetouchSourceJob;
pub use tone_sample::ToneSampleJob;
pub use white_balance_job::WhiteBalanceSampleJob;

use compared_development::ComparedDevelopment;
use gpu_base_job::process_gpu_base;
use neural_worker::ComparedRoute;
use open_job::process_open;
use preview_job::{process_preview, process_source_scale_preview};
use white_balance_job::process_white_balance_sample;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct PreviewQueueStats {
    pub requested: u64,
    pub coalesced: u64,
    pub cancellation_requests: u64,
    pub cancelled: u64,
    pub completed: u64,
    pub failed: u64,
    pub pending: bool,
    pub active: bool,
}

#[derive(Debug)]
pub enum WorkerRequest {
    CaptureDevice {
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        target_format: wgpu::TextureFormat,
    },
    Open(OpenJob),
    PreviewAvailable,
    SampleWhiteBalance(Box<WhiteBalanceSampleJob>),
    SampleColorMixer(Box<MixerSampleJob>),
    SampleTone(Box<ToneSampleJob>),
    SampleColorRange(Box<ColorSampleJob>),
    FindRetouchSource(Box<RetouchSourceJob>),
    RenderMaskOverlay(Box<MaskOverlayJob>),
    RenderHeadroomOverlay(Box<HeadroomOverlayJob>),
    RenderMaskProxy(Box<MaskProxyJob>),
    RunCommand(Box<CommandJob>),
    FitCameraLook(Box<CameraLookJob>),
    EstimateNoise(Box<NoiseProfileJob>),
    Export(Box<ExportJob>),
    /// Sent by the neural worker thread, not by frontends, like the next one.
    NeuralFinished(Box<NeuralResult>),
    /// A neural model was loaded, or could not be.
    NeuralModelLoaded,
    AbandonDocument(u64),
    /// Drop the cached levels of the document's comparison lane, and the development that the
    /// comparison of this first revision has for itself.
    ReleaseComparison(u64, u64),
    Shutdown,
}

fn worker_loop(
    receiver: mpsc::Receiver<WorkerRequest>,
    requests: mpsc::Sender<WorkerRequest>,
    sink: EventSink<WorkerEvent>,
    decoder: Arc<dyn RawDecoder>,
    previews: Arc<PreviewMailbox>,
    demosaic_models: DemosaicModels,
    luts: LutLibrary,
) {
    let mut pipeline = crate::pipeline::session_pipeline(None);
    // Every document the frontend has closed. Document ids are never reused,
    // so an id stays for the whole session (one `u64` per closed document).
    // Requests that still arrive for it, such as a neural result that finished
    // while the document closed, are dropped before the match below.
    let mut abandoned = HashSet::new();
    let mut preview_cache = PreviewCache::default();
    let mut compared = ComparedDevelopment::default();
    let requests_to_self = requests.clone();
    let mut neural = neural_worker::NeuralStage::new(requests);
    let noise_profiles = noise_worker::start(pipeline.clone(), sink.clone());
    let exports = export_worker::start(
        pipeline.clone(),
        demosaic_models.clone(),
        luts.clone(),
        sink.clone(),
    );
    let camera_looks = camera_look_worker::start(pipeline.clone(), decoder.clone(), sink.clone());

    while let Ok(request) = receiver.recv() {
        if request_belongs_to_abandoned_document(&request, &abandoned) {
            continue;
        }

        // The same models for the whole request, whatever the frontend chooses meanwhile.
        pipeline = pipeline.with_neural_models(demosaic_models.current());

        // Sampling jobs use the neural camera source only when it is already
        // cached; unlike previews they never start the background pass.
        match request {
            WorkerRequest::CaptureDevice {
                adapter,
                device,
                queue,
                target_format,
            } => preview_cache.configure_capture_device(adapter, device, queue, target_format),
            WorkerRequest::Open(job) => process_open(
                &job,
                &sink,
                decoder.as_ref(),
                pipeline.optics_service().map(AsRef::as_ref),
            ),
            WorkerRequest::PreviewAvailable => {
                let Some((scheduled, more)) = previews.take() else {
                    continue;
                };
                if more {
                    // Another lane's job waits behind this one. Queue its wake now,
                    // so requests sent meanwhile still run in order.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
                let ticket = scheduled.job.ticket;
                let photo_id = scheduled.job.photo_id;
                let completion = run_scheduled_preview(
                    scheduled,
                    abandoned.contains(&ticket.document_id) || abandoned.contains(&photo_id),
                    &mut neural,
                    &sink,
                    (&pipeline, &luts),
                    &mut preview_cache,
                    &mut compared,
                );
                if previews.finish(ticket, completion) {
                    // A preempted comparison waits to run again.
                    drop(requests_to_self.send(WorkerRequest::PreviewAvailable));
                }
            }
            WorkerRequest::SampleWhiteBalance(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                process_white_balance_sample(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleColorMixer(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                mixer_sample::process_mixer_sample(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleTone(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                tone_sample::process_tone_sample(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::SampleColorRange(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                range_jobs::process_color_sample(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::FindRetouchSource(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                retouch_source::process_retouch_source(&job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderMaskOverlay(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                range_jobs::process_mask_overlay(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderHeadroomOverlay(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                let pipeline = pipeline.clone().with_luts(luts.load_for(&job.recipe).0);
                headroom_job::process_headroom_overlay(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RenderMaskProxy(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                mask_proxy::process_mask_proxy(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::RunCommand(mut job) => {
                neural.route_job(&pipeline, &mut *job, &preview_cache, None);
                command_job::process_command(*job, &sink, &pipeline, &mut preview_cache);
            }
            WorkerRequest::FitCameraLook(job) => {
                camera_look_worker::submit(&camera_looks, job, &sink)
            }
            WorkerRequest::EstimateNoise(job) => noise_worker::submit(&noise_profiles, job, &sink),
            WorkerRequest::Export(job) => export_worker::submit(&exports, job, &sink),
            WorkerRequest::NeuralFinished(result) => {
                let cache = match result.lane() {
                    PreviewLane::Edited => &mut preview_cache,
                    PreviewLane::Comparison => &mut compared.cache,
                };
                neural.finish(*result, cache, &sink);
                if let Some(job) = compared.resume(&neural) {
                    // Only fails when this loop has ended.
                    drop(previews.queue(job, &requests_to_self));
                }
            }
            WorkerRequest::NeuralModelLoaded => {
                neural.model_loaded(&pipeline, &preview_cache, &compared.cache, &sink);
                if let Some(job) = compared.resume(&neural) {
                    // Only fails when this loop has ended.
                    drop(previews.queue(job, &requests_to_self));
                }
            }
            WorkerRequest::AbandonDocument(document_id) => {
                neural.abandon(document_id);
                abandoned.insert(document_id);
                preview_cache.clear_document(document_id);
                compared.clear(&mut neural);
            }
            WorkerRequest::ReleaseComparison(document_id, first_revision) => {
                preview_cache.release_lane(PreviewLane::Comparison);
                compared.release((document_id, first_revision), &mut neural);
            }
            WorkerRequest::Shutdown => break,
        };
    }
}

/// Develop one preview taken from the mailbox. A preview of an abandoned
/// document or photo (its request carries no id, so the loop cannot drop it
/// early) is cancelled without work. Previews, unlike samples, may start the
/// background neural pass, except a candidate's, which is shown with the classic
/// stand-in. The edit compared with its neural demosaic waits for the pass instead.
fn run_scheduled_preview(
    scheduled: ScheduledPreview,
    abandoned: bool,
    neural: &mut neural_worker::NeuralStage,
    sink: &EventSink<WorkerEvent>,
    (pipeline, luts): (&CpuPipeline, &LutLibrary),
    edit_cache: &mut PreviewCache,
    compared: &mut ComparedDevelopment,
) -> PreviewCompletion {
    let ScheduledPreview {
        mut job,
        cancellation,
    } = scheduled;
    let candidate = job.photo_id != job.ticket.document_id;
    if let Development::Compared(first_revision) = job.development
        && !abandoned
    {
        compared.claim((job.ticket.document_id, first_revision), neural);
        if candidate {
            neural.route_job(pipeline, &mut job, &compared.cache, None);
        } else {
            match compared.route(&mut job, neural, pipeline, sink) {
                ComparedRoute::Ready => {}
                ComparedRoute::Running => return PreviewCompletion::Deferred,
                ComparedRoute::Failed(reason) => {
                    sink.failure(
                        job.ticket.document_id,
                        JobKind::Comparison,
                        Some(job.ticket.revision),
                        None,
                        reason,
                    );
                    return PreviewCompletion::Failed;
                }
            }
        }
    } else if !abandoned {
        neural.route_job(pipeline, &mut job, edit_cache, Some(PreviewLane::Edited));
    }
    let preview_cache = match job.development {
        Development::Edit => edit_cache,
        Development::Compared(_) => &mut compared.cache,
    };
    // The base stays shared and immutable; this job alone gets its request's plugin snapshot.
    // The same attached pipeline supplies the adjusted key and every render stage below.
    let pipeline = pipeline.clone().with_plugins(job.plugins.clone());
    if job.backend == PreviewBackend::Cpu {
        preview_cache.select_cpu();
    }
    if abandoned {
        return PreviewCompletion::Cancelled;
    }
    let process = match (job.backend, job.resolution) {
        (PreviewBackend::GpuBase, _) => process_gpu_base,
        (PreviewBackend::Cpu, PreviewResolution::SourceScale) => process_source_scale_preview,
        (PreviewBackend::Cpu, PreviewResolution::Fit) => process_preview,
    };
    // The frontend asks the library what is wrong with a LUT that is left out.
    let pipeline = pipeline.with_luts(luts.load_for(&job.recipe).0);
    process(job, sink, &cancellation, &pipeline, preview_cache)
}

fn request_belongs_to_abandoned_document(
    request: &WorkerRequest,
    abandoned: &HashSet<u64>,
) -> bool {
    request
        .document_id()
        .is_some_and(|document_id| abandoned.contains(&document_id))
}

impl WorkerRequest {
    const fn document_id(&self) -> Option<u64> {
        match self {
            Self::Open(job) => Some(job.document_id),
            Self::AbandonDocument(document_id) | Self::ReleaseComparison(document_id, _) => {
                Some(*document_id)
            }
            Self::Export(job) => Some(job.document_id),
            Self::FitCameraLook(job) => Some(job.document_id),
            Self::EstimateNoise(job) => Some(job.document_id),
            Self::SampleWhiteBalance(job) => Some(job.ticket.document_id),
            Self::SampleColorMixer(job) => Some(job.ticket.document_id),
            Self::SampleTone(job) => Some(job.ticket.document_id),
            Self::SampleColorRange(job) => Some(job.ticket.document_id),
            Self::FindRetouchSource(job) => Some(job.ticket.document_id),
            Self::RenderMaskOverlay(job) => Some(job.ticket.document_id),
            Self::RenderHeadroomOverlay(job) => Some(job.ticket.document_id),
            Self::RenderMaskProxy(job) => Some(job.ticket.document_id),
            Self::RunCommand(job) => Some(job.ticket.document_id),
            Self::NeuralFinished(result) => Some(result.document_id()),
            Self::PreviewAvailable
            | Self::NeuralModelLoaded
            | Self::Shutdown
            | Self::CaptureDevice { .. } => None,
        }
    }
}

fn display_file_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("RAW file")
        .to_owned()
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "comparison_tests.rs"]
mod comparison_tests;

#[cfg(test)]
#[path = "plugin_cache_tests.rs"]
mod plugin_cache_tests;

#[cfg(test)]
#[path = "lut_tests.rs"]
mod lut_tests;

#[cfg(test)]
#[path = "source_scale_tests.rs"]
mod source_scale_tests;

#[cfg(test)]
#[path = "demosaic_tests.rs"]
mod demosaic_tests;
