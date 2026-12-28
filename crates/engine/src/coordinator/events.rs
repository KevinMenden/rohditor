//! What the worker reports to the frontend.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rohditor_core::{ExportReport, Histogram};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::{RawFileInfo, RawFrame};

use super::{PreparedGpuSource, PreviewResolution, WorkerPreviewDiagnostics};
use crate::document::{PreviewLane, PreviewTicket};
use crate::export_processor::Processor;
use crate::open_document::LensProfiles;
use crate::wake::EventSink;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Open,
    Preview,
    /// The before preview of a before/after comparison.
    Comparison,
    Export,
}

impl JobKind {
    /// The kind of a preview job of `lane`.
    pub const fn preview(lane: PreviewLane) -> Self {
        match lane {
            PreviewLane::Edited => Self::Preview,
            PreviewLane::Comparison => Self::Comparison,
        }
    }
}

impl fmt::Display for JobKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Open => "open",
            Self::Preview => "preview",
            Self::Comparison => "comparison preview",
            Self::Export => "export",
        })
    }
}

#[derive(Debug, Clone)]
/// Packed 8-bit display RGB; the frontend converts it to its toolkit's image type.
pub struct WorkerImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

impl WorkerImage {
    pub(super) fn from_display(image: DisplayRgbImage<u8>) -> Result<Self, String> {
        let width = image.width();
        let height = image.height();
        let packed_stride = width
            .checked_mul(3)
            .ok_or_else(|| "preview row size overflowed".to_owned())?;
        if image.row_stride() == packed_stride {
            return Self::from_rgb(width, height, image.into_data());
        }

        let capacity = packed_stride
            .checked_mul(height)
            .ok_or_else(|| "preview sample count overflowed".to_owned())?;
        let mut pixels = Vec::with_capacity(capacity);
        for row in image.data().chunks(image.row_stride()).take(height) {
            pixels.extend_from_slice(&row[..packed_stride]);
        }
        Self::from_rgb(width, height, pixels)
    }

