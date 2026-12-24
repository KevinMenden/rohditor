//! Slider arithmetic: values, formatting, typed text, steps, relative drags and colored tracks.

use rohditor_edit::ParameterRange;

/// How a value is written next to its label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Format {
    /// `+0.35 EV`
    Stops,
    /// `5200 K`
    Kelvin,
    /// Distance from neutral in percent, signed.
    Percent,
    /// `1.05×`
    Factor,
    /// Percent from zero: `40`
    Amount,
    /// Percent from zero, of a size that matters most while it is small: `0.8`
    Size,
    /// `0.60 px`
    Pixels,
    /// `270°`
    Degrees,
    /// A signed angle to a hundredth of a degree: `-1.25°`
    Angle,
    /// `2`
    Count,
    /// A plain number on a grid of this step from the start of the range, with the decimals the
    /// step and the start need: `0.35`
    Step(f32),
}

impl Format {
    pub fn label(self, value: f32, range: ParameterRange) -> String {
        match self {
            Self::Stops => format!("{value:+.2} EV"),
            Self::Kelvin => format!("{value:.0} K"),
            Self::Factor => format!("{value:.2}×"),
            Self::Amount => format!("{:.0}", value * 100.0),
            Self::Size => format!("{:.1}", value * 100.0),
            Self::Pixels => format!("{value:.2} px"),
            Self::Degrees => format!("{value:.0}°"),
            // `+ 0.0` turns a negative zero, which would read "-0.00°", positive.
            Self::Angle => format!("{:.2}°", (value * 100.0).round() / 100.0 + 0.0),
            Self::Count => format!("{value:.0}"),
            Self::Step(step) => {
                let decimals = decimals(step).max(decimals(range.minimum));
                let scale = 10_f64.powi(decimals as i32);
                // As for the angle.
                let rounded = (f64::from(value) * scale).round() / scale + 0.0;
                format!("{rounded:.decimals$}")
            }
            Self::Percent => {
                let percent = ((value - range.neutral) * 100.0).round();
                // Avoid "-0".
                if percent == 0.0 {
                    "0".to_owned()
                } else {
                    format!("{percent:+.0}")
                }
            }
        }
    }

    /// The value meant by `text`, in the unit of [`Self::label`]. Clamped to the range.
    pub fn parse(self, text: &str, range: ParameterRange) -> Option<f32> {
        let text = text.trim().to_lowercase().replace(',', ".");
        let number = ["ev", "k", "%", "°", "px", "×", "x"]
            .iter()
            .find_map(|unit| text.strip_suffix(unit))
            .unwrap_or(&text)
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|number| number.is_finite())?;
        let value = match self {
            Self::Stops
            | Self::Kelvin
            | Self::Factor
            | Self::Pixels
            | Self::Degrees
            | Self::Angle
            | Self::Step(_) => number,
            Self::Count => number.round(),
            Self::Amount | Self::Size => number / 100.0,
            Self::Percent => number / 100.0 + range.neutral,
        };
        Some(value.clamp(range.minimum, range.maximum))
    }

    /// What an arrow key changes.
    pub fn step(self) -> f64 {
        match self {
            Self::Stops => 0.05,
            Self::Kelvin => 50.0,
            Self::Percent | Self::Amount | Self::Factor | Self::Pixels | Self::Angle => 0.01,
            Self::Size => 0.001,
            Self::Degrees | Self::Count => 1.0,
            Self::Step(step) => decimal(step),
        }
    }

    /// The value `steps` away, on a multiple of the step.
    pub fn stepped(self, range: ParameterRange, value: f32, steps: i8) -> f32 {
        let start = match self {
            Self::Step(_) => decimal(range.minimum),
            _ => f64::from(range.neutral),
        };
        let position = (f64::from(value) - start) / self.step();
        let next = (position + f64::from(steps)).round() * self.step() + start;
        // Counted from the start, a neutral value such as 0 can be missed by a rounding error.
        let neutral = decimal(range.neutral);
        if (next - neutral).abs() < self.step() * 1e-6 {
            return range.neutral;
        }
        (next as f32).clamp(range.minimum, range.maximum)
    }

    /// Temperature feels even in mireds and sizes as ratios, everything else is linear.
    fn track_at(self, value: f32) -> f32 {
        match self {
            Self::Kelvin => -1.0 / value,
            Self::Size => value.ln(),
            _ => value,
        }
    }

    fn value_at(self, track: f32) -> f32 {
        match self {
            Self::Kelvin => -1.0 / track,
            Self::Size => track.exp(),
            _ => track,
        }
    }
}

/// The decimal number that `value` was written as, such as 0.01 rather than the nearest `f32`.
fn decimal(value: f32) -> f64 {
    value.to_string().parse().unwrap_or(f64::from(value))
}

/// How many decimals `step` is written with, up to four.
fn decimals(step: f32) -> usize {
    let written = step.to_string();
    let decimals = written.split_once('.').map_or(0, |(_, after)| after.len());
    decimals.min(4)
}

