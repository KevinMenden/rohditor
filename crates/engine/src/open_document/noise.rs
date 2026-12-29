//! Automatic noise reduction: the per-photo default and the Detail panel's
//! Auto button.
//!
//! A newly opened photo (no saved edits, setting on) is profiled in the
//! background. When the profile arrives the derived color noise reduction
//! becomes part of the document's *default* recipe: it is applied without
//! entering undo history or dirtying the document, "Reset all" returns to it,
//! and it does not count as a user adjustment. The same estimate backs the
//! Auto button, which applies it as an ordinary, undoable edit for photos that
//! did not get it on open (saved edits, setting off).
//!
//! Estimates are kept in the coordinator's noise cache. A photo whose estimate is stored gets its
//! default before the first preview ([`OpenDocument::use_cached_noise_estimate`]), so it is
//! neither profiled again nor shown twice.

use rohditor_core::{NoiseProfile, RenderOptions, with_default_noise_reduction};
use rohditor_edit::NoiseReduction;

use super::OpenDocument;
use crate::coordinator::RenderCoordinator;

/// Why a noise estimate was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoisePurpose {
    /// The photo's default recipe, applied silently when the estimate arrives.
    Default,
    /// The Auto button: applied as a user edit when the estimate arrives.
    Suggestion,
}

#[derive(Debug, Default)]
enum NoiseStage {
    #[default]
    Idle,
    Pending(NoisePurpose),
    /// `None`: too small to profile, or the estimate failed.
    Ready(Option<NoiseProfile>),
}

/// The noise-reduction strength Auto would set, as far as it is known.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NoiseSuggestion {
    /// Not estimated yet; clicking Auto estimates first.
    Unknown,
    Estimating,
    /// The frame is too small to profile, or the estimate failed.
    Unavailable,
    Suggested {
        chroma: f32,
    },
}

/// Where a document stands with its noise estimate.
#[derive(Debug, Default)]
pub struct NoiseState {
    stage: NoiseStage,
    /// The estimate belongs to this document's default recipe. Set when a
    /// photo without saved edits is opened with automatic noise reduction on.
    default_applies: bool,
}

impl NoiseState {
    pub fn for_new_photo(automatic: bool) -> Self {
        Self {
            stage: NoiseStage::Idle,
            default_applies: automatic,
        }
    }

    /// The photo has a saved edit after all, which is taken as it is.
    pub(super) fn keep_saved_edit(&mut self) {
        self.default_applies = false;
    }

    /// The photo has no saved edit any more, so its recipe is the default one again, with the
    /// estimate if `automatic`. One that was made already is kept.
    pub(super) fn follow_default(&mut self, automatic: bool) {
        self.default_applies = automatic;
    }

    /// Another version of the edit is shown. An estimate under way for the Auto button was asked
    /// for the one before, so it is only good for a default recipe now.
    pub(super) fn drop_pending_suggestion(&mut self) {
        if matches!(self.stage, NoiseStage::Pending(NoisePurpose::Suggestion)) {
            self.stage = NoiseStage::Pending(NoisePurpose::Default);
        }
    }

    /// The profile the default recipe is derived from, once known.
    pub fn default_profile(&self) -> Option<&NoiseProfile> {
        match (&self.stage, self.default_applies) {
            (NoiseStage::Ready(profile), true) => profile.as_ref(),
            _ => None,
        }
    }

    fn profile(&self) -> Option<&NoiseProfile> {
        match &self.stage {
            NoiseStage::Ready(profile) => profile.as_ref(),
            _ => None,
        }
    }

    pub fn suggestion(&self) -> NoiseSuggestion {
        match &self.stage {
            NoiseStage::Idle => NoiseSuggestion::Unknown,
            NoiseStage::Pending(_) => NoiseSuggestion::Estimating,
            NoiseStage::Ready(None) => NoiseSuggestion::Unavailable,
            NoiseStage::Ready(Some(profile)) => NoiseSuggestion::Suggested {
                chroma: suggested_noise_reduction(profile).chroma,
            },
        }
    }
}

fn suggested_noise_reduction(profile: &NoiseProfile) -> NoiseReduction {
    with_default_noise_reduction(rohditor_edit::EditRecipe::default(), Some(profile))
        .noise_reduction
}

