//! The other side of a comparison: the edit's before, or a candidate photo.
//!
//! A [`ComparisonPreview`] is a second preview lane of a document
//! ([`PreviewLane::Comparison`]) with its own tickets and revisions, so none of
//! its results can be mistaken for the edit's preview. It renders only when
//! what it shows changes (its recipe, the preview options, or the
//! presentation), not on every edit of the photo.
//!
//! It always renders on the CPU worker (see [`ComparisonRoute`]): the worker's
//! cache keeps a level set for each lane, so a before that shares the edit's
//! sensor work finds it there and a render of the before never evicts the edit's
//! levels. A candidate is another photo, which the worker caches separately.
//!
//! The before is always the fitted preview. A candidate follows Source 1:1 with a
//! source-scale frame of its own, so that the sharpness of two photos can be
//! compared; when that cannot be rendered it goes back to the fitted preview.

use std::sync::Arc;

use rohditor_core::{Histogram, PluginSet, PreviewOptions};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;
use tracing::info;

use super::{DocumentPreview, DocumentPreviewDiagnostics, PreviewRequest, PreviewSource};
use crate::coordinator::{PreviewResolution, RenderCoordinator, WorkerPreviewDiagnostics};
use crate::document::{PreviewIntent, PreviewLane, PreviewTicket};

/// Why the before is not rendered from the edit's resident GPU source.
const GPU_SHARING_MISSING: &str = "GPU comparison sharing not implemented yet";

/// Which processor renders the comparison. A GPU route that shares the edit's
/// resident source joins this later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComparisonRoute {
    /// The CPU worker renders it. `reason` says why a GPU render was not used,
    /// when one could otherwise have served.
    Cpu { reason: Option<&'static str> },
}

/// The frame a comparison shows next to the edit and the request behind it.
pub struct ComparisonPreview {
    preview: DocumentPreview,
    /// The photo the frame shows: the document's own (the before), or the candidate.
    photo_id: u64,
    /// What the shown or pending before frame was asked for. Its revision
    /// counts the comparison's own changes.
    request: Option<PreviewRequest>,
    /// Provenance when the current request was created. Unlike the request's `Arc<Plugin>`s,
    /// this does not change retroactively when one of them faults.
    plugin_provenance: String,
    /// The revision of the first request. Comparisons of one document continue
    /// each other's count, so a late result of an ended comparison never
    /// answers a new one.
    first_revision: u64,
    /// The edit is being dragged and the before would change with it: the shown
    /// frame is kept (and reported as not current) until the drag ends.
    held_back: bool,
    /// The candidate's source-scale frame could not be rendered: it is shown
    /// fitted until Source 1:1 is left.
    source_scale_refused: bool,
}

impl ComparisonPreview {
    /// A comparison of `document_id` whose request revisions start at
    /// `first_revision`.
    pub fn new(document_id: u64, first_revision: u64) -> Self {
        Self::of_candidate(document_id, document_id, first_revision)
    }

    /// Like [`Self::new`], showing the candidate photo `photo_id` next to the document
    /// instead of its before.
    pub fn of_candidate(document_id: u64, photo_id: u64, first_revision: u64) -> Self {
        Self {
            preview: DocumentPreview::for_lane(document_id, PreviewLane::Comparison),
            photo_id,
            request: None,
            plugin_provenance: String::new(),
            first_revision,
            held_back: false,
            source_scale_refused: false,
        }
    }

    /// The revision a following comparison of the document must start at.
    pub fn next_revision(&self) -> u64 {
        self.request
            .as_ref()
            .map_or(self.first_revision, |request| {
                request.revision.saturating_add(1)
            })
    }

    /// Which processor renders the comparison. Only the before of the same photo could be
    /// rendered from the edit's GPU source, so only it has a reason why it was not.
    pub fn route(&self) -> ComparisonRoute {
        ComparisonRoute::Cpu {
            reason: (!self.shows_candidate()).then_some(GPU_SHARING_MISSING),
        }
    }

    const fn shows_candidate(&self) -> bool {
        self.photo_id != self.preview.document_id()
    }

