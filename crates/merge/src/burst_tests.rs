//! Merges of synthetic bursts, compared with the scene without noise.

use std::sync::atomic::{AtomicUsize, Ordering};

use rohditor_raw::{ImageRect, RawFrame};

use crate::align::{TileShifts, align, tile_count};
use crate::noise::BurstNoise;
use crate::pyramid::Pyramid;
use crate::site_planes::SitePlanes;
use crate::test_support::{BLACK, DISC_RADIUS, PATCH, Scene, WHITE};
use crate::{BurstMerge, MergeError, MergeStrength, Mismatch};

const WIDTH: usize = 900;
const HEIGHT: usize = 640;
/// 14-bit samples up to 16383 fit 16 bits four times.
const FACTOR: u16 = 4;

fn merge(base: &RawFrame, frames: &[RawFrame]) -> RawFrame {
    let never = || false;
    let mut burst = BurstMerge::new(base.clone(), MergeStrength::default(), &never).unwrap();
    for frame in frames {
        burst.add(frame, &never).unwrap();
    }
    burst.finish(&never).unwrap()
}

/// The difference of every sample of `frame` from the light of `scene`, with its position.
/// The rim, which not every frame of a moved burst shows, is left out.
fn errors(frame: &RawFrame, scene: &Scene) -> Vec<([f32; 2], f32)> {
    let black = frame.info.black_levels.values[0];
    let range = frame.info.white_levels[0] - black;
    let rim = 40;
    scene
        .samples(WIDTH, HEIGHT)
        .zip(frame.mosaic.iter())
        .enumerate()
        .map(|(i, sample)| ((i % WIDTH, i / WIDTH), sample))
        .filter(|((x, y), _)| (rim..WIDTH - rim).contains(x) && (rim..HEIGHT - rim).contains(y))
        .map(|((x, y), (light, &sample))| {
            (
                [x as f32, y as f32],
                (f32::from(sample) - black) / range - light,
            )
        })
        .collect()
}

fn rms(errors: impl IntoIterator<Item = f32>) -> f32 {
    let (sum, count) = errors
        .into_iter()
        .fold((0.0_f64, 0_u32), |(sum, count), error| {
            (sum + f64::from(error * error), count + 1)
        });
    (sum / f64::from(count)).sqrt() as f32
}

/// Eight noisy photos from a hand that moves and turns; the first is the base.
fn handheld(scene: Scene) -> Vec<Scene> {
    (0..8_u8)
        .map(|i| {
            let step = f32::from(i);
            Scene {
                shift: [3.7 * step, -2.3 * step],
                degrees: 0.15 * step,
                seed: 100 + u64::from(i),
                ..scene
            }
        })
        .collect()
}

fn frames(scenes: &[Scene]) -> Vec<RawFrame> {
    scenes
        .iter()
        .map(|scene| scene.frame(WIDTH, HEIGHT))
        .collect()
}

#[test]
fn identical_frames_come_out_unchanged() {
    let scene = Scene {
        noise: 0.05,
        ..Scene::default()
    };
    let base = scene.frame(WIDTH, HEIGHT);
    let merged = merge(&base, &[base.clone(), base.clone()]);

    assert!(
        merged
            .mosaic
            .iter()
            .zip(base.mosaic.iter())
            .all(|(merged, base)| *merged == base * FACTOR)
    );
    assert_eq!(merged.info.black_levels.values, [BLACK * 4.0]);
    assert_eq!(merged.info.white_levels, [WHITE * 4.0]);
}

fn aligned(base: &RawFrame, frame: &RawFrame) -> TileShifts {
    let never = || false;
    let planes = SitePlanes::new(base).unwrap();
    let pyramid = Pyramid::new(&planes, &never).unwrap();
    let other = Pyramid::new(&SitePlanes::new(frame).unwrap(), &never).unwrap();
    let noise = BurstNoise::measure(&planes, &pyramid.levels()[0], &never).unwrap();
    align(&pyramid, &other, &noise.brightness, &never).unwrap()
}

