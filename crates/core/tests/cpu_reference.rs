use rohditor_core::CpuPreviewWorkspace;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use rayon::ThreadPoolBuilder;
use rohditor_camera_profile::{CalibrationIlluminant, MatrixCalibration, MatrixCameraProfile};
use rohditor_core::{
    CancellationToken, CpuPipeline, DitherMode, ExportColorSpace, ExportImage,
    HighlightDiagnostics, OpticsService, OutputBitDepth, OutputMedium, OutputSharpening,
    OutputSharpeningStrength, OutputSize, PipelineError, PreviewOptions, RawCropPolicy,
    RenderOptions, camera_color_transform, estimate_noise_profile,
};
use rohditor_edit::{
    CameraProfileSelection, EditRecipe, HighlightMethod, NormalizedCropRect, WhiteBalance,
};
use rohditor_image::{
    BayerPattern, CameraColorMatrix, CameraMatrixOrigin, CfaColor, DisplayColorSpace,
    LinearRgbSpace, Orientation,
};
use rohditor_raw::{
    CaptureMetadata, CfaPattern, ImageRect, LevelPattern, PhotometricInterpretation, RationalValue,
    RawFileInfo, RawFrame,
};

#[test]
fn synthetic_pipeline_is_identical_with_one_and_multiple_rayon_threads()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let mut recipe = EditRecipe::default();
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.1,
        green: 1.0,
        blue: 0.9,
    };
    recipe.light.exposure_ev = 0.5;
    recipe.light.contrast = 0.25;
    recipe.color.saturation = 1.2;
    let options = RenderOptions {
        raw_crop_policy: RawCropPolicy::Recommended,
        ..RenderOptions::default()
    };
    let single_pool = ThreadPoolBuilder::new().num_threads(1).build()?;
    let multi_pool = ThreadPoolBuilder::new().num_threads(4).build()?;
    let single = single_pool.install(|| CpuPipeline::default().render(&frame, &recipe, options))?;
    let multiple =
        multi_pool.install(|| CpuPipeline::default().render(&frame, &recipe, options))?;

    assert_eq!((single.image.width(), single.image.height()), (4, 6));
    assert_eq!(single.image.data(), multiple.image.data());
    assert!(single.image.data().iter().any(|value| *value > 0));
    assert_eq!(single.memory.decoded_raw_bytes, 96);
    assert_eq!(single.memory.normalized_mosaic_bytes, 96);
    assert_eq!(single.memory.resample_intermediate_bytes, 0);
    assert_eq!(single.memory.linear_rgb_bytes, 288);
    assert_eq!(single.memory.display_rgb_bytes, 72);
    assert_eq!(single.memory.estimated_peak_bytes, 480);
    Ok(())
}

#[test]
fn user_crop_is_late_and_consistent_for_render_source_scale_and_export()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let full =
        CpuPipeline::default().render(&frame, &EditRecipe::default(), RenderOptions::default())?;
    let mut recipe = EditRecipe::default();
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.25,
        top: 0.25,
        right: 0.75,
        bottom: 0.75,
    });
    let cropped = CpuPipeline::default().render(&frame, &recipe, RenderOptions::default())?;
    assert_eq!((full.image.width(), full.image.height()), (4, 6));
    assert_eq!((cropped.image.width(), cropped.image.height()), (2, 3));
    for y in 0..cropped.image.height() {
        let source = &full.image.data()[((y + 2) * full.image.width() + 1) * 3..];
        let actual = &cropped.image.data()[y * cropped.image.width() * 3..];
        assert_eq!(&actual[..6], &source[..6]);
    }
    assert_eq!(cropped.memory.display_rgb_bytes, 18);

    let source_scale = CpuPipeline::default().render_source_scale_preview(
        &frame,
        &recipe,
        RenderOptions::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(
        (source_scale.image.width(), source_scale.image.height()),
        (cropped.image.width(), cropped.image.height())
    );
    let export = CpuPipeline::default().render_export(
        &frame,
        &recipe,
        RenderOptions::default(),
        OutputBitDepth::Sixteen,
        DitherMode::None,
        OutputSize::Original,
        None,
        ExportColorSpace::Srgb,
    )?;
    let ExportImage::Rgb16(export) = export.image else {
        panic!("requested 16-bit export");
    };
    assert_eq!((export.width(), export.height()), (2, 3));
    Ok(())
}

