//! Plugin edits through the whole CPU pipeline: they reach the interactive preview, the
//! source-scale preview and the export alike, and a plugin that cannot run never fails a render.
//!
//! Uses the plugin host's test component (`crates/plugin/tests/fixtures`): its `gain` adjustment
//! multiplies the Working space frame, and `trap` crashes. One ignored test runs the reference
//! Black & White Channel Mixer built from `sdk/`.

use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use rohditor_core::{
    CancellationToken, CpuPipeline, CpuPreviewWorkspace, DitherMode, ExportColorSpace, ExportImage,
    OutputBitDepth, OutputPolicy, OutputSize, PipelineError, PluginSet, PluginStageCache,
    PreviewOptions, RenderOptions,
};
use rohditor_edit::{
    EditRecipe, LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint,
    MaskShape, NormalizedCropRect, PluginEdit, PluginParamValue,
};
use rohditor_image::{CameraColorMatrix, CameraMatrixOrigin, Orientation};
use rohditor_plugin::{COMPONENT_FILE, MANIFEST_FILE, PluginHost};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RawFileInfo,
    RawFrame,
};

const WIDTH: usize = 256;
const HEIGHT: usize = 96;

/// A frame of soft vertical stripes.
fn striped_frame() -> RawFrame {
    let black = [64.0_f32, 80.0, 96.0, 112.0];
    let white = [1064.0_f32, 1080.0, 1096.0, 1112.0];
    let samples: Vec<u16> = (0..WIDTH * HEIGHT)
        .map(|index| {
            let (x, y) = (index % WIDTH, index / WIDTH);
            let phase = (y & 1) * 2 + (x & 1);
            // Soft vertical stripes (period 24 px) in every color: mid-scale structure.
            let value = 0.25 + 0.08 * (x as f32 * std::f32::consts::TAU / 24.0).sin();
            (black[phase] + value * (white[phase] - black[phase])).round() as u16
        })
        .collect();
    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "Flat fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "Flat fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width: WIDTH,
            height: HEIGHT,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: Some(ImageRect {
                x: 0,
                y: 0,
                width: WIDTH,
                height: HEIGHT,
            }),
            crop_area: None,
            photometric_interpretation: PhotometricInterpretation::Cfa {
                pattern: CfaPattern {
                    name: "RGGB".to_owned(),
                    width: 2,
                    height: 2,
                },
            },
            black_levels: LevelPattern {
                values: black.to_vec(),
                repeat_width: 2,
                repeat_height: 2,
                components_per_pixel: 1,
            },
            white_levels: white.to_vec(),
            as_shot_white_balance: [Some(1.0), Some(1.0), Some(1.0), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Normal,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: WIDTH,
        mosaic: Arc::from(samples),
    }
}

fn plugin_set() -> Result<PluginSet, Box<dyn Error>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plugin/tests/fixtures/test-plugin");
    let plugin = PluginHost::new(None)?.load(&dir)?;
    Ok(PluginSet::default().with_plugin(Arc::new(plugin)))
}

fn edit(contribution: &str, gain: f32) -> PluginEdit {
    PluginEdit {
        instance_id: "fixture".to_owned(),
        plugin_id: "test.fixture".to_owned(),
        contribution: contribution.to_owned(),
        plugin_version: "0.1.0".to_owned(),
        enabled: true,
        params: [("gain".to_owned(), PluginParamValue::Number(gain))].into(),
    }
}

fn recipe_with(edit: PluginEdit) -> EditRecipe {
    EditRecipe {
        plugins: vec![edit],
        ..EditRecipe::default()
    }
}

fn export(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let result = pipeline.render_export(
        frame,
        recipe,
        RenderOptions::default(),
        OutputBitDepth::Eight,
        DitherMode::None,
        OutputSize::Original,
        None,
        ExportColorSpace::Srgb,
    )?;
    let ExportImage::Rgb8(image) = result.image else {
        panic!("8-bit export expected");
    };
    Ok(image.into_data())
}

