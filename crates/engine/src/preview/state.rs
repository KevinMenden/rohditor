//! Per-document preview state: request identity, resident GPU frame, histogram.
//!
//! A frontend keeps one [`DocumentPreview`] per open document. It owns what
//! guards asynchronous results (ticket sequence and intent), the resident GPU
//! source and frame, and the histogram, so every frontend applies the same
//! revision rules. Rendering is driven through [`super::PreviewRuntime`].

use std::borrow::Cow;
use std::time::{Duration, Instant};

use rohditor_core::Histogram;
use rohditor_edit::{DemosaicMethod, EditRecipe};

use super::copy::{CopiedFrame, PendingCopy};
use super::gpu::GpuDocumentPreview;
use super::histogram::PendingGpuHistogram;
use super::routing::{GpuRefusal, gpu_supports_recipe, preview_intent_matches_resolution};
use super::{DocumentPreviewDiagnostics, PreviewRequest, PreviewSource};
use crate::coordinator::{PreviewResolution, WorkerPreviewDiagnostics};
use crate::document::{PreviewIntent, PreviewLane, PreviewTicket};
use crate::view::ViewState;

/// Least time between the starts of two histogram readbacks, so a drag does
/// not read back every frame.
const GPU_HISTOGRAM_INTERVAL: Duration = Duration::from_millis(33);

/// The GPU display texture a frontend should be showing.
pub struct GpuDisplay<'a> {
    /// Oriented display texture; the frontend registers it with its toolkit.
    pub view: &'a wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

pub struct DocumentPreview {
    document_id: u64,
    lane: PreviewLane,
    sequence: u64,
    intent: PreviewIntent,
    pub(super) gpu: Option<GpuDocumentPreview>,
    /// The last request the GPU could not take, and why.
    pub(super) gpu_refusal: Option<(GpuRefusal, String)>,
    /// Bumped whenever the GPU display texture changed or went away, so a
    /// frontend re-registers it only when needed.
    display_generation: u64,
    pub(super) pending_histogram: Option<PendingGpuHistogram>,
    pub(super) histogram_due: Option<(PreviewTicket, Instant)>,
    /// When the last histogram readback started.
    pub(super) histogram_started: Option<Instant>,
    /// The copy of the displayed frame in flight, for a frontend that shows copies.
    pub(super) pending_copy: Option<PendingCopy>,
    /// What the last finished copy was of.
    pub(super) copied: Option<CopiedFrame>,
    /// Source 1:1 inspection is requested instead of the fitted preview.
    pub source_scale_requested: bool,
    /// The photo is to be shown without its crop, for a tool that frames it.
    full_frame_requested: bool,
    /// The displayed frame was rendered that way.
    full_frame_shown: bool,
    /// The background neural demosaic has finished, so a classic stand-in
    /// base no longer counts as current.
    pub neural_ready: bool,
    /// Content hash of the neural model that the last request named.
    neural_model: Option<String>,
    /// The last request ran the plugin edits at a reduced size.
    pub(super) plugins_reduced: bool,
    /// While editing this may be a few frames older than the displayed one.
    pub histogram: Option<Histogram>,
    /// The recipe revision `histogram` belongs to. Cleared while a newer
    /// revision renders, so an old graph is never used as Auto Tone input.
    pub histogram_revision: Option<u64>,
    /// Revision and description of the preview work in flight.
    pub status: Option<(u64, String)>,
    pub last_time: Option<Duration>,
    pub diagnostics: Option<DocumentPreviewDiagnostics>,
    /// Where the displayed frame came from.
    pub source: Option<PreviewSource>,
    pub view: ViewState,
}

impl DocumentPreview {
    /// The preview of the document's current edit.
    pub fn new(document_id: u64) -> Self {
        Self::for_lane(document_id, PreviewLane::Edited)
    }

    /// The preview of one of the document's lanes. Only the edited lane reads
    /// its histogram back; the other lanes are only looked at.
    pub fn for_lane(document_id: u64, lane: PreviewLane) -> Self {
        Self {
            document_id,
            lane,
            sequence: 0,
            intent: PreviewIntent::CommittedFit,
            gpu: None,
            gpu_refusal: None,
            display_generation: 0,
            pending_histogram: None,
            histogram_due: None,
            histogram_started: None,
            pending_copy: None,
            copied: None,
            source_scale_requested: false,
            full_frame_requested: false,
            full_frame_shown: false,
            neural_ready: false,
            neural_model: None,
            plugins_reduced: false,
            histogram: None,
            histogram_revision: None,
            status: None,
            last_time: None,
            diagnostics: None,
            source: None,
            view: ViewState::default(),
        }
    }

