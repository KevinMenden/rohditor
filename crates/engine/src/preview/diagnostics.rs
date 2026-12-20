use std::time::Duration;

use rohditor_gpu::GpuPreviewFrame;

use super::GpuDocumentSource;
use crate::coordinator::WorkerPreviewDiagnostics;

/// Timings and residency of the frame currently displayed, for the status bar
/// and the diagnostics window.
#[derive(Debug, Clone, Copy)]
pub struct DocumentPreviewDiagnostics {
    pub worker: WorkerPreviewDiagnostics,
    pub gpu_upload_preparation: Option<Duration>,
    pub gpu_submission: Option<Duration>,
    pub gpu_queue_completion: Option<Duration>,
    pub gpu_histogram_readback: Option<Duration>,
    /// Readback of the displayed frame, for a frontend that shows copies.
    pub gpu_display_copy: Option<Duration>,
    pub gpu_textures_reused: Option<bool>,
    pub gpu_resident_bytes: usize,
}

impl DocumentPreviewDiagnostics {
    /// Diagnostics of a frame rendered entirely by the CPU worker.
    pub const fn cpu(worker: WorkerPreviewDiagnostics) -> Self {
        Self {
            worker,
            gpu_upload_preparation: None,
            gpu_submission: None,
            gpu_queue_completion: None,
            gpu_histogram_readback: None,
            gpu_display_copy: None,
            gpu_textures_reused: None,
            gpu_resident_bytes: 0,
        }
    }

    /// Diagnostics of a frame the GPU rendered from the resident `source`. `upload_preparation`
    /// is how long preparing a newly uploaded base took; `None` when the base was resident.
    pub(super) fn gpu(
        worker: WorkerPreviewDiagnostics,
        upload_preparation: Option<Duration>,
        source: &GpuDocumentSource,
        frame: &GpuPreviewFrame,
    ) -> Self {
        Self {
            worker,
            gpu_upload_preparation: upload_preparation,
            gpu_submission: Some(frame.submission_time()),
            gpu_queue_completion: frame.queue_completion_time(),
            gpu_histogram_readback: None,
            gpu_display_copy: None,
            gpu_textures_reused: Some(frame.textures_reused()),
            gpu_resident_bytes: source
                .estimated_bytes()
                .saturating_add(frame.estimated_bytes()),
        }
    }
}
