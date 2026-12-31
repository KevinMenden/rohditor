//! Worker job that computes the preview-resolution HDR headroom overlay from the cached base.
//!
//! Runs on the render worker next to the preview pipeline so it shares the cached
//! [`DemosaicedBase`] and [`CpuPreviewWorkspace`](rohditor_core::CpuPreviewWorkspace), avoiding a
//! second demosaic/color-conversion pass. A newer headroom request or toggling the overlay off
//! cancels any earlier overlay render immediately while leaving an in-flight base preparation
//! alive if the document is still open.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rohditor_core::{
    CancellationToken, CpuPipeline, HeadroomMap, PipelineError, PluginSet, PreviewOptions,
};
use rohditor_edit::EditRecipe;
use rohditor_image::RgbPrimaries;
use rohditor_raw::RawFrame;

use super::{
    Development, PreviewBackend, PreviewJob, PreviewResolution, WorkerEvent,
    preview_job::{cache_invariant, ensure_preview_base},
};
use crate::document::PreviewTicket;
use crate::preview_cache::{PreviewCache, PreviewCacheKeys};
use crate::wake::EventSink;

/// Whether a queued or running HDR headroom overlay job is still wanted.
#[derive(Debug, Clone)]
pub(super) struct HeadroomLiveness {
    /// Cancelled only when the document closes, so a newer request still benefits from base prep.
    pub(super) base_cancellation: CancellationToken,
    /// Cancelled when superseded by a newer overlay job, toggled off, or document closed.
    pub(super) render_cancellation: CancellationToken,
    generation: (Arc<AtomicU64>, u64),
}

impl HeadroomLiveness {
    pub(super) fn is_stale(&self) -> bool {
        let (latest, mine) = &self.generation;
        self.base_cancellation.is_cancelled()
            || self.render_cancellation.is_cancelled()
            || latest.load(Ordering::Acquire) != *mine
    }
}

#[derive(Debug, Default)]
struct DocumentControl {
    base: CancellationToken,
    active_render: Option<CancellationToken>,
    latest: Arc<AtomicU64>,
}

/// Issues [`HeadroomLiveness`] tokens and cancels superseded or dismissed headroom overlay work.
#[derive(Debug, Default)]
pub(super) struct HeadroomJobControl {
    documents: Mutex<HashMap<u64, DocumentControl>>,
}

impl HeadroomJobControl {
    /// Start tracking a new headroom overlay job for `document_id`, cancelling any previous
    /// overlay render of that document.
    pub(super) fn request(&self, document_id: u64) -> HeadroomLiveness {
        let (base_cancellation, render_cancellation, generation, previous) = {
            let mut documents = self
                .documents
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let entry = documents.entry(document_id).or_default();
            let mine = entry.latest.fetch_add(1, Ordering::AcqRel) + 1;
            let render_cancellation = CancellationToken::new();
            let previous = entry.active_render.replace(render_cancellation.clone());
            (
                entry.base.clone(),
                render_cancellation,
                (Arc::clone(&entry.latest), mine),
                previous,
            )
        };
        if let Some(previous) = previous {
            previous.cancel();
        }
        HeadroomLiveness {
            base_cancellation,
            render_cancellation,
            generation,
        }
    }

    /// The user hid the headroom overlay: drop waiting jobs and cancel an active render, while
    /// keeping the document's base preparation token intact.
    pub(super) fn cancel_headroom(&self, document_id: u64) {
        let active = {
            let mut documents = self
                .documents
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            documents.get_mut(&document_id).and_then(|entry| {
                entry.latest.fetch_add(1, Ordering::AcqRel);
                entry.active_render.take()
            })
        };
        if let Some(active) = active {
            active.cancel();
        }
    }

    /// The document closed: cancel both active overlay renders and any base preparation.
    pub(super) fn cancel_document(&self, document_id: u64) {
        let control = self
            .documents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&document_id);
        if let Some(control) = control {
            control.latest.fetch_add(1, Ordering::AcqRel);
            if let Some(active) = control.active_render {
                active.cancel();
            }
            control.base.cancel();
        }
    }
}

/// Preview-resolution HDR headroom overlay job for one open document.
#[derive(Debug)]
pub struct HeadroomOverlayJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    pub(super) recipe: EditRecipe,
    pub(super) headroom_stops: u8,
    pub(super) full_frame: bool,
    pub(super) options: PreviewOptions,
    pub(super) plugins: PluginSet,
    pub(super) liveness: HeadroomLiveness,
}

pub(super) fn process_headroom_overlay(
    job: HeadroomOverlayJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.liveness.is_stale() {
        return;
    }
    let pipeline = pipeline.clone().with_plugins(job.plugins.clone());
    let result = render_from_cache(&job, &pipeline, preview_cache);
    if job.liveness.is_stale() {
        return;
    }
    let event = match result {
        Ok(overlay) => WorkerEvent::HeadroomOverlayReady {
            ticket: job.ticket,
            headroom_stops: job.headroom_stops,
            full_frame: job.full_frame,
            overlay: Box::new(overlay),
        },
        Err(PipelineError::Cancelled) => return,
        Err(error) => WorkerEvent::HeadroomOverlayFailed {
            ticket: job.ticket,
            headroom_stops: job.headroom_stops,
            full_frame: job.full_frame,
            message: error.to_string(),
        },
    };
    sink.send(event);
}

