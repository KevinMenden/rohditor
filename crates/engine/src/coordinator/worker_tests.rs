use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rohditor_core::{
    CancellationToken, CpuPipeline, ExportFormat, ExportSettings, JPEG_QUALITY_DEFAULT, PluginSet,
    PreviewOptions, RenderOptions,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::{EditRecipe, HighlightMethod, WhiteBalance};
use rohditor_raw::{RawError, RawFileInfo, RawFrame, RawSession, RawlerDecoder};

use super::super::scheduler::should_replace_preview;
use super::gpu_base_job::gpu_may_render;
use super::preview_job::develop_preview;
use super::white_balance_job::{sample_camera_native_patch, sample_white_balance_patch};
use super::*;
use crate::coordinator::fake_frame;
use crate::document::PreviewTicket;
use crate::export_metadata::ExportCredits;
use crate::export_processor::Processor;
use crate::preview_cache::PreviewCacheKeys;

#[test]
fn newer_preview_replaces_only_the_same_document() {
    let current = PreviewTicket::edited(4, 8, 8);
    assert!(should_replace_preview(
        current,
        PreviewTicket::edited(4, 9, 9)
    ));
    assert!(!should_replace_preview(
        current,
        PreviewTicket::edited(4, 7, 7)
    ));
    assert!(!should_replace_preview(
        current,
        PreviewTicket::edited(5, 9, 9)
    ));
    assert!(should_replace_preview(
        current,
        PreviewTicket::edited(4, 8, 9)
    ));
}

#[test]
fn preview_queue_keeps_only_the_newest_revision_for_one_document() {
    let frame = Arc::new(fake_frame());
    let job = |document_id, revision| PreviewJob {
        ticket: PreviewTicket::edited(document_id, revision, revision),
        photo_id: document_id,
        development: Development::Edit,
        frame: Arc::clone(&frame),
        recipe: EditRecipe::default(),
        options: PreviewOptions::default(),
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let mailbox = PreviewMailbox::default();
    let (sender, receiver) = mpsc::channel();
    for revision in 0..1_000 {
        mailbox
            .queue(job(4, revision), &sender)
            .expect("worker wake should remain connected");
    }

    assert!(matches!(
        receiver.try_recv(),
        Ok(WorkerRequest::PreviewAvailable)
    ));
    assert!(receiver.try_recv().is_err());
    let (selected, _) = mailbox
        .take()
        .expect("newest preview should remain pending");
    assert_eq!(selected.job.ticket.revision, 999);
    let stats = mailbox.stats();
    assert_eq!(stats.requested, 1_000);
    assert_eq!(stats.coalesced, 999);
    assert!(stats.active);
    assert!(!stats.pending);
}

#[test]
fn a_newer_preview_cancels_the_active_revision() {
    let frame = Arc::new(fake_frame());
    let job = |revision| PreviewJob {
        ticket: PreviewTicket::edited(4, revision, revision),
        photo_id: 4,
        development: Development::Edit,
        frame: Arc::clone(&frame),
        recipe: EditRecipe::default(),
        options: PreviewOptions::default(),
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let mailbox = PreviewMailbox::default();
    let (sender, receiver) = mpsc::channel();
    mailbox.queue(job(1), &sender).expect("queue active job");
    assert!(matches!(
        receiver.recv(),
        Ok(WorkerRequest::PreviewAvailable)
    ));
    let (active, _) = mailbox.take().expect("active preview");

    mailbox.queue(job(2), &sender).expect("queue replacement");

    assert!(active.cancellation.is_cancelled());
    assert!(matches!(
        receiver.try_recv(),
        Ok(WorkerRequest::PreviewAvailable)
    ));
    let stats = mailbox.stats();
    assert_eq!(stats.cancellation_requests, 1);
    assert!(stats.pending);

    mailbox.finish(active.job.ticket, PreviewCompletion::Cancelled);
    let (replacement, _) = mailbox.take().expect("replacement should run next");
    assert_eq!(replacement.job.ticket.revision, 2);
}

#[test]
fn local_adjustment_edits_reuse_the_demosaiced_preview_base() {
    use rohditor_edit::{
        LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint, MaskShape,
    };

    let frame = Arc::new(fake_frame());
    let options = PreviewOptions::default();
    let mut cache = PreviewCache::default();
    let mut base_recipe = EditRecipe::default();
    base_recipe.raw.highlights.method = HighlightMethod::Off;
    let masked = |ev: f32| {
        let mut recipe = base_recipe.clone();
        recipe.local.layers.push(MaskLayer {
            refine: Default::default(),
            id: 3,
            name: "Left".to_owned(),
            enabled: true,
            opacity: 1.0,
            components: vec![MaskComponent {
                mode: MaskMode::Add,
                invert: false,
                shape: MaskShape::Linear(LinearGradient {
                    start: MaskPoint { x: 0.2, y: 0.5 },
                    end: MaskPoint { x: 0.8, y: 0.5 },
                }),
            }],
            settings: LocalSettings {
                exposure_ev: ev,
                ..LocalSettings::default()
            },
        });
        recipe
    };
    let develop = |revision: u64, recipe: EditRecipe, cache: &mut PreviewCache| {
        let job = PreviewJob {
            ticket: PreviewTicket::edited(11, revision, revision),
            photo_id: 11,
            development: Development::Edit,
            frame: Arc::clone(&frame),
            recipe,
            options,
            plugins: PluginSet::default(),
            backend: PreviewBackend::Cpu,
            resolution: PreviewResolution::Fit,
        };
        let keys = PreviewCacheKeys::new(11, &frame, &job.recipe, options);
        let hits = cache.prepare(&keys, &frame);
        let result = develop_preview(
            &job,
            options,
            &keys,
            hits,
            &CancellationToken::new(),
            &CpuPipeline::default(),
            cache,
        )
        .expect("preview develops");
        (hits, result)
    };

    let (first_hits, first) = develop(0, base_recipe.clone(), &mut cache);
    assert!(!first_hits.demosaiced);
    // Adding a mask is an adjustment-stage edit: the base is reused and the image changes.
    let (added_hits, added) = develop(1, masked(1.0), &mut cache);
    assert!(added_hits.demosaiced && !added_hits.adjusted);
    assert_ne!(first.0, added.0);
    assert_eq!(added.2.timings.demosaic, Duration::ZERO);
    assert_eq!(added.2.timings.normalization, Duration::ZERO);
    assert!(added.2.workspace_reused);
    // Moving the mask slider must not be served from the previous adjusted image.
    let (moved_hits, moved) = develop(2, masked(-1.0), &mut cache);
    assert!(moved_hits.demosaiced && !moved_hits.adjusted);
    assert_ne!(added.0, moved.0);
    assert_eq!(moved.2.timings.demosaic, Duration::ZERO);
    // Removing it returns to the unmasked image through the same base.
    let (removed_hits, removed) = develop(3, base_recipe.clone(), &mut cache);
    assert!(removed_hits.demosaiced);
    assert_eq!(removed.0, first.0);
}

/// A recipe with one active mask layer (id 3): full effect on the left, none on the right.
fn recipe_with_mask_layer() -> EditRecipe {
    use rohditor_edit::{
        LinearGradient, LocalSettings, MaskComponent, MaskLayer, MaskMode, MaskPoint, MaskShape,
    };

    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Off;
    recipe.local.layers.push(MaskLayer {
        refine: Default::default(),
        id: 3,
        name: "Left".to_owned(),
        enabled: true,
        opacity: 1.0,
        components: vec![MaskComponent {
            mode: MaskMode::Add,
            invert: false,
            shape: MaskShape::Linear(LinearGradient {
                start: MaskPoint { x: 0.2, y: 0.5 },
                end: MaskPoint { x: 0.8, y: 0.5 },
            }),
        }],
        settings: LocalSettings {
            exposure_ev: 1.0,
            ..LocalSettings::default()
        },
    });
    recipe
}

#[test]
fn masks_render_on_the_gpu_unless_their_brushes_would_exhaust_it() {
    let mut recipe = recipe_with_mask_layer();
    assert!(gpu_may_render(&EditRecipe::default()));
    assert!(gpu_may_render(&recipe));
    let brush = rohditor_edit::MaskComponent {
        mode: rohditor_edit::MaskMode::Add,
        invert: false,
        shape: rohditor_edit::MaskShape::Brush(rohditor_edit::BrushMask::default()),
    };
    recipe.local.layers[0].components = vec![brush; 17];
    assert!(!gpu_may_render(&recipe));
}

#[test]
fn downstream_edits_reuse_the_demosaiced_preview_base() {
    let frame = Arc::new(fake_frame());
    let options = PreviewOptions::default();
    let mut cache = PreviewCache::default();
    let mut initial_recipe = EditRecipe::default();
    initial_recipe.raw.highlights.method = HighlightMethod::Off;
    initial_recipe.capture_sharpening.enabled = true;
    let initial = PreviewJob {
        ticket: PreviewTicket::edited(9, 0, 0),
        photo_id: 9,
        development: Development::Edit,
        frame: Arc::clone(&frame),
        recipe: initial_recipe.clone(),
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let initial_keys =
        PreviewCacheKeys::new(initial.ticket.document_id, &frame, &initial.recipe, options);
    let initial_hits = cache.prepare(&initial_keys, &frame);
    let first = develop_preview(
        &initial,
        options,
        &initial_keys,
        initial_hits,
        &CancellationToken::new(),
        &CpuPipeline::default(),
        &mut cache,
    )
    .expect("initial preview should build its base");

    let adjusted = PreviewJob {
        ticket: PreviewTicket::edited(9, 1, 1),
        photo_id: 9,
        development: Development::Edit,
        frame,
        recipe: {
            let mut recipe = initial_recipe;
            recipe.light.exposure_ev = 1.0;
            recipe
        },
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let adjusted_keys = PreviewCacheKeys::new(
        adjusted.ticket.document_id,
        &adjusted.frame,
        &adjusted.recipe,
        options,
    );
    let adjusted_hits = cache.prepare(&adjusted_keys, &adjusted.frame);
    assert!(adjusted_hits.decoded);
    assert!(adjusted_hits.reconstructed);
    assert!(adjusted_hits.demosaiced);
    assert!(!adjusted_hits.adjusted);
    let second = develop_preview(
        &adjusted,
        options,
        &adjusted_keys,
        adjusted_hits,
        &CancellationToken::new(),
        &CpuPipeline::default(),
        &mut cache,
    )
    .expect("downstream edit should reuse its base");

    assert_ne!(first.0, second.0);
    assert!(first.2.detail.is_some());
    assert!(first.2.timings.capture_sharpening > Duration::ZERO);
    assert_eq!(first.2.detail, second.2.detail);
    assert_eq!(second.2.timings.capture_sharpening, Duration::ZERO);
    assert_eq!(second.2.timings.normalization, Duration::ZERO);
    assert_eq!(second.2.timings.demosaic, Duration::ZERO);
    assert_eq!(second.2.timings.resampling, Duration::ZERO);
    assert_eq!(second.2.timings.color_conversion, Duration::ZERO);
    assert!(second.2.workspace_reused);

    let mut cropped_recipe = adjusted.recipe.clone();
    cropped_recipe.geometry.crop = Some(rohditor_edit::NormalizedCropRect {
        left: 0.25,
        top: 0.25,
        right: 0.75,
        bottom: 0.75,
    });
    let cropped_keys = PreviewCacheKeys::new(9, &adjusted.frame, &cropped_recipe, options);
    let cropped_hits = cache.prepare(&cropped_keys, &adjusted.frame);
    assert!(cropped_hits.decoded);
    assert!(cropped_hits.reconstructed);
    assert!(cropped_hits.demosaiced);
    assert!(!cropped_hits.adjusted);

    let mut invalid_schema_recipe = adjusted.recipe.clone();
    invalid_schema_recipe.schema_version = u32::MAX;
    let invalid_schema_keys =
        PreviewCacheKeys::new(9, &adjusted.frame, &invalid_schema_recipe, options);
    let invalid_schema_hits = cache.prepare(&invalid_schema_keys, &adjusted.frame);
    assert!(invalid_schema_hits.decoded);
    assert!(invalid_schema_hits.reconstructed);
    assert!(!invalid_schema_hits.demosaiced);
    assert!(!invalid_schema_hits.adjusted);

    let mut white_balance_recipe = EditRecipe::default();
    white_balance_recipe.raw.highlights.method = HighlightMethod::Off;
    white_balance_recipe.capture_sharpening = adjusted.recipe.capture_sharpening;
    white_balance_recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.1,
        green: 1.0,
        blue: 0.9,
    };
    let white_balance_keys =
        PreviewCacheKeys::new(9, &adjusted.frame, &white_balance_recipe, options);
    let white_balance_hits = cache.prepare(&white_balance_keys, &adjusted.frame);
    assert!(white_balance_hits.decoded);
    assert!(white_balance_hits.reconstructed);
    assert!(!white_balance_hits.demosaiced);
    assert!(!white_balance_hits.adjusted);
    let white_balance_job = PreviewJob {
        ticket: PreviewTicket::edited(9, 2, 2),
        photo_id: 9,
        development: Development::Edit,
        frame: Arc::clone(&adjusted.frame),
        recipe: white_balance_recipe,
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let white_balanced = develop_preview(
        &white_balance_job,
        options,
        &white_balance_keys,
        white_balance_hits,
        &CancellationToken::new(),
        &CpuPipeline::default(),
        &mut cache,
    )
    .expect("white balance should reuse reconstructed camera RGB");
    assert_eq!(white_balanced.2.timings.normalization, Duration::ZERO);
    assert_eq!(white_balanced.2.timings.capture_sharpening, Duration::ZERO);
    assert_eq!(white_balanced.2.detail, first.2.detail);
    assert_eq!(white_balanced.2.timings.demosaic, Duration::ZERO);
    assert_eq!(white_balanced.2.timings.resampling, Duration::ZERO);

    let alternate_options = PreviewOptions {
        render: rohditor_core::RenderOptions {
            demosaic: DemosaicAlgorithm::Rcd,
            ..options.render
        },
        ..options
    };
    let alternate_keys = PreviewCacheKeys::new(
        9,
        &adjusted.frame,
        &white_balance_job.recipe,
        alternate_options,
    );
    let alternate_hits = cache.prepare(&alternate_keys, &adjusted.frame);
    assert!(alternate_hits.decoded);
    assert!(!alternate_hits.reconstructed);
    assert!(!alternate_hits.demosaiced);
    assert!(!alternate_hits.adjusted);
}

#[test]
#[ignore = "requires a GPU adapter; spatial GPU source remains native on the shared device"]
fn gpu_preview_request_hands_a_resident_source_to_the_ui_without_cpu_display_conversion() {
    let (sender, receiver) = mpsc::channel();
    let options = PreviewOptions {
        render: RenderOptions {
            demosaic: DemosaicAlgorithm::MalvarHeCutler,
            ..RenderOptions::default()
        },
        ..PreviewOptions::default()
    };
    let job = PreviewJob {
        ticket: PreviewTicket::edited(12, 3, 3),
        photo_id: 12,
        development: Development::Edit,
        frame: Arc::new(fake_frame()),
        recipe: EditRecipe::default(),
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::GpuBase,
        resolution: PreviewResolution::Fit,
    };
    let pipeline = CpuPipeline::default();

    let _guard = crate::preview_cache::test_support::gpu_test_guard();
    let adapter = rohditor_gpu::request_hardware_adapter().expect("GPU adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("GPU device");
    let mut cache = PreviewCache::default();
    cache.configure_capture_device(adapter, device, queue, wgpu::TextureFormat::Rgba8Unorm);
    let completion = process_gpu_base(
        job,
        &EventSink::new(sender.clone(), crate::wake::noop()),
        &CancellationToken::new(),
        &pipeline,
        &mut cache,
    );
    assert_eq!(completion, PreviewCompletion::Completed);
    let events = receiver.try_iter().collect::<Vec<_>>();
    let upload = events.iter().find_map(|event| match event {
        WorkerEvent::GpuUploadReady {
            ticket,
            source,
            diagnostics,
            ..
        } if *ticket == PreviewTicket::edited(12, 3, 3) => Some((source, diagnostics)),
        _ => None,
    });
    let (source, diagnostics) =
        upload.expect("GPU preview request should return a resident source");
    assert_eq!(source.dimensions(), (4, 4));
    assert_eq!(diagnostics.algorithm, DemosaicAlgorithm::MalvarHeCutler);
    assert!(diagnostics.sensor_gpu);
    assert_eq!(diagnostics.memory.normalized_mosaic_bytes, 0);
    assert_eq!(diagnostics.memory.linear_rgb_bytes, 0);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, WorkerEvent::PreviewReady { .. }))
    );

    let source_ticket = PreviewTicket::edited(12, 4, 4);
    let completion = process_gpu_base(
        PreviewJob {
            ticket: source_ticket,
            photo_id: source_ticket.document_id,
            development: Development::Edit,
            frame: Arc::new(fake_frame()),
            recipe: EditRecipe::default(),
            options,
            plugins: PluginSet::default(),
            backend: PreviewBackend::GpuBase,
            resolution: PreviewResolution::SourceScale,
        },
        &EventSink::new(sender.clone(), crate::wake::noop()),
        &CancellationToken::new(),
        &pipeline,
        &mut cache,
    );
    assert_eq!(completion, PreviewCompletion::Completed);
    let events = receiver.try_iter().collect::<Vec<_>>();
    let source = events.iter().find_map(|event| match event {
        WorkerEvent::GpuUploadReady {
            ticket,
            source,
            diagnostics,
            ..
        } if *ticket == source_ticket => Some((source, diagnostics)),
        _ => None,
    });
    let (source, diagnostics) = source.expect("GPU Source 1:1 should remain resident");
    assert!(matches!(source.as_ref(), PreparedGpuSource::Full { .. }));
    assert_eq!(source.dimensions(), (4, 4));
    assert_eq!(diagnostics.resolution, PreviewResolution::SourceScale);
    assert!(diagnostics.sensor_gpu);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, WorkerEvent::PreviewReady { .. }))
    );
}

