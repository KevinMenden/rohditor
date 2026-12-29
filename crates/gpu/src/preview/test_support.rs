//! Fixtures shared by the GPU crate's test modules: the adapter guard and processor, the
//! control-matrix recipes and the synthetic raw frame.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};

use half::f16;
use rohditor_edit::{HighlightMethod, RenderingProfileSelection, ToneCurve, WhiteBalance};
use rohditor_image::{CameraColorMatrix, Orientation};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, LevelPattern, PhotometricInterpretation, RawFileInfo, RawFrame,
};

use rohditor_edit::EditRecipe;

use super::frame::GpuPreviewFrame;
use super::processor::*;

/// The reference RADV stack is reliable for these tests one device at a
/// time, but concurrent device creation can destabilize the driver. Keep
/// this guard local to opt-in hardware tests; production preview work is
/// never serialized by it. Every test that opens an adapter takes it: on
/// lavapipe the Vulkan loader crashes (SIGSEGV) when one thread enumerates
/// adapters while another uses its device.
pub(crate) fn gpu_test_guard() -> MutexGuard<'static, ()> {
    static GPU_TEST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    GPU_TEST_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A preview processor on any adapter, a CPU rasterizer included: parity tests are meaningful on
/// lavapipe, which runs them in `scripts/check.sh`. Always `Some`; panics without an adapter.
pub(crate) fn gpu_test_processor() -> Option<GpuPreviewProcessor> {
    gpu_test_processor_with_hardware_requirement(false)
}

/// With `require_hardware`, `None` on a CPU rasterizer, for timings and hardware qualification.
pub(crate) fn gpu_test_processor_with_hardware_requirement(
    require_hardware: bool,
) -> Option<GpuPreviewProcessor> {
    let adapter = crate::request_hardware_adapter()
        .expect("a GPU adapter is required for the GPU parity test");
    let adapter_info = adapter.get_info();
    if require_hardware && matches!(adapter_info.device_type, wgpu::DeviceType::Cpu) {
        eprintln!("skipping GPU parity test because wgpu selected a CPU rasterizer");
        return None;
    }
    eprintln!(
        "GPU validation uses {} ({:?}, {:?})",
        adapter_info.name, adapter_info.backend, adapter_info.device_type
    );
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("rohditor GPU parity test"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        ..wgpu::DeviceDescriptor::default()
    }))
    .expect("could not create a GPU device for the GPU parity test");
    Some(
        GpuPreviewProcessor::new(&adapter, &device, &queue, wgpu::TextureFormat::Rgba8Unorm)
            .expect("the selected GPU must support the Rohditor preview formats"),
    )
}