#[test]
fn display_p3_export_is_tagged_p3_at_every_depth_and_with_sharpening() -> Result<(), Box<dyn Error>>
{
    let frame = synthetic_rggb_frame();
    let recipe = EditRecipe::default();
    let sharpening = Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    });
    for (depth, sharpening) in [
        (OutputBitDepth::Eight, None),
        (OutputBitDepth::Sixteen, None),
        (OutputBitDepth::Eight, sharpening),
        (OutputBitDepth::Sixteen, sharpening),
    ] {
        let render = |color_space| {
            CpuPipeline::default().render_export(
                &frame,
                &recipe,
                RenderOptions::default(),
                depth,
                DitherMode::None,
                OutputSize::Original,
                sharpening,
                color_space,
            )
        };
        let srgb = render(ExportColorSpace::Srgb)?;
        let p3 = render(ExportColorSpace::DisplayP3)?;
        assert_eq!(srgb.image.color_space(), DisplayColorSpace::SRGB);
        assert_eq!(p3.image.color_space(), DisplayColorSpace::DISPLAY_P3);
        assert_eq!(
            (p3.image.width(), p3.image.height()),
            (srgb.image.width(), srgb.image.height())
        );
    }
    Ok(())
}

#[test]
fn export_resize_is_exact_after_crop_and_rotation_and_never_upscales() -> Result<(), Box<dyn Error>>
{
    let frame = synthetic_rggb_frame();
    let mut recipe = EditRecipe::default();
    recipe.geometry.orientation_override = Some(Orientation::Rotate90);
    recipe.geometry.crop = Some(NormalizedCropRect {
        left: 0.0,
        top: 0.0,
        right: 1.0,
        bottom: 0.5,
    });
    let render = |size| {
        CpuPipeline::default().render_export(
            &frame,
            &recipe,
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            size,
            None,
            ExportColorSpace::Srgb,
        )
    };
    let original = render(OutputSize::Original)?;
    let (width, height) = (original.image.width(), original.image.height());
    assert_eq!((width, height), (4, 3));
    assert_eq!(original.memory.export_resize_bytes, 0);

    let resized = render(OutputSize::LongEdge { pixels: 2 })?;
    assert_eq!((resized.image.width(), resized.image.height()), (2, 2));
    assert!(resized.memory.export_resize_bytes > 0);

    let fit = render(OutputSize::Fit {
        width: 3,
        height: 1,
    })?;
    assert_eq!((fit.image.width(), fit.image.height()), (1, 1));

    // A larger target keeps the original pixels exactly.
    let larger = render(OutputSize::LongEdge { pixels: 100 })?;
    let (ExportImage::Rgb8(original), ExportImage::Rgb8(larger)) = (original.image, larger.image)
    else {
        panic!("requested 8-bit export");
    };
    assert_eq!(original.data(), larger.data());
    Ok(())
}

#[test]
fn output_sharpening_changes_pixels_but_not_size_and_is_off_by_default()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    // Strong contrast so the tiny frame has edges above the noise threshold, and darker so
    // they do not clip.
    let mut recipe = EditRecipe::default();
    recipe.light.exposure_ev = -2.0;
    recipe.light.contrast = 1.0;
    let render = |sharpening| {
        CpuPipeline::default().render_export(
            &frame,
            &recipe,
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            OutputSize::Original,
            sharpening,
            ExportColorSpace::Srgb,
        )
    };
    let off = render(None)?;
    let on = render(Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::High,
    }))?;
    assert!(off.memory.estimated_peak_bytes <= on.memory.estimated_peak_bytes);
    let (ExportImage::Rgb8(off), ExportImage::Rgb8(on)) = (off.image, on.image) else {
        panic!("requested 8-bit export");
    };
    assert_eq!((off.width(), off.height()), (on.width(), on.height()));
    assert_ne!(off.data(), on.data());
    Ok(())
}

