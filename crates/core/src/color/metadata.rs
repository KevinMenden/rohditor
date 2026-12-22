// RAW/profile adapters are kept behind the shared color facade.
use rayon::prelude::*;
use rohditor_camera_profile::{
    CAMERA_PROFILE_EVALUATOR_VERSION, CalibrationIlluminant, MatrixCameraProfile, ProfileTable,
};
use rohditor_color::{
    A_WHITE, D50_WHITE, D55_WHITE, D65_WHITE, D75_WHITE, GamutMapResult, clip_linear_srgb,
    compress_linear_srgb_chroma, linear_srgb_to_srgb,
};
use rohditor_demosaic::WhiteBalanceGains;
use rohditor_edit::{CameraProfileSelection, TEMPERATURE_RANGE, TINT_RANGE, WhiteBalance};
use rohditor_image::{
    DisplayColorSpace, DisplayRgbImage, LinearRgbImage, LinearRgbSpace, allocate_zeroed_f32,
};
use rohditor_raw::{CameraColorMatrix, CameraMatrixOrigin, RawFileInfo};

use super::illuminant_blend::{Calibration, blend_calibrations};
use super::transforms::{
    LINEAR_REC2020_TO_XYZ_D65, Matrix3, XYZ_D65_TO_LINEAR_REC2020, XYZ_D65_TO_LINEAR_SRGB,
};
use crate::white_balance::{
    WhiteBalanceCoordinates, coordinates_from_camera_gains_relative_to_as_shot,
    correlated_temperature,
};
use crate::{OutputPolicy, PipelineError};

/// The color look a DCP profile carries beyond its matrices: the hue/saturation
/// map of the selected calibration and the profile's look table, applied in the
/// linear ProPhoto RGB space DNG tables are authored in.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileLook {
    pub to_prophoto: rohditor_color::Matrix3,
    pub from_prophoto: rohditor_color::Matrix3,
    pub hue_sat_map: Option<ProfileTable>,
    pub look_table: Option<ProfileTable>,
}

impl ProfileLook {
    /// Build the look for a calibration of `profile`, or `None` when the
    /// profile carries no tables.
    fn for_calibration(
        profile: &MatrixCameraProfile,
        calibration: &rohditor_camera_profile::MatrixCalibration,
    ) -> Result<Option<Self>, PipelineError> {
        Self::new(calibration.hue_sat_map.clone(), profile.look_table.clone())
    }

    /// The look of a hue/saturation map and a look table, or `None` without
    /// either.
    fn new(
        hue_sat_map: Option<ProfileTable>,
        look_table: Option<ProfileTable>,
    ) -> Result<Option<Self>, PipelineError> {
        if hue_sat_map.is_none() && look_table.is_none() {
            return Ok(None);
        }
        let (to_prophoto, from_prophoto) =
            rohditor_color::rec2020_prophoto_matrices().map_err(|error| {
                PipelineError::InvalidMetadata {
                    field: "camera_profile",
                    reason: error.to_string(),
                }
            })?;
        Ok(Some(Self {
            to_prophoto,
            from_prophoto,
            hue_sat_map,
            look_table,
        }))
    }

    /// Apply the tables to one linear Rec.2020 pixel, in DNG order: the
    /// hue/saturation map, then the look table.
    #[must_use]
    pub fn apply(&self, rgb: [f32; 3]) -> [f32; 3] {
        let mut prophoto = self.to_prophoto.transform(rgb);
        for table in [&self.hue_sat_map, &self.look_table].into_iter().flatten() {
            prophoto = rohditor_color::apply_delta_table(&delta_table(table), prophoto);
        }
        self.from_prophoto.transform(prophoto)
    }
}

/// Borrow a profile table as the color crate's evaluation view.
pub fn delta_table(table: &ProfileTable) -> rohditor_color::DeltaTable<'_> {
    rohditor_color::DeltaTable {
        hue_divisions: table.hue_divisions as usize,
        sat_divisions: table.sat_divisions as usize,
        val_divisions: table.val_divisions as usize,
        srgb_encoded: table.srgb_encoded,
        deltas: &table.deltas,
    }
}

/// Validated transform selected from the decoder's camera calibration metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraColorTransform {
    pub source_illuminant: String,
    /// Original calibration inverse for unbalanced sensor values. Never use
    /// the normalized rendering transform to infer an illuminant from gains.
    pub unbalanced_camera_to_xyz: Matrix3,
    pub camera_to_xyz_d65: Matrix3,
    pub camera_to_linear_rec2020: Matrix3,
    /// DCP hue/saturation and look tables, applied after the matrix.
    pub profile_look: Option<ProfileLook>,
}

/// Compact camera facts retained after RAW metadata probing. It contains no
/// decoded pixels and is sufficient to resolve any supported recipe profile.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraCalibration {
    pub make: String,
    pub model: String,
    pub clean_make: String,
    pub clean_model: String,
    pub as_shot_white_balance: [Option<f32>; 4],
    pub xyz_to_camera: [[f32; 3]; 4],
    pub color_matrices: Vec<CameraColorMatrix>,
}

impl CameraCalibration {
    #[must_use]
    pub fn from_raw_info(info: &RawFileInfo) -> Self {
        Self {
            make: info.make.clone(),
            model: info.model.clone(),
            clean_make: info.clean_make.clone(),
            clean_model: info.clean_model.clone(),
            as_shot_white_balance: info.as_shot_white_balance,
            xyz_to_camera: info.xyz_to_camera,
            color_matrices: info.color_matrices.clone(),
        }
    }
}

/// Provenance recorded alongside the resolved camera transform for diagnostics
/// and for distinguishing user-installed profiles from decoder defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraProfileProvenance {
    Automatic {
        origin: CameraMatrixOrigin,
        illuminant: String,
        camera_make: String,
        camera_model: String,
        evaluator_version: u8,
    },
    Matrix {
        name: String,
        source_sha256: String,
        camera_model: String,
        illuminant: CalibrationIlluminant,
        forward_matrix_used: bool,
        evaluator_version: u8,
    },
}

