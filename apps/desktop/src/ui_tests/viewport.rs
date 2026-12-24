//! The photo area: overlays, clipping and how frames reach the GPU.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{App, Context, CursorStyle, Window};
use rohditor_engine::view::ImagePlacement;

use super::*;
use crate::viewport::Viewport;
use crate::viewport::overlay::{Overlay, pair};

/// Records what it is told, as image positions. Claims presses on the left half of the photo.
struct Probe(Rc<RefCell<Vec<(&'static str, f64)>>>);

impl Probe {
    fn record(&self, what: &'static str, position: Point<Pixels>, photo: ImagePlacement) {
        self.0
            .borrow_mut()
            .push((what, photo.to_image(pair(position)).0));
    }
}

impl Overlay for Probe {
    fn paint(&self, photo: ImagePlacement, window: &mut Window, _: &mut App) {
        let [x, y] = photo.to_screen((0.0, 0.0)).map(px);
        let corner = Bounds::new(point(x, y), size(px(20.0), px(20.0)));
        window.paint_quad(gpui::fill(corner, gpui::green()));
    }

    fn press(
        &mut self,
        event: &MouseDownEvent,
        photo: ImagePlacement,
        _: &mut Window,
        _: &mut Context<Viewport>,
    ) -> bool {
        self.record("press", event.position, photo);
        photo.to_image(pair(event.position)).0 < 0.5
    }

    fn drag(
        &mut self,
        moves: &[MouseMoveEvent],
        photo: ImagePlacement,
        _: &mut Window,
        _: &mut Context<Viewport>,
    ) {
        for event in moves {
            self.record("drag", event.position, photo);
        }
    }

    fn release(&mut self, _: &mut Window, _: &mut Context<Viewport>) {
        self.0.borrow_mut().push(("release", 0.0));
    }

    fn cursor(&self, _: Point<Pixels>, _: ImagePlacement, _: &App) -> Option<CursorStyle> {
        Some(CursorStyle::Crosshair)
    }
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn overlays_draw_on_the_photo_and_claim_drags() {
    let Some((mut harness, ..)) = opened("overlays") else {
        return;
    };
    let log = Rc::new(RefCell::new(Vec::new()));
    let probe = Probe(Rc::clone(&log));
    let window = harness.window;
    harness
        .cx
        .update(|cx| {
            window.update(cx, |workspace, _, cx| {
                let viewport = workspace.viewport().clone();
                viewport.update(cx, |viewport, cx| {
                    viewport.push_overlay(Box::new(probe), cx);
                });
            })
        })
        .expect("window is open");
    let shot = harness.capture("overlay-probe");
    assert!(
        shot.pixels().any(|pixel| pixel.0 == [0, 255, 0, 255]
            || (pixel[1] > 100 && pixel[0] == 0 && pixel[2] == 0)),
        "the overlay is drawn"
    );

    let pan = |harness: &mut Harness| {
        harness.with_session(|session, _| session.document().map(|d| d.preview.view.pan()))
    };
    let center = harness.find("viewport").center();
    let left = center - point(px(50.0), px(0.0));
    harness.press(left, 1);
    // The develop panel: a claimed drag goes on outside the viewport.
    let outside = point(WINDOW.width - px(10.0), center.y);
    harness.drag_to(outside);
    harness.release(outside);
    harness.drag_to(left);
    assert_eq!(pan(&mut harness), Some([0.0, 0.0]), "the photo did not pan");
    let seen = log.take();
    let names: Vec<_> = seen.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ["press", "drag", "release"]);
    assert!((0.3..0.5).contains(&seen[0].1), "{seen:?}");
    assert!(seen[1].1 > 1.0, "{seen:?}");

    let right = center + point(px(50.0), px(0.0));
    harness.press(right, 1);
    harness.drag_to(right + point(px(30.0), px(0.0)));
    harness.release(right);
    assert_eq!(
        pan(&mut harness),
        Some([30.0, 0.0]),
        "an unclaimed drag pans"
    );
    assert_eq!(log.take().len(), 1, "only the press was offered");
}

/// Whether each pixel of the photo area changed between two shots, and has a channel at either
/// end of the range in the first.
fn clipped_and_changed(
    area: Bounds<Pixels>,
    before: &image::RgbaImage,
    after: &image::RgbaImage,
) -> Vec<(bool, bool)> {
    let scale = before.width() as f32 / WINDOW.width.as_f32();
    let device = |value: Pixels| (value.as_f32() * scale) as u32;
    let mut pixels = Vec::new();
    // Not up to the border, which other elements may overlap.
    for y in device(area.top()) + 20..device(area.bottom()) - 20 {
        for x in device(area.left()) + 20..device(area.right()) - 20 {
            let (old, new) = (before.get_pixel(x, y), after.get_pixel(x, y));
            let clipped = old.0[..3].iter().any(|&level| level == 0 || level == 255);
            pixels.push((clipped, old != new));
        }
    }
    pixels
}

/// Toggle the overlay over a 1:1 frame and compare it with the pixels below.
fn check_clipping_at_source_scale(harness: &mut Harness, name: &str, source: PreviewSource) {
    harness.keys("secondary-1");
    harness.wait_until("the source-resolution frame", |session| {
        frame_shown(session)
            && session.document().is_some_and(|document| {
                document.preview.status.is_none() && document.preview.source == Some(source)
            })
    });
    let area = harness.find("viewport");
    let before = harness.capture(&format!("{name}-off"));
    harness.keys("j");
    // Shown as copies, the overlay comes with the next copy.
    harness.wait_until("the overlay", |session| session.clipping_image().is_some());
    let after = harness.capture(&format!("{name}-on"));
    let pixels = clipped_and_changed(area, &before, &after);
    let clipped = pixels.iter().filter(|(clipped, _)| *clipped).count();
    let wrong = pixels
        .iter()
        .filter(|(clipped, changed)| clipped != changed);
    let wrong = wrong.count();
    println!(
        "{name}: {clipped} of {} pixels clipped, {wrong} wrong",
        pixels.len()
    );
    assert!(clipped > 1000 && clipped < pixels.len());
    assert_eq!(wrong, 0, "exactly the clipped pixels are tinted");
    harness.keys("j");
    let again = harness.capture(&format!("{name}-again"));
    // Only the photo area: the status line may show background work.
    let changed = clipped_and_changed(area, &before, &again);
    assert!(
        changed.iter().all(|&(_, changed)| !changed),
        "the overlay is gone"
    );
}

fn overexpose(harness: &mut Harness) {
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    // The overlay's key is only a letter to an input.
    harness.keys("2 j backspace enter");
    assert_eq!(harness.exposure(), 2.0);
    assert!(!harness.with_session(|session, _| session.clipping_shown()));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn clipping_tints_the_clipped_pixels_of_gpu_frames() {
    let Some((mut harness, _, second)) = opened("clipping") else {
        return;
    };
    overexpose(&mut harness);
    harness.wait_until("the edited preview", settled);
    check_clipping_at_source_scale(&mut harness, "clipping-gpu", PreviewSource::OneToOneGpu);

    // It follows edits, and stays on for the next photo.
    harness.keys("secondary-0");
    harness.wait_until("the fitted frame", settled);
    harness.click("button:toggle-clipping");
    harness.wait_until("the overlay", |session| session.clipping_image().is_some());
    let shot = harness.capture("clipping-fit");
    harness.keys("secondary-z");
    harness.wait_until("the undone edit", settled);
    let undone = harness.capture("clipping-undone");
    let red = |shot: &image::RgbaImage| {
        let tinted = |pixel: &&image::Rgba<u8>| pixel[0] > 180 && pixel[1] < 130 && pixel[2] < 130;
        shot.pixels().filter(tinted).count()
    };
    assert!(red(&shot) > red(&undone) + 1000, "fewer pixels are clipped");
    harness.with_session(|session, cx| session.open_file(second, cx));
    assert!(harness.with_session(|session, _| session.clipping_image().is_none()));
    harness.wait_until("the second photo", settled);
    assert!(harness.with_session(|session, _| session.clipping_image().is_some()));
}

#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn clipping_tints_the_clipped_pixels_of_cpu_frames() {
    let Some((first, _)) = scratch_photos("clipping-cpu") else {
        return;
    };
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    let shown = |session: &Session| {
        session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.edits.recipe().rendering.camera_tone.is_some()
                && document.preview.histogram_revision == Some(document.edits.revision())
        })
    };
    harness.wait_until("the developed preview", shown);
    overexpose(&mut harness);
    harness.wait_until("the edited preview", shown);
    assert!(!harness.with_session(|session, _| session.display().is_some_and(Display::is_gpu)));
    check_clipping_at_source_scale(&mut harness, "clipping-cpu", PreviewSource::OneToOneCpu);
}