    pub const fn document_id(&self) -> u64 {
        self.document_id
    }

    pub const fn lane(&self) -> PreviewLane {
        self.lane
    }

    pub const fn intent(&self) -> PreviewIntent {
        self.intent
    }

    /// The identity of the presentation expected right now at `revision`.
    pub const fn ticket(&self, revision: u64) -> PreviewTicket {
        PreviewTicket {
            document_id: self.document_id,
            lane: self.lane,
            revision,
            sequence: self.sequence,
        }
    }

    /// Start a new presentation request, invalidating every older result.
    pub fn begin_request(&mut self, revision: u64, intent: PreviewIntent) -> PreviewTicket {
        self.sequence = self.sequence.saturating_add(1);
        self.intent = intent;
        self.ticket(revision)
    }

    /// Whether a result carrying `ticket` still answers the current request.
    pub fn accepts(&self, revision: u64, ticket: PreviewTicket, intent: PreviewIntent) -> bool {
        ticket.is_current(self.document_id, self.lane, revision, self.sequence)
            && self.intent == intent
    }

    /// Whether a prepared GPU source for `ticket` may still be adopted: it must
    /// be the current request, answer the fit/1:1 mode, and the GPU must be able
    /// to render the current recipe.
    pub fn gpu_upload_matches(
        &self,
        revision: u64,
        ticket: PreviewTicket,
        recipe: &EditRecipe,
    ) -> bool {
        self.ticket(revision) == ticket
            && preview_intent_matches_resolution(
                self.intent,
                if self.source_scale_requested {
                    PreviewResolution::SourceScale
                } else {
                    PreviewResolution::Fit
                },
            )
            && gpu_supports_recipe(recipe)
    }

    /// Call it with the recipe of every request: what was developed with the model that an edit
    /// named before does not show one that names another.
    pub(super) fn follow_neural_model(&mut self, recipe: &EditRecipe) {
        let named = (recipe.demosaic.as_ref())
            .and_then(DemosaicMethod::neural_model)
            .map(|model| &model.content_hash);
        if self.neural_model.as_ref() != named {
            self.neural_model = named.cloned();
            self.neural_model_changed();
        }
    }

    /// Another neural model develops the photo from now on, or none does any more. The caller must
    /// queue a preview; until it arrives, the shown frame stays.
    pub fn neural_model_changed(&mut self) {
        self.neural_ready = false;
        if let Some(gpu) = &mut self.gpu {
            gpu.demosaic.neural_model_changed();
        }
    }

    /// Why the GPU cannot take `recipe`, if it said so for the same memory needs before.
    pub(super) fn gpu_refusal_reason(&self, recipe: &EditRecipe) -> Option<&str> {
        self.gpu_refusal
            .as_ref()
            .filter(|(refusal, _)| *refusal == GpuRefusal::new(recipe, self.source_scale_requested))
            .map(|(_, reason)| reason.as_str())
    }

    /// Show the whole photo in the viewport. Returns whether Source 1:1 was
    /// on, in which case the caller must queue a fitted preview.
    #[must_use = "leaving Source 1:1 needs a new preview"]
    pub fn request_fit(&mut self) -> bool {
        let was_source_scale = std::mem::take(&mut self.source_scale_requested);
        self.view.fit();
        was_source_scale
    }

    /// Show the photo without its crop, whatever the recipe says, or stop doing
    /// so. The caller must queue a preview when it changes; until that arrives
    /// [`Self::full_frame_shown`] does not follow.
    pub fn request_full_frame(&mut self, full_frame: bool) {
        self.full_frame_requested = full_frame;
        if full_frame {
            self.source_scale_requested = false;
            self.view.fit();
        }
    }

    /// Whether the photo is to be shown without its crop.
    pub const fn full_frame_requested(&self) -> bool {
        self.full_frame_requested
    }

    /// Whether the last request ran the plugin edits at a reduced size, so that an exact preview
    /// has to follow once the gesture ends.
    pub const fn plugins_reduced(&self) -> bool {
        self.plugins_reduced
    }

    /// Whether the displayed frame is the whole photo, without its crop.
    pub const fn full_frame_shown(&self) -> bool {
        self.full_frame_shown
    }

