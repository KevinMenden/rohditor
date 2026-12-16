//! Per-document state of the preview-resolution HDR headroom overlay: what is shown, what is
//! requested of the worker, and whether a render is in flight.

use rohditor_core::{HeadroomMap, PreviewOptions};

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;
use crate::document::PreviewTicket;

#[derive(Debug, Clone, PartialEq, Eq)]
struct HeadroomKey {
    revision: u64,
    headroom_stops: u8,
    full_frame: bool,
    options: PreviewOptions,
    neural_ready: bool,
}

#[derive(Default)]
pub(super) struct HeadroomOverlayState {
    /// Key of the overlay currently shown by the frontend.
    shown: Option<HeadroomKey>,
    /// Key of the latest request sent to the worker (kept after failure so ticks do not loop).
    requested: Option<HeadroomKey>,
    in_flight: bool,
}

impl HeadroomOverlayState {
    pub(super) const fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    pub(super) fn clear_in_flight(&mut self) {
        self.in_flight = false;
    }
}

/// What the frontend should do with the HDR headroom overlay image it displays.
#[derive(Debug, PartialEq)]
#[must_use]
pub enum HeadroomUpdate {
    Keep,
    Clear,
    Show(HeadroomMap),
}

impl OpenDocument {
    /// Bring the HDR headroom overlay in line with `enabled`, `headroom_stops`, and the current
    /// recipe/presentation. Cheap when nothing changed.
    pub fn refresh_headroom_overlay(
        &mut self,
        coordinator: &RenderCoordinator,
        enabled: bool,
        headroom_stops: u8,
        options: PreviewOptions,
    ) -> HeadroomUpdate {
        if !enabled {
            coordinator.cancel_headroom_overlay(self.id);
            let had_state =
                self.headroom_overlay.shown.is_some() || self.headroom_overlay.requested.is_some();
            self.headroom_overlay = HeadroomOverlayState::default();
            return if had_state {
                HeadroomUpdate::Clear
            } else {
                HeadroomUpdate::Keep
            };
        }
        if self.open_status.is_some() {
            return HeadroomUpdate::Keep;
        }
        let Some(frame) = self.frame.clone() else {
            return HeadroomUpdate::Keep;
        };
        let key = HeadroomKey {
            revision: self.edits.revision(),
            headroom_stops,
            full_frame: self.preview.full_frame_requested(),
            options,
            neural_ready: self.preview.neural_ready,
        };
        if self.headroom_overlay.shown.as_ref() == Some(&key)
            || self.headroom_overlay.requested.as_ref() == Some(&key)
        {
            return HeadroomUpdate::Keep;
        }
        let mut recipe = self.edits.recipe().clone();
        if key.full_frame {
            recipe.geometry.crop = None;
        }
        match coordinator.render_headroom_overlay(
            self.ticket(),
            frame,
            recipe,
            headroom_stops,
            key.full_frame,
            options,
        ) {
            Ok(()) => {
                self.headroom_overlay.requested = Some(key);
                self.headroom_overlay.in_flight = true;
                HeadroomUpdate::Keep
            }
            Err(_) => {
                self.headroom_overlay = HeadroomOverlayState::default();
                HeadroomUpdate::Clear
            }
        }
    }

    /// The worker finished rendering a headroom overlay map. Show it only when it answers the
    /// latest request and the document still matches that revision and crop presentation.
    pub fn headroom_overlay_ready(
        &mut self,
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        overlay: HeadroomMap,
    ) -> HeadroomUpdate {
        let Some(requested) = self.headroom_overlay.requested.as_ref() else {
            return HeadroomUpdate::Keep;
        };
        if (
            requested.revision,
            requested.headroom_stops,
            requested.full_frame,
        ) != (ticket.revision, headroom_stops, full_frame)
        {
            return HeadroomUpdate::Keep;
        }
        let key = self.headroom_overlay.requested.take();
        self.headroom_overlay.in_flight = false;
        if self.edits.revision() == ticket.revision
            && self.preview.full_frame_requested() == full_frame
        {
            self.headroom_overlay.shown = key;
            HeadroomUpdate::Show(overlay)
        } else {
            HeadroomUpdate::Keep
        }
    }

    /// A headroom overlay render failed. Clear any stale overlay and warn the user, keeping the
    /// failed key in `requested` so ticks do not retry the failing request.
    pub fn headroom_overlay_failed(
        &mut self,
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        message: &str,
    ) -> HeadroomUpdate {
        let matches_request = self
            .headroom_overlay
            .requested
            .as_ref()
            .is_some_and(|requested| {
                (
                    requested.revision,
                    requested.headroom_stops,
                    requested.full_frame,
                ) == (ticket.revision, headroom_stops, full_frame)
            });
        if !matches_request {
            return HeadroomUpdate::Keep;
        }
        self.headroom_overlay.in_flight = false;
        self.headroom_overlay.shown = None;
        self.warning = Some(format!(
            "The HDR headroom overlay could not be rendered: {message}"
        ));
        HeadroomUpdate::Clear
    }

    /// Whether no headroom overlay render is currently in flight.
    #[must_use]
    pub const fn is_headroom_overlay_settled(&self) -> bool {
        !self.headroom_overlay.is_in_flight()
    }

    /// Whether the shown headroom overlay matches the displayed preview's crop presentation.
    #[must_use]
    pub fn shows_headroom_overlay(&self) -> bool {
        self.headroom_overlay
            .shown
            .as_ref()
            .is_some_and(|shown| shown.full_frame == self.preview.full_frame_shown())
    }

