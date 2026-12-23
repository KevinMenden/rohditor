//! Merges of synthetic brackets, compared with the light of the scene.

use rohditor_raw::{RationalValue, RawFrame};

use super::HdrMerge;
use crate::test_support::{BLACK, DISC_RADIUS, Scene, WHITE};
use crate::{MergeError, Mismatch, bracket_order};

const WIDTH: usize = 900;
const HEIGHT: usize = 640;
const NOISE: f32 = 0.02;

/// A scene with about a fifth of its samples above what the base can record, up to 2.6 times.
fn bright() -> Scene {
    Scene {
        light: 3.0,
        contrast: 1.4,
        noise: NOISE,
        ..Scene::default()
    }
}

/// `scene` with `exposure` times the light of the base, as stated by its exposure time.
fn photo(scene: Scene, exposure: f32) -> RawFrame {
    photo_stating(scene, exposure, exposure)
}

fn photo_stating(scene: Scene, exposure: f32, stated: f32) -> RawFrame {
    let mut frame = Scene {
        light: scene.light * exposure,
        ..scene
    }
    .frame(WIDTH, HEIGHT);
    frame.info.capture.iso = Some(100);
    frame.info.capture.exposure_time = Some(RationalValue {
        numerator: (stated * 10_000.0).round() as u32,
        denominator: 1_000_000,
    });
    frame
}

/// From a hand that moves and turns. `step` 0 is the base.
fn handheld(scene: Scene, step: f32) -> Scene {
    Scene {
        shift: [7.3 * step, -4.6 * step],
        degrees: 0.3 * step,
        seed: 50 + step as u64,
        ..scene
    }
}

fn merge(base: &RawFrame, frames: &[RawFrame]) -> RawFrame {
    let never = || false;
    let mut merge = HdrMerge::new(base.clone(), &never).unwrap();
    for frame in frames {
        merge.add(frame, &never).unwrap();
    }
    merge.finish(&never).unwrap()
}

/// The base with 2 stops less and 2 stops more.
fn merged_bracket(scene: Scene) -> (RawFrame, RawFrame) {
    let base = photo(handheld(scene, 0.0), 1.0);
    let dark = photo(handheld(scene, 1.0), 0.25);
    let light = photo(handheld(scene, 2.0), 4.0);
    let merged = merge(&base, &[dark, light]);
    (base, merged)
}

struct Sample {
    at: [usize; 2],
    /// Of the scene, where 1 clips in the base.
    truth: f32,
    /// Of the photo.
    light: f32,
}

/// The samples of `frame` with the light of `scene`, without the rim that not all frames show.
fn samples(frame: &RawFrame, scene: &Scene) -> Vec<Sample> {
    let black = frame.info.black_levels.values[0];
    let white = frame.info.baseline_exposure.unwrap_or(0.0).exp2();
    let scale = white / (frame.info.white_levels[0] - black);
    let rim = 40;
    let truth = scene.samples(WIDTH, HEIGHT);
    (truth.zip(frame.mosaic.iter()).enumerate())
        .map(|(i, (truth, &sample))| Sample {
            at: [i % WIDTH, i / WIDTH],
            truth,
            light: (f32::from(sample) - black) * scale,
        })
        .filter(|Sample { at: [x, y], .. }| {
            (rim..WIDTH - rim).contains(x) && (rim..HEIGHT - rim).contains(y)
        })
        .collect()
}

/// The mean and the root mean square of the relative errors where `chosen`.
fn errors(samples: &[Sample], chosen: impl Fn(&Sample) -> bool) -> [f32; 2] {
    let errors: Vec<f32> = (samples.iter().filter(|sample| chosen(sample)))
        .map(|sample| sample.light / sample.truth - 1.0)
        .collect();
    assert!(errors.len() > 200, "only {} samples", errors.len());
    let mean = |value: fn(f32) -> f32| {
        errors
            .iter()
            .map(|error| f64::from(value(*error)))
            .sum::<f64>()
            / errors.len() as f64
    };
    [mean(|e| e) as f32, mean(|e| e * e).sqrt() as f32]
}

