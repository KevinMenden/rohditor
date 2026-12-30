//! Worker jobs that read the developed image for the Masks tool.
//!
//! Luminance and color ranges select on what the image looks like, so two things the Masks tool
//! shows need pixels: the color under the picker, and the overlay of a layer that has a range
//! component. Both measure the *reference* (after the global exposure and base rendering, see
//! `rohditor_core::sample_color_range`) on the cached preview base, so they cost one base
//! preparation at most, and after that only the sampling. The overlay of an edge-refined layer
//! is measured here too: it reuses the refined plane the base's renders cached.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rohditor_core::{
    CancellationToken, CpuPipeline, DemosaicedBase, PreviewOptions, render_mask_overlay_from_base,
    sample_color_range,
};
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;

use super::preview_job::ensure_preview_base;
use super::{Development, PreviewBackend, PreviewJob, PreviewResolution, WorkerEvent};
use crate::document::PreviewTicket;
use crate::preview_cache::{PreviewCache, PreviewCacheKeys};
use crate::tools::ColorPick;
use crate::wake::EventSink;

/// Whether a queued or running job is still wanted.
///
/// A job is dropped without a result when its document was closed, which also stops a base
/// preparation in progress, or, for an overlay, when a newer overlay was requested before it
/// started (dragging a slider queues one per change; only the last matters). A newer request
/// never cancels a base preparation that is already running: the newer job needs the same base,
/// so cancelling it on every change would keep it from ever finishing.
#[derive(Debug, Clone)]
pub(super) struct Liveness {
    /// Cancelled when the document is abandoned.
    pub(super) cancellation: CancellationToken,
    /// For jobs that a later one replaces: the shared counter and this job's number in it.
    generation: Option<(Arc<AtomicU64>, u64)>,
}

impl Liveness {
    pub(super) fn is_stale(&self) -> bool {
        self.cancellation.is_cancelled()
            || self
                .generation
                .as_ref()
                .is_some_and(|(latest, mine)| latest.load(Ordering::Acquire) != *mine)
    }
}

/// Hands out the [`Liveness`] of new jobs and ends the jobs of a closed document. Lives in the
/// coordinator, on the caller's side of the worker queue, so it acts on jobs still waiting.
#[derive(Debug, Default)]
pub(super) struct RangeJobControl {
    latest_overlay: Arc<AtomicU64>,
    /// One token per document with jobs, replaced after it is cancelled (a token is single-use).
    documents: Mutex<HashMap<u64, CancellationToken>>,
}

impl RangeJobControl {
    fn token_for(&self, document_id: u64) -> CancellationToken {
        self.documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(document_id)
            .or_default()
            .clone()
    }

    /// For an open, a color sample, a noise estimate or a camera look fit: dropped only if the document closes.
    pub(super) fn sample(&self, document_id: u64) -> Liveness {
        Liveness {
            cancellation: self.token_for(document_id),
            generation: None,
        }
    }

    /// For a mask proxy: dropped only if the document closes.
    pub(super) fn proxy(&self, document_id: u64) -> Liveness {
        self.sample(document_id)
    }

    /// For an overlay: also dropped by any overlay requested after it.
    pub(super) fn overlay(&self, document_id: u64) -> Liveness {
        let mine = self.latest_overlay.fetch_add(1, Ordering::AcqRel) + 1;
        Liveness {
            cancellation: self.token_for(document_id),
            generation: Some((Arc::clone(&self.latest_overlay), mine)),
        }
    }

    /// The document was closed: its waiting jobs are dropped and its running one stops.
    pub(super) fn cancel_document(&self, document_id: u64) {
        let token = self
            .documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&document_id);
        if let Some(token) = token {
            token.cancel();
        }
    }
}

/// The color under a click of the color-range picker.
#[derive(Debug)]
pub struct ColorSampleJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    /// Position `0..1` over the image as shown.
    pub(super) position: (f64, f64),
    /// Echoed back with the sample, so the click's meaning survives the round trip.
    pub(super) pick: ColorPick,
    pub(super) options: PreviewOptions,
    pub(super) liveness: Liveness,
}

