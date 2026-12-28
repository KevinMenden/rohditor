//! What the develop panel lists: its groups of sections and how their sliders look. Values and
//! defaults are up to [`Parameter`].

use rohditor_edit::{
    HSL_CHANNEL_COUNT, HighlightMethod, Parameter, ParameterRange, RecipeSection,
    RenderingProfileSelection,
};

use crate::assets::Icon;
use crate::panels::controls::Slider;
use crate::ui::slider::{Format, Ramp, TEMPERATURE_RAMP, TINT_RAMP};

/// A parameter shown as a slider.
#[derive(Debug, Clone, Copy)]
pub struct Adjustment {
    pub parameter: Parameter,
    pub label: &'static str,
    pub format: Format,
    pub ramp: Option<Ramp>,
}

pub struct Section {
    pub section: RecipeSection,
    pub adjustments: &'static [Adjustment],
}

/// A titled part of the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupId {
    Light,
    Color,
    Detail,
    Effects,
    CameraLens,
    /// The adjustments of plugins, which are not known here, so without a [`Group`].
    Plugins,
    /// About the photo and its versions rather than its look, so without a [`Group`].
    Photo,
}

impl GroupId {
    pub const ALL: [Self; 7] = [
        Self::Light,
        Self::Color,
        Self::Detail,
        Self::Effects,
        Self::CameraLens,
        Self::Plugins,
        Self::Photo,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Color => "Color",
            Self::Detail => "Detail",
            Self::Effects => "Effects",
            Self::CameraLens => "Camera & lens",
            Self::Plugins => "Plugins",
            Self::Photo => "Photo",
        }
    }

    /// Shown before the title.
    pub const fn icon(self) -> Icon {
        match self {
            Self::Light => Icon::Light,
            Self::Color => Icon::Color,
            Self::Detail => Icon::Detail,
            Self::Effects => Icon::Effects,
            Self::CameraLens => Icon::Lens,
            Self::Plugins => Icon::Tool,
            Self::Photo => Icon::Image,
        }
    }
}

/// The sections of the recipe below one title.
pub struct Group {
    pub id: GroupId,
    pub sections: &'static [Section],
}

impl Group {
    /// The section that has the group for itself. It goes without a title of its own.
    pub const fn only_section(&self) -> Option<&'static Section> {
        match self.sections {
            [section] => Some(section),
            _ => None,
        }
    }
}

impl Adjustment {
    const fn new(parameter: Parameter, label: &'static str, format: Format) -> Self {
        Self {
            parameter,
            label,
            format,
            ramp: None,
        }
    }

    const fn percent(parameter: Parameter, label: &'static str) -> Self {
        Self::new(parameter, label, Format::Percent)
    }

    const fn amount(parameter: Parameter, label: &'static str) -> Self {
        Self::new(parameter, label, Format::Amount)
    }

    const fn hue(parameter: Parameter, label: &'static str) -> Self {
        Self::new(parameter, label, Format::Degrees).ramp(Ramp::Hues)
    }

    const fn ramp(self, ramp: Ramp) -> Self {
        Self {
            ramp: Some(ramp),
            ..self
        }
    }

    pub const fn range(self) -> ParameterRange {
        self.parameter.range()
    }

    pub fn slider(self) -> Slider {
        Slider {
            label: self.label.into(),
            format: self.format,
            range: self.range(),
            ramp: self.ramp,
        }
    }
}

