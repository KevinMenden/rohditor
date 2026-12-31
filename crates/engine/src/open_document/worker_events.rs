//! How worker results change an [`OpenDocument`].
//!
//! The frontend passes every `WorkerEvent` to [`OpenDocument::worker_event`],
//! which changes the document and returns what the frontend must do next
//! instead of touching any UI state.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rohditor_core::{
    ExportReport, Histogram, MaskProxy, RenderOptions, white_balance_from_camera_sample,
};
use rohditor_edit::ColorSample;
use rohditor_raw::{RawFileInfo, RawFrame};

use super::{ExportActivity, HeadroomUpdate, OpenDocument, TintUpdate};
use crate::coordinator::{
    JobKind, PreviewResolution, RenderCoordinator, WorkerEvent, WorkerImage,
    WorkerPreviewDiagnostics,
};
use crate::document::PreviewTicket;
use crate::export_processor::Processor;
use crate::preview::{GpuUpload, PreviewSource};
use crate::tools::ColorPick;

/// What the frontend must do after [`OpenDocument::worker_event`]: the steps that need its
/// display, its preview runtime, its tools or its plugin registry.
#[must_use]
pub enum DocumentEvent {
    /// Nothing more. The document may have a new status or message to show.
    Handled,
    /// The recipe or what it is rendered from changed: queue a preview.
    QueuePreview,
    /// The RAW frame is there. Queue the first preview, then call
    /// [`OpenDocument::start_default_noise_estimate`], so that the estimate never delays the
    /// preview, and refresh the photo's **Smart preview**.
    QueueFirstPreview,
    /// The awaited noise estimate ended. Queue a preview if `recipe_changed`, and refresh the
    /// photo's **Smart preview**, which waited for it.
    NoiseEstimated {
        recipe_changed: bool,
    },
    /// A plugin crashed or a command failed, so a plugin may be off now: refresh the plugin
    /// snapshot, then queue a preview.
    PluginCrashed,
    /// Show the picture embedded in the RAW file until the first preview arrives.
    ShowEmbedded(WorkerImage),
    /// Show a preview the CPU rendered.
    ShowCpuFrame(WorkerImage),
    /// Run [`PreviewRuntime::install_gpu_upload`](crate::preview::PreviewRuntime::install_gpu_upload).
    InstallGpuUpload(Box<GpuUpload>),
    /// The GPU could not prepare the preview. Run
    /// [`PreviewRuntime::handle_gpu_refusal`](crate::preview::PreviewRuntime::handle_gpu_refusal)
    /// if it only cannot take this recipe (`refused`), or else
    /// [`PreviewRuntime::handle_gpu_failure`](crate::preview::PreviewRuntime::handle_gpu_failure).
    GpuFailed {
        message: String,
        refused: bool,
    },
    /// Select this channel of the color mixer.
    MixerChannelPicked(usize),
    /// Grab the tone curve or tone slider at this input.
    TonePicked(f32),
    /// Call [`OpenDocument::color_range_picked`] with the mask tool.
    ColorRangePicked {
        ticket: PreviewTicket,
        pick: ColorPick,
        sample: Result<ColorSample, String>,
    },
    /// Call [`OpenDocument::ai_mask_proxy_ready`] with the mask service.
    MaskProxyReady {
        ticket: PreviewTicket,
        proxy: Arc<MaskProxy>,
    },
    MaskTint(TintUpdate),
    HeadroomOverlay(HeadroomUpdate),
}

impl DocumentEvent {
    /// What an event means when its photo is not the open one, or none is open: nothing, except
    /// that a plugin whose command failed may be off for every photo.
    pub fn of_closed_document(event: &WorkerEvent) -> Self {
        match event {
            WorkerEvent::CommandFinished { result: Err(_), .. } => Self::PluginCrashed,
            _ => Self::Handled,
        }
    }

    fn queue_preview_if(recipe_changed: bool) -> Self {
        if recipe_changed {
            Self::QueuePreview
        } else {
            Self::Handled
        }
    }
}