/// The overlay of one mask layer with a range component or edge refinement, measured on the
/// developed image.
#[derive(Debug)]
pub struct MaskOverlayJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    pub(super) layer: u32,
    pub(super) options: PreviewOptions,
    pub(super) liveness: Liveness,
}

pub(super) fn process_color_sample(
    job: ColorSampleJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.liveness.is_stale() {
        return;
    }
    let result = with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        &job.liveness.cancellation,
        pipeline,
        preview_cache,
        |base| {
            sample_color_range(
                base.image(),
                base.source_orientation(),
                &job.recipe,
                job.position,
            )
            .ok_or_else(|| "There is no color to sample there".to_owned())
        },
    );
    if job.liveness.is_stale() {
        return;
    }
    let event = match result {
        Ok(sample) => WorkerEvent::ColorRangeSampleReady {
            ticket: job.ticket,
            pick: job.pick,
            sample,
        },
        Err(message) => WorkerEvent::ColorRangeSampleFailed {
            ticket: job.ticket,
            message,
        },
    };
    sink.send(event);
}

pub(super) fn process_mask_overlay(
    job: MaskOverlayJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.liveness.is_stale() {
        return;
    }
    let result = with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        &job.liveness.cancellation,
        pipeline,
        preview_cache,
        |base| {
            render_mask_overlay_from_base(base, &job.recipe, job.layer, &job.liveness.cancellation)
                .map_err(|error| format!("Could not render the mask overlay: {error}"))?
                .ok_or_else(|| "The mask no longer exists".to_owned())
        },
    );
    if job.liveness.is_stale() {
        return;
    }
    let event = match result {
        Ok(overlay) => WorkerEvent::MaskOverlayReady {
            ticket: job.ticket,
            layer: job.layer,
            overlay: Box::new(overlay),
        },
        Err(message) => WorkerEvent::MaskOverlayFailed {
            ticket: job.ticket,
            layer: job.layer,
            message,
        },
    };
    sink.send(event);
}

