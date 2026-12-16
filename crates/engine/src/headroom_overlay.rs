//! Band colors and pixel mapping for the HDR headroom preview overlay.
//!
//! Turns a [`HeadroomMap`] (stops above diffuse white per pixel) into straight-alpha RGBA colors
//! divided into one-stop bands, and exposes the band metadata so every frontend draws the same
//! overlay and matching legend.

use rohditor_core::HeadroomMap;

/// One stop band of the HDR headroom overlay: its label and straight-alpha RGBA color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadroomBand {
    pub label: &'static str,
    pub rgba: [u8; 4],
}

/// Color bands for 1 to 4 stops above diffuse white.
pub const HEADROOM_BANDS: [HeadroomBand; 4] = [
    HeadroomBand {
        label: "+0–1",
        rgba: [0x22, 0xd3, 0xee, 180],
    },
    HeadroomBand {
        label: "+1–2",
        rgba: [0xfa, 0xcc, 0x15, 192],
    },
    HeadroomBand {
        label: "+2–3",
        rgba: [0xf9, 0x73, 0x16, 204],
    },
    HeadroomBand {
        label: "+3–4",
        rgba: [0xec, 0x48, 0x99, 216],
    },
];

/// The bands active for a `headroom_stops` export ceiling (1 to 4 stops).
#[must_use]
pub fn active_bands(headroom_stops: u8) -> &'static [HeadroomBand] {
    &HEADROOM_BANDS[..usize::from(headroom_stops).min(HEADROOM_BANDS.len())]
}

/// Index into [`HEADROOM_BANDS`] for a quantized [`HeadroomMap`] byte `code`, or `None` when the
/// pixel is at or below diffuse white (`code == 0`).
#[must_use]
pub fn band_for_code(code: u8, max_stops: f32) -> Option<usize> {
    if code == 0 {
        return None;
    }
    let max_stops = max_stops.max(1.0);
    let stops = HeadroomMap::stops_above_white(code).min(max_stops);
    let band = (stops.ceil() as usize).saturating_sub(1);
    let max_band = (max_stops.ceil() as usize)
        .saturating_sub(1)
        .min(HEADROOM_BANDS.len() - 1);
    Some(band.min(max_band))
}

/// Straight-alpha RGBA pixels for `map`: transparent at or below diffuse white, and colored by
/// stop band above it.
#[must_use]
pub fn headroom_overlay_pixels(map: &HeadroomMap) -> Vec<[u8; 4]> {
    let lut: [[u8; 4]; 256] = std::array::from_fn(|code| {
        band_for_code(code as u8, map.headroom_stops())
            .map_or([0, 0, 0, 0], |band| HEADROOM_BANDS[band].rgba)
    });
    map.data()
        .iter()
        .map(|&code| lut[usize::from(code)])
        .collect()
}

#[cfg(test)]
mod tests {
    use rohditor_core::HeadroomMap;
    use rohditor_image::{ExtendedLinearRgbImage, RgbPrimaries};

    use super::{HEADROOM_BANDS, active_bands, band_for_code, headroom_overlay_pixels};

    #[test]
    fn active_bands_returns_one_band_per_stop() {
        assert_eq!(active_bands(0).len(), 0);
        assert_eq!(active_bands(1), &HEADROOM_BANDS[..1]);
        assert_eq!(active_bands(2), &HEADROOM_BANDS[..2]);
        assert_eq!(active_bands(3), &HEADROOM_BANDS[..3]);
        assert_eq!(active_bands(4), &HEADROOM_BANDS[..4]);
        assert_eq!(active_bands(9), &HEADROOM_BANDS[..4]);
    }

    #[test]
    fn band_for_code_places_exact_stop_boundaries() {
        assert_eq!(band_for_code(0, 4.0), None);
        assert_eq!(band_for_code(1, 4.0), Some(0));
        assert_eq!(band_for_code(60, 4.0), Some(0));
        assert_eq!(band_for_code(61, 4.0), Some(1));
        assert_eq!(band_for_code(120, 4.0), Some(1));
        assert_eq!(band_for_code(121, 4.0), Some(2));
        assert_eq!(band_for_code(180, 4.0), Some(2));
        assert_eq!(band_for_code(181, 4.0), Some(3));
        assert_eq!(band_for_code(240, 4.0), Some(3));
        assert_eq!(band_for_code(255, 4.0), Some(3));

        // Clamped to a lower headroom ceiling.
        assert_eq!(band_for_code(240, 1.0), Some(0));
        assert_eq!(band_for_code(240, 2.0), Some(1));
    }

    #[test]
    fn headroom_overlay_pixels_colors_each_band_and_keeps_sdr_transparent() {
        // 5 pixels across diffuse white and each of the 4 stops.
        let image = ExtendedLinearRgbImage::new(
            5,
            1,
            15,
            RgbPrimaries::Srgb,
            16.0,
            vec![
                0.8, 0.8, 0.8, // SDR -> transparent
                1.5, 1.5, 1.5, // +0..1 stops -> band 0
                3.0, 3.0, 3.0, // +1..2 stops -> band 1
                6.0, 6.0, 6.0, // +2..3 stops -> band 2
                12.0, 12.0, 12.0, // +3..4 stops -> band 3
            ],
        )
        .expect("extended image");
        let map = HeadroomMap::from_extended_linear(&image);
        let pixels = headroom_overlay_pixels(&map);
        assert_eq!(
            pixels,
            vec![
                [0, 0, 0, 0],
                HEADROOM_BANDS[0].rgba,
                HEADROOM_BANDS[1].rgba,
                HEADROOM_BANDS[2].rgba,
                HEADROOM_BANDS[3].rgba,
            ]
        );
    }
}