impl OpenDocument {
    /// Apply a worker event to the document. Events of another document are ignored.
    ///
    /// Pass every event to [`Self::comparison_worker_event`] first: this one knows nothing of
    /// the comparison's frames.
    pub fn worker_event(
        &mut self,
        event: WorkerEvent,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
    ) -> DocumentEvent {
        if event.document_id().is_some_and(|id| id != self.id) {
            return DocumentEvent::of_closed_document(&event);
        }
        match event {
            WorkerEvent::Progress {
                job,
                revision,
                preview_ticket,
                export_id,
                detail,
                ..
            } => self.job_progress(job, revision, preview_ticket, export_id, detail),
            WorkerEvent::MetadataReady { info, .. } => self.metadata_ready(*info),
            WorkerEvent::LensProfilesReady { profiles, .. } => self.lens_profiles_ready(profiles),
            WorkerEvent::PlaceholderReady { image, .. } => {
                if !(self.preview.source).is_some_and(PreviewSource::is_developed) {
                    self.preview.source = Some(PreviewSource::Embedded);
                    return DocumentEvent::ShowEmbedded(image);
                }
            }
            WorkerEvent::RawReady { frame, .. } => {
                self.raw_ready(frame);
                // What is stored goes into the first preview, so it is not rendered twice.
                self.use_cached_noise_estimate(coordinator, render_options);
                self.use_cached_camera_look(coordinator);
                return DocumentEvent::QueueFirstPreview;
            }
            WorkerEvent::PreviewReady {
                ticket,
                resolution,
                image,
                histogram,
                diagnostics,
            } => {
                if self.install_cpu_frame(ticket, resolution, *histogram, diagnostics) {
                    return DocumentEvent::ShowCpuFrame(image);
                }
            }
            WorkerEvent::GpuUploadReady {
                ticket,
                source,
                diagnostics,
                upload_preparation,
            } => {
                return DocumentEvent::InstallGpuUpload(Box::new(GpuUpload {
                    ticket,
                    prepared: *source,
                    diagnostics,
                    upload_preparation,
                }));
            }
            WorkerEvent::GpuSpatialFailed {
                ticket,
                message,
                routing,
            } => {
                if self.ticket() == ticket {
                    return DocumentEvent::GpuFailed {
                        message,
                        refused: routing,
                    };
                }
            }
            WorkerEvent::ExportReady {
                export_id,
                recipe_revision,
                destination,
                report,
                processor,
                elapsed,
                ..
            } => self.export_ready(
                export_id,
                recipe_revision,
                &destination,
                &report,
                &processor,
                elapsed,
            ),
            WorkerEvent::NoiseProfileReady { result, .. } => {
                return DocumentEvent::NoiseEstimated {
                    recipe_changed: self.noise_profile_ready(result),
                };
            }
            WorkerEvent::CameraLookReady {
                camera_profile,
                result,
                ..
            } => {
                let changed = self.camera_look_ready(coordinator, &camera_profile, result);
                return DocumentEvent::queue_preview_if(changed);
            }
            WorkerEvent::PluginFault { message, .. } => {
                self.warning = Some(message);
                return DocumentEvent::PluginCrashed;
            }
            WorkerEvent::CommandFinished { run, result, .. } => {
                let failed = result.is_err();
                self.command_finished(run, result);
                if failed {
                    return DocumentEvent::PluginCrashed;
                }
            }
            WorkerEvent::Warning { message, .. } => self.warning = Some(message),
            WorkerEvent::Failed {
                job,
                revision,
                export_id,
                message,
                ..
            } => self.job_failed(job, revision, export_id, message),
            WorkerEvent::WorkerStopped { message } => self.worker_stopped(message),
            WorkerEvent::WhiteBalanceSampleReady { ticket, sample } => {
                let changed = self.white_balance_picked(ticket, Ok(sample));
                return DocumentEvent::queue_preview_if(changed);
            }
            WorkerEvent::WhiteBalanceSampleFailed { ticket, message } => {
                let changed = self.white_balance_picked(ticket, Err(message));
                return DocumentEvent::queue_preview_if(changed);
            }
            WorkerEvent::ColorMixerSampled { ticket, channel } => {
                if let Some(channel) = self.color_mixer_picked(ticket, channel) {
                    return DocumentEvent::MixerChannelPicked(channel);
                }
            }
            WorkerEvent::ToneSampled { ticket, input } => {
                if let Some(input) = self.tone_picked(ticket, input) {
                    return DocumentEvent::TonePicked(input);
                }
            }
            WorkerEvent::ColorRangeSampleReady {
                ticket,
                pick,
                sample,
            } => {
                return DocumentEvent::ColorRangePicked {
                    ticket,
                    pick,
                    sample: Ok(sample),
                };
            }
            WorkerEvent::ColorRangeSampleFailed { ticket, message } => {
                return DocumentEvent::ColorRangePicked {
                    ticket,
                    // What the pick was for does not matter any more.
                    pick: ColorPick::Replace,
                    sample: Err(message),
                };
            }
            WorkerEvent::RetouchSourceFound { id, source, .. } => {
                self.spot_source_found(id, source);
            }
            WorkerEvent::MaskOverlayReady {
                ticket,
                layer,
                overlay,
            } => {
                let policy = render_options.raw_crop_policy;
                let update = self.mask_overlay_ready(ticket, layer, *overlay, policy);
                return DocumentEvent::MaskTint(update);
            }
            WorkerEvent::MaskOverlayFailed { ticket, .. } => {
                return DocumentEvent::MaskTint(self.mask_overlay_failed(ticket));
            }
            WorkerEvent::HeadroomOverlayReady {
                ticket,
                headroom_stops,
                full_frame,
                overlay,
            } => {
                return DocumentEvent::HeadroomOverlay(self.headroom_overlay_ready(
                    ticket,
                    headroom_stops,
                    full_frame,
                    *overlay,
                ));
            }
            WorkerEvent::HeadroomOverlayFailed {
                ticket,
                headroom_stops,
                full_frame,
                message,
            } => {
                return DocumentEvent::HeadroomOverlay(self.headroom_overlay_failed(
                    ticket,
                    headroom_stops,
                    full_frame,
                    &message,
                ));
            }
            WorkerEvent::MaskProxyReady { ticket, proxy } => {
                return DocumentEvent::MaskProxyReady { ticket, proxy };
            }
            WorkerEvent::MaskProxyFailed { ticket, message } => {
                self.ai_mask_proxy_failed(ticket, message);
            }
            // The background neural pass finished; show it instead of the stand-in.
            WorkerEvent::NeuralDemosaicReady { .. } => {
                self.preview.neural_ready = true;
                return DocumentEvent::QueuePreview;
            }
        }
        DocumentEvent::Handled
    }

