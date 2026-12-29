//! Recipe sections: the unit in which edits are reset, copied and blended.
//!
//! A section is a group of recipe fields that is edited together (the Tone
//! sliders, the HSL mixer, the lens profile, ...). Resetting a section,
//! pasting settings onto another photo and applying a preset at some strength
//! all work on sections, so the mapping from section to fields lives here, in
//! one toolkit-free place, rather than in each frontend.
//!
//! Every recipe field except `schema_version` belongs to exactly one section;
//! a test fails when a field is added without being assigned.

mod average;
mod blend;
mod changes;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use average::average_sections;
pub use blend::{blend_sections, copy_sections};
pub use changes::changed_sections;

use crate::EditRecipe;

/// One group of recipe fields. See the module documentation. The serialized
/// names are stable: presets store them in files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeSection {
    /// Exposure, contrast, highlights, shadows, whites and blacks.
    Tone,
    /// The luminance tone curve and the red, green and blue curves.
    ToneCurve,
    /// Texture, clarity and dehaze.
    Presence,
    WhiteBalance,
    /// Saturation and vibrance.
    Saturation,
    /// The HSL mixer.
    ColorMixer,
    /// The black and white switch and its mixer.
    BlackAndWhite,
    ColorGrading,
    /// The 3D LUT and its amount.
    Lut,
    /// The camera color profile and the base rendering choice. The fitted
    /// look of that rendering is [`Self::CameraLook`].
    ColorProfile,
    /// The per-photo fitted tone and color of the Matched rendering. Derived
    /// from the photo's embedded JPEG, so it is only meaningful for that photo.
    CameraLook,
    HighlightReconstruction,
    /// The demosaic method.
    Demosaic,
    NoiseReduction,
    CaptureSharpening,
    FalseColor,
    Defringe,
    /// The spot heal and clone spots.
    Retouch,
    /// Post-crop vignette and grain.
    Effects,
    /// Lens profile and the corrections it drives.
    Optics,
    /// Crop and orientation override.
    Geometry,
    /// All mask layers with their adjustments.
    LocalMasks,
    /// The plugin adjustments, their order and their values.
    Plugins,
}

impl RecipeSection {
    /// Every section, in the order the Edit panel lists them.
    pub const ALL: [Self; 23] = [
        Self::Tone,
        Self::ToneCurve,
        Self::Presence,
        Self::WhiteBalance,
        Self::Saturation,
        Self::ColorMixer,
        Self::BlackAndWhite,
        Self::ColorGrading,
        Self::Lut,
        Self::ColorProfile,
        Self::CameraLook,
        Self::HighlightReconstruction,
        Self::Demosaic,
        Self::NoiseReduction,
        Self::CaptureSharpening,
        Self::FalseColor,
        Self::Defringe,
        Self::Retouch,
        Self::Effects,
        Self::Optics,
        Self::Geometry,
        Self::LocalMasks,
        Self::Plugins,
    ];

    /// The section's name for a person, as shown in lists of sections.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tone => "Tone",
            Self::ToneCurve => "Tone curve",
            Self::Presence => "Presence",
            Self::Effects => "Effects",
            Self::WhiteBalance => "White balance",
            Self::Saturation => "Saturation & vibrance",
            Self::ColorMixer => "Color mixer",
            Self::BlackAndWhite => "Black & white",
            Self::ColorGrading => "Color grading",
            Self::Lut => "LUT",
            Self::ColorProfile => "Color profile",
            Self::CameraLook => "Camera look",
            Self::HighlightReconstruction => "Highlight reconstruction",
            Self::Demosaic => "Demosaic",
            Self::NoiseReduction => "Noise reduction",
            Self::CaptureSharpening => "Capture sharpening",
            Self::FalseColor => "Moiré & false color",
            Self::Defringe => "Defringe",
            Self::Retouch => "Retouch",
            Self::Optics => "Lens corrections",
            Self::Geometry => "Crop & orientation",
            Self::LocalMasks => "Masks",
            Self::Plugins => "Plugins",
        }
    }

    /// Whether the section describes one photo (its light, camera, lens or
    /// framing) rather than a taste. Copying these between photos is usually
    /// wrong, so copy/paste UIs should leave them off by default.
    #[must_use]
    pub const fn is_photo_specific(self) -> bool {
        matches!(
            self,
            Self::WhiteBalance
                | Self::ColorProfile
                | Self::CameraLook
                | Self::Optics
                | Self::Geometry
                | Self::LocalMasks
                | Self::Retouch
        )
    }

    /// Whether the section has an effect in `recipe`: black and white mode takes the place of
    /// saturation, vibrance and the color mixer, and its own mixer needs the mode.
    #[must_use]
    pub const fn has_effect(self, recipe: &EditRecipe) -> bool {
        let black_and_white = recipe.color.black_and_white.enabled;
        match self {
            Self::BlackAndWhite => black_and_white,
            Self::Saturation | Self::ColorMixer => !black_and_white,
            _ => true,
        }
    }
}