/// Colors along a track.
#[derive(Debug, Clone, Copy)]
pub enum Ramp {
    /// At its start, at the neutral value and at its end.
    Through([u32; 3]),
    /// All hues, from 0 to 360 degrees.
    Hues,
}

impl Ramp {
    /// Positions and colors, with the neutral value at `neutral`.
    pub fn stops(self, neutral: f32) -> Vec<(f32, u32)> {
        match self {
            Self::Through([start, middle, end]) => {
                vec![(0.0, start), (neutral, middle), (1.0, end)]
            }
            Self::Hues => HUES
                .into_iter()
                .enumerate()
                .map(|(index, color)| (index as f32 / (HUES.len() - 1) as f32, color))
                .collect(),
        }
    }
}

/// Every 60 degrees.
const HUES: [u32; 7] = [
    0xd46a6a, 0xd4d46a, 0x6ad46a, 0x6ad4d4, 0x6a6ad4, 0xd46ad4, 0xd46a6a,
];

pub const TEMPERATURE_RAMP: Ramp = Ramp::Through([0x488fde, 0xdce0d6, 0xefb13f]);
pub const TINT_RAMP: Ramp = Ramp::Through([0x48b460, 0xdcdcdc, 0xcd4ba4]);

/// Position of `value` on the track, 0 to 1.
pub fn fraction(format: Format, range: ParameterRange, value: f32) -> f32 {
    let (low, high) = (
        format.track_at(range.minimum),
        format.track_at(range.maximum),
    );
    ((format.track_at(value) - low) / (high - low)).clamp(0.0, 1.0)
}

/// The value after dragging by `delta` track widths from `start`.
pub fn dragged(format: Format, range: ParameterRange, start: f32, delta: f32) -> f32 {
    let (low, high) = (
        format.track_at(range.minimum),
        format.track_at(range.maximum),
    );
    let track = (format.track_at(start) + delta * (high - low)).clamp(low, high);
    format.value_at(track).clamp(range.minimum, range.maximum)
}

#[cfg(test)]
mod tests {
    use rohditor_edit::{
        CONTRAST_RANGE, EXPOSURE_EV_RANGE, HIGHLIGHT_THRESHOLD_RANGE, SATURATION_RANGE,
        TEMPERATURE_RANGE,
    };

    use super::*;

    #[test]
    fn labels_are_relative_to_neutral() {
        assert_eq!(Format::Percent.label(1.25, SATURATION_RANGE), "+25");
        assert_eq!(Format::Percent.label(-0.001, CONTRAST_RANGE), "0");
        assert_eq!(Format::Stops.label(-0.5, EXPOSURE_EV_RANGE), "-0.50 EV");
        assert_eq!(
            Format::Factor.label(0.95, HIGHLIGHT_THRESHOLD_RANGE),
            "0.95×"
        );
        assert_eq!(Format::Kelvin.label(5_200.4, TEMPERATURE_RANGE), "5200 K");
    }

    #[test]
    fn typed_text_is_in_the_unit_of_the_label() {
        let stops = |text| Format::Stops.parse(text, EXPOSURE_EV_RANGE);
        assert_eq!(stops(" +0.35 EV"), Some(0.35));
        assert_eq!(stops("-1,5"), Some(-1.5));
        assert_eq!(stops("99"), Some(EXPOSURE_EV_RANGE.maximum));
        assert_eq!(stops("bright"), None);
        assert_eq!(stops("nan"), None);
        assert_eq!(
            Format::Kelvin.parse("5200 K", TEMPERATURE_RANGE),
            Some(5_200.0)
        );
        let factor = |text| Format::Factor.parse(text, HIGHLIGHT_THRESHOLD_RANGE);
        assert_eq!(factor("1.2×"), Some(1.2));
        assert_eq!(factor("1.2 x"), Some(1.2));
        assert_eq!(Format::Percent.parse("25", SATURATION_RANGE), Some(1.25));
    }

    #[test]
    fn detail_values_have_their_units() {
        use rohditor_edit::{CAPTURE_NOISE_RANGE, CAPTURE_RADIUS_RANGE, Parameter};
        let noise = CAPTURE_NOISE_RANGE;
        assert_eq!(Format::Amount.label(0.5, noise), "50");
        assert_eq!(Format::Amount.parse("45 %", noise), Some(0.45));
        let radius = CAPTURE_RADIUS_RANGE;
        assert_eq!(Format::Pixels.label(0.6, radius), "0.60 px");
        assert_eq!(Format::Pixels.parse("0.75 px", radius), Some(0.75));
        let hue = Parameter::DefringeGreenHueEnd.range();
        assert_eq!(Format::Degrees.label(150.0, hue), "150°");
        assert_eq!(Format::Degrees.parse("400°", hue), Some(360.0));
        let angle = rohditor_edit::STRAIGHTEN_RANGE;
        assert_eq!(Format::Angle.label(-1.254, angle), "-1.25°");
        assert_eq!(Format::Angle.label(-0.001, angle), "0.00°");
        assert_eq!(Format::Angle.parse("-2,5°", angle), Some(-2.5));
        assert_eq!(Format::Angle.parse("60", angle), Some(45.0));
        let steps = Parameter::FalseColorSteps.range();
        assert_eq!(Format::Count.parse("2.6", steps), Some(3.0));
        assert_eq!(Format::Count.stepped(steps, 5.0, 1), 5.0);
    }