#[test]
fn capture_sharpening_is_shared_by_source_scale_preview_and_export() -> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let pipeline = CpuPipeline::default();
    let options = PreviewOptions {
        max_long_edge: usize::MAX,
        ..PreviewOptions::default()
    };
    for method in [
        HighlightMethod::Off,
        HighlightMethod::Clip,
        HighlightMethod::Opposed,
    ] {
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = method;
        recipe.capture_sharpening.enabled = true;
        recipe.capture_sharpening.noise_protection = 0.0;
        let reconstruction = pipeline.prepare_preview_reconstruction(
            &frame,
            &recipe,
            options,
            &CancellationToken::new(),
        )?;
        assert!(reconstruction.detail().is_some());
        let reduced = pipeline.prepare_preview_reconstruction(
            &frame,
            &recipe,
            PreviewOptions {
                max_long_edge: 3,
                ..options
            },
            &CancellationToken::new(),
        )?;
        for y in 0..2 {
            for x in 0..3 {
                for c in 0..3 {
                    let full = reconstruction.image();
                    let expected = (0..2)
                        .flat_map(|dy| {
                            (0..2).map(move |dx| {
                                full.data()[(2 * y + dy) * full.row_stride() + (2 * x + dx) * 3 + c]
                            })
                        })
                        .sum::<f32>()
                        / 4.0;
                    assert!(
                        (reduced.image().data()[y * reduced.image().row_stride() + x * 3 + c]
                            - expected)
                            .abs()
                            < 1e-6
                    );
                }
            }
        }
        let base = pipeline.prepare_preview_base_from_reconstruction(
            &reconstruction,
            &recipe,
            &CancellationToken::new(),
        )?;
        let full = pipeline.render(&frame, &recipe, options.render)?;
        let preview = pipeline.render_preview(&frame, &recipe, options)?;
        assert_eq!(full.image.data(), preview.image.data());
        let source_scale = pipeline.render_source_scale_preview(
            &frame,
            &recipe,
            options.render,
            &CancellationToken::new(),
        )?;
        assert_eq!(full.image.data(), source_scale.image.data());
        assert_eq!(source_scale.detail, reconstruction.detail());
        let cached = pipeline.render_preview_from_base(
            &base,
            &recipe,
            options.render.output_policy,
            &mut CpuPreviewWorkspace::default(),
            &CancellationToken::new(),
        )?;
        assert_eq!(cached.detail, reconstruction.detail());
        assert_eq!(cached.timings.capture_sharpening, Duration::ZERO);
        assert!(full.memory.detail_scratch_bytes > 0);
        assert!(full.timings.capture_sharpening > Duration::ZERO);
        let export = pipeline.render_export(
            &frame,
            &recipe,
            options.render,
            OutputBitDepth::Eight,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )?;
        let ExportImage::Rgb8(export_image) = export.image else {
            panic!("expected 8-bit export")
        };
        assert_eq!(full.image.data(), export_image.data());
        let export16 = pipeline.render_export(
            &frame,
            &recipe,
            options.render,
            OutputBitDepth::Sixteen,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )?;
        let ExportImage::Rgb16(export16_image) = export16.image else {
            panic!("expected 16-bit export")
        };
        assert!(
            full.image
                .data()
                .iter()
                .zip(export16_image.data())
                .all(|(a, b)| (i32::from(*a) * 257 - i32::from(*b)).abs() <= 129)
        );
        recipe.capture_sharpening.radius = 0.8;
        assert!(
            pipeline
                .prepare_preview_base_from_reconstruction(
                    &reconstruction,
                    &recipe,
                    &CancellationToken::new()
                )
                .is_err()
        );
        assert!(
            pipeline
                .render_preview_from_base(
                    &base,
                    &recipe,
                    options.render.output_policy,
                    &mut CpuPreviewWorkspace::default(),
                    &CancellationToken::new()
                )
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn preview_pipeline_reconstructs_full_crop_before_area_reduction() -> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let result = CpuPipeline::default().render_preview(
        &frame,
        &EditRecipe::default(),
        PreviewOptions {
            render: RenderOptions::default(),
            max_long_edge: 3,
        },
    )?;

    // The recommended crop is 6x4 and the fixture is rotated 270 degrees.
    assert_eq!((result.image.width(), result.image.height()), (2, 3));
    assert_eq!(result.memory.normalized_mosaic_bytes, 96);
    assert_eq!(result.memory.resample_intermediate_bytes, 144);
    assert_eq!(result.memory.linear_rgb_bytes, 72);
    assert_eq!(result.memory.display_rgb_bytes, 18);
    assert_eq!(result.memory.decoded_raw_bytes, 96);
    assert_eq!(result.memory.estimated_peak_bytes, 528);
    Ok(())
}

#[test]
fn unbounded_preview_target_falls_back_to_the_full_crop_without_size_overflow()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let result = CpuPipeline::default().render_preview(
        &frame,
        &EditRecipe::default(),
        PreviewOptions {
            render: RenderOptions::default(),
            max_long_edge: usize::MAX,
        },
    )?;
    assert_eq!((result.image.width(), result.image.height()), (4, 6));
    Ok(())
}