    /// Whether the candidate is shown fitted at Source 1:1 because its
    /// source-scale frame could not be rendered.
    pub const fn source_scale_refused(&self) -> bool {
        self.source_scale_refused
    }

    /// A render of the comparison failed. Returns whether it was the latest
    /// request, for a source-scale frame: the next [`Self::update`] then asks
    /// for the fitted preview instead.
    pub fn refuse_source_scale(&mut self, revision: Option<u64>) -> bool {
        let refused = self.preview.source_scale_requested && self.job_report(revision, None);
        self.source_scale_refused |= refused;
        refused
    }

    /// Whether to render at source scale when shown like `edited`. The before
    /// never is.
    const fn wants_source_scale(&self, edited: &DocumentPreview) -> bool {
        self.shows_candidate() && edited.source_scale_requested && !self.source_scale_refused
    }

    /// The comparison lane's preview state: its frame, source and status.
    pub const fn preview(&self) -> &DocumentPreview {
        &self.preview
    }

    /// The request of the shown or pending frame.
    pub const fn request(&self) -> Option<&PreviewRequest> {
        self.request.as_ref()
    }

    /// Whether a before frame is shown and answers the latest request, which
    /// in turn is what the before should show now.
    pub fn is_current(&self) -> bool {
        self.preview.source.is_some() && self.preview.status.is_none() && !self.held_back
    }

    /// Whether no comparison work is in flight or waiting for the latest request.
    pub fn is_settled(&self) -> bool {
        self.request.is_some() && self.preview.status.is_none() && !self.held_back
    }

    /// Whether `recipe` shown like `edited` is what the latest request asked for.
    fn asks_for(
        &self,
        edited: &DocumentPreview,
        frame: &Arc<RawFrame>,
        recipe: &EditRecipe,
        options: PreviewOptions,
        plugins: &PluginSet,
    ) -> bool {
        let presentation_changed = self.preview.full_frame_requested()
            != edited.full_frame_requested()
            || self.preview.source_scale_requested != self.wants_source_scale(edited)
            || self.preview.neural_ready != edited.neural_ready;
        !presentation_changed
            && self.request.as_ref().is_some_and(|request| {
                request.recipe == *recipe
                    && request.options == options
                    && self.plugin_provenance == plugins.cache_provenance(recipe)
                    && request
                        .frame
                        .as_ref()
                        .is_some_and(|shown| Arc::ptr_eq(shown, frame))
            })
    }

    /// The before would change, but the edit is being dragged: keep the shown
    /// frame, and report it as not current until [`Self::update`] catches up.
    pub fn hold_back(
        &mut self,
        edited: &DocumentPreview,
        frame: Option<&Arc<RawFrame>>,
        recipe: &EditRecipe,
        options: PreviewOptions,
    ) {
        self.hold_back_with_plugins(edited, frame, recipe, options, &PluginSet::default());
    }

    /// Hold a comparison during a drag, also noticing a changed plugin runtime snapshot.
    pub fn hold_back_with_plugins(
        &mut self,
        edited: &DocumentPreview,
        frame: Option<&Arc<RawFrame>>,
        recipe: &EditRecipe,
        options: PreviewOptions,
        plugins: &PluginSet,
    ) {
        self.held_back =
            frame.is_some_and(|frame| !self.asks_for(edited, frame, recipe, options, plugins));
    }

    /// Show `recipe` as the before, presented like `edited` (with or without
    /// the crop; a candidate also at source scale or fitted). Returns whether it
    /// must be rendered again: a new request was made that [`Self::queue`] must
    /// send to the worker.
    pub fn update(
        &mut self,
        edited: &DocumentPreview,
        frame: Option<Arc<RawFrame>>,
        recipe: EditRecipe,
        options: PreviewOptions,
    ) -> bool {
        self.update_with_plugins(edited, frame, recipe, options, PluginSet::default())
    }

