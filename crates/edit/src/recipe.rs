//! Top-level non-destructive edit recipe, schema migration and validation.

use rohditor_image::Orientation;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

use crate::plugin_edit::validate_plugin_edits;
use crate::raw::legacy_raw_adjustments;
use crate::{
    CaptureSharpening, ColorAdjustments, Defringe, DemosaicMethod, EDIT_RECIPE_SCHEMA_VERSION,
    EditError, EffectsAdjustments, FalseColorSuppression, GeometryAdjustments, LightAdjustments,
    LocalAdjustments, LutLook, NoiseReduction, OpticsAdjustments, PluginEdit, PresenceAdjustments,
    RawAdjustments, RenderingAdjustments, RetouchAdjustments, WhiteBalance,
};

/// First schema version (flat top-level fields, before grouped sections).
const SCHEMA_V1_LEGACY: u32 = 1;
/// First schema version that stored RAW highlight settings.
const SCHEMA_RAW_HIGHLIGHTS: u32 = 4;
/// First schema version that stored optics settings.
const SCHEMA_OPTICS: u32 = 7;
/// First schema version with the Standard rendering default; Temperature/Tint
/// in schema 9 used relative white-balance semantics and cannot migrate without
/// the source RAW.
const SCHEMA_RELATIVE_WB: u32 = 9;
/// Schemas 10..EDIT_RECIPE_SCHEMA_VERSION load as they are, with fields added
/// since at their defaults. Up to 19 the tone curve was four offsets, and those
/// curves are dropped to the identity; up to 20 mask layers had no texture,
/// clarity or dehaze; up to 21 there were no effects; up to 22 there was no
/// straighten angle; up to 23 there was no keystone correction; up to 24 there
/// were no plugin adjustments; up to 25 there were no retouch spots; up to 26
/// the lens profile could not be the embedded one; up to 27
/// Matched had a chroma fit, which is ignored; up to 29 there was no black and
/// white mode; up to 30 there was no LUT; up to 31 the end points of the curves
/// were fixed at (0, 0) and (1, 1); up to 32 there was no demosaic method; up to 33
/// it could not name a neural model.
const SCHEMA_CURRENT_LAYOUT: u32 = 10;
/// First schema version with the current process versions of Standard (3) and Matched (2).
const SCHEMA_RENDERING_PROCESS: u32 = 29;

/// Serializable, non-destructive global edits.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EditRecipe {
    pub schema_version: u32,
    #[serde(default)]
    pub raw: RawAdjustments,
    /// `None` follows the app's default method.
    #[serde(default)]
    pub demosaic: Option<DemosaicMethod>,
    #[serde(default)]
    pub optics: OpticsAdjustments,
    pub rendering: RenderingAdjustments,
    pub false_color: FalseColorSuppression,
    pub noise_reduction: NoiseReduction,
    pub capture_sharpening: CaptureSharpening,
    /// Applied after optics (see the spatial stage), not in the detail stage.
    pub defringe: Defringe,
    /// Spot heal and clone: after the spatial stage, before every adjustment.
    #[serde(default)]
    pub retouch: RetouchAdjustments,
    pub light: LightAdjustments,
    pub color: ColorAdjustments,
    /// A 3D LUT, the last of the per-pixel adjustments.
    #[serde(default)]
    pub lut: Option<LutLook>,
    /// Texture, clarity and dehaze: spatial, applied after every other adjustment.
    #[serde(default)]
    pub presence: PresenceAdjustments,
    /// Post-crop vignette and grain: in output coordinates, after every other adjustment.
    #[serde(default)]
    pub effects: EffectsAdjustments,
    pub geometry: GeometryAdjustments,
    /// Mask layers applied on top of the global adjustments.
    #[serde(default)]
    pub local: LocalAdjustments,
    /// Plugin adjustments in execution order. Entries whose plugin is missing
    /// or has another version are kept as they are.
    #[serde(default)]
    pub plugins: Vec<PluginEdit>,
}

impl Default for EditRecipe {
    fn default() -> Self {
        Self {
            schema_version: EDIT_RECIPE_SCHEMA_VERSION,
            raw: RawAdjustments::default(),
            demosaic: None,
            optics: OpticsAdjustments::default(),
            rendering: RenderingAdjustments::default(),
            false_color: FalseColorSuppression::default(),
            noise_reduction: NoiseReduction::default(),
            capture_sharpening: CaptureSharpening::default(),
            defringe: Defringe::default(),
            retouch: RetouchAdjustments::default(),
            light: LightAdjustments::default(),
            color: ColorAdjustments::default(),
            lut: None,
            presence: PresenceAdjustments::default(),
            effects: EffectsAdjustments::default(),
            geometry: GeometryAdjustments::default(),
            local: LocalAdjustments::default(),
            plugins: Vec::new(),
        }
    }
}

