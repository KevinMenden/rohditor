use std::sync::{Arc, mpsc};

use rohditor_core::{CancellationToken, CpuPipeline, PreviewOptions};
use rohditor_edit::EditRecipe;
use rohditor_image::Orientation;
use rohditor_raw::{CaptureMetadata, RationalValue};
use wgpu::util::DeviceExt;

use super::*;
use crate::test_support::tolerances::{
    DEFRINGE, DEFRINGE_WITH_OPTICS, DISPLAY, OPTICS, OPTICS_COORDINATES, OPTICS_COORDINATES_PHOTO,
    OPTICS_PHOTO, SPATIAL_CAPTURE, SPATIAL_REDUCTION, Tolerance,
};
use crate::test_support::{Comparison, Measure, rgb_of_rgba};

pub(super) fn processors() -> (GpuSpatialProcessor, crate::GpuPreviewProcessor) {
    let adapter = crate::request_hardware_adapter().expect("GPU adapter");
    eprintln!("Spatial adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_limits: wgpu::Limits::default().using_resolution(adapter.limits()),
        ..Default::default()
    }))
    .expect("spatial device");
    let spatial = GpuSpatialProcessor::new(&device, &queue).expect("spatial processor");
    let preview =
        crate::GpuPreviewProcessor::new(&adapter, &device, &queue, wgpu::TextureFormat::Rgba8Unorm)
            .expect("preview processor");
    (spatial, preview)
}