    /// Update the comparison with an immutable plugin snapshot. Returns whether a new request
    /// must be queued; a reload, disable, removal or fault changes that answer even at one revision.
    pub fn update_with_plugins(
        &mut self,
        edited: &DocumentPreview,
        frame: Option<Arc<RawFrame>>,
        recipe: EditRecipe,
        options: PreviewOptions,
        plugins: PluginSet,
    ) -> bool {
        let Some(frame) = frame else {
            return false;
        };
        self.held_back = false;
        self.source_scale_refused &= edited.source_scale_requested;
        if self.asks_for(edited, &frame, &recipe, options, &plugins) {
            return false;
        }
        self.preview
            .request_full_frame(edited.full_frame_requested());
        self.preview.source_scale_requested = self.wants_source_scale(edited);
        self.preview.neural_ready = edited.neural_ready;
        let revision = self.next_revision();
        self.plugin_provenance = plugins.cache_provenance(&recipe);
        self.request = Some(PreviewRequest {
            frame: Some(frame),
            recipe,
            revision,
            options,
            plugins,
            dragging: false,
            histogram_always: false,
        });
        true
    }

    /// Send the latest request to the CPU worker, behind the edit's own work.
    pub fn queue(&mut self, coordinator: &RenderCoordinator) -> Result<(), String> {
        let Some(request) = self.request.clone() else {
            return Ok(());
        };
        let Some(frame) = request.frame.clone() else {
            return Ok(());
        };
        let request = self.preview.presented(&request).into_owned();
        let (intent, resolution) = if self.preview.source_scale_requested {
            (PreviewIntent::SourceScale, PreviewResolution::SourceScale)
        } else {
            (PreviewIntent::CommittedFit, PreviewResolution::Fit)
        };
        let ticket = self.preview.begin_request(request.revision, intent);
        self.preview.status = Some((
            ticket.revision,
            "Queued CPU preview of the comparison".to_owned(),
        ));
        info!(
            document_id = ticket.document_id,
            revision = ticket.revision,
            ?resolution,
            route = ?self.route(),
            "comparison queued on the CPU worker"
        );
        let plugins = request.plugins.clone();
        coordinator
            .comparison_preview_with_plugins(
                ticket,
                self.photo_id,
                frame,
                request.recipe,
                request.options,
                resolution,
                plugins,
            )
            .inspect_err(|_| self.preview.status = None)
    }

    /// Whether a worker result carrying `ticket` answers the latest request.
    pub fn accepts(&self, ticket: PreviewTicket) -> bool {
        self.request.as_ref().is_some_and(|request| {
            self.preview
                .accepts(request.revision, ticket, self.preview.intent())
        })
    }

    /// The worker finished a CPU frame of the comparison. Returns whether the
    /// frontend should show its pixels.
    pub fn cpu_frame_ready(
        &mut self,
        ticket: PreviewTicket,
        resolution: PreviewResolution,
        histogram: Histogram,
        diagnostics: WorkerPreviewDiagnostics,
    ) -> bool {
        let source_scale = resolution == PreviewResolution::SourceScale;
        if source_scale != self.preview.source_scale_requested || !self.accepts(ticket) {
            return false;
        }
        self.preview.release_gpu();
        self.preview.source = Some(if source_scale {
            PreviewSource::OneToOneCpu
        } else {
            PreviewSource::developed(diagnostics.algorithm, false)
        });
        self.preview.diagnostics = Some(DocumentPreviewDiagnostics::cpu(diagnostics));
        self.preview.cpu_frame_installed(histogram, ticket.revision);
        self.preview.status = None;
        true
    }

    /// The worker stopped: nothing is in flight any more.
    pub fn worker_stopped(&mut self) {
        self.preview.status = None;
    }

    /// The worker reported progress or a failure of a comparison job.
    /// Returns whether it was about the latest request.
    pub fn job_report(&mut self, revision: Option<u64>, detail: Option<String>) -> bool {
        let current =
            revision.is_some() && self.request.as_ref().map(|request| request.revision) == revision;
        if current {
            self.preview.status = detail.map(|detail| (revision.unwrap_or_default(), detail));
        }
        current
    }
}

#[cfg(test)]
mod tests {
    use rohditor_core::default_recipe;

    use super::*;
    use crate::coordinator::fake_frame;
    use crate::coordinator::test_support::{
        fixture_plugin, fixture_plugin_recipe, fixture_plugin_set,
    };

