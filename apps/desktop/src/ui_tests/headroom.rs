//! Headless UI tests for the HDR headroom preview overlay, status bar controls, and legend.

use std::path::Path;

use rohditor_engine::view::ComparisonMode;

use super::*;

const TYPE_BYTE: u16 = 1;
const TYPE_ASCII: u16 = 2;
const TYPE_SHORT: u16 = 3;
const TYPE_LONG: u16 = 4;
const TYPE_RATIONAL: u16 = 5;
const TYPE_SRATIONAL: u16 = 10;

/// XYZ (D65) to linear sRGB, row-major.
const XYZ_D65_TO_SRGB: [f64; 9] = [
    3.240_454_2,
    -1.537_138_5,
    -0.498_531_4,
    -0.969_266,
    1.876_010_8,
    0.041_556,
    0.055_643_4,
    -0.204_025_9,
    1.057_225_2,
];

struct IfdEntry {
    tag: u16,
    kind: u16,
    count: u32,
    data: Vec<u8>,
}

fn tag_bytes(tag: u16, values: &[u8]) -> IfdEntry {
    IfdEntry {
        tag,
        kind: TYPE_BYTE,
        count: values.len() as u32,
        data: values.to_vec(),
    }
}

fn tag_ascii(tag: u16, text: &str) -> IfdEntry {
    let mut data = text.as_bytes().to_vec();
    data.push(0);
    IfdEntry {
        tag,
        kind: TYPE_ASCII,
        count: data.len() as u32,
        data,
    }
}

fn tag_shorts(tag: u16, values: &[u16]) -> IfdEntry {
    IfdEntry {
        tag,
        kind: TYPE_SHORT,
        count: values.len() as u32,
        data: values.iter().flat_map(|v| v.to_le_bytes()).collect(),
    }
}

fn tag_longs(tag: u16, values: &[u32]) -> IfdEntry {
    IfdEntry {
        tag,
        kind: TYPE_LONG,
        count: values.len() as u32,
        data: values.iter().flat_map(|v| v.to_le_bytes()).collect(),
    }
}

fn tag_rationals(tag: u16, values: &[(u32, u32)]) -> IfdEntry {
    IfdEntry {
        tag,
        kind: TYPE_RATIONAL,
        count: values.len() as u32,
        data: values
            .iter()
            .flat_map(|(n, d)| [n.to_le_bytes(), d.to_le_bytes()].concat())
            .collect(),
    }
}

fn tag_srationals(tag: u16, values: &[f64]) -> IfdEntry {
    IfdEntry {
        tag,
        kind: TYPE_SRATIONAL,
        count: values.len() as u32,
        data: values
            .iter()
            .flat_map(|v| {
                let numerator = (v * 1e6).round() as i32;
                [numerator.to_le_bytes(), 1_000_000_i32.to_le_bytes()].concat()
            })
            .collect(),
    }
}