pub(crate) fn gpu_control_matrix() -> Vec<(&'static str, EditRecipe)> {
    let mut controls = vec![
        ("standard", standard_dynamic_recipe()),
        ("neutral", neutral_recipe()),
    ];
    // The base-rendering table is shared by every render, so Matched must
    // overwrite it and the following Standard render must restore it.
    let mut recipe = standard_dynamic_recipe();
    recipe.rendering.profile = RenderingProfileSelection::MATCHED;
    recipe.rendering.camera_tone = Some(rohditor_edit::CameraTone {
        knots: vec![
            [0.0, 0.0],
            [0.1, 0.03],
            [0.4, 0.62],
            [0.75, 0.9],
            [1.0, 1.0],
        ],
    });
    controls.push(("matched", recipe));
    controls.push(("standard_after_matched", standard_dynamic_recipe()));
    let mut recipe = standard_dynamic_recipe();
    recipe.rendering.profile = RenderingProfileSelection::MATCHED;
    // No fitted tone: the static fallback.
    controls.push(("matched_fallback", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.exposure_ev = 0.8;
    controls.push(("exposure", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.contrast = -0.35;
    controls.push(("contrast", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.highlights = 0.6;
    controls.push(("highlights", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.shadows = -0.55;
    controls.push(("shadows", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.whites = 0.45;
    controls.push(("whites", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.blacks = -0.45;
    controls.push(("blacks", recipe));

    let mut recipe = neutral_recipe();
    // Asymmetric: lifted toe, lowered midtones, a strong shoulder.
    recipe.light.tone_curve =
        ToneCurve::through(&[[0.12, 0.2], [0.45, 0.38], [0.7, 0.76], [0.92, 0.9]]);
    controls.push(("tone_curve", recipe));

    let mut recipe = neutral_recipe();
    // Asymmetric: all three curves differ, so a swapped pair of channels would show.
    recipe.light.channel_curves.red = ToneCurve::through(&[[0.2, 0.3], [0.7, 0.72]]);
    recipe.light.channel_curves.green = ToneCurve::through(&[[0.5, 0.42]]);
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.15, 0.08], [0.85, 0.93]]);
    controls.push(("channel_curves", recipe));

    let mut recipe = neutral_recipe();
    // Lifted black and lowered white, asymmetric and moved along both axes.
    recipe.light.tone_curve = ToneCurve {
        points: vec![[0.04, 0.15], [0.5, 0.52], [0.93, 0.85]],
    };
    controls.push(("faded_tone_curve", recipe));

    let mut recipe = neutral_recipe();
    recipe.light.channel_curves.red = ToneCurve::through(&[[0.0, 0.12]]);
    recipe.light.channel_curves.green = ToneCurve {
        points: vec![[0.1, 0.0], [1.0, 1.0]],
    };
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.0, 0.2], [1.0, 0.8]]);
    controls.push(("faded_channel_curves", recipe));

    let mut recipe = neutral_recipe();
    // The luminance curve and a single channel curve together.
    recipe.light.tone_curve = ToneCurve::through(&[[0.3, 0.4], [0.75, 0.7]]);
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.4, 0.5]]);
    controls.push(("tone_and_channel_curves", recipe));

    let mut recipe = neutral_recipe();
    recipe.color.saturation = 1.35;
    controls.push(("saturation", recipe));

    let mut recipe = neutral_recipe();
    recipe.color.vibrance = 0.65;
    controls.push(("vibrance", recipe));

    let mut recipe = neutral_recipe();
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 0.78,
        green: 1.0,
        blue: 1.28,
    };
    controls.push(("white_balance_manual", recipe));

    let mut recipe = neutral_recipe();
    recipe.color.white_balance = WhiteBalance::TemperatureTint {
        temperature: 4_800.0,
        tint: 0.2,
    };
    controls.push(("white_balance_temperature", recipe));

    let mut recipe = standard_dynamic_recipe();
    recipe.light.exposure_ev = 0.65;
    recipe.light.contrast = -0.25;
    recipe.light.highlights = 0.35;
    recipe.light.shadows = -0.3;
    recipe.light.whites = 0.25;
    recipe.light.blacks = -0.2;
    recipe.light.tone_curve = ToneCurve::through(&[[0.25, 0.3], [0.6, 0.58], [0.85, 0.88]]);
    recipe.light.channel_curves.red = ToneCurve::through(&[[0.5, 0.55]]);
    recipe.light.channel_curves.blue = ToneCurve::through(&[[0.5, 0.46]]);
    recipe.color.saturation = 1.2;
    recipe.color.vibrance = 0.35;
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 0.84,
        green: 1.0,
        blue: 1.16,
    };
    recipe.color.hsl.channels[0].hue = 0.3;
    recipe.color.hsl.channels[3].saturation = -0.4;
    recipe.color.hsl.channels[5].luminance = 0.2;
    recipe.color.grading.shadows = [0.3, -0.2, 0.1];
    recipe.color.grading.midtones = [-0.2, 0.1, 0.3];
    recipe.color.grading.highlights = [0.2, 0.1, -0.3];
    controls.push(("combined_supported", recipe));
    let mut recipe = neutral_recipe();
    recipe.color.hsl.channels[0].hue = -0.4;
    recipe.color.hsl.channels[3].saturation = 0.5;
    recipe.color.hsl.channels[5].luminance = -0.3;
    controls.push(("hsl", recipe));
    let mut recipe = neutral_recipe();
    recipe.color.grading.shadows = [0.5, -0.5, 0.25];
    recipe.color.grading.midtones = [-0.4, 0.3, 0.2];
    recipe.color.grading.highlights = [0.2, -0.3, 0.4];
    controls.push(("grading", recipe));

    let mut recipe = neutral_recipe();
    recipe.color.black_and_white.enabled = true;
    recipe.color.black_and_white.mixer = [0.4, -0.7, 1.0, -0.2, 0.6, -1.0, 0.1, 0.8];
    controls.push(("black_and_white", recipe));

    let mut recipe = standard_dynamic_recipe();
    // Toned, with color settings that the mode leaves out.
    recipe.light.exposure_ev = 0.4;
    recipe.color.saturation = 1.6;
    recipe.color.hsl.channels[3].luminance = 0.7;
    recipe.color.black_and_white.enabled = true;
    recipe.color.black_and_white.mixer[0] = 0.5;
    recipe.color.black_and_white.mixer[5] = -0.6;
    recipe.color.grading.shadows = [0.3, 0.1, -0.2];
    controls.push(("black_and_white_toned", recipe));
    controls
}

pub(crate) fn neutral_recipe() -> EditRecipe {
    let mut recipe = standard_dynamic_recipe();
    recipe.rendering.profile = RenderingProfileSelection::NEUTRAL;
    recipe
}

pub(crate) fn synthetic_frame(orientation: Orientation) -> RawFrame {
    let width = 8;
    let height = 6;
    let mosaic = (0..width * height)
        .map(|index| match (index / width % 2, index % width % 2) {
            (0, 0) => 18_000 + u16::try_from(index * 137).expect("small fixture"),
            (1, 1) => 35_000 + u16::try_from(index * 89).expect("small fixture"),
            _ => 26_000 + u16::try_from(index * 101).expect("small fixture"),
        })
        .collect::<Vec<_>>();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "GPU fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "GPU fixture".to_owned(),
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
            orientation,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(mosaic),
    }
}

