use super::*;
use crate::GpuPreviewUpload;
use crate::preview::test_support::{
    gpu_control_matrix, gpu_test_guard, neutral_recipe, synthetic_frame,
};
use rohditor_core::{
    DisplayOutput, ExportColorSpace, OutputGeometry, OutputSharpening, OutputSize,
    apply_adjustments, render_display,
};
use rohditor_edit::{LensProfileSelection, WhiteBalance};
use rohditor_image::Orientation;
use rohditor_raw::{RawDecoder, RawlerDecoder};
use std::sync::Arc;

use crate::test_support::Comparison;
use crate::test_support::tolerances::{self, CAPTURE, PREVIEW_MATCHES_EXPORT};

pub(crate) fn processor(hardware: bool) -> Option<GpuExportProcessor> {
    let adapter = crate::request_hardware_adapter().expect("GPU adapter");
    let info = adapter.get_info();
    eprintln!(
        "Export adapter: {} {:?} {:?}, driver {} {}",
        info.name, info.backend, info.device_type, info.driver, info.driver_info
    );
    if hardware && info.device_type == wgpu::DeviceType::Cpu {
        eprintln!("SKIPPED hardware export qualification: CPU rasterizer");
        return None;
    }
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .expect("export device");
    Some(GpuExportProcessor::new(&adapter, &device, &queue).expect("export pipeline"))
}

/// An undithered sRGB export at the original size from the CPU's own demosaiced source. Everything
/// after the sensor stages is the path [`GpuExportProcessor::render`] takes, so a comparison with
/// the CPU shows no sensor differences.
pub(crate) fn render_from_cpu_sensor_stages(
    gpu: &mut GpuExportProcessor,
    cpu: &CpuPipeline,
    frame: &RawFrame,
    recipe: &EditRecipe,
    depth: OutputBitDepth,
) -> ExportImage {
    let token = CancellationToken::new();
    let options = rohditor_core::PreviewOptions {
        max_long_edge: usize::MAX,
        ..Default::default()
    };
    let source = cpu
        .prepare_camera_source(frame, recipe, options, &token)
        .expect("camera source");
    let description = cpu
        .describe_spatial_completion(&source, &token)
        .expect("spatial description");
    let (resident, metrics) = gpu
        .spatial
        .upload_captured_source(cpu, &source, &token)
        .expect("resident source");
    let full = gpu
        .spatial
        .full_resolution_source(&resident, description, &token)
        .expect("full-resolution source");
    gpu.render_spatial_source(
        &full,
        recipe,
        options.render.output_policy,
        PassOutput {
            band: BandOutput::Display(depth),
            dithering: DitherMode::None,
            size: OutputSize::Original,
            sharpening: None,
            color_space: DisplayColorSpace::SRGB,
        },
        &token,
        metrics,
    )
    .expect("GPU export")
    .image
    .into_display()
}

#[test]
#[ignore = "requires a GPU adapter; an export beside a preview that fills its memory budget"]
fn a_full_preview_budget_does_not_push_an_export_off_the_gpu() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let preview = crate::memory::MemoryPool::Preview.budget();
    let free = preview.remaining().expect("the pool is within its budget");
    let _open_photo =
        crate::memory::Reservation::try_new(free, preview).expect("the rest of the preview budget");
    let mut recipe = neutral_recipe();
    recipe.noise_reduction.luminance = 0.5;
    recipe.retouch.spots = crate::preview::test_support::retouch_spots();
    for size in [OutputSize::Original, OutputSize::LongEdge { pixels: 120 }] {
        gpu.render(
            &CpuPipeline::default(),
            &textured_frame(301, 197, Orientation::Normal),
            &recipe,
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            size,
            None,
            ExportColorSpace::Srgb,
            &CancellationToken::new(),
        )
        .unwrap_or_else(|error| panic!("{size:?}: {error}"));
    }
}