impl EditRecipe {
    pub fn validate(&self) -> Result<(), EditError> {
        if self.schema_version != EDIT_RECIPE_SCHEMA_VERSION {
            return Err(EditError {
                field: "schema_version",
                reason: format!(
                    "version {} is not supported; expected {}",
                    self.schema_version, EDIT_RECIPE_SCHEMA_VERSION
                ),
            });
        }
        self.raw.validate()?;
        if let Some(demosaic) = &self.demosaic {
            demosaic.validate()?;
        }
        self.optics.validate()?;
        self.rendering.validate()?;
        self.false_color.validate()?;
        self.noise_reduction.validate()?;
        self.capture_sharpening.validate()?;
        self.defringe.validate()?;
        self.retouch.validate()?;
        self.light.validate()?;
        self.color.validate()?;
        if let Some(lut) = &self.lut {
            lut.validate()?;
        }
        self.presence.validate()?;
        self.effects.validate()?;
        self.geometry.validate()?;
        self.local.validate()?;
        validate_plugin_edits(&self.plugins)
    }

    /// Which of texture, clarity and dehaze, in this order, the global sliders or an active mask
    /// layer set.
    #[must_use]
    pub fn presence_sliders_set(&self) -> [bool; 3] {
        let layers = self.local.layers.iter().filter(|layer| layer.is_active());
        layers
            .map(|layer| layer.settings.presence)
            .chain([self.presence])
            .map(|presence| presence.sliders_set())
            .fold([false; 3], |set, more| {
                std::array::from_fn(|slider| set[slider] || more[slider])
            })
    }
}

#[derive(Deserialize)]
struct RecipeFields {
    schema_version: u32,
    #[serde(default)]
    raw: RawAdjustments,
    #[serde(default)]
    demosaic: Option<DemosaicMethod>,
    #[serde(default)]
    optics: OpticsAdjustments,
    #[serde(default)]
    rendering: Option<RenderingAdjustments>,
    #[serde(default)]
    false_color: FalseColorSuppression,
    #[serde(default)]
    noise_reduction: NoiseReduction,
    #[serde(default)]
    capture_sharpening: CaptureSharpening,
    #[serde(default)]
    defringe: Defringe,
    #[serde(default)]
    retouch: RetouchAdjustments,
    #[serde(default)]
    light: LightAdjustments,
    #[serde(default)]
    color: ColorAdjustments,
    #[serde(default)]
    lut: Option<LutLook>,
    #[serde(default)]
    presence: PresenceAdjustments,
    #[serde(default)]
    effects: EffectsAdjustments,
    #[serde(default)]
    geometry: GeometryAdjustments,
    #[serde(default)]
    local: LocalAdjustments,
    #[serde(default)]
    plugins: Vec<PluginEdit>,
    // v1 fields are accepted only to migrate old sidecars/recipes.
    #[serde(default, alias = "white_balance")]
    legacy_white_balance: Option<WhiteBalance>,
    #[serde(default, alias = "exposure_ev")]
    legacy_exposure_ev: Option<f32>,
    #[serde(default, alias = "contrast")]
    legacy_contrast: Option<f32>,
    #[serde(default, alias = "saturation")]
    legacy_saturation: Option<f32>,
    #[serde(default, alias = "orientation_override")]
    legacy_orientation_override: Option<Orientation>,
}

struct LegacyFields {
    white_balance: Option<WhiteBalance>,
    exposure_ev: Option<f32>,
    contrast: Option<f32>,
    saturation: Option<f32>,
    orientation_override: Option<Orientation>,
}

/// Supported older schemas (`1..EDIT_RECIPE_SCHEMA_VERSION`) bump to the
/// current version; version `0` and unknown future versions keep their number
/// so [`EditRecipe::validate`] rejects them with a clear message.
const fn migrated_schema_version(from: u32) -> u32 {
    if from >= SCHEMA_V1_LEGACY && from < EDIT_RECIPE_SCHEMA_VERSION {
        EDIT_RECIPE_SCHEMA_VERSION
    } else {
        from
    }
}

