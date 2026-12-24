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