#[test]
#[ignore = "requires a GPU adapter; software validates the resident export path only"]
fn optics_export_reads_back_only_final_integer_bands() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export qualification device");
    let mut frame = synthetic_frame(Orientation::Normal);
    frame.info.make = "Sony".into();
    frame.info.model = "ILCE-6400".into();
    frame.info.clean_make = "Sony".into();
    frame.info.clean_model = "Alpha 6400".into();
    frame.info.capture = rohditor_raw::CaptureMetadata {
        focal_length: Some(rohditor_raw::RationalValue {
            numerator: 35,
            denominator: 1,
        }),
        aperture: Some(rohditor_raw::RationalValue {
            numerator: 28,
            denominator: 10,
        }),
        focus_distance: Some(rohditor_raw::RationalValue {
            numerator: 10,
            denominator: 1,
        }),
        lens_make: Some("Tamron".into()),
        lens_model: Some("Tamron 17-70mm F/2.8 Di III-A VC RXD".into()),
        ..Default::default()
    };
    let cpu = CpuPipeline::new(Arc::new(
        rohditor_core::OpticsService::load_bundled().expect("bundled optics"),
    ));
    let mut recipe = neutral_recipe();
    recipe.optics.profile = LensProfileSelection::Automatic;
    recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.1,
        top: 0.15,
        right: 0.9,
        bottom: 0.85,
    });
    let token = CancellationToken::new();
    for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
        let expected = cpu
            .render_export(
                &frame,
                &recipe,
                RenderOptions::default(),
                depth,
                DitherMode::Ordered8x8,
                OutputSize::Original,
                None,
                ExportColorSpace::Srgb,
            )
            .expect("CPU optics export");
        let actual = gpu
            .render(
                &cpu,
                &frame,
                &recipe,
                RenderOptions::default(),
                depth,
                DitherMode::Ordered8x8,
                OutputSize::Original,
                None,
                ExportColorSpace::Srgb,
                &token,
            )
            .expect("resident GPU optics export");
        assert_eq!(actual.capture.readback_bytes, 0);
        assert!(actual.sensor_gpu);
        assert_eq!(
            actual.uploaded_bytes,
            (frame.info.width * frame.info.height * 2) as u64
        );
        assert_eq!(
            actual.readback_bytes,
            (actual.image.width() * actual.image.height() * 12 + 4 + 4) as u64
        );
        let comparison = Comparison::exports(&actual.image, &expected.image);
        comparison.assert_within(format!("export {depth:?}"), tolerances::export(depth));
    }
}

#[test]
#[ignore = "requires a GPU adapter; RCD sensor path through full-resolution integer export"]
fn rcd_export_matches_cpu_with_capture_and_both_gamut_policies() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("RCD export device");
    let cpu = CpuPipeline::default();
    let mut frame = synthetic_frame(Orientation::Normal);
    frame.info.width = 38;
    frame.info.height = 142;
    frame.row_stride = 38;
    frame.mosaic = (0..38 * 142)
        .map(|i| ((i * 137 + (i / 38) * 503) % 65536) as u16)
        .collect::<Vec<_>>()
        .into();
    let mut recipe = neutral_recipe();
    recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.1,
        top: 0.1,
        right: 0.9,
        bottom: 0.9,
    });
    let token = CancellationToken::new();
    for capture_on in [false, true] {
        recipe.capture_sharpening.enabled = capture_on;
        for output_policy in [OutputPolicy::ClipToSrgb, OutputPolicy::ChromaCompressToSrgb] {
            let options = RenderOptions {
                demosaic: rohditor_demosaic::DemosaicAlgorithm::Rcd,
                output_policy,
                ..Default::default()
            };
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                let expected = cpu
                    .render_export(
                        &frame,
                        &recipe,
                        options,
                        depth,
                        DitherMode::None,
                        OutputSize::Original,
                        None,
                        ExportColorSpace::Srgb,
                    )
                    .expect("CPU RCD export");
                let actual = gpu
                    .render(
                        &cpu,
                        &frame,
                        &recipe,
                        options,
                        depth,
                        DitherMode::None,
                        OutputSize::Original,
                        None,
                        ExportColorSpace::Srgb,
                        &token,
                    )
                    .expect("GPU RCD export");
                assert!(actual.sensor_gpu);
                assert_eq!(actual.capture.readback_bytes, 0);
                let comparison = Comparison::exports(&actual.image, &expected.image);
                comparison.assert_within(
                    format!("RCD capture={capture_on} {output_policy:?} {depth:?}"),
                    tolerances::export(depth),
                );
            }
        }
    }
}

