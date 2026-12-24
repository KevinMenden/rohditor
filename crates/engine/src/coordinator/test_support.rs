//! Fixtures shared by the coordinator's test modules.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::{PluginFormat, PluginSet};
use rohditor_edit::{EditRecipe, PluginEdit, PluginParamValue};
use rohditor_image::{CameraColorMatrix, Orientation};
use rohditor_plugin::PluginHost;
use rohditor_raw::{
    CaptureMetadata, CfaPattern, EncodedPreview, LevelPattern, PhotometricInterpretation,
    RawDecoder, RawError, RawFileInfo, RawFrame, RawSession,
};

/// Serves a fixed frame per path, and fails to open any other path.
#[derive(Debug, Default)]
pub(crate) struct PathDecoder {
    frames: HashMap<PathBuf, RawFrame>,
}

impl PathDecoder {
    pub(crate) fn with(mut self, path: &str, frame: RawFrame) -> Self {
        self.frames.insert(PathBuf::from(path), frame);
        self
    }
}

impl RawDecoder for PathDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        match self.frames.get(path) {
            Some(frame) => Ok(Box::new(FrameSession(frame.clone()))),
            None => Err(RawError::Corrupt {
                path: path.to_path_buf(),
                reason: "no such fixture".to_owned(),
            }),
        }
    }
}

struct FrameSession(RawFrame);

impl RawSession for FrameSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(self.0.info.clone())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        Ok(self.0.clone())
    }

    fn embedded_preview(&mut self) -> Result<Option<EncodedPreview>, RawError> {
        Ok(None)
    }
}

/// A freshly loaded fixture runtime. Every call has a new load generation.
pub(crate) fn fixture_plugin() -> Arc<rohditor_plugin::Plugin> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    let plugin = PluginHost::new(None)
        .expect("plugin host starts")
        .load(&dir)
        .expect("test plugin loads");
    Arc::new(plugin)
}

/// The fixture plugin with export formats, and its format `id` with the declared defaults.
pub(crate) fn fixture_export_format(id: &str) -> (PluginSet, PluginFormat) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/export-plugin");
    let plugin = PluginHost::new(None)
        .expect("plugin host starts")
        .load(&dir)
        .expect("export plugin loads");
    let export = plugin.manifest().export(id).expect("declared format");
    let format = PluginFormat::new(&plugin.manifest().id, export);
    (PluginSet::default().with_plugin(Arc::new(plugin)), format)
}

pub(crate) fn fixture_plugin_set() -> PluginSet {
    PluginSet::default().with_plugin(fixture_plugin())
}

/// A recipe with one enabled gain edit of the fixture plugin.
pub(crate) fn fixture_plugin_recipe() -> EditRecipe {
    EditRecipe {
        plugins: vec![PluginEdit {
            instance_id: "gain".to_owned(),
            plugin_id: "test.fixture".to_owned(),
            contribution: "gain".to_owned(),
            plugin_version: "0.1.0".to_owned(),
            enabled: true,
            params: [("gain".to_owned(), PluginParamValue::Number(2.0))]
                .into_iter()
                .collect(),
        }],
        ..EditRecipe::default()
    }
}

/// A 4x4 RGGB frame with a D65 identity color matrix: small enough for any worker test.
pub(crate) fn fake_frame() -> RawFrame {
    sized_frame(4, 4)
}

/// [`fake_frame`] with another size.
pub(crate) fn sized_frame(width: usize, height: usize) -> RawFrame {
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
                origin: rohditor_image::CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}
