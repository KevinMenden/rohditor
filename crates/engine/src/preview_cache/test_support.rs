//! Fixtures shared by the preview cache's test modules.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
use rohditor_image::{BayerPattern, CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo, RawFrame,
};

/// Every test that opens a GPU adapter holds this until its end. The tests share one memory budget,
/// and on lavapipe the Vulkan loader can crash when one test enumerates adapters while another
/// uses its device.
pub(crate) fn gpu_test_guard() -> MutexGuard<'static, ()> {
    static ONE_DEVICE: Mutex<()> = Mutex::new(());
    ONE_DEVICE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A 2x2 RGGB frame with distinctive as-shot white balance, for key and cache tests.
pub(crate) fn frame() -> RawFrame {
    RawFrame {
        info: RawFileInfo {
            format: "fixture".to_owned(),
            make: "Rohditor".to_owned(),
            model: "cache fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "cache fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width: 2,
            height: 2,
            components_per_pixel: 1,
            source_bits_per_sample: Some(12),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: None,
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: BayerPattern::Rggb.name().to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: vec![0.0; 4],
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            },
            white_levels: vec![1.0; 4],
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: Vec::new(),
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: 2,
        mosaic: Arc::from([0_u16, 0, 0, 0]),
    }
}

/// A camera profile that differs from another one by its matrix or its digest.
pub(crate) fn camera_profile(matrix_offset: f32, digest: char) -> MatrixCameraProfile {
    MatrixCameraProfile {
        format_version: 1,
        source_sha256: digest.to_string().repeat(64),
        name: "Cache profile".to_owned(),
        camera_model: "Rohditor cache fixture".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [
                [1.0 + matrix_offset, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 1.0],
            ],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        }],
        look_table: None,
        tone_curve: None,
    }
}

/// A 13x9 frame with a color matrix and a gradient, which the GPU's sensor stages accept.
pub(crate) fn developable_frame() -> RawFrame {
    let mut frame = frame();
    frame.info.width = 13;
    frame.info.height = 9;
    frame.row_stride = 13;
    frame.info.white_levels = vec![65535.0];
    frame.info.color_matrices = vec![CameraColorMatrix {
        illuminant: "D65".into(),
        values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        origin: CameraMatrixOrigin::DecoderDatabase,
    }];
    frame.mosaic = (0..117)
        .map(|i| (1000 + i * 421) as u16)
        .collect::<Vec<_>>()
        .into();
    frame
}