    pub(super) fn from_rgb(width: usize, height: usize, pixels: Vec<u8>) -> Result<Self, String> {
        let expected = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(3))
            .ok_or_else(|| "preview sample count overflowed".to_owned())?;
        if pixels.len() != expected {
            return Err(format!(
                "preview contains {} RGB bytes, expected {expected}",
                pixels.len()
            ));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

#[derive(Debug)]
pub enum WorkerEvent {
    Progress {
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        preview_ticket: Option<PreviewTicket>,
        export_id: Option<u64>,
        detail: String,
    },
    MetadataReady {
        document_id: u64,
        info: Box<RawFileInfo>,
    },
    LensProfilesReady {
        document_id: u64,
        profiles: LensProfiles,
    },
    PlaceholderReady {
        document_id: u64,
        image: WorkerImage,
    },
    RawReady {
        document_id: u64,
        frame: Arc<RawFrame>,
    },
    PreviewReady {
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        image: WorkerImage,
        histogram: Box<Histogram>,
        diagnostics: WorkerPreviewDiagnostics,
    },
    GpuUploadReady {
        ticket: PreviewTicket,
        source: Box<PreparedGpuSource>,
        diagnostics: WorkerPreviewDiagnostics,
        upload_preparation: Duration,
    },
    GpuSpatialFailed {
        ticket: PreviewTicket,
        message: String,
        /// The GPU works but cannot take this recipe ([`GpuPreviewError::is_routing`](rohditor_gpu::GpuPreviewError::is_routing)).
        routing: bool,
    },
    WhiteBalanceSampleReady {
        ticket: PreviewTicket,
        sample: [f32; 3],
    },
    WhiteBalanceSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// The color mixer's channel under a click of its picker.
    ColorMixerSampled {
        ticket: PreviewTicket,
        channel: Result<usize, String>,
    },
    /// The tone under a press of the tone targeting tool, on the axis of the job's target.
    ToneSampled {
        ticket: PreviewTicket,
        input: Result<f32, String>,
    },
    /// The color under a click of the color-range picker.
    ColorRangeSampleReady {
        ticket: PreviewTicket,
        pick: crate::tools::ColorPick,
        sample: rohditor_edit::ColorSample,
    },
    ColorRangeSampleFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// Where the new retouch spot `id` of the document takes its pixels from.
    RetouchSourceFound {
        document_id: u64,
        id: u64,
        source: Result<rohditor_edit::MaskPoint, String>,
    },
    /// The overlay of a mask layer measured on the developed image (layers with range
    /// components).
    MaskOverlayReady {
        ticket: PreviewTicket,
        layer: u32,
        overlay: Box<rohditor_core::MaskAlphaImage>,
    },
    MaskOverlayFailed {
        ticket: PreviewTicket,
        layer: u32,
        message: String,
    },
    /// Preview-resolution HDR headroom overlay computed from the cached preview base.
    HeadroomOverlayReady {
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        overlay: Box<rohditor_core::HeadroomMap>,
    },
    HeadroomOverlayFailed {
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        message: String,
    },
    /// The proxy image a mask is segmented from.
    MaskProxyReady {
        ticket: PreviewTicket,
        proxy: Arc<rohditor_core::MaskProxy>,
    },
    MaskProxyFailed {
        ticket: PreviewTicket,
        message: String,
    },
    /// What a plugin command answered: the settings to change, or why it could not.
    CommandFinished {
        document_id: u64,
        run: u64,
        result: Result<Vec<rohditor_plugin::SettingChange>, String>,
    },
    /// The luma noise profile of a document's demosaiced frame. `Ok(None)`
    /// means the frame is too small to profile.
    NoiseProfileReady {
        document_id: u64,
        result: Result<Option<rohditor_core::NoiseProfile>, String>,
    },
    /// The fitted camera look for a document, or why it could not be fitted.
    CameraLookReady {
        document_id: u64,
        /// The camera profile the fit was made against, so a frontend can drop
        /// a result that the user has since invalidated.
        camera_profile: rohditor_edit::CameraProfileSelection,
        result: Result<Box<rohditor_core::CameraLook>, String>,
    },
    ExportReady {
        document_id: u64,
        export_id: u64,
        recipe_revision: u64,
        destination: PathBuf,
        report: ExportReport,
        /// What rendered the export, including why the GPU was skipped.
        processor: Processor,
        elapsed: Duration,
    },
    /// The background neural demosaic of a document finished; previews
    /// requested from now on use it instead of the stand-in.
    NeuralDemosaicReady {
        document_id: u64,
    },
    Warning {
        document_id: u64,
        message: String,
    },
    /// A plugin faulted during this render. Its partial frame was discarded; the frontend should
    /// refresh the runtime snapshot and retry with the documented post-fault skip behavior.
    PluginFault {
        document_id: u64,
        message: String,
    },
    Failed {
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        message: String,
    },
    WorkerStopped {
        message: String,
    },
}

impl WorkerEvent {
    /// The document the event is about; `None` when it is about the worker itself.
    pub fn document_id(&self) -> Option<u64> {
        match self {
            Self::Progress { document_id, .. }
            | Self::MetadataReady { document_id, .. }
            | Self::LensProfilesReady { document_id, .. }
            | Self::PlaceholderReady { document_id, .. }
            | Self::RawReady { document_id, .. }
            | Self::RetouchSourceFound { document_id, .. }
            | Self::CommandFinished { document_id, .. }
            | Self::NoiseProfileReady { document_id, .. }
            | Self::CameraLookReady { document_id, .. }
            | Self::ExportReady { document_id, .. }
            | Self::NeuralDemosaicReady { document_id }
            | Self::Warning { document_id, .. }
            | Self::PluginFault { document_id, .. }
            | Self::Failed { document_id, .. } => Some(*document_id),
            Self::PreviewReady { ticket, .. }
            | Self::GpuUploadReady { ticket, .. }
            | Self::GpuSpatialFailed { ticket, .. }
            | Self::WhiteBalanceSampleReady { ticket, .. }
            | Self::WhiteBalanceSampleFailed { ticket, .. }
            | Self::ColorMixerSampled { ticket, .. }
            | Self::ToneSampled { ticket, .. }
            | Self::ColorRangeSampleReady { ticket, .. }
            | Self::ColorRangeSampleFailed { ticket, .. }
            | Self::MaskOverlayReady { ticket, .. }
            | Self::MaskOverlayFailed { ticket, .. }
            | Self::HeadroomOverlayReady { ticket, .. }
            | Self::HeadroomOverlayFailed { ticket, .. }
            | Self::MaskProxyReady { ticket, .. }
            | Self::MaskProxyFailed { ticket, .. } => Some(ticket.document_id),
            Self::WorkerStopped { .. } => None,
        }
    }
}

/// The events every worker job reports besides its result: progress and failure.
impl EventSink<WorkerEvent> {
    pub(super) fn progress(
        &self,
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        detail: &str,
    ) {
        self.send(WorkerEvent::Progress {
            document_id,
            job,
            revision,
            preview_ticket: None,
            export_id,
            detail: detail.to_owned(),
        });
    }

    pub(super) fn preview_progress(&self, ticket: PreviewTicket, detail: &str) {
        self.send(WorkerEvent::Progress {
            document_id: ticket.document_id,
            job: JobKind::preview(ticket.lane),
            revision: Some(ticket.revision),
            preview_ticket: Some(ticket),
            export_id: None,
            detail: detail.to_owned(),
        });
    }

    pub(super) fn failure(
        &self,
        document_id: u64,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        message: String,
    ) {
        self.send(WorkerEvent::Failed {
            document_id,
            job,
            revision,
            export_id,
            message,
        });
    }
}