/// A Display P3 export matches the CPU on the direct and the staged (resize
/// and sharpening) paths, for both gamut policies, and is tagged P3.
#[test]
#[ignore = "requires a GPU adapter; Display P3 output through full-resolution integer export"]
fn display_p3_export_matches_cpu_on_direct_and_staged_paths() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("P3 export device");
    let cpu = CpuPipeline::default();
    let mut frame = synthetic_frame(Orientation::Normal);
    frame.info.width = 38;
    frame.info.height = 142;
    frame.row_stride = 38;
    frame.mosaic = (0..38 * 142)
        .map(|i| ((i * 137 + (i / 38) * 503) % 65536) as u16)
        .collect::<Vec<_>>()
        .into();
    // Saturated colors, so P3 and sRGB gamut handling differ.
    let mut recipe = neutral_recipe();
    recipe.color.saturation = 1.6;
    let sharpening = Some(OutputSharpening {
        medium: rohditor_core::OutputMedium::Screen,
        strength: rohditor_core::OutputSharpeningStrength::Standard,
    });
    let token = CancellationToken::new();
    for (size, sharpening) in [
        (OutputSize::Original, None),
        (OutputSize::LongEdge { pixels: 101 }, sharpening),
    ] {
        for output_policy in [OutputPolicy::ClipToSrgb, OutputPolicy::ChromaCompressToSrgb] {
            let options = RenderOptions {
                output_policy,
                ..Default::default()
            };
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                let render_cpu = |color_space| {
                    cpu.render_export(
                        &frame,
                        &recipe,
                        options,
                        depth,
                        DitherMode::None,
                        size,
                        sharpening,
                        color_space,
                    )
                    .expect("CPU export")
                };
                let expected = render_cpu(ExportColorSpace::DisplayP3);
                let actual = gpu
                    .render(
                        &cpu,
                        &frame,
                        &recipe,
                        options,
                        depth,
                        DitherMode::None,
                        size,
                        sharpening,
                        ExportColorSpace::DisplayP3,
                        &token,
                    )
                    .expect("GPU P3 export");
                assert_eq!(actual.image.color_space(), DisplayColorSpace::DISPLAY_P3);
                let comparison = Comparison::exports(&actual.image, &expected.image);
                comparison.assert_within(
                    format!("P3 {size:?} {output_policy:?} {depth:?}"),
                    tolerances::export(depth),
                );
                // The fixture leaves the sRGB gamut, so the output space matters.
                let srgb = render_cpu(ExportColorSpace::Srgb);
                let space_change = Comparison::exports(&srgb.image, &expected.image);
                space_change.assert("sRGB and P3 exports must differ", space_change.max() > 0.0);
            }
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; software results do not qualify hardware"]
fn capture_bridge_precedes_reduction_and_matches_export() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("capture integration device");
    let cpu = CpuPipeline::default();
    let frame = synthetic_frame(Orientation::Rotate90);
    let token = CancellationToken::new();
    for method in [
        rohditor_edit::HighlightMethod::Off,
        rohditor_edit::HighlightMethod::Clip,
        rohditor_edit::HighlightMethod::Opposed,
    ] {
        let mut recipe = neutral_recipe();
        recipe.raw.highlights.method = method;
        recipe.capture_sharpening.enabled = true;
        recipe.capture_sharpening.radius = 1.2;
        recipe.capture_sharpening.noise_protection = 0.0;
        recipe.color.white_balance = WhiteBalance::ManualMultipliers {
            red: 1.7,
            green: 1.0,
            blue: 1.3,
        };
        for edge in [7, usize::MAX] {
            let options = rohditor_core::PreviewOptions {
                max_long_edge: edge,
                ..Default::default()
            };
            let source = cpu
                .prepare_camera_source(&frame, &recipe, options, &token)
                .expect("camera boundary");
            assert_eq!(source.image().width(), frame.info.width);
            let reference = cpu
                .complete_camera_source(
                    source.clone().capture_cpu(&token).expect("CPU capture"),
                    &token,
                )
                .expect("CPU completion");
            let (captured, metrics) = gpu.capture_source(source, &token).expect("GPU capture");
            assert!(metrics.tiles > 0);
            let actual = cpu
                .complete_camera_source(captured, &token)
                .expect("GPU completion");
            Comparison::new(
                actual.image().data(),
                reference.image().data(),
                CAPTURE.measure,
            )
            .located(actual.image().width(), 3)
            .assert_within(format!("{method:?} capture"), &CAPTURE);
            assert!(actual.matches_highlight_recipe(&recipe));
            assert!(actual.matches_capture_recipe(&recipe));
        }
        recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
            left: 0.1,
            top: 0.2,
            right: 0.9,
            bottom: 0.85,
        });
        for output_policy in [OutputPolicy::ClipToSrgb, OutputPolicy::ChromaCompressToSrgb] {
            let options = RenderOptions {
                output_policy,
                ..Default::default()
            };
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                for dither in [DitherMode::None, DitherMode::Ordered8x8] {
                    let reference = cpu
                        .render_export(
                            &frame,
                            &recipe,
                            options,
                            depth,
                            dither,
                            OutputSize::Original,
                            None,
                            ExportColorSpace::Srgb,
                        )
                        .expect("CPU export");
                    let actual = gpu
                        .render(
                            &cpu,
                            &frame,
                            &recipe,
                            options,
                            depth,
                            dither,
                            OutputSize::Original,
                            None,
                            ExportColorSpace::Srgb,
                            &token,
                        )
                        .expect("GPU export");
                    assert!(actual.capture.tiles > 0);
                    let comparison = Comparison::exports(&actual.image, &reference.image);
                    comparison.assert_within(
                        format!("{method:?} {depth:?} {output_policy:?} {dither:?}"),
                        tolerances::export(depth),
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; software execution validates structure only"]
fn slow_export_bands_precision_geometry_and_cancellation() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export qualification fixture");
    let cpu = CpuPipeline::default();
    let mut frame = synthetic_frame(Orientation::Normal);
    frame.info.width = 38;
    frame.info.height = 142;
    frame.row_stride = 38;
    frame.mosaic = (0..38 * 142)
        .map(|i| ((i * 137 + (i / 38) * 503) % 65536) as u16)
        .collect::<Vec<_>>()
        .into();
    for orientation in [
        Orientation::Normal,
        Orientation::Rotate90,
        Orientation::Rotate180,
        Orientation::HorizontalFlip,
        Orientation::VerticalFlip,
        Orientation::Transpose,
        Orientation::Transverse,
        Orientation::Rotate270,
    ] {
        for (label, mut recipe) in gpu_control_matrix() {
            recipe.geometry.orientation_override = Some(orientation);
            if label == "combined_supported" {
                recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
                    left: 0.13,
                    top: 0.07,
                    right: 0.91,
                    bottom: 0.94,
                });
            }
            let prepared = cpu
                .prepare_export_source(
                    &frame,
                    &recipe,
                    RenderOptions::default(),
                    &CancellationToken::new(),
                )
                .expect("export qualification fixture");
            assert_eq!(
                (prepared.image().width(), prepared.image().height()),
                (38, 142)
            );
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                for dither in [DitherMode::None, DitherMode::Ordered8x8] {
                    let actual = gpu
                        .render(
                            &cpu,
                            &frame,
                            &recipe,
                            RenderOptions::default(),
                            depth,
                            dither,
                            OutputSize::Original,
                            None,
                            ExportColorSpace::Srgb,
                            &CancellationToken::new(),
                        )
                        .expect("export qualification fixture");
                    let reference = cpu
                        .render_export(
                            &frame,
                            &recipe,
                            RenderOptions::default(),
                            depth,
                            dither,
                            OutputSize::Original,
                            None,
                            ExportColorSpace::Srgb,
                        )
                        .expect("export qualification fixture");
                    let comparison = Comparison::exports(&actual.image, &reference.image);
                    let (max, mean) = (comparison.max(), comparison.mean());
                    if let ExportImage::Rgb16(image) = &actual.image {
                        assert!(
                            image.data().iter().any(|sample| sample % 257 != 0),
                            "16-bit export must preserve precision beyond expanded 8-bit samples"
                        );
                    }
                    eprintln!(
                        "export {label} {orientation:?} {depth:?} {dither:?}: max={max}, mean={mean:.4}"
                    );
                    comparison.assert_within(
                        format!("export {label} {orientation:?} {depth:?} {dither:?}"),
                        tolerances::export_matrix(depth),
                    );
                    if depth == OutputBitDepth::Eight && dither == DitherMode::None {
                        let source = gpu
                            .processor
                            .upload_prepared(
                                GpuPreviewUpload::from_reconstructed_preview_for_recipe(
                                    &prepared,
                                    &recipe,
                                    &CancellationToken::new(),
                                )
                                .expect("export qualification fixture"),
                            )
                            .expect("export qualification fixture");
                        let preview = gpu
                            .processor
                            .render(&source, &recipe, OutputPolicy::ClipToSrgb, None)
                            .expect("export qualification fixture");
                        let display = gpu
                            .processor
                            .readback_display(&preview)
                            .expect("export qualification fixture");
                        let ExportImage::Rgb8(image) = &actual.image else {
                            unreachable!()
                        };
                        // The preview display against the 8-bit export as its reference.
                        Comparison::display(&display, image.data()).assert_within(
                            format!("preview display vs export {label} {orientation:?}"),
                            &PREVIEW_MATCHES_EXPORT,
                        );
                    }
                }
            }
        }
    }
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        gpu.render(
            &cpu,
            &frame,
            &neutral_recipe(),
            RenderOptions::default(),
            OutputBitDepth::Eight,
            DitherMode::None,
            OutputSize::Original,
            None,
            ExportColorSpace::Srgb,
            &cancelled
        ),
        Err(GpuPreviewError::Cancelled)
    ));
}