#[test]
fn white_balance_picker_samples_camera_native_patch_and_rejects_clipping() {
    let frame = fake_frame();
    let recipe = EditRecipe::default();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &frame,
            &recipe,
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("fixture reconstruction should succeed");
    let sample = sample_camera_native_patch(&reconstructed, &Default::default(), (0.5, 0.5))
        .expect("unclipped fixture patch should be sampleable");
    assert!(sample.iter().all(|value| value.is_finite() && *value > 0.0));

    let mut clipped = frame;
    clipped.mosaic = Arc::from(vec![u16::MAX; clipped.info.width * clipped.info.height]);
    // Issue #64: Clip now lowers blown sites below nominal white
    // (threshold x safety margin), so a Clip-processed blown patch is
    // indistinguishable from a bright-but-valid one here. The picker's
    // unclipped guard sees the post-highlight preview; judge blown sites
    // before highlight handling. A source-mask-based guard is the real
    // fix and tracked separately.
    let mut clip_off_recipe = recipe;
    clip_off_recipe.raw.highlights.method = HighlightMethod::Off;
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &clipped,
            &clip_off_recipe,
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("clipped fixture reconstruction should succeed");
    assert!(sample_camera_native_patch(&reconstructed, &Default::default(), (0.5, 0.5)).is_err());
}

