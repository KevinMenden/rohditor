//! Reference plugin: **Auto Exposure**, two commands that set the exposure from the photo.
//!
//! - *Expose for the midtones* makes the median brightness middle gray.
//! - *Expose for the highlights* makes the photo as bright as it can be with the brightest tones
//!   still at diffuse white.
//!
//! A command sees the photo before its exposure setting, so the new exposure does not depend on
//! the old one, and running a command twice changes nothing more.

use rohditor_plugin_sdk::{Change, Photo, export_commands, luminance};

const EXPOSURE: &str = "light.exposure";
/// Scene-linear luminance that a gray card has.
const MIDDLE_GRAY: f32 = 0.18;
/// Scene-linear luminance of a white surface.
const DIFFUSE_WHITE: f32 = 1.0;
/// The brightest pixels up to this share of the photo do not count: lamps and reflections.
const IGNORED_HIGHLIGHTS: f32 = 0.005;

/// The `midtones` command.
fn midtones(photo: &Photo) -> Result<Vec<Change>, String> {
    expose(photo, 0.5, MIDDLE_GRAY)
}

/// The `highlights` command.
fn highlights(photo: &Photo) -> Result<Vec<Change>, String> {
    expose(photo, 1.0 - IGNORED_HIGHLIGHTS, DIFFUSE_WHITE)
}

/// The exposure that brings the luminance at `rank` (0 the darkest pixel, 1 the brightest) to
/// `target`.
fn expose(photo: &Photo, rank: f32, target: f32) -> Result<Vec<Change>, String> {
    let mut luminances: Vec<f32> = photo.rgb().map(luminance).collect();
    let index = ((luminances.len() - 1) as f32 * rank).round() as usize;
    let (_, &mut level, _) = luminances.select_nth_unstable_by(index, f32::total_cmp);
    if level <= 0.0 {
        return Err("the photo is too dark to measure".to_owned());
    }
    // In hundredths of a stop, as the slider steps.
    let stops = ((target / level).log2() * 100.0).round() / 100.0;
    Ok(vec![Change::new(EXPOSURE, stops)])
}

export_commands!("midtones" => midtones, "highlights" => highlights);

#[cfg(test)]
mod tests {
    use rohditor_plugin_sdk::Capture;

    use super::*;

    /// A photo of one row of gray pixels.
    fn photo(levels: &[f32]) -> Photo {
        Photo {
            settings: Vec::new(),
            capture: Capture {
                make: String::new(),
                model: String::new(),
                lens: None,
                iso: None,
                exposure_time: None,
                aperture: None,
                focal_length: None,
            },
            width: levels.len() as u32,
            height: 1,
            pixels: levels.iter().flat_map(|&level| [level; 3]).collect(),
        }
    }

    fn exposure(changes: Result<Vec<Change>, String>) -> f32 {
        let changes = changes.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].name, EXPOSURE);
        changes[0].value
    }

    #[test]
    fn midtones_bring_the_median_to_middle_gray() {
        // The order and the extremes do not matter.
        let dark = photo(&[8.0, 0.045, 0.01, 0.0, 0.5]);
        assert_eq!(exposure(midtones(&dark)), 2.0);
        assert_eq!(exposure(midtones(&photo(&[0.36]))), -1.0);
    }

    #[test]
    fn highlights_leave_out_only_a_few_bright_pixels() {
        let mut levels = vec![0.1; 1000];
        levels[..20].fill(0.25);
        levels[..4].fill(50.0);
        assert_eq!(exposure(highlights(&photo(&levels))), 2.0);
        levels[..10].fill(4.0);
        assert_eq!(exposure(highlights(&photo(&levels))), -2.0);
    }

    #[test]
    fn a_black_photo_is_declined() {
        assert!(midtones(&photo(&[0.0, 0.0, -0.1])).is_err());
        assert!(highlights(&photo(&[0.0])).is_err());
    }
}