#[test]
fn highlights_come_back() {
    let scene = bright();
    let (_, merged) = merged_bracket(scene);
    let stops = merged.info.baseline_exposure.unwrap();
    assert!((stops - 2.0).abs() < 0.01, "{stops}");
    let merged = samples(&merged, &scene);

    // The noise of the dark frame is 2 to 4% there.
    for band in [[1.0, 1.2], [1.2, 1.6], [1.6, 4.0]] {
        let [shift, error] = errors(&merged, |s| (band[0]..band[1]).contains(&s.truth));
        assert!(shift.abs() < 0.003, "{band:?}: brighter by {shift}");
        assert!(error < 0.045, "{band:?}: {error}");
    }
}

#[test]
fn highlights_come_back_from_a_sensor_that_clips_below_white() {
    let scene = bright();
    // Below 0.97 the base alone does not show what clipped, so a little of it is kept near white.
    for (clip, limit) in [(0.975, 0.003), (0.93, 0.03), (0.9, 0.05)] {
        let mut base = photo(scene, 1.0);
        let highest = (BLACK + clip * (WHITE - BLACK)) as u16;
        base.mosaic = base.mosaic.iter().map(|s| *s.min(&highest)).collect();
        let merged = merge(&base, &[photo(handheld(scene, 1.0), 0.25)]);
        let merged = samples(&merged, &scene);
        for band in [[1.0, 1.2], [1.2, 1.6], [1.6, 4.0]] {
            let [shift, error] = errors(&merged, |s| (band[0]..band[1]).contains(&s.truth));
            assert!(shift.abs() < limit, "{clip}, {band:?}: brighter by {shift}");
            assert!(error < 0.07, "{clip}, {band:?}: {error}");
        }
    }
}

#[test]
fn shadows_get_cleaner() {
    // The ideal for these three exposures is 0.44. An even scene, and soft and stronger texture that is up to a photosite off in the others.
    for (contrast, limit) in [(0.0, 0.48), (0.3, 0.48), (1.0, 0.52)] {
        let scene = Scene {
            contrast,
            light: 0.4,
            ..bright()
        };
        let (base, merged) = merged_bracket(scene);
        let [_, own] = errors(&samples(&base, &scene), |_| true);
        let [shift, left] = errors(&samples(&merged, &scene), |_| true);
        assert!(shift.abs() < 0.002, "contrast {contrast}: {shift}");
        assert!(left / own < limit, "contrast {contrast}: {}", left / own);
    }
}

#[test]
fn no_color_changes_where_the_frames_change() {
    let scene = Scene {
        light: 3.5,
        ..bright()
    };
    let (_, merged) = merged_bracket(scene);
    let merged = samples(&merged, &scene);
    // Red, green and blue in narrow bands of the brightness around the point where each clips.
    for low in [0.6, 0.7, 0.8, 0.9, 1.0, 1.1] {
        for color in 0..3 {
            let [shift, _] = errors(&merged, |s| {
                s.at[0] % 2 + s.at[1] % 2 == color && (low..low + 0.1).contains(&s.truth)
            });
            assert!(shift.abs() < 0.006, "{low} color {color}: {shift}");
        }
    }
}

#[test]
fn rounded_exposures_are_corrected_on_the_samples() {
    let scene = bright();
    let base = photo(scene, 1.0);
    let dark = photo_stating(handheld(scene, 1.0), 0.23, 0.25);
    let light = photo_stating(handheld(scene, 2.0), 4.5, 4.0);
    let merged = merge(&base, &[dark, light]);

    let stops = merged.info.baseline_exposure.unwrap();
    assert!((stops - (1.0_f32 / 0.23).log2()).abs() < 0.01, "{stops}");
    let merged = samples(&merged, &scene);
    for band in [[0.0, 0.5], [0.5, 1.0], [1.0, 4.0]] {
        let [shift, _] = errors(&merged, |s| (band[0]..band[1]).contains(&s.truth));
        assert!(shift.abs() < 0.005, "{band:?}: {shift}");
    }
}

#[test]
fn a_moving_object_leaves_no_ghost() {
    // Nothing clips in the base, which knows all of the scene.
    let scene = Scene {
        light: 1.2,
        noise: NOISE,
        ..Scene::default()
    };
    let places = [[250.0, 300.0], [600.0, 300.0], [450.0, 180.0]];
    let [own, dark, light] = [0, 1, 2].map(|i| Scene {
        disc: Some(places[i]),
        ..handheld(scene, i as f32)
    });
    let merged = merge(&photo(own, 1.0), &[photo(dark, 0.25), photo(light, 4.0)]);
    let (merged, single) = (samples(&merged, &own), samples(&photo(own, 1.0), &own));

    for place in places {
        let near = |s: &Sample| {
            (s.at[0] as f32 - place[0]).hypot(s.at[1] as f32 - place[1]) < DISC_RADIUS + 16.0
        };
        let ([shift, error], [_, own_error]) = (errors(&merged, near), errors(&single, near));
        assert!(shift.abs() < 0.002, "{place:?}: brighter by {shift}");
        assert!(error < own_error, "{place:?}: {error} of {own_error}");
    }
}