pub const GROUPS: [Group; 5] = [
    Group {
        id: GroupId::Light,
        sections: &[
            Section {
                section: RecipeSection::Tone,
                adjustments: &[
                    Adjustment::new(Parameter::Exposure, "Exposure", Format::Stops),
                    Adjustment::percent(Parameter::Contrast, "Contrast"),
                    Adjustment::percent(Parameter::Highlights, "Highlights"),
                    Adjustment::percent(Parameter::Shadows, "Shadows"),
                    Adjustment::percent(Parameter::Whites, "Whites"),
                    Adjustment::percent(Parameter::Blacks, "Blacks"),
                ],
            },
            Section {
                section: RecipeSection::ToneCurve,
                // The curve editor has its own controls.
                adjustments: &[],
            },
            Section {
                section: RecipeSection::Presence,
                adjustments: &[
                    Adjustment::percent(Parameter::Texture, "Texture"),
                    Adjustment::percent(Parameter::Clarity, "Clarity"),
                    Adjustment::percent(Parameter::Dehaze, "Dehaze"),
                ],
            },
        ],
    },
    Group {
        id: GroupId::Color,
        sections: &[
            Section {
                section: RecipeSection::WhiteBalance,
                adjustments: &[
                    Adjustment::new(Parameter::Temperature, "Temperature", Format::Kelvin)
                        .ramp(TEMPERATURE_RAMP),
                    Adjustment::percent(Parameter::Tint, "Tint").ramp(TINT_RAMP),
                ],
            },
            Section {
                section: RecipeSection::Saturation,
                adjustments: &[
                    Adjustment::percent(Parameter::Vibrance, "Vibrance"),
                    Adjustment::percent(Parameter::Saturation, "Saturation"),
                ],
            },
            Section {
                section: RecipeSection::ColorMixer,
                adjustments: &MIXER,
            },
            // In place of the two above in black and white mode.
            Section {
                section: RecipeSection::BlackAndWhite,
                adjustments: &BLACK_AND_WHITE_MIXER,
            },
            // Wheels.
            Section {
                section: RecipeSection::ColorGrading,
                adjustments: &[],
            },
            // A choice and its amount.
            Section {
                section: RecipeSection::Lut,
                adjustments: &[],
            },
        ],
    },
    Group {
        id: GroupId::Detail,
        sections: &[
            // A choice.
            Section {
                section: RecipeSection::Demosaic,
                adjustments: &[],
            },
            Section {
                section: RecipeSection::NoiseReduction,
                adjustments: &[
                    // Listed only while the neural demosaic develops the photo.
                    Adjustment::amount(Parameter::NeuralDenoise, "Neural denoise"),
                    Adjustment::amount(Parameter::ChromaNoiseReduction, "Color"),
                    Adjustment::amount(Parameter::LuminanceNoiseReduction, "Luminance"),
                    Adjustment::amount(Parameter::LuminanceDetail, "Luminance detail"),
                ],
            },
            Section {
                section: RecipeSection::CaptureSharpening,
                adjustments: &[
                    Adjustment::amount(Parameter::CaptureAmount, "Amount"),
                    Adjustment::new(Parameter::CaptureRadius, "Radius", Format::Pixels),
                    Adjustment::amount(Parameter::CaptureNoise, "Noise protection"),
                ],
            },
            Section {
                section: RecipeSection::FalseColor,
                adjustments: &[Adjustment::new(
                    Parameter::FalseColorSteps,
                    "Steps",
                    Format::Count,
                )],
            },
        ],
    },
    Group {
        id: GroupId::Effects,
        sections: &[Section {
            section: RecipeSection::Effects,
            adjustments: &[
                Adjustment::percent(Parameter::VignetteAmount, "Vignette"),
                Adjustment::amount(Parameter::VignetteMidpoint, "Midpoint"),
                Adjustment::percent(Parameter::VignetteRoundness, "Roundness"),
                Adjustment::amount(Parameter::VignetteFeather, "Feather"),
                Adjustment::amount(Parameter::VignetteHighlights, "Highlight protection"),
                Adjustment::amount(Parameter::GrainAmount, "Grain"),
                Adjustment::amount(Parameter::GrainSize, "Grain size"),
                Adjustment::amount(Parameter::GrainRoughness, "Grain roughness"),
            ],
        }],
    },
    Group {
        id: GroupId::CameraLens,
        sections: &[
            // Choices only.
            Section {
                section: RecipeSection::ColorProfile,
                adjustments: &[],
            },
            Section {
                section: RecipeSection::HighlightReconstruction,
                adjustments: &[
                    Adjustment::new(
                        Parameter::HighlightClipThreshold,
                        "Clip threshold",
                        Format::Factor,
                    ),
                    Adjustment::new(
                        Parameter::HighlightDetectionThreshold,
                        "Detection threshold",
                        Format::Factor,
                    ),
                ],
            },
            // A choice and switches.
            Section {
                section: RecipeSection::Optics,
                adjustments: &[],
            },
            Section {
                section: RecipeSection::Defringe,
                adjustments: &[
                    Adjustment::amount(Parameter::DefringePurpleAmount, "Purple"),
                    Adjustment::hue(Parameter::DefringePurpleHueStart, "Purple hue from"),
                    Adjustment::hue(Parameter::DefringePurpleHueEnd, "Purple hue to"),
                    Adjustment::amount(Parameter::DefringeGreenAmount, "Green"),
                    Adjustment::hue(Parameter::DefringeGreenHueStart, "Green hue from"),
                    Adjustment::hue(Parameter::DefringeGreenHueEnd, "Green hue to"),
                ],
            },
        ],
    },
];