#[test]
#[ignore = "requires private RAW corpus and hardware GPU"]
fn private_full_resolution_export_parity() {
    private_export_parity(
        true,
        false,
        rohditor_demosaic::DemosaicAlgorithm::MalvarHeCutler,
    );
}

#[test]
#[ignore = "private full-resolution software adapter check; not hardware qualification"]
fn private_full_resolution_export_software_structure() {
    private_export_parity(
        false,
        false,
        rohditor_demosaic::DemosaicAlgorithm::MalvarHeCutler,
    );
}

#[test]
#[ignore = "private full-resolution capture plus color export; software is not hardware qualification"]
fn private_full_resolution_capture_export_software_structure() {
    private_export_parity(
        false,
        true,
        rohditor_demosaic::DemosaicAlgorithm::MalvarHeCutler,
    );
}

#[test]
#[ignore = "requires private RAW corpus and hardware GPU"]
fn private_rcd_full_resolution_export_parity() {
    private_export_parity(true, false, rohditor_demosaic::DemosaicAlgorithm::Rcd);
}

#[test]
#[ignore = "private 24 MP Sony RAW and a GPU adapter; RCD rendered output parity on software"]
fn private_rcd_full_resolution_export_software_structure() {
    private_export_parity(false, false, rohditor_demosaic::DemosaicAlgorithm::Rcd);
}