impl std::fmt::Display for CameraProfileProvenance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Automatic {
                origin,
                illuminant,
                camera_make,
                camera_model,
                evaluator_version,
            } => {
                write!(
                    formatter,
                    "automatic/v{evaluator_version}/{origin:?}/{illuminant}/{camera_make} {camera_model}"
                )
            }
            Self::Matrix {
                name,
                source_sha256,
                camera_model,
                illuminant,
                forward_matrix_used,
                evaluator_version,
            } => write!(
                formatter,
                "matrix/v{evaluator_version}/{name}/{source_sha256}/{illuminant}/model={camera_model}/forward={forward_matrix_used}"
            ),
        }
    }
}

/// The transform and white-balance gains resolved for one recipe.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCameraColor {
    pub source_illuminant: String,
    pub unbalanced_camera_to_xyz: Matrix3,
    pub camera_to_xyz_d65: Matrix3,
    pub camera_to_linear_rec2020: Matrix3,
    pub white_balance_gains: WhiteBalanceGains,
    /// Best-effort UI coordinates for the camera's As Shot gains. Temperature
    /// is projected from the calibration and Tint is zero at this anchor. The
    /// source gains remain authoritative when projection is unavailable.
    pub as_shot_coordinates: Option<WhiteBalanceCoordinates>,
    pub provenance: CameraProfileProvenance,
    pub profile_look: Option<ProfileLook>,
}