/// Prints what showing a 24 MP CPU frame costs. Compared with the frames after it, the first
/// one also uploads.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn large_cpu_frame_cost() {
    let Some((mut harness, ..)) = opened("cpu-frame") else {
        return;
    };
    let (width, height) = (6000, 4000);
    for run in 0..4_u8 {
        let rgb: Vec<u8> = (0..width * height * 3)
            .map(|i| (i as u8).wrapping_add(run))
            .collect();
        let begun = Instant::now();
        harness.with_session(|session, cx| session.show_test_image(width, height, &rgb, cx));
        let converted = begun.elapsed();
        let mut captures = Vec::new();
        for _ in 0..3 {
            let begun = Instant::now();
            harness.draw();
            let drawn = begun.elapsed();
            let begun = Instant::now();
            harness
                .cx
                .capture_screenshot(harness.window.into())
                .expect("screenshot");
            captures.push((drawn, begun.elapsed()));
        }
        println!("convert {converted:?}, (draw, render) {captures:?}");
    }
}

/// Where GPUI doesn't render with wgpu (macOS, Windows), CPU frames and the mask tint go through
/// its sprite atlas, and the clipping overlay is unavailable.
#[test]
#[ignore = "requires ROHDITOR_RAW"]
fn without_gpuis_device_frames_and_the_mask_tint_go_through_the_atlas() {
    device::ignore_gpuis_device();
    let Some((first, _)) = scratch_photos("atlas") else {
        return;
    };
    // Without a device of its own, the engine previews on the CPU.
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    let developed = |session: &Session| {
        session.display().is_some_and(Display::is_developed)
            && session.document().is_some_and(|document| {
                document.preview.status.is_none()
                    && document.edits.recipe().rendering.camera_tone.is_some()
                    && document.preview.histogram_revision == Some(document.edits.revision())
            })
    };
    harness.wait_until("the developed preview", developed);
    assert!(harness.with_session(|session, _| session.display().is_some_and(Display::is_in_atlas)));
    let shot = harness.capture("atlas-photo");
    // The photo is drawn: most of it differs from the viewport around it.
    let scale = shot.width() as f32 / WINDOW.width.as_f32();
    let pixel = |position: Point<Pixels>| {
        *shot.get_pixel(
            (position.x.as_f32() * scale) as u32,
            (position.y.as_f32() * scale) as u32,
        )
    };
    let area = photo(&mut harness);
    let background = pixel(area.origin - point(px(10.0), px(10.0)));
    let inside = (1..20).flat_map(|row| {
        (1..20).map(move |column| {
            area.origin
                + point(
                    area.size.width * (column as f32 / 20.0),
                    area.size.height * (row as f32 / 20.0),
                )
        })
    });
    let drawn = inside
        .filter(|&position| pixel(position) != background)
        .count();
    assert!(drawn > 300, "only {drawn} of 361 samples show the photo");

    assert!(!harness.with_session(|session, _| session.clipping_available()));
    harness.keys("j");
    assert!(!harness.with_session(|session, _| session.clipping_shown()));

    harness.keys("m");
    let before = harness.capture("atlas-no-tint");
    super::masks::draw(
        &mut harness,
        crate::panels::masks::Shape::Linear,
        (0.5, 0.2),
        (0.5, 0.6),
    );
    harness.wait_until("the measured mask", |session| session.mask_tint().is_some());
    harness.draw();
    let after = harness.capture("atlas-tint");
    let change = |harness: &mut Harness, place| {
        super::masks::redness(harness, &after, place)
            - super::masks::redness(harness, &before, place)
    };
    assert!(change(&mut harness, (0.3, 0.1)) > 40.0);
    assert!(change(&mut harness, (0.3, 0.9)).abs() < 3.0);
}