#[test]
fn reusable_preview_base_matches_direct_render_and_rejects_stale_white_balance()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let options = PreviewOptions {
        render: RenderOptions::default(),
        max_long_edge: 3,
    };
    let base_recipe = EditRecipe::default();
    let base = CpuPipeline::default().prepare_preview_base(
        &frame,
        &base_recipe,
        options,
        &CancellationToken::new(),
    )?;
    assert_eq!(base.image().space(), LinearRgbSpace::Rec2020D65);
    assert_eq!((base.image().width(), base.image().height()), (3, 2));

    let mut adjusted = base_recipe.clone();
    adjusted.light.exposure_ev = 0.75;
    adjusted.light.contrast = 0.2;
    adjusted.color.saturation = 1.3;
    let reused = CpuPipeline::default().render_preview_from_base(
        &base,
        &adjusted,
        options.render.output_policy,
        &mut CpuPreviewWorkspace::default(),
        &CancellationToken::new(),
    )?;
    let direct = CpuPipeline::default().render_preview(&frame, &adjusted, options)?;
    assert_eq!(reused.image, direct.image);
    assert_eq!(
        reused.memory.estimated_peak_bytes,
        direct.memory.estimated_peak_bytes
    );

    let mut stale = adjusted;
    stale.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.1,
        green: 1.0,
        blue: 0.9,
    };
    assert!(
        CpuPipeline::default()
            .render_preview_from_base(
                &base,
                &stale,
                options.render.output_policy,
                &mut CpuPreviewWorkspace::default(),
                &CancellationToken::new()
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn split_reconstruction_and_color_stages_match_the_combined_preview_base()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let options = PreviewOptions {
        max_long_edge: 3,
        ..PreviewOptions::default()
    };
    let recipe = EditRecipe::default();
    let reconstructed = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    let split = CpuPipeline::default().prepare_preview_base_from_reconstruction(
        &reconstructed,
        &recipe,
        &CancellationToken::new(),
    )?;
    let combined = CpuPipeline::default().prepare_preview_base(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;

    assert_eq!(split.image(), combined.image());
    assert_eq!(split.timings().normalization, Duration::ZERO);
    assert_eq!(split.timings().demosaic, Duration::ZERO);
    assert_eq!(split.timings().resampling, Duration::ZERO);
    assert!(reconstructed.buffer_bytes() > 0);
    assert_eq!(reconstructed.image().space(), LinearRgbSpace::CameraNative);
    Ok(())
}

#[test]
fn selected_matrix_profile_is_used_by_preview_split_and_export() -> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let mut recipe = EditRecipe::default();
    recipe.color.camera_profile = CameraProfileSelection::Matrix(MatrixCameraProfile {
        format_version: 1,
        source_sha256: "a".repeat(64),
        name: "Synthetic matrix".to_owned(),
        camera_model: "Rohditor RGGB fixture".to_owned(),
        copyright: None,
        calibrations: vec![MatrixCalibration {
            illuminant: CalibrationIlluminant::D65,
            xyz_to_camera: [[1.0, 0.05, 0.0], [0.0, 1.0, 0.1], [0.02, 0.0, 1.0]],
            forward_camera_to_xyz_d50: None,
            hue_sat_map: None,
        }],
        look_table: None,
        tone_curve: None,
    });
    let options = PreviewOptions {
        max_long_edge: 3,
        ..PreviewOptions::default()
    };

    let pipeline = CpuPipeline::default();
    let direct = pipeline.render_preview(&frame, &recipe, options)?;
    let reconstructed = pipeline.prepare_preview_reconstruction(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    let split_base = pipeline.prepare_preview_base_from_reconstruction(
        &reconstructed,
        &recipe,
        &CancellationToken::new(),
    )?;
    let split = pipeline.render_preview_from_base(
        &split_base,
        &recipe,
        options.render.output_policy,
        &mut CpuPreviewWorkspace::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!(direct.image, split.image);

    let selected_export = pipeline.render_export(
        &frame,
        &recipe,
        options.render,
        OutputBitDepth::Sixteen,
        DitherMode::None,
        OutputSize::Original,
        None,
        ExportColorSpace::Srgb,
    )?;
    let automatic_export = pipeline.render_export(
        &frame,
        &EditRecipe::default(),
        options.render,
        OutputBitDepth::Sixteen,
        DitherMode::None,
        OutputSize::Original,
        None,
        ExportColorSpace::Srgb,
    )?;
    let (ExportImage::Rgb16(selected), ExportImage::Rgb16(automatic)) =
        (selected_export.image, automatic_export.image)
    else {
        panic!("requested 16-bit exports");
    };
    assert_ne!(selected.data(), automatic.data());
    Ok(())
}

#[test]
fn clip_uses_active_wb_limits_and_reaches_a_common_post_wb_ceiling() -> Result<(), Box<dyn Error>> {
    let frame = constant_normalized_frame(1.2);
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Clip;
    let options = PreviewOptions {
        render: RenderOptions {
            demosaic: rohditor_demosaic::DemosaicAlgorithm::Bilinear,
            ..RenderOptions::default()
        },
        max_long_edge: usize::MAX,
    };

    let mut off_recipe = EditRecipe::default();
    off_recipe.raw.highlights.method = HighlightMethod::Off;
    let off = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &off_recipe,
        options,
        &CancellationToken::new(),
    )?;
    assert!(off.image().data().iter().any(|value| *value > 1.0));

    let clipped = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    assert_eq!(clipped.highlight_stats().affected_sites, 24);
    assert_eq!(clipped.highlight_stats().changed_sites, 24);
    assert_eq!(clipped.highlight_stats().nominal_over_white_sites, 24);
    assert_eq!(clipped.highlight_stats().affected_by_channel, [6, 12, 6]);
    assert!(!clipped.supports_dynamic_white_balance());

    let base = CpuPipeline::default().prepare_preview_base_from_reconstruction(
        &clipped,
        &recipe,
        &CancellationToken::new(),
    )?;
    let pixel = base.image().pixel(2, 2).expect("interior pixel");
    // Issue #64: the common ceiling carries the detection safety margin, so
    // blown sites land just below nominal white, still neutral per channel.
    assert!(
        pixel.iter().all(|value| (*value - 0.987).abs() < 1.0e-5),
        "{pixel:?}"
    );
    assert_eq!(base.highlight_stats(), clipped.highlight_stats());
    Ok(())
}

#[test]
fn clip_is_invariant_to_common_white_balance_gain_scaling() -> Result<(), Box<dyn Error>> {
    let frame = constant_normalized_frame(1.2);
    let mut scaled = frame.clone();
    scaled.info.as_shot_white_balance = [Some(4.0), Some(2.0), Some(3.0), None];
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Clip;
    let options = PreviewOptions {
        render: RenderOptions {
            demosaic: rohditor_demosaic::DemosaicAlgorithm::Bilinear,
            ..RenderOptions::default()
        },
        max_long_edge: usize::MAX,
    };

    let first = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    let second = CpuPipeline::default().prepare_preview_reconstruction(
        &scaled,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    assert_eq!(first.image(), second.image());
    assert_eq!(first.highlight_stats(), second.highlight_stats());
    Ok(())
}

#[test]
fn opposed_is_camera_native_and_supports_dynamic_white_balance() -> Result<(), Box<dyn Error>> {
    let frame = constant_normalized_frame(1.2);
    let options = PreviewOptions {
        render: RenderOptions {
            demosaic: rohditor_demosaic::DemosaicAlgorithm::Bilinear,
            ..RenderOptions::default()
        },
        max_long_edge: usize::MAX,
    };
    let mut opposed = EditRecipe::default();
    opposed.raw.highlights.method = HighlightMethod::Opposed;
    opposed.raw.highlights.opposed.detection_threshold = 0.9;

    let reconstructed = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &opposed,
        options,
        &CancellationToken::new(),
    )?;
    let HighlightDiagnostics::Opposed(stats) = reconstructed.highlight_diagnostics() else {
        panic!("expected Opposed diagnostics");
    };
    assert_eq!(stats.suspected_clipped_sites, 24);
    assert_eq!(stats.reconstructed_sites, 0);
    assert_eq!(stats.fallback_sites, 24);
    assert_eq!(stats.fully_unsupported_sites, 24);
    assert!(reconstructed.supports_dynamic_white_balance());
    assert!(reconstructed.highlight_scratch_bytes() > 0);

    let mut changed_wb = opposed.clone();
    changed_wb.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.2,
        green: 1.0,
        blue: 0.8,
    };
    let reused = CpuPipeline::default().prepare_preview_base_from_reconstruction(
        &reconstructed,
        &changed_wb,
        &CancellationToken::new(),
    )?;
    let fresh = CpuPipeline::default().prepare_preview_base(
        &frame,
        &changed_wb,
        options,
        &CancellationToken::new(),
    )?;
    assert_eq!(reused.image(), fresh.image());
    assert_eq!(
        reused.highlight_diagnostics(),
        fresh.highlight_diagnostics()
    );
    Ok(())
}

#[test]
fn off_ignores_an_inactive_threshold_when_reusing_preview_stages() -> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Off;
    recipe.raw.highlights.clip.threshold = 1.25;
    let options = PreviewOptions {
        max_long_edge: 3,
        ..PreviewOptions::default()
    };

    let reconstructed = CpuPipeline::default().prepare_preview_reconstruction(
        &frame,
        &recipe,
        options,
        &CancellationToken::new(),
    )?;
    let base = CpuPipeline::default().prepare_preview_base_from_reconstruction(
        &reconstructed,
        &recipe,
        &CancellationToken::new(),
    )?;
    assert_eq!(reconstructed.highlight_stats(), Default::default());
    assert_eq!(base.highlight_stats(), Default::default());
    Ok(())
}