/// The interactive preview path: a retained base, then the edits on a reused workspace.
fn preview(
    pipeline: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    cancellation: &CancellationToken,
) -> Result<Vec<u8>, PipelineError> {
    let options = PreviewOptions {
        render: RenderOptions::default(),
        max_long_edge: WIDTH,
    };
    let base = pipeline.prepare_preview_base(frame, recipe, options, cancellation)?;
    let result = pipeline.render_preview_from_base(
        &base,
        recipe,
        OutputPolicy::default(),
        &mut CpuPreviewWorkspace::default(),
        cancellation,
    )?;
    Ok(result.image.into_data())
}

fn mean(rgb: &[u8]) -> f32 {
    rgb.iter().map(|&v| f32::from(v)).sum::<f32>() / rgb.len() as f32
}

#[test]
fn a_plugin_edit_reaches_preview_source_scale_preview_and_export_alike()
-> Result<(), Box<dyn Error>> {
    let frame = striped_frame();
    let plain_pipeline = CpuPipeline::default();
    let pipeline = CpuPipeline::default().with_plugins(plugin_set()?);
    let recipe = recipe_with(edit("gain", 0.4));

    let plain = export(&plain_pipeline, &frame, &recipe)?;
    // Without the plugin loaded the edit is kept in the recipe but changes nothing.
    assert_eq!(
        plain,
        export(&plain_pipeline, &frame, &EditRecipe::default())?
    );

    let exported = export(&pipeline, &frame, &recipe)?;
    assert!(mean(&exported) < mean(&plain) - 20.0);

    let source_scale = pipeline.render_source_scale_preview(
        &frame,
        &recipe,
        RenderOptions::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(source_scale.image.data(), exported.as_slice());

    // The preview base is reduced by the same exact area reduction (here a copy), so the
    // interactive preview matches the export.
    let previewed = preview(&pipeline, &frame, &recipe, &CancellationToken::new())?;
    assert_eq!(previewed, exported);
    let reference = pipeline.render_preview(
        &frame,
        &recipe,
        PreviewOptions {
            render: RenderOptions::default(),
            max_long_edge: WIDTH,
        },
    )?;
    assert_eq!(reference.image.data(), previewed.as_slice());
    Ok(())
}

#[test]
fn a_crashing_plugin_never_fails_a_render() -> Result<(), Box<dyn Error>> {
    let frame = striped_frame();
    let pipeline = CpuPipeline::default().with_plugins(plugin_set()?);
    let plain = export(&pipeline, &frame, &EditRecipe::default())?;
    let recipe = recipe_with(edit("trap", 1.0));
    // The first render meets the crash, the next ones find the plugin off.
    for _ in 0..2 {
        assert_eq!(export(&pipeline, &frame, &recipe)?, plain);
    }
    assert_eq!(
        preview(&pipeline, &frame, &recipe, &CancellationToken::new())?,
        plain
    );
    Ok(())
}

#[test]
fn cancelling_a_preview_stops_it_and_keeps_the_plugin() -> Result<(), Box<dyn Error>> {
    let frame = striped_frame();
    let pipeline = CpuPipeline::default().with_plugins(plugin_set()?);
    let recipe = recipe_with(edit("gain", 0.4));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        preview(&pipeline, &frame, &recipe, &cancelled),
        Err(PipelineError::Cancelled)
    ));
    let plain = export(&CpuPipeline::default(), &frame, &recipe)?;
    assert_ne!(export(&pipeline, &frame, &recipe)?, plain);
    Ok(())
}

/// A mask layer with exposure and **Presence**, which run before and after the plugins.
fn masked_presence() -> MaskLayer {
    let mut settings = LocalSettings {
        exposure_ev: -0.5,
        ..LocalSettings::default()
    };
    settings.presence.clarity = 0.8;
    MaskLayer {
        refine: Default::default(),
        id: 1,
        name: String::new(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.3, y: 0.4 },
                end: MaskPoint { x: 0.7, y: 0.6 },
            }),
        }],
        settings,
    }
}