#[test]
#[ignore = "requires a GPU adapter; software validates structure and numerical parity only"]
fn capture_residency_and_exact_reduction_match_cpu_without_camera_readback() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, preview_processor) = processors();
    let cpu = CpuPipeline::default();
    let frame = crate::preview::test_support::synthetic_frame(Orientation::Normal);
    let token = CancellationToken::new();
    for capture in [false, true] {
        let mut recipe = EditRecipe::default();
        recipe.capture_sharpening.enabled = capture;
        recipe.capture_sharpening.radius = 1.2;
        recipe.capture_sharpening.noise_protection = 0.0;
        let options = PreviewOptions {
            max_long_edge: 4,
            ..Default::default()
        };
        let source = cpu
            .prepare_camera_source(&frame, &recipe, options, &token)
            .expect("camera source");
        let reference = cpu
            .complete_camera_source(
                source.clone().capture_cpu(&token).expect("CPU capture"),
                &token,
            )
            .expect("CPU completion");
        let description = cpu
            .describe_spatial_completion(&source, &token)
            .expect("spatial description");
        let (resident, upload) = processor
            .upload_captured_source(&cpu, &source, &token)
            .expect("resident source");
        assert_eq!(upload.capture.readback_bytes, 0);
        let unrelated = cpu
            .prepare_camera_source(&frame, &recipe, options, &token)
            .expect("independent camera source");
        let unrelated_description = cpu
            .describe_spatial_completion(&unrelated, &token)
            .expect("independent description");
        assert!(matches!(
            processor.reduce_preview(&resident, unrelated_description, &token),
            Err(GpuPreviewError::BaseMismatch { .. })
        ));
        let (preview, metrics) = processor
            .reduce_preview(&resident, description, &token)
            .expect("GPU reduction");
        assert_eq!(metrics.readback_bytes, 4);
        let actual = rgb_of_rgba(&readback(&processor, &preview));
        let tolerance = if capture {
            SPATIAL_CAPTURE
        } else {
            SPATIAL_REDUCTION
        };
        Comparison::new(&actual, reference.image().data(), tolerance.measure)
            .located(reference.image().width(), 3)
            .assert_within(format!("spatial reduction capture={capture}"), &tolerance);

        let read = processor
            .read_reconstruction(&preview, Default::default(), &token)
            .expect("reconstruction readback");
        assert_eq!(read.image().data(), actual);
        assert_eq!(read.detail(), reference.detail());
    }

    let mut optics_frame = frame.clone();
    optics_frame.info.make = "Sony".into();
    optics_frame.info.model = "ILCE-6400".into();
    optics_frame.info.clean_make = "Sony".into();
    optics_frame.info.clean_model = "Alpha 6400".into();
    optics_frame.info.capture = CaptureMetadata {
        focal_length: Some(RationalValue {
            numerator: 35,
            denominator: 1,
        }),
        aperture: Some(RationalValue {
            numerator: 28,
            denominator: 10,
        }),
        focus_distance: Some(RationalValue {
            numerator: 10,
            denominator: 1,
        }),
        lens_make: Some("Tamron".into()),
        lens_model: Some("Tamron 17-70mm F/2.8 Di III-A VC RXD".into()),
        ..CaptureMetadata::default()
    };
    let optics_cpu = CpuPipeline::new(Arc::new(
        rohditor_core::OpticsService::load_bundled().expect("bundled optics"),
    ));
    let mut optics_recipe = EditRecipe::default();
    optics_recipe.optics.profile = rohditor_edit::LensProfileSelection::Automatic;
    let optics_options = PreviewOptions {
        max_long_edge: 4,
        ..Default::default()
    };
    let optics_source = optics_cpu
        .prepare_camera_source(&optics_frame, &optics_recipe, optics_options, &token)
        .expect("optics camera source");
    let optics_reference = optics_cpu
        .complete_camera_source(
            optics_source
                .clone()
                .capture_cpu(&token)
                .expect("CPU capture bypass"),
            &token,
        )
        .expect("CPU optics and reduction");
    let optics_description = optics_cpu
        .describe_spatial_completion(&optics_source, &token)
        .expect("optics spatial description");
    assert!(
        optics_description
            .optics()
            .provenance()
            .is_some_and(|provenance| provenance.applied.any())
    );
    let (optics_resident, _) = processor
        .upload_captured_source(&optics_cpu, &optics_source, &token)
        .expect("optics resident source");
    let (optics_preview, optics_metrics) = processor
        .reduce_preview(&optics_resident, optics_description, &token)
        .expect("GPU optics and reduction");
    assert_eq!(optics_metrics.readback_bytes, 4);
    let optics_actual = rgb_of_rgba(&readback(&processor, &optics_preview));
    Comparison::new(
        &optics_actual,
        optics_reference.image().data(),
        OPTICS.measure,
    )
    .located(optics_reference.image().width(), 3)
    .assert_within("optics reduction", &OPTICS);

    let mut recipe = EditRecipe::default();
    recipe.capture_sharpening.enabled = true;
    recipe.capture_sharpening.radius = 1.2;
    recipe.capture_sharpening.noise_protection = 0.0;
    recipe.light.exposure_ev = 0.35;
    recipe.color.saturation = 0.2;
    recipe.geometry.orientation_override = Some(Orientation::Rotate90);
    let options = PreviewOptions {
        max_long_edge: frame.info.width.max(frame.info.height),
        ..Default::default()
    };
    let source = cpu
        .prepare_camera_source(&frame, &recipe, options, &token)
        .expect("full camera source");
    let description = cpu
        .describe_spatial_completion(&source, &token)
        .expect("full spatial description");
    let camera_reference = cpu
        .complete_camera_source(
            source
                .clone()
                .capture_cpu(&token)
                .expect("full CPU capture"),
            &token,
        )
        .expect("full CPU spatial completion");
    let (resident, metrics) = processor
        .upload_captured_source(&cpu, &source, &token)
        .expect("full resident source");
    assert_eq!(metrics.capture.readback_bytes, 0);
    let (materialized, materialized_metrics) = processor
        .reduce_preview(&resident, description.clone(), &token)
        .expect("no-reduction optics materialization");
    assert_eq!(materialized_metrics.submissions, 1);
    let materialized = rgb_of_rgba(&readback(&processor, &materialized));
    Comparison::new(
        &materialized,
        camera_reference.image().data(),
        SPATIAL_CAPTURE.measure,
    )
    .located(camera_reference.image().width(), 3)
    .assert_within("no-reduction optics materialization", &SPATIAL_CAPTURE);
    let full = processor
        .full_resolution_source(&resident, description, &CancellationToken::new())
        .expect("full spatial source");
    let gpu_frame = preview_processor
        .render_spatial_full(
            &full,
            &recipe,
            rohditor_core::OutputPolicy::ClipToSrgb,
            None,
        )
        .expect("direct full display");
    let actual = preview_processor
        .readback_display(&gpu_frame)
        .expect("diagnostic display readback");
    let expected = cpu
        .render_source_scale_preview(&frame, &recipe, options.render, &token)
        .expect("CPU source-scale reference");
    assert_eq!(
        (actual.width as usize, actual.height as usize),
        (expected.image.width(), expected.image.height()),
    );
    Comparison::display(&actual, expected.image.data())
        .assert_within("direct source 1:1", &DISPLAY);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        preview_processor.render_spatial_full_cancellable(
            &full,
            &recipe,
            rohditor_core::OutputPolicy::ClipToSrgb,
            None,
            &cancelled,
        ),
        Err(GpuPreviewError::Cancelled)
    ));
}