fn private_export_parity(
    hardware: bool,
    capture: bool,
    algorithm: rohditor_demosaic::DemosaicAlgorithm,
) {
    let _guard = gpu_test_guard();
    let Some(mut gpu) = processor(hardware) else {
        return;
    };
    let cpu = CpuPipeline::default();
    for name in [
        "DSC00851.ARW",
        "DSC01166.ARW",
        "DSC02382.ARW",
        "DSC03270.ARW",
        "DSC03687.ARW",
        "DSC03821.ARW",
    ] {
        if !hardware && name != "DSC00851.ARW" {
            continue;
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/private")
            .join(name);
        let frame = RawlerDecoder::default().decode(&path).expect("private RAW");
        let (_, mut recipe) = gpu_control_matrix()
            .into_iter()
            .find(|(label, _)| *label == "combined_supported")
            .expect("export qualification fixture");
        recipe.capture_sharpening.enabled = capture;
        let prepared = cpu
            .prepare_export_source(
                &frame,
                &recipe,
                RenderOptions {
                    demosaic: algorithm,
                    ..Default::default()
                },
                &CancellationToken::new(),
            )
            .expect("export qualification fixture");
        for policy in [OutputPolicy::ClipToSrgb, OutputPolicy::ChromaCompressToSrgb] {
            let base = cpu
                .prepare_preview_base_from_reconstruction(
                    &prepared,
                    &recipe,
                    &rohditor_core::CancellationToken::new(),
                )
                .expect("export qualification fixture");
            let mut linear = base.image().clone();
            drop(base);
            apply_adjustments(&mut linear, &recipe).expect("export qualification fixture");
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                let actual = gpu
                    .render(
                        &cpu,
                        &frame,
                        &recipe,
                        RenderOptions {
                            demosaic: algorithm,
                            output_policy: policy,
                            ..Default::default()
                        },
                        depth,
                        DitherMode::Ordered8x8,
                        OutputSize::Original,
                        None,
                        ExportColorSpace::Srgb,
                        &CancellationToken::new(),
                    )
                    .expect("export qualification fixture");
                assert!(actual.sensor_gpu);
                assert_eq!(actual.uploaded_bytes, 6000 * 4000 * 2);
                let geometry = OutputGeometry::new(
                    linear.width(),
                    linear.height(),
                    prepared.source_orientation(),
                    None,
                )
                .expect("export qualification fixture");
                let display_output = DisplayOutput {
                    geometry,
                    color_space: rohditor_image::DisplayColorSpace::SRGB,
                    output_policy: policy,
                    dithering: DitherMode::Ordered8x8,
                };
                let token = CancellationToken::new();
                let reference = match depth {
                    OutputBitDepth::Eight => ExportImage::Rgb8(
                        render_display(&linear, &display_output, &token)
                            .expect("export qualification fixture")
                            .0,
                    ),
                    OutputBitDepth::Sixteen => ExportImage::Rgb16(
                        render_display(&linear, &display_output, &token)
                            .expect("export qualification fixture")
                            .0,
                    ),
                };
                if algorithm == rohditor_demosaic::DemosaicAlgorithm::Rcd
                    && depth == OutputBitDepth::Eight
                    && policy == OutputPolicy::ClipToSrgb
                    && let Some(destination) = std::env::var_os("ROHDITOR_GPU_RCD_ARTIFACTS")
                {
                    let destination = std::path::PathBuf::from(destination);
                    std::fs::create_dir_all(&destination).expect("RCD review artifact directory");
                    for (label, output) in [("cpu", &reference), ("gpu", &actual.image)] {
                        let ExportImage::Rgb8(image) = output else {
                            unreachable!()
                        };
                        assert_eq!(image.row_stride(), image.width() * 3);
                        image::save_buffer(
                            destination.join(format!("{name}-{label}-rcd.png")),
                            image.data(),
                            image.width() as u32,
                            image.height() as u32,
                            image::ColorType::Rgb8,
                        )
                        .expect("RCD matched review image");
                    }
                }
                let comparison = Comparison::exports(&actual.image, &reference);
                let (max, mean) = (comparison.max(), comparison.mean());
                eprintln!(
                    "export {name} {algorithm:?} {}x{} {depth:?} {policy:?}: max={max} mean={mean:.5}, prepare={:?} upload={:?} color/readback={:?} gpu_bytes={} upload_bytes={} readback_bytes={} submissions={}",
                    actual.image.width(),
                    actual.image.height(),
                    actual.preparation.total,
                    actual.upload_time,
                    actual.color_and_readback_time,
                    actual.estimated_gpu_bytes,
                    actual.uploaded_bytes,
                    actual.readback_bytes,
                    actual.submissions
                );
                // A few edge and gamut-boundary samples may flip a discrete decision; the
                // bound is strict almost everywhere with a loose cap on the rest.
                comparison.assert_within(
                    format!("{name} {algorithm:?} {depth:?} {policy:?}"),
                    tolerances::export_photo(depth),
                );
            }
        }
    }
}