pub fn sections() -> impl Iterator<Item = &'static Section> {
    GROUPS.iter().flat_map(|group| group.sections)
}

/// What a section does, where its title does not say it all.
pub const fn section_hint(section: RecipeSection) -> Option<&'static str> {
    match section {
        RecipeSection::Demosaic => Some(
            "How the sensor's color mosaic becomes full-color pixels in this photo. The app \
             default is chosen in the settings. Best judged at 1:1.",
        ),
        RecipeSection::NoiseReduction => Some(
            "Removes color noise, then luminance noise. More luminance detail keeps more fine \
             texture, and some grain. With the neural demosaic, less neural denoise puts part of \
             the noise it removed back as natural grain. Best judged at 1:1.",
        ),
        RecipeSection::CaptureSharpening => {
            Some("Recovers fine detail lost in the lens and the sensor. Best judged at 1:1.")
        }
        RecipeSection::FalseColor => Some(
            "Removes rainbow bands on fine patterns such as fabric. Each step can wash out more \
             of the tiny color details. Best judged at 1:1.",
        ),
        RecipeSection::Defringe => Some(
            "Takes the color out of fringes along high-contrast edges whose hue is in the range. \
             Best judged at 1:1.",
        ),
        RecipeSection::BlackAndWhite => {
            Some("How bright each color of the photo becomes. Tone the photo with color grading.")
        }
        RecipeSection::Lut => Some(
            "A look from a .cube file made for photos. A LUT for the log footage of a camera makes \
             them far too contrasty.",
        ),
        RecipeSection::Effects => Some(
            "A vignette and film grain that follow the crop. Negative vignette amounts darken \
             the edges; highlight protection spares bright areas from the darkening.",
        ),
        RecipeSection::Optics => {
            Some("Corrects what the lens does to the photo, as measured by the Lensfun project.")
        }
        _ => None,
    }
}

/// The group that lists the section, if the panel does.
pub fn group_of(section: RecipeSection) -> Option<GroupId> {
    let mut groups = GROUPS.iter();
    let lists = |group: &&Group| group.sections.iter().any(|one| one.section == section);
    groups.find(lists).map(|group| group.id)
}

/// How the panel lists this parameter.
pub fn adjustment(parameter: Parameter) -> Adjustment {
    sections()
        .flat_map(|section| section.adjustments)
        .copied()
        .find(|adjustment| adjustment.parameter == parameter)
        .expect("the parameter is listed")
}

/// The colors of the mixer, at their hues in degrees.
const MIXER_HUES: [i32; HSL_CHANNEL_COUNT] = [0, 30, 60, 120, 180, 240, 270, 300];

pub const MIXER_LABELS: [&str; HSL_CHANNEL_COUNT] = [
    "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
];

pub const MIXER_COLORS: [u32; HSL_CHANNEL_COUNT] = {
    let mut colors = [0; HSL_CHANNEL_COUNT];
    let mut channel = 0;
    while channel < HSL_CHANNEL_COUNT {
        colors[channel] = hsl(MIXER_HUES[channel], 65, 52);
        channel += 1;
    }
    colors
};

/// Names of the sliders of each color, which a search finds.
const MIXER_ROWS: [[&str; 3]; HSL_CHANNEL_COUNT] = [
    ["Red hue", "Red saturation", "Red luminance"],
    ["Orange hue", "Orange saturation", "Orange luminance"],
    ["Yellow hue", "Yellow saturation", "Yellow luminance"],
    ["Green hue", "Green saturation", "Green luminance"],
    ["Aqua hue", "Aqua saturation", "Aqua luminance"],
    ["Blue hue", "Blue saturation", "Blue luminance"],
    ["Purple hue", "Purple saturation", "Purple luminance"],
    ["Magenta hue", "Magenta saturation", "Magenta luminance"],
];

/// A full hue slider shifts a color by this many degrees.
const HUE_SHIFT: i32 = 45;