impl OpenDocument {
    /// Profile the photo in the background, unless that is already done or
    /// under way. A stored estimate is used at once instead; then this returns
    /// whether the recipe changed, so the caller must queue a preview.
    pub fn request_noise_estimate(
        &mut self,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
        purpose: NoisePurpose,
    ) -> bool {
        if !matches!(self.noise.stage, NoiseStage::Idle) {
            return false;
        }
        if let Some(changed) = self.use_stored_noise_estimate(coordinator, render_options, purpose)
        {
            return changed;
        }
        let Some(frame) = self.frame.clone() else {
            return false;
        };
        match coordinator.estimate_noise(self.id, &self.path, frame, render_options) {
            Ok(()) => self.noise.stage = NoiseStage::Pending(purpose),
            Err(message) => {
                self.warning = Some(format!("Noise estimate: {message}"));
                self.noise.stage = NoiseStage::Ready(None);
            }
        }
        false
    }

    /// The RAW frame arrived: apply the stored estimate of a new photo, if there is one. Call
    /// it before the first preview is queued, so that preview already has the default noise
    /// reduction.
    pub(super) fn use_cached_noise_estimate(
        &mut self,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
    ) {
        if self.noise.default_applies && matches!(self.noise.stage, NoiseStage::Idle) {
            self.use_stored_noise_estimate(coordinator, render_options, NoisePurpose::Default);
        }
    }

    /// The first preview is queued: start the default estimate for a new photo,
    /// unless its stored estimate was used. It runs after the preview, never
    /// competing with it. Returns whether the recipe changed (an estimate that
    /// was stored meanwhile, say by a batch export), so the caller must queue a
    /// preview.
    pub fn start_default_noise_estimate(
        &mut self,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
    ) -> bool {
        self.noise.default_applies
            && self.request_noise_estimate(coordinator, render_options, NoisePurpose::Default)
    }

    /// Whether the estimate for this new photo's default is still under way. Whoever else needs
    /// it, such as the **Smart preview** writer, should wait and find it in the noise cache,
    /// instead of measuring the photo again.
    pub const fn awaits_default_noise(&self) -> bool {
        self.noise.default_applies && matches!(self.noise.stage, NoiseStage::Pending(_))
    }

    /// Apply the stored estimate for `purpose`, as if it had just arrived. `None` when there is
    /// none; otherwise whether the recipe changed.
    fn use_stored_noise_estimate(
        &mut self,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
        purpose: NoisePurpose,
    ) -> Option<bool> {
        let frame = self.frame.as_deref()?;
        let profile = coordinator.cached_noise_profile(&self.path, frame, render_options)?;
        self.noise.stage = NoiseStage::Pending(purpose);
        Some(self.noise_profile_ready(Ok(profile)))
    }

    /// Record a finished estimate and apply it as its purpose asks. Returns
    /// whether the recipe changed, so the caller must queue a preview.
    pub(super) fn noise_profile_ready(
        &mut self,
        result: Result<Option<NoiseProfile>, String>,
    ) -> bool {
        let NoiseStage::Pending(purpose) = self.noise.stage else {
            return false;
        };
        let profile = match result {
            Ok(profile) => profile,
            Err(message) => {
                tracing::info!(%message, "noise estimate failed; noise reduction stays manual");
                self.warning = Some(format!("Noise estimate: {message}"));
                None
            }
        };
        self.noise.stage = NoiseStage::Ready(profile);
        match purpose {
            NoisePurpose::Default => self.apply_default_noise_reduction(),
            NoisePurpose::Suggestion => {
                let derived = self.noise.default_applies && self.apply_default_noise_reduction();
                self.apply_noise_suggestion_now() || derived
            }
        }
    }

    /// The Auto button: apply the suggestion, estimating first when needed.
    /// Returns whether the recipe changed, so the caller must queue a preview.
    pub fn apply_noise_suggestion(
        &mut self,
        coordinator: &RenderCoordinator,
        render_options: RenderOptions,
    ) -> bool {
        match self.noise.stage {
            NoiseStage::Ready(_) => self.apply_noise_suggestion_now(),
            NoiseStage::Idle => {
                self.request_noise_estimate(coordinator, render_options, NoisePurpose::Suggestion)
            }
            // Also apply the estimate that is under way.
            NoiseStage::Pending(_) => {
                self.noise.stage = NoiseStage::Pending(NoisePurpose::Suggestion);
                false
            }
        }
    }