/// A frame with smooth gradients, two hard edges and grain, so resizing and
/// sharpening both have something to do.
pub(super) fn textured_frame(width: usize, height: usize, orientation: Orientation) -> RawFrame {
    let mut frame = synthetic_frame(orientation);
    frame.info.width = width;
    frame.info.height = height;
    frame.row_stride = width;
    frame.mosaic = (0..width * height)
        .map(|index| {
            let (x, y) = (index % width, index / width);
            let mut value = 9_000.0 + 25_000.0 * x as f32 / width as f32;
            value += 12_000.0 * y as f32 / height as f32;
            if x > width / 3 && x < width / 3 + 90 {
                value += 15_000.0;
            }
            if (y / 17) % 2 == 0 && x > width / 2 {
                value -= 7_000.0;
            }
            let grain = ((index as u32).wrapping_mul(2_654_435_761) >> 20) as f32 - 2_048.0;
            (value + 0.6 * grain).clamp(0.0, 65_535.0) as u16
        })
        .collect::<Vec<_>>()
        .into();
    frame
}

#[test]
#[ignore = "requires a GPU adapter; GPU resize and output sharpening against the CPU reference"]
fn resize_and_output_sharpening_match_cpu() {
    use rohditor_core::{OutputMedium, OutputSharpeningStrength};
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("staged export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let mut recipe = neutral_recipe();
    recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.05,
        top: 0.1,
        right: 0.95,
        bottom: 0.8,
    });
    let screen = OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    };
    let matte = OutputSharpening {
        medium: OutputMedium::Matte,
        strength: OutputSharpeningStrength::High,
    };
    let cases = [
        ("long edge", OutputSize::LongEdge { pixels: 100 }, None),
        (
            "fit box",
            OutputSize::Fit {
                width: 240,
                height: 77,
            },
            None,
        ),
        ("sharpen only", OutputSize::Original, Some(screen)),
        (
            "resize and sharpen",
            OutputSize::LongEdge { pixels: 150 },
            Some(matte),
        ),
        (
            "upscale sharpen",
            OutputSize::LongEdge { pixels: 400 },
            Some(screen),
        ),
    ];
    for orientation in [Orientation::Normal, Orientation::Rotate90] {
        let frame = textured_frame(301, 197, orientation);
        for (name, size, sharpening) in cases {
            for depth in [OutputBitDepth::Eight, OutputBitDepth::Sixteen] {
                for dithering in [DitherMode::None, DitherMode::Ordered8x8] {
                    let options = RenderOptions::default();
                    let expected = cpu
                        .render_export(
                            &frame,
                            &recipe,
                            options,
                            depth,
                            dithering,
                            size,
                            sharpening,
                            ExportColorSpace::Srgb,
                        )
                        .expect("CPU export");
                    let actual = gpu
                        .render(
                            &cpu,
                            &frame,
                            &recipe,
                            options,
                            depth,
                            dithering,
                            size,
                            sharpening,
                            ExportColorSpace::Srgb,
                            &token,
                        )
                        .expect("GPU export");
                    assert_eq!(
                        (actual.image.width(), actual.image.height()),
                        (expected.image.width(), expected.image.height()),
                        "{name}"
                    );
                    let comparison = Comparison::exports(&actual.image, &expected.image);
                    let label = format!("{name} {orientation:?} {depth:?} {dithering:?}");
                    eprintln!("{}", comparison.report(&label));
                    comparison.assert_within(label, tolerances::export_resized(depth));
                }
            }
        }
    }
}

