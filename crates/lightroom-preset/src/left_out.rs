//! What a preset sets that has no counterpart in Rohditor, or that belongs to one photo.

use crate::value::{Settings, Value};

/// One kind of setting that is not converted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LeftOut {
    /// Brightness, blacks, fill light and recovery of the process versions before 2012.
    OldToneSliders,
    /// A curve that goes down somewhere. Small dips are flattened, larger ones drop the curve.
    FallingCurve,
    PointColor,
    GradingBrightness,
    /// Where shadows end and highlights begin. How far they overlap (the blending slider) is not
    /// reported: we have no such slider either, but it changes little.
    GradingBalance,
    CameraCalibration,
    CameraProfile,
    /// A lookup table inside the profile, which often is most of a film look.
    StoredLook,
    Masks,
    WhiteBalance,
    Sharpening,
    NoiseReduction,
    LensCorrections,
    LensBlur,
    CropAndPerspective,
}

impl LeftOut {
    /// For a list in the middle of a sentence.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::OldToneSliders => "tone sliders from before 2012",
            Self::FallingCurve => "falling tone curve",
            Self::PointColor => "point color",
            Self::GradingBrightness => "color grading brightness",
            Self::GradingBalance => "color grading balance",
            Self::CameraCalibration => "camera calibration",
            Self::CameraProfile => "camera profile",
            Self::StoredLook => "stored look",
            Self::Masks => "masks",
            Self::WhiteBalance => "white balance",
            Self::Sharpening => "sharpening",
            Self::NoiseReduction => "noise reduction",
            Self::LensCorrections => "lens corrections",
            Self::LensBlur => "lens blur",
            Self::CropAndPerspective => "crop and perspective",
        }
    }
}

type Check = fn(&Settings) -> bool;

/// Whether the settings hold it, for every kind but [`LeftOut::FallingCurve`], which the
/// conversion of the curves finds.
const CHECKS: [(LeftOut, Check); 14] = [
    (LeftOut::OldToneSliders, old_tone_sliders),
    (LeftOut::PointColor, point_color),
    (LeftOut::GradingBrightness, grading_brightness),
    (LeftOut::GradingBalance, grading_balance),
    (LeftOut::CameraCalibration, camera_calibration),
    (LeftOut::CameraProfile, camera_profile),
    (LeftOut::StoredLook, stored_look),
    (LeftOut::Masks, masks),
    (LeftOut::WhiteBalance, white_balance),
    (LeftOut::Sharpening, sharpening),
    (LeftOut::NoiseReduction, noise_reduction),
    (LeftOut::LensCorrections, lens_corrections),
    (LeftOut::LensBlur, lens_blur),
    (LeftOut::CropAndPerspective, crop_and_perspective),
];

pub(crate) fn find(settings: &Settings) -> Vec<LeftOut> {
    (CHECKS.iter())
        .filter(|(_, holds)| holds(settings))
        .map(|(kind, _)| *kind)
        .collect()
}

/// Whether `key` holds a number that is not one of `starting`, the values Lightroom starts with.
fn moved(settings: &Settings, key: &str, starting: &[f32]) -> bool {
    settings
        .number(key)
        .is_some_and(|value| !starting.contains(&value))
}

fn old_tone_sliders(settings: &Settings) -> bool {
    moved(settings, "Brightness", &[0.0, 50.0])
        || moved(settings, "Shadows", &[0.0, 5.0])
        || settings.any_set(&["FillLight", "HighlightRecovery"])
}

fn point_color(settings: &Settings) -> bool {
    // An unused one is a row of -1.
    let used = |point: &Value| {
        (point.text()).is_some_and(|numbers| !numbers.trim_start().starts_with("-1"))
    };
    matches!(settings.get("PointColors"), Some(Value::List(points)) if points.iter().any(used))
}

fn grading_brightness(settings: &Settings) -> bool {
    settings.group_on("EnableSplitToning")
        && settings.any_set(&[
            "ColorGradeShadowLum",
            "ColorGradeMidtoneLum",
            "ColorGradeHighlightLum",
            "ColorGradeGlobalLum",
        ])
}

/// Without a tint the balance does nothing.
fn grading_balance(settings: &Settings) -> bool {
    settings.group_on("EnableSplitToning")
        && settings.any_set(&[
            "SplitToningShadowSaturation",
            "SplitToningHighlightSaturation",
            "ColorGradeShadowSat",
            "ColorGradeMidtoneSat",
            "ColorGradeHighlightSat",
        ])
        && settings.any_set(&["SplitToningBalance", "ColorGradeBalance"])
}