/// Write an uncompressed 16-bit RGGB DNG holding a neutral horizontal quadratic ramp scaled by
/// `scale` so Rawler decodes dark shadows on the left and bright highlights on the right.
pub(super) fn write_ramp_dng(path: &Path, width: usize, height: usize, scale: f32) {
    let mut pixels = Vec::with_capacity(width * height * 2);
    for _y in 0..height {
        for x in 0..width {
            let t = x as f32 / (width - 1) as f32;
            let sample = (t * t * scale).clamp(0.0, 1.0);
            let value = (sample * f32::from(u16::MAX)).round() as u16;
            pixels.extend_from_slice(&value.to_le_bytes());
        }
    }
    let strip_len = u32::try_from(pixels.len()).expect("strip length fits u32");
    let mut entries = vec![
        tag_longs(254, &[0]),
        tag_longs(256, &[width as u32]),
        tag_longs(257, &[height as u32]),
        tag_shorts(258, &[16]),
        tag_shorts(259, &[1]),
        tag_shorts(262, &[32803]),
        tag_longs(273, &[8]),
        tag_shorts(277, &[1]),
        tag_longs(278, &[height as u32]),
        tag_longs(279, &[strip_len]),
        tag_shorts(284, &[1]),
        tag_shorts(33421, &[2, 2]),
        tag_bytes(33422, &[0, 1, 1, 2]),
        tag_bytes(50706, &[1, 4, 0, 0]),
        tag_bytes(50707, &[1, 1, 0, 0]),
        tag_ascii(50708, "Rohditor Synthetic Ramp"),
        tag_shorts(50711, &[1]),
        tag_longs(50714, &[0]),
        tag_shorts(50717, &[u16::MAX]),
        tag_srationals(50721, &XYZ_D65_TO_SRGB),
        tag_rationals(50728, &[(1_000_000, 1_000_000); 3]),
        tag_shorts(50778, &[21]),
    ];
    entries.sort_by_key(|entry| entry.tag);

    let ifd_offset = 8 + pixels.len() + pixels.len() % 2;
    let ifd_len = 2 + entries.len() * 12 + 4;
    let mut extra_offset = ifd_offset + ifd_len;
    let mut ifd = Vec::new();
    let mut extra = Vec::new();
    ifd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for entry in &entries {
        ifd.extend_from_slice(&entry.tag.to_le_bytes());
        ifd.extend_from_slice(&entry.kind.to_le_bytes());
        ifd.extend_from_slice(&entry.count.to_le_bytes());
        if entry.data.len() <= 4 {
            let mut inline = [0_u8; 4];
            inline[..entry.data.len()].copy_from_slice(&entry.data);
            ifd.extend_from_slice(&inline);
        } else {
            ifd.extend_from_slice(&(extra_offset as u32).to_le_bytes());
            extra.extend_from_slice(&entry.data);
            if entry.data.len() % 2 == 1 {
                extra.push(0);
            }
            extra_offset = ifd_offset + ifd_len + extra.len();
        }
    }
    ifd.extend_from_slice(&0_u32.to_le_bytes());

    let mut bytes = Vec::with_capacity(ifd_offset + ifd_len + extra.len());
    bytes.extend_from_slice(b"II*\0");
    bytes.extend_from_slice(&(ifd_offset as u32).to_le_bytes());
    bytes.extend_from_slice(&pixels);
    if pixels.len() % 2 == 1 {
        bytes.push(0);
    }
    bytes.extend_from_slice(&ifd);
    bytes.extend_from_slice(&extra);
    std::fs::write(path, bytes).expect("synthetic DNG is written");
}

fn scratch_dngs(name: &str) -> (PathBuf, PathBuf) {
    let folder = std::env::temp_dir().join(format!("rohditor-desktop-{name}"));
    drop(std::fs::remove_dir_all(&folder));
    std::fs::create_dir_all(&folder).expect("scratch folder");
    let first = folder.join("A.dng");
    let second = folder.join("B.dng");
    write_ramp_dng(&first, 256, 192, 1.0);
    write_ramp_dng(&second, 256, 192, 0.8);
    (first, second)
}

pub(super) fn ready(session: &Session) -> bool {
    session.display().is_some_and(Display::is_developed)
        && frame_shown(session)
        && session.preview_settled()
        && session.document().is_some_and(|document| {
            document.preview.status.is_none()
                && document.preview.histogram_revision == Some(document.edits.revision())
        })
}

fn region_bounds(
    bounds: Bounds<Pixels>,
    scale: f32,
    x_frac: (f32, f32),
    y_frac: (f32, f32),
) -> (u32, u32, u32, u32) {
    let left = ((bounds.left() + bounds.size.width * x_frac.0).as_f32() * scale).round() as u32;
    let right = ((bounds.left() + bounds.size.width * x_frac.1).as_f32() * scale).round() as u32;
    let top = ((bounds.top() + bounds.size.height * y_frac.0).as_f32() * scale).round() as u32;
    let bottom = ((bounds.top() + bounds.size.height * y_frac.1).as_f32() * scale).round() as u32;
    (left, right, top, bottom)
}