/// Sony-like embedded curves: knots off radius 0, pincushion distortion,
/// opposite red and blue ratios, and vignetting brightening the corners.
pub(crate) fn embedded_correction() -> rohditor_raw::EmbeddedLensCorrection {
    let curve = |value: fn(f32) -> f32| rohditor_raw::RadialCurve {
        knots: (0..16)
            .map(|index| {
                let radius = (index as f32 + 0.5) / 15.0;
                [radius, value(radius)]
            })
            .collect(),
    };
    rohditor_raw::EmbeddedLensCorrection {
        source: rohditor_raw::EmbeddedCorrectionSource::SonyArw,
        frame: rohditor_raw::RadialFrame::FrameCenter,
        distortion: Some(curve(|radius| 1.0 + 0.02 * radius * radius)),
        chromatic_aberration: Some(rohditor_raw::ChromaticCurves {
            red: curve(|radius| 1.0 + 0.001 * radius),
            blue: curve(|radius| 1.0 - 0.001 * radius),
        }),
        vignetting: Some(curve(|radius| 1.0 + 0.3 * radius * radius)),
    }
}

#[test]
#[ignore = "requires a GPU adapter; software validates optics model structure only"]
fn embedded_lens_corrections_match_the_cpu_reference() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, _) = processors();
    processor.force_maximum_tile_edge(11);
    let mut frame = crate::preview::test_support::synthetic_frame(Orientation::Normal);
    frame.info.width = 57;
    frame.info.height = 43;
    frame.row_stride = 57;
    frame.mosaic = (0..57 * 43)
        .map(|index| ((index * 977 + (index / 57) * 131) % 65536) as u16)
        .collect::<Vec<_>>()
        .into();
    frame.info.embedded_lens_correction = Some(embedded_correction());
    let token = CancellationToken::new();
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = rohditor_edit::LensProfileSelection::Embedded;
    let options = PreviewOptions {
        max_long_edge: 23,
        ..Default::default()
    };
    // Embedded corrections need no Lensfun database.
    let cpu = CpuPipeline::default();
    let base_source = cpu
        .prepare_camera_source(&frame, &recipe, options, &token)
        .expect("embedded camera source");
    let (resident, _) = processor
        .upload_captured_source(&cpu, &base_source, &token)
        .expect("embedded resident source");
    for mask in 1_u8..8 {
        let mut component_recipe = recipe.clone();
        component_recipe.optics.distortion = mask & 1 != 0;
        component_recipe.optics.vignetting = mask & 2 != 0;
        component_recipe.optics.chromatic_aberration = mask & 4 != 0;
        let source = base_source
            .clone()
            .with_recipe(&component_recipe, options)
            .expect("optics-only recipe change");
        let reference = cpu
            .complete_camera_source(
                source.clone().capture_cpu(&token).expect("capture bypass"),
                &token,
            )
            .expect("CPU embedded reference");
        let description = cpu
            .describe_spatial_completion(&source, &token)
            .expect("embedded description");
        let execution = description
            .optics()
            .execution()
            .expect("enabled embedded execution");
        assert_eq!(
            execution.provenance().profile.id,
            rohditor_core::EMBEDDED_PROFILE_ID
        );
        if mask & 5 != 0 {
            qualify_coordinates(&processor, &resident, execution, &OPTICS_COORDINATES);
        }
        let (preview, _) = processor
            .reduce_preview(&resident, description, &token)
            .expect("embedded GPU completion");
        let actual = rgb_of_rgba(&readback(&processor, &preview));
        Comparison::new(&actual, reference.image().data(), OPTICS.measure)
            .located(reference.image().width(), 3)
            .assert_within(format!("embedded optics mask={mask}"), &OPTICS);
    }
}

