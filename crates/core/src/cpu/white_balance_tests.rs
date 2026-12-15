//! Tests for white-balance resolution and calibration.

use rohditor_demosaic::WhiteBalanceGains;
use rohditor_edit::WhiteBalance;

use super::normalize_tests::test_info;
use super::white_balance::{white_balance_gains, white_balance_gains_from_calibration};
use crate::PipelineError;

#[test]
fn manual_white_balance_is_relative_to_as_shot() {
    let info = test_info(2, 2, "RGGB");
    let gains = white_balance_gains(
        &info,
        WhiteBalance::ManualMultipliers {
            red: 0.5,
            green: 1.0,
            blue: 2.0,
        },
    )
    .expect("valid white balance");
    assert_eq!(
        gains,
        WhiteBalanceGains {
            red: 0.5,
            green: 1.0,
            blue: 2.0,
        }
    );
}

#[test]
fn neutral_temperature_tint_resolves_to_a_positive_camera_balance() {
    let info = test_info(2, 2, "RGGB");
    let as_shot = white_balance_gains(&info, WhiteBalance::AsShot).expect("as-shot balance");
    let at_d65 = white_balance_gains(
        &info,
        WhiteBalance::TemperatureTint {
            temperature: 6_500.0,
            tint: 0.0,
        },
    )
    .expect("D65 temperature balance");
    assert!(
        [at_d65.red, at_d65.green, at_d65.blue]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
    );
    assert_eq!(as_shot, WhiteBalanceGains::identity());
}

#[test]
fn temperature_tint_uses_the_calibrated_camera_basis() {
    let camera_to_xyz =
        crate::Matrix3::new([[0.90, 0.08, 0.02], [0.03, 0.94, 0.03], [0.01, 0.08, 0.91]]);
    let selection = WhiteBalance::TemperatureTint {
        temperature: 3_200.0,
        tint: 0.0,
    };
    let display_basis = white_balance_gains_from_calibration(
        [Some(1.0), Some(1.0), Some(1.0), None],
        crate::Matrix3::identity(),
        selection,
    )
    .expect("identity basis should resolve");
    let camera_basis = white_balance_gains_from_calibration(
        [Some(1.0), Some(1.0), Some(1.0), None],
        camera_to_xyz,
        selection,
    )
    .expect("calibrated basis should resolve");
    assert!(
        [camera_basis.red, camera_basis.green, camera_basis.blue]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
    );
    assert!(
        (camera_basis.red - display_basis.red).abs() > 1.0e-3
            || (camera_basis.blue - display_basis.blue).abs() > 1.0e-3
    );
}

#[test]
fn temperature_tint_has_a_d65_fallback_without_as_shot_metadata() {
    let gains = white_balance_gains_from_calibration(
        [None; 4],
        crate::Matrix3::identity(),
        WhiteBalance::TemperatureTint {
            temperature: 5_500.0,
            tint: 0.1,
        },
    )
    .expect("D65-relative coordinates should resolve without As Shot metadata");
    assert!(
        [gains.red, gains.green, gains.blue]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
    );
}

#[test]
fn all_white_balance_modes_have_a_d65_fallback_without_as_shot_metadata() {
    for selection in [
        WhiteBalance::AsShot,
        WhiteBalance::ManualMultipliers {
            red: 1.2,
            green: 0.9,
            blue: 0.8,
        },
    ] {
        let gains =
            white_balance_gains_from_calibration([None; 4], crate::Matrix3::identity(), selection)
                .expect("missing As Shot metadata should use the neutral basis");
        assert!(
            [gains.red, gains.green, gains.blue]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        );
    }
}

#[test]
fn partial_as_shot_metadata_remains_an_error() {
    let error = white_balance_gains_from_calibration(
        [Some(2.0), None, Some(1.5), None],
        crate::Matrix3::identity(),
        WhiteBalance::AsShot,
    )
    .expect_err("partial metadata must not be treated as absent");
    assert!(matches!(
        error,
        PipelineError::InvalidMetadata {
            field: "as_shot_white_balance",
            ..
        }
    ));
}

#[test]
fn daylight_temperature_model_is_a_positive_xyz_white_point() {
    let d65 = crate::white_balance::xyz_from_temperature(6_500.0);
    assert!((d65[0] - 0.9505).abs() < 0.01);
    assert_eq!(d65[1], 1.0);
    assert!((d65[2] - 1.089).abs() < 0.01);
    for temperature in [2_000.0, 3_200.0, 6_500.0, 12_000.0] {
        assert!(
            crate::white_balance::xyz_from_temperature(temperature)
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        );
    }
}