fn pixels_in(
    shot: &image::RgbaImage,
    area: Bounds<Pixels>,
    x_frac: (f32, f32),
    y_frac: (f32, f32),
) -> Vec<image::Rgba<u8>> {
    let scale = shot.width() as f32 / WINDOW.width.as_f32();
    let (left, right, top, bottom) = region_bounds(area, scale, x_frac, y_frac);
    let mut pixels = Vec::new();
    for y in top..bottom {
        for x in left..right {
            pixels.push(*shot.get_pixel(x, y));
        }
    }
    assert!(!pixels.is_empty());
    pixels
}

fn is_cyan(pixel: &image::Rgba<u8>) -> bool {
    pixel[2] > pixel[0].saturating_add(50) && pixel[1] > pixel[0].saturating_add(40)
}

fn is_yellow(pixel: &image::Rgba<u8>) -> bool {
    pixel[0] > pixel[2].saturating_add(60)
        && pixel[1] > pixel[2].saturating_add(50)
        && pixel[0] <= pixel[1].saturating_add(55)
}

fn is_warm_hdr(pixel: &image::Rgba<u8>) -> bool {
    // Orange (+2-3) or magenta (+3-4): strong red channel vs green/blue.
    let orange = pixel[0] > pixel[1].saturating_add(40) && pixel[1] > pixel[2].saturating_add(25);
    let magenta = pixel[0] > pixel[1].saturating_add(55) && pixel[2] > pixel[1].saturating_add(25);
    orange || magenta
}

