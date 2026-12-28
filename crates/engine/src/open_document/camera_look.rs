//! The Matched rendering profile's per-photo camera look.
//!
//! Choosing Matched renders at once with the static typical look. In the
//! background the engine fits the photo's own look to its embedded JPEG; when
//! that arrives it is stored in the recipe (so it persists in the sidecar) and
//! the preview refreshes. The fit is derived data: it never enters undo
//! history. It is redone when the camera profile changes under it, since the
//! fit renders with the active profile, and checked once each time the photo is
//! opened, so a fit saved by an older version of the fitting is replaced.
//! The fit is deterministic, so an up-to-date saved fit stays as it is.
//!
//! Fits are kept in the coordinator's camera look cache. A photo whose look is stored there gets
//! it before the first preview ([`OpenDocument::use_cached_camera_look`]), so it is neither fitted
//! again nor shown twice.

use rohditor_core::CameraLook;
use rohditor_edit::{CameraProfileSelection, RenderingProfileSelection};

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;

/// Where a document stands with fitting its camera look.
#[derive(Debug, Default)]
pub enum CameraLookState {
    /// Nothing requested yet.
    #[default]
    Idle,
    /// A fit is running for this camera profile.
    Pending(CameraProfileSelection),
    /// A fit finished for this camera profile.
    Ready(Box<CameraLook>, CameraProfileSelection),
    /// The fit was refused or failed; the static look stays. Not retried
    /// until the camera profile changes. The text says why.
    Unavailable(CameraProfileSelection, String),
}

impl CameraLookState {
    const fn profile(&self) -> Option<&CameraProfileSelection> {
        match self {
            Self::Idle => None,
            Self::Pending(profile) | Self::Ready(_, profile) | Self::Unavailable(profile, _) => {
                Some(profile)
            }
        }
    }
}

impl OpenDocument {
    /// Whether a fit is running and will change the picture when it arrives.
    pub(super) const fn camera_look_pending(&self) -> bool {
        matches!(self.camera_look, CameraLookState::Pending(_))
    }

    /// Whether the recipe renders with the photo's own look.
    fn wants_camera_look(&self) -> bool {
        matches!(
            self.edits.recipe().rendering.profile,
            RenderingProfileSelection::RohditorMatched { .. }
        )
    }

    /// Why the photo is shown with the typical camera look instead of its own. Kept apart from
    /// `warning`, which the next preview clears.
    pub fn camera_look_warning(&self) -> Option<String> {
        // A look saved with the edit is still used when fitting it again fails.
        let typical =
            self.wants_camera_look() && self.edits.recipe().rendering.camera_tone.is_none();
        match &self.camera_look {
            CameraLookState::Unavailable(_, reason) if typical => Some(format!(
                "Matched look: {reason}. Using the typical camera look."
            )),
            _ => None,
        }
    }

    /// Apply the stored outcome of the fit, if there is one and nothing was fitted yet. Call it
    /// when the RAW frame arrived, before the first preview is queued, so that preview already
    /// has the look. Returns whether the recipe changed.
    pub(super) fn use_cached_camera_look(&mut self, coordinator: &RenderCoordinator) -> bool {
        if !self.wants_camera_look() || !matches!(self.camera_look, CameraLookState::Idle) {
            return false;
        }
        let Some(frame) = self.frame.as_deref() else {
            return false;
        };
        let profile = self.edits.recipe().color.camera_profile.clone();
        let Some(outcome) = coordinator.cached_camera_look(&self.path, frame, &profile) else {
            return false;
        };
        self.camera_look = CameraLookState::Pending(profile.clone());
        self.camera_look_ready(coordinator, &profile, outcome.map(Box::new))
    }