#[test]
fn preview_stages_return_the_typed_cancellation_error() {
    let frame = synthetic_rggb_frame();
    let cancellation = CancellationToken::new();
    cancellation.cancel();

    let error = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &frame,
            &EditRecipe::default(),
            PreviewOptions::default(),
            &cancellation,
        )
        .expect_err("cancelled work must stop before normalization");

    assert!(matches!(error, PipelineError::Cancelled));
}

#[test]
fn source_scale_preview_matches_full_output_dimensions_and_is_cancellable()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let recipe = EditRecipe::default();
    let rendered = CpuPipeline::default().render_source_scale_preview(
        &frame,
        &recipe,
        RenderOptions::default(),
        &CancellationToken::new(),
    )?;
    assert_eq!((rendered.image.width(), rendered.image.height()), (4, 6));
    assert_eq!(rendered.memory.resample_intermediate_bytes, 0);

    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let error = CpuPipeline::default()
        .render_source_scale_preview(&frame, &recipe, RenderOptions::default(), &cancellation)
        .expect_err("cancelled source-scale work must stop");
    assert!(matches!(error, PipelineError::Cancelled));
    Ok(())
}

#[test]
fn enabled_optics_rejects_active_area_crop_policy() {
    let frame = synthetic_rggb_frame();
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = rohditor_edit::LensProfileSelection::Automatic;
    recipe.capture_sharpening.enabled = true;
    let error = CpuPipeline::default()
        .render(
            &frame,
            &recipe,
            RenderOptions {
                raw_crop_policy: RawCropPolicy::ActiveArea,
                ..RenderOptions::default()
            },
        )
        .expect_err("ActiveArea must be rejected for enabled optics");
    assert!(matches!(error, PipelineError::Optics { .. }));
    assert!(error.to_string().contains("recommended RAW crop"));
}