#[test]
fn auto_white_balance_estimates_the_neutral_of_the_whole_photo() {
    let mut frame = fake_frame();
    let width = frame.info.width;
    // A mild cast: red a tenth below and blue a tenth above green.
    let tinted = frame
        .mosaic
        .iter()
        .enumerate()
        .map(|(index, _)| match (index / width % 2, index % width % 2) {
            (0, 0) => 27_000,
            (1, 1) => 33_000,
            _ => 30_000,
        })
        .collect::<Vec<u16>>();
    frame.mosaic = tinted.into();
    let job = WhiteBalanceSampleJob {
        ticket: PreviewTicket::edited(1, 1, 1),
        frame: Arc::new(frame),
        recipe: EditRecipe::default(),
        coordinate: None,
        options: PreviewOptions::default(),
    };
    let sample =
        sample_white_balance_patch(&job, &CpuPipeline::default(), &mut PreviewCache::default())
            .expect("a mild cast has an estimate");
    // The scene's average is the neutral, so the sample keeps the cast: less red, more blue.
    assert!(sample[0] < sample[1] && sample[1] < sample[2], "{sample:?}");
}

#[test]
#[ignore = "requires a GPU adapter; a picker next to GPU previews"]
fn a_white_balance_pick_keeps_what_the_gpu_developed_and_its_own_base() {
    let _guard = crate::preview_cache::test_support::gpu_test_guard();
    let adapter = rohditor_gpu::request_hardware_adapter().expect("GPU adapter");
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default())).expect("device");
    let mut cache = PreviewCache::default();
    cache.configure_capture_device(adapter, device, queue, wgpu::TextureFormat::Rgba8Unorm);
    let frame = Arc::new(crate::preview_cache::test_support::developable_frame());
    let pipeline = CpuPipeline::default();
    let options = PreviewOptions {
        max_long_edge: 7,
        ..Default::default()
    };
    // With Clip, the camera pixels would depend on the white balance.
    let mut recipe = EditRecipe::default();
    recipe.raw.highlights.method = HighlightMethod::Off;
    let gpu_preview = |cache: &mut PreviewCache, recipe: &EditRecipe| {
        let keys = PreviewCacheKeys::new_for_pipeline(1, &frame, recipe, options, &pipeline);
        cache.prepare(&keys, &frame);
        let token = CancellationToken::new();
        let (_, metrics) = cache
            .prepare_gpu_spatial(&pipeline, &frame, recipe, options, &keys, &token)
            .expect("GPU preview");
        assert!(metrics.sensor_gpu);
        metrics.uploaded_bytes
    };
    let pick = |cache: &mut PreviewCache, recipe: &EditRecipe| {
        let job = WhiteBalanceSampleJob {
            ticket: PreviewTicket::edited(1, 1, 1),
            frame: Arc::clone(&frame),
            recipe: recipe.clone(),
            coordinate: None,
            options,
        };
        sample_white_balance_patch(&job, &pipeline, cache)
    };

    assert_eq!(gpu_preview(&mut cache, &recipe), 13 * 9 * 2);
    let first = pick(&mut cache, &recipe);
    recipe.color.white_balance = WhiteBalance::ManualMultipliers {
        red: 1.3,
        green: 1.0,
        blue: 1.1,
    };
    let uploaded = gpu_preview(&mut cache, &recipe);
    assert_eq!(uploaded, 0, "the sensor data is not developed again");

    let keys = PreviewCacheKeys::new_for_pipeline(1, &frame, &recipe, options, &pipeline);
    assert!(cache.prepare(&keys, &frame).reconstructed);
    assert_eq!(pick(&mut cache, &recipe), first);

    // A switch to the CPU drops what the GPU holds, and what the pick read back from it.
    cache.select_cpu();
    assert!(!cache.prepare(&keys, &frame).reconstructed);
    pick(&mut cache, &recipe).expect("a pick on the CPU");
    cache.select_cpu();
    let hits = cache.prepare(&keys, &frame);
    assert!(
        hits.reconstructed,
        "the CPU's own reconstruction stays for the next CPU preview"
    );
    assert_eq!(gpu_preview(&mut cache, &recipe), 13 * 9 * 2);
}