#[test]
#[ignore = "requires a GPU adapter; software validates optics model structure only"]
fn every_optics_model_matches_the_cpu_reference_with_fractional_reduction() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, _) = processors();
    processor.force_maximum_tile_edge(11);
    let mut frame = crate::preview::test_support::synthetic_frame(Orientation::Normal);
    frame.info.width = 57;
    frame.info.height = 43;
    frame.row_stride = 57;
    frame.mosaic = (0..57 * 43)
        .map(|index| ((index * 977 + (index / 57) * 131) % 65536) as u16)
        .collect::<Vec<_>>()
        .into();
    frame.info.make = "Fixture Camera".into();
    frame.info.model = "Body".into();
    frame.info.clean_make = "Fixture Camera".into();
    frame.info.clean_model = "Body".into();
    frame.info.capture = CaptureMetadata {
        aperture: Some(RationalValue {
            numerator: 28,
            denominator: 10,
        }),
        focus_distance: Some(RationalValue {
            numerator: 10,
            denominator: 1,
        }),
        lens_make: Some("Fixture Lens".into()),
        lens_model: Some("Models".into()),
        ..CaptureMetadata::default()
    };
    let token = CancellationToken::new();
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = rohditor_edit::LensProfileSelection::Automatic;
    let options = PreviewOptions {
        max_long_edge: 23,
        ..Default::default()
    };
    for (focal, distortion, tca) in [
        (
            20_u32,
            r#"<distortion model="ptlens" focal="20" a="0.001" b="-0.002" c="0.001"/>"#,
            r#"<tca model="linear" focal="20" kr="1.001" kb="0.999"/>"#,
        ),
        (
            35,
            r#"<distortion model="poly3" focal="35" k1="0.01"/>"#,
            r#"<tca model="poly3" focal="35" vr="1.0002" br="-0.00004" cr="0.00001" vb="0.9998" bb="0.00004" cb="-0.00001"/>"#,
        ),
        (
            50,
            r#"<distortion model="poly5" focal="50" k1="0.005" k2="-0.001"/>"#,
            r#"<tca model="poly3" focal="50" vr="1.0001" br="-0.00002" vb="0.9999" bb="0.00002"/>"#,
        ),
    ] {
        let xml = format!(
            r#"<lensdatabase version="2">
<camera><maker>Fixture Camera</maker><model>Body</model><mount>Fixture Mount</mount><cropfactor>1</cropfactor></camera>
<lens><maker>Fixture Lens</maker><model>Models</model><mount>Fixture Mount</mount><cropfactor>1</cropfactor>
<focal min="{focal}" max="{focal}"/><aperture min="2.8" max="16"/><calibration>
{distortion}{tca}
<vignetting model="pa" focal="{focal}" aperture="2.8" distance="10000" k1="0.04" k2="0.004" k3="0.0004"/>
</calibration></lens></lensdatabase>"#,
        );
        let cpu = CpuPipeline::new(Arc::new(
            rohditor_core::OpticsService::from_xml(&xml).expect("fixture optics"),
        ));
        frame.info.capture.focal_length = Some(RationalValue {
            numerator: focal,
            denominator: 1,
        });
        let base_source = cpu
            .prepare_camera_source(&frame, &recipe, options, &token)
            .expect("model camera source");
        let (resident, upload) = processor
            .upload_captured_source(&cpu, &base_source, &token)
            .expect("model resident source");
        assert_eq!(upload.readback_bytes, 0);
        for mask in 0_u8..8 {
            let mut component_recipe = recipe.clone();
            component_recipe.optics.distortion = mask & 1 != 0;
            component_recipe.optics.vignetting = mask & 2 != 0;
            component_recipe.optics.chromatic_aberration = mask & 4 != 0;
            let source = base_source
                .clone()
                .with_recipe(&component_recipe, options)
                .expect("optics-only recipe change");
            let reference = cpu
                .complete_camera_source(
                    source.clone().capture_cpu(&token).expect("capture bypass"),
                    &token,
                )
                .expect("CPU model reference");
            let description = cpu
                .describe_spatial_completion(&source, &token)
                .expect("model description");
            let execution = description
                .optics()
                .execution()
                .expect("enabled model execution");
            assert_eq!(
                execution.components(),
                rohditor_core::CorrectionComponents {
                    distortion: component_recipe.optics.distortion,
                    vignetting: component_recipe.optics.vignetting,
                    chromatic_aberration: component_recipe.optics.chromatic_aberration,
                }
            );
            if mask == 7 {
                match (focal, execution.distortion(), execution.tca()) {
                    (
                        20,
                        Some(rohditor_core::DistortionModel::Ptlens { .. }),
                        Some(rohditor_core::TcaModel::Linear { .. }),
                    )
                    | (
                        35,
                        Some(rohditor_core::DistortionModel::Poly3 { .. }),
                        Some(rohditor_core::TcaModel::Poly3 { .. }),
                    )
                    | (
                        50,
                        Some(rohditor_core::DistortionModel::Poly5 { .. }),
                        Some(rohditor_core::TcaModel::Poly3 { .. }),
                    ) => {}
                    models => panic!("unexpected interpolated models: {models:?}"),
                }
                assert!(matches!(
                    execution.vignetting(),
                    Some(rohditor_core::VignettingModel::Pa { .. })
                ));
                qualify_coordinates(&processor, &resident, execution, &OPTICS_COORDINATES);
            }
            let (preview, metrics) = processor
                .reduce_preview(&resident, description, &token)
                .expect("model GPU completion");
            assert_eq!(metrics.uploaded_bytes, upload.uploaded_bytes);
            assert_eq!(metrics.readback_bytes, 4);
            let actual = rgb_of_rgba(&readback(&processor, &preview));
            Comparison::new(&actual, reference.image().data(), OPTICS.measure)
                .located(reference.image().width(), 3)
                .assert_within(format!("optics model focal={focal} mask={mask}"), &OPTICS);
        }
    }
}

#[test]
#[ignore = "requires private Sony RAW and a GPU adapter; software is not hardware qualification"]
fn private_full_resolution_optics_and_fractional_preview_parity() {
    private_optics_parity(rohditor_edit::LensProfileSelection::Automatic);
}

