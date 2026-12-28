//! Separate red, green and blue curves, for color grading through curves
//! (cross-processing, split toning by tone, white-point correction).
//!
//! Each channel curve is a [`ToneCurve`] with the same points, validation and
//! editing, evaluated on the sRGB-encoded axes of that channel's linear value
//! in the working space. They apply right after the luminance curve and before
//! the color adjustments, so a channel curve colors the tones the luminance
//! curve has already shaped. Values outside `0..=1` follow the same rules per
//! channel as for the luminance curve, which keeps HDR highlights.

use serde::{Deserialize, Serialize};

use crate::{EditError, ToneCurve, ToneCurveLut};

/// One of the color channels a curve can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CurveChannel {
    Red,
    Green,
    Blue,
}

impl CurveChannel {
    /// In pixel order.
    pub const ALL: [Self; 3] = [Self::Red, Self::Green, Self::Blue];

    /// Position in an RGB pixel.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Red => 0,
            Self::Green => 1,
            Self::Blue => 2,
        }
    }
}

/// The three channel curves of a recipe. Neutral (all identity) costs nothing:
/// the stage is skipped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChannelCurves {
    #[serde(default)]
    pub red: ToneCurve,
    #[serde(default)]
    pub green: ToneCurve,
    #[serde(default)]
    pub blue: ToneCurve,
}

impl ChannelCurves {
    #[must_use]
    pub const fn curve(&self, channel: CurveChannel) -> &ToneCurve {
        match channel {
            CurveChannel::Red => &self.red,
            CurveChannel::Green => &self.green,
            CurveChannel::Blue => &self.blue,
        }
    }

    /// These curves with `curve` in place of the one for `channel`.
    #[must_use]
    pub fn with_curve(&self, channel: CurveChannel, curve: ToneCurve) -> Self {
        let mut next = self.clone();
        match channel {
            CurveChannel::Red => next.red = curve,
            CurveChannel::Green => next.green = curve,
            CurveChannel::Blue => next.blue = curve,
        }
        next
    }

    pub fn validate(&self) -> Result<(), EditError> {
        self.red.validate_as("light.channel_curves.red.points")?;
        self.green
            .validate_as("light.channel_curves.green.points")?;
        self.blue.validate_as("light.channel_curves.blue.points")
    }

    /// Whether no channel curve changes anything.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        CurveChannel::ALL
            .iter()
            .all(|&channel| self.curve(channel).is_identity())
    }
}

/// The channel curves as tables, built once per render so a pixel costs one
/// lookup per channel. A channel with an identity curve has no table and is
/// left exactly as it is.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelCurveLuts {
    luts: [Option<ToneCurveLut>; 3],
}

impl ChannelCurveLuts {
    /// The tables for `curves`, or `None` when all of them are identity.
    #[must_use]
    pub fn new(curves: &ChannelCurves) -> Option<Self> {
        if curves.is_identity() {
            return None;
        }
        let luts = CurveChannel::ALL.map(|channel| {
            let curve = curves.curve(channel);
            (!curve.is_identity()).then(|| ToneCurveLut::new(curve))
        });
        Some(Self { luts })
    }

    /// The table of `channel`, or `None` if its curve is identity.
    #[must_use]
    pub fn lut(&self, channel: CurveChannel) -> Option<&ToneCurveLut> {
        self.luts[channel.index()].as_ref()
    }

    /// Apply each channel's curve to its value in an RGB pixel.
    #[inline]
    pub fn apply(&self, pixel: &mut [f32]) {
        for (value, lut) in pixel.iter_mut().zip(&self.luts) {
            if let Some(lut) = lut {
                *value = lut.sample(*value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red_lift() -> ChannelCurves {
        ChannelCurves::default().with_curve(
            CurveChannel::Red,
            ToneCurve::through(&[[0.25, 0.4], [0.7, 0.8]]),
        )
    }

    #[test]
    fn neutral_curves_have_no_tables() {
        let neutral = ChannelCurves::default();
        neutral.validate().expect("the default is valid");
        assert!(neutral.is_identity());
        assert!(ChannelCurveLuts::new(&neutral).is_none());
    }

    #[test]
    fn a_single_channel_curve_changes_only_that_channel() {
        let curves = red_lift();
        curves.validate().expect("valid");
        let luts = ChannelCurveLuts::new(&curves).expect("not neutral");
        assert!(luts.lut(CurveChannel::Green).is_none());
        assert!(luts.lut(CurveChannel::Blue).is_none());

        // Asymmetric on purpose: a swapped channel would show.
        let original = [0.2, 0.5, 0.05];
        let mut pixel = original;
        luts.apply(&mut pixel);
        assert!(pixel[0] > original[0] + 0.01, "red moves: {pixel:?}");
        assert_eq!(pixel[1], original[1]);
        assert_eq!(pixel[2], original[2]);
    }

    #[test]
    fn each_channel_uses_its_own_curve() {
        let curves = red_lift().with_curve(CurveChannel::Blue, ToneCurve::through(&[[0.5, 0.3]]));
        let luts = ChannelCurveLuts::new(&curves).expect("not neutral");
        let mut pixel = [0.3, 0.3, 0.3];
        luts.apply(&mut pixel);
        assert!(pixel[0] > 0.3, "red lifted: {pixel:?}");
        assert_eq!(pixel[1], 0.3);
        assert!(pixel[2] < 0.3, "blue lowered: {pixel:?}");
    }

    #[test]
    fn hdr_and_negative_values_pass_through() {
        let luts = ChannelCurveLuts::new(&red_lift()).expect("not neutral");
        let mut pixel = [3.5, -0.2, 1.0001];
        luts.apply(&mut pixel);
        assert_eq!(pixel, [3.5, -0.2, 1.0001]);
        let mut pixel = [-0.01, 2.0, 0.3];
        luts.apply(&mut pixel);
        assert_eq!(pixel, [-0.01, 2.0, 0.3]);
    }

    #[test]
    fn a_channel_with_moved_ends_is_not_skipped() {
        let lifted = ToneCurve::through(&[[0.0, 0.2]]);
        let curves = ChannelCurves::default().with_curve(CurveChannel::Green, lifted);
        let luts = ChannelCurveLuts::new(&curves).expect("not neutral");
        let mut pixel = [0.0, -0.01, 0.0];
        luts.apply(&mut pixel);
        assert!(pixel[1] > 0.03, "{pixel:?}");
        assert_eq!([pixel[0], pixel[2]], [0.0, 0.0]);
    }

    #[test]
    fn validation_names_the_channel() {
        let mut curves = ChannelCurves::default();
        curves.blue.points = vec![[0.0, 0.0], [0.5, 0.9], [0.6, 0.2], [1.0, 1.0]];
        let error = curves.validate().expect_err("outputs decrease");
        assert_eq!(error.field, "light.channel_curves.blue.points");
    }

    #[test]
    fn recipes_without_channel_curves_load_as_neutral() {
        let curves: ChannelCurves = serde_json::from_str("{}").expect("all fields default");
        assert!(curves.is_identity());
        let round_trip: ChannelCurves =
            serde_json::from_str(&serde_json::to_string(&red_lift()).expect("serialize"))
                .expect("deserialize");
        assert_eq!(round_trip, red_lift());
    }
}
