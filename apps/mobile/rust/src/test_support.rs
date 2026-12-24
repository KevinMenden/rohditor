//! A small synthetic smart preview for the tests.

use rohditor_core::{unedited_recipe, upstream_hash};
use rohditor_image::{
    CameraCalibration, CameraColorMatrix, CameraMatrixOrigin, LinearRgbImage, LinearRgbSpace,
    Orientation,
};
use rohditor_sidecar::PhotoId;
use rohditor_smartpreview::{SmartPreview, SmartPreviewMetadata, smart_preview_path};

/// Size as the sensor saw it; upright it is `HEIGHT` wide.
pub(crate) const WIDTH: usize = 120;
pub(crate) const HEIGHT: usize = 80;

/// Write the smart preview of `id`, developed without an edit and automatic noise reduction.
pub(crate) fn write_smart_preview(id: &PhotoId) {
    write_unedited_smart_preview(id, None);
}

/// Write the smart preview of `id`, developed without an edit.
pub(crate) fn write_unedited_smart_preview(id: &PhotoId, starting_chroma: Option<f32>) {
    let data = (0..HEIGHT)
        .flat_map(|y| (0..WIDTH).map(move |x| (x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32)))
        .flat_map(|(u, v)| [0.05 + 0.1 * u, 0.1 + 0.15 * v, 0.1])
        .collect();
    let space = LinearRgbSpace::CameraNative;
    let image = LinearRgbImage::new(WIDTH, HEIGHT, WIDTH * 3, space, data).expect("image");
    let metadata = SmartPreviewMetadata {
        camera: CameraCalibration {
            make: "ROHDITOR".to_owned(),
            model: "RD-1".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "One".to_owned(),
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::EmbeddedDng,
            }],
            baseline_exposure: None,
        },
        source_orientation: Orientation::Rotate90,
        source_width: WIDTH * 2,
        source_height: HEIGHT * 2,
        camera_profile_key: "automatic".to_owned(),
        demosaic: "amaze".to_owned(),
        upstream_hash: upstream_hash(&unedited_recipe(starting_chroma), "amaze"),
        starting_chroma,
    };
    let preview = SmartPreview::new(image, metadata).expect("smart preview");
    let path = smart_preview_path(id.path()).expect("path");
    rohditor_smartpreview::write_smart_preview(&path, &preview).expect("write");
}
