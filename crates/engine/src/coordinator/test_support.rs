//! Fixtures shared by the coordinator's test modules.

use std::sync::Arc;

use rohditor_image::Orientation;
use rohditor_raw::{
    CameraColorMatrix, CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation,
    RawFileInfo, RawFrame,
};

/// A 4x4 RGGB frame with a D65 identity color matrix: small enough for any worker test.
pub(crate) fn fake_frame() -> RawFrame {
    let width = 4;
    let height = 4;
    let mosaic = (0..width * height)
        .map(|index| match (index / width % 2, index % width % 2) {
            (0, 0) => 20_000,
            (1, 1) => 40_000,
            _ => 30_000,
        })
        .collect::<Vec<_>>();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Worker fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Worker fixture".to_owned(),
            source_size_bytes: 4,
            source_identity: None,
            width,
            height,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: None,
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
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
            white_levels: vec![u16::MAX.into()],
            as_shot_white_balance: [Some(1.0); 4],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}