    /// The request as it is to be rendered.
    pub(super) fn presented<'a>(&self, request: &'a PreviewRequest) -> Cow<'a, PreviewRequest> {
        if !self.full_frame_requested || request.recipe.geometry.crop.is_none() {
            return Cow::Borrowed(request);
        }
        let mut request = request.clone();
        request.recipe.geometry.crop = None;
        Cow::Owned(request)
    }

    /// Accept a completed CPU preview frame from the worker and update preview
    /// state.
    ///
    /// Rejects frames superseded by a resident GPU frame for the same ticket,
    /// frames whose resolution no longer matches the fit / Source 1:1 request,
    /// and stale tickets. Returns whether the frontend should display the
    /// frame's pixels.
    pub fn install_cpu_frame(
        &mut self,
        revision: u64,
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        histogram: Histogram,
        diagnostics: WorkerPreviewDiagnostics,
    ) -> bool {
        let gpu_ticket = self.gpu.as_ref().map(|gpu| gpu.ticket);
        self.install_cpu_frame_inner(
            revision,
            ticket,
            resolution,
            histogram,
            diagnostics,
            gpu_ticket,
        )
    }

    fn install_cpu_frame_inner(
        &mut self,
        revision: u64,
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        histogram: Histogram,
        diagnostics: WorkerPreviewDiagnostics,
        resident_gpu_ticket: Option<PreviewTicket>,
    ) -> bool {
        let source_scale = resolution == PreviewResolution::SourceScale;
        // A fit frame is stale once 1:1 was asked for, and the other way round.
        let intent = if source_scale {
            PreviewIntent::SourceScale
        } else {
            PreviewIntent::CommittedFit
        };
        let superseded = !source_scale && resident_gpu_ticket == Some(ticket);
        if superseded
            || self.source_scale_requested != source_scale
            || !self.accepts(revision, ticket, intent)
        {
            return false;
        }
        self.release_gpu();
        let previous_source = self.source;
        self.source = Some(if source_scale {
            PreviewSource::OneToOneCpu
        } else {
            PreviewSource::developed(diagnostics.algorithm, false)
        });
        if source_scale {
            self.view.source_scale_frame_ready(previous_source);
        }
        self.cpu_frame_installed(histogram, ticket.revision);
        self.status = None;
        self.last_time = Some(diagnostics.timings.total);
        self.diagnostics = Some(DocumentPreviewDiagnostics::cpu(diagnostics));
        true
    }

    /// The frontend shows a CPU frame that answers the current request.
    pub fn cpu_frame_installed(&mut self, histogram: Histogram, revision: u64) {
        self.full_frame_shown = self.full_frame_requested;
        // Auto Tone and the graph are about the cropped photo.
        if !self.full_frame_shown {
            self.histogram = Some(histogram);
            self.histogram_revision = Some(revision);
        }
    }

    /// Ask for Source 1:1: one photo pixel per device pixel. Returns whether
    /// the mode changed, in which case the caller must queue a source-scale
    /// preview. The view only jumps to 100% when a source-scale frame is
    /// already on screen; otherwise it follows when that frame arrives (see
    /// [`ViewState::source_scale_frame_ready`]). Not while the whole photo is
    /// being framed.
    #[must_use = "entering Source 1:1 needs a new preview"]
    pub fn request_actual_size(&mut self) -> bool {
        if self.full_frame_requested {
            return false;
        }
        let changed = !std::mem::replace(&mut self.source_scale_requested, true);
        if self.source.is_some_and(PreviewSource::is_source_scale) {
            self.view.actual_size();
        }
        changed
    }

    pub const fn gpu(&self) -> Option<&GpuDocumentPreview> {
        self.gpu.as_ref()
    }

    pub const fn display_generation(&self) -> u64 {
        self.display_generation
    }

    /// The GPU display texture, when the displayed frame is a GPU frame.
    pub fn gpu_display(&self) -> Option<GpuDisplay<'_>> {
        let frame = &self.gpu.as_ref()?.frame;
        let (width, height) = frame.output_dimensions();
        Some(GpuDisplay {
            view: frame.display_view(),
            width,
            height,
        })
    }

    /// Drop the resident GPU source and frame. The displayed frame goes with
    /// them when it was a GPU frame; a CPU frame stays.
    pub fn release_gpu(&mut self) {
        self.pending_histogram = None;
        self.histogram_due = None;
        // A copy of the GPU frame must not replace the frame that follows.
        self.pending_copy = None;
        self.copied = None;
        let had_gpu_frame = self.gpu.take().is_some();
        let displayed_gpu = self.source.is_some_and(PreviewSource::is_gpu);
        if displayed_gpu {
            self.full_frame_shown = false;
            self.source = None;
        }
        // A GPU frame that was on screen needs its texture released, even when
        // the resident source was already taken by a failed render.
        if had_gpu_frame || displayed_gpu {
            self.mark_display_changed();
        }
    }

    /// Record completion times of the GPU work once the queue reports them.
    /// Returns `true` while the completion is still outstanding.
    pub fn refresh_queue_completion(&mut self) -> bool {
        let Some(preview) = self.gpu.as_ref() else {
            return false;
        };
        let Some(diagnostics) = self.diagnostics.as_mut() else {
            return false;
        };
        if diagnostics.gpu_queue_completion.is_some() {
            return false;
        }
        if let Some(completion) = preview.frame.queue_completion_time() {
            diagnostics.gpu_queue_completion = Some(completion);
            self.last_time = Some(completion);
            false
        } else {
            true
        }
    }

    pub(super) fn mark_display_changed(&mut self) {
        self.display_generation = self.display_generation.wrapping_add(1);
    }

    /// Install a GPU frame as the displayed preview. The histogram readback is
    /// scheduled for fit frames, or whenever `histogram_always` is set.
    pub(super) fn install_gpu(&mut self, preview: GpuDocumentPreview, histogram_always: bool) {
        let ticket = preview.ticket;
        let resolution = preview.resolution;
        let algorithm = preview.demosaic.algorithm;
        self.gpu = Some(preview);
        self.mark_display_changed();
        let due = next_histogram(Instant::now(), self.histogram_started);
        self.full_frame_shown = self.full_frame_requested;
        let wanted = resolution == PreviewResolution::Fit
            && !self.full_frame_shown
            && self.lane == PreviewLane::Edited;
        self.histogram_due = (wanted || histogram_always).then_some((ticket, due));
        self.source = Some(if resolution == PreviewResolution::SourceScale {
            PreviewSource::OneToOneGpu
        } else {
            PreviewSource::developed(algorithm, true)
        });
        self.status = None;
    }
}