fn camera_calibration(settings: &Settings) -> bool {
    settings.group_on("EnableCalibration")
        && settings.any_set(&[
            "ShadowTint",
            "RedHue",
            "RedSaturation",
            "GreenHue",
            "GreenSaturation",
            "BlueHue",
            "BlueSaturation",
        ])
}

fn look(settings: &Settings) -> Option<Settings> {
    Some(Settings(settings.get("Look")?.table()?.clone()))
}

fn camera_profile(settings: &Settings) -> bool {
    // The profiles Lightroom starts with: "ACR 4.4" and the like are the old ones.
    let standard = |name: &str| {
        let known = [
            "",
            "Embedded",
            "Adobe Standard",
            "Adobe Color",
            "Adobe Monochrome",
        ];
        known.contains(&name) || name.starts_with("ACR ")
    };
    let look = look(settings);
    [
        settings.text("CameraProfile"),
        look.as_ref().and_then(|look| look.text("Name")),
    ]
    .into_iter()
    .flatten()
    .any(|name| !standard(name))
}

fn stored_look(settings: &Settings) -> bool {
    const TABLES: [&str; 2] = ["RGBTable", "LookTable"];
    let holds_table =
        |settings: &Settings| TABLES.iter().any(|table| settings.get(table).is_some());
    holds_table(settings)
        || look(settings).is_some_and(|look| {
            let parameters = look.get("Parameters").and_then(Value::table).cloned();
            holds_table(&look)
                || parameters.is_some_and(|parameters| holds_table(&Settings(parameters)))
        })
}

fn masks(settings: &Settings) -> bool {
    [
        "GradientBasedCorrections",
        "CircularGradientBasedCorrections",
        "PaintBasedCorrections",
        "MaskGroupBasedCorrections",
    ]
    .iter()
    .any(|key| {
        let empty = match settings.get(key) {
            None => true,
            Some(Value::Text(text)) => text.is_empty(),
            Some(Value::List(masks)) => masks.is_empty(),
            Some(Value::Table(mask)) => mask.is_empty(),
        };
        !empty && settings.group_on(&format!("Enable{key}"))
    })
}

fn white_balance(settings: &Settings) -> bool {
    settings.any_set(&[
        "Temperature",
        "Tint",
        "IncrementalTemperature",
        "IncrementalTint",
    ]) || (settings.text("WhiteBalance"))
        // "Custom" says that there are numbers.
        .is_some_and(|name| !["", "As Shot", "Custom"].contains(&name))
}

/// Lightroom's own starting values are left out silently: they are in most presets, and
/// Rohditor has starting values of its own.
fn sharpening(settings: &Settings) -> bool {
    settings.group_on("EnableDetail") && moved(settings, "Sharpness", &[0.0, 25.0, 40.0])
}

fn noise_reduction(settings: &Settings) -> bool {
    settings.group_on("EnableDetail")
        && (settings.any_set(&["LuminanceSmoothing"])
            || moved(settings, "ColorNoiseReduction", &[0.0, 25.0]))
}

fn lens_corrections(settings: &Settings) -> bool {
    settings.group_on("EnableLensCorrections")
        && settings.any_set(&[
            "LensProfileEnable",
            "AutoLateralCA",
            "ChromaticAberrationR",
            "ChromaticAberrationB",
            "Defringe",
            "DefringePurpleAmount",
            "DefringeGreenAmount",
            "LensManualDistortionAmount",
            "VignetteAmount",
        ])
}

fn lens_blur(settings: &Settings) -> bool {
    (settings.get("LensBlur").and_then(Value::table))
        .is_some_and(|blur| Settings(blur.clone()).switch("Active") == Some(true))
}

fn crop_and_perspective(settings: &Settings) -> bool {
    settings.switch("HasCrop") == Some(true)
        || settings.any_set(&[
            "PerspectiveUpright",
            "PerspectiveVertical",
            "PerspectiveHorizontal",
            "PerspectiveRotate",
            "PerspectiveAspect",
            "PerspectiveX",
            "PerspectiveY",
        ])
        || moved(settings, "PerspectiveScale", &[100.0])
}
