//! Rendering the **Before** of a comparison from the resident GPU source of the edit.
//!
//! The before shares the edit's framing, reconstruction and detail settings
//! (`rohditor_core::before_recipe`), so the camera-native source that the edit is rendered from
//! usually serves it too. The render is then one more color pass with another recipe: nothing is
//! decoded, developed or uploaded, and the edit's source and frame stay as they are.
//!
//! Where that source does not fit, the answer says why and the CPU worker renders the before. A
//! failure here never touches the edit or switches the GPU off: if the device is gone, the next
//! render of the edit finds out and falls back ([`PreviewRuntime::handle_gpu_failure`]).

use rohditor_core::cpu_only_stage_reason;
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_gpu::{GpuPreviewFrame, GpuPreviewSource};
use tracing::warn;

use super::gpu::{GpuDocumentPreview, GpuDocumentSource};
use super::routing::{BaseDemosaic, gpu_base_algorithm_matches, gpu_supports_recipe};
use super::runtime::resident_worker_diagnostics;
use super::{DocumentPreview, DocumentPreviewDiagnostics, PreviewRequest, PreviewRuntime};
use crate::coordinator::{PreviewResolution, RenderCoordinator};
use crate::document::PreviewTicket;

/// The outcome of [`PreviewRuntime::render_shared`].
pub(super) enum SharedRender {
    Rendered(Box<SharedFrame>),
    /// The edit's source is being prepared: ask again when the edit's preview arrived or failed.
    Awaited,
    /// The CPU must render it. Says why, unless there is no GPU at all.
    Unavailable(Option<String>),
}

/// A frame rendered from the source of the edit.
pub(super) struct SharedFrame {
    demosaic: BaseDemosaic,
    pub(super) frame: GpuPreviewFrame,
    pub(super) diagnostics: DocumentPreviewDiagnostics,
}

impl SharedFrame {
    pub(super) fn into_document_preview(self, ticket: PreviewTicket) -> GpuDocumentPreview {
        GpuDocumentPreview {
            ticket,
            demosaic: self.demosaic,
            resolution: PreviewResolution::Fit,
            source: GpuDocumentSource::Shared,
            frame: self.frame,
        }
    }
}

/// What the edit's preview has for the before.
enum EditedSource<'a> {
    Resident(&'a GpuPreviewSource, BaseDemosaic),
    Awaited,
    Unavailable(String),
}

impl PreviewRuntime {
    /// Render `request`, the before of `edited`, from the source that `edited` is rendered from.
    /// `edited_recipe` is the current recipe of the edit.
    pub(super) fn render_shared(
        &mut self,
        coordinator: &RenderCoordinator,
        edited: &DocumentPreview,
        edited_recipe: &EditRecipe,
        request: &PreviewRequest,
    ) -> SharedRender {
        let Some(runtime) = self.gpu.as_mut() else {
            return SharedRender::Unavailable(None);
        };
        let requested = coordinator
            .resolve_demosaic(&request.recipe, request.options.render)
            .algorithm;
        let (source, demosaic) = match edited_source(edited, edited_recipe, request, requested) {
            EditedSource::Resident(source, demosaic) => (source, demosaic),
            EditedSource::Awaited => return SharedRender::Awaited,
            EditedSource::Unavailable(reason) => return SharedRender::Unavailable(Some(reason)),
        };
        let (luts, _) = coordinator.luts().load_for(&request.recipe);
        let rendered = runtime.processor_with_luts(luts).render(
            source,
            &request.recipe,
            request.options.render.output_policy,
            None,
        );
        match rendered {
            Ok(frame) => {
                // The before is only shown: what it holds must not push the edit out of the
                // memory budget.
                let frame = frame.into_display_only();
                let worker =
                    resident_worker_diagnostics(None, demosaic.algorithm, frame.submission_time());
                SharedRender::Rendered(Box::new(SharedFrame {
                    demosaic,
                    diagnostics: DocumentPreviewDiagnostics::gpu(
                        worker,
                        None,
                        &GpuDocumentSource::Shared,
                        &frame,
                    ),
                    frame,
                }))
            }
            Err(error) => {
                warn!(%error, "the GPU could not render the comparison");
                SharedRender::Unavailable(Some(format!("the GPU could not render it ({error})")))
            }
        }
    }
}

/// The source of `edited` if it can serve `request`, whose photo asks for the demosaic
/// `requested`, or why it cannot.
fn edited_source<'a>(
    edited: &'a DocumentPreview,
    edited_recipe: &EditRecipe,
    request: &PreviewRequest,
    requested: DemosaicAlgorithm,
) -> EditedSource<'a> {
    let unavailable = |reason: &str| EditedSource::Unavailable(reason.to_owned());
    if let Some(reason) = cpu_only_stage_reason(&request.recipe) {
        return unavailable(reason);
    }
    let resident = edited.gpu.as_ref().and_then(|gpu| match &gpu.source {
        GpuDocumentSource::Reduced(source) => Some((&**source, gpu.demosaic)),
        GpuDocumentSource::Full { .. } | GpuDocumentSource::Shared => None,
    });
    if let Some((source, demosaic)) = resident
        && gpu_base_algorithm_matches(demosaic, requested, edited.neural_ready)
        && source.matches_recipe(&request.recipe)
        && source.optics_matches_recipe(&request.recipe.optics)
    {
        return EditedSource::Resident(source, demosaic);
    }
    if edited.source_scale_requested {
        return unavailable("the edit is shown at Source 1:1, without a fitted GPU source");
    }
    if !gpu_supports_recipe(edited_recipe) || edited.gpu_refusal_reason(edited_recipe).is_some() {
        return unavailable("the CPU renders the edit");
    }
    // Also a source that does not match may be about to be replaced.
    if edited.status.is_some() {
        return EditedSource::Awaited;
    }
    match resident {
        Some((source, _)) => unavailable(mismatch(source, edited_recipe, &request.recipe)),
        None => unavailable("the CPU renders the edit"),
    }
}

/// Which setting keeps the `source` of the edit from serving the before.
fn mismatch(source: &GpuPreviewSource, edited: &EditRecipe, before: &EditRecipe) -> &'static str {
    if !(edited.retouch.active_spots()).eq(before.retouch.active_spots()) {
        "the edit and the before have different retouch spots"
    } else if !source.supports_dynamic_white_balance()
        && (edited.color.white_balance != before.color.white_balance
            || edited.color.camera_profile != before.color.camera_profile)
    {
        "the GPU source of the edit is made for its white balance and camera profile"
    } else {
        "the GPU source of the edit was developed with other settings"
    }
}
