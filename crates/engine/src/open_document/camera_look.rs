//! The Matched rendering profile's per-photo camera look.
//!
//! Choosing Matched renders at once with the static typical look. In the
//! background the engine fits the photo's own look to its embedded JPEG; when
//! that arrives it is stored in the recipe (so it persists in the sidecar) and
//! the preview refreshes. The fit is derived data: it never enters undo
//! history. It is redone when the camera profile changes under it, since color
//! is fitted against the active profile, and once each time the photo is
//! opened, so a fit stored by an older version of the fitting is replaced.
//! The fit is deterministic, so an up-to-date stored fit stays as it is.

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
    /// until the camera profile changes.
    Unavailable(CameraProfileSelection),
}

impl CameraLookState {
    const fn profile(&self) -> Option<&CameraProfileSelection> {
        match self {
            Self::Idle => None,
            Self::Pending(profile) | Self::Ready(_, profile) | Self::Unavailable(profile) => {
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

    /// Bring the recipe and fit state in line, as needed by the current recipe.
    /// Cheap enough to run every frame. Returns whether the recipe changed, so
    /// the caller must queue a preview.
    pub fn sync_camera_look(&mut self, coordinator: &RenderCoordinator) -> bool {
        let recipe = self.edits.recipe();
        if !matches!(
            recipe.rendering.profile,
            RenderingProfileSelection::RohditorMatched { .. }
        ) {
            return false;
        }
        let profile = recipe.color.camera_profile.clone();

        // A fit made against another camera profile no longer matches its color.
        if self
            .camera_look
            .profile()
            .is_some_and(|fitted_for| *fitted_for != profile)
        {
            self.camera_look = CameraLookState::Idle;
            return self.edits.apply_derived(|recipe| {
                recipe.rendering.camera_tone = None;
                recipe.rendering.camera_chroma = None;
            });
        }
        // A stored fit renders at once; it is still refitted once after opening.
        let stored = self.edits.recipe().rendering.camera_tone.as_ref();
        let settled = match &self.camera_look {
            CameraLookState::Idle => false,
            CameraLookState::Ready(look, _) => stored == Some(&look.tone.tone),
            CameraLookState::Pending(_) | CameraLookState::Unavailable(_) => true,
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
                    Err(message) => {
                        self.warning = Some(message);
                        CameraLookState::Unavailable(profile)
                    }
                };
                false
            }
            CameraLookState::Pending(_) | CameraLookState::Unavailable(_) => false,
        }
    }

    /// Record a finished (or failed) fit. Returns whether the recipe changed, so
    /// the caller must queue a preview.
    pub fn camera_look_ready(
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
            Ok(look) => {
                if let Err(error) = &look.chroma {
                    tracing::info!(%error, "camera chroma not matched; keeping the tone-only look");
                }
                CameraLookState::Ready(look, profile)
            }
            Err(message) => {
                self.warning = Some(format!(
                    "Matched look: {message}. Using the typical camera look."
                ));
                CameraLookState::Unavailable(profile)
            }
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rohditor_core::default_recipe;
    use rohditor_edit::{CAMERA_CHROMA_KNOTS, CameraChroma, CameraTone};
    use rohditor_look::{ChromaFitError, ToneFit};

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
        document.camera_look = CameraLookState::Unavailable(profile);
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
        recipe.rendering.camera_chroma = Some(CameraChroma {
            gains: [0.5; CAMERA_CHROMA_KNOTS],
        });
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
            chroma: Err(ChromaFitError::NoMeasurableColor),
        };
        assert!(document.camera_look_ready(&coordinator, &profile, Ok(Box::new(look))));
        let rendering = &document.edits.recipe().rendering;
        assert_eq!(rendering.camera_tone, Some(fresh));
        assert_eq!(rendering.camera_chroma, None);
    }
}