/// The sprite atlas packs small images side by side and is sampled smoothly, so the tint must not
/// pick up a line from the image beside it. While painting that is the tint of a moment earlier,
/// every second time on its left, so a mask at the right edge of the photo would show at the
/// left one.
#[test]
#[ignore = "requires a wgpu adapter"]
fn the_mask_tint_in_the_atlas_has_no_line_at_the_opposite_edge_of_the_photo() {
    device::ignore_gpuis_device();
    let folder = std::env::temp_dir().join("rohditor-desktop-tint-edges");
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    let first = folder.join("A.dng");
    // Larger than 512 pixels, so the photo gets a texture of its own in the atlas.
    super::headroom::write_ramp_dng(&first, 1024, 768, 1.0);
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the developed preview", super::headroom::ready);
    // Square, which makes the tint so small that it is packed beside others with its border too.
    super::crop::enter(&mut harness);
    super::crop::draft_square(&mut harness);
    harness.keys("m");
    harness.wait_until("the cropped preview", |session| {
        session.tool_geometry().is_some() && super::headroom::ready(session)
    });
    let brush = crate::panels::masks::Shape::Brush.button_id();
    harness.click(&format!("button:{brush}"));
    let before = harness.capture("tint-edges-before");
    let area = photo(&mut harness);
    let at = |x: f32, y: f32| area.origin + point(area.size.width * x, area.size.height * y);
    let scale = before.width() as f32 / WINDOW.width.as_f32();
    let change = |after: &image::RgbaImage, position: Point<Pixels>| {
        let pixel = [position.x, position.y].map(|value| (value.as_f32() * scale) as u32);
        let (old, new) = (
            before.get_pixel(pixel[0], pixel[1]),
            after.get_pixel(pixel[0], pixel[1]),
        );
        (0..3)
            .map(|channel| old[channel].abs_diff(new[channel]))
            .max()
            .expect("three channels")
    };

    harness.press(at(0.99, 0.2), 1);
    for step in 1..=4_u8 {
        harness.drag_to(at(0.99, 0.2 + 0.1 * f32::from(step)));
        let after = harness.capture(&format!("tint-edges-{step}"));
        let [width, height] =
            harness.with_session(|session, _| session.mask_tint().expect("a tint").size);
        assert!(width.max(height) < 500, "{width} × {height} is not packed");
        let inset = point(px(0.5), px(0.0));
        let at_edge = change(&after, at(1.0, 0.2) - inset);
        assert!(at_edge > 40, "the mask is at the right edge");
        // The border repeats the edge, so the tint does not fade there.
        let beside = change(&after, at(1.0, 0.2) - point(px(4.0), px(0.0)));
        assert!(
            at_edge.abs_diff(beside) <= 5,
            "{at_edge} at the right edge, {beside} beside it"
        );
        assert_eq!(
            change(&after, at(0.0, 0.2) + inset),
            0,
            "a line at the left edge in step {step}"
        );
    }
    harness.release(at(0.99, 0.6));
}