    /// Bring the recipe and fit state in line, as needed by the current recipe.
    /// Cheap enough to run every frame. Returns whether the recipe changed, so
    /// the caller must queue a preview.
    pub fn sync_camera_look(&mut self, coordinator: &RenderCoordinator) -> bool {
        if !self.wants_camera_look() {
            return false;
        }
        let profile = self.edits.recipe().color.camera_profile.clone();

        // A fit made against another camera profile no longer matches its render.
        if self
            .camera_look
            .profile()
            .is_some_and(|fitted_for| *fitted_for != profile)
        {
            self.camera_look = CameraLookState::Idle;
            let cleared = self.edits.apply_derived(|recipe| {
                recipe.rendering.camera_tone = None;
            });
            return self.use_cached_camera_look(coordinator) || cleared;
        }
        if matches!(self.camera_look, CameraLookState::Idle)
            && self.use_cached_camera_look(coordinator)
        {
            return true;
        }
        // A saved fit renders at once; it is still checked once after opening.
        let stored = self.edits.recipe().rendering.camera_tone.as_ref();
        let settled = match &self.camera_look {
            CameraLookState::Idle => false,
            CameraLookState::Ready(look, _) => stored == Some(&look.tone.tone),
            CameraLookState::Pending(_) | CameraLookState::Unavailable(..) => true,
        };
        if stored.is_some() && settled {
            return false;
        }

        match &self.camera_look {
            CameraLookState::Ready(look, _) => {
                let look = look.clone();
                self.edits
                    .apply_derived(|recipe| look.store_in(&mut recipe.rendering))
            }
            CameraLookState::Idle => {
                let Some(frame) = self.frame.clone() else {
                    return false;
                };
                let request =
                    coordinator.fit_camera_look(self.id, self.path.clone(), frame, profile.clone());
                self.camera_look = match request {
                    Ok(()) => CameraLookState::Pending(profile),
                    Err(message) => CameraLookState::Unavailable(profile, message),
                };
                false
            }
            CameraLookState::Pending(_) | CameraLookState::Unavailable(..) => false,
        }
    }

    /// Record a finished (or failed) fit. Returns whether the recipe changed, so
    /// the caller must queue a preview.
    pub(super) fn camera_look_ready(
        &mut self,
        coordinator: &RenderCoordinator,
        fitted_for: &CameraProfileSelection,
        result: Result<Box<CameraLook>, String>,
    ) -> bool {
        self.record_camera_look(fitted_for, result) && self.sync_camera_look(coordinator)
    }