    /// A worker reported what a running job is doing.
    pub(super) fn job_progress(
        &mut self,
        job: JobKind,
        revision: Option<u64>,
        preview_ticket: Option<PreviewTicket>,
        export_id: Option<u64>,
        detail: String,
    ) {
        match job {
            JobKind::Open => self.open_status = Some(detail),
            JobKind::Preview => {
                if preview_ticket.is_some_and(|ticket| self.ticket() == ticket)
                    || (preview_ticket.is_none() && revision == Some(self.edits.revision()))
                {
                    self.preview.status = Some((self.edits.revision(), detail));
                }
            }
            JobKind::Comparison => {
                if let Some(comparison) = self.comparison.as_mut()
                    && preview_ticket.is_some_and(|ticket| comparison.accepts(ticket))
                {
                    comparison.job_report(revision, Some(detail));
                }
            }
            JobKind::Export => {
                if let Some(activity) = self.export_status.as_mut()
                    && export_id == Some(activity.id)
                {
                    activity.detail = detail;
                }
            }
        }
    }

    /// The file's metadata was read. A photo without saved edits rebuilds its
    /// default recipe from it, as long as nothing was edited meanwhile.
    pub(super) fn metadata_ready(&mut self, info: RawFileInfo) {
        self.info = Some(info);
        if self.initialize_white_balance_from_metadata {
            self.initialize_white_balance_from_metadata = false;
            if !self.edits.is_dirty() {
                let recipe = self.default_recipe();
                self.edits.replace_clean_baseline(recipe);
            }
        }
    }