#[test]
#[ignore = "requires a GPU adapter; prints CPU and GPU export times for a synthetic 24 MP frame"]
fn hardware_resize_and_sharpening_timings_at_24mp() {
    use rohditor_core::{OutputMedium, OutputSharpeningStrength};
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("staged export device");
    let cpu = CpuPipeline::default();
    let frame = textured_frame(6000, 4000, Orientation::Normal);
    let recipe = neutral_recipe();
    let sharpening = Some(OutputSharpening {
        medium: OutputMedium::Screen,
        strength: OutputSharpeningStrength::Standard,
    });
    let token = CancellationToken::new();
    for (name, size, sharpening) in [
        ("original", OutputSize::Original, None),
        ("2048 px", OutputSize::LongEdge { pixels: 2048 }, None),
        (
            "2048 px sharpened",
            OutputSize::LongEdge { pixels: 2048 },
            sharpening,
        ),
        ("original sharpened", OutputSize::Original, sharpening),
    ] {
        let started = Instant::now();
        let actual = gpu
            .render(
                &cpu,
                &frame,
                &recipe,
                RenderOptions::default(),
                OutputBitDepth::Eight,
                DitherMode::None,
                size,
                sharpening,
                ExportColorSpace::Srgb,
                &token,
            )
            .expect("GPU export");
        let gpu_time = started.elapsed();
        let started = Instant::now();
        let expected = cpu
            .render_export(
                &frame,
                &recipe,
                RenderOptions::default(),
                OutputBitDepth::Eight,
                DitherMode::None,
                size,
                sharpening,
                ExportColorSpace::Srgb,
            )
            .expect("CPU export");
        eprintln!(
            "{name}: GPU {gpu_time:?} ({} MiB GPU), CPU {:?}, max difference {}",
            actual.estimated_gpu_bytes >> 20,
            started.elapsed(),
            Comparison::exports(&actual.image, &expected.image).max(),
        );
    }
}