#[test]
fn moved_and_turned_frames_are_aligned() {
    // The larger size has a third pyramid level, where the search for tiles begins in photos.
    let (small, large) = ((WIDTH, HEIGHT), (1100, 800));
    for ((width, height), shift, degrees, noise) in [
        (small, [14.0, -6.0], 0.0, 0.02),
        (small, [-61.3, 38.6], 0.4, 0.05),
        (small, [23.4, 17.9], -2.0, 0.05),
        (small, [5.5, -90.2], 1.0, 0.15),
        (large, [-37.4, 52.8], 1.5, 0.05),
    ] {
        let base = Scene {
            noise,
            ..Scene::default()
        };
        let other = Scene {
            shift,
            degrees,
            seed: 2,
            ..base
        };
        let shifts = aligned(&base.frame(width, height), &other.frame(width, height));

        // The rotation makes the shift differ by several pixels across the frame.
        let (columns, rows) = (tile_count(width / 2), tile_count(height / 2));
        let (mut close, mut total) = (0, 0);
        for row in 1..rows - 1 {
            for column in 1..columns - 1 {
                let position = [16.0 * column as f32, 16.0 * row as f32];
                let truth = other.moved(position, width, height);
                let is_visible = (32.0..width as f32 - 32.0).contains(&truth[0])
                    && (32.0..height as f32 - 32.0).contains(&truth[1]);
                if !is_visible {
                    continue;
                }
                let found = shifts.get(column, row);
                let error = |axis: usize| 2.0 * found[axis] as f32 - (truth[axis] - position[axis]);
                total += 1;
                // Shifts are whole steps of two photosites, so 1 is the best there is.
                if error(0).abs() <= 1.5 && error(1).abs() <= 1.5 {
                    close += 1;
                }
            }
        }
        let share = close as f32 / total as f32;
        assert!(share > 0.95, "{shift:?} {degrees}: {share} of {total}");
    }
}

#[test]
fn tiles_follow_a_part_that_moved_on_its_own() {
    let base = Scene {
        noise: 0.03,
        ..Scene::default()
    };
    let other = Scene {
        shift: [-20.0, 8.0],
        patch_shift: [14.0, -10.0],
        seed: 2,
        ..base
    };
    let shifts = aligned(&base.frame(WIDTH, HEIGHT), &other.frame(WIDTH, HEIGHT));

    // Tiles whose 32 photosites lie well inside the patch, or well outside where it was and is.
    let [left, top, right, bottom] = PATCH;
    let (mut inside, mut outside) = (Vec::new(), Vec::new());
    for row in 2..tile_count(HEIGHT / 2) - 2 {
        for column in 3..tile_count(WIDTH / 2) - 2 {
            let (x, y) = (16.0 * column as f32, 16.0 * row as f32);
            let shift = shifts.get(column, row);
            if x > left + 24.0 && x < right - 24.0 && y > top + 24.0 && y < bottom - 24.0 {
                inside.push(shift);
            } else if x < left - 40.0 || x > right + 40.0 || y < top - 40.0 || y > bottom + 40.0 {
                outside.push(shift);
            }
        }
    }
    let share = |shifts: &[[i32; 2]], expected: [i32; 2]| {
        shifts.iter().filter(|shift| **shift == expected).count() as f32 / shifts.len() as f32
    };
    // In site-plane pixels of two photosites.
    assert!(inside.len() > 100 && outside.len() > 500);
    let (inside, outside) = (share(&inside, [-3, -1]), share(&outside, [-10, 4]));
    assert!(inside > 0.95 && outside > 0.95, "{inside} {outside}");
}

#[test]
fn eight_frames_leave_little_more_noise_than_the_ideal() {
    // An even scene, a soft one, and one whose details are lost in the noise of a single frame.
    for (contrast, noise, limit) in [(0.0, 0.05, 0.42), (0.3, 0.1, 0.45), (1.0, 0.15, 0.5)] {
        let scenes = handheld(Scene {
            contrast,
            noise,
            ..Scene::default()
        });
        let frames = frames(&scenes);
        let error = |frame: &RawFrame| rms(errors(frame, &scenes[0]).into_iter().map(|e| e.1));

        let left = error(&merge(&frames[0], &frames[1..])) / error(&frames[0]);

        // The ideal is 1 / √8 = 0.354.
        assert!((0.35..limit).contains(&left), "contrast {contrast}: {left}");
    }
}