#[test]
fn white_balance_picker_follows_the_crop() {
    let mut frame = fake_frame();
    let width = frame.info.width;
    // Darker to the left.
    let ramp = frame.mosaic.iter().enumerate().map(|(index, value)| {
        let x = (index % width) as f32 / width as f32;
        (f32::from(*value) * (0.7 + 0.3 * x)) as u16
    });
    frame.mosaic = ramp.collect::<Vec<_>>().into();
    let reconstructed = CpuPipeline::default()
        .prepare_preview_reconstruction(
            &frame,
            &EditRecipe::default(),
            PreviewOptions::default(),
            &CancellationToken::new(),
        )
        .expect("fixture reconstruction should succeed");
    // A position is over the cropped image: the middle of the right half.
    let cropped = rohditor_edit::GeometryAdjustments {
        crop: Some(rohditor_edit::NormalizedCropRect {
            left: 0.5,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        }),
        ..Default::default()
    };
    let in_crop = sample_camera_native_patch(&reconstructed, &cropped, (0.5, 0.5));
    let in_full = sample_camera_native_patch(&reconstructed, &Default::default(), (0.75, 0.5));
    assert_eq!(in_crop, in_full);
    assert!(in_crop.is_ok());
    let centre = sample_camera_native_patch(&reconstructed, &Default::default(), (0.5, 0.5));
    assert_ne!(in_crop, centre);
}

#[test]
fn source_scale_request_returns_full_crop_and_marks_one_to_one_diagnostics() {
    let (sender, receiver) = mpsc::channel();
    let options = PreviewOptions {
        render: RenderOptions {
            demosaic: DemosaicAlgorithm::Amaze,
            ..RenderOptions::default()
        },
        ..PreviewOptions::default()
    };
    let job = PreviewJob {
        ticket: PreviewTicket::edited(13, 4, 4),
        photo_id: 13,
        development: Development::Edit,
        frame: Arc::new(fake_frame()),
        recipe: EditRecipe::default(),
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::SourceScale,
    };
    let pipeline = CpuPipeline::default();
    let completion = process_source_scale_preview(
        job,
        &EventSink::new(sender.clone(), crate::wake::noop()),
        &CancellationToken::new(),
        &pipeline,
        &mut PreviewCache::default(),
    );
    assert_eq!(completion, PreviewCompletion::Completed);
    let event = receiver
        .try_iter()
        .find_map(|event| match event {
            WorkerEvent::PreviewReady {
                resolution,
                image,
                diagnostics,
                ..
            } => Some((resolution, image, diagnostics)),
            _ => None,
        })
        .expect("source-scale preview should complete");
    assert_eq!(event.0, PreviewResolution::SourceScale);
    assert_eq!((event.1.width, event.1.height), (4, 4));
    assert_eq!(event.2.resolution, PreviewResolution::SourceScale);
    assert_eq!(event.2.algorithm, DemosaicAlgorithm::Amaze);
    assert!(event.2.cache_resident_bytes > 0);
}

fn open_job(document_id: u64) -> OpenJob {
    OpenJob {
        document_id,
        path: PathBuf::from("fixture.raw"),
        liveness: range_jobs::RangeJobControl::default().sample(document_id),
    }
}

#[test]
fn abandonment_tracks_exact_document_ids_instead_of_an_ordering_range() {
    let abandoned = HashSet::from([5_u64]);
    let request = |document_id| WorkerRequest::Open(open_job(document_id));

    assert!(!request_belongs_to_abandoned_document(
        &request(4),
        &abandoned
    ));
    assert!(request_belongs_to_abandoned_document(
        &request(5),
        &abandoned
    ));
    assert!(!request_belongs_to_abandoned_document(
        &request(6),
        &abandoned
    ));
}

#[test]
fn abandoning_a_second_document_keeps_the_first_abandoned() {
    let opens = Arc::new(AtomicUsize::new(0));
    let decoder = FailingPreviewDecoder {
        opens: Arc::clone(&opens),
        frame: fake_frame(),
    };
    let coordinator = RenderCoordinator::new_with_decoder(
        crate::wake::noop(),
        Arc::new(decoder),
        None,
        LutLibrary::default(),
    )
    .expect("worker starts");
    coordinator.abandon(1);
    coordinator.abandon(2);
    // A late request for the first closed document must still be dropped.
    coordinator
        .open(1, PathBuf::from("closed.raw"))
        .expect("request is accepted");
    coordinator
        .open(3, PathBuf::from("open.raw"))
        .expect("request is accepted");

    // Requests run in order, so once document 3 is decoded, document 1's
    // request has been handled too.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut events = Vec::new();
    while !events
        .iter()
        .any(|event| matches!(event, WorkerEvent::RawReady { document_id: 3, .. }))
    {
        assert!(Instant::now() < deadline, "document 3 never opened");
        events.extend(coordinator.try_events());
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert!(!events.iter().any(|event| matches!(
        event,
        WorkerEvent::Progress { document_id: 1, .. }
            | WorkerEvent::MetadataReady { document_id: 1, .. }
            | WorkerEvent::RawReady { document_id: 1, .. }
            | WorkerEvent::Failed { document_id: 1, .. }
    )));
}

/// Notes each step of opening a photo, and closes the document at one of them.
#[derive(Debug)]
struct ClosingSession {
    frame: RawFrame,
    documents: Arc<range_jobs::RangeJobControl>,
    close_at: &'static str,
    steps: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl ClosingSession {
    fn step(&self, name: &'static str) {
        self.steps.lock().expect("not poisoned").push(name);
        if name == self.close_at {
            self.documents.cancel_document(1);
        }
    }
}

impl RawSession for ClosingSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        self.step("probe");
        Ok(self.frame.info.clone())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        self.step("decode");
        Ok(self.frame.clone())
    }

    fn embedded_preview(&mut self) -> Result<Option<rohditor_raw::EncodedPreview>, RawError> {
        self.step("preview");
        Ok(None)
    }
}