#[test]
fn a_dark_object_does_not_cover_what_clips_in_the_base() {
    // All colors clip in the base, and none in the dark frame.
    let scene = Scene {
        contrast: 0.0,
        light: 8.0,
        noise: NOISE,
        ..Scene::default()
    };
    let place = [450.0, 300.0];
    let covered = Scene {
        disc: Some(place),
        disc_light: 0.05,
        ..scene
    };
    let merged = merge(&photo(scene, 1.0), &[photo(covered, 0.25)]);
    let merged = samples(&merged, &scene);

    let inside = |s: &Sample| {
        (s.at[0] as f32 - place[0]).hypot(s.at[1] as f32 - place[1]) < DISC_RADIUS - 8.0
    };
    // The base says that there is at least this much light, and the light of the scene is white.
    let mean = |color: usize| {
        let light: Vec<f32> = (merged.iter())
            .filter(|s| inside(s) && s.at[0] % 2 + s.at[1] % 2 == color)
            .map(|s| s.light)
            .collect();
        light.iter().sum::<f32>() / light.len() as f32
    };
    let [red, green, blue] = [0, 1, 2].map(mean);
    assert!(red > 0.99 && green > 0.99 && blue > 0.99);
    assert!((red / green / 0.5 - 1.0).abs() < 0.05, "{red} {green}");
    assert!((blue / green / 0.7 - 1.0).abs() < 0.05, "{blue} {green}");
    let [shift, _] = errors(&merged, |s| !inside(s) && s.at[1] > 400);
    assert!(shift.abs() < 0.003, "{shift}");
}

#[test]
fn photos_that_are_no_bracket_are_refused() {
    let never = || false;
    let scene = bright();
    let base = photo(scene, 1.0);
    let mut merge = HdrMerge::new(base.clone(), &never).unwrap();
    let mut without = photo(scene, 0.25);
    without.info.capture.exposure_time = None;
    assert_eq!(
        merge.add(&without, &never),
        Err(MergeError::Mismatch(Mismatch::UnknownExposure))
    );
    // Two stops darker than it says.
    let error = merge.add(&photo_stating(scene, 0.25, 1.0), &never);
    let Err(MergeError::Mismatch(Mismatch::Brightness { stops })) = error else {
        panic!("{error:?}");
    };
    assert!((stops - 2.0).abs() < 0.05, "{stops}");
    // The merge goes on without them, and the base alone comes out as it was.
    let merged = merge.finish(&never).unwrap();
    assert_eq!(merged.info.baseline_exposure, Some(0.0));
    for (merged, base) in merged.mosaic.iter().zip(base.mosaic.iter()) {
        let light = (f32::from(*base) - BLACK) / (WHITE - BLACK);
        // A clipped sample may have been raised.
        let expected = 1024.0 + light * 64_511.0;
        assert!(light >= 0.97 || (f32::from(*merged) - expected).abs() <= 0.51);
    }
}

#[test]
fn a_bracket_is_ordered_by_its_exposure() {
    let captures = [1.0, 4.0, 0.25].map(|exposure| photo(bright(), exposure).info.capture);
    let [base, light, dark] = captures.each_ref();
    assert_eq!(bracket_order(&[base, light, dark]), Some(vec![2, 0, 1]));
    assert_eq!(bracket_order(&[base, base]), None);
    let mut unknown = base.clone();
    unknown.iso = None;
    assert_eq!(bracket_order(&[base, light, &unknown]), None);
}

#[test]
fn every_step_can_be_cancelled() {
    let cancelled = || true;
    let never = || false;
    let base = photo(bright(), 1.0);
    assert!(matches!(
        HdrMerge::new(base.clone(), &cancelled),
        Err(MergeError::Cancelled)
    ));
    let mut merge = HdrMerge::new(base.clone(), &never).unwrap();
    assert_eq!(merge.add(&base, &cancelled), Err(MergeError::Cancelled));
    assert!(matches!(
        merge.finish(&cancelled),
        Err(MergeError::Cancelled)
    ));
}