    /// Record a finished (or failed) fit without bringing the recipe in line with it (see
    /// [`Self::sync_camera_look`]). Returns whether it was the awaited one.
    pub(super) fn record_camera_look(
        &mut self,
        fitted_for: &CameraProfileSelection,
        result: Result<Box<CameraLook>, String>,
    ) -> bool {
        // Only the result of the fit currently awaited is kept: after a camera
        // profile change a newer request replaces it and this one is stale.
        if !matches!(&self.camera_look, CameraLookState::Pending(profile) if profile == fitted_for)
        {
            return false;
        }
        let profile = fitted_for.clone();
        self.camera_look = match result {
            Ok(look) => CameraLookState::Ready(look, profile),
            Err(message) => CameraLookState::Unavailable(profile, message),
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rohditor_core::default_recipe;
    use rohditor_edit::CameraTone;
    use rohditor_look::ToneFit;

    use super::*;

    #[test]
    fn a_document_settles_once_open_previewed_and_fitted() {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("fixture.arw"), default_recipe(None), None);
        assert!(!document.is_settled(), "still opening");
        document.open_status = None;
        assert!(!document.is_settled(), "no histogram for the edits yet");
        document.preview.histogram_revision = Some(document.edits.revision());
        assert!(document.is_settled());
        let profile = document.edits.recipe().color.camera_profile.clone();
        document.camera_look = CameraLookState::Pending(profile.clone());
        assert!(!document.is_settled(), "a look fit will change the picture");
        document.camera_look = CameraLookState::Unavailable(profile, "too small".to_owned());
        assert!(document.is_settled());
        document.preview.status = Some((2, "Rendering".to_owned()));
        assert!(!document.is_settled(), "a preview is rendering");
    }

    #[test]
    fn a_fresh_fit_replaces_the_one_stored_in_the_sidecar() {
        let stored = CameraTone {
            knots: vec![[0.0, 0.0], [0.5, 0.4], [1.0, 1.0]],
        };
        let fresh = CameraTone {
            knots: vec![[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]],
        };
        let mut recipe = default_recipe(None);
        recipe.rendering.camera_tone = Some(stored);
        let mut document = OpenDocument::opening(1, PathBuf::from("fixture.arw"), recipe, None);
        let coordinator = RenderCoordinator::new(crate::wake::noop()).expect("worker starts");

        // Without a decoded frame there is nothing to fit yet; the stored fit renders.
        assert!(!document.sync_camera_look(&coordinator));
        assert!(matches!(document.camera_look, CameraLookState::Idle));

        let profile = document.edits.recipe().color.camera_profile.clone();
        document.camera_look = CameraLookState::Pending(profile.clone());
        let look = CameraLook {
            tone: ToneFit {
                tone: fresh.clone(),
                distribution_error: 0.01,
            },
        };
        assert!(document.camera_look_ready(&coordinator, &profile, Ok(Box::new(look))));
        assert_eq!(document.edits.recipe().rendering.camera_tone, Some(fresh));
    }

    /// A new photo whose frame arrived, and a coordinator that keeps camera looks in `root`.
    fn cached_session(root: &std::path::Path) -> (RenderCoordinator, OpenDocument) {
        let mut coordinator = RenderCoordinator::new(crate::wake::noop()).expect("worker starts");
        coordinator.use_camera_look_cache(crate::camera_look_cache::CameraLookCache::new(root));
        let mut frame = crate::coordinator::fake_frame();
        frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
            size_bytes: 4,
            modified_unix_nanos: Some(1),
            filesystem_device: Some(1),
            filesystem_inode: Some(1),
        });
        let mut document =
            OpenDocument::opening(1, PathBuf::from("fixture.arw"), default_recipe(None), None);
        document.raw_ready(std::sync::Arc::new(frame));
        (coordinator, document)
    }

    fn store(
        coordinator: &RenderCoordinator,
        document: &OpenDocument,
        profile: &CameraProfileSelection,
        outcome: Result<&CameraLook, &str>,
    ) {
        let info = &document.frame.as_ref().expect("frame").info;
        (coordinator.camera_look_cache().expect("cache in use"))
            .entry(&document.path, info, profile)
            .expect("identity is known")
            .store(outcome);
    }

    fn look(middle: f32) -> CameraLook {
        CameraLook {
            tone: ToneFit {
                tone: CameraTone {
                    knots: vec![[0.0, 0.0], [0.5, middle], [1.0, 1.0]],
                },
                distribution_error: 0.01,
            },
        }
    }

    #[test]
    fn a_stored_look_is_in_the_first_preview_and_is_not_fitted_again() {
        let root = tempfile::tempdir().expect("folder");
        let (coordinator, mut document) = cached_session(root.path());
        let automatic = CameraProfileSelection::Automatic;
        store(&coordinator, &document, &automatic, Ok(&look(0.6)));

        assert!(document.use_cached_camera_look(&coordinator));
        let tone = |document: &OpenDocument| document.edits.recipe().rendering.camera_tone.clone();
        assert_eq!(tone(&document), Some(look(0.6).tone.tone));
        assert!(!document.edits.is_dirty() && !document.edits.can_undo());
        assert!(!document.sync_camera_look(&coordinator));
        assert!(matches!(document.camera_look, CameraLookState::Ready(..)));

        // Another camera profile takes the look that was fitted with it, in the same step.
        let matrix = CameraProfileSelection::Matrix(
            crate::preview_cache::test_support::camera_profile(0.0, 'a'),
        );
        store(&coordinator, &document, &matrix, Ok(&look(0.7)));
        let mut recipe = document.edits.recipe().clone();
        recipe.color.camera_profile = matrix;
        document.edits.set_discrete(recipe);
        assert!(document.sync_camera_look(&coordinator));
        assert_eq!(tone(&document), Some(look(0.7).tone.tone));
    }

    #[test]
    fn a_stored_refusal_is_not_tried_again_but_a_photo_without_an_entry_is_fitted() {
        let root = tempfile::tempdir().expect("folder");
        let (coordinator, mut document) = cached_session(root.path());
        assert!(!document.use_cached_camera_look(&coordinator));
        assert!(matches!(document.camera_look, CameraLookState::Idle));

        let automatic = CameraProfileSelection::Automatic;
        store(&coordinator, &document, &automatic, Err("too small"));
        assert!(!document.sync_camera_look(&coordinator));
        let warning = document.camera_look_warning().expect("says why");
        assert!(warning.contains("too small"), "{warning}");
        // It only concerns the Matched look, and not a photo that has a saved one.
        let mut recipe = document.edits.recipe().clone();
        recipe.rendering.camera_tone = Some(look(0.6).tone.tone);
        document.edits.set_discrete(recipe.clone());
        assert_eq!(document.camera_look_warning(), None);
        recipe.rendering.camera_tone = None;
        recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
        document.edits.set_discrete(recipe);
        assert_eq!(document.camera_look_warning(), None);

        let root = tempfile::tempdir().expect("folder");
        let (coordinator, mut document) = cached_session(root.path());
        assert!(!document.sync_camera_look(&coordinator));
        assert!(document.camera_look_pending());
    }
}
