//! How the CPU preview cache serves a comparison: what the before shares with the edit, and that
//! rendering it never costs the edit its own levels.

use std::time::Instant;

use rohditor_core::{CancellationToken, PreviewOptions, before_recipe, default_recipe};
use rohditor_edit::{EditRecipe, HighlightMethod, WhiteBalance};
use rohditor_raw::RawFrame;

use super::preview_job::develop_preview;
use super::*;
use crate::coordinator::fake_frame;
use crate::document::PreviewTicket;
use crate::preview_cache::{PreviewCacheHits, PreviewCacheKeys};

const DOCUMENT: u64 = 9;

/// Renders both lanes of one document through the worker's own `develop_preview`.
pub(super) struct Lanes {
    frame: Arc<RawFrame>,
    options: PreviewOptions,
    pub(super) pipeline: CpuPipeline,
    pub(super) cache: PreviewCache,
}

impl Lanes {
    pub(super) fn new() -> Self {
        Self::with_frame(fake_frame())
    }

    fn with_frame(frame: RawFrame) -> Self {
        Self {
            frame: Arc::new(frame),
            options: PreviewOptions::default(),
            pipeline: CpuPipeline::default(),
            cache: PreviewCache::default(),
        }
    }

    pub(super) fn keys(&self, lane: PreviewLane, recipe: &EditRecipe) -> PreviewCacheKeys {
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
            photo_id: DOCUMENT,
            development: Development::Edit,
            frame: Arc::clone(&self.frame),
            recipe: recipe.clone(),
            options: self.options,
            plugins: self.pipeline.plugins().clone(),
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

    pub(super) fn edit(&mut self, recipe: &EditRecipe) -> PreviewCacheHits {
        self.render(PreviewLane::Edited, recipe)
    }

    pub(super) fn before(&mut self, edit: &EditRecipe) -> PreviewCacheHits {
        let before = before_recipe(edit, default_recipe(None));
        self.render(PreviewLane::Comparison, &before)
    }
}

fn all_levels() -> PreviewCacheHits {
    PreviewCacheHits {
        decoded: true,
        reconstructed: true,
        demosaiced: true,
        plugin_input: false,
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

/// A noisy gradient mosaic with edges, so every stage has work to do.
fn large_frame(base: RawFrame, width: usize, height: usize) -> RawFrame {
    let mut frame = base;
    frame.info.width = width;
    frame.info.height = height;
    frame.row_stride = width;
    frame.mosaic = (0..width * height)
        .map(|index| {
            let (x, y) = (index % width, index / width);
            let mut value = 9_000.0 + 25_000.0 * x as f32 / width as f32;
            value += 12_000.0 * y as f32 / height as f32;
            if (y / 17) % 2 == 0 && x > width / 2 {
                value -= 7_000.0;
            }
            let grain = ((index as u32).wrapping_mul(2_654_435_761) >> 20) as f32 - 2_048.0;
            (value + 0.6 * grain).clamp(0.0, 65_535.0) as u16
        })
        .collect::<Vec<_>>()
        .into();
    frame
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn millis(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1e3
}

/// Opening a comparison must not develop the sensor data a second time, and showing it must not
/// slow the edit down. Prints the numbers; asserts the cache levels that explain them.
#[test]
#[ignore = "prints comparison costs at 24 MP on the CPU; run with --release"]
fn comparison_costs_no_sensor_development_at_24_mp() {
    const STEPS: usize = 5;
    let mut lanes = Lanes::with_frame(large_frame(fake_frame(), 6000, 4000));
    let edit_with = |exposure: f32| {
        let mut recipe = default_recipe(None);
        recipe.raw.highlights.method = HighlightMethod::Clip;
        recipe.light.exposure_ev = exposure;
        recipe
    };
    let step_latency = |lanes: &mut Lanes| {
        let mut times: Vec<f64> = (1..=STEPS)
            .map(|step| {
                let started = Instant::now();
                let hits = lanes.edit(&edit_with(0.1 * step as f32));
                assert!(
                    hits.reconstructed && hits.demosaiced,
                    "an exposure step is a base hit"
                );
                millis(started)
            })
            .collect();
        median(&mut times)
    };

    let started = Instant::now();
    let hits = lanes.edit(&edit_with(0.0));
    let cold = millis(started);
    assert!(
        !hits.reconstructed,
        "the first render develops the sensor data"
    );
    let alone_bytes = lanes.cache.resident_bytes();
    let alone = step_latency(&mut lanes);

    // Open the comparison on the edit: the unedited before.
    let edit = edit_with(0.5);
    lanes.edit(&edit);
    let started = Instant::now();
    let hits = lanes.before(&edit);
    let first_before = millis(started);
    assert!(hits.reconstructed, "no second sensor development");
    assert!(
        hits.demosaiced,
        "the same white balance shares the base too"
    );
    let with_before_bytes = lanes.cache.resident_bytes();
    let with_comparison = step_latency(&mut lanes);

    // The costly case: Clip derives its ceilings from the white balance, so a before with
    // another white balance develops the sensor data once more, but only once, and the edit's
    // levels survive it. Start from a closed comparison, as its picture would be a hit.
    lanes.cache.release_lane(PreviewLane::Comparison);
    let mut warm = edit_with(0.5);
    warm.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 6_800.0,
        tint: 0.1,
    };
    lanes.edit(&warm);
    let started = Instant::now();
    let hits = lanes.before(&warm);
    let own_before = millis(started);
    assert!(!hits.reconstructed);
    let started = Instant::now();
    assert_eq!(lanes.edit(&warm), all_levels(), "the edit lost nothing");
    let edit_after_before = millis(started);
    let started = Instant::now();
    let hits = lanes.before(&warm);
    let repeated_before = millis(started);
    assert_eq!(hits, all_levels(), "the before keeps its own levels");

    eprintln!(
        "24 MP, CPU, fit preview:\n  cold edit render: {cold:.0} ms\n  \
         exposure step, no comparison: p50 {alone:.0} ms\n  \
         first before (shares the edit's sensor work): {first_before:.0} ms\n  \
         exposure step, comparison open: p50 {with_comparison:.0} ms\n  \
         before with its own white balance under Clip: {own_before:.0} ms once, \
         then {repeated_before:.0} ms\n  \
         edit step right after it: {edit_after_before:.0} ms\n  \
         cache: {:.0} MB alone, {:.0} MB with the before",
        alone_bytes as f64 / 1e6,
        with_before_bytes as f64 / 1e6,
    );
}