/// Runs `read` on the preview base for `recipe`, preparing it first if the cache lacks it.
/// `cancellation` stops the preparation (the document was closed).
#[allow(clippy::too_many_arguments)]
pub(super) fn with_base<T>(
    ticket: PreviewTicket,
    frame: &Arc<RawFrame>,
    recipe: &EditRecipe,
    options: PreviewOptions,
    cancellation: &CancellationToken,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
    read: impl FnOnce(&DemosaicedBase) -> Result<T, String>,
) -> Result<T, String> {
    recipe
        .validate()
        .map_err(|error| format!("The current edit recipe is invalid: {error}"))?;
    let keys =
        PreviewCacheKeys::new_for_pipeline(ticket.document_id, frame, recipe, options, pipeline);
    let cache_hits = preview_cache.prepare(&keys, frame);
    let preview_job = PreviewJob {
        ticket,
        photo_id: ticket.document_id,
        development: Development::Edit,
        frame: Arc::clone(frame),
        recipe: recipe.clone(),
        options,
        plugins: rohditor_core::PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    ensure_preview_base(
        &preview_job,
        options,
        &keys,
        cache_hits,
        cancellation,
        pipeline,
        preview_cache,
    )
    .map_err(|error| format!("Could not prepare the developed image: {error}"))?;
    let base = preview_cache
        .demosaiced(&keys)
        .ok_or_else(|| "The developed image was unavailable".to_owned())?;
    read(base)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use rohditor_edit::{
        ColorSample, HighlightMethod, LinearGradient, LocalSettings, LuminanceRange, MaskComponent,
        MaskLayer, MaskMode, MaskPoint, MaskShape,
    };

    use super::*;
    use crate::coordinator::fake_frame;

    const LAYER: u32 = 5;

    fn recipe_with_range(shape: MaskShape) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        recipe.local.layers.push(MaskLayer {
            refine: Default::default(),
            id: LAYER,
            name: "Range".to_owned(),
            enabled: true,
            opacity: 1.0,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape,
            }],
            settings: LocalSettings {
                exposure_ev: 1.0,
                ..LocalSettings::default()
            },
        });
        recipe
    }

    fn ticket() -> PreviewTicket {
        PreviewTicket::edited(21, 4, 4)
    }

    fn whole_range() -> MaskShape {
        MaskShape::Luminance(LuminanceRange {
            low: 0.0,
            high: 1.0,
            feather_low: 0.0,
            feather_high: 0.0,
        })
    }

    #[test]
    fn the_overlay_of_a_range_layer_is_measured_on_the_cached_base() {
        let frame = Arc::new(fake_frame());
        let recipe = recipe_with_range(whole_range());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = RangeJobControl::default();
        let job = |layer| MaskOverlayJob {
            ticket: ticket(),
            frame: Arc::clone(&frame),
            recipe: recipe.clone(),
            layer,
            options: PreviewOptions::default(),
            liveness: control.overlay(ticket().document_id),
        };

        process_mask_overlay(
            job(LAYER),
            &EventSink::new(sender.clone(), crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        let WorkerEvent::MaskOverlayReady {
            ticket: got,
            layer,
            overlay,
        } = receiver.try_recv().expect("an event")
        else {
            panic!("expected the overlay");
        };
        assert_eq!((got, layer), (ticket(), LAYER));
        // Every pixel is inside the whole tonal range.
        assert!(!overlay.data().is_empty());
        assert!(overlay.data().iter().all(|alpha| *alpha == 255));

        // A layer the recipe lacks is reported, not drawn.
        process_mask_overlay(
            job(99),
            &EventSink::new(sender.clone(), crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::MaskOverlayFailed { layer: 99, .. })
        ));
    }

    #[test]
    fn the_overlay_of_a_refined_layer_is_measured_and_its_plane_kept_with_the_base() {
        let frame = Arc::new(fake_frame());
        let mut recipe = recipe_with_range(whole_range());
        let layer = &mut recipe.local.layers[0];
        layer.components[0].shape = MaskShape::Linear(LinearGradient {
            start: MaskPoint { x: 0.0, y: 0.5 },
            end: MaskPoint { x: 1.0, y: 0.5 },
        });
        layer.refine.strength = 1.0;
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = RangeJobControl::default();
        process_mask_overlay(
            MaskOverlayJob {
                ticket: ticket(),
                frame: Arc::clone(&frame),
                recipe: recipe.clone(),
                layer: LAYER,
                options: PreviewOptions::default(),
                liveness: control.overlay(ticket().document_id),
            },
            &EventSink::new(sender, crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        let Ok(WorkerEvent::MaskOverlayReady { overlay, .. }) = receiver.try_recv() else {
            panic!("expected the overlay");
        };
        assert!(!overlay.data().is_empty());

        // The refined plane stays with the base, for the renders and the next overlay.
        let keys = PreviewCacheKeys::new_for_pipeline(
            ticket().document_id,
            &frame,
            &recipe,
            PreviewOptions::default(),
            &CpuPipeline::default(),
        );
        let base = cache.demosaiced(&keys).expect("the base is cached");
        let image = base.image();
        let plane = image.width() * image.height() * size_of::<f32>();
        assert_eq!(base.buffer_bytes(), size_of_val(image.data()) + plane);
    }

    #[test]
    fn the_picker_returns_the_color_with_the_click_it_belongs_to() {
        let frame = Arc::new(fake_frame());
        let recipe = recipe_with_range(whole_range());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = RangeJobControl::default();
        let sample_at = |position, pick| ColorSampleJob {
            ticket: ticket(),
            frame: Arc::clone(&frame),
            recipe: recipe.clone(),
            position,
            pick,
            options: PreviewOptions::default(),
            liveness: control.sample(ticket().document_id),
        };

        process_color_sample(
            sample_at((0.5, 0.5), ColorPick::Add),
            &EventSink::new(sender.clone(), crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        let WorkerEvent::ColorRangeSampleReady { pick, sample, .. } =
            receiver.try_recv().expect("an event")
        else {
            panic!("expected a sample");
        };
        assert_eq!(pick, ColorPick::Add);
        let ColorSample { lightness, a, b } = sample;
        assert!(lightness > 0.0 && lightness <= 1.0, "{sample:?}");
        assert!(a.is_finite() && b.is_finite());

        process_color_sample(
            sample_at((1.5, 0.5), ColorPick::Replace),
            &EventSink::new(sender.clone(), crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ColorRangeSampleFailed { .. })
        ));
    }
    #[test]
    fn an_overlay_replaced_before_it_starts_is_skipped_and_only_the_newest_runs() {
        let frame = Arc::new(fake_frame());
        let recipe = recipe_with_range(whole_range());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = RangeJobControl::default();
        let job = |revision| MaskOverlayJob {
            ticket: PreviewTicket {
                revision,
                ..ticket()
            },
            frame: Arc::clone(&frame),
            recipe: recipe.clone(),
            layer: LAYER,
            options: PreviewOptions::default(),
            liveness: control.overlay(ticket().document_id),
        };
        // Three slider changes queue three jobs before the worker gets to any of them.
        let queued = [job(1), job(2), job(3)];
        for job in queued {
            process_mask_overlay(
                job,
                &EventSink::new(sender.clone(), crate::wake::noop()),
                &CpuPipeline::default(),
                &mut cache,
            );
        }
        let events: Vec<_> = receiver.try_iter().collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(
            events[0],
            WorkerEvent::MaskOverlayReady {
                ticket: PreviewTicket { revision: 3, .. },
                ..
            }
        ));
    }

    #[test]
    fn a_closed_documents_jobs_are_dropped_and_a_later_job_gets_a_fresh_token() {
        let frame = Arc::new(fake_frame());
        let recipe = recipe_with_range(whole_range());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = RangeJobControl::default();
        let job = |document_id| ColorSampleJob {
            ticket: PreviewTicket {
                document_id,
                ..ticket()
            },
            frame: Arc::clone(&frame),
            recipe: recipe.clone(),
            position: (0.5, 0.5),
            pick: ColorPick::Replace,
            options: PreviewOptions::default(),
            liveness: control.sample(document_id),
        };
        let (open, other) = (job(21), job(22));
        control.cancel_document(21);
        for job in [open, other] {
            process_color_sample(
                job,
                &EventSink::new(sender.clone(), crate::wake::noop()),
                &CpuPipeline::default(),
                &mut cache,
            );
        }
        // Only the other document's sample is delivered.
        let events: Vec<_> = receiver.try_iter().collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(
            events[0],
            WorkerEvent::ColorRangeSampleReady {
                ticket: PreviewTicket {
                    document_id: 22,
                    ..
                },
                ..
            }
        ));

        // The token was single-use: a job of a reopened document id is alive again.
        process_color_sample(
            job(21),
            &EventSink::new(sender.clone(), crate::wake::noop()),
            &CpuPipeline::default(),
            &mut cache,
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::ColorRangeSampleReady { .. })
        ));
    }

    #[test]
    fn closing_the_document_stops_a_base_preparation_in_progress() {
        // The cancelled token reaches the preparation itself, not just the start of the job.
        let frame = Arc::new(fake_frame());
        let recipe = recipe_with_range(whole_range());
        let mut cache = PreviewCache::default();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = with_base(
            ticket(),
            &frame,
            &recipe,
            PreviewOptions::default(),
            &cancellation,
            &CpuPipeline::default(),
            &mut cache,
            |_| Ok(()),
        );
        let message = result.expect_err("a cancelled preparation fails");
        assert!(message.to_lowercase().contains("cancel"), "{message}");
    }
}