#[derive(Debug)]
struct ClosingDecoder {
    documents: Arc<range_jobs::RangeJobControl>,
    close_at: &'static str,
    steps: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl RawDecoder for ClosingDecoder {
    fn open(&self, _path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let session = ClosingSession {
            frame: fake_frame(),
            documents: Arc::clone(&self.documents),
            close_at: self.close_at,
            steps: Arc::clone(&self.steps),
        };
        session.step("open");
        Ok(Box::new(session))
    }
}

#[test]
fn opening_stops_between_its_steps_once_the_document_is_closed() {
    let steps_when_closed_at = |close_at| {
        let documents = Arc::new(range_jobs::RangeJobControl::default());
        let steps = Arc::default();
        let decoder = ClosingDecoder {
            documents: Arc::clone(&documents),
            close_at,
            steps: Arc::clone(&steps),
        };
        let job = OpenJob {
            liveness: documents.sample(1),
            ..open_job(1)
        };
        if close_at == "waiting" {
            documents.cancel_document(1);
        }
        let (sender, _events) = mpsc::channel();
        let sink = EventSink::new(sender, crate::wake::noop());
        process_open(&job, &sink, &decoder, None);
        steps.lock().expect("not poisoned").clone()
    };
    assert_eq!(steps_when_closed_at("waiting"), [""; 0]);
    assert_eq!(steps_when_closed_at("probe"), ["open", "probe"]);
    assert_eq!(
        steps_when_closed_at("preview"),
        ["open", "probe", "preview"]
    );
    assert_eq!(
        steps_when_closed_at("never"),
        ["open", "probe", "preview", "decode"]
    );
}

/// Opens nothing before the test lets it, so that requests pile up behind the first one.
#[derive(Debug)]
struct GatedDecoder {
    gate: std::sync::Mutex<mpsc::Receiver<()>>,
    opened: Arc<std::sync::Mutex<Vec<PathBuf>>>,
    frame: RawFrame,
}

impl RawDecoder for GatedDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        let mut opened = self.opened.lock().expect("not poisoned");
        opened.push(path.to_path_buf());
        if opened.len() == 1 {
            let gate = self.gate.lock().expect("not poisoned");
            gate.recv().expect("the test opens the gate");
        }
        Ok(Box::new(FailingPreviewSession {
            path: path.to_path_buf(),
            frame: self.frame.clone(),
        }))
    }
}

#[test]
fn photos_left_while_they_wait_are_not_opened() {
    let (open_gate, gate) = mpsc::channel();
    let opened = Arc::default();
    let decoder = GatedDecoder {
        gate: std::sync::Mutex::new(gate),
        opened: Arc::clone(&opened),
        frame: fake_frame(),
    };
    let coordinator = RenderCoordinator::new_with_decoder(
        crate::wake::noop(),
        Arc::new(decoder),
        None,
        LutLibrary::default(),
    )
    .expect("worker starts");
    // Paging: each photo is left for the next one, while the first still holds up the worker.
    for document_id in 0..5 {
        if let Some(left) = u64::checked_sub(document_id, 1).filter(|left| *left > 0) {
            coordinator.abandon(left);
        }
        coordinator
            .open(document_id, PathBuf::from(format!("{document_id}.raw")))
            .expect("request is accepted");
    }
    open_gate.send(()).expect("the decoder waits");

    let deadline = Instant::now() + Duration::from_secs(10);
    while !coordinator
        .try_events()
        .any(|event| matches!(event, WorkerEvent::RawReady { document_id: 4, .. }))
    {
        assert!(Instant::now() < deadline, "the last photo never opened");
        thread::sleep(Duration::from_millis(5));
    }
    let opened = opened.lock().expect("not poisoned").clone();
    assert_eq!(opened, [PathBuf::from("0.raw"), PathBuf::from("4.raw")]);
}