/// Apply schema-version resets in version order to a recipe built from wire
/// fields as if it were current.
fn migrate(recipe: &mut EditRecipe, from: u32, legacy: LegacyFields) -> Result<(), &'static str> {
    if !(SCHEMA_V1_LEGACY..EDIT_RECIPE_SCHEMA_VERSION).contains(&from) {
        return Ok(());
    }
    if from == SCHEMA_V1_LEGACY {
        recipe.light.exposure_ev = legacy.exposure_ev.unwrap_or(recipe.light.exposure_ev);
        recipe.light.contrast = legacy.contrast.unwrap_or(recipe.light.contrast);
        recipe.color.white_balance = legacy.white_balance.unwrap_or(recipe.color.white_balance);
        recipe.color.saturation = legacy.saturation.unwrap_or(recipe.color.saturation);
        recipe.geometry = GeometryAdjustments {
            orientation_override: legacy.orientation_override,
            ..GeometryAdjustments::default()
        };
    }
    if from < SCHEMA_RAW_HIGHLIGHTS {
        recipe.raw = legacy_raw_adjustments();
    }
    if from < SCHEMA_OPTICS {
        recipe.optics = OpticsAdjustments::default();
    }
    if from < SCHEMA_RELATIVE_WB {
        recipe.rendering = RenderingAdjustments::NEUTRAL;
    }
    if from == SCHEMA_RELATIVE_WB
        && matches!(
            recipe.color.white_balance,
            WhiteBalance::TemperatureTint { .. }
        )
    {
        return Err(
            "schema 9 Temperature/Tint values used relative white-balance semantics and cannot be migrated without the source RAW",
        );
    }
    if from < SCHEMA_CURRENT_LAYOUT {
        recipe.false_color = FalseColorSuppression::default();
        recipe.noise_reduction = NoiseReduction::default();
        recipe.capture_sharpening = CaptureSharpening::default();
        recipe.defringe = Defringe::default();
        recipe.retouch = RetouchAdjustments::default();
        recipe.presence = PresenceAdjustments::default();
        recipe.effects = EffectsAdjustments::default();
        recipe.local = LocalAdjustments::default();
    }
    if from < SCHEMA_RENDERING_PROCESS {
        recipe.rendering.profile = recipe.rendering.profile.with_current_process_version();
    }
    Ok(())
}

