//! Fully blown cells hold no color information, so Opposed makes them neutral
//! (issue #65) at the level where the last channel of a neutral object clips
//! (issue #408).

use rohditor_image::BayerPattern;

use super::metrics::METRIC_WB;
use super::{Method, detection_levels, generator, neutral_white, run, scenes, shared_ceilings};

/// Indices of the sites whose whole 2x2 cell is suspected.
fn core_sites(suspected: &[bool], width: usize, height: usize) -> Vec<usize> {
    let mut core = Vec::new();
    for cell_y in 0..height / 2 {
        for cell_x in 0..width / 2 {
            let origin = cell_y * 2 * width + cell_x * 2;
            let sites = [origin, origin + 1, origin + width, origin + width + 1];
            if sites.iter().all(|&index| suspected[index]) {
                core.extend(sites);
            }
        }
    }
    core
}

#[test]
fn fully_blown_cores_are_neutral_and_never_darker_than_the_clip_level() {
    let spec = scenes::SUN_CORE_HALO;
    for sat in scenes::SAT_LEVELS {
        let scene = generator::generate(&spec, sat);
        let levels = detection_levels(sat);
        let mask = rohditor_highlight::detect_opposed(&scene.mosaic, levels)
            .expect("harness mosaic and levels are valid");
        let core = core_sites(mask.data(), spec.width, spec.height);
        assert!(!core.is_empty(), "sat {sat}: the scene has a blown core");

        let opposed = run(Method::Opposed, sat, shared_ceilings(sat), &scene.mosaic);
        let white = neutral_white(sat);
        for index in core {
            let channel = BayerPattern::Rggb
                .color_at(index % spec.width, index / spec.width)
                .channel_index();
            let value = opposed.mosaic.data()[index];
            assert_eq!(value, white[channel], "sat {sat}: site {index}");
            assert!(value >= levels.green * (1.0 - f32::EPSILON));
            let balanced = value * METRIC_WB[channel];
            let first = white[0] * METRIC_WB[0];
            assert!((balanced - first).abs() < 1e-5, "sat {sat}: site {index}");
        }
    }
}

/// `(max - min) / sum` of a site's balanced color: the sampled channel from a
/// method's output, the two others from the truth.
fn site_chroma(truth: [f32; 3], channel: usize, value: f32) -> f32 {
    let mut color = truth;
    color[channel] = value;
    let balanced = [0, 1, 2].map(|c| color[c] * METRIC_WB[c]);
    let max = balanced[0].max(balanced[1]).max(balanced[2]);
    let min = balanced[0].min(balanced[1]).min(balanced[2]);
    (max - min) / (balanced[0] + balanced[1] + balanced[2])
}

/// Clipped sites that reconstruction could not raise keep their sample, so
/// they can be more colored than Clip's (tiny speculars stay slightly pink).
/// This pins how much, measured 2026-12-24.
#[test]
fn sites_that_were_not_raised_stay_close_to_the_chroma_of_clip() {
    // In the order of `scenes::ALL`.
    let limits: [f32; scenes::ALL.len()] = [0.005, 0.006, 0.001, 0.23, 0.22, 0.27, 0.001, 0.26];
    for (spec, limit) in scenes::ALL.into_iter().zip(limits) {
        for sat in scenes::SAT_LEVELS {
            let scene = generator::generate(&spec, sat);
            let mask = rohditor_highlight::detect_opposed(&scene.mosaic, detection_levels(sat))
                .expect("harness mosaic and levels are valid");
            let ceilings = shared_ceilings(sat);
            let clip = run(Method::Clip, sat, ceilings, &scene.mosaic);
            let opposed = run(Method::Opposed, sat, ceilings, &scene.mosaic);
            let mut excess = f32::NEG_INFINITY;
            for (index, _) in mask.data().iter().enumerate().filter(|(_, hit)| **hit) {
                let value = opposed.mosaic.data()[index];
                if value > scene.mosaic.data()[index] {
                    continue;
                }
                let channel = BayerPattern::Rggb
                    .color_at(index % spec.width, index / spec.width)
                    .channel_index();
                let chroma = |value| site_chroma(scene.truth[index], channel, value);
                excess = excess.max(chroma(value) - chroma(clip.mosaic.data()[index]));
            }
            println!("{}@{sat}: chroma excess {excess}", spec.name);
            assert!(excess.is_finite(), "{}@{sat}: no such sites", spec.name);
            assert!(excess <= limit, "{}@{sat}: {excess} > {limit}", spec.name);
        }
    }
}
