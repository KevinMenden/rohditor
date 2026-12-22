//! Blending a camera's calibrations for the white balance of one photo.
//!
//! RAW files and camera profiles usually carry a color matrix measured under
//! two illuminants, such as Standard Light A (tungsten) and D65. As the DNG
//! specification describes, the matrix for a photo lies between them,
//! interpolated linearly in inverse correlated color temperature (mired) of
//! the photo's white. That white is found by iteration from the camera
//! neutral, the camera values of a white surface under the scene light, since
//! the matrix that turns the neutral into a white depends on the white itself.

use std::borrow::Cow;

use rohditor_camera_profile::ProfileTable;
use rohditor_demosaic::WhiteBalanceGains;

use super::transforms::Matrix3;
use crate::white_balance::correlated_temperature;

/// Iterations of the neutral-to-white search; it converges in a handful.
const WHITE_SEARCH_ITERATIONS: usize = 32;
/// Convergence of the white search, in inverse kelvin (1e-8 is 0.01 mired).
const WHITE_SEARCH_TOLERANCE: f32 = 1.0e-8;
/// Temperature the white search starts from (D50, between the usual pair).
const WHITE_SEARCH_START: f32 = 5_000.0;

/// The matrices a camera was calibrated with under one illuminant.
#[derive(Debug, Clone, Copy)]
pub(super) struct Calibration<'a> {
    /// Correlated color temperature of the calibration illuminant, in kelvin.
    pub temperature: f32,
    /// XYZ to camera (a DNG ColorMatrix).
    pub xyz_to_camera: Matrix3,
    /// White-balanced camera to XYZ D50 (a DNG ForwardMatrix).
    pub forward_camera_to_xyz_d50: Option<Matrix3>,
    /// The DCP hue/saturation map measured under this illuminant.
    pub hue_sat_map: Option<&'a ProfileTable>,
}

/// The calibrations blended for one photo's white.
#[derive(Debug, Clone)]
pub(super) struct BlendedCalibration<'a> {
    /// White-balanced camera values to XYZ D65.
    pub camera_to_xyz_d65: Matrix3,
    pub hue_sat_map: Option<Cow<'a, ProfileTable>>,
    /// Correlated color temperature of the photo's white, in kelvin.
    pub temperature: f32,
}

/// Blend `calibrations` for the white that `gains` balance to neutral.
///
/// Returns `None` when the gains do not describe a physical white for these
/// matrices (manual multipliers far off any light source can do that); the
/// caller then keeps its single-calibration transform.
pub(super) fn blend_calibrations<'a>(
    calibrations: &[Calibration<'a>],
    gains: WhiteBalanceGains,
) -> Option<BlendedCalibration<'a>> {
    let mut calibrations = calibrations.to_vec();
    calibrations.sort_by(|left, right| left.temperature.total_cmp(&right.temperature));
    let neutral = [1.0 / gains.red, 1.0 / gains.green, 1.0 / gains.blue];
    if calibrations.is_empty() || neutral.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let temperature = scene_temperature(&calibrations, neutral)?;
    let pair = Pair::at(&calibrations, temperature);
    let camera_to_xyz_d65 = match pair.forward_camera_to_xyz_d50() {
        Some(forward) => forward.then(adaptation_to_d65(rohditor_color::D50_WHITE)?),
        None => balanced_camera_to_xyz_d65(pair.xyz_to_camera(), neutral)?,
    };
    Some(BlendedCalibration {
        camera_to_xyz_d65,
        hue_sat_map: pair.hue_sat_map(),
        temperature,
    })
}