    fn update(
        comparison: &mut ComparisonPreview,
        edited: &DocumentPreview,
        frame: &Arc<RawFrame>,
        exposure: f32,
    ) -> bool {
        let mut recipe = default_recipe(None);
        recipe.light.exposure_ev = exposure;
        comparison.update(
            edited,
            Some(Arc::clone(frame)),
            recipe,
            PreviewOptions::default(),
        )
    }

    fn diagnostics() -> WorkerPreviewDiagnostics {
        use crate::coordinator::PreviewBackend;
        use crate::preview_cache::PreviewCacheHits;
        WorkerPreviewDiagnostics::new(
            PreviewBackend::Cpu,
            PreviewResolution::Fit,
            PreviewOptions::default().render.demosaic,
            PreviewCacheHits::default(),
        )
    }

    #[test]
    fn the_before_renders_again_only_when_what_it_shows_changes() {
        let frame = Arc::new(fake_frame());
        let mut edited = DocumentPreview::new(3);
        let mut comparison = ComparisonPreview::new(3, 0);
        assert!(!comparison.update(
            &edited,
            None,
            default_recipe(None),
            PreviewOptions::default()
        ));

        assert!(update(&mut comparison, &edited, &frame, 0.0));
        let first = comparison.request().map(|request| request.revision);
        assert!(
            !update(&mut comparison, &edited, &frame, 0.0),
            "nothing changed"
        );

        assert!(
            update(&mut comparison, &edited, &frame, 0.5),
            "another recipe"
        );
        assert_ne!(comparison.request().map(|request| request.revision), first);

        edited.request_full_frame(true);
        assert!(
            update(&mut comparison, &edited, &frame, 0.5),
            "shown without the crop"
        );
        assert!(comparison.preview().full_frame_requested());

        let reloaded = Arc::new(fake_frame());
        assert!(
            update(&mut comparison, &edited, &reloaded, 0.5),
            "another decoded frame"
        );
    }

    #[test]
    fn a_plugin_snapshot_change_requeues_an_unchanged_recipe() {
        let frame = Arc::new(fake_frame());
        let edited = DocumentPreview::new(3);
        let mut comparison = ComparisonPreview::new(3, 0);
        let recipe = fixture_plugin_recipe();
        let options = PreviewOptions::default();
        let first = fixture_plugin_set();

        assert!(comparison.update_with_plugins(
            &edited,
            Some(Arc::clone(&frame)),
            recipe.clone(),
            options,
            first.clone(),
        ));
        let first_revision = comparison.request().map(|request| request.revision);
        assert!(!comparison.update_with_plugins(
            &edited,
            Some(Arc::clone(&frame)),
            recipe.clone(),
            options,
            first,
        ));

        assert!(comparison.update_with_plugins(
            &edited,
            Some(Arc::clone(&frame)),
            recipe.clone(),
            options,
            fixture_plugin_set(),
        ));
        assert_ne!(
            comparison.request().map(|request| request.revision),
            first_revision,
            "reloading identical bytes still changes the runtime generation"
        );
        assert!(
            comparison.update_with_plugins(
                &edited,
                Some(frame),
                recipe,
                options,
                PluginSet::default(),
            ),
            "removing the referenced plugin has a distinct missing state"
        );
    }

    #[test]
    fn a_fault_requeues_even_when_the_old_request_shares_the_same_arc() {
        let frame = Arc::new(fake_frame());
        let edited = DocumentPreview::new(3);
        let mut comparison = ComparisonPreview::new(3, 0);
        let recipe = fixture_plugin_recipe();
        let options = PreviewOptions::default();
        let plugin = fixture_plugin();
        let plugins = PluginSet::default().with_plugin(Arc::clone(&plugin));
        assert!(comparison.update_with_plugins(
            &edited,
            Some(Arc::clone(&frame)),
            recipe.clone(),
            options,
            plugins.clone(),
        ));

        let image = rohditor_image::LinearRgbImage::new(
            1,
            1,
            3,
            rohditor_image::LinearRgbSpace::Rec2020D65,
            vec![0.5; 3],
        )
        .expect("image");
        plugin
            .run(
                "trap",
                &image,
                &std::collections::BTreeMap::new(),
                &rohditor_plugin::RunOptions::default(),
                &|| false,
            )
            .expect_err("the fixture traps");

        assert!(
            comparison.update_with_plugins(&edited, Some(frame), recipe, options, plugins,),
            "the stored runnable provenance must not be rewritten by the later fault"
        );
    }