/// Vignette and grain in output coordinates: the full-size path and the staged resize path
/// must agree with the CPU reference, which applies them after its resize too.
#[test]
#[ignore = "requires a GPU adapter; GPU effects export against the CPU reference"]
fn effects_export_matches_cpu_at_original_and_reduced_size() {
    let _guard = gpu_test_guard();
    let mut gpu = processor(false).expect("export device");
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let mut recipe = neutral_recipe();
    recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.05,
        top: 0.1,
        right: 0.95,
        bottom: 0.8,
    });
    recipe.effects.vignette.amount = -0.8;
    recipe.effects.vignette.roundness = -0.4;
    recipe.effects.vignette.highlights = 0.5;
    recipe.effects.grain.amount = 0.7;
    recipe.effects.grain.size = 0.0;
    recipe.effects.grain.roughness = 0.6;
    let options = RenderOptions::default();
    let frame = textured_frame(301, 197, Orientation::Rotate90);
    for size in [OutputSize::Original, OutputSize::LongEdge { pixels: 100 }] {
        let expected = cpu
            .render_export(
                &frame,
                &recipe,
                options,
                OutputBitDepth::Eight,
                DitherMode::None,
                size,
                None,
                ExportColorSpace::Srgb,
            )
            .expect("CPU export");
        let actual = gpu
            .render(
                &cpu,
                &frame,
                &recipe,
                options,
                OutputBitDepth::Eight,
                DitherMode::None,
                size,
                None,
                ExportColorSpace::Srgb,
                &token,
            )
            .expect("GPU export");
        let comparison = Comparison::exports(&actual.image, &expected.image);
        let label = format!("effects {size:?}");
        eprintln!("{}", comparison.report(&label));
        comparison.assert_within(label, &tolerances::EXPORT_8_BIT);
        // The effects did something.
        let plain = cpu
            .render_export(
                &frame,
                &neutral_recipe_with_crop(&recipe),
                options,
                OutputBitDepth::Eight,
                DitherMode::None,
                size,
                None,
                ExportColorSpace::Srgb,
            )
            .expect("CPU export without effects");
        let effect = Comparison::exports(&plain.image, &expected.image);
        effect.assert(
            format_args!("effects {size:?} must visibly act (max over 20)"),
            effect.max() > 20.0,
        );
    }
}

fn neutral_recipe_with_crop(recipe: &EditRecipe) -> EditRecipe {
    EditRecipe {
        effects: Default::default(),
        ..recipe.clone()
    }
}