fn render_from_cache(
    job: &HeadroomOverlayJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<HeadroomMap, PipelineError> {
    job.recipe.validate()?;
    let keys = PreviewCacheKeys::new_for_pipeline(
        job.ticket.document_id,
        &job.frame,
        &job.recipe,
        job.options,
        pipeline,
    );
    let cache_hits = preview_cache.prepare(&keys, &job.frame);
    let preview_job = PreviewJob {
        ticket: job.ticket,
        photo_id: job.ticket.document_id,
        development: Development::Edit,
        frame: Arc::clone(&job.frame),
        recipe: job.recipe.clone(),
        options: job.options,
        plugins: job.plugins.clone(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    ensure_preview_base(
        &preview_job,
        job.options,
        &keys,
        cache_hits,
        &job.liveness.base_cancellation,
        pipeline,
        preview_cache,
    )?;
    if job.liveness.is_stale() {
        return Err(PipelineError::Cancelled);
    }
    let Some((base, workspace)) = preview_cache.base_and_workspace(&keys) else {
        return Err(cache_invariant(
            "demosaiced base was unavailable after preparation",
        ));
    };
    pipeline.render_headroom_overlay_from_base(
        base,
        &job.recipe,
        job.options.render.output_policy,
        RgbPrimaries::Srgb,
        f32::from(job.headroom_stops),
        workspace,
        &job.liveness.render_cancellation,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::coordinator::fake_frame;

    fn ticket(revision: u64) -> PreviewTicket {
        PreviewTicket::edited(41, revision, revision)
    }

    fn job(
        frame: &Arc<RawFrame>,
        revision: u64,
        headroom_stops: u8,
        exposure_ev: f32,
        control: &HeadroomJobControl,
    ) -> HeadroomOverlayJob {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        let ticket = ticket(revision);
        HeadroomOverlayJob {
            ticket,
            frame: Arc::clone(frame),
            recipe,
            headroom_stops,
            full_frame: false,
            options: PreviewOptions::default(),
            plugins: PluginSet::default(),
            liveness: control.request(ticket.document_id),
        }
    }

    #[test]
    fn headroom_job_computes_map_on_cached_base() {
        let frame = Arc::new(fake_frame());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = HeadroomJobControl::default();
        let sink = EventSink::new(sender, crate::wake::noop());

        process_headroom_overlay(
            job(&frame, 1, 2, 2.0, &control),
            &sink,
            &CpuPipeline::default(),
            &mut cache,
        );
        let WorkerEvent::HeadroomOverlayReady {
            ticket: got,
            headroom_stops,
            full_frame,
            overlay,
        } = receiver.try_recv().expect("headroom ready event")
        else {
            panic!("expected HeadroomOverlayReady");
        };
        assert_eq!(got, ticket(1));
        assert_eq!(headroom_stops, 2);
        assert!(!full_frame);
        assert_eq!((overlay.width(), overlay.height()), (4, 4));
        assert!(overlay.has_hdr_pixels());
    }

    #[test]
    fn superseded_headroom_jobs_are_skipped_and_only_newest_runs() {
        let frame = Arc::new(fake_frame());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = HeadroomJobControl::default();
        let sink = EventSink::new(sender, crate::wake::noop());

        let queued = [
            job(&frame, 1, 2, 1.0, &control),
            job(&frame, 2, 2, 2.0, &control),
            job(&frame, 3, 3, 2.0, &control),
        ];
        for one in queued {
            process_headroom_overlay(one, &sink, &CpuPipeline::default(), &mut cache);
        }
        let events: Vec<_> = receiver.try_iter().collect();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(matches!(
            events[0],
            WorkerEvent::HeadroomOverlayReady {
                ticket: PreviewTicket { revision: 3, .. },
                headroom_stops: 3,
                ..
            }
        ));
    }

    #[test]
    fn cancel_headroom_and_cancel_document_drop_jobs_without_errors() {
        let frame = Arc::new(fake_frame());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = HeadroomJobControl::default();
        let sink = EventSink::new(sender, crate::wake::noop());

        let cancelled_overlay = job(&frame, 1, 2, 1.0, &control);
        control.cancel_headroom(41);
        process_headroom_overlay(
            cancelled_overlay,
            &sink,
            &CpuPipeline::default(),
            &mut cache,
        );
        assert!(receiver.try_recv().is_err());

        let cancelled_doc = job(&frame, 2, 2, 1.0, &control);
        control.cancel_document(41);
        process_headroom_overlay(cancelled_doc, &sink, &CpuPipeline::default(), &mut cache);
        assert!(receiver.try_recv().is_err());

        // A subsequent request for the same id gets fresh tokens after document reopen.
        process_headroom_overlay(
            job(&frame, 1, 2, 2.0, &control),
            &sink,
            &CpuPipeline::default(),
            &mut cache,
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::HeadroomOverlayReady { .. })
        ));
    }

    #[test]
    fn invalid_recipe_emits_headroom_overlay_failed() {
        let frame = Arc::new(fake_frame());
        let mut cache = PreviewCache::default();
        let (sender, receiver) = mpsc::channel();
        let control = HeadroomJobControl::default();
        let sink = EventSink::new(sender, crate::wake::noop());

        let invalid = job(&frame, 1, 2, f32::NAN, &control);
        process_headroom_overlay(invalid, &sink, &CpuPipeline::default(), &mut cache);
        assert!(matches!(
            receiver.try_recv(),
            Ok(WorkerEvent::HeadroomOverlayFailed {
                ticket: PreviewTicket { revision: 1, .. },
                headroom_stops: 2,
                full_frame: false,
                ..
            })
        ));
    }
}
