//! New retouch spots of an open document: from the drawn target to a spot in the recipe.
//!
//! ```text
//! place_spot         -> worker looks for a source           (WorkerEvent::RetouchSourceFound)
//! spot_source_found  -> the spot has its source
//! sync_placed_spots  -> the spot joins the recipe           (one undo step)
//! ```
//!
//! Several spots can be on their way; they join in the order they were placed. A target is a
//! place on the photo, so edits made meanwhile do not stale it. While a slider or a spot is
//! being dragged the new spot waits, so that the drag stays one undo step.

use rohditor_core::PreviewOptions;
use rohditor_edit::{MaskPoint, RetouchSpot};

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;
use crate::tools::RetouchLimit;

/// The spots that are not in the recipe yet.
#[derive(Debug, Default)]
pub(super) struct PlacedSpots {
    next_id: u64,
    /// In the order they were placed.
    waiting: Vec<Waiting>,
}

#[derive(Debug)]
struct Waiting {
    id: u64,
    spot: RetouchSpot,
    has_source: bool,
}

impl OpenDocument {
    /// Add `spot`, whose source offset is ignored: the worker looks for a source first.
    pub fn place_spot(
        &mut self,
        coordinator: &RenderCoordinator,
        spot: RetouchSpot,
        options: PreviewOptions,
    ) {
        let Some(frame) = self.frame.clone() else {
            return;
        };
        let ticket = self.ticket();
        let recipe = self.edits.recipe().clone();
        let id = self.await_source(spot.clone());
        if let Err(message) =
            coordinator.find_retouch_source(ticket, frame, recipe, id, spot, options)
        {
            self.placed_spots.waiting.retain(|waiting| waiting.id != id);
            self.error = Some(message);
        }
    }

    fn await_source(&mut self, spot: RetouchSpot) -> u64 {
        let placed = &mut self.placed_spots;
        let id = placed.next_id;
        placed.next_id += 1;
        placed.waiting.push(Waiting {
            id,
            spot,
            has_source: false,
        });
        id
    }

    /// The spots that are on their way into the recipe, to show them meanwhile.
    pub fn spots_being_placed(&self) -> impl Iterator<Item = &RetouchSpot> {
        self.placed_spots
            .waiting
            .iter()
            .map(|waiting| &waiting.spot)
    }

    /// Take back the spot placed last, if it is not in the recipe yet: undo, for a change that
    /// is newer than any in the history.
    pub fn cancel_placed_spot(&mut self) -> bool {
        self.placed_spots.waiting.pop().is_some()
    }

    /// The worker found a source for spot `id`, or could not look for one: then the spot is
    /// dropped, and the error says why.
    pub(super) fn spot_source_found(&mut self, id: u64, source: Result<MaskPoint, String>) {
        let waiting = &mut self.placed_spots.waiting;
        let Some(index) = waiting.iter().position(|waiting| waiting.id == id) else {
            return;
        };
        match source {
            Ok(source) => {
                waiting[index].spot.source_offset = source;
                waiting[index].has_source = true;
            }
            Err(message) => {
                waiting.remove(index);
                self.error = Some(message);
            }
        }
    }