/// When the readback of a frame rendered `now` starts. Deliberately not a
/// debounce: a drag renders frames faster than any pause would end.
fn next_histogram(now: Instant, last_started: Option<Instant>) -> Instant {
    last_started.map_or(now, |started| now.max(started + GPU_HISTOGRAM_INTERVAL))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::EditSession;

    #[test]
    fn gpu_upload_guard_requires_the_current_revision_and_supported_recipe() {
        let mut edits = EditSession::from_saved(EditRecipe::default());
        let preview = DocumentPreview::new(7);
        let ticket = preview.ticket(edits.revision());
        assert!(preview.gpu_upload_matches(edits.revision(), ticket, edits.recipe()));

        let mut recipe = edits.recipe().clone();
        recipe.color.hsl.channels[0].saturation = 0.2;
        assert!(edits.set_discrete(recipe));
        assert!(!preview.gpu_upload_matches(edits.revision(), ticket, edits.recipe()));
        let current = preview.ticket(edits.revision());
        assert!(preview.gpu_upload_matches(edits.revision(), current, edits.recipe()));

        let mut recipe = edits.recipe().clone();
        recipe.color.hsl = Default::default();
        assert!(edits.set_discrete(recipe));
        let latest = preview.ticket(edits.revision());
        assert!(preview.gpu_upload_matches(edits.revision(), latest, edits.recipe()));
        assert!(!preview.gpu_upload_matches(edits.revision(), current, edits.recipe()));
    }

    #[test]
    fn a_refusal_lasts_until_the_memory_needs_of_the_recipe_change() {
        let mut preview = DocumentPreview::new(5);
        let mut recipe = EditRecipe::default();
        recipe.retouch.spots.push(rohditor_edit::RetouchSpot {
            mode: rohditor_edit::RetouchMode::Heal,
            points: vec![rohditor_edit::MaskPoint { x: 0.5, y: 0.5 }],
            radius: 0.2,
            feather: 0.5,
            opacity: 1.0,
            source_offset: rohditor_edit::MaskPoint { x: 0.2, y: 0.0 },
        });
        assert_eq!(preview.gpu_refusal_reason(&recipe), None);
        preview.source_scale_requested = true;
        preview.gpu_refusal = Some((GpuRefusal::new(&recipe, true), "too big".to_owned()));
        assert_eq!(preview.gpu_refusal_reason(&recipe), Some("too big"));

        let mut edited = recipe.clone();
        edited.light.exposure_ev = 1.0;
        edited.color.saturation = 0.4;
        assert_eq!(preview.gpu_refusal_reason(&edited), Some("too big"));

        let mut cropped = edited.clone();
        cropped.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
            left: 0.2,
            top: 0.2,
            right: 0.8,
            bottom: 0.8,
        });
        assert_eq!(preview.gpu_refusal_reason(&cropped), None);

        let mut smaller = edited.clone();
        smaller.retouch.spots[0].radius = 0.05;
        assert_eq!(preview.gpu_refusal_reason(&smaller), None);
        preview.source_scale_requested = false;
        assert_eq!(preview.gpu_refusal_reason(&edited), None);

        let mut brushed = recipe.clone();
        brushed.local.layers.push(rohditor_edit::MaskLayer {
            id: 1,
            name: "Sky".to_owned(),
            enabled: true,
            opacity: 1.0,
            components: vec![rohditor_edit::MaskComponent {
                mode: rohditor_edit::MaskMode::Add,
                invert: false,
                shape: rohditor_edit::MaskShape::Brush(rohditor_edit::BrushMask {
                    strokes: vec![rohditor_edit::BrushStroke {
                        points: vec![rohditor_edit::MaskPoint { x: 0.5, y: 0.5 }],
                        radius: 0.1,
                        feather: 0.5,
                        flow: 1.0,
                        erase: false,
                    }],
                }),
            }],
            refine: Default::default(),
            settings: rohditor_edit::LocalSettings {
                exposure_ev: 1.0,
                ..Default::default()
            },
        });
        preview.gpu_refusal = Some((GpuRefusal::new(&brushed, false), "too big".to_owned()));
        assert_eq!(preview.gpu_refusal_reason(&brushed), Some("too big"));
        assert_eq!(preview.gpu_refusal_reason(&recipe), None);

        // Moving a presence slider changes nothing, clearing it frees its plane.
        let mut clearer = recipe.clone();
        clearer.presence.clarity = 0.5;
        preview.gpu_refusal = Some((GpuRefusal::new(&clearer, false), "too big".to_owned()));
        clearer.presence.clarity = 0.7;
        assert_eq!(preview.gpu_refusal_reason(&clearer), Some("too big"));
        assert_eq!(preview.gpu_refusal_reason(&recipe), None);

        // So does the slider of a local detail setting, which has its own copy of the photo.
        let mut denoised = brushed.clone();
        denoised.local.layers[0].settings.detail.luminance_noise = 0.5;
        preview.gpu_refusal = Some((GpuRefusal::new(&denoised, false), "too big".to_owned()));
        assert_eq!(preview.gpu_refusal_reason(&brushed), None);
        denoised.local.layers[0].settings.detail.luminance_noise = 0.7;
        assert_eq!(preview.gpu_refusal_reason(&denoised), Some("too big"));
    }

    #[test]
    fn a_comparison_ticket_never_answers_the_edit_and_vice_versa() {
        let recipe = EditRecipe::default();
        let mut edited = DocumentPreview::new(5);
        let mut comparison = DocumentPreview::for_lane(5, PreviewLane::Comparison);
        // Same document, revision and sequence: only the lane differs.
        let edit_ticket = edited.begin_request(2, PreviewIntent::CommittedFit);
        let comparison_ticket = comparison.begin_request(2, PreviewIntent::CommittedFit);
        assert_eq!(edit_ticket.sequence, comparison_ticket.sequence);
        assert_eq!(edit_ticket.revision, comparison_ticket.revision);
        assert_eq!(comparison_ticket.lane, PreviewLane::Comparison);

        let intent = PreviewIntent::CommittedFit;
        assert!(edited.accepts(2, edit_ticket, intent));
        assert!(!edited.accepts(2, comparison_ticket, intent));
        assert!(comparison.accepts(2, comparison_ticket, intent));
        assert!(!comparison.accepts(2, edit_ticket, intent));

        assert!(edited.gpu_upload_matches(2, edit_ticket, &recipe));
        assert!(!edited.gpu_upload_matches(2, comparison_ticket, &recipe));
        assert!(comparison.gpu_upload_matches(2, comparison_ticket, &recipe));
        assert!(!comparison.gpu_upload_matches(2, edit_ticket, &recipe));
    }

    #[test]
    fn actual_size_waits_for_the_source_scale_frame_before_zooming() {
        let mut preview = DocumentPreview::new(1);
        preview.source = Some(PreviewSource::HighQualityCpu);
        preview
            .view
            .pan_by(0.5, [800.0, 600.0], [1_000.0, 1_000.0], [12.0, 8.0]);

        assert!(preview.request_actual_size(), "the mode changed");
        assert!(preview.source_scale_requested);
        assert!(
            !preview.view.is_actual_size(),
            "the fitted frame is still shown"
        );
        assert!(
            !preview.request_actual_size(),
            "asking again changes nothing"
        );

        // The frame arrives: the view enters 100% once.
        let previous = preview.source.replace(PreviewSource::OneToOneCpu);
        preview.view.source_scale_frame_ready(previous);
        assert!(preview.view.is_actual_size());
    }

    #[test]
    fn actual_size_again_recentres_an_already_shown_source_scale_frame() {
        let mut preview = DocumentPreview::new(1);
        preview.source = Some(PreviewSource::OneToOneGpu);
        preview.source_scale_requested = true;
        preview
            .view
            .pan_by(1.0, [800.0, 600.0], [2_000.0, 1_000.0], [90.0, -40.0]);

        assert!(!preview.request_actual_size());
        assert!(preview.view.is_actual_size());
        assert_eq!(preview.view.pan(), [0.0, 0.0]);
    }

    #[test]
    fn fit_leaves_source_scale_and_reports_that_a_new_preview_is_needed() {
        let mut preview = DocumentPreview::new(1);
        assert!(!preview.request_fit(), "already fitted: nothing to render");

        preview.source_scale_requested = true;
        assert!(preview.request_fit());
        assert!(!preview.source_scale_requested);
        assert!(preview.view.is_fit());
    }

    #[test]
    fn a_new_request_rejects_results_of_the_previous_one() {
        let mut preview = DocumentPreview::new(3);
        let first = preview.begin_request(5, PreviewIntent::CommittedFit);
        assert!(preview.accepts(5, first, PreviewIntent::CommittedFit));
        assert!(!preview.accepts(5, first, PreviewIntent::SourceScale));

        // Same revision, new presentation: a full frame must not be answered
        // by the earlier, cropped result.
        preview.request_full_frame(true);
        let second = preview.begin_request(5, PreviewIntent::CommittedFit);
        assert!(!preview.accepts(5, first, PreviewIntent::CommittedFit));
        assert!(preview.accepts(5, second, PreviewIntent::CommittedFit));
        assert!(!preview.accepts(6, second, PreviewIntent::CommittedFit));
    }

    #[test]
    fn a_full_frame_request_drops_the_crop_and_excludes_source_scale() {
        let mut recipe = EditRecipe::default();
        recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.7,
            bottom: 0.9,
        });
        let request = PreviewRequest {
            frame: None,
            recipe,
            revision: 4,
            options: Default::default(),
            plugins: rohditor_core::PluginSet::default(),
            dragging: false,
            histogram_always: false,
        };
        let mut preview = DocumentPreview::new(1);
        preview.source_scale_requested = true;
        assert_eq!(preview.presented(&request).recipe, request.recipe);

        preview.request_full_frame(true);
        assert!(!preview.source_scale_requested && preview.view.is_fit());
        assert!(!preview.request_actual_size());
        assert!(!preview.source_scale_requested);
        assert_eq!(preview.presented(&request).recipe.geometry.crop, None);
        assert!(!preview.full_frame_shown(), "the old frame is still shown");
        preview.cpu_frame_installed(Histogram::default(), 4);
        assert!(preview.full_frame_shown());
        assert_eq!(preview.histogram_revision, None);

        preview.request_full_frame(false);
        assert_eq!(preview.presented(&request).recipe, request.recipe);
        assert!(
            preview.full_frame_shown(),
            "until the cropped frame arrives"
        );
        preview.cpu_frame_installed(Histogram::default(), 4);
        assert!(!preview.full_frame_shown());
        assert_eq!(preview.histogram_revision, Some(4));
    }

    #[test]
    fn frames_of_a_drag_do_not_postpone_the_histogram() {
        let start = Instant::now();
        assert_eq!(next_histogram(start, None), start);
        let due = start + GPU_HISTOGRAM_INTERVAL;
        for frame in [1, 16, 32] {
            let now = start + Duration::from_millis(frame);
            assert_eq!(next_histogram(now, Some(start)), due);
        }
        let later = start + Duration::from_secs(1);
        assert_eq!(next_histogram(later, Some(start)), later);
    }

    #[test]
    fn releasing_a_cpu_frame_keeps_the_displayed_source() {
        let mut preview = DocumentPreview::new(1);
        preview.source = Some(PreviewSource::FastCpu);
        preview.release_gpu();
        assert_eq!(preview.source, Some(PreviewSource::FastCpu));
        assert_eq!(preview.display_generation(), 0);

        preview.source = Some(PreviewSource::HighQualityGpu);
        preview.release_gpu();
        assert_eq!(preview.source, None);
    }

    fn cpu_diagnostics(resolution: PreviewResolution) -> WorkerPreviewDiagnostics {
        let mut diagnostics = WorkerPreviewDiagnostics::new(
            crate::coordinator::PreviewBackend::Cpu,
            resolution,
            rohditor_demosaic::DemosaicAlgorithm::Rcd,
            crate::preview_cache::PreviewCacheHits::default(),
        );
        diagnostics.timings.total = Duration::from_millis(12);
        diagnostics
    }

    #[test]
    fn install_cpu_frame_updates_state_and_rejects_stale_fit_after_source_scale() {
        let mut preview = DocumentPreview::new(4);
        let fit_ticket = preview.begin_request(2, PreviewIntent::CommittedFit);
        preview.status = Some((2, "rendering".to_owned()));

        assert!(preview.install_cpu_frame(
            2,
            fit_ticket,
            PreviewResolution::Fit,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::Fit),
        ));
        assert_eq!(preview.source, Some(PreviewSource::HighQualityCpu));
        assert_eq!(preview.status, None);
        assert_eq!(preview.last_time, Some(Duration::from_millis(12)));
        assert_eq!(preview.histogram_revision, Some(2));
        assert!(preview.diagnostics.is_some());

        // Switching to Source 1:1 rejects a late fit frame even before a new
        // ticket is minted, and also once a source-scale ticket is active.
        assert!(preview.request_actual_size());
        assert!(!preview.install_cpu_frame(
            2,
            fit_ticket,
            PreviewResolution::Fit,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::Fit),
        ));
        let source_ticket = preview.begin_request(2, PreviewIntent::SourceScale);
        assert!(!preview.install_cpu_frame(
            2,
            fit_ticket,
            PreviewResolution::Fit,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::Fit),
        ));

        // The matching Source 1:1 frame installs and switches the view to 100%.
        assert!(preview.install_cpu_frame(
            2,
            source_ticket,
            PreviewResolution::SourceScale,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::SourceScale),
        ));
        assert_eq!(preview.source, Some(PreviewSource::OneToOneCpu));
        assert!(preview.view.is_actual_size());
    }

    #[test]
    fn install_cpu_frame_drops_fit_frame_superseded_by_resident_gpu_ticket() {
        let mut preview = DocumentPreview::new(9);
        let ticket = preview.begin_request(3, PreviewIntent::CommittedFit);
        preview.source = Some(PreviewSource::HighQualityGpu);
        preview.status = Some((3, "pending".to_owned()));

        // Same ticket is already shown on the GPU: the CPU fit frame is dropped.
        assert!(!preview.install_cpu_frame_inner(
            3,
            ticket,
            PreviewResolution::Fit,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::Fit),
            Some(ticket),
        ));
        assert_eq!(preview.source, Some(PreviewSource::HighQualityGpu));
        assert!(preview.status.is_some());

        // A different (older) GPU ticket does not block the current CPU frame.
        let older_gpu = PreviewTicket {
            sequence: ticket.sequence - 1,
            ..ticket
        };
        assert!(preview.install_cpu_frame_inner(
            3,
            ticket,
            PreviewResolution::Fit,
            Histogram::default(),
            cpu_diagnostics(PreviewResolution::Fit),
            Some(older_gpu),
        ));
        assert_eq!(preview.source, Some(PreviewSource::HighQualityCpu));
        assert_eq!(preview.status, None);
    }
}