    /// Store the derived default in a document that still has the neutral
    /// setting, as derived data (see `EditSession::apply_derived`). A user's own
    /// noise reduction wins.
    fn apply_default_noise_reduction(&mut self) -> bool {
        let target = self.default_recipe().noise_reduction;
        if self.edits.recipe().noise_reduction != NoiseReduction::default() {
            return false;
        }
        self.edits.apply_derived_throughout(|recipe| {
            if recipe.noise_reduction == NoiseReduction::default() {
                recipe.noise_reduction = target;
            }
        })
    }

    /// Set the color strength to the suggestion as an undoable user edit; the
    /// luminance settings stay as the user left them. Says so where it can do
    /// nothing.
    fn apply_noise_suggestion_now(&mut self) -> bool {
        let Some(profile) = self.noise.profile() else {
            self.notice = Some("The noise of this photo could not be estimated.".to_owned());
            return false;
        };
        let chroma = suggested_noise_reduction(profile).chroma;
        let mut next = self.edits.recipe().clone();
        next.noise_reduction.chroma = chroma;
        let changed = self.edits.set_discrete(next);
        if !changed && chroma == 0.0 {
            self.notice = Some("This photo needs no color noise reduction.".to_owned());
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rohditor_core::default_recipe;
    use rohditor_edit::EditRecipe;

    use super::*;

    /// Whether the recipe differs from the photo's defaults. The fitted camera look is derived
    /// from the photo rather than chosen, so it does not count.
    fn has_user_adjustments(document: &OpenDocument) -> bool {
        let mut current = document.edits.recipe().clone();
        current.rendering.camera_tone = None;
        current != document.default_recipe()
    }

    /// Noise at mid grey of roughly a corpus ISO 1000 photo (sigma 0.0063).
    fn noisy() -> NoiseProfile {
        NoiseProfile {
            a: 2.2e-4,
            b: 0.0,
            bins: 16,
            confident: true,
        }
    }

    #[test]
    fn a_photo_that_lost_its_saved_edit_gets_the_default_noise_reduction() {
        for stage in [
            NoiseStage::Ready(Some(noisy())),
            NoiseStage::Pending(NoisePurpose::Default),
        ] {
            let mut document = document(false, stage);
            document.noise.follow_default(true);
            let recipe = document.default_recipe();
            document.edits.replace_clean_baseline(recipe);
            document.noise_profile_ready(Ok(Some(noisy())));
            assert!(document.edits.recipe().noise_reduction.chroma > 0.0);
            assert!(!document.is_dirty());
        }
    }

    #[test]
    fn a_suggestion_for_another_version_is_not_applied() {
        let mut document = document(false, NoiseStage::Pending(NoisePurpose::Suggestion));
        document.noise.drop_pending_suggestion();
        assert!(!document.noise_profile_ready(Ok(Some(noisy()))));
        assert_eq!(document.edits.recipe(), &default_recipe(None));
        assert!(matches!(
            document.noise_suggestion(),
            NoiseSuggestion::Suggested { .. }
        ));
    }

    fn document(automatic: bool, stage: NoiseStage) -> OpenDocument {
        let mut document =
            OpenDocument::opening(1, PathBuf::from("fixture.arw"), default_recipe(None), None);
        document.noise = NoiseState {
            stage,
            default_applies: automatic,
        };
        document
    }

    /// A coordinator that keeps noise estimates in a fresh folder, and a document of a new
    /// photo whose frame has arrived. The frame is the tiny worker fixture with a file identity,
    /// so it can be cached.
    fn cached_session(name: &str) -> (RenderCoordinator, PathBuf, OpenDocument) {
        let root =
            std::env::temp_dir().join(format!("rohditor-open-noise-{name}-{}", std::process::id()));
        drop(std::fs::remove_dir_all(&root));
        let mut coordinator = RenderCoordinator::new(std::sync::Arc::new(|| {})).expect("workers");
        coordinator.use_noise_cache(crate::noise_cache::NoiseCache::new(&root));
        let mut document = document(true, NoiseStage::Idle);
        document.raw_ready(std::sync::Arc::new(identified_frame()));
        (coordinator, root, document)
    }

    fn identified_frame() -> rohditor_raw::RawFrame {
        let mut frame = crate::coordinator::fake_frame();
        frame.info.source_identity = Some(rohditor_raw::SourceIdentity {
            size_bytes: 4,
            modified_unix_nanos: Some(1),
            filesystem_device: Some(1),
            filesystem_inode: Some(1),
        });
        frame
    }

    fn store(coordinator: &RenderCoordinator, document: &OpenDocument, profile: NoiseProfile) {
        (coordinator.noise_cache().expect("cache in use"))
            .entry(
                &document.path,
                &document.frame.as_ref().expect("frame").info,
                RenderOptions::default(),
            )
            .expect("identity is known")
            .store(Some(&profile));
    }

    #[test]
    fn a_stored_estimate_is_the_default_before_the_first_preview_and_is_not_estimated_again() {
        let (coordinator, root, mut document) = cached_session("stored");
        store(&coordinator, &document, noisy());
        let options = RenderOptions::default();

        document.use_cached_noise_estimate(&coordinator, options);
        assert!(matches!(document.noise.stage, NoiseStage::Ready(Some(_))));
        assert!(document.edits.recipe().noise_reduction.chroma_active());
        assert!(!document.edits.is_dirty() && !document.edits.can_undo());
        // It is the photo's default, not an adjustment.
        assert_eq!(
            document.edits.recipe().noise_reduction,
            document.default_recipe().noise_reduction
        );
        // After the first preview: nothing left to estimate.
        document.start_default_noise_estimate(&coordinator, options);
        assert!(matches!(document.noise.stage, NoiseStage::Ready(Some(_))));
        drop(std::fs::remove_dir_all(root));
    }

    #[test]
    fn without_a_stored_estimate_the_estimate_runs_after_the_preview_and_is_stored() {
        let (coordinator, root, mut document) = cached_session("missing");
        let options = RenderOptions::default();
        document.use_cached_noise_estimate(&coordinator, options);
        assert!(matches!(document.noise.stage, NoiseStage::Idle));
        document.start_default_noise_estimate(&coordinator, options);
        assert!(matches!(
            document.noise.stage,
            NoiseStage::Pending(NoisePurpose::Default)
        ));

        // The worker stores what it found (the fixture is too small to profile) ...
        // Generous: on a loaded CI runner the worker can take long to start.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let result = loop {
            let ready = coordinator
                .try_events()
                .into_iter()
                .find_map(|event| match event {
                    crate::coordinator::WorkerEvent::NoiseProfileReady { result, .. } => {
                        Some(result)
                    }
                    _ => None,
                });
            if let Some(result) = ready {
                break result;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no noise profile arrived"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(result, Ok(None));
        // ... so the photo opened again does not wait for an estimate.
        let mut reopened = self::document(true, NoiseStage::Idle);
        reopened.raw_ready(std::sync::Arc::new(identified_frame()));
        reopened.use_cached_noise_estimate(&coordinator, options);
        assert!(matches!(reopened.noise.stage, NoiseStage::Ready(None)));
        drop(std::fs::remove_dir_all(root));
    }

    #[test]
    fn an_estimate_stored_after_the_first_lookup_still_asks_for_a_preview() {
        let (coordinator, root, mut document) = cached_session("late");
        let options = RenderOptions::default();
        document.use_cached_noise_estimate(&coordinator, options);
        assert!(matches!(document.noise.stage, NoiseStage::Idle));
        // Say a batch export stores it while the first preview is queued.
        store(&coordinator, &document, noisy());
        assert!(document.start_default_noise_estimate(&coordinator, options));
        assert!(document.edits.recipe().noise_reduction.chroma_active());
        drop(std::fs::remove_dir_all(root));
    }

    #[test]
    fn only_a_new_photo_awaits_its_default_noise_until_the_estimate_ends() {
        let (coordinator, root, mut document) = cached_session("awaits");
        let options = RenderOptions::default();
        document.start_default_noise_estimate(&coordinator, options);
        assert!(document.awaits_default_noise());
        // Auto changes what the estimate is for, not that it is awaited.
        document.apply_noise_suggestion(&coordinator, options);
        assert!(document.awaits_default_noise());
        document.noise_profile_ready(Err("the demosaic failed".to_owned()));
        assert!(!document.awaits_default_noise());

        let (coordinator, stored_root, mut stored) = cached_session("awaits-stored");
        store(&coordinator, &stored, noisy());
        stored.use_cached_noise_estimate(&coordinator, options);
        stored.start_default_noise_estimate(&coordinator, options);
        assert!(!stored.awaits_default_noise());

        // Saved edits or the setting off: nothing is estimated, except for Auto.
        let mut without_default = self::document(false, NoiseStage::Idle);
        without_default.raw_ready(std::sync::Arc::new(identified_frame()));
        without_default.start_default_noise_estimate(&coordinator, options);
        assert!(!without_default.awaits_default_noise());
        without_default.noise.stage = NoiseStage::Pending(NoisePurpose::Suggestion);
        assert!(!without_default.awaits_default_noise());
        drop(std::fs::remove_dir_all(root));
        drop(std::fs::remove_dir_all(stored_root));
    }

    #[test]
    fn auto_applies_a_stored_estimate_at_once() {
        let (coordinator, root, mut document) = cached_session("auto");
        // Saved edits: no default, but Auto finds the stored estimate.
        document.noise.default_applies = false;
        store(&coordinator, &document, noisy());
        let options = RenderOptions::default();
        document.use_cached_noise_estimate(&coordinator, options);
        assert!(matches!(document.noise.stage, NoiseStage::Idle));
        assert!(document.apply_noise_suggestion(&coordinator, options));
        assert!(document.edits.recipe().noise_reduction.chroma > 0.0);
        assert!(document.edits.can_undo());
        drop(std::fs::remove_dir_all(root));
    }

    #[test]
    fn the_estimate_joins_the_default_only_for_photos_that_opted_in() {
        let on = document(true, NoiseStage::Ready(Some(noisy())));
        assert!(on.default_recipe().noise_reduction.chroma > 0.0);
        // Still estimating, or setting off / saved edits: the default stays neutral.
        let pending = document(true, NoiseStage::Pending(NoisePurpose::Default));
        let off = document(false, NoiseStage::Ready(Some(noisy())));
        for document in [&pending, &off] {
            assert_eq!(
                document.default_recipe().noise_reduction,
                NoiseReduction::default()
            );
        }
    }

    #[test]
    fn derived_default_is_silent_undo_free_and_not_a_user_adjustment() {
        let mut document = document(true, NoiseStage::Ready(Some(noisy())));
        assert!(document.apply_default_noise_reduction());
        assert!(document.edits.recipe().noise_reduction.chroma_active());
        assert!(
            !document.edits.is_dirty(),
            "opening must not create a sidecar"
        );
        assert!(!document.edits.can_undo());
        assert!(!has_user_adjustments(&document));
        // Applying twice changes nothing.
        assert!(!document.apply_default_noise_reduction());
    }

    #[test]
    fn derived_default_never_overrides_the_users_noise_reduction() {
        let mut document = document(true, NoiseStage::Ready(Some(noisy())));
        let mut mine = document.edits.recipe().clone();
        mine.noise_reduction.luminance = 0.3;
        assert!(document.edits.set_discrete(mine));
        assert!(!document.apply_default_noise_reduction());
        assert_eq!(document.edits.recipe().noise_reduction.chroma, 0.0);
        assert_eq!(document.edits.recipe().noise_reduction.luminance, 0.3);
    }

    #[test]
    fn undo_keeps_a_default_that_arrived_after_an_edit() {
        let mut document = document(true, NoiseStage::Pending(NoisePurpose::Default));
        let mut brighter = document.edits.recipe().clone();
        brighter.light.exposure_ev = 0.5;
        assert!(document.edits.set_discrete(brighter));
        assert!(document.noise_profile_ready(Ok(Some(noisy()))));
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe().light.exposure_ev, 0.0);
        assert!(!has_user_adjustments(&document));
    }

    #[test]
    fn auto_also_waits_for_the_default_estimate() {
        let pending = || document(true, NoiseStage::Pending(NoisePurpose::Default));
        let coordinator = RenderCoordinator::new(std::sync::Arc::new(|| {})).expect("workers");
        let options = RenderOptions::default();
        // An own noise reduction keeps the default away, but not Auto.
        let mut edited = pending();
        let mut mine = edited.edits.recipe().clone();
        mine.noise_reduction.luminance = 0.3;
        assert!(edited.edits.set_discrete(mine));
        assert!(!edited.apply_noise_suggestion(&coordinator, options));
        assert!(edited.noise_profile_ready(Ok(Some(noisy()))));
        assert!(edited.edits.recipe().noise_reduction.chroma > 0.0);
        assert!(edited.edits.undo());
        assert_eq!(edited.edits.recipe().noise_reduction.chroma, 0.0);
        // Without one, it is still the default.
        let mut untouched = pending();
        assert!(!untouched.apply_noise_suggestion(&coordinator, options));
        assert!(untouched.noise_profile_ready(Ok(Some(noisy()))));
        assert!(!has_user_adjustments(&untouched) && !untouched.edits.can_undo());
    }

    #[test]
    fn auto_says_when_it_can_do_nothing() {
        let clean = NoiseProfile {
            a: 0.0,
            b: 0.0,
            bins: 16,
            confident: true,
        };
        for profile in [None, Some(clean)] {
            let mut document = document(false, NoiseStage::Ready(profile));
            assert!(!document.apply_noise_suggestion_now());
            assert!(document.notice.is_some());
        }
    }

    #[test]
    fn auto_button_is_one_undoable_edit_that_keeps_luminance() {
        let mut document = document(false, NoiseStage::Ready(Some(noisy())));
        let mut mine = document.edits.recipe().clone();
        mine.noise_reduction.luminance = 0.3;
        assert!(document.edits.set_discrete(mine));
        assert!(document.apply_noise_suggestion_now());
        let applied = document.edits.recipe().noise_reduction;
        assert!(applied.chroma > 0.0);
        assert_eq!(applied.luminance, 0.3);
        assert!(document.edits.undo());
        assert_eq!(document.edits.recipe().noise_reduction.chroma, 0.0);
        assert_eq!(document.edits.recipe().noise_reduction.luminance, 0.3);
        // No estimate (too small to profile): nothing to apply.
        let mut unknown = self::document(false, NoiseStage::Ready(None));
        assert!(!unknown.apply_noise_suggestion_now());
    }

    #[test]
    fn reset_all_returns_to_the_derived_default() {
        let mut document = document(true, NoiseStage::Ready(Some(noisy())));
        assert!(document.apply_default_noise_reduction());
        let derived = document.edits.recipe().noise_reduction;
        let mut mine = document.edits.recipe().clone();
        mine.noise_reduction = NoiseReduction::default();
        mine.light.exposure_ev = 0.5;
        assert!(document.edits.set_discrete(mine));
        assert!(has_user_adjustments(&document));
        let defaults: EditRecipe = document.default_recipe();
        assert!(document.edits.reset_to(defaults));
        assert_eq!(document.edits.recipe().noise_reduction, derived);
        assert!(!has_user_adjustments(&document));
    }

    #[test]
    fn a_stale_result_changes_nothing_and_a_ready_one_applies_by_purpose() {
        let mut document = document(true, NoiseStage::Idle);
        // Nothing was requested: a stray result is ignored.
        assert!(!document.noise_profile_ready(Ok(Some(noisy()))));
        document.noise.stage = NoiseStage::Pending(NoisePurpose::Default);
        assert!(document.noise_profile_ready(Ok(Some(noisy()))));
        assert!(document.edits.recipe().noise_reduction.chroma_active());
        // A failed estimate leaves noise reduction manual and warns.
        let mut failed = self::document(true, NoiseStage::Pending(NoisePurpose::Default));
        assert!(!failed.noise_profile_ready(Err("boom".to_owned())));
        assert_eq!(failed.noise_suggestion(), NoiseSuggestion::Unavailable);
        assert!(failed.warning.is_some());
    }

    #[test]
    fn panel_suggestion_follows_the_estimate() {
        assert_eq!(NoiseState::default().suggestion(), NoiseSuggestion::Unknown);
        assert_eq!(
            document(true, NoiseStage::Pending(NoisePurpose::Suggestion))
                .noise
                .suggestion(),
            NoiseSuggestion::Estimating
        );
        assert_eq!(
            document(true, NoiseStage::Ready(None)).noise.suggestion(),
            NoiseSuggestion::Unavailable
        );
        assert!(matches!(
            document(true, NoiseStage::Ready(Some(noisy()))).noise.suggestion(),
            NoiseSuggestion::Suggested { chroma } if chroma > 0.0
        ));
    }
}