/// Where GPUI doesn't render with wgpu, the engine renders on a device of its own and the
/// viewport shows copies of its frames through the atlas. They look like the frames GPUI draws
/// without a copy. (Where GPUI has no wgpu device, both runs take the copy path.)
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn gpu_frames_shown_as_copies_match_the_frames_shown_without_a_copy() {
    let Some((first, _)) = scratch_photos("copy") else {
        return;
    };
    let mut direct = Harness::new();
    direct.with_session(|session, cx| session.open_file(first.clone(), cx));
    direct.wait_until("the GPU frame", settled);
    let zero_copy =
        direct.with_session(|session, _| session.display().is_some_and(Display::is_zero_copy));
    let expected = direct.capture("copy-direct");
    drop(direct);

    device::ignore_gpuis_device();
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the copied GPU frame", settled);
    assert!(harness.with_session(|session, _| {
        session
            .display()
            .is_some_and(|display| display.is_gpu() && display.is_in_atlas())
    }));
    let copied = harness.capture("copy-atlas");
    let area = photo(&mut harness);
    let scale = copied.width() as f32 / WINDOW.width.as_f32();
    let device = |value: Pixels| (value.as_f32() * scale) as u32;
    let (mut sum, mut count) = (0_u64, 0_u64);
    // Not up to the border, which other elements may overlap.
    for y in device(area.top()) + 20..device(area.bottom()) - 20 {
        for x in device(area.left()) + 20..device(area.right()) - 20 {
            let (old, new) = (expected.get_pixel(x, y), copied.get_pixel(x, y));
            sum += (0..3)
                .map(|channel| u64::from(old[channel].abs_diff(new[channel])))
                .sum::<u64>();
            count += 3;
        }
    }
    let difference = sum as f64 / count as f64;
    println!("shown without a copy before: {zero_copy}; mean difference {difference:.3}");
    assert!(
        difference < 1.0,
        "the copy differs by {difference} on average"
    );

    // The clipping overlay comes with the copies.
    assert!(harness.with_session(|session, _| session.clipping_available()));
    overexpose(&mut harness);
    harness.wait_until("the edited preview", settled);
    check_clipping_at_source_scale(&mut harness, "clipping-copy", PreviewSource::OneToOneGpu);
}