#[test]
#[ignore = "requires a GPU adapter and the private Sony ARW corpus"]
fn private_embedded_lens_corrections_and_fractional_preview_parity() {
    let execution = private_optics_parity(rohditor_edit::LensProfileSelection::Embedded);
    assert_eq!(
        execution.provenance().profile.id,
        rohditor_core::EMBEDDED_PROFILE_ID
    );
    assert!(execution.provenance().applied.distortion);
}

/// Correct the private Sony ARW with `selection`, and compare the GPU preview
/// and its coordinates with the CPU reference.
fn private_optics_parity(
    selection: rohditor_edit::LensProfileSelection,
) -> rohditor_core::OpticsExecution {
    use rohditor_raw::{RawDecoder, RawlerDecoder};

    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, _) = processors();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/private/DSC00851.ARW");
    let frame = RawlerDecoder::default().decode(&path).expect("private RAW");
    let cpu = CpuPipeline::new(Arc::new(
        rohditor_core::OpticsService::load_bundled().expect("bundled optics"),
    ));
    let mut recipe = EditRecipe::default();
    recipe.optics.profile = selection;
    let options = PreviewOptions {
        max_long_edge: 1001,
        ..Default::default()
    };
    let token = CancellationToken::new();
    let source = cpu
        .prepare_camera_source(&frame, &recipe, options, &token)
        .expect("private camera source");
    let description = cpu
        .describe_spatial_completion(&source, &token)
        .expect("private optics description");
    let execution = description
        .optics()
        .execution()
        .expect("private lens correction")
        .clone();
    assert!(execution.provenance().applied.any());
    eprintln!(
        "Private spatial source {:?}: {:?}",
        description.source_dimensions(),
        execution.provenance()
    );
    let reference = cpu
        .complete_camera_source(
            source.clone().capture_cpu(&token).expect("CPU capture"),
            &token,
        )
        .expect("CPU spatial reference");
    let (resident, upload) = processor
        .upload_captured_source(&cpu, &source, &token)
        .expect("private resident source");
    assert_eq!(upload.capture.readback_bytes, 0);
    qualify_coordinates(&processor, &resident, &execution, &OPTICS_COORDINATES_PHOTO);
    let (preview, metrics) = processor
        .reduce_preview(&resident, description, &token)
        .expect("private GPU reduction");
    assert_eq!(metrics.readback_bytes, 4);
    let actual = rgb_of_rgba(&readback(&processor, &preview));
    let comparison = Comparison::new(&actual, reference.image().data(), OPTICS_PHOTO.measure)
        .located(reference.image().width(), 3);
    eprintln!(
        "{}, upload={} bytes, failure readback={} bytes",
        comparison.report("private spatial preview"),
        upload.uploaded_bytes,
        metrics.readback_bytes
    );
    comparison.assert_within("private spatial preview", &OPTICS_PHOTO);
    execution
}