    /// The RAW frame is decoded; the document can be rendered.
    pub(super) fn raw_ready(&mut self, frame: Arc<RawFrame>) {
        self.info = Some(frame.info.clone());
        self.frame = Some(frame);
        self.open_status = None;
    }

    /// Accept a completed CPU preview frame from the worker. Returns whether
    /// it is one to show.
    pub(super) fn install_cpu_frame(
        &mut self,
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        histogram: Histogram,
        diagnostics: WorkerPreviewDiagnostics,
    ) -> bool {
        if !self.preview.install_cpu_frame(
            self.edits.revision(),
            ticket,
            resolution,
            histogram,
            diagnostics,
        ) {
            return false;
        }
        self.error = None;
        true
    }

    /// An export finished. One the document no longer tracks is dropped.
    pub(super) fn export_ready(
        &mut self,
        export_id: u64,
        recipe_revision: u64,
        destination: &Path,
        report: &ExportReport,
        processor: &Processor,
        elapsed: Duration,
    ) {
        if self.export_status.as_ref().map(|job| job.id) != Some(export_id) {
            return;
        }
        self.export_status = None;
        self.error = None;
        self.notice = Some(format!(
            "Exported revision {recipe_revision} as {}-bit {}×{} ({} bytes) to {} in {:.2} s on {processor}.",
            report.bit_depth.bits(),
            report.width,
            report.height,
            report.bytes_written,
            destination.display(),
            elapsed.as_secs_f64()
        ));
    }

    /// Remember an export that was handed to the worker.
    pub fn export_started(&mut self, activity: ExportActivity) {
        self.export_status = Some(activity);
    }

    /// A job failed. A failure of a superseded preview or export is dropped.
    pub(super) fn job_failed(
        &mut self,
        job: JobKind,
        revision: Option<u64>,
        export_id: Option<u64>,
        message: String,
    ) {
        let current = match job {
            JobKind::Open => {
                self.open_status = None;
                true
            }
            JobKind::Preview => {
                let current = revision == Some(self.edits.revision());
                if current {
                    self.preview.status = None;
                }
                current
            }
            JobKind::Comparison => {
                // The edit stays usable: report it as a warning, not an error.
                if self
                    .comparison
                    .as_mut()
                    .is_some_and(|comparison| comparison.render_failed(revision, &message))
                {
                    self.warn_about_comparison(&message);
                }
                return;
            }
            JobKind::Export => {
                let current = self.export_status.as_ref().map(|job| job.id) == export_id;
                if current {
                    self.export_status = None;
                }
                current
            }
        };
        if current {
            self.error = Some(message);
        }
    }

    /// The worker thread died: every job of the document is gone.
    pub(super) fn worker_stopped(&mut self, message: String) {
        self.open_status = None;
        self.preview.status = None;
        self.headroom_overlay.clear_in_flight();
        self.placed_spots = Default::default();
        if let Some(comparison) = self.comparison.as_mut() {
            comparison.worker_stopped();
        }
        if let Some(candidate) = self.candidate.as_mut() {
            candidate.worker_stopped(message.clone());
        }
        self.export_status = None;
        self.error = Some(message);
    }

    /// Turn the sampled camera RGB into the document's white balance. Returns
    /// whether the recipe changed, so the caller must queue a preview.
    pub(super) fn apply_white_balance_sample(&mut self, sample: [f32; 3]) -> bool {
        let Some(resolved) = self.as_shot_color() else {
            self.error =
                Some("The RAW file did not provide a usable camera color calibration".to_owned());
            return false;
        };
        let as_shot = self
            .frame
            .as_ref()
            .map(|frame| frame.info.as_shot_white_balance)
            .or_else(|| self.info.as_ref().map(|info| info.as_shot_white_balance));
        let Some(balance) =
            white_balance_from_camera_sample(sample, resolved.unbalanced_camera_to_xyz, as_shot)
        else {
            self.error = Some(
                "That sample could not be represented by the available white-balance range"
                    .to_owned(),
            );
            return false;
        };
        let mut next = self.edits.recipe().clone();
        next.color.white_balance = balance;
        let changed = self.edits.set_discrete(next);
        self.notice = None;
        self.error = None;
        changed
    }
}

#[cfg(test)]
mod tests;