/// The temperature of the white whose camera values are `neutral`: the fixed
/// point of "blend the matrix for a temperature, then map the neutral to XYZ".
fn scene_temperature(calibrations: &[Calibration<'_>], neutral: [f32; 3]) -> Option<f32> {
    let mut temperature = WHITE_SEARCH_START;
    for _ in 0..WHITE_SEARCH_ITERATIONS {
        let xyz_to_camera = Pair::at(calibrations, temperature).xyz_to_camera();
        let white = xyz_to_camera.inverse().ok()?.transform(neutral);
        let next = correlated_temperature(white)?;
        let converged = (1.0 / next - 1.0 / temperature).abs() < WHITE_SEARCH_TOLERANCE;
        temperature = next;
        if converged {
            break;
        }
    }
    Some(temperature)
}

/// The matrix that maps white-balanced camera values to XYZ D65 without a
/// ForwardMatrix: undo the balance, map the camera values to the scene's XYZ
/// with the ColorMatrix, then adapt the scene white to D65 (Bradford).
fn balanced_camera_to_xyz_d65(xyz_to_camera: Matrix3, neutral: [f32; 3]) -> Option<Matrix3> {
    let camera_to_xyz = xyz_to_camera.inverse().ok()?;
    let white = camera_to_xyz.transform(neutral);
    if white
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return None;
    }
    // Columns scaled by the neutral, so balanced (1, 1, 1) maps to the white
    // at luminance 1.
    let mut values = camera_to_xyz.values();
    for row in &mut values {
        for (value, scale) in row.iter_mut().zip(neutral) {
            *value *= scale / white[1];
        }
    }
    let unit_white = white.map(|value| value / white[1]);
    Some(Matrix3::new(values).then(adaptation_to_d65(unit_white)?))
}

fn adaptation_to_d65(source_white: [f32; 3]) -> Option<Matrix3> {
    rohditor_color::chromatic_adaptation_to_d65(source_white)
        .ok()
        .map(Matrix3::from_shared)
}

/// The two calibrations around a temperature and the share of the warmer one.
struct Pair<'a, 'b> {
    warm: &'b Calibration<'a>,
    cool: &'b Calibration<'a>,
    /// Share of `warm`, 1.0 at or below its temperature.
    warm_weight: f32,
}

impl<'a, 'b> Pair<'a, 'b> {
    /// `calibrations` is sorted by temperature and not empty.
    fn at(calibrations: &'b [Calibration<'a>], temperature: f32) -> Self {
        let (warm, cool) = if calibrations.len() == 1 {
            (&calibrations[0], &calibrations[0])
        } else {
            let upper = calibrations
                .partition_point(|calibration| calibration.temperature <= temperature)
                .clamp(1, calibrations.len() - 1);
            (&calibrations[upper - 1], &calibrations[upper])
        };
        let warm_weight = if cool.temperature <= warm.temperature {
            1.0
        } else {
            // Linear in inverse temperature, clamped to the outer calibrations.
            ((1.0 / temperature - 1.0 / cool.temperature)
                / (1.0 / warm.temperature - 1.0 / cool.temperature))
                .clamp(0.0, 1.0)
        };
        Self {
            warm,
            cool,
            warm_weight,
        }
    }

    fn mix(&self, warm: Matrix3, cool: Matrix3) -> Matrix3 {
        let (warm, cool) = (warm.values(), cool.values());
        Matrix3::new(std::array::from_fn(|row| {
            std::array::from_fn(|column| {
                cool[row][column] + (warm[row][column] - cool[row][column]) * self.warm_weight
            })
        }))
    }

    fn xyz_to_camera(&self) -> Matrix3 {
        self.mix(self.warm.xyz_to_camera, self.cool.xyz_to_camera)
    }

    /// Blended only when both calibrations have one, as in the DNG SDK.
    fn forward_camera_to_xyz_d50(&self) -> Option<Matrix3> {
        Some(self.mix(
            self.warm.forward_camera_to_xyz_d50?,
            self.cool.forward_camera_to_xyz_d50?,
        ))
    }

    /// Two maps of the same layout are blended; otherwise the nearer
    /// calibration's map is used.
    fn hue_sat_map(&self) -> Option<Cow<'a, ProfileTable>> {
        let nearer = if self.warm_weight >= 0.5 {
            self.warm.hue_sat_map
        } else {
            self.cool.hue_sat_map
        };
        let (Some(warm), Some(cool)) = (self.warm.hue_sat_map, self.cool.hue_sat_map) else {
            return nearer.map(Cow::Borrowed);
        };
        if self.warm_weight >= 1.0 || self.warm_weight <= 0.0 || !same_layout(warm, cool) {
            return nearer.map(Cow::Borrowed);
        }
        let deltas = warm
            .deltas
            .iter()
            .zip(&cool.deltas)
            .map(|(warm, cool)| {
                std::array::from_fn(|index| {
                    cool[index] + (warm[index] - cool[index]) * self.warm_weight
                })
            })
            .collect();
        Some(Cow::Owned(ProfileTable {
            hue_divisions: warm.hue_divisions,
            sat_divisions: warm.sat_divisions,
            val_divisions: warm.val_divisions,
            srgb_encoded: warm.srgb_encoded,
            deltas,
        }))
    }
}