fn qualify_coordinates(
    processor: &GpuSpatialProcessor,
    resident: &GpuCapturedSource,
    execution: &rohditor_core::OpticsExecution,
    tolerance: &Tolerance,
) {
    let (width, height) = execution.dimensions();
    let mut points = vec![
        [0_u32, 0_u32],
        [(width - 1) as u32, 0],
        [0, (height - 1) as u32],
        [(width - 1) as u32, (height - 1) as u32],
        [(width / 2) as u32, (height / 2) as u32],
        [(width / 4) as u32, (height / 2) as u32],
        [(width * 3 / 4) as u32, (height / 3) as u32],
    ];
    // The profile's largest f32/f64 divergence is not guaranteed to be a
    // corner. Qualify a sparse interior grid without turning the private RAW
    // regression into a full-coordinate readback.
    for y in [height / 8, height * 3 / 8, height * 5 / 8, height * 7 / 8] {
        for x in [width / 8, width * 3 / 8, width * 5 / 8, width * 7 / 8] {
            points.push([x as u32, y as u32]);
        }
    }
    let shader = processor
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("optics coordinate qualification"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("spatial.wgsl"),
                    "\n",
                    include_str!("camera_planes.wgsl"),
                    "\n",
                    include_str!("coordinate_qualification.wgsl")
                )
                .into(),
            ),
        });
    let pipeline = processor
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("optics coordinate qualification"),
            layout: None,
            module: &shader,
            entry_point: Some("qualify_coordinates"),
            compilation_options: Default::default(),
            cache: None,
        });
    let input = processor
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("optics coordinate qualification points"),
            contents: bytemuck::cast_slice(&points),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let bytes = (points.len() * 3 * 2 * size_of::<f32>()) as u64;
    let output = processor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("optics coordinate qualification output"),
        size: bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let staging = processor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("optics coordinate qualification readback"),
        size: bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let optics = processor
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("optics coordinate qualification parameters"),
            contents: bytemuck::cast_slice(&super::reduction::pack_optics_parameters(
                &resident.planes.layout,
                Some(execution),
            )),
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let empty_zero = processor
        .device
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("coordinate qualification empty group zero"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[],
        });
    let empty_one = processor
        .device
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("coordinate qualification empty group one"),
            layout: &pipeline.get_bind_group_layout(1),
            entries: &[],
        });
    let optics_bindings = processor
        .device
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("coordinate qualification optics"),
            layout: &pipeline.get_bind_group_layout(2),
            entries: &[wgpu::BindGroupEntry {
                binding: 3,
                resource: optics.as_entire_binding(),
            }],
        });
    let qualification_bindings = processor
        .device
        .create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("coordinate qualification buffers"),
            layout: &pipeline.get_bind_group_layout(3),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: input.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        });
    let mut encoder = processor
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &empty_zero, &[]);
        pass.set_bind_group(1, &empty_one, &[]);
        pass.set_bind_group(2, &optics_bindings, &[]);
        pass.set_bind_group(3, &qualification_bindings, &[]);
        pass.dispatch_workgroups(1, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&output, 0, &staging, 0, bytes);
    processor.queue.submit([encoder.finish()]);
    let (sender, receiver) = mpsc::sync_channel(1);
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    processor
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("coordinate qualification wait");
    receiver
        .recv()
        .expect("coordinate map callback")
        .expect("coordinate map");
    let mapped = staging
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    let actual: &[f32] = bytemuck::cast_slice(&mapped);
    // Per point: (x, y) for each of the three channels.
    let expected: Vec<f32> = points
        .iter()
        .flat_map(|point| {
            execution
                .map_coordinates(point[0] as usize, point[1] as usize)
                .expect("CPU coordinate mapping")
                .into_iter()
                .flat_map(|(x, y)| [x, y])
        })
        .collect();
    Comparison::new(&actual[..expected.len()], &expected, tolerance.measure)
        .located(points.len(), 6)
        .assert_within(
            "optics coordinates (x = point index, channel = 2 * color + axis)",
            tolerance,
        );
    drop(mapped);
    staging.unmap();
}

pub(super) fn readback(processor: &GpuSpatialProcessor, preview: &GpuSpatialPreview) -> Vec<f32> {
    let (width, height) = preview.dimensions();
    let bytes_per_row = width * 16;
    let padded_bytes_per_row = bytes_per_row.div_ceil(256) * 256;
    let buffer = processor.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("spatial test readback"),
        size: (padded_bytes_per_row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = processor
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &preview.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bytes_per_row as u32),
                rows_per_image: Some(height as u32),
            },
        },
        wgpu::Extent3d {
            width: width as u32,
            height: height as u32,
            depth_or_array_layers: 1,
        },
    );
    processor.queue.submit([encoder.finish()]);
    let (sender, receiver) = mpsc::sync_channel(1);
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    processor
        .device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .expect("wait for readback");
    receiver.recv().expect("mapping callback").expect("mapping");
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .expect("buffer is mapped");
    let mut result = Vec::with_capacity(width * height * 4);
    for row in mapped.chunks(padded_bytes_per_row).take(height) {
        let samples: &[f32] = bytemuck::cast_slice(&row[..bytes_per_row]);
        result.extend_from_slice(samples);
    }
    drop(mapped);
    buffer.unmap();
    result
}

/// Bayer mosaic of two noisy luma edges, each with a purple band before it and
/// a green band after it. The second sits on the seam between the defringe
/// tiles' cores and is weak, with a dark line a few pixels before it, whose
/// stronger gradient suppresses that edge in the edge mask. Its green band is
/// 5 px wide, so the green coverage only partly lets it count as a fringe and
/// the coverage window crosses the seam.
pub(super) fn fringed_frame(width: usize, height: usize) -> rohditor_raw::RawFrame {
    let mut frame = crate::preview::test_support::synthetic_frame(Orientation::Normal);
    let mut state = 0x9e37_79b9_u32;
    let mut noise = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as f32 / u32::MAX as f32 - 0.5
    };
    let mosaic: Vec<u16> = (0..width * height)
        .map(|index| {
            let (x, y) = (index % width, index / width);
            let level = match x {
                0..200 => 0.12,
                200..512 => 0.5,
                _ => 0.55,
            };
            let base =
                if (506..508).contains(&x) { 0.0 } else { level } + 0.05 * y as f32 / height as f32;
            let green_width = |edge: usize| if edge == 512 { 5 } else { 3 };
            let at_edge =
                |edge: usize| (edge.saturating_sub(3)..edge, edge..edge + green_width(edge));
            let (purple, green) = (
                [200, 512].iter().any(|&e| at_edge(e).0.contains(&x)),
                [200, 512].iter().any(|&e| at_edge(e).1.contains(&x)),
            );
            let [r, g, b] = if purple {
                [base * 2.2, base * 0.2, base * 2.2]
            } else if green {
                [base * 0.5, base * 1.15, base * 0.5]
            } else {
                [base; 3]
            };
            let channel = match (y % 2, x % 2) {
                (0, 0) => r,
                (1, 1) => b,
                _ => g,
            };
            ((channel + 0.01 * noise()).clamp(0.0, 1.0) * 60_000.0) as u16
        })
        .collect();
    frame.info.width = width;
    frame.info.height = height;
    frame.row_stride = width;
    frame.mosaic = Arc::from(mosaic);
    frame
}