fn is_tinted(pixel: &image::Rgba<u8>) -> bool {
    is_cyan(pixel) || is_yellow(pixel) || is_warm_hdr(pixel)
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn headroom_overlay_marks_highlights_above_diffuse_white_by_stop() {
    let (first, second) = scratch_dngs("hdr-gpu");
    let mut harness = Harness::new();
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the synthetic preview", ready);

    // Raise Exposure to +4.0 EV and verify Shift+J is ignored inside text inputs.
    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("4 shift-j backspace enter");
    assert_eq!(harness.exposure(), 4.0);
    assert!(!harness.with_session(|session, _| session.hdr_headroom_shown()));
    harness.wait_until("the +4 EV preview", ready);

    let area = photo(&mut harness);
    let off = harness.capture("headroom-off");

    // Toggle HDR headroom overlay on via status bar button (defaults to 2 stops).
    harness.click("button:toggle-hdr-headroom");
    harness.wait_until("the 2-stop HDR headroom overlay", |session| {
        ready(session) && session.hdr_headroom_image().is_some()
    });
    assert!(harness.lookup("hdr-headroom-legend").is_some());
    assert!(harness.lookup("dropdown:hdr-headroom").is_some());
    let two_stops = harness.capture("headroom-2stops");

    // Left dark SDR band (clear of the bottom-left legend) stays unchanged; right bright side
    // is shaded in cyan/yellow stop bands.
    let dark_before = pixels_in(&off, area, (0.03, 0.12), (0.35, 0.65));
    let dark_after = pixels_in(&two_stops, area, (0.03, 0.12), (0.35, 0.65));
    assert_eq!(
        dark_before, dark_after,
        "dark SDR shadows must remain untinted"
    );
    let bright_2stops = pixels_in(&two_stops, area, (0.16, 0.92), (0.35, 0.65));
    assert!(
        bright_2stops.iter().any(is_cyan),
        "expected cyan (+0-1 stop) highlights"
    );
    assert!(
        bright_2stops.iter().any(is_yellow),
        "expected yellow (+1-2 stop) highlights"
    );
    assert!(
        !bright_2stops.iter().any(is_warm_hdr),
        "2-stop ceiling must not emit orange/magenta bands"
    );

    // Raise headroom ceiling to 4 stops via the status bar dropdown; export options stay synced.
    harness.click("dropdown:hdr-headroom");
    harness.click("menu:HDR headroom 4 stops");
    harness.wait_until("the 4-stop HDR headroom overlay", |session| {
        ready(session)
            && session.hdr_headroom_stops() == 4
            && session.hdr_headroom_image().is_some()
    });
    assert_eq!(
        harness.with_session(|session, _| session.export_options().hdr_headroom_stops),
        4
    );
    let four_stops = harness.capture("headroom-4stops");
    let right_end = pixels_in(&four_stops, area, (0.55, 0.94), (0.35, 0.65));
    assert!(
        right_end.iter().any(is_warm_hdr),
        "4-stop ceiling must reveal orange/magenta highlights above +2 stops"
    );

    // Comparison split tints only the After side (right half).
    harness.keys("y");
    harness.wait_until("the comparison split preview", |session| {
        ready(session)
            && session.comparison().mode() == Some(ComparisonMode::Split)
            && session.before_display().is_some()
            && session
                .document()
                .and_then(|document| document.comparison())
                .is_some_and(|comparison| comparison.is_current())
    });
    let split = harness.capture("headroom-split");
    let before_half = pixels_in(&split, area, (0.12, 0.42), (0.35, 0.65));
    let after_half = pixels_in(&split, area, (0.58, 0.94), (0.35, 0.65));
    assert!(
        !before_half.iter().any(is_tinted),
        "Before half must not be tinted by the HDR headroom overlay"
    );
    assert!(
        after_half.iter().any(is_tinted),
        "After half must keep the HDR headroom tint"
    );
    harness.keys("y");

    // Toggling off via Shift+J hides legend/dropdown and restores the photo pixels.
    harness.keys("shift-j");
    harness.wait_until("the overlay cleared", |session| {
        ready(session) && session.hdr_headroom_image().is_none()
    });
    assert_eq!(harness.lookup("hdr-headroom-legend"), None);
    assert_eq!(harness.lookup("dropdown:hdr-headroom"), None);
    let toggled_off = harness.capture("headroom-toggled-off");
    assert_eq!(
        pixels_in(&off, area, (0.08, 0.92), (0.20, 0.80)),
        pixels_in(&toggled_off, area, (0.08, 0.92), (0.20, 0.80)),
        "toggling off must restore the exact underlying photo"
    );

    // Re-enable and switch to B.dng: overlay state persists across photos and recomputes.
    harness.keys("shift-j");
    harness.wait_until("the re-enabled overlay", |session| {
        ready(session) && session.hdr_headroom_image().is_some()
    });
    harness.with_session(|session, cx| session.open_file(second, cx));
    assert!(harness.with_session(|session, _| session.hdr_headroom_shown()));
    assert!(harness.with_session(|session, _| session.hdr_headroom_image().is_none()));
    harness.wait_until("the second photo's overlay", |session| {
        ready(session) && session.hdr_headroom_image().is_some()
    });
}

#[test]
#[ignore = "requires a wgpu adapter"]
fn headroom_overlay_works_on_cpu_and_atlas_fallback() {
    device::ignore_gpuis_device();
    let (first, _) = scratch_dngs("hdr-atlas");
    let mut harness = Harness::start(WINDOW, || None);
    harness.with_session(|session, cx| session.open_file(first, cx));
    harness.wait_until("the synthetic CPU preview", ready);
    assert!(harness.with_session(|session, _| session.display().is_some_and(Display::is_in_atlas)));

    let row = harness.find(EXPOSURE);
    let value = point(row.right() - px(20.0), row.center().y);
    harness.press(value, 1);
    harness.release(value);
    harness.keys("4 enter");
    assert_eq!(harness.exposure(), 4.0);
    harness.wait_until("the +4 EV CPU preview", ready);

    let area = photo(&mut harness);
    let before = harness.capture("headroom-atlas-off");
    harness.click("button:toggle-hdr-headroom");
    harness.wait_until("the atlas HDR headroom overlay", |session| {
        ready(session) && session.hdr_headroom_image().is_some()
    });
    let after = harness.capture("headroom-atlas");

    assert_eq!(
        pixels_in(&before, area, (0.03, 0.12), (0.35, 0.65)),
        pixels_in(&after, area, (0.03, 0.12), (0.35, 0.65)),
        "dark SDR region must stay untinted on CPU/atlas fallback"
    );
    let bright = pixels_in(&after, area, (0.16, 0.92), (0.35, 0.65));
    assert!(
        bright.iter().any(is_cyan) && bright.iter().any(is_yellow),
        "bright highlights must show headroom bands on CPU/atlas fallback"
    );
}