#[test]
fn a_moving_object_leaves_no_ghost() {
    let scenes: Vec<Scene> = handheld(Scene {
        noise: 0.05,
        ..Scene::default()
    })
    .into_iter()
    .enumerate()
    .map(|(i, scene)| Scene {
        // It stands still in the other frames, where a plain average would show it best.
        disc: Some(if i == 0 {
            [250.0, 300.0]
        } else {
            [600.0, 300.0]
        }),
        ..scene
    })
    .collect();
    let frames = frames(&scenes);
    let merged = errors(&merge(&frames[0], &frames[1..]), &scenes[0]);
    let single = errors(&frames[0], &scenes[0]);

    let near = |errors: &[([f32; 2], f32)], center: [f32; 2]| -> Vec<f32> {
        errors
            .iter()
            .filter(|(at, _)| (at[0] - center[0]).hypot(at[1] - center[1]) < DISC_RADIUS + 16.0)
            .map(|(_, error)| *error)
            .collect()
    };
    for center in [[250.0, 300.0], [600.0, 300.0]] {
        let (merged, single) = (near(&merged, center), near(&single, center));
        let shift = merged.iter().sum::<f32>() / merged.len() as f32;
        // The disc is about 0.4 brighter than what it covers.
        assert!(shift.abs() < 0.004, "{center:?}: brighter by {shift}");
        let (merged, single) = (rms(merged), rms(single));
        assert!(merged < single, "{center:?}: {merged} of {single}");
    }
}

#[test]
fn clipped_samples_stay_clipped_and_do_not_spread() {
    let scenes = handheld(Scene {
        light: 2.5,
        noise: 0.05,
        ..Scene::default()
    });
    let frames = frames(&scenes);
    let merged = merge(&frames[0], &frames[1..]);

    let clipped = frames[0].mosaic.iter().filter(|&&s| s == WHITE as u16);
    assert!(clipped.count() > WIDTH * HEIGHT / 50);
    for (merged, base) in merged.mosaic.iter().zip(frames[0].mosaic.iter()) {
        if *base == WHITE as u16 {
            assert_eq!(*merged, base * FACTOR);
        }
    }
    // Darker samples are not pulled down by frames that clip.
    let mid: Vec<f32> = scenes[0]
        .samples(WIDTH, HEIGHT)
        .zip(merged.mosaic.iter())
        .filter(|(light, _)| (0.7..0.85).contains(light))
        .map(|(light, &merged)| {
            (f32::from(merged) / f32::from(FACTOR) - BLACK) / (WHITE - BLACK) - light
        })
        .collect();
    let shift = mid.iter().sum::<f32>() / mid.len() as f32;
    assert!(shift.abs() < 0.003, "{shift}");
}

#[test]
fn frames_with_another_measured_white_level_are_on_the_same_scale() {
    // Dim enough that the clipping threshold of the lower white level is not reached.
    let scene = Scene {
        light: 0.8,
        noise: 0.02,
        ..Scene::default()
    };
    let base = scene.frame(WIDTH, HEIGHT);
    for white in [WHITE * 0.9, WHITE * 1.1] {
        let mut other = base.clone();
        other.info.white_levels = vec![white];
        let merged = merge(&base, &[other]);
        assert!(
            merged
                .mosaic
                .iter()
                .zip(base.mosaic.iter())
                .all(|(merged, base)| *merged == base * FACTOR),
            "white {white}"
        );
    }
}

#[test]
fn every_frame_keeps_its_own_black_level() {
    let scene = Scene {
        light: 0.8,
        noise: 0.02,
        ..Scene::default()
    };
    let base = scene.frame(WIDTH, HEIGHT);
    let mut other = base.clone();
    other.mosaic = base.mosaic.iter().map(|sample| sample + 16).collect();
    other.info.black_levels.values[0] += 16.0;
    other.info.white_levels[0] += 16.0;

    let merged = merge(&base, &[other]);

    assert!(
        merged
            .mosaic
            .iter()
            .zip(base.mosaic.iter())
            .all(|(merged, base)| *merged == base * FACTOR)
    );
}