    #[test]
    fn a_later_comparison_continues_the_revisions_of_an_ended_one() {
        let frame = Arc::new(fake_frame());
        let edited = DocumentPreview::new(3);
        let mut first = ComparisonPreview::new(3, 0);
        assert!(update(&mut first, &edited, &frame, 0.0));
        assert!(update(&mut first, &edited, &frame, 1.0));

        let mut second = ComparisonPreview::new(3, first.next_revision());
        assert!(update(&mut second, &edited, &frame, 1.0));
        assert_eq!(second.request().map(|request| request.revision), Some(2));
    }

    #[test]
    fn comparison_results_never_answer_the_edit_and_the_other_way_round() {
        let frame = Arc::new(fake_frame());
        let mut edited = DocumentPreview::new(5);
        let mut comparison = ComparisonPreview::new(5, 0);
        assert!(update(&mut comparison, &edited, &frame, 0.0));
        let revision = comparison
            .request()
            .map(|request| request.revision)
            .expect("requested");

        // Both lanes start at the same revision and sequence.
        let edit_ticket = edited.begin_request(revision, PreviewIntent::CommittedFit);
        let comparison_ticket = comparison
            .preview
            .begin_request(revision, PreviewIntent::CommittedFit);
        assert_eq!(comparison_ticket.lane, PreviewLane::Comparison);
        assert!(comparison.accepts(comparison_ticket));
        assert!(!comparison.accepts(edit_ticket));
        assert!(!edited.accepts(revision, comparison_ticket, PreviewIntent::CommittedFit));

        let fit = PreviewResolution::Fit;
        assert!(!comparison.cpu_frame_ready(edit_ticket, fit, Histogram::default(), diagnostics()));
        assert!(!comparison.cpu_frame_ready(
            comparison_ticket,
            PreviewResolution::SourceScale,
            Histogram::default(),
            diagnostics()
        ));
        assert!(!comparison.is_current());
        assert!(comparison.cpu_frame_ready(
            comparison_ticket,
            fit,
            Histogram::default(),
            diagnostics()
        ));
        assert!(comparison.is_current());
        assert!(comparison.preview().diagnostics.is_some());

        // A newer request makes the shown frame's late results stale.
        assert!(update(&mut comparison, &edited, &frame, 1.0));
        assert!(!comparison.accepts(comparison_ticket));
    }

    #[test]
    fn the_route_says_why_the_before_is_not_shared_on_the_gpu() {
        let comparison = ComparisonPreview::new(1, 0);
        assert_eq!(
            comparison.route(),
            ComparisonRoute::Cpu {
                reason: Some("GPU comparison sharing not implemented yet")
            }
        );
    }

    #[test]
    fn a_candidate_has_no_gpu_source_to_share() {
        let comparison = ComparisonPreview::of_candidate(1, 2, 0);
        assert_eq!(comparison.route(), ComparisonRoute::Cpu { reason: None });
    }

    #[test]
    fn only_reports_about_the_latest_request_change_the_status() {
        let frame = Arc::new(fake_frame());
        let edited = DocumentPreview::new(1);
        let mut comparison = ComparisonPreview::new(1, 0);
        assert!(update(&mut comparison, &edited, &frame, 0.0));
        assert!(update(&mut comparison, &edited, &frame, 1.0));
        let latest = comparison.request().map(|request| request.revision);

        assert!(
            !comparison.job_report(latest.map(|revision| revision - 1), Some("old".to_owned()))
        );
        assert_eq!(comparison.preview().status, None);
        assert!(comparison.job_report(latest, Some("Developing".to_owned())));
        assert_eq!(
            comparison
                .preview()
                .status
                .as_ref()
                .map(|(_, detail)| detail.as_str()),
            Some("Developing")
        );
        assert!(comparison.job_report(latest, None));
        assert_eq!(comparison.preview().status, None);
    }
}