#[test]
fn desktop_open_reuses_one_session_and_treats_preview_failure_as_optional() {
    let opens = Arc::new(AtomicUsize::new(0));
    let decoder = FailingPreviewDecoder {
        opens: Arc::clone(&opens),
        frame: fake_frame(),
    };
    let (sender, receiver) = mpsc::channel();
    process_open(
        &open_job(41),
        &EventSink::new(sender.clone(), crate::wake::noop()),
        &decoder,
        None,
    );
    let events = receiver.try_iter().collect::<Vec<_>>();

    assert_eq!(opens.load(Ordering::Relaxed), 1);
    assert!(events.iter().any(|event| matches!(
        event,
        WorkerEvent::MetadataReady {
            document_id: 41,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        WorkerEvent::Warning {
            document_id: 41,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        WorkerEvent::RawReady {
            document_id: 41,
            ..
        }
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, WorkerEvent::Failed { .. }))
    );
}

#[test]
fn camera_look_fit_reports_an_unreadable_preview_with_the_requested_profile() {
    let decoder = FailingPreviewDecoder {
        opens: Arc::new(AtomicUsize::new(0)),
        frame: fake_frame(),
    };
    let coordinator = RenderCoordinator::new_with_decoder(
        crate::wake::noop(),
        Arc::new(decoder),
        None,
        LutLibrary::default(),
    )
    .expect("worker starts");
    coordinator
        .fit_camera_look(
            52,
            PathBuf::from("fixture.raw"),
            Arc::new(fake_frame()),
            rohditor_edit::CameraProfileSelection::Automatic,
        )
        .expect("request is accepted");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        for event in coordinator.try_events() {
            if let WorkerEvent::CameraLookReady {
                document_id,
                camera_profile,
                result,
            } = event
            {
                assert_eq!(document_id, 52);
                assert_eq!(
                    camera_profile,
                    rohditor_edit::CameraProfileSelection::Automatic
                );
                let message = result.expect_err("a damaged preview cannot be matched");
                assert!(message.contains("embedded preview"), "{message}");
                return;
            }
        }
        assert!(Instant::now() < deadline, "no camera look result arrived");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the ignored Sony ARW corpus in testdata/private"]
fn private_camera_look_fit_runs_in_the_background() -> Result<(), Box<dyn Error>> {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC00851.ARW");
    let frame = Arc::new(RawlerDecoder::default().decode(&source)?);
    let coordinator = RenderCoordinator::new(crate::wake::noop()).map_err(std::io::Error::other)?;
    coordinator
        .fit_camera_look(
            60,
            source,
            frame,
            rohditor_edit::CameraProfileSelection::Automatic,
        )
        .map_err(std::io::Error::other)?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        for event in coordinator.try_events() {
            if let WorkerEvent::CameraLookReady { result, .. } = event {
                let look = result.map_err(std::io::Error::other)?;
                assert!(look.tone.tone.validate().is_ok());
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for the camera look".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn noise_estimate_of_a_tiny_frame_reports_no_profile() {
    let coordinator = RenderCoordinator::new(crate::wake::noop()).expect("worker starts");
    coordinator
        .estimate_noise(
            70,
            Path::new("tiny.ARW"),
            Arc::new(fake_frame()),
            RenderOptions::default(),
        )
        .expect("request is accepted");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        for event in coordinator.try_events() {
            if let WorkerEvent::NoiseProfileReady {
                document_id,
                result,
            } = event
            {
                assert_eq!(document_id, 70);
                assert_eq!(result, Ok(None), "too small to profile");
                return;
            }
        }
        assert!(Instant::now() < deadline, "no noise profile arrived");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the ignored Sony ARW corpus in testdata/private"]
fn private_noise_estimate_runs_in_the_background() -> Result<(), Box<dyn Error>> {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC01166.ARW");
    let frame = Arc::new(RawlerDecoder::default().decode(&source)?);
    let coordinator = RenderCoordinator::new(crate::wake::noop()).map_err(std::io::Error::other)?;
    coordinator
        .estimate_noise(71, &source, frame, RenderOptions::default())
        .map_err(std::io::Error::other)?;
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        for event in coordinator.try_events() {
            if let WorkerEvent::NoiseProfileReady { result, .. } = event {
                let profile = result?.ok_or("a 24 MP frame must be profiled")?;
                // ISO 2000 on this body: noisy enough for the default to act.
                assert!(profile.sigma(0.18) > 0.004, "{}", profile.sigma(0.18));
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for the noise profile".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Debug)]
struct FailingPreviewDecoder {
    opens: Arc<AtomicUsize>,
    frame: RawFrame,
}

impl RawDecoder for FailingPreviewDecoder {
    fn open(&self, path: &Path) -> Result<Box<dyn RawSession>, RawError> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        Ok(Box::new(FailingPreviewSession {
            path: path.to_path_buf(),
            frame: self.frame.clone(),
        }))
    }
}

#[derive(Debug)]
struct FailingPreviewSession {
    path: PathBuf,
    frame: RawFrame,
}

impl RawSession for FailingPreviewSession {
    fn probe(&mut self) -> Result<RawFileInfo, RawError> {
        Ok(self.frame.info.clone())
    }

    fn decode(&mut self) -> Result<RawFrame, RawError> {
        Ok(self.frame.clone())
    }

    fn embedded_preview(&mut self) -> Result<Option<rohditor_raw::EncodedPreview>, RawError> {
        Err(RawError::Corrupt {
            path: self.path.clone(),
            reason: "damaged optional JPEG".to_owned(),
        })
    }
}

#[test]
#[ignore = "requires the ignored Sony ARW corpus in testdata/private"]
fn private_worker_opens_previews_and_exports_a_recipe_snapshot() -> Result<(), Box<dyn Error>> {
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC00851.ARW");
    let destination =
        std::env::temp_dir().join(format!("rohditor-phase4-worker-{}.jpg", std::process::id()));
    if destination.exists() {
        fs::remove_file(&destination)?;
    }

    let coordinator = RenderCoordinator::new(crate::wake::noop()).map_err(std::io::Error::other)?;
    coordinator
        .open(17, source)
        .map_err(std::io::Error::other)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let frame = loop {
        let mut decoded = None;
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::RawReady {
                    document_id: 17,
                    frame,
                } => decoded = Some(frame),
                WorkerEvent::Failed { message, .. } => {
                    return Err(message.into());
                }
                _ => {}
            }
        }
        if let Some(frame) = decoded {
            break frame;
        }
        if Instant::now() >= deadline {
            return Err("timed out while decoding the private RAW".into());
        }
        thread::sleep(Duration::from_millis(10));
    };

    let snapshot = EditRecipe::default();
    coordinator
        .preview(
            PreviewTicket::edited(17, 0, 0),
            Arc::clone(&frame),
            snapshot.clone(),
            PreviewOptions::default(),
            rohditor_core::PluginSet::default(),
        )
        .map_err(std::io::Error::other)?;
    coordinator
        .export(
            17,
            23,
            0,
            destination.clone(),
            frame,
            snapshot,
            ExportSettings {
                format: ExportFormat::Jpeg {
                    quality: JPEG_QUALITY_DEFAULT,
                },
                ..ExportSettings::default()
            },
            RenderOptions::default(),
            false,
            None,
            rohditor_sidecar::PhotoId::original("photo.arw"),
            ExportCredits::default(),
            PluginSet::default(),
        )
        .map_err(std::io::Error::other)?;

    let mut preview_complete = false;
    let mut export_complete = false;
    while !(preview_complete && export_complete) {
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::PreviewReady { ticket, image, .. } => {
                    assert_eq!(ticket.revision, 0);
                    assert_eq!((image.width, image.height), (2_560, 1_707));
                    preview_complete = true;
                }
                WorkerEvent::ExportReady {
                    export_id,
                    recipe_revision,
                    report,
                    ..
                } => {
                    assert_eq!(export_id, 23);
                    assert_eq!(recipe_revision, 0);
                    assert_eq!((report.width, report.height), (6_000, 4_000));
                    export_complete = true;
                }
                WorkerEvent::Failed { message, .. } => {
                    return Err(message.into());
                }
                _ => {}
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out while running private preview/export jobs".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(destination.is_file());
    fs::remove_file(destination)?;
    Ok(())
}

#[test]
#[ignore = "requires the ignored Sony ARW corpus in testdata/private"]
fn private_cached_cpu_preview_reports_bounded_memory_and_stage_skips() -> Result<(), Box<dyn Error>>
{
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC00851.ARW");
    if !source.is_file() {
        eprintln!(
            "skipping cache measurement because {} is absent",
            source.display()
        );
        return Ok(());
    }
    let decoder = RawlerDecoder::default();
    let mut session = decoder.open(&source)?;
    let frame = Arc::new(session.decode()?);
    let options = PreviewOptions::default();
    let mut cache = PreviewCache::default();

    let initial = PreviewJob {
        ticket: PreviewTicket::edited(71, 0, 0),
        photo_id: 71,
        development: Development::Edit,
        frame: Arc::clone(&frame),
        recipe: EditRecipe::default(),
        options,
        plugins: PluginSet::default(),
        backend: PreviewBackend::Cpu,
        resolution: PreviewResolution::Fit,
    };
    let initial_keys =
        PreviewCacheKeys::new(initial.ticket.document_id, &frame, &initial.recipe, options);
    let initial_hits = cache.prepare(&initial_keys, &frame);
    let initial_started = Instant::now();
    let (initial_image, _, initial_diagnostics) = develop_preview(
        &initial,
        options,
        &initial_keys,
        initial_hits,
        &CancellationToken::new(),
        &CpuPipeline::default(),
        &mut cache,
    )?;
    let first_wall = initial_started.elapsed();
    let stable_cache_bytes = cache.resident_bytes();
    let mut cached_wall = Vec::new();

    for revision in 1..=24 {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = (revision as f32 / 24.0) * 2.0 - 1.0;
        recipe.light.contrast = revision as f32 / 48.0;
        recipe.color.saturation = 0.8 + revision as f32 / 60.0;
        let job = PreviewJob {
            ticket: PreviewTicket::edited(71, revision, revision),
            photo_id: 71,
            development: Development::Edit,
            frame: Arc::clone(&frame),
            recipe,
            options,
            plugins: PluginSet::default(),
            backend: PreviewBackend::Cpu,
            resolution: PreviewResolution::Fit,
        };
        let keys = PreviewCacheKeys::new(job.ticket.document_id, &frame, &job.recipe, options);
        let hits = cache.prepare(&keys, &frame);
        assert!(hits.decoded && hits.reconstructed && hits.demosaiced && !hits.adjusted);
        let started = Instant::now();
        let (_, _, diagnostics) = develop_preview(
            &job,
            options,
            &keys,
            hits,
            &CancellationToken::new(),
            &CpuPipeline::default(),
            &mut cache,
        )?;
        cached_wall.push(started.elapsed());
        assert_eq!(diagnostics.timings.normalization, Duration::ZERO);
        assert_eq!(diagnostics.timings.demosaic, Duration::ZERO);
        assert_eq!(diagnostics.timings.resampling, Duration::ZERO);
        assert_eq!(diagnostics.timings.color_conversion, Duration::ZERO);
        assert!(diagnostics.workspace_reused);
        assert_eq!(cache.resident_bytes(), stable_cache_bytes);
    }

    cached_wall.sort_unstable();
    let median = cached_wall[cached_wall.len() / 2];
    let worst = cached_wall.last().copied().unwrap_or(Duration::ZERO);
    eprintln!(
        "Phase 6 CPU cache measurement: {}x{}, first={:.2} ms, cached median={:.2} ms, cached max={:.2} ms, cache={:.1} MiB, render peak={:.1} MiB",
        initial_image.width(),
        initial_image.height(),
        first_wall.as_secs_f64() * 1_000.0,
        median.as_secs_f64() * 1_000.0,
        worst.as_secs_f64() * 1_000.0,
        stable_cache_bytes as f64 / 1_048_576.0,
        initial_diagnostics.memory.estimated_peak_bytes as f64 / 1_048_576.0,
    );
    Ok(())
}

/// One open of `source` as the desktop does it: decode, apply a stored noise estimate if there
/// is one, queue the first preview, then (on a miss) estimate and render again once the default
/// noise reduction changes the recipe. Returns the times to the first and to the final preview.
fn open_to_final_preview(
    source: &Path,
    cache: &crate::noise_cache::NoiseCache,
) -> Result<(Duration, Duration, bool), Box<dyn Error>> {
    let mut coordinator =
        RenderCoordinator::new(crate::wake::noop()).map_err(std::io::Error::other)?;
    coordinator.use_noise_cache(cache.clone());
    let options = PreviewOptions::default();
    let started = Instant::now();
    let deadline = started + Duration::from_secs(120);
    coordinator
        .open(1, source.to_path_buf())
        .map_err(std::io::Error::other)?;
    let frame = loop {
        let frame = coordinator
            .try_events()
            .into_iter()
            .find_map(|event| match event {
                WorkerEvent::RawReady { frame, .. } => Some(Ok(frame)),
                WorkerEvent::Failed { message, .. } => Some(Err(message)),
                _ => None,
            });
        if let Some(frame) = frame {
            break frame?;
        }
        assert!(Instant::now() < deadline, "the RAW never decoded");
        thread::sleep(Duration::from_millis(2));
    };
    let stored = coordinator.cached_noise_profile(source, &frame, options.render);
    let hit = stored.is_some();
    let recipe = |profile: Option<&rohditor_core::NoiseProfile>| {
        rohditor_core::with_default_noise_reduction(EditRecipe::default(), profile)
    };
    coordinator
        .preview(
            PreviewTicket::edited(1, 0, 0),
            Arc::clone(&frame),
            recipe(stored.flatten().as_ref()),
            options,
            rohditor_core::PluginSet::default(),
        )
        .map_err(std::io::Error::other)?;
    if !hit {
        coordinator
            .estimate_noise(1, source, Arc::clone(&frame), options.render)
            .map_err(std::io::Error::other)?;
    }
    let mut first = None;
    let mut waiting_for = if hit { None } else { Some(0) };
    loop {
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::PreviewReady { ticket, .. } => {
                    let at = started.elapsed();
                    first.get_or_insert(at);
                    if ticket.revision == 1 || (hit && ticket.revision == 0) {
                        return Ok((first.unwrap_or(at), at, hit));
                    }
                    if ticket.revision == 0 && waiting_for.is_none() {
                        return Ok((at, at, hit));
                    }
                }
                WorkerEvent::NoiseProfileReady { result, .. } => {
                    let profile = result?;
                    let next = recipe(profile.as_ref());
                    if next.noise_reduction == EditRecipe::default().noise_reduction {
                        // Clean photo: the first preview is the final one.
                        waiting_for = None;
                        if let Some(first) = first {
                            return Ok((first, first, hit));
                        }
                    } else {
                        waiting_for = Some(1);
                        coordinator
                            .preview(
                                PreviewTicket::edited(1, 1, 1),
                                Arc::clone(&frame),
                                next,
                                options,
                                rohditor_core::PluginSet::default(),
                            )
                            .map_err(std::io::Error::other)?;
                    }
                }
                WorkerEvent::Failed { message, .. } => return Err(message.into()),
                _ => {}
            }
        }
        assert!(Instant::now() < deadline, "the final preview never arrived");
        thread::sleep(Duration::from_millis(2));
    }
}

/// `ROHDITOR_NOISE_TIMING_RAW` picks the photo; the default is the corpus' ISO 2000 frame.
#[test]
#[ignore = "timing on a real RAW: the ignored corpus or ROHDITOR_NOISE_TIMING_RAW"]
fn open_to_final_preview_with_and_without_a_stored_noise_estimate() -> Result<(), Box<dyn Error>> {
    let source = std::env::var_os("ROHDITOR_NOISE_TIMING_RAW").map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/private/DSC01166.ARW"),
        PathBuf::from,
    );
    let root = std::env::temp_dir().join(format!("rohditor-noise-timing-{}", std::process::id()));
    drop(fs::remove_dir_all(&root));
    let cache = crate::noise_cache::NoiseCache::new(&root);
    // Warm the file and the thread pools, then measure a first open and a reopen, three times.
    let _ = open_to_final_preview(
        &source,
        &crate::noise_cache::NoiseCache::new(root.join("warm")),
    )?;
    for round in 0..3 {
        drop(fs::remove_dir_all(&root));
        let (first, last, hit) = open_to_final_preview(&source, &cache)?;
        assert!(!hit, "a fresh cache must miss");
        println!(
            "round {round} first open: first preview {:.0} ms, final preview {:.0} ms",
            first.as_secs_f64() * 1e3,
            last.as_secs_f64() * 1e3
        );
        let (first, last, hit) = open_to_final_preview(&source, &cache)?;
        assert!(hit, "the reopen must find the stored estimate");
        println!(
            "round {round} reopen:     first preview {:.0} ms, final preview {:.0} ms",
            first.as_secs_f64() * 1e3,
            last.as_secs_f64() * 1e3
        );
    }
    drop(fs::remove_dir_all(root));
    Ok(())
}

#[test]
fn export_worker_writes_an_hdr_gain_map_jpeg() -> Result<(), Box<dyn Error>> {
    let destination = std::env::temp_dir().join(format!(
        "rohditor-export-gain-map-worker-{}.jpg",
        std::process::id()
    ));
    drop(fs::remove_file(&destination));

    let coordinator = RenderCoordinator::new(Arc::new(|| {}))?;
    coordinator
        .export(
            6,
            1,
            0,
            destination.clone(),
            Arc::new(fake_frame()),
            EditRecipe::default(),
            ExportSettings {
                format: rohditor_core::ExportFormat::GainMapJpeg {
                    quality: 90,
                    headroom_stops: 2,
                },
                ..ExportSettings::default()
            },
            RenderOptions::default(),
            // The GPU is preferred, so the HDR export goes through the GPU route.
            true,
            None,
            rohditor_sidecar::PhotoId::original("photo.arw"),
            ExportCredits::default(),
            PluginSet::default(),
        )
        .map_err(std::io::Error::other)?;

    let deadline = Instant::now() + Duration::from_secs(30);
    let outcome = loop {
        let events = coordinator.try_events();
        let finished = events.into_iter().find_map(|event| match event {
            WorkerEvent::ExportReady { processor, .. } => Some(Ok(processor)),
            WorkerEvent::Failed { message, .. } => Some(Err(message)),
            _ => None,
        });
        if let Some(finished) = finished {
            break finished;
        }
        if Instant::now() >= deadline {
            drop(fs::remove_file(&destination));
            return Err("timed out waiting for the HDR export".into());
        }
        thread::sleep(Duration::from_millis(10));
    };
    let processor = outcome.map_err(std::io::Error::other)?;
    // Rendered on the GPU, or on the CPU after the GPU was tried (no adapter on CI).
    assert!(
        matches!(
            processor,
            Processor::Gpu | Processor::Cpu { gpu_error: Some(_) }
        ),
        "{processor}"
    );
    let bytes = fs::read(&destination)?;
    let starts = bytes
        .windows(3)
        .filter(|w| *w == [0xFF, 0xD8, 0xFF])
        .count();
    assert!(starts >= 2, "base and gain map: {starts} JPEG starts");
    drop(fs::remove_file(destination));
    Ok(())
}

#[test]
fn export_worker_upscales_and_reports_progress() -> Result<(), Box<dyn Error>> {
    use rohditor_neural::{
        ModelId, NeuralError, PACKAGE_CONTRACT_VERSION, TileRunner, TileTensor, UpscaleFactor,
        Upscaler,
    };

    struct DoubleRunner;
    impl TileRunner for DoubleRunner {
        fn run_tile(&self, input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let (in_h, in_w) = (input.height(), input.width());
            let (out_h, out_w) = (in_h * 2, in_w * 2);
            let mut data = vec![0.0_f32; 3 * out_h * out_w];
            let plane = out_h * out_w;
            for c in 0..3 {
                let src = input.plane(c);
                let dst = &mut data[c * plane..(c + 1) * plane];
                for sy in 0..in_h {
                    for sx in 0..in_w {
                        let v = src[sy * in_w + sx];
                        for dy in 0..2 {
                            for dx in 0..2 {
                                dst[(sy * 2 + dy) * out_w + sx * 2 + dx] = v;
                            }
                        }
                    }
                }
            }
            TileTensor::new(3, out_h, out_w, data)
        }
    }

    let upscaler = Arc::new(Upscaler::new(
        Box::new(DoubleRunner),
        ModelId {
            contract_version: PACKAGE_CONTRACT_VERSION,
            sha256: [0x22; 32],
        },
        UpscaleFactor::X2,
        48,
    )?);

    let destination = std::env::temp_dir().join(format!(
        "rohditor-export-upscale-worker-{}.png",
        std::process::id()
    ));
    drop(fs::remove_file(&destination));

    let coordinator = RenderCoordinator::new(Arc::new(|| {}))?;
    let frame = Arc::new(fake_frame());
    coordinator
        .export(
            5,
            1,
            0,
            destination.clone(),
            frame,
            EditRecipe::default(),
            ExportSettings {
                upscale: Some(UpscaleFactor::X2),
                ..ExportSettings::default()
            },
            RenderOptions::default(),
            false,
            Some(UpscalerSource::Loaded(upscaler)),
            rohditor_sidecar::PhotoId::original("photo.arw"),
            ExportCredits::default(),
            PluginSet::default(),
        )
        .map_err(std::io::Error::other)?;

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut progress_messages = Vec::new();
    let mut completed = None;
    while completed.is_none() {
        for event in coordinator.try_events() {
            match event {
                WorkerEvent::Progress {
                    job: JobKind::Export,
                    detail,
                    ..
                } => progress_messages.push(detail),
                WorkerEvent::ExportReady { report, .. } => {
                    completed = Some(report);
                }
                WorkerEvent::Failed { message, .. } => {
                    drop(fs::remove_file(&destination));
                    return Err(message.into());
                }
                _ => {}
            }
        }
        if Instant::now() >= deadline {
            drop(fs::remove_file(&destination));
            return Err("timed out waiting for upscaled export".into());
        }
        thread::sleep(Duration::from_millis(10));
    }

    let report = completed.expect("export report");
    assert_eq!((report.width, report.height), (8, 8));
    assert!(
        progress_messages
            .iter()
            .any(|msg| msg.contains("Upscaling export (2x)")),
        "progress messages: {progress_messages:?}"
    );
    let decoded = image::open(&destination)?;
    assert_eq!((decoded.width(), decoded.height()), (8, 8));
    drop(fs::remove_file(destination));
    Ok(())
}

#[test]
fn export_worker_writes_a_plugins_format() -> Result<(), Box<dyn Error>> {
    let folder = tempfile::tempdir()?;
    let destination = folder.path().join("photo.dump");
    let (plugins, format) = crate::coordinator::test_support::fixture_export_format("dump");
    let coordinator = RenderCoordinator::new(Arc::new(|| {}))?;
    let export = |id: u64, plugins: PluginSet| -> Result<Result<(), String>, Box<dyn Error>> {
        coordinator
            .export(
                6,
                id,
                0,
                destination.clone(),
                Arc::new(fake_frame()),
                EditRecipe::default(),
                ExportSettings {
                    format: rohditor_core::ExportFormat::Plugin(format.clone()),
                    ..ExportSettings::default()
                },
                RenderOptions::default(),
                false,
                None,
                rohditor_sidecar::PhotoId::original("photo.arw"),
                ExportCredits::default(),
                plugins,
            )
            .map_err(std::io::Error::other)?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            for event in coordinator.try_events() {
                match event {
                    WorkerEvent::ExportReady { .. } => return Ok(Ok(())),
                    WorkerEvent::Failed { message, .. } => return Ok(Err(message)),
                    _ => {}
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        Err("timed out waiting for the export".into())
    };

    let message = export(1, PluginSet::default())?.expect_err("the plugin is not there");
    assert!(message.contains("not available"), "{message}");
    assert!(!destination.exists());
    export(2, plugins)?.map_err(std::io::Error::other)?;
    assert!(fs::read(&destination)?.starts_with(b"DUMP 4x4 8 srgb "));
    Ok(())
}
