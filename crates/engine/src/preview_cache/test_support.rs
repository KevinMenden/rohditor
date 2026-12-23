//! Fixtures shared by the preview cache's test modules.

use std::sync::Arc;

use rohditor_image::{BayerPattern, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo, RawFrame,
};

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