#[test]
fn bundled_optics_plan_is_shared_by_preview_and_export() -> Result<(), Box<dyn Error>> {
    let mut frame = synthetic_rggb_frame();
    frame.info.make = "Sony".to_owned();
    frame.info.model = "ILCE-6400".to_owned();
    frame.info.clean_make = "Sony".to_owned();
    frame.info.clean_model = "Alpha 6400".to_owned();
    frame.info.capture = CaptureMetadata {
        focal_length: Some(RationalValue {
            numerator: 35,
            denominator: 1,
        }),
        aperture: Some(RationalValue {
            numerator: 28,
            denominator: 10,
        }),
        lens_make: Some("Tamron".to_owned()),
        lens_model: Some("Tamron 17-70mm F/2.8 Di III-A VC RXD".to_owned()),
        ..CaptureMetadata::default()
    };
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = rohditor_edit::LensProfileSelection::Automatic;
    let pipeline = CpuPipeline::new(Arc::new(OpticsService::load_bundled()?));
    recipe.capture_sharpening.enabled = true;

    let preview = pipeline.render(&frame, &recipe, RenderOptions::default())?;
    let provenance = preview
        .optics_provenance
        .as_ref()
        .expect("enabled optics should attach provenance");
    assert!(provenance.applied.any());
    assert!(preview.memory.optics_output_bytes > 0);
    assert!(preview.timings.optics > Duration::ZERO);
    let fit_full = pipeline.render_preview(
        &frame,
        &recipe,
        PreviewOptions {
            max_long_edge: usize::MAX,
            ..PreviewOptions::default()
        },
    )?;
    assert_eq!(preview.image.data(), fit_full.image.data());

    let export = pipeline.render_export(
        &frame,
        &recipe,
        RenderOptions::default(),
        OutputBitDepth::Eight,
        DitherMode::None,
        OutputSize::Original,
        None,
        ExportColorSpace::Srgb,
    )?;
    assert_eq!(export.optics_provenance, preview.optics_provenance);
    assert_eq!((preview.image.width(), preview.image.height()), (4, 6));
    assert_eq!((export.image.width(), export.image.height()), (4, 6));
    Ok(())
}