impl ResolvedCameraColor {
    #[must_use]
    pub fn camera_color_transform(&self) -> CameraColorTransform {
        CameraColorTransform {
            source_illuminant: self.source_illuminant.clone(),
            unbalanced_camera_to_xyz: self.unbalanced_camera_to_xyz,
            camera_to_xyz_d65: self.camera_to_xyz_d65,
            camera_to_linear_rec2020: self.camera_to_linear_rec2020,
            profile_look: self.profile_look.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CameraProfileKeyMode {
    Automatic,
    Matrix {
        calibrations: Vec<ProfileCalibrationKey>,
        /// Content fingerprint of the look table.
        look_table: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProfileCalibrationKey {
    illuminant: CalibrationIlluminant,
    xyz_to_camera: [u32; 9],
    forward_camera_to_xyz_d50: Option<[u32; 9]>,
    /// Content fingerprint of the hue/saturation map. Every calibration's map
    /// counts, since the pipeline blends them by white balance.
    hue_sat_map: Option<u64>,
}

/// Exact cache identity for the selected camera-profile evaluator input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraProfileKey {
    evaluator_version: u8,
    mode: CameraProfileKeyMode,
}

/// Hash of everything in a table that affects pixels.
fn table_fingerprint(table: &ProfileTable) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    (
        table.hue_divisions,
        table.sat_divisions,
        table.val_divisions,
        table.srgb_encoded,
    )
        .hash(&mut hasher);
    for delta in &table.deltas {
        delta.map(f32::to_bits).hash(&mut hasher);
    }
    hasher.finish()
}

/// Build a cache identity from pixel-producing profile payload, excluding
/// labels and paths that do not affect evaluation.
#[must_use]
pub fn camera_profile_key(selection: &CameraProfileSelection) -> CameraProfileKey {
    let mode = match selection {
        CameraProfileSelection::Automatic => CameraProfileKeyMode::Automatic,
        CameraProfileSelection::Matrix(profile) => {
            let mut calibrations = profile
                .calibrations
                .iter()
                .map(|calibration| ProfileCalibrationKey {
                    illuminant: calibration.illuminant,
                    xyz_to_camera: calibration
                        .xyz_to_camera
                        .into_iter()
                        .flatten()
                        .map(f32::to_bits)
                        .collect::<Vec<_>>()
                        .try_into()
                        .expect("a 3x3 matrix always has nine values"),
                    forward_camera_to_xyz_d50: calibration.forward_camera_to_xyz_d50.map(
                        |matrix| {
                            matrix
                                .into_iter()
                                .flatten()
                                .map(f32::to_bits)
                                .collect::<Vec<_>>()
                                .try_into()
                                .expect("a 3x3 matrix always has nine values")
                        },
                    ),
                    hue_sat_map: calibration.hue_sat_map.as_ref().map(table_fingerprint),
                })
                .collect::<Vec<_>>();
            calibrations.sort_by_key(|calibration| calibration.illuminant.priority());
            CameraProfileKeyMode::Matrix {
                calibrations,
                look_table: profile.look_table.as_ref().map(table_fingerprint),
            }
        }
    };
    CameraProfileKey {
        evaluator_version: CAMERA_PROFILE_EVALUATOR_VERSION,
        mode,
    }
}

/// Parse the camera calibration matrices and construct a D65 working transform.
///
/// A D65 matrix is preferred for the Phase 2 baseline. D50 and Standard Light A
/// matrices are supported with Bradford adaptation when no D65 matrix exists.
pub fn camera_color_transform(info: &RawFileInfo) -> Result<CameraColorTransform, PipelineError> {
    let calibration = CameraCalibration::from_raw_info(info);
    Ok(automatic_camera_color(&calibration)?.0)
}

/// The camera color of a photo with its As Shot white balance, for `selection`. A RAW
/// can omit the As Shot multipliers while still carrying a usable camera matrix; the
/// color is then resolved for the neutral Temperature/Tint, so that Temperature/Tint
/// stays usable (rendering As Shot still reports the missing metadata). `None` when
/// the photo has no usable calibration.
#[must_use]
pub fn resolve_as_shot_camera_color(
    info: &RawFileInfo,
    selection: &CameraProfileSelection,
) -> Option<ResolvedCameraColor> {
    let calibration = CameraCalibration::from_raw_info(info);
    resolve_camera_color(&calibration, selection, WhiteBalance::AsShot)
        .or_else(|_| {
            let neutral = WhiteBalance::TemperatureTint {
                temperature: TEMPERATURE_RANGE.neutral,
                tint: TINT_RANGE.neutral,
            };
            resolve_camera_color(&calibration, selection, neutral)
        })
        .ok()
}

/// Resolve the selected camera profile and recipe white balance without
/// changing the retained camera-native image.
pub fn resolve_camera_color(
    calibration: &CameraCalibration,
    selection: &CameraProfileSelection,
    white_balance: WhiteBalance,
) -> Result<ResolvedCameraColor, PipelineError> {
    let (transform, provenance) = match selection {
        CameraProfileSelection::Automatic => {
            let (transform, origin, illuminant) = automatic_camera_color(calibration)?;
            let (camera_make, camera_model) = camera_identity(calibration);
            (
                transform,
                CameraProfileProvenance::Automatic {
                    origin,
                    illuminant,
                    camera_make,
                    camera_model,
                    evaluator_version: CAMERA_PROFILE_EVALUATOR_VERSION,
                },
            )
        }
        CameraProfileSelection::Matrix(profile) => {
            profile
                .validate()
                .map_err(|error| PipelineError::InvalidRecipe {
                    field: "color.camera_profile",
                    reason: error.to_string(),
                })?;
            if !profile.matches_camera(
                &calibration.make,
                &calibration.model,
                &calibration.clean_make,
                &calibration.clean_model,
            ) {
                return Err(PipelineError::InvalidRecipe {
                    field: "color.camera_profile",
                    reason: format!(
                        "profile camera model {:?} does not match {:?}",
                        profile.camera_model,
                        camera_model_description(calibration)
                    ),
                });
            }
            let selected =
                profile
                    .preferred_calibration()
                    .ok_or_else(|| PipelineError::InvalidRecipe {
                        field: "color.camera_profile",
                        reason: "profile has no supported calibration".to_owned(),
                    })?;
            let forward_matrix_used = selected.forward_camera_to_xyz_d50.is_some();
            let transform = profile_camera_color(profile, selected)?;
            (
                transform,
                CameraProfileProvenance::Matrix {
                    name: profile.name.clone(),
                    source_sha256: profile.source_sha256.clone(),
                    camera_model: profile.camera_model.clone(),
                    illuminant: selected.illuminant,
                    forward_matrix_used,
                    evaluator_version: CAMERA_PROFILE_EVALUATOR_VERSION,
                },
            )
        }
    };
    let white_balance_gains = crate::cpu::white_balance_gains_from_calibration(
        calibration.as_shot_white_balance,
        transform.unbalanced_camera_to_xyz,
        white_balance,
    )?;
    let transform =
        blend_for_white_balance(calibration, selection, transform, white_balance_gains)?;
    let as_shot_gains = crate::cpu::white_balance_gains_from_calibration(
        calibration.as_shot_white_balance,
        transform.unbalanced_camera_to_xyz,
        WhiteBalance::AsShot,
    )
    .ok();
    let as_shot_coordinates = as_shot_gains.and_then(|gains| {
        coordinates_from_camera_gains_relative_to_as_shot(
            transform.unbalanced_camera_to_xyz,
            gains,
            gains,
        )
        .ok()
    });
    let resolved = ResolvedCameraColor {
        source_illuminant: transform.source_illuminant.clone(),
        unbalanced_camera_to_xyz: transform.unbalanced_camera_to_xyz,
        camera_to_xyz_d65: transform.camera_to_xyz_d65,
        camera_to_linear_rec2020: transform.camera_to_linear_rec2020,
        profile_look: transform.profile_look,
        white_balance_gains,
        as_shot_coordinates,
        provenance,
    };
    tracing::debug!(
        profile = %resolved.provenance,
        white_balance = ?white_balance,
        "resolved camera color"
    );
    Ok(resolved)
}

/// `transform` with its matrix, and a DCP's hue/saturation map, blended
/// between the calibrations for the white that `gains` balance, as the DNG
/// specification does: a tungsten photo gets the tungsten matrix, a daylight
/// photo the daylight one, and a photo in between a mix of both. The white
/// balance itself keeps using the preferred calibration, so the
/// Temperature/Tint coordinates do not move. Gains that describe no physical
/// white keep `transform`.
fn blend_for_white_balance(
    calibration: &CameraCalibration,
    selection: &CameraProfileSelection,
    mut transform: CameraColorTransform,
    gains: WhiteBalanceGains,
) -> Result<CameraColorTransform, PipelineError> {
    let calibrations = match selection {
        CameraProfileSelection::Automatic => automatic_calibrations(calibration)?,
        CameraProfileSelection::Matrix(profile) => profile
            .calibrations
            .iter()
            .filter_map(|calibration| {
                Some(Calibration {
                    temperature: correlated_temperature(profile_white(calibration.illuminant))?,
                    xyz_to_camera: Matrix3::new(calibration.xyz_to_camera),
                    forward_camera_to_xyz_d50: calibration
                        .forward_camera_to_xyz_d50
                        .map(Matrix3::new),
                    hue_sat_map: calibration.hue_sat_map.as_ref(),
                })
            })
            .collect(),
    };
    let Some(blended) = blend_calibrations(&calibrations, gains) else {
        return Ok(transform);
    };
    transform.camera_to_xyz_d65 = blended.camera_to_xyz_d65;
    transform.camera_to_linear_rec2020 = blended.camera_to_xyz_d65.then(XYZ_D65_TO_LINEAR_REC2020);
    if let CameraProfileSelection::Matrix(profile) = selection {
        transform.profile_look = ProfileLook::new(
            blended.hue_sat_map.map(std::borrow::Cow::into_owned),
            profile.look_table.clone(),
        )?;
    }
    transform.source_illuminant = format!(
        "{} at {:.0} K",
        transform.source_illuminant, blended.temperature
    );
    Ok(transform)
}

/// Every usable color matrix of the RAW file, or the decoder's fallback
/// matrix as a D65 calibration.
fn automatic_calibrations(
    calibration: &CameraCalibration,
) -> Result<Vec<Calibration<'static>>, PipelineError> {
    let mut calibrations = Vec::new();
    for matrix in &calibration.color_matrices {
        let (xyz_to_camera, name, _) = parse_camera_matrix(matrix)?;
        if let Some(temperature) =
            illuminant(&name).and_then(|(white, _)| correlated_temperature(white))
        {
            calibrations.push(Calibration {
                temperature,
                xyz_to_camera,
                forward_camera_to_xyz_d50: None,
                hue_sat_map: None,
            });
        }
    }
    if calibrations.is_empty()
        && let Some(xyz_to_camera) = fallback_xyz_to_camera(calibration)?
        && let Some(temperature) = correlated_temperature(D65_WHITE)
    {
        calibrations.push(Calibration {
            temperature,
            xyz_to_camera,
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        });
    }
    Ok(calibrations)
}

fn automatic_camera_color(
    calibration: &CameraCalibration,
) -> Result<(CameraColorTransform, CameraMatrixOrigin, String), PipelineError> {
    let parsed = calibration
        .color_matrices
        .iter()
        .map(parse_camera_matrix)
        .collect::<Result<Vec<_>, _>>()?;
    let selected = parsed
        .iter()
        .filter_map(|(matrix, name, origin)| {
            illuminant(name).map(|value| (matrix, name, origin, value))
        })
        .min_by_key(|(_, _, _, (_, priority))| *priority);

    let (transform, origin, source_name) = if let Some(selected) = selected {
        let transform = matrix_camera_color(*selected.0, selected.1.clone(), selected.3.0)?;
        (transform, *selected.2, selected.1.clone())
    } else if let Some(matrix) = fallback_xyz_to_camera(calibration)? {
        (
            matrix_camera_color(matrix, "D65 fallback".to_owned(), D65_WHITE)?,
            CameraMatrixOrigin::LegacyDecoderFallback,
            "D65 fallback".to_owned(),
        )
    } else {
        return Err(PipelineError::InvalidMetadata {
            field: "color_matrices",
            reason: "no supported D65, D50, or Standard Light A matrix is available".to_owned(),
        });
    };

    Ok((transform, origin, source_name))
}

/// Bradford-adapt one XYZ triplet from `source_white` to D65.
pub fn adapt_xyz_to_d65(xyz: [f32; 3], source_white: [f32; 3]) -> Result<[f32; 3], PipelineError> {
    Ok(chromatic_adaptation_to_d65(source_white)?.transform(xyz))
}

fn chromatic_adaptation_to_d65(source_white: [f32; 3]) -> Result<Matrix3, PipelineError> {
    Ok(Matrix3::from_shared(
        rohditor_color::chromatic_adaptation_to_d65(source_white)?,
    ))
}

/// Convert a complete linear Rec.2020 image to clipped, transfer-encoded sRGB.
///
/// This is intentionally independent of PNG/JPEG encoding. Scene-linear input
/// is not modified; clipping is confined to this named output transform.
pub fn convert_rec2020_to_display_srgb(
    input: &LinearRgbImage<f32>,
) -> Result<DisplayRgbImage<f32>, PipelineError> {
    if input.space() != LinearRgbSpace::Rec2020D65 {
        return Err(PipelineError::WrongImageState {
            expected: LinearRgbSpace::Rec2020D65.description(),
            actual: input.space().description(),
        });
    }
    let row_stride =
        input
            .width()
            .checked_mul(3)
            .ok_or_else(|| PipelineError::InvalidDimensions {
                width: input.width(),
                height: input.height(),
                row_stride: input.row_stride(),
                reason: "display row-stride calculation overflowed".to_owned(),
            })?;
    let elements =
        row_stride
            .checked_mul(input.height())
            .ok_or_else(|| PipelineError::InvalidDimensions {
                width: input.width(),
                height: input.height(),
                row_stride,
                reason: "display sample-count calculation overflowed".to_owned(),
            })?;
    let mut output = allocate_zeroed_f32(elements)?;
    let rec2020_to_srgb = LINEAR_REC2020_TO_XYZ_D65.then(XYZ_D65_TO_LINEAR_SRGB);
    output
        .par_chunks_mut(row_stride)
        .enumerate()
        .for_each(|(y, output_row)| {
            let source_start = y * input.row_stride();
            let source_row = &input.data()[source_start..source_start + row_stride];
            for (source, destination) in source_row
                .as_chunks::<3>()
                .0
                .iter()
                .zip(output_row.as_chunks_mut::<3>().0.iter_mut())
            {
                let (encoded, _) = encode_rec2020_for_srgb_output(
                    rec2020_to_srgb,
                    [source[0], source[1], source[2]],
                    OutputPolicy::ClipToSrgb,
                );
                destination.copy_from_slice(&encoded);
            }
        });
    DisplayRgbImage::new(
        input.width(),
        input.height(),
        row_stride,
        DisplayColorSpace::SRGB,
        output,
    )
    .map_err(Into::into)
}

/// The per-pixel sRGB output transform of float display conversion. It matches
/// `DisplayOutputTransform` for sRGB, which integer quantization uses.
fn encode_rec2020_for_srgb_output(
    rec2020_to_srgb: Matrix3,
    source: [f32; 3],
    output_policy: OutputPolicy,
) -> ([f32; 3], rohditor_color::GamutMapStatus) {
    let mapped = map_rec2020_for_srgb_output(rec2020_to_srgb, source, output_policy);
    (mapped.linear_rgb.map(linear_srgb_to_srgb), mapped.status)
}

pub(crate) fn map_rec2020_for_srgb_output(
    rec2020_to_srgb: Matrix3,
    source: [f32; 3],
    output_policy: OutputPolicy,
) -> GamutMapResult {
    let linear_srgb = rec2020_to_srgb.transform(source);
    match output_policy {
        OutputPolicy::ClipToSrgb => clip_linear_srgb(linear_srgb),
        OutputPolicy::ChromaCompressToSrgb => compress_linear_srgb_chroma(linear_srgb),
    }
}

/// Compatibility helper for hard-clipping linear sRGB to [0, 1].
#[must_use]
pub fn clip_linear_srgb_for_output(rgb: [f32; 3]) -> [f32; 3] {
    clip_linear_srgb(rgb).linear_rgb
}

fn parse_camera_matrix(
    matrix: &CameraColorMatrix,
) -> Result<(Matrix3, String, CameraMatrixOrigin), PipelineError> {
    if matrix.values.len() != 9 {
        return Err(PipelineError::InvalidMetadata {
            field: "color_matrices",
            reason: format!(
                "{} matrix has {} values; a 3x3 matrix requires 9",
                matrix.illuminant,
                matrix.values.len()
            ),
        });
    }
    if matrix.values.iter().any(|value| !value.is_finite()) {
        return Err(PipelineError::InvalidMetadata {
            field: "color_matrices",
            reason: format!("{} matrix contains a non-finite value", matrix.illuminant),
        });
    }
    Ok((
        Matrix3::new([
            [matrix.values[0], matrix.values[1], matrix.values[2]],
            [matrix.values[3], matrix.values[4], matrix.values[5]],
            [matrix.values[6], matrix.values[7], matrix.values[8]],
        ]),
        matrix.illuminant.clone(),
        matrix.origin,
    ))
}

fn fallback_xyz_to_camera(
    calibration: &CameraCalibration,
) -> Result<Option<Matrix3>, PipelineError> {
    let rows = [
        calibration.xyz_to_camera[0],
        calibration.xyz_to_camera[1],
        calibration.xyz_to_camera[2],
    ];
    if rows.iter().flatten().any(|value| !value.is_finite()) {
        return Err(PipelineError::InvalidMetadata {
            field: "xyz_to_camera",
            reason: "matrix contains a non-finite value".to_owned(),
        });
    }
    Ok(rows
        .iter()
        .flatten()
        .any(|value| value.abs() > f32::EPSILON)
        .then(|| Matrix3::new(rows)))
}

fn profile_camera_color(
    profile: &MatrixCameraProfile,
    calibration: &rohditor_camera_profile::MatrixCalibration,
) -> Result<CameraColorTransform, PipelineError> {
    let source_name = profile.name.as_str();
    let camera_to_xyz_d65 = if let Some(forward) = calibration.forward_camera_to_xyz_d50 {
        Matrix3::new(forward).then(chromatic_adaptation_to_d65(D50_WHITE)?)
    } else {
        matrix_camera_to_xyz_d65(
            Matrix3::new(calibration.xyz_to_camera),
            profile_white(calibration.illuminant),
        )?
    };
    Ok(CameraColorTransform {
        source_illuminant: format!("{source_name} ({})", calibration.illuminant),
        unbalanced_camera_to_xyz: Matrix3::new(calibration.xyz_to_camera).inverse()?,
        camera_to_linear_rec2020: camera_to_xyz_d65.then(XYZ_D65_TO_LINEAR_REC2020),
        camera_to_xyz_d65,
        profile_look: ProfileLook::for_calibration(profile, calibration)?,
    })
}

fn matrix_camera_color(
    xyz_to_camera: Matrix3,
    source_name: String,
    source_white: [f32; 3],
) -> Result<CameraColorTransform, PipelineError> {
    let camera_to_xyz_d65 = matrix_camera_to_xyz_d65(xyz_to_camera, source_white)?;
    Ok(CameraColorTransform {
        source_illuminant: source_name,
        unbalanced_camera_to_xyz: xyz_to_camera.inverse()?,
        camera_to_linear_rec2020: camera_to_xyz_d65.then(XYZ_D65_TO_LINEAR_REC2020),
        camera_to_xyz_d65,
        profile_look: None,
    })
}

fn matrix_camera_to_xyz_d65(
    xyz_to_camera: Matrix3,
    source_white: [f32; 3],
) -> Result<Matrix3, PipelineError> {
    // Normalize each calibration row so a neutral camera value maps to the
    // matrix illuminant's reference white before inversion. This is the
    // existing Automatic evaluator and is also the fallback for profiles that
    // do not provide a ForwardMatrix.
    let camera_white = xyz_to_camera.transform(source_white);
    let mut normalized = xyz_to_camera.values();
    for row in 0..3 {
        if !camera_white[row].is_finite() || camera_white[row].abs() < 1.0e-8 {
            return Err(PipelineError::InvalidMetadata {
                field: "color_matrices",
                reason: format!("matrix row {row} does not describe a usable reference white"),
            });
        }
        for value in &mut normalized[row] {
            *value /= camera_white[row];
        }
    }
    let camera_to_source_xyz = Matrix3::new(normalized).inverse()?;
    Ok(camera_to_source_xyz.then(chromatic_adaptation_to_d65(source_white)?))
}

fn profile_white(illuminant: CalibrationIlluminant) -> [f32; 3] {
    match illuminant {
        CalibrationIlluminant::D65 => D65_WHITE,
        CalibrationIlluminant::D50 => D50_WHITE,
        CalibrationIlluminant::StandardLightA => A_WHITE,
    }
}

fn camera_model_description(calibration: &CameraCalibration) -> String {
    [
        calibration.clean_make.as_str(),
        calibration.clean_model.as_str(),
    ]
    .into_iter()
    .filter(|value| !value.trim().is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

fn camera_identity(calibration: &CameraCalibration) -> (String, String) {
    (
        if calibration.clean_make.trim().is_empty() {
            calibration.make.clone()
        } else {
            calibration.clean_make.clone()
        },
        if calibration.clean_model.trim().is_empty() {
            calibration.model.clone()
        } else {
            calibration.clean_model.clone()
        },
    )
}

/// The reference white of a calibration illuminant and its preference (lower
/// is preferred: daylight matrices suit most photos best).
///
/// Besides the CIE illuminants, DNGs from phones and CHDK name EXIF light
/// sources; these take the color temperatures the DNG SDK gives them (Daylight,
/// Fine weather and Flash 5500 K, Cloudy 6500 K, Shade 7500 K, Tungsten
/// 2850 K). Fluorescent light sources are off the daylight locus and are not
/// used.
fn illuminant(name: &str) -> Option<([f32; 3], u8)> {
    let normalized = name.to_ascii_uppercase().replace([' ', '_', '-'], "");
    match normalized.as_str() {
        "D65" | "CLOUDYWEATHER" => Some((D65_WHITE, 0)),
        "D50" => Some((D50_WHITE, 1)),
        "D55" | "DAYLIGHT" | "FINEWEATHER" | "FLASH" => Some((D55_WHITE, 2)),
        "D75" | "SHADE" => Some((D75_WHITE, 3)),
        "A" | "STANDARDLIGHTA" | "TUNGSTEN" | "ISOSTUDIOTUNGSTEN" => Some((A_WHITE, 4)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use rohditor_camera_profile::{
        CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile, ProfileTable,
    };
    use rohditor_edit::{CameraProfileSelection, WhiteBalance};
    use rohditor_raw::{CameraColorMatrix, CameraMatrixOrigin};

    use super::{
        CameraCalibration, D50_WHITE, adapt_xyz_to_d65, camera_profile_key,
        clip_linear_srgb_for_output, convert_rec2020_to_display_srgb, resolve_camera_color,
    };
    use rohditor_image::{DisplayColorSpace, LinearRgbImage, LinearRgbSpace};

    fn assert_close(actual: f32, expected: f32, tolerance: f32) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} differs from {expected} by more than {tolerance}"
        );
    }

    #[test]
    fn named_output_policy_clips_only_at_the_output_boundary() {
        assert_eq!(
            clip_linear_srgb_for_output([-0.2, 0.5, 1.4]),
            [0.0, 0.5, 1.0]
        );
    }

    #[test]
    fn codec_independent_display_conversion_preserves_typed_srgb_state() {
        let input = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::Rec2020D65, vec![1.0, 1.0, 1.0])
            .expect("valid linear image");
        let output = convert_rec2020_to_display_srgb(&input).expect("valid display conversion");
        assert_eq!(output.color_space(), DisplayColorSpace::SRGB);
        for channel in output.data() {
            assert_close(*channel, 1.0, 2.0e-5);
        }

        let wrong_space = LinearRgbImage::new(1, 1, 3, LinearRgbSpace::CameraNative, vec![1.0; 3])
            .expect("valid typed image");
        assert!(convert_rec2020_to_display_srgb(&wrong_space).is_err());
    }

    #[test]
    fn automatic_resolution_records_decoder_matrix_provenance() {
        let calibration = calibration();
        let resolved = resolve_camera_color(
            &calibration,
            &CameraProfileSelection::Automatic,
            WhiteBalance::AsShot,
        )
        .expect("automatic matrix should resolve");
        assert_eq!(
            resolved.provenance,
            super::CameraProfileProvenance::Automatic {
                origin: CameraMatrixOrigin::DecoderDatabase,
                illuminant: "D65".to_owned(),
                camera_make: "Sony".to_owned(),
                camera_model: "ILCE-6400".to_owned(),
                evaluator_version: super::CAMERA_PROFILE_EVALUATOR_VERSION,
            }
        );
    }

    #[test]
    fn exif_light_sources_resolve_to_daylight_whites_by_preference() {
        use super::illuminant;

        assert_eq!(illuminant("Daylight"), illuminant("D55"));
        assert_eq!(illuminant("Tungsten"), illuminant("A"));
        assert_eq!(illuminant("CloudyWeather"), illuminant("D65"));
        assert_eq!(illuminant("Fluorescent"), None);
        assert_eq!(illuminant("Unknown"), None);
        // With a Daylight and a Tungsten matrix (Samsung phone DNGs), Daylight wins.
        let preference = |name| illuminant(name).map(|(_, preference)| preference);
        assert!(preference("Daylight") < preference("Tungsten"));
        assert!(preference("D65") < preference("Daylight"));
    }

    #[test]
    fn forward_matrix_profile_uses_d50_to_d65_adaptation() {
        let profile = profile(Some([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]));
        let resolved = resolve_camera_color(
            &calibration(),
            &CameraProfileSelection::Matrix(profile),
            WhiteBalance::AsShot,
        )
        .expect("matching forward matrix profile should resolve");
        let expected = adapt_xyz_to_d65([1.0, 1.0, 1.0], D50_WHITE).expect("D50 adaptation");
        let actual = resolved.camera_to_xyz_d65.transform([1.0, 1.0, 1.0]);
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert_close(actual, expected, 1.0e-5);
        }
    }

    #[test]
    fn white_balance_gains_do_not_depend_on_the_profile_forward_matrix() {
        let first = CameraProfileSelection::Matrix(profile(None));
        let second = CameraProfileSelection::Matrix(profile(Some([
            [1.0, 0.1, 0.0],
            [0.0, 1.0, 0.1],
            [0.1, 0.0, 1.0],
        ])));
        let calibration = calibration();
        let as_shot = resolve_camera_color(&calibration, &first, WhiteBalance::AsShot)
            .expect("first as-shot profile");
        let as_shot_other = resolve_camera_color(&calibration, &second, WhiteBalance::AsShot)
            .expect("second as-shot profile");
        assert_eq!(
            as_shot.white_balance_gains,
            as_shot_other.white_balance_gains
        );
        let manual = WhiteBalance::ManualMultipliers {
            red: 1.2,
            green: 0.9,
            blue: 0.8,
        };
        let manual_first =
            resolve_camera_color(&calibration, &first, manual).expect("first manual profile");
        let manual_second =
            resolve_camera_color(&calibration, &second, manual).expect("second manual profile");
        assert_eq!(
            manual_first.white_balance_gains,
            manual_second.white_balance_gains
        );
        let temperature_tint = WhiteBalance::TemperatureTint {
            temperature: 4_800.0,
            tint: 0.2,
        };
        let temperature_first =
            resolve_camera_color(&calibration, &first, temperature_tint).expect("first TT profile");
        let temperature_second = resolve_camera_color(&calibration, &second, temperature_tint)
            .expect("second TT profile");
        assert_eq!(
            temperature_first.white_balance_gains,
            temperature_second.white_balance_gains
        );
        assert_ne!(
            temperature_first.camera_to_xyz_d65,
            temperature_second.camera_to_xyz_d65
        );
    }

    #[test]
    fn camera_matrix_projects_a_realistic_as_shot_balance_into_ui_coordinates() {
        let calibration = CameraCalibration {
            make: "SONY".to_owned(),
            model: "ILCE-6400".to_owned(),
            clean_make: "Sony".to_owned(),
            clean_model: "ILCE-6400".to_owned(),
            as_shot_white_balance: [Some(2.511_718_8), Some(1.0), Some(1.851_562_5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![
                    0.7657, -0.2847, -0.0607, -0.4083, 1.1966, 0.2389, -0.0684, 0.1418, 0.5844,
                ],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
        };
        let resolved = resolve_camera_color(
            &calibration,
            &CameraProfileSelection::Automatic,
            WhiteBalance::AsShot,
        )
        .expect("Sony-like calibration should resolve");
        let coordinates = resolved
            .as_shot_coordinates
            .expect("As Shot should be visible in Temperature/Tint controls");
        assert!((2_000.0..=25_000.0).contains(&coordinates.temperature));
        assert!((-1.0..=1.0).contains(&coordinates.tint));
        assert!((coordinates.temperature - 5_200.0).abs() < 500.0);
        assert!(coordinates.tint.abs() < 1.0e-6);
        let reconstructed = crate::camera_gains_from_as_shot_coordinates(
            resolved.unbalanced_camera_to_xyz,
            resolved.white_balance_gains,
            coordinates,
        )
        .expect("the displayed As Shot coordinates should preserve the source balance");
        assert!((reconstructed.red - resolved.white_balance_gains.red).abs() < 2.0e-3);
        assert!((reconstructed.blue - resolved.white_balance_gains.blue).abs() < 2.0e-3);

        // Sensitivity around a real, asymmetric Sony As Shot anchor. This
        // catches use of the row-normalized rendering matrix and an overly
        // broad tint scale, even when forward/inverse round trips still pass.
        for (temperature, tint, red_bounds, blue_bounds) in [
            (
                coordinates.temperature + 100.0,
                0.0,
                1.005..1.025,
                0.975..0.995,
            ),
            (coordinates.temperature, 0.1, 1.015..1.04, 1.01..1.035),
            (coordinates.temperature, -0.1, 0.96..0.985, 0.965..0.99),
        ] {
            let edited = resolve_camera_color(
                &calibration,
                &CameraProfileSelection::Automatic,
                WhiteBalance::TemperatureTint { temperature, tint },
            )
            .expect("small correction")
            .white_balance_gains;
            assert!(
                red_bounds.contains(&(edited.red / reconstructed.red)),
                "red: {edited:?}"
            );
            assert!(
                blue_bounds.contains(&(edited.blue / reconstructed.blue)),
                "blue: {edited:?}"
            );
        }

        // An independently specified D65 illuminant must recover daylight
        // temperature from sensor gains, regardless of sensor channel scaling.
        let sensor_white = resolved
            .unbalanced_camera_to_xyz
            .inverse()
            .expect("invertible Sony calibration")
            .transform(rohditor_color::D65_WHITE);
        let daylight_calibration = CameraCalibration {
            as_shot_white_balance: [
                Some(sensor_white[1] / sensor_white[0]),
                Some(1.0),
                Some(sensor_white[1] / sensor_white[2]),
                None,
            ],
            ..calibration
        };
        let daylight = resolve_camera_color(
            &daylight_calibration,
            &CameraProfileSelection::Automatic,
            WhiteBalance::AsShot,
        )
        .expect("D65 camera balance");
        assert!(
            (daylight
                .as_shot_coordinates
                .expect("D65 coordinates")
                .temperature
                - 6504.0)
                .abs()
                < 30.0
        );
    }

    #[test]
    fn profile_key_includes_matrix_bits_and_forward_presence() {
        let first = CameraProfileSelection::Matrix(profile(None));
        let second = CameraProfileSelection::Matrix(profile(Some([
            [1.0, 0.1, 0.0],
            [0.0, 1.0, 0.1],
            [0.1, 0.0, 1.0],
        ])));
        assert_ne!(camera_profile_key(&first), camera_profile_key(&second));
    }

    fn profile_with_tables(sat_scale: f32) -> MatrixCameraProfile {
        let table = |sat_scale: f32| ProfileTable {
            hue_divisions: 6,
            sat_divisions: 3,
            val_divisions: 1,
            srgb_encoded: false,
            deltas: vec![[0.0, sat_scale, 1.0]; 18],
        };
        let mut profile = profile(None);
        profile.calibrations[0].hue_sat_map = Some(table(sat_scale));
        profile.look_table = Some(table(1.0));
        profile.validate().expect("table profile is valid");
        profile
    }

    #[test]
    fn profile_tables_resolve_into_a_look_that_changes_color_but_not_grey() {
        let resolved = resolve_camera_color(
            &calibration(),
            &CameraProfileSelection::Matrix(profile_with_tables(0.5)),
            WhiteBalance::AsShot,
        )
        .expect("table profile should resolve");
        let look = resolved.profile_look.expect("tables produce a look");
        // Halving saturation moves a colorful pixel toward its value...
        let colorful = look.apply([0.6, 0.3, 0.1]);
        assert!(colorful[0] < 0.6 && colorful[2] > 0.1);
        // ...and leaves neutral grey exactly where it was.
        let grey = look.apply([0.4, 0.4, 0.4]);
        assert!(grey.iter().all(|value| (value - 0.4).abs() < 1.0e-4));

        let matrix_only = resolve_camera_color(
            &calibration(),
            &CameraProfileSelection::Matrix(profile(None)),
            WhiteBalance::AsShot,
        )
        .expect("matrix profile should resolve");
        assert!(matrix_only.profile_look.is_none());
    }

    /// The Adobe matrices of a Sony ILCE-6400, for Standard Light A and D65.
    fn dual_illuminant_calibration() -> CameraCalibration {
        let matrix = |illuminant: &str, values: [f32; 9]| CameraColorMatrix {
            illuminant: illuminant.to_owned(),
            values: values.to_vec(),
            origin: CameraMatrixOrigin::DecoderDatabase,
        };
        CameraCalibration {
            color_matrices: vec![
                matrix(
                    "A",
                    [
                        0.9210, -0.4777, 0.0345, -0.4492, 1.3117, 0.1471, -0.0345, 0.0879, 0.6708,
                    ],
                ),
                matrix(
                    "D65",
                    [
                        0.7657, -0.2847, -0.0607, -0.4083, 1.1966, 0.2389, -0.0684, 0.1418, 0.5844,
                    ],
                ),
            ],
            ..calibration()
        }
    }

    #[test]
    fn automatic_color_follows_the_white_balance_but_the_balance_itself_does_not() {
        let dual = dual_illuminant_calibration();
        let daylight_only = CameraCalibration {
            color_matrices: vec![dual.color_matrices[1].clone()],
            ..dual.clone()
        };
        let resolve = |calibration: &CameraCalibration, temperature| {
            resolve_camera_color(
                calibration,
                &CameraProfileSelection::Automatic,
                WhiteBalance::TemperatureTint {
                    temperature,
                    tint: 0.0,
                },
            )
            .expect("Sony calibration resolves")
        };
        let red = |color: &super::ResolvedCameraColor| {
            color.camera_to_linear_rec2020.transform([1.0, 0.2, 0.1])
        };

        for temperature in [2_856.0, 4_000.0, 7_500.0] {
            let blended = resolve(&dual, temperature);
            let single = resolve(&daylight_only, temperature);
            assert_eq!(blended.white_balance_gains, single.white_balance_gains);
            assert_eq!(blended.as_shot_coordinates, single.as_shot_coordinates);
            for channel in blended.camera_to_linear_rec2020.transform([1.0; 3]) {
                assert_close(channel, 1.0, 1.0e-4);
            }
            let difference = red(&blended)
                .iter()
                .zip(red(&single))
                .map(|(blended, single)| (blended - single).abs())
                .fold(0.0, f32::max);
            if temperature > 6_504.0 {
                assert!(difference < 1.0e-5, "daylight moved by {difference}");
            } else {
                assert!(difference > 5.0e-3, "tungsten moved by only {difference}");
            }
        }
    }

    #[test]
    fn profile_key_covers_the_map_of_every_calibration() {
        let key = |sat_scale| {
            let mut dual = profile_with_tables(0.5);
            let mut tungsten = profile_with_tables(sat_scale).calibrations.remove(0);
            tungsten.illuminant = CalibrationIlluminant::StandardLightA;
            dual.calibrations.push(tungsten);
            camera_profile_key(&CameraProfileSelection::Matrix(dual))
        };
        assert_eq!(key(0.8), key(0.8));
        assert_ne!(key(0.8), key(0.9));
    }

    #[test]
    fn profile_key_distinguishes_table_contents() {
        let key = |sat_scale| {
            camera_profile_key(&CameraProfileSelection::Matrix(profile_with_tables(
                sat_scale,
            )))
        };
        assert_eq!(key(0.5), key(0.5));
        assert_ne!(key(0.5), key(0.6));
        assert_ne!(
            key(1.0),
            camera_profile_key(&CameraProfileSelection::Matrix(profile(None)))
        );
    }

    fn calibration() -> CameraCalibration {
        CameraCalibration {
            make: "Sony".to_owned(),
            model: "ILCE-6400".to_owned(),
            clean_make: "Sony".to_owned(),
            clean_model: "ILCE-6400".to_owned(),
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
        }
    }

    fn profile(forward: Option<[[f32; 3]; 3]>) -> MatrixCameraProfile {
        let profile = MatrixCameraProfile {
            format_version: 1,
            source_sha256: "a".repeat(64),
            name: "Test profile".to_owned(),
            camera_model: "Sony ILCE-6400".to_owned(),
            copyright: None,
            calibrations: vec![MatrixCalibration {
                illuminant: CalibrationIlluminant::D50,
                xyz_to_camera: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                forward_camera_to_xyz_d50: forward,
                hue_sat_map: None,
            }],
            look_table: None,
            tone_curve: None,
        };
        profile.validate().expect("test profile is valid");
        profile
    }
}