const MIXER: [Adjustment; HSL_CHANNEL_COUNT * 3] = {
    let mut rows = [Adjustment::percent(Parameter::HslHue(0), ""); HSL_CHANNEL_COUNT * 3];
    let mut channel = 0;
    while channel < HSL_CHANNEL_COUNT {
        let hue = MIXER_HUES[channel];
        let [hue_label, saturation_label, luminance_label] = MIXER_ROWS[channel];
        let color = MIXER_COLORS[channel];
        rows[channel * 3] =
            Adjustment::percent(Parameter::HslHue(channel), hue_label).ramp(Ramp::Through([
                hsl(hue - HUE_SHIFT, 65, 52),
                color,
                hsl(hue + HUE_SHIFT, 65, 52),
            ]));
        rows[channel * 3 + 1] =
            Adjustment::percent(Parameter::HslSaturation(channel), saturation_label).ramp(
                Ramp::Through([hsl(hue, 0, 52), hsl(hue, 40, 52), hsl(hue, 85, 52)]),
            );
        rows[channel * 3 + 2] =
            Adjustment::percent(Parameter::HslLuminance(channel), luminance_label)
                .ramp(luminance_ramp(channel));
        channel += 1;
    }
    rows
};

/// How bright each color becomes in black and white mode.
const BLACK_AND_WHITE_MIXER: [Adjustment; HSL_CHANNEL_COUNT] = {
    let mut rows = [Adjustment::percent(Parameter::BlackAndWhiteMix(0), ""); HSL_CHANNEL_COUNT];
    let mut channel = 0;
    while channel < HSL_CHANNEL_COUNT {
        rows[channel] =
            Adjustment::percent(Parameter::BlackAndWhiteMix(channel), MIXER_LABELS[channel])
                .ramp(luminance_ramp(channel));
        channel += 1;
    }
    rows
};

/// From dark to bright in one color of the mixer.
const fn luminance_ramp(channel: usize) -> Ramp {
    let hue = MIXER_HUES[channel];
    Ramp::Through([hsl(hue, 65, 18), MIXER_COLORS[channel], hsl(hue, 65, 82)])
}

/// A color of this hue in degrees, and saturation and lightness in percent, as `0xrrggbb`.
const fn hsl(hue: i32, saturation: i32, lightness: i32) -> u32 {
    let hue = hue.rem_euclid(360);
    // Scaled by 10000.
    let chroma = (100 - (2 * lightness - 100).abs()) * saturation;
    let middle = chroma * (60 - (hue % 120 - 60).abs()) / 60;
    let low = lightness * 100 - chroma / 2;
    let (red, green, blue) = match hue / 60 {
        0 => (chroma, middle, 0),
        1 => (middle, chroma, 0),
        2 => (0, chroma, middle),
        3 => (0, middle, chroma),
        4 => (middle, 0, chroma),
        _ => (chroma, 0, middle),
    };
    const fn level(value: i32) -> u32 {
        (value * 255 / 10_000) as u32
    }
    level(red + low) << 16 | level(green + low) << 8 | level(blue + low)
}

pub const RENDERINGS: [RenderingProfileSelection; 3] = [
    RenderingProfileSelection::MATCHED,
    RenderingProfileSelection::STANDARD,
    RenderingProfileSelection::NEUTRAL,
];

pub const fn rendering_label(rendering: RenderingProfileSelection) -> &'static str {
    match rendering {
        RenderingProfileSelection::RohditorMatched { .. } => "Matched",
        RenderingProfileSelection::RohditorStandard { .. } => "Standard",
        RenderingProfileSelection::RohditorNeutral => "Neutral",
    }
}

pub const HIGHLIGHT_METHODS: [HighlightMethod; 3] = [
    HighlightMethod::Off,
    HighlightMethod::Clip,
    HighlightMethod::Opposed,
];

pub const fn method_label(method: HighlightMethod) -> &'static str {
    match method {
        HighlightMethod::Off => "Off",
        HighlightMethod::Clip => "Clip",
        HighlightMethod::Opposed => "Reconstruct",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixer_colors_follow_their_hues() {
        assert_eq!(hsl(0, 100, 50), 0xff0000);
        assert_eq!(hsl(60, 100, 50), 0xffff00);
        assert_eq!(hsl(-120, 100, 50), 0x0000ff);
        assert_eq!(hsl(200, 0, 50), 0x7f7f7f);
        let centers =
            rohditor_core::HSL_CHANNEL_CENTERS.map(|turns| (turns * 360.0).round() as i32);
        assert_eq!(MIXER_HUES, centers);
        let shift = rohditor_core::HSL_HUE_SHIFT_PER_FULL_VALUE * 360.0;
        assert_eq!(HUE_SHIFT as f32, shift);
    }

    #[test]
    fn sliders_are_listed_once_and_in_their_section() {
        let mut seen = std::collections::HashSet::new();
        for section in sections() {
            for adjustment in section.adjustments {
                assert_eq!(adjustment.parameter.section(), section.section);
                assert!(seen.insert(adjustment.parameter), "{adjustment:?}");
            }
        }
    }
}