#[test]
fn sixteen_bit_dithered_export_is_identical_across_rayon_thread_counts()
-> Result<(), Box<dyn Error>> {
    let frame = synthetic_rggb_frame();
    let recipe = EditRecipe::default();
    let options = RenderOptions::default();
    let single_pool = ThreadPoolBuilder::new().num_threads(1).build()?;
    let multi_pool = ThreadPoolBuilder::new().num_threads(4).build()?;
    let single = single_pool.install(|| {
        CpuPipeline::default().render_export(
            &frame,
            &recipe,
            options,
            OutputBitDepth::Sixteen,
            DitherMode::Ordered8x8,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )
    })?;
    let multiple = multi_pool.install(|| {
        CpuPipeline::default().render_export(
            &frame,
            &recipe,
            options,
            OutputBitDepth::Sixteen,
            DitherMode::Ordered8x8,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
        )
    })?;
    let (ExportImage::Rgb16(single_image), ExportImage::Rgb16(multiple_image)) =
        (single.image, multiple.image)
    else {
        return Err("16-bit render returned the wrong buffer type".into());
    };

    assert_eq!(single_image.data(), multiple_image.data());
    assert_eq!(single.memory.display_rgb_bytes, 144);
    assert_eq!(single.memory.estimated_peak_bytes, 528);
    Ok(())
}

#[test]
fn missing_camera_calibration_is_an_actionable_error() {
    let mut frame = synthetic_rggb_frame();
    frame.info.color_matrices.clear();
    let error = CpuPipeline::default()
        .render(&frame, &EditRecipe::default(), RenderOptions::default())
        .expect_err("missing calibration must fail");
    assert!(error.to_string().contains("color_matrices"));
}

#[test]
fn unreasonable_cpu_working_set_is_rejected_before_image_allocation() {
    let mut frame = synthetic_rggb_frame();
    frame.info.width = 200_000;
    frame.info.height = 200_000;
    let error = CpuPipeline::default()
        .render(&frame, &EditRecipe::default(), RenderOptions::default())
        .expect_err("unreasonable working set must fail");
    assert!(matches!(
        error,
        rohditor_core::PipelineError::WorkingSetLimit { .. }
    ));
}

#[test]
fn camera_matrix_direction_maps_a_balanced_neutral_to_rec2020_white() {
    let frame = synthetic_rggb_frame();
    let transform = camera_color_transform(&frame.info).expect("valid synthetic matrix");
    let neutral = transform
        .camera_to_linear_rec2020
        .transform([1.0, 1.0, 1.0]);
    for channel in neutral {
        assert!((channel - 1.0).abs() < 2.0e-5, "{neutral:?}");
    }
}