/// The default recipe with highlight handling off, so the source stays untouched.
pub(crate) fn standard_dynamic_recipe() -> EditRecipe {
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Off;
    recipe
}

/// Identity white balance and camera matrix, without DCP look tables.
pub(crate) fn identity_color() -> crate::preview::parameters::RenderColor {
    crate::preview::parameters::RenderColor::working_space()
}

/// A matrix profile for the synthetic fixture camera carrying a hue/sat map
/// and a look table with deliberately uneven, asymmetric deltas.
pub(crate) fn profile_with_tables(
    hue_sat_encoding: bool,
    look_value_divisions: u32,
) -> rohditor_camera_profile::MatrixCameraProfile {
    use rohditor_camera_profile::{
        CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile, ProfileTable,
    };
    let table = |hue: u32, sat: u32, val: u32, srgb_encoded: bool, seed: f32| ProfileTable {
        hue_divisions: hue,
        sat_divisions: sat,
        val_divisions: val,
        srgb_encoded,
        deltas: (0..hue * sat * val)
            .map(|index| {
                let phase = index as f32 * 0.7 + seed;
                [
                    18.0 * phase.sin(),
                    1.0 + 0.35 * (phase * 1.3).cos(),
                    1.0 + 0.2 * (phase * 0.9).sin(),
                ]
            })
            .collect(),
    };
    MatrixCameraProfile {
        format_version: 1,
        source_sha256: "b".repeat(64),
        name: "GPU table fixture".to_owned(),
        camera_model: "GPU fixture".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [
                [3.2406, -1.5372, -0.4986],
                [-0.9689, 1.8758, 0.0415],
                [0.0557, -0.2040, 1.0570],
            ],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: Some(table(12, 4, 1, hue_sat_encoding, 0.3)),
        }],
        look_table: Some(table(6, 3, look_value_divisions, false, 1.1)),
        tone_curve: None,
    }
}

/// Retouch spots that heal and clone, overlap each other and reach past the frame's edge.
pub(crate) fn retouch_spots() -> Vec<rohditor_edit::RetouchSpot> {
    use rohditor_edit::{MaskPoint, RetouchMode, RetouchSpot};
    let spot = |mode, points: &[[f32; 2]], radius, offset: [f32; 2]| RetouchSpot {
        mode,
        points: points.iter().map(|&[x, y]| MaskPoint { x, y }).collect(),
        radius,
        feather: 0.4,
        opacity: 1.0,
        source_offset: MaskPoint {
            x: offset[0],
            y: offset[1],
        },
    };
    let mut faint = spot(RetouchMode::Clone, &[[0.72, 0.35]], 0.06, [-0.3, 0.3]);
    faint.opacity = 0.6;
    vec![
        spot(RetouchMode::Heal, &[[0.3, 0.4]], 0.07, [0.25, 0.1]),
        spot(
            RetouchMode::Heal,
            &[[0.45, 0.8], [0.52, 0.7], [0.6, 0.85]],
            0.03,
            [-0.2, -0.3],
        ),
        faint,
        // Takes its source from where the first spot painted.
        spot(RetouchMode::Clone, &[[0.97, 0.6]], 0.05, [-0.67, -0.2]),
    ]
}

/// The linear working texture of a fit frame as packed RGB.
pub(crate) fn read_working(processor: &GpuPreviewProcessor, frame: &GpuPreviewFrame) -> Vec<f32> {
    let texture = (frame._working_texture.as_ref())
        .expect("ordinary preview frames retain a working texture");
    read_rgba16f(processor, texture)
}

/// The RGB samples of an `Rgba16Float` texture.
pub(crate) fn read_rgba16f(processor: &GpuPreviewProcessor, texture: &wgpu::Texture) -> Vec<f32> {
    let (width, height) = (texture.width(), texture.height());
    let row_bytes = (width * 8).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
        * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = processor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("test-only half-float readback"),
        size: u64::from(row_bytes) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = processor.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(height),
            },
        },
        texture.size(),
    );
    processor.queue.submit([encoder.finish()]);
    let (sender, receiver) = mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            sender
                .send(result)
                .expect("half-float readback should succeed")
        });
    processor
        .wait_for_queue()
        .expect("half-float readback should succeed");
    receiver
        .recv()
        .expect("half-float readback should succeed")
        .expect("half-float readback should succeed");
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    let mut rgb = Vec::new();
    for row in bytes.chunks_exact(row_bytes as usize) {
        for pixel in row[..width as usize * 8].as_chunks::<8>().0 {
            for channel in pixel[..6].as_chunks::<2>().0 {
                rgb.push(f16::from_bits(u16::from_le_bytes([channel[0], channel[1]])).to_f32());
            }
        }
    }
    drop(bytes);
    buffer.unmap();
    rgb
}
