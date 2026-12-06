//! How the CPU preview cache serves a comparison: what the before shares with the edit, and that
//! rendering it never costs the edit its own levels.

use rohditor_core::{before_recipe, default_recipe};
use rohditor_edit::{HighlightMethod, WhiteBalance};

use super::tests::fake_frame;
use super::*;

const DOCUMENT: u64 = 9;

/// Renders both lanes of one document through the worker's own `develop_preview`.
struct Lanes {
    frame: Arc<RawFrame>,
    options: PreviewOptions,
    pipeline: CpuPipeline,
    cache: PreviewCache,
}

impl Lanes {
    fn new() -> Self {
        Self {
            frame: Arc::new(fake_frame()),
            options: PreviewOptions::default(),
            pipeline: CpuPipeline::default(),
            cache: PreviewCache::default(),
        }
    }

    fn keys(&self, lane: PreviewLane, recipe: &EditRecipe) -> PreviewCacheKeys {
        PreviewCacheKeys::new_for_pipeline(
            DOCUMENT,
            &self.frame,
            recipe,
            self.options,
            &self.pipeline,
        )
        .for_lane(lane)
    }

    /// Render `recipe` in `lane`; returns which cache levels it found.
    fn render(&mut self, lane: PreviewLane, recipe: &EditRecipe) -> PreviewCacheHits {
        let keys = self.keys(lane, recipe);
        let hits = self.cache.prepare(&keys, &self.frame);
        let job = PreviewJob {
            ticket: PreviewTicket {
                lane,
                ..PreviewTicket::edited(DOCUMENT, 0, 0)
            },
            frame: Arc::clone(&self.frame),
            recipe: recipe.clone(),
            options: self.options,
            backend: PreviewBackend::Cpu,
            resolution: PreviewResolution::Fit,
        };
        develop_preview(
            &job,
            self.options,
            &keys,
            hits,
            &CancellationToken::new(),
            &self.pipeline,
            &mut self.cache,
        )
        .expect("the preview develops");
        hits
    }

    fn edit(&mut self, recipe: &EditRecipe) -> PreviewCacheHits {
        self.render(PreviewLane::Edited, recipe)
    }

    fn before(&mut self, edit: &EditRecipe) -> PreviewCacheHits {
        let before = before_recipe(edit, default_recipe(None));
        self.render(PreviewLane::Comparison, &before)
    }
}

fn all_levels() -> PreviewCacheHits {
    PreviewCacheHits {
        decoded: true,
        reconstructed: true,
        demosaiced: true,
        adjusted: true,
    }
}

/// An edit that changes the development only: the sensor work and the base stay shared.
fn adjusted_edit() -> EditRecipe {
    let mut recipe = default_recipe(None);
    recipe.raw.highlights.method = HighlightMethod::Opposed;
    recipe.light.exposure_ev = 0.8;
    recipe.light.contrast = 0.3;
    recipe.color.saturation = 1.3;
    recipe
}

fn with_white_balance(mut recipe: EditRecipe) -> EditRecipe {
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 6_800.0,
        tint: 0.1,
    };
    recipe
}

#[test]
fn the_comparison_reuses_the_edits_base_when_only_adjustments_differ() {
    let mut lanes = Lanes::new();
    let edit = adjusted_edit();
    lanes.edit(&edit);

    let hits = lanes.before(&edit);
    assert!(hits.reconstructed, "the sensor work is shared");
    assert!(hits.demosaiced, "white balance and profile are the same");
    assert!(!hits.adjusted, "the adjustments differ");
}

#[test]
fn a_comparison_with_another_white_balance_shares_the_reconstruction() {
    let mut lanes = Lanes::new();
    let edit = with_white_balance(adjusted_edit());
    lanes.edit(&edit);

    let hits = lanes.before(&edit);
    assert!(
        hits.reconstructed,
        "Opposed does not depend on white balance"
    );
    assert!(!hits.demosaiced, "the base is white balanced");
}

#[test]
fn a_comparison_render_never_evicts_the_edits_levels() {
    let mut lanes = Lanes::new();
    // Clip derives its ceilings from the white balance, so this before needs its own
    // reconstruction and base: the case that used to push the edit's work out.
    let mut edit = with_white_balance(adjusted_edit());
    edit.raw.highlights.method = HighlightMethod::Clip;
    lanes.edit(&edit);

    let hits = lanes.before(&edit);
    assert!(!hits.reconstructed);
    assert!(!hits.demosaiced);

    assert_eq!(lanes.edit(&edit), all_levels(), "the edit lost nothing");
    // And the comparison keeps its own, so showing it again costs nothing either.
    let before = before_recipe(&edit, default_recipe(None));
    assert_eq!(lanes.render(PreviewLane::Comparison, &before), all_levels());
}

#[test]
fn an_unedited_photo_is_an_adjusted_hit_for_the_comparison() {
    let mut lanes = Lanes::new();
    let edit = default_recipe(None);
    lanes.edit(&edit);
    assert_eq!(lanes.before(&edit), all_levels());
}

#[test]
fn releasing_the_comparison_keeps_the_edits_levels() {
    let mut lanes = Lanes::new();
    let edit = with_white_balance(adjusted_edit());
    lanes.edit(&edit);
    let alone = lanes.cache.resident_bytes();
    lanes.before(&edit);
    assert!(
        lanes.cache.resident_bytes() > alone,
        "the comparison keeps its own base and picture"
    );

    lanes.cache.release_lane(PreviewLane::Comparison);

    assert_eq!(lanes.cache.resident_bytes(), alone);
    assert_eq!(lanes.edit(&edit), all_levels());
    let hits = lanes.before(&edit);
    assert!(hits.reconstructed, "still shared with the edit");
    assert!(!hits.demosaiced, "its own base was released");
}

#[test]
fn a_comparison_before_reuses_the_edits_reconstruction() {
    let mut lanes = Lanes::new();
    let mut edit = default_recipe(None);
    edit.raw.highlights.method = HighlightMethod::Opposed;
    edit.noise_reduction.chroma = 0.5;
    edit.light.exposure_ev = 0.8;
    edit.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 6_800.0,
        tint: 0.1,
    };
    lanes.edit(&edit);
    let hits = lanes.before(&edit);
    assert!(hits.reconstructed, "the sensor work is shared");
    assert!(!hits.demosaiced, "white balance and development differ");

    // Clip derives its ceilings from the white balance, so a before with another white
    // balance needs its own reconstruction. The edit stays whole.
    let mut clipped = edit;
    clipped.raw.highlights.method = HighlightMethod::Clip;
    lanes.edit(&clipped);
    assert!(!lanes.before(&clipped).reconstructed);
    assert_eq!(lanes.edit(&clipped), all_levels());
}