impl<'de> Deserialize<'de> for EditRecipe {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let fields = RecipeFields::deserialize(deserializer)?;
        let from = fields.schema_version;
        let legacy = LegacyFields {
            white_balance: fields.legacy_white_balance,
            exposure_ev: fields.legacy_exposure_ev,
            contrast: fields.legacy_contrast,
            saturation: fields.legacy_saturation,
            orientation_override: fields.legacy_orientation_override,
        };
        let mut recipe = Self {
            schema_version: migrated_schema_version(from),
            raw: fields.raw,
            demosaic: fields.demosaic,
            optics: fields.optics,
            rendering: fields.rendering.unwrap_or_default(),
            false_color: fields.false_color,
            noise_reduction: fields.noise_reduction,
            capture_sharpening: fields.capture_sharpening,
            defringe: fields.defringe,
            retouch: fields.retouch,
            light: fields.light,
            color: fields.color,
            lut: fields.lut,
            presence: fields.presence,
            effects: fields.effects,
            geometry: fields.geometry,
            local: fields.local,
            plugins: fields.plugins,
        };
        migrate(&mut recipe, from, legacy).map_err(D::Error::custom)?;
        recipe.validate().map_err(D::Error::custom)?;
        Ok(recipe)
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        CameraProfileSelection, ColorGradingAdjustments, EDIT_RECIPE_SCHEMA_VERSION, EditRecipe,
        HIGHLIGHT_THRESHOLD_RANGE, HSL_CHANNEL_COUNT, HighlightMethod, HslAdjustments,
        HslChannelAdjustments, LensProfileSelection, LightAdjustments, NormalizedCropRect,
        ROHDITOR_STANDARD_PROCESS_VERSION, RenderingAdjustments, RenderingProfileSelection,
        TEMPERATURE_RANGE, TINT_RANGE, ToneCurve, ToneSliders, WhiteBalance,
    };

    #[test]
    fn default_recipe_uses_standard_with_neutral_visible_controls() {
        let recipe = EditRecipe::default();
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(
            recipe.rendering.profile,
            RenderingProfileSelection::RohditorStandard {
                process_version: ROHDITOR_STANDARD_PROCESS_VERSION,
            }
        );
        assert_eq!(
            recipe.color.white_balance,
            WhiteBalance::TemperatureTint {
                temperature: TEMPERATURE_RANGE.neutral,
                tint: TINT_RANGE.neutral,
            }
        );
        assert_eq!(recipe.light.exposure_ev, 0.0);
        assert_eq!(recipe.light.contrast, 0.0);
        assert_eq!(recipe.color.saturation, 1.0);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(
            recipe.raw.highlights.clip.threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
        assert_eq!(
            recipe.raw.highlights.opposed.detection_threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
        assert!(recipe.validate().is_ok());
    }

    #[test]
    fn deserialization_rejects_unknown_schema_versions() {
        let json = format!(
            r#"{{
            "schema_version": {},
            "light": {{}},
            "color": {{}},
            "geometry": {{}}
        }}"#,
            EDIT_RECIPE_SCHEMA_VERSION + 1
        );
        assert!(serde_json::from_str::<EditRecipe>(&json).is_err());
    }

    #[test]
    fn rendering_profiles_round_trip_and_unknown_process_versions_are_rejected() {
        for profile in [
            RenderingProfileSelection::RohditorNeutral,
            RenderingProfileSelection::RohditorStandard {
                process_version: ROHDITOR_STANDARD_PROCESS_VERSION,
            },
            RenderingProfileSelection::MATCHED,
        ] {
            let mut recipe = EditRecipe::default();
            recipe.rendering.profile = profile;
            let json = serde_json::to_string(&recipe).expect("serialize rendering profile");
            match profile {
                RenderingProfileSelection::RohditorNeutral => {
                    assert!(json.contains(r#""profile":"rohditor_neutral""#));
                }
                RenderingProfileSelection::RohditorStandard { process_version } => {
                    assert!(json.contains(r#""profile":"rohditor_standard""#));
                    assert!(json.contains(&format!(r#""process_version":{process_version}"#)));
                }
                RenderingProfileSelection::RohditorMatched { process_version } => {
                    assert!(json.contains(r#""profile":"rohditor_matched""#));
                    assert!(json.contains(&format!(r#""process_version":{process_version}"#)));
                }
            }
            let round_trip =
                serde_json::from_str::<EditRecipe>(&json).expect("deserialize rendering profile");
            assert_eq!(round_trip.rendering.profile, profile);
        }

        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::RohditorStandard {
            process_version: ROHDITOR_STANDARD_PROCESS_VERSION + 1,
        };
        let error = recipe
            .validate()
            .expect_err("future process version must fail");
        assert_eq!(error.field, "rendering.profile.process_version");
    }

    #[test]
    fn camera_tone_round_trips_and_is_validated_with_the_recipe() {
        let mut recipe = EditRecipe::default();
        recipe.rendering.profile = RenderingProfileSelection::MATCHED;
        recipe.rendering.camera_tone = Some(crate::CameraTone {
            knots: vec![[0.0, 0.0], [0.3, 0.45], [1.0, 1.0]],
        });
        let json = serde_json::to_string(&recipe).expect("serialize camera tone");
        let round_trip = serde_json::from_str::<EditRecipe>(&json).expect("deserialize");
        assert_eq!(round_trip.rendering, recipe.rendering);

        // Recipes without a fitted tone omit the field entirely.
        let plain = serde_json::to_string(&EditRecipe::default()).expect("serialize default");
        assert!(!plain.contains("camera_tone"));

        recipe.rendering.camera_tone = Some(crate::CameraTone {
            knots: vec![[0.0, 0.0], [0.6, 0.4], [0.5, 0.5], [1.0, 1.0]],
        });
        let error = recipe.validate().expect_err("unordered knots are invalid");
        assert_eq!(error.field, "rendering.camera_tone.knots");
    }

    #[test]
    fn schema_27_rendering_profiles_move_to_the_current_process_version() {
        for (profile, expected) in [
            ("rohditor_standard", RenderingProfileSelection::STANDARD),
            ("rohditor_matched", RenderingProfileSelection::MATCHED),
        ] {
            // A stored chroma fit from then is ignored.
            let json = format!(
                r#"{{
                    "schema_version": 27,
                    "rendering": {{
                        "profile": {{"profile": "{profile}", "process_version": 1}},
                        "camera_chroma": {{"gains": [1, 1, 1, 1, 1, 1, 1, 1, 1]}}
                    }},
                    "light": {{}},
                    "color": {{}},
                    "geometry": {{}}
                }}"#
            );
            let recipe = serde_json::from_str::<EditRecipe>(&json).expect("schema 27 loads");
            assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
            assert_eq!(recipe.rendering.profile, expected);
        }
    }

    #[test]
    fn current_missing_rendering_defaults_to_standard_and_old_versions_migrate_to_neutral() {
        let current = r#"{
            "schema_version": 10,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let current = serde_json::from_str::<EditRecipe>(current).expect("current default fields");
        assert_eq!(
            current.rendering.profile,
            RenderingProfileSelection::STANDARD
        );

        for schema_version in 1..=8 {
            let json = if schema_version == 1 {
                format!(r#"{{"schema_version":{schema_version}}}"#)
            } else {
                format!(
                    r#"{{"schema_version":{schema_version},"light":{{}},"color":{{}},"geometry":{{}}}}"#
                )
            };
            let migrated = serde_json::from_str::<EditRecipe>(&json)
                .unwrap_or_else(|error| panic!("schema {schema_version} should migrate: {error}"));
            assert_eq!(
                migrated.rendering,
                RenderingAdjustments::NEUTRAL,
                "schema {schema_version}"
            );
        }

        let v9_as_shot = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": { "mode": "as_shot" } },
            "geometry": {}
        }"#;
        let migrated = serde_json::from_str::<EditRecipe>(v9_as_shot)
            .expect("schema 9 As Shot should migrate");
        assert_eq!(migrated.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(migrated.color.white_balance, WhiteBalance::AsShot);

        let v9_manual = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": {
                "mode": "manual_multipliers", "red": 1.1, "green": 0.9, "blue": 1.2
            } },
            "geometry": {}
        }"#;
        let migrated = serde_json::from_str::<EditRecipe>(v9_manual)
            .expect("schema 9 manual white balance should migrate");
        assert_eq!(
            migrated.color.white_balance,
            WhiteBalance::ManualMultipliers {
                red: 1.1,
                green: 0.9,
                blue: 1.2,
            }
        );

        let v9_temperature_tint = r#"{
            "schema_version": 9,
            "light": {},
            "color": { "white_balance": {
                "mode": "temperature_tint", "temperature": 6500.0, "tint": 0.0
            } },
            "geometry": {}
        }"#;
        assert!(serde_json::from_str::<EditRecipe>(v9_temperature_tint).is_err());
    }

    #[test]
    fn camera_profile_selection_round_trips_without_a_path() {
        let json = serde_json::to_string(&EditRecipe::default()).expect("serialize recipe");
        assert!(json.contains("\"camera_profile\""));
        let recipe: EditRecipe = serde_json::from_str(&json).expect("deserialize recipe");
        assert_eq!(
            recipe.color.camera_profile,
            CameraProfileSelection::Automatic
        );
    }

    #[test]
    fn missing_highlight_fields_receive_the_current_defaults() {
        let json = r#"{
            "schema_version": 10,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("current default fields");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.color.white_balance, WhiteBalance::default());
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn version_seven_recipe_migrates_with_an_automatic_camera_profile() {
        let json = r#"{
            "schema_version": 7,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v7 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(
            recipe.color.camera_profile,
            CameraProfileSelection::Automatic
        );
    }

    #[test]
    fn deserialization_rejects_unknown_highlight_methods() {
        let json = r#"{
            "schema_version": 4,
            "raw": { "highlights": { "method": "guided_laplacian", "threshold": 1.0 } },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        assert!(serde_json::from_str::<EditRecipe>(json).is_err());
    }

    #[test]
    fn legacy_recipe_is_migrated_into_current_groups() {
        let json = r#"{
            "schema_version": 1,
            "white_balance": { "mode": "as_shot" },
            "exposure_ev": 1.0,
            "contrast": -0.25,
            "saturation": 1.25,
            "orientation_override": null
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v1 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.light.exposure_ev, 1.0);
        assert_eq!(recipe.color.saturation, 1.25);
    }

    #[test]
    fn version_two_recipe_migrates_with_a_neutral_crop() {
        let json = r#"{
            "schema_version": 2,
            "light": {},
            "color": {},
            "geometry": { "orientation_override": null }
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v2 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.geometry.crop, None);
    }

    #[test]
    fn version_three_recipe_migrates_with_highlight_clipping_off() {
        let json = r#"{
            "schema_version": 3,
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v3 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Off);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn crop_round_trips_and_is_validated() {
        let mut recipe = EditRecipe::default();
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.8,
        });
        let round_trip = serde_json::from_str::<EditRecipe>(
            &serde_json::to_string(&recipe).expect("serialize recipe"),
        )
        .expect("deserialize recipe");
        assert_eq!(round_trip, recipe);
        recipe.geometry.crop = Some(NormalizedCropRect {
            left: 1.0,
            top: 0.0,
            right: 0.5,
            bottom: 1.0,
        });
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn recipe_ranges_reject_non_finite_and_out_of_range_values() {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = f32::NAN;
        assert!(recipe.validate().is_err());
        recipe.light.exposure_ev = 0.0;
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 0.1,
            green: 1.0,
            blue: 1.0,
        };
        assert!(recipe.validate().is_err());

        recipe.color.white_balance = WhiteBalance::AsShot;
        recipe.raw.highlights.clip.threshold = f32::INFINITY;
        assert!(recipe.validate().is_err());
        recipe.raw.highlights.clip.threshold = 2.0;
        assert!(recipe.validate().is_err());

        recipe.raw.highlights.clip.threshold = 1.0;
        recipe.raw.highlights.opposed.detection_threshold = 2.0;
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn version_four_clip_threshold_migrates_without_loss() {
        let json = r#"{
            "schema_version": 4,
            "raw": { "highlights": { "method": "clip", "threshold": 1.23 } },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v4 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.23);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn version_five_recipe_migrates_local_ratios_to_opposed() {
        let json = r#"{
            "schema_version": 5,
            "raw": {
                "highlights": {
                    "method": "local_ratios",
                    "local_ratios": { "detection_threshold": 0.74 }
                }
            },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v5 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.74);
    }

    /// Highlights object of a schema-18 recipe serialized at base `069d827`
    /// (LocalRatios active at 0.72), pinned verbatim for the schema-19
    /// migration (issue #67).
    const SCHEMA_18_LR_DEFAULT_HIGHLIGHTS: &str = r#"{"method":"local_ratios","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":0.72},"opposed":{"detection_threshold":1.0}}"#;

    /// Same base fixture with a dormant edited Opposed threshold (0.83).
    const SCHEMA_18_LR_BOTH_HIGHLIGHTS: &str = r#"{"method":"local_ratios","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":0.72},"opposed":{"detection_threshold":0.83}}"#;

    fn parse_with_highlights(
        schema_version: u32,
        highlights: &str,
    ) -> Result<EditRecipe, serde_json::Error> {
        serde_json::from_str(&format!(
            r#"{{"schema_version":{schema_version},"raw":{{"highlights":{highlights}}}}}"#
        ))
    }

    #[test]
    fn schema_eighteen_local_ratios_recipe_migrates_to_opposed() {
        let recipe = parse_with_highlights(18, SCHEMA_18_LR_DEFAULT_HIGHLIGHTS)
            .expect("schema-18 LocalRatios recipe must keep loading");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.72);
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.0);
        // Re-serialization drops the removed token and round-trips stable.
        let json = serde_json::to_string(&recipe).expect("serialize migrated recipe");
        assert!(
            !json.contains("local_ratios"),
            "migrated recipe must not contain the removed token: {json}"
        );
        let round_trip = serde_json::from_str::<EditRecipe>(&json).expect("round-trip");
        assert_eq!(round_trip, recipe);
    }

    #[test]
    fn active_local_ratios_threshold_wins_over_dormant_opposed() {
        // The active LocalRatios threshold carries into Opposed even when an
        // Opposed block exists: the stored LocalRatios value was the user's
        // active slider, so a dormant Opposed value for such a recipe never
        // took effect and is replaced — the lr-both base fixture pins 0.72.
        let recipe =
            parse_with_highlights(18, SCHEMA_18_LR_BOTH_HIGHLIGHTS).expect("lr-both fixture");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.72);
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","local_ratios":{"detection_threshold":0.9},"opposed":{"detection_threshold":0.7}}"#,
        )
        .expect("adversarial lr-both");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.9);
    }

    #[test]
    fn default_local_ratios_threshold_still_wins_over_edited_opposed() {
        // The default-clobber sub-case, pinned both directions: an untouched
        // LocalRatios slider (default 1.0) still carries into Opposed and
        // replaces a dormant edited Opposed value, because only the active
        // slider was ever in effect.
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","local_ratios":{"detection_threshold":1.0},"opposed":{"detection_threshold":0.7}}"#,
        )
        .expect("lr default + edited opposed");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn schema_eighteen_clip_control_is_unaffected_by_the_migration() {
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"clip","clip":{"threshold":1.0},"local_ratios":{"detection_threshold":1.0},"opposed":{"detection_threshold":1.0}}"#,
        )
        .expect("clip control");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Clip);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 1.0);
    }

    #[test]
    fn local_ratios_without_subobject_defaults_to_neutral() {
        let recipe = parse_with_highlights(18, r#"{"method":"local_ratios"}"#).expect("bare lr");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(
            recipe.raw.highlights.opposed.detection_threshold,
            HIGHLIGHT_THRESHOLD_RANGE.neutral
        );
    }

    #[test]
    fn missing_local_ratios_block_falls_back_to_the_opposed_threshold() {
        // The removed method's sidecar block is optional on read, so the
        // migration silently keeps what the Opposed block records. Without
        // either block the neutral default applies — that bare case is
        // pinned by `local_ratios_without_subobject_defaults_to_neutral`.
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"local_ratios","opposed":{"detection_threshold":0.75}}"#,
        )
        .expect("lr method without its block");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.75);
    }

    #[test]
    fn highlights_without_method_load_the_default() {
        // The default of the wire `method` must match the typed default.
        let recipe = parse_with_highlights(18, "{}").expect("empty highlights");
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
    }

    #[test]
    fn opposed_method_ignores_stale_local_ratios_object() {
        let recipe = parse_with_highlights(
            18,
            r#"{"method":"opposed","opposed":{"detection_threshold":0.8},"local_ratios":{"detection_threshold":0.5}}"#,
        )
        .expect("opposed + stale lr object");
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
        let json = serde_json::to_string(&recipe).expect("serialize");
        assert!(!json.contains("local_ratios"));
    }

    #[test]
    fn ladder_versions_migrate_local_ratios_uniformly() {
        // Every ladder-accepted version that can carry
        // `"method": "local_ratios"` (5..=18) routes through the same
        // version-agnostic wire alias. `as_shot` white balance avoids the
        // pre-existing schema-9 relative-WB refusal, which is unrelated to
        // this migration.
        for schema_version in [5u32, 6, 7, 8, 9, 12, 17, 18] {
            let json = format!(
                r#"{{"schema_version":{schema_version},
                    "raw": {{"highlights":
                        {{"method":"local_ratios","local_ratios":{{"detection_threshold":0.66}}}}
                    }},
                    "color": {{"white_balance": {{"mode": "as_shot"}}}}
                }}"#
            );
            let recipe = serde_json::from_str::<EditRecipe>(&json)
                .unwrap_or_else(|error| panic!("schema {schema_version} must load: {error}"));
            assert_eq!(
                recipe.raw.highlights.method,
                HighlightMethod::Opposed,
                "schema {schema_version}"
            );
            assert_eq!(
                recipe.raw.highlights.opposed.detection_threshold, 0.66,
                "schema {schema_version}"
            );
            assert_eq!(
                recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION,
                "schema {schema_version}"
            );
        }
    }

    #[test]
    fn future_schema_version_is_rejected_with_a_clear_message() {
        // A build from before this change reads schema-19 output and rejects
        // it cleanly ("version 19 is not supported; expected 18" — verified
        // by running the base build against migrated bytes), so the schema
        // number protects both reader directions.
        let json = format!(
            r#"{{"schema_version": {}, "raw": {{ "highlights": {{ "method": "opposed" }} }}}}"#,
            EDIT_RECIPE_SCHEMA_VERSION + 1
        );
        let error =
            serde_json::from_str::<EditRecipe>(&json).expect_err("future schema must be rejected");
        let message = error.to_string();
        assert!(
            message.contains(&format!("version {}", EDIT_RECIPE_SCHEMA_VERSION + 1))
                && message.contains(&format!("expected {EDIT_RECIPE_SCHEMA_VERSION}")),
            "{message}"
        );
    }

    /// Exact mirror of `sidecar/src/file.rs::ProjectFile` (the sidecar
    /// wrapper). The wrapper itself never bumps `format_version` for recipe
    /// schema changes; migration lives inside `EditRecipe::deserialize`.
    #[derive(Debug, serde::Serialize, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ProjectFileMirror {
        format_version: u32,
        recipe: EditRecipe,
    }

    fn sidecar(highlights: &str) -> String {
        format!(
            r#"{{"format_version":1,"recipe":{{"schema_version":18,"raw":{{"highlights":{highlights}}}}}}}"#
        )
    }

    #[test]
    fn sidecar_wrapper_migrates_local_ratios_and_double_save_is_byte_stable() {
        let wire = sidecar(SCHEMA_18_LR_DEFAULT_HIGHLIGHTS);
        let first: ProjectFileMirror = serde_json::from_str(&wire).expect("LR sidecar must load");
        assert_eq!(first.format_version, 1);
        assert_eq!(first.recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(first.recipe.raw.highlights.method, HighlightMethod::Opposed);
        assert_eq!(
            first.recipe.raw.highlights.opposed.detection_threshold,
            0.72
        );

        let saved = serde_json::to_string(&first).expect("save");
        assert!(
            !saved.contains("local_ratios"),
            "migrated save must not contain the removed token: {saved}"
        );
        let second: ProjectFileMirror = serde_json::from_str(&saved).expect("reload");
        assert_eq!(second.recipe, first.recipe);
        let saved_again = serde_json::to_string(&second).expect("re-save");
        assert_eq!(saved, saved_again, "double save must be byte-stable");
    }

    #[test]
    fn version_six_recipe_migrates_highlights_and_optics_off() {
        let json = r#"{
            "schema_version": 6,
            "raw": { "highlights": { "method": "opposed" } },
            "optics": {
                "profile": { "mode": "automatic" },
                "distortion": false,
                "vignetting": false,
                "chromatic_aberration": false
            },
            "light": {},
            "color": {},
            "geometry": {}
        }"#;
        let recipe = serde_json::from_str::<EditRecipe>(json).expect("v6 migration");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        assert_eq!(recipe.optics.profile, LensProfileSelection::Off);
        assert!(recipe.optics.distortion);
        assert!(recipe.optics.vignetting);
        assert!(recipe.optics.chromatic_aberration);
        assert_eq!(recipe.raw.highlights.method, HighlightMethod::Opposed);
    }

    #[test]
    fn curves_of_schema_31_load_unchanged_and_moved_ends_are_saved() {
        let json = r#"{
            "schema_version": 31,
            "light": {
                "tone_curve": { "points": [[0.0, 0.0], [0.25, 0.2], [1.0, 1.0]] },
                "channel_curves": { "blue": { "points": [[0.0, 0.0], [0.5, 0.6], [1.0, 1.0]] } }
            },
            "color": {},
            "geometry": {}
        }"#;
        let mut recipe = serde_json::from_str::<EditRecipe>(json).expect("v31 loads");
        assert_eq!(recipe.schema_version, EDIT_RECIPE_SCHEMA_VERSION);
        let light = &recipe.light;
        assert_eq!(light.tone_curve, ToneCurve::through(&[[0.25, 0.2]]));
        assert_eq!(light.channel_curves.blue, ToneCurve::through(&[[0.5, 0.6]]));

        recipe.light.tone_curve = ToneCurve::through(&[[0.0, 0.1], [1.0, 0.9]]);
        let saved = serde_json::to_string(&recipe).expect("save");
        let loaded = serde_json::from_str::<EditRecipe>(&saved).expect("reload");
        assert_eq!(loaded, recipe);
    }

    #[test]
    fn optics_defaults_are_off_but_component_choices_are_enabled() {
        let recipe = EditRecipe::default();
        assert_eq!(recipe.optics.profile, LensProfileSelection::Off);
        assert!(recipe.optics.distortion);
        assert!(recipe.optics.vignetting);
        assert!(recipe.optics.chromatic_aberration);
    }

    #[test]
    fn optics_profile_id_is_bounded_and_opaque() {
        let mut recipe = EditRecipe::default();
        recipe.optics.profile = LensProfileSelection::Lensfun {
            profile_id: "  ".to_owned(),
        };
        assert!(recipe.validate().is_err());
        recipe.optics.profile = LensProfileSelection::Lensfun {
            profile_id: "camera|lens|mount/with punctuation".to_owned(),
        };
        assert!(recipe.validate().is_ok());
        recipe.optics.profile = LensProfileSelection::Lensfun {
            profile_id: "x".repeat(257),
        };
        assert!(recipe.validate().is_err());
    }

    #[test]
    fn switching_methods_does_not_copy_thresholds() {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.clip.threshold = 1.3;
        recipe.raw.highlights.opposed.detection_threshold = 0.8;
        recipe.raw.highlights.method = HighlightMethod::Opposed;
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.3);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
        recipe.raw.highlights.method = HighlightMethod::Clip;
        assert_eq!(recipe.raw.highlights.clip.threshold, 1.3);
        assert_eq!(recipe.raw.highlights.opposed.detection_threshold, 0.8);
    }

    #[test]
    fn neutral_checks_report_every_single_field_change() {
        assert!(ToneSliders::default().is_neutral());
        assert!(LightAdjustments::default().tone_sliders().is_neutral());
        for set in [
            |sliders: &mut ToneSliders| sliders.contrast = 0.15,
            |sliders: &mut ToneSliders| sliders.highlights = -0.25,
            |sliders: &mut ToneSliders| sliders.shadows = 0.2,
            |sliders: &mut ToneSliders| sliders.whites = -0.1,
            |sliders: &mut ToneSliders| sliders.blacks = 0.05,
        ] {
            let mut sliders = ToneSliders::default();
            set(&mut sliders);
            assert!(!sliders.is_neutral(), "{sliders:?}");
        }

        // Asymmetric single-channel HSL changes: every band and every control.
        assert!(HslAdjustments::default().is_neutral());
        for band in 0..HSL_CHANNEL_COUNT {
            for set in [
                |ch: &mut HslChannelAdjustments| ch.hue = -0.1,
                |ch: &mut HslChannelAdjustments| ch.saturation = 0.2,
                |ch: &mut HslChannelAdjustments| ch.luminance = -0.3,
            ] {
                let mut hsl = HslAdjustments::default();
                set(&mut hsl.channels[band]);
                assert!(!hsl.is_neutral(), "band {band}: {hsl:?}");
            }
        }

        // Single-tone, single-channel color grading changes.
        assert!(ColorGradingAdjustments::default().is_neutral());
        for channel in 0..3 {
            for set in [
                |g: &mut ColorGradingAdjustments, c| g.shadows[c] = 0.2,
                |g: &mut ColorGradingAdjustments, c| g.midtones[c] = -0.15,
                |g: &mut ColorGradingAdjustments, c| g.highlights[c] = 0.3,
            ] {
                let mut grading = ColorGradingAdjustments::default();
                set(&mut grading, channel);
                assert!(!grading.is_neutral(), "channel {channel}: {grading:?}");
            }
        }
    }
}