    /// Add the spots that have their source to the recipe, one undo step each. Returns the index
    /// of the last one added; the caller must queue a preview then.
    #[must_use = "the caller must queue a preview"]
    pub fn sync_placed_spots(&mut self) -> Option<usize> {
        let mut added = None;
        while !self.edits.gesture_active()
            && self
                .placed_spots
                .waiting
                .first()
                .is_some_and(|waiting| waiting.has_source)
        {
            let Waiting { spot, .. } = self.placed_spots.waiting.remove(0);
            let recipe = self.edits.recipe();
            if let Some(limit) = RetouchLimit::reached(recipe, &spot) {
                self.notice = Some(limit.to_string());
                continue;
            }
            let mut next = recipe.clone();
            next.retouch.spots.push(spot);
            let index = next.retouch.spots.len() - 1;
            if self.edits.set_discrete(next) {
                self.notice = None;
                added = Some(index);
            }
        }
        added
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rohditor_core::default_recipe;
    use rohditor_edit::{MAX_RETOUCH_SPOTS, RetouchMode};

    use super::*;

    fn document() -> OpenDocument {
        OpenDocument::opening(1, PathBuf::from("a.arw"), default_recipe(None), None)
    }

    fn spot(x: f32) -> RetouchSpot {
        RetouchSpot {
            mode: RetouchMode::Heal,
            points: vec![MaskPoint { x, y: 0.4 }],
            radius: 0.02,
            feather: 0.5,
            opacity: 1.0,
            source_offset: MaskPoint { x: 0.0, y: 0.0 },
        }
    }

    const SOURCE: MaskPoint = MaskPoint { x: 0.1, y: -0.05 };

    #[test]
    fn spots_join_in_the_order_they_were_placed_one_undo_step_each() {
        let mut document = document();
        let first = document.await_source(spot(0.2));
        let second = document.await_source(spot(0.7));
        document.spot_source_found(second, Ok(SOURCE));
        assert_eq!(document.sync_placed_spots(), None, "the first is not ready");
        document.spot_source_found(first, Ok(SOURCE));
        assert_eq!(document.sync_placed_spots(), Some(1));
        let spots = &document.edits.recipe().retouch.spots;
        assert_eq!([spots[0].points[0].x, spots[1].points[0].x], [0.2, 0.7]);
        assert_eq!(spots[0].source_offset, SOURCE);
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe().retouch.spots.len(), 1);
        assert_eq!(document.sync_placed_spots(), None, "added once");
    }

    #[test]
    fn a_spot_waits_for_a_gesture_to_end() {
        let mut document = document();
        let id = document.await_source(spot(0.2));
        document.spot_source_found(id, Ok(SOURCE));
        document.edits.begin_gesture();
        let mut next = document.edits.recipe().clone();
        next.light.exposure_ev = 1.0;
        assert!(document.edits.set_during_gesture(next));
        assert_eq!(document.sync_placed_spots(), None);
        assert_eq!(document.spots_being_placed().count(), 1);
        document.edits.finish_gesture();
        assert_eq!(document.sync_placed_spots(), Some(0));
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe().light.exposure_ev, 1.0);
    }

    #[test]
    fn undo_takes_back_the_spot_that_is_still_on_its_way() {
        let mut document = document();
        let id = document.await_source(spot(0.2));
        assert!(document.cancel_placed_spot());
        document.spot_source_found(id, Ok(SOURCE));
        assert_eq!(document.sync_placed_spots(), None);
        assert!(!document.cancel_placed_spot());
    }

    #[test]
    fn a_failed_search_drops_the_spot_and_says_why() {
        let mut document = document();
        let failed = document.await_source(spot(0.2));
        let id = document.await_source(spot(0.7));
        document.spot_source_found(failed, Err("no image".to_owned()));
        assert_eq!(document.error.as_deref(), Some("no image"));
        document.spot_source_found(id, Ok(SOURCE));
        assert_eq!(document.sync_placed_spots(), Some(0));
        assert_eq!(document.edits.recipe().retouch.spots[0].points[0].x, 0.7);
    }

    #[test]
    fn a_full_recipe_says_so() {
        let mut document = document();
        let mut full = document.edits.recipe().clone();
        full.retouch.spots = vec![spot(0.2); MAX_RETOUCH_SPOTS];
        assert!(document.edits.set_discrete(full));
        let id = document.await_source(spot(0.5));
        document.spot_source_found(id, Ok(SOURCE));
        assert_eq!(document.sync_placed_spots(), None);
        assert_eq!(document.spots_being_placed().count(), 0);
        let notice = document.notice.expect("a notice");
        assert!(notice.contains("512"), "{notice}");
    }
}