#[test]
#[ignore = "requires a GPU adapter; defringe on tiles that cross a seam"]
fn defringe_matches_the_cpu_across_tile_seams() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, _preview) = processors();
    let token = CancellationToken::new();
    let (width, height) = (700, 90);
    let mut with_lens = fringed_frame(width, height);
    with_lens.info.make = "Sony".into();
    with_lens.info.model = "ILCE-6400".into();
    with_lens.info.clean_make = "Sony".into();
    with_lens.info.clean_model = "Alpha 6400".into();
    with_lens.info.capture = CaptureMetadata {
        focal_length: Some(RationalValue {
            numerator: 35,
            denominator: 1,
        }),
        aperture: Some(RationalValue {
            numerator: 28,
            denominator: 10,
        }),
        focus_distance: Some(RationalValue {
            numerator: 10,
            denominator: 1,
        }),
        lens_make: Some("Tamron".into()),
        lens_model: Some("Tamron 17-70mm F/2.8 Di III-A VC RXD".into()),
        ..CaptureMetadata::default()
    };
    let cpu = CpuPipeline::new(Arc::new(
        rohditor_core::OpticsService::load_bundled().expect("bundled optics"),
    ));
    // The last case runs without the green coverage passes (green off).
    for (name, frame, optics, long_edge, green) in [
        ("no optics", fringed_frame(width, height), false, width, 1.0),
        ("with optics", with_lens.clone(), true, width, 1.0),
        ("reduced", fringed_frame(width, height), false, 350, 1.0),
        ("reduced with optics", with_lens, true, 350, 1.0),
        (
            "purple only",
            fringed_frame(width, height),
            false,
            width,
            0.0,
        ),
    ] {
        let mut recipe = EditRecipe::default();
        recipe.defringe.purple_amount = 1.0;
        recipe.defringe.green_amount = green;
        recipe.defringe.purple_hue = [250.0, 330.0];
        if optics {
            recipe.optics.profile = rohditor_edit::LensProfileSelection::Automatic;
        }
        let options = PreviewOptions {
            max_long_edge: long_edge,
            ..Default::default()
        };
        let source = cpu
            .prepare_camera_source(&frame, &recipe, options, &token)
            .expect("camera source");
        let description = cpu
            .describe_spatial_completion(&source, &token)
            .expect("spatial description");
        assert!(description.defringe_pending());
        let reference = cpu
            .complete_camera_source(source.clone().capture_cpu(&token).expect("capture"), &token)
            .expect("CPU optics, defringe and reduction");
        let untouched = {
            let mut plain = recipe.clone();
            plain.defringe = Default::default();
            let source = cpu
                .prepare_camera_source(&frame, &plain, options, &token)
                .expect("camera source");
            cpu.complete_camera_source(source.capture_cpu(&token).expect("capture"), &token)
                .expect("CPU without defringe")
        };
        let (resident, _) = processor
            .upload_captured_source(&cpu, &source, &token)
            .expect("resident source");
        if long_edge == width {
            let full = processor
                .full_resolution_source(&resident, description.clone(), &token)
                .expect("baked full-resolution source");
            assert_eq!(full.optics_provenance().is_some(), optics);
        }
        let (preview, metrics) = processor
            .reduce_preview(&resident, description, &token)
            .expect("GPU optics, defringe and reduction");
        assert!(!preview.description.defringe_pending());
        assert_eq!(
            preview.description.optics().provenance().is_some(),
            optics,
            "baked optics keep their provenance"
        );
        assert_eq!(metrics.readback_bytes, 4);
        let actual = rgb_of_rgba(&readback(&processor, &preview));
        let tolerance = if optics {
            DEFRINGE_WITH_OPTICS
        } else {
            DEFRINGE
        };
        let comparison = Comparison::new(&actual, reference.image().data(), tolerance.measure)
            .located(reference.image().width(), 3);
        let change = Comparison::new(
            reference.image().data(),
            untouched.image().data(),
            Measure::Absolute,
        );
        eprintln!(
            "{}, defringe changed up to {:e}",
            comparison.report(name),
            change.max()
        );
        change.assert(
            format_args!("{name}: defringe must visibly act"),
            change.max() > 1e-3,
        );
        comparison.assert_within(name, &tolerance);
    }
}

