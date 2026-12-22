//! Worker job behind the Retouch tool: the source of a new spot.

use std::sync::Arc;

use rohditor_core::{CpuPipeline, PreviewOptions};
use rohditor_edit::{EditRecipe, MaskPoint, RETOUCH_OFFSET_RANGE, RetouchSpot};
use rohditor_raw::RawFrame;
use rohditor_retouch::auto_source;

use super::WorkerEvent;
use super::range_jobs::{Liveness, with_base};
use crate::document::PreviewTicket;
use crate::preview_cache::PreviewCache;
use crate::wake::EventSink;

/// Distance of a source that is not chosen by its looks, in extents of the target.
const FALLBACK_DISTANCE: f32 = 1.15;

/// Finds where a new spot takes its pixels from.
#[derive(Debug)]
pub struct RetouchSourceJob {
    pub(super) ticket: PreviewTicket,
    pub(super) frame: Arc<RawFrame>,
    /// Without the new spot. Its spots are part of the image that is searched.
    pub(super) recipe: EditRecipe,
    /// Echoed back with the source: which of the document's new spots this is.
    pub(super) id: u64,
    pub(super) spot: RetouchSpot,
    pub(super) options: PreviewOptions,
    pub(super) liveness: Liveness,
}

/// Search the preview base for the job's source and report it, unless the document was closed.
pub(super) fn process_retouch_source(
    job: &RetouchSourceJob,
    sink: &EventSink<WorkerEvent>,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) {
    if job.liveness.is_stale() {
        return;
    }
    let source = find_source(job, pipeline, preview_cache);
    if job.liveness.is_stale() {
        return;
    }
    sink.send(WorkerEvent::RetouchSourceFound {
        document_id: job.ticket.document_id,
        id: job.id,
        source,
    });
}

/// The source that fits best or, where nothing can be compared (the target covers the photo, or
/// is outside it), the one right next to the target, for the user to move.
fn find_source(
    job: &RetouchSourceJob,
    pipeline: &CpuPipeline,
    preview_cache: &mut PreviewCache,
) -> Result<MaskPoint, String> {
    with_base(
        job.ticket,
        &job.frame,
        &job.recipe,
        job.options,
        &job.liveness.cancellation,
        pipeline,
        preview_cache,
        |base| {
            let image = base.image();
            let found = auto_source(image, &job.spot, &|| job.liveness.is_stale())
                .map_err(|error| format!("Could not look for a source: {error}"))?;
            let aspect = image.width() as f32 / image.height() as f32;
            Ok(found.unwrap_or_else(|| beside(&job.spot, aspect)))
        },
    )
}

/// An offset to the right of the target, or to its left in the right half of the photo. `aspect`
/// is the frame's width by its height.
fn beside(spot: &RetouchSpot, aspect: f32) -> MaskPoint {
    let xs = spot.points.iter().map(|point| point.x);
    let (left, right) = xs.fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), x| {
        (left.min(x), right.max(x))
    });
    // The radius is in units of the long edge, the offset in units of the width.
    let radius = spot.radius / aspect.min(1.0);
    let distance = (right - left + 2.0 * radius) * FALLBACK_DISTANCE;
    let away = if left + right > 1.0 {
        -distance
    } else {
        distance
    };
    MaskPoint {
        x: away.clamp(RETOUCH_OFFSET_RANGE.minimum, RETOUCH_OFFSET_RANGE.maximum),
        y: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use rohditor_edit::{HighlightMethod, RetouchMode};

    use super::super::range_jobs::RangeJobControl;
    use super::*;
    use crate::coordinator::fake_frame;

    fn job(control: &RangeJobControl) -> RetouchSourceJob {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        RetouchSourceJob {
            ticket: PreviewTicket::edited(21, 4, 4),
            frame: Arc::new(fake_frame()),
            recipe,
            id: 7,
            spot: RetouchSpot {
                mode: RetouchMode::Heal,
                points: vec![MaskPoint { x: 0.5, y: 0.5 }],
                radius: 0.1,
                feather: 0.0,
                opacity: 1.0,
                source_offset: MaskPoint { x: 0.0, y: 0.0 },
            },
            options: PreviewOptions::default(),
            liveness: control.sample(21),
        }
    }

    #[test]
    fn a_source_is_found_on_the_preview_base_unless_the_photo_was_closed() {
        let (sender, receiver) = mpsc::channel();
        let sink = EventSink::new(sender, crate::wake::noop());
        let pipeline = CpuPipeline::default();
        let mut cache = PreviewCache::default();
        let control = RangeJobControl::default();
        process_retouch_source(&job(&control), &sink, &pipeline, &mut cache);
        let event = receiver.try_recv().expect("an answer");
        let WorkerEvent::RetouchSourceFound {
            document_id: 21,
            id: 7,
            source: Ok(source),
        } = event
        else {
            panic!("not the source: {event:?}");
        };
        assert!(source.x != 0.0 || source.y != 0.0, "{source:?}");

        let closed = job(&control);
        control.cancel_document(21);
        process_retouch_source(&closed, &sink, &pipeline, &mut cache);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn a_target_that_covers_the_photo_takes_the_source_beside_it() {
        let spot = |x, radius| RetouchSpot {
            points: vec![MaskPoint { x, y: 0.4 }],
            radius,
            ..job(&RangeJobControl::default()).spot
        };
        // An extent of 0.04 of the long edge; the width of a portrait of 2:3 is shorter.
        assert!((beside(&spot(0.2, 0.02), 1.5).x - 0.046).abs() < 1e-6);
        assert!((beside(&spot(0.2, 0.02), 2.0 / 3.0).x - 0.069).abs() < 1e-6);
        assert!((beside(&spot(0.7, 0.02), 1.5).x + 0.046).abs() < 1e-6);
    }
}