    /// Drop any tracked headroom overlay state on the document.
    pub fn forget_headroom_overlay(&mut self) {
        self.headroom_overlay = HeadroomOverlayState::default();
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use rohditor_core::{HeadroomMap, PreviewOptions, default_recipe};
    use rohditor_image::{ExtendedLinearRgbImage, RgbPrimaries};

    use super::*;
    use crate::coordinator::fake_frame;

    fn coordinator() -> RenderCoordinator {
        RenderCoordinator::new(crate::wake::noop()).expect("worker starts")
    }

    fn opened_document() -> OpenDocument {
        let mut document =
            OpenDocument::opening(7, PathBuf::from("fixture.arw"), default_recipe(None), None);
        document.raw_ready(Arc::new(fake_frame()));
        document
    }

    fn sample_map() -> HeadroomMap {
        let image = ExtendedLinearRgbImage::new(
            2,
            1,
            6,
            RgbPrimaries::Srgb,
            4.0,
            vec![0.5, 0.5, 0.5, 2.0, 2.0, 2.0],
        )
        .expect("extended image");
        HeadroomMap::from_extended_linear(&image)
    }

    #[test]
    fn disabled_overlay_clears_only_when_previously_active_or_requested() {
        let coordinator = coordinator();
        let mut document = opened_document();
        let options = PreviewOptions::default();

        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, false, 2, options),
            HeadroomUpdate::Keep
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());

        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        assert!(!document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, false, 2, options),
            HeadroomUpdate::Clear
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());
    }

    #[test]
    fn request_ready_and_dedup_transitions_track_revision_stops_and_crop() {
        let coordinator = coordinator();
        let mut document = opened_document();
        let options = PreviewOptions::default();

        // First request while enabled starts an in-flight render; repeated ticks do not re-send.
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        let requested_rev0 = document.headroom_overlay.requested.clone();
        assert!(requested_rev0.is_some());
        assert!(!document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        assert_eq!(document.headroom_overlay.requested, requested_rev0);

        // Stale ticket (wrong headroom or revision) is ignored while rev 0 is in flight.
        assert_eq!(
            document.headroom_overlay_ready(document.ticket(), 3, false, sample_map()),
            HeadroomUpdate::Keep
        );
        assert!(!document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());

        // Matching ready event installs the map and settles.
        let ticket = document.ticket();
        assert_eq!(
            document.headroom_overlay_ready(ticket, 2, false, sample_map()),
            HeadroomUpdate::Show(sample_map())
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(document.shows_headroom_overlay());
        assert_eq!(document.headroom_overlay.requested, None);
        assert_eq!(document.headroom_overlay.shown, requested_rev0);

        // Identical key stays Keep without starting a worker job.
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        assert!(document.is_headroom_overlay_settled());

        // Changing headroom stops triggers a new request.
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 3, options),
            HeadroomUpdate::Keep
        );
        assert!(!document.is_headroom_overlay_settled());
        assert_eq!(
            document.headroom_overlay_ready(ticket, 3, false, sample_map()),
            HeadroomUpdate::Show(sample_map())
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(document.shows_headroom_overlay());

        // Full-frame toggle triggers a new request; while preview.full_frame_shown() still
        // reflects the cropped frame, shows_headroom_overlay() stays false.
        document.preview.request_full_frame(true);
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 3, options),
            HeadroomUpdate::Keep
        );
        assert!(!document.is_headroom_overlay_settled());
        assert_eq!(
            document.headroom_overlay_ready(ticket, 3, true, sample_map()),
            HeadroomUpdate::Show(sample_map())
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(!document.shows_headroom_overlay());

        // If recipe moved on before the ready event arrived, the stale map is not shown.
        let mut next = document.edits.recipe().clone();
        next.light.exposure_ev = 1.0;
        assert!(document.edits.set_discrete(next));
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 3, options),
            HeadroomUpdate::Keep
        );
        let new_ticket = document.ticket();
        let mut newer = document.edits.recipe().clone();
        newer.light.exposure_ev = 1.5;
        assert!(document.edits.set_discrete(newer));
        assert_eq!(
            document.headroom_overlay_ready(new_ticket, 3, true, sample_map()),
            HeadroomUpdate::Keep
        );
        assert!(document.is_headroom_overlay_settled());
    }

    #[test]
    fn failure_warns_clears_and_does_not_retry_until_inputs_change() {
        let coordinator = coordinator();
        let mut document = opened_document();
        let options = PreviewOptions::default();

        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        let ticket = document.ticket();
        assert_eq!(
            document.headroom_overlay_failed(ticket, 2, false, "bad math"),
            HeadroomUpdate::Clear
        );
        assert!(document.is_headroom_overlay_settled());
        assert!(
            document
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("bad math"))
        );

        // Next tick keeps without retrying the same failing inputs.
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 2, options),
            HeadroomUpdate::Keep
        );
        assert!(document.is_headroom_overlay_settled());

        // Changing stops triggers a fresh request.
        assert_eq!(
            document.refresh_headroom_overlay(&coordinator, true, 4, options),
            HeadroomUpdate::Keep
        );
        assert!(!document.is_headroom_overlay_settled());
        document.forget_headroom_overlay();
        assert!(document.is_headroom_overlay_settled());
    }
}