#[test]
#[ignore = "requires a GPU adapter; prints the cost of baking optics and defringe at 24 MP"]
fn hardware_defringe_timing_at_24mp() {
    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, _preview) = processors();
    let token = CancellationToken::new();
    let cpu = CpuPipeline::default();
    let frame = fringed_frame(6000, 4000);
    for defringe in [false, true] {
        let mut recipe = EditRecipe::default();
        recipe.defringe.purple_amount = if defringe { 1.0 } else { 0.0 };
        recipe.defringe.green_amount = if defringe { 1.0 } else { 0.0 };
        let options = PreviewOptions {
            max_long_edge: 1600,
            ..Default::default()
        };
        let source = cpu
            .prepare_camera_source(&frame, &recipe, options, &token)
            .expect("camera source");
        let description = cpu
            .describe_spatial_completion(&source, &token)
            .expect("spatial description");
        let (resident, _) = processor
            .upload_captured_source(&cpu, &source, &token)
            .expect("resident source");
        let started = std::time::Instant::now();
        let (_preview, metrics) = processor
            .reduce_preview(&resident, description, &token)
            .expect("GPU reduction");
        eprintln!(
            "defringe {defringe}: fit reduction {:?}, {} MiB",
            started.elapsed(),
            metrics.estimated_gpu_bytes >> 20
        );
    }
}

/// Source 1:1 has its own band loop and bindings, and bands that cross the frame in either
/// direction depending on the orientation.
#[test]
#[ignore = "requires a GPU adapter; mask parity on the direct full-resolution display"]
fn slow_source_scale_display_masks_match_cpu_with_orientation_and_crop() {
    use crate::masks::test_recipes::{colored_frame, mask_recipes};
    use rohditor_edit::NormalizedCropRect;

    let _guard = crate::preview::test_support::gpu_test_guard();
    let (mut processor, preview_processor) = processors();
    let cpu = CpuPipeline::default();
    let token = CancellationToken::new();
    let crops = [
        None,
        Some(NormalizedCropRect {
            left: 0.08,
            top: 0.12,
            right: 0.8,
            bottom: 0.95,
        }),
    ];
    let mut base = EditRecipe::default();
    base.raw.highlights.method = rohditor_edit::HighlightMethod::Off;
    for orientation in [
        Orientation::Normal,
        Orientation::Rotate90,
        Orientation::Transverse,
    ] {
        // Taller and wider than a display band, so every case spans several of them.
        let frame = colored_frame(401, 297, orientation);
        let options = PreviewOptions {
            max_long_edge: frame.info.width.max(frame.info.height),
            ..Default::default()
        };
        let source = cpu
            .prepare_camera_source(&frame, &base, options, &token)
            .expect("full camera source");
        let description = cpu
            .describe_spatial_completion(&source, &token)
            .expect("full spatial description");
        let (resident, _) = processor
            .upload_captured_source(&cpu, &source, &token)
            .expect("full resident source");
        let full = processor
            .full_resolution_source(&resident, description, &token)
            .expect("full spatial source");
        let reference = cpu
            .prepare_preview_base(&frame, &base, options, &CancellationToken::new())
            .expect("reference base");
        let sample = rohditor_core::sample_color_range(
            reference.image(),
            reference.source_orientation(),
            &base,
            (0.35, 0.65),
        )
        .expect("the fixture has color there");
        for (name, mut recipe) in mask_recipes(&base, sample) {
            let mut largest = 0.0_f64;
            for crop in crops {
                recipe.geometry.crop = crop;
                let gpu_frame = preview_processor
                    .render_spatial_full(
                        &full,
                        &recipe,
                        rohditor_core::OutputPolicy::ClipToSrgb,
                        None,
                    )
                    .expect("direct full display");
                let actual = preview_processor
                    .readback_display(&gpu_frame)
                    .expect("diagnostic display readback");
                let expected = cpu
                    .render_source_scale_preview(&frame, &recipe, options.render, &token)
                    .expect("CPU source-scale reference");
                assert_eq!(
                    (actual.width as usize, actual.height as usize),
                    (expected.image.width(), expected.image.height()),
                    "{name} {orientation:?} {crop:?}"
                );
                let comparison = Comparison::display(&actual, expected.image.data());
                comparison.assert_within(
                    format!("source 1:1 {name} {orientation:?} {crop:?}"),
                    &DISPLAY,
                );
                largest = largest.max(comparison.max());
            }
            eprintln!("source 1:1 {name} {orientation:?}: max {largest} codes");
        }
    }
}