    #[test]
    fn steps_stay_on_a_grid_and_in_range() {
        let range = EXPOSURE_EV_RANGE;
        let thrice = (0..3).fold(0.0, |value, _| Format::Stops.stepped(range, value, 1));
        assert_eq!(thrice, 0.15);
        assert_eq!(Format::Stops.stepped(range, 0.0, -10), -0.5);
        assert_eq!(
            Format::Stops.stepped(range, range.maximum, 1),
            range.maximum
        );
        let percent = |value, steps| Format::Percent.stepped(SATURATION_RANGE, value, steps);
        assert_eq!(percent(1.254, 1), 1.26);
        let kelvin = |value, steps| Format::Kelvin.stepped(TEMPERATURE_RANGE, value, steps);
        assert_eq!(kelvin(kelvin(5_500.0, 1), -1), 5_500.0);
        assert!(kelvin(4_918.0, 1) > 4_918.0 && kelvin(4_918.0, -1) < 4_918.0);
    }

    #[test]
    fn declared_steps_count_from_the_start_and_set_the_decimals() {
        let range = ParameterRange {
            minimum: -2.0,
            maximum: 3.0,
            neutral: 0.2627,
        };
        let format = Format::Step(0.01);
        assert_eq!(format.label(0.2627, range), "0.26");
        assert_eq!(format.label(-0.001, range), "0.00");
        assert_eq!(format.stepped(range, 0.2627, 1), 0.27);
        assert_eq!(format.stepped(range, 0.27, 1), 0.28);
        assert_eq!(format.stepped(range, 2.999, 10), 3.0);
        assert_eq!(format.parse("0,5", range), Some(0.5));
        assert_eq!(Format::Step(1.0).label(34.6, range), "35");
        assert_eq!(Format::Step(0.25).label(0.5, range), "0.50");
        assert_eq!(Format::Step(1.0 / 3.0).label(1.0, range), "1.0000");

        let from_half = ParameterRange {
            minimum: 0.5,
            maximum: 3.5,
            neutral: 1.5,
        };
        assert_eq!(Format::Step(1.0).label(1.5, from_half), "1.5");
        assert_eq!(Format::Step(1.0).stepped(from_half, 1.5, 1), 2.5);

        let around_zero = ParameterRange {
            minimum: -0.3,
            maximum: 0.3,
            neutral: 0.0,
        };
        assert_eq!(Format::Step(0.1).stepped(around_zero, 0.1, -1), 0.0);
        assert_eq!(Format::Step(0.1).stepped(around_zero, 0.02, 0), 0.0);
    }

    #[test]
    fn drags_are_relative_and_clamped() {
        let drag = |start, delta| dragged(Format::Stops, EXPOSURE_EV_RANGE, start, delta);
        assert!((drag(1.0, 0.1) - 2.0).abs() < 1e-5);
        assert_eq!(drag(1.0, 9.0), EXPOSURE_EV_RANGE.maximum);
        assert_eq!(drag(1.0, -9.0), EXPOSURE_EV_RANGE.minimum);
    }

    #[test]
    fn sizes_move_by_ratios() {
        let range = rohditor_engine::tools::BrushSlider::Size.range();
        assert_eq!(Format::Size.label(0.0085, range), "0.9");
        assert_eq!(Format::Size.parse("2.5 %", range), Some(0.025));
        assert!((Format::Size.stepped(range, 0.05, -1) - 0.049).abs() < 1e-6);
        let grow = |start| dragged(Format::Size, range, start, 0.1);
        assert!((grow(0.01) / 0.01 - grow(0.1) / 0.1).abs() < 1e-4);
        assert!((dragged(Format::Size, range, 0.1, 9.0) - range.maximum).abs() < 1e-6);
        assert!((fraction(Format::Size, range, range.minimum)).abs() < 1e-6);
    }

    #[test]
    fn temperature_moves_evenly_in_mireds() {
        let start = 5_000.0;
        let warm = dragged(Format::Kelvin, TEMPERATURE_RANGE, start, -0.1);
        let cool = dragged(Format::Kelvin, TEMPERATURE_RANGE, start, 0.1);
        assert!((1.0 / warm - 1.0 / start - (1.0 / start - 1.0 / cool)).abs() < 1e-7);
        assert!(start - warm < cool - start);
        let at = fraction(Format::Kelvin, TEMPERATURE_RANGE, cool);
        assert!((at - fraction(Format::Kelvin, TEMPERATURE_RANGE, start) - 0.1).abs() < 1e-4);
    }
}