#[test]
fn the_lower_white_level_of_two_frames_decides_what_is_clipped() {
    // The sensor clips at 80% of the base's white level, which only the other frame shows.
    let clip = (BLACK + 0.8 * (WHITE - BLACK)) as u16;
    let scene = Scene {
        noise: 0.05,
        ..Scene::default()
    };
    let at = |x: usize, y: usize| y * WIDTH + x;
    let with_square = |sample: u16| {
        let mut frame = scene.frame(WIDTH, HEIGHT);
        let mut mosaic = frame.mosaic.to_vec();
        for y in 200..232 {
            mosaic[at(200, y)..at(232, y)].fill(sample);
        }
        frame.mosaic = mosaic.into();
        frame
    };
    let base = with_square(clip - 40);
    let mut other = with_square(clip);
    other.info.white_levels = vec![f32::from(clip)];

    let merged = merge(&base, &[other]);

    assert_eq!(merged.mosaic[at(216, 216)], (clip - 40) * FACTOR);
}

#[test]
fn a_higher_strength_leaves_less_noise() {
    let scenes = handheld(Scene {
        contrast: 0.2,
        noise: 0.05,
        ..Scene::default()
    });
    let frames = frames(&scenes[..3]);
    let never = || false;
    let left = [0.0, 0.5, 1.0].map(|strength| {
        let strength = MergeStrength::new(strength);
        let mut burst = BurstMerge::new(frames[0].clone(), strength, &never).unwrap();
        burst.add(&frames[1], &never).unwrap();
        burst.add(&frames[2], &never).unwrap();
        let merged = burst.finish(&never).unwrap();
        rms(errors(&merged, &scenes[0]).into_iter().map(|e| e.1))
    });
    assert!(left[0] > left[1] && left[1] > left[2], "{left:?}");
    assert_eq!(MergeStrength::new(f32::NAN), MergeStrength::default());
    assert_eq!(MergeStrength::new(7.0), MergeStrength::new(1.0));
}

#[test]
fn samples_outside_the_active_area_are_those_of_the_base() {
    let scene = Scene {
        noise: 0.05,
        ..Scene::default()
    };
    let area = ImageRect {
        x: 13,
        y: 7,
        width: 300,
        height: 201,
    };
    let [base, other] = [1, 2].map(|seed| {
        let mut frame = Scene { seed, ..scene }.frame(331, 220);
        frame.info.active_area = Some(area);
        frame
    });
    let merged = merge(&base, &[other]);

    let mut changed = 0;
    for (i, (merged, base)) in merged.mosaic.iter().zip(base.mosaic.iter()).enumerate() {
        let (x, y) = (i % 331, i / 331);
        // The last odd row belongs to no 2x2 block.
        if (13..313).contains(&x) && (7..207).contains(&y) {
            changed += usize::from(*merged != base * FACTOR);
        } else {
            assert_eq!(*merged, base * FACTOR, "{x} {y}");
        }
    }
    assert!(changed > 300 * 200 * 9 / 10);
}

#[test]
fn a_frame_that_does_not_belong_is_refused_and_the_merge_goes_on() {
    let base = Scene::default().frame(200, 160);
    let never = || false;
    let mut burst = BurstMerge::new(base.clone(), MergeStrength::default(), &never).unwrap();
    let refused = burst.add(&Scene::default().frame(198, 160), &never);
    assert!(matches!(
        refused,
        Err(MergeError::Mismatch(Mismatch::Size { .. }))
    ));
    burst.add(&base, &never).unwrap();
    assert!(burst.finish(&never).is_ok());
}

#[test]
fn every_step_can_be_cancelled() {
    let base = Scene::default().frame(200, 160);
    let never = || false;
    let always = || true;
    let strength = MergeStrength::default();
    let is_cancelled = |error| matches!(error, Some(MergeError::Cancelled));

    assert!(is_cancelled(
        BurstMerge::new(base.clone(), strength, &always).err()
    ));
    let mut burst = BurstMerge::new(base.clone(), strength, &never).unwrap();
    // Whenever the request comes, `add` ends with it.
    let asked = AtomicUsize::new(0);
    burst
        .add(&base, &|| {
            asked.fetch_add(1, Ordering::Relaxed);
            false
        })
        .unwrap();
    for after in 0..asked.into_inner() {
        let asked = AtomicUsize::new(0);
        let late = || asked.fetch_add(1, Ordering::Relaxed) >= after;
        assert!(is_cancelled(burst.add(&base, &late).err()), "after {after}");
    }
    assert!(is_cancelled(burst.finish(&always).err()));
}