fn same_layout(left: &ProfileTable, right: &ProfileTable) -> bool {
    (
        left.hue_divisions,
        left.sat_divisions,
        left.val_divisions,
        left.srgb_encoded,
        left.deltas.len(),
    ) == (
        right.hue_divisions,
        right.sat_divisions,
        right.val_divisions,
        right.srgb_encoded,
        right.deltas.len(),
    )
}

#[cfg(test)]
mod tests {
    use rohditor_color::{A_WHITE, D50_WHITE, D65_WHITE};

    use super::*;

    const TUNGSTEN: Matrix3 = Matrix3::new([
        [0.9210, -0.4777, 0.0345],
        [-0.4492, 1.3117, 0.1471],
        [-0.0345, 0.0879, 0.6708],
    ]);
    const DAYLIGHT: Matrix3 = Matrix3::new([
        [0.7657, -0.2847, -0.0607],
        [-0.4083, 1.1966, 0.2389],
        [-0.0684, 0.1418, 0.5844],
    ]);

    fn calibration<'a>(white: [f32; 3], xyz_to_camera: Matrix3) -> Calibration<'a> {
        Calibration {
            temperature: correlated_temperature(white).expect("illuminant temperature"),
            xyz_to_camera,
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        }
    }

    fn pair<'a>() -> [Calibration<'a>; 2] {
        [
            calibration(D65_WHITE, DAYLIGHT),
            calibration(A_WHITE, TUNGSTEN),
        ]
    }

    /// The gains that balance `white` for a camera with matrix `xyz_to_camera`.
    fn gains(xyz_to_camera: Matrix3, white: [f32; 3]) -> WhiteBalanceGains {
        let neutral = xyz_to_camera.transform(white);
        WhiteBalanceGains {
            red: neutral[1] / neutral[0],
            green: 1.0,
            blue: neutral[1] / neutral[2],
        }
    }

    fn assert_matrix_close(actual: Matrix3, expected: Matrix3) {
        for (actual, expected) in actual
            .values()
            .into_iter()
            .flatten()
            .zip(expected.values().into_iter().flatten())
        {
            assert!(
                (actual - expected).abs() < 2.0e-3,
                "{actual} differs from {expected}"
            );
        }
    }

    #[test]
    fn a_calibration_illuminant_gets_its_own_matrix_whatever_the_order() {
        for (white, matrix) in [(A_WHITE, TUNGSTEN), (D65_WHITE, DAYLIGHT)] {
            let gains = gains(matrix, white);
            let mut calibrations = pair();
            let single = blend_calibrations(&[calibration(white, matrix)], gains)
                .expect("one calibration blends with itself");
            let blended = blend_calibrations(&calibrations, gains).expect("pair blends");
            calibrations.reverse();
            let reversed = blend_calibrations(&calibrations, gains).expect("pair blends");
            assert_matrix_close(blended.camera_to_xyz_d65, single.camera_to_xyz_d65);
            assert_eq!(blended.camera_to_xyz_d65, reversed.camera_to_xyz_d65);
        }
    }

    #[test]
    fn a_color_under_tungsten_light_lands_where_the_camera_model_put_it() {
        // Camera values of a color under Standard Light A, balanced.
        let color = [0.5, 0.3, 0.05];
        let gains = gains(TUNGSTEN, A_WHITE);
        let camera = TUNGSTEN.transform(color);
        let neutral = TUNGSTEN.transform(A_WHITE);
        let balanced = std::array::from_fn(|index| camera[index] / neutral[index]);
        let expected = adaptation_to_d65(A_WHITE)
            .expect("A to D65")
            .transform(color);
        let actual = blend_calibrations(&pair(), gains)
            .expect("tungsten blends")
            .camera_to_xyz_d65
            .transform(balanced);
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 2.0e-3,
                "{actual} differs from {expected}"
            );
        }
    }

    #[test]
    fn a_white_in_between_mixes_linearly_in_inverse_temperature() {
        let mut calibrations = pair();
        calibrations.sort_by(|left, right| left.temperature.total_cmp(&right.temperature));
        let [warm, cool] = [calibrations[0].temperature, calibrations[1].temperature];
        // A quarter of the way from the cool to the warm end, in mired.
        let temperature = 1.0 / (0.25 / warm + 0.75 / cool);
        let pair = Pair::at(&calibrations, temperature);
        assert!((pair.warm_weight - 0.25).abs() < 1.0e-4);
        let expected = 0.7657 + (0.9210 - 0.7657) * 0.25;
        assert!((pair.xyz_to_camera().values()[0][0] - expected).abs() < 1.0e-4);
        // Beyond the pair, the outer calibration applies unchanged.
        assert_eq!(Pair::at(&calibrations, 2_000.0).warm_weight, 1.0);
        assert_eq!(Pair::at(&calibrations, 12_000.0).warm_weight, 0.0);
    }

    #[test]
    fn the_scene_temperature_is_recovered_from_the_gains() {
        let mut calibrations = pair();
        calibrations.sort_by(|left, right| left.temperature.total_cmp(&right.temperature));
        let expected = correlated_temperature(D50_WHITE).expect("D50 temperature");
        let matrix = Pair::at(&calibrations, expected).xyz_to_camera();
        let blended =
            blend_calibrations(&calibrations, gains(matrix, D50_WHITE)).expect("D50 blends");
        assert!(
            (blended.temperature - expected).abs() < 10.0,
            "{} is not {expected}",
            blended.temperature
        );
    }

    #[test]
    fn gains_without_a_physical_white_do_not_blend() {
        for (red, blue) in [(20.0, 0.05), (0.0, 1.0), (f32::NAN, 1.0)] {
            let gains = WhiteBalanceGains {
                red,
                green: 1.0,
                blue,
            };
            assert!(
                blend_calibrations(&pair(), gains).is_none(),
                "{gains:?} should not blend"
            );
        }
        assert!(blend_calibrations(&[], WhiteBalanceGains::identity()).is_none());
    }

    fn table(sat_divisions: u32, sat_scale: f32) -> ProfileTable {
        ProfileTable {
            hue_divisions: 6,
            sat_divisions,
            val_divisions: 1,
            srgb_encoded: false,
            deltas: vec![[0.0, sat_scale, 1.0]; 6 * sat_divisions as usize],
        }
    }

    #[test]
    fn hue_sat_maps_blend_only_when_their_layouts_match() {
        let (warm_map, cool_map, other_layout) = (table(3, 1.4), table(3, 1.0), table(2, 1.0));
        let calibrations = |cool: &ProfileTable, temperature| {
            let mut pair = [
                calibration(A_WHITE, TUNGSTEN),
                calibration(D65_WHITE, DAYLIGHT),
            ];
            pair[0].hue_sat_map = Some(&warm_map);
            pair[1].hue_sat_map = Some(cool);
            Pair::at(&pair, temperature)
                .hue_sat_map()
                .expect("both have a map")
                .into_owned()
        };
        // 4000 K sits a little nearer to daylight in mired.
        let scale = calibrations(&cool_map, 4_000.0).deltas[0][1];
        assert!((1.15..1.2).contains(&scale), "{scale}");
        assert_eq!(calibrations(&other_layout, 4_000.0), other_layout);
        assert_eq!(calibrations(&other_layout, 3_000.0), warm_map);
    }

    #[test]
    fn forward_matrices_take_over_when_both_calibrations_have_one() {
        let mut calibrations = pair();
        let gains = gains(DAYLIGHT, D65_WHITE);
        let forward = Matrix3::new([[0.7, 0.2, 0.0642], [0.3, 0.7, 0.0], [0.0, 0.1, 0.7251]]);
        calibrations[0].forward_camera_to_xyz_d50 = Some(forward);
        let one = blend_calibrations(&calibrations, gains).expect("blends");
        let none = blend_calibrations(&pair(), gains).expect("blends");
        assert_eq!(one.camera_to_xyz_d65, none.camera_to_xyz_d65);
        calibrations[1].forward_camera_to_xyz_d50 = Some(forward);
        let both = blend_calibrations(&calibrations, gains).expect("blends");
        assert_matrix_close(
            both.camera_to_xyz_d65,
            forward.then(adaptation_to_d65(D50_WHITE).expect("D50 to D65")),
        );
    }
}