#[test]
fn a_preview_from_kept_frames_is_the_one_from_the_base() -> Result<(), Box<dyn Error>> {
    let frame = striped_frame();
    let pipeline = CpuPipeline::default().with_plugins(plugin_set()?);
    let token = CancellationToken::new();
    let options = PreviewOptions {
        render: RenderOptions::default(),
        max_long_edge: WIDTH,
    };
    let mut recipe = recipe_with(edit("gain", 0.8));
    recipe.local.layers.push(masked_presence());
    recipe.presence.texture = 0.3;
    let base = pipeline.prepare_preview_base(&frame, &recipe, options, &token)?;
    let mut workspace = CpuPreviewWorkspace::default();
    let mut cache = PluginStageCache::default();
    let mut previous = Vec::new();
    // The plugin's own slider, then settings after the plugins. None changes the kept input.
    let changes: [fn(&mut EditRecipe); 6] = [
        |_| {},
        |recipe| recipe.plugins = vec![edit("gain", 1.3)],
        |recipe| recipe.presence.texture = -0.6,
        |recipe| {
            recipe.geometry.crop = Some(NormalizedCropRect {
                left: 0.1,
                top: 0.2,
                right: 0.8,
                bottom: 0.9,
            });
        },
        // Effects on a straightened photo replace the workspace by one of another size.
        |recipe| {
            recipe.geometry.straighten_degrees = 3.0;
            recipe.effects.vignette.amount = -0.8;
        },
        |recipe| recipe.plugins = vec![edit("gain", 0.6)],
    ];
    for (step, change) in changes.into_iter().enumerate() {
        change(&mut recipe);
        assert_eq!(cache.has_input(), step > 0);
        let kept = pipeline.render_preview_with_plugin_cache(
            &base,
            &recipe,
            OutputPolicy::default(),
            &mut workspace,
            &mut cache,
            &token,
        )?;
        let from_base = pipeline.render_preview_from_base(
            &base,
            &recipe,
            OutputPolicy::default(),
            &mut CpuPreviewWorkspace::default(),
            &token,
        )?;
        assert_eq!(kept.image, from_base.image, "step {step}");
        assert_ne!(kept.image.data(), previous, "step {step} changes the photo");
        previous = kept.image.into_data();
    }

    // Without a plugin edit nothing is kept.
    recipe.plugins[0].enabled = false;
    pipeline.render_preview_with_plugin_cache(
        &base,
        &recipe,
        OutputPolicy::default(),
        &mut workspace,
        &mut cache,
        &token,
    )?;
    assert_eq!(cache.buffer_bytes(), 0);
    Ok(())
}

/// The reference Black & White Channel Mixer (`sdk/bw-mixer`), as built for a plugins folder.
/// Ignored by default: it builds `sdk/` for `wasm32-wasip2` (`rustup target add wasm32-wasip2`);
/// `scripts/check.sh` runs it when that target is installed.
#[test]
#[ignore = "builds sdk/ for wasm32-wasip2"]
fn the_reference_mixer_renders_the_same_grey_in_preview_and_export() -> Result<(), Box<dyn Error>> {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
    let status = std::process::Command::new(env!("CARGO"))
        .args([
            "build",
            "--release",
            "--locked",
            "--target",
            "wasm32-wasip2",
        ])
        .arg("--manifest-path")
        .arg(sdk.join("Cargo.toml"))
        .status()?;
    assert!(status.success(), "building sdk/ failed");
    let bundle = tempfile::tempdir()?;
    std::fs::copy(
        sdk.join("bw-mixer").join(MANIFEST_FILE),
        bundle.path().join(MANIFEST_FILE),
    )?;
    std::fs::copy(
        sdk.join("target/wasm32-wasip2/release/rohditor_plugin_bw_mixer.wasm"),
        bundle.path().join(COMPONENT_FILE),
    )?;
    let plugin = PluginHost::new(None)?.load(bundle.path())?;
    let pipeline =
        CpuPipeline::default().with_plugins(PluginSet::default().with_plugin(Arc::new(plugin)));

    let frame = striped_frame();
    let recipe = recipe_with(PluginEdit {
        instance_id: "bw".to_owned(),
        plugin_id: "rohditor.bw-mixer".to_owned(),
        contribution: "bw-mixer".to_owned(),
        plugin_version: "0.1.0".to_owned(),
        enabled: true,
        params: Default::default(),
    });
    let exported = export(&pipeline, &frame, &recipe)?;
    assert!(
        exported
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2]),
        "the default mix is grey"
    );
    assert_eq!(
        preview(&pipeline, &frame, &recipe, &CancellationToken::new())?,
        exported
    );
    Ok(())
}