/// Prints what showing GPU frames as copies costs, for a fitted frame and for Source 1:1: the
/// readback (from its start until the pixels are in memory, as the engine measures it), putting
/// the pixels in the atlas, and drawing the frame, which uploads it.
#[test]
#[ignore = "requires a wgpu adapter and ROHDITOR_RAW"]
fn gpu_frame_copy_cost() {
    device::ignore_gpuis_device();
    let Some((first, _)) = scratch_photos("copy-cost") else {
        return;
    };
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the copied GPU frame", settled);
    for view in ["fit", "1:1"] {
        if view == "1:1" {
            harness.keys("secondary-1");
        }
        // Source 1:1 has no histogram.
        let shown = |session: &Session| {
            gpu_frame_shown(session)
                && session.document().is_some_and(|document| {
                    document.preview.status.is_none()
                        && document.preview.source.is_some_and(|source| {
                            (source == PreviewSource::OneToOneGpu) == (view == "1:1")
                        })
                })
        };
        harness.wait_until("the copied frame", shown);
        let mut readbacks = Vec::new();
        for exposure in ["1", "2", "1", "2", "1"] {
            let row = harness.find(EXPOSURE);
            let value = point(row.right() - px(20.0), row.center().y);
            harness.press(value, 1);
            harness.release(value);
            harness.keys(&format!("{exposure} enter"));
            harness.wait_until("the copy of the edited frame", shown);
            readbacks.push(harness.with_session(|session, _| {
                session
                    .document()
                    .and_then(|document| document.preview.diagnostics)
                    .and_then(|diagnostics| diagnostics.gpu_display_copy)
                    .expect("the copy was measured")
            }));
        }
        let (width, height) = harness.with_session(|session, _| {
            let display = session.display().expect("a frame is shown");
            (display.width, display.height)
        });
        let mut uploads = Vec::new();
        for run in 0..3_u8 {
            let copy = rohditor_engine::preview::DisplayCopy {
                width,
                height,
                rgba: (0..width as usize * height as usize * 4)
                    .map(|i| (i as u8).wrapping_add(run))
                    .collect(),
                clipping: None,
                latency: Duration::ZERO,
            };
            let begun = Instant::now();
            harness.with_session(|session, cx| session.show_test_copy(&copy, cx));
            let converted = begun.elapsed();
            let begun = Instant::now();
            harness.draw();
            uploads.push((converted, begun.elapsed()));
        }
        println!(
            "{view} {width} × {height}: readback {readbacks:?}, (atlas image, draw) {uploads:?}"
        );
    }
}