#[test]
fn clipped_highlights_stay_white_with_a_negative_baseline_exposure() -> Result<(), Box<dyn Error>> {
    let mut frame = constant_normalized_frame(1.0);
    let render = |frame: &RawFrame| {
        CpuPipeline::default().render_preview(
            frame,
            &EditRecipe::default(),
            PreviewOptions::default(),
        )
    };
    let without = render(&frame)?.image;
    frame.info.baseline_exposure = Some(-0.8);
    assert_eq!(render(&frame)?.image, without);
    Ok(())
}

#[test]
fn the_noise_estimate_follows_the_baseline_exposure() -> Result<(), Box<dyn Error>> {
    let mut frame = synthetic_rggb_frame();
    let size = 256;
    frame.info.width = size;
    frame.info.height = size;
    frame.info.active_area = None;
    frame.info.crop_area = None;
    frame.row_stride = size;
    // Even gray that gets brighter to the right, with noise.
    let mut state = 1_u32;
    frame.mosaic = (0..size * size)
        .map(|index| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (200 + index % size + (state >> 27) as usize) as u16
        })
        .collect();
    let estimate = |frame: &RawFrame| {
        estimate_noise_profile(
            &CpuPipeline::default(),
            frame,
            &EditRecipe::default(),
            RenderOptions::default(),
        )
    };
    let plain = estimate(&frame)?.ok_or("no estimate")?;
    frame.info.baseline_exposure = Some(2.0);
    let brighter = estimate(&frame)?.ok_or("no estimate")?;
    assert!(plain.b > 0.0);
    assert_eq!((brighter.a, brighter.b), (4.0 * plain.a, 16.0 * plain.b));
    Ok(())
}

fn synthetic_rggb_frame() -> RawFrame {
    let width = 8;
    let height = 6;
    let black = [64.0_f32, 80.0, 96.0, 112.0];
    let white = [1064.0_f32, 1080.0, 1096.0, 1112.0];
    let pattern = BayerPattern::Rggb;
    let mut samples = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let phase = (y & 1) * 2 + (x & 1);
            let gradient = (x + y) as f32 / (width + height) as f32 * 0.2;
            let normalized = match pattern.color_at(x, y) {
                CfaColor::Red => 0.2 + gradient,
                CfaColor::Green => 0.35 + gradient,
                CfaColor::Blue => 0.5 + gradient,
            };
            samples
                .push((black[phase] + normalized * (white[phase] - black[phase])).round() as u16);
        }
    }

    RawFrame {
        info: RawFileInfo {
            format: "synthetic".to_owned(),
            make: "Rohditor".to_owned(),
            model: "RGGB fixture".to_owned(),
            clean_make: "Rohditor".to_owned(),
            clean_model: "RGGB fixture".to_owned(),
            source_size_bytes: 0,
            source_identity: None,
            width,
            height,
            components_per_pixel: 1,
            source_bits_per_sample: Some(16),
            decoded_bits_per_sample: 16,
            compression: None,
            active_area: Some(ImageRect {
                x: 0,
                y: 0,
                width,
                height,
            }),
            crop_area: Some(ImageRect {
                x: 2,
                y: 1,
                width: 6,
                height: 4,
            }),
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
            as_shot_white_balance: [Some(2.0), Some(1.0), Some(1.5), None],
            xyz_to_camera: [[0.0; 3]; 4],
            color_matrices: vec![CameraColorMatrix {
                illuminant: "D65".to_owned(),
                values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
                origin: CameraMatrixOrigin::DecoderDatabase,
            }],
            orientation: Orientation::Rotate270,
            capture: CaptureMetadata::default(),
            embedded_preview: None,
            embedded_lens_correction: None,
            baseline_exposure: None,
        },
        row_stride: width,
        mosaic: Arc::from(samples),
    }
}

fn constant_normalized_frame(value: f32) -> RawFrame {
    let mut frame = synthetic_rggb_frame();
    let black = [64.0_f32, 80.0, 96.0, 112.0];
    let white = [1064.0_f32, 1080.0, 1096.0, 1112.0];
    let mut samples = Vec::with_capacity(frame.info.width * frame.info.height);
    for y in 0..frame.info.height {
        for x in 0..frame.info.width {
            let phase = (y & 1) * 2 + (x & 1);
            samples.push((black[phase] + value * (white[phase] - black[phase])).round() as u16);
        }
    }
    frame.mosaic = Arc::from(samples);
    frame
}
