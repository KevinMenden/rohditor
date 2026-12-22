use super::*;

pub(super) fn setup() -> (SpatialCache, RawFrame) {
    let adapter = rohditor_gpu::request_hardware_adapter().expect("GPU adapter");
    eprintln!("Editor sensor adapter: {:?}", adapter.get_info());
    let (device, queue) =
        pollster::block_on(adapter.request_device(&Default::default())).expect("device");
    let mut cache = SpatialCache::default();
    cache.configure(adapter, device, queue, wgpu::TextureFormat::Rgba8Unorm);
    let mut frame = crate::preview_cache::test_support::frame();
    frame.info.width = 13;
    frame.info.height = 9;
    frame.row_stride = 13;
    frame.info.white_levels = vec![65535.0];
    frame.info.color_matrices = vec![rohditor_raw::CameraColorMatrix {
        illuminant: "D65".into(),
        values: vec![1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        origin: rohditor_raw::CameraMatrixOrigin::DecoderDatabase,
    }];
    frame.mosaic = (0..117)
        .map(|i| (1000 + i * 421) as u16)
        .collect::<Vec<_>>()
        .into();
    (cache, frame)
}

pub(super) fn prepare(
    cache: &mut SpatialCache,
    frame: &RawFrame,
    recipe: &EditRecipe,
    options: PreviewOptions,
) -> SpatialMetrics {
    let keys = PreviewCacheKeys::new(1, frame, recipe, options);
    cache
        .prepare_gpu(
            &CpuPipeline::default(),
            frame,
            recipe,
            options,
            &keys,
            &CancellationToken::new(),
        )
        .expect("editor GPU preparation")
        .1
}

#[test]
#[ignore = "requires a GPU adapter; exercises editor sensor cache and CPU recovery"]
fn editor_sensor_cache_reuses_camera_pixels_and_invalidates_upstream_dependencies() {
    let (mut cache, mut frame) = setup();
    let mut recipe = EditRecipe::default();
    let mut options = PreviewOptions {
        max_long_edge: 7,
        ..Default::default()
    };
    let first = prepare(&mut cache, &frame, &recipe, options);
    assert!(first.sensor_gpu);
    assert_eq!(first.uploaded_bytes, 117 * 2);
    assert!(cache.source.is_none() && cache.captured.is_none());
    assert_eq!(cache.resident_bytes(), 0);
    recipe.color.hsl.channels[0].hue = 0.25;
    recipe.color.grading.shadows[0] = 0.2;
    options.max_long_edge = 5;
    let repeated = prepare(&mut cache, &frame, &recipe, options);
    assert!(repeated.sensor_gpu);
    assert_eq!(repeated.uploaded_bytes, 0);
    recipe.optics.distortion = !recipe.optics.distortion;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        0
    );
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    let (full, metrics) = cache
        .prepare_gpu_full(
            &CpuPipeline::default(),
            &frame,
            &recipe,
            PreviewOptions {
                max_long_edge: usize::MAX,
                ..options
            },
            &keys,
            &CancellationToken::new(),
        )
        .expect("Source 1:1");
    assert!(metrics.sensor_gpu);
    assert_eq!(metrics.uploaded_bytes, 0);
    assert_eq!(full.description().normalized_mosaic_bytes(), 0);
    assert_eq!(full.dimensions(), (13, 9));
    cache
        .render_gpu_full(
            &full,
            &recipe,
            options.render.output_policy,
            &CancellationToken::new(),
        )
        .expect("native Source 1:1 frame");
    drop(full);

    recipe.color.white_balance = rohditor_edit::WhiteBalance::ManualMultipliers {
        red: 1.3,
        green: 1.0,
        blue: 1.1,
    };
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        117 * 2
    );
    recipe.capture_sharpening.enabled = true;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        117 * 2
    );
    options.render.demosaic = DemosaicAlgorithm::Bilinear;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        117 * 2
    );
    recipe.raw.highlights.method = rohditor_edit::HighlightMethod::Off;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        117 * 2
    );
    recipe.color.white_balance = rohditor_edit::WhiteBalance::ManualMultipliers {
        red: 1.7,
        green: 1.0,
        blue: 1.2,
    };
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        0
    );
    frame.info.crop_area = Some(rohditor_raw::ImageRect {
        x: 1,
        y: 1,
        width: 9,
        height: 7,
    });
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        9 * 7 * 2
    );

    let token = CancellationToken::new();
    token.cancel();
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert!(matches!(
        cache.prepare_gpu(
            &CpuPipeline::default(),
            &frame,
            &recipe,
            options,
            &keys,
            &token
        ),
        Err(GpuPreviewError::Cancelled)
    ));
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        0
    );
    cache.clear_images();
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        9 * 7 * 2
    );
    options.render.demosaic = DemosaicAlgorithm::Rcd;
    let rcd = prepare(&mut cache, &frame, &recipe, options);
    assert!(rcd.sensor_gpu);
    assert_eq!(rcd.uploaded_bytes, 9 * 7 * 2);
    options.render.demosaic = DemosaicAlgorithm::Amaze;
    let amaze = prepare(&mut cache, &frame, &recipe, options);
    assert!(amaze.sensor_gpu);
    assert_eq!(amaze.uploaded_bytes, 9 * 7 * 2);
    // Highlight reconstruction that has no GPU implementation falls back to the
    // CPU and records why.
    let method = recipe.raw.highlights.method;
    recipe.raw.highlights.method = rohditor_edit::HighlightMethod::Opposed;
    assert!(!prepare(&mut cache, &frame, &recipe, options).sensor_gpu);
    assert!(
        cache
            .recovery
            .as_ref()
            .is_some_and(|reason| reason.contains("opposed"))
    );
    assert!(cache.sensor_source.is_none());
    recipe.raw.highlights.method = method;
    options.render.demosaic = DemosaicAlgorithm::MalvarHeCutler;
    assert!(prepare(&mut cache, &frame, &recipe, options).sensor_gpu);
    cache.release_gpu_images();
    assert!(cache.sensor_source.is_none());
}

#[test]
#[ignore = "requires a GPU adapter; RCD fit and Source 1:1 share cached camera pixels"]
fn rcd_fit_and_source_one_to_one_reuse_camera_pixels() {
    let (mut cache, mut frame) = setup();
    frame.info.width = 29;
    frame.info.height = 31;
    frame.info.crop_area = None;
    frame.info.active_area = None;
    frame.row_stride = 29;
    frame.mosaic = (0..29 * 31)
        .map(|i| (1000 + (i * 137 + (i / 29) * 503) % 50000) as u16)
        .collect::<Vec<_>>()
        .into();
    let mut recipe = EditRecipe::default();
    let mut options = PreviewOptions {
        max_long_edge: 21,
        ..Default::default()
    };
    options.render.demosaic = DemosaicAlgorithm::Rcd;
    let first = prepare(&mut cache, &frame, &recipe, options);
    assert!(first.sensor_gpu);
    assert_eq!(first.uploaded_bytes, 29 * 31 * 2);
    recipe.color.hsl.channels[0].hue = 0.3;
    recipe.color.grading.shadows[0] = 0.2;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        0
    );
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    let (full, full_metrics) = cache
        .prepare_gpu_full(
            &CpuPipeline::default(),
            &frame,
            &recipe,
            PreviewOptions {
                max_long_edge: usize::MAX,
                ..options
            },
            &keys,
            &CancellationToken::new(),
        )
        .expect("RCD Source 1:1");
    assert!(full_metrics.sensor_gpu);
    assert_eq!(full_metrics.uploaded_bytes, 0);
    assert_eq!(full.dimensions(), (29, 31));
    drop(full);
    recipe.raw.highlights.method = rohditor_edit::HighlightMethod::Off;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        29 * 31 * 2
    );
    recipe.color.white_balance = rohditor_edit::WhiteBalance::ManualMultipliers {
        red: 1.3,
        green: 1.0,
        blue: 1.1,
    };
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        0
    );
    recipe.raw.highlights.method = rohditor_edit::HighlightMethod::Clip;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        29 * 31 * 2
    );
    recipe.color.white_balance = rohditor_edit::WhiteBalance::ManualMultipliers {
        red: 1.5,
        green: 1.0,
        blue: 1.2,
    };
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        29 * 31 * 2
    );
    options.render.demosaic = DemosaicAlgorithm::MalvarHeCutler;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        29 * 31 * 2
    );
    options.render.demosaic = DemosaicAlgorithm::Rcd;
    assert_eq!(
        prepare(&mut cache, &frame, &recipe, options).uploaded_bytes,
        29 * 31 * 2
    );
}

#[test]
#[ignore = "requires a GPU adapter; GPU resource rejection restarts from immutable RAW"]
fn editor_sensor_budget_failure_recovers_on_cpu_and_reports_mixed_backend() {
    let (mut cache, frame) = setup();
    let mut recipe = EditRecipe::default();
    let options = PreviewOptions::default();
    assert!(prepare(&mut cache, &frame, &recipe, options).sensor_gpu);
    cache
        .sensor
        .as_mut()
        .expect("initialized sensor")
        .set_budget(64);
    recipe.capture_sharpening.enabled = true;
    let metrics = prepare(&mut cache, &frame, &recipe, options);
    assert!(!metrics.sensor_gpu);
    assert!(cache.recovery.is_some());
    assert!(cache.sensor_source.is_none());
    assert!(
        cache.sensor.is_some() && cache.gpu.is_some(),
        "a recipe that does not fit is no device failure: the processors stay"
    );
    assert!(metrics.uploaded_bytes > 0);
    cache.release_gpu_images();
    assert!(
        cache.recovery.is_none(),
        "explicit CPU selection clears mixed-backend recovery status"
    );
    cache.device.as_ref().expect("device").0.destroy();
    cache.clear_images();
    let keys = PreviewCacheKeys::new(1, &frame, &recipe, options);
    assert!(
        cache
            .prepare_gpu(
                &CpuPipeline::default(),
                &frame,
                &recipe,
                options,
                &keys,
                &CancellationToken::new()
            )
            .is_err()
    );
    assert!(cache.sensor_source.is_none());
    CpuPipeline::default()
        .render_preview(&frame, &recipe, options)
        .expect("CPU recovery from immutable RAW");
}

#[test]
#[ignore = "requires a GPU adapter; Source 1:1 edits reuse the retouched source"]
fn source_one_to_one_retouches_once_and_reuses_it_until_the_base_changes() {
    let (mut cache, frame) = setup();
    let mut recipe = EditRecipe::default();
    let spot = |x: f32| rohditor_edit::RetouchSpot {
        mode: rohditor_edit::RetouchMode::Heal,
        points: vec![rohditor_edit::MaskPoint { x, y: 0.5 }],
        radius: 0.1,
        feather: 0.5,
        opacity: 1.0,
        source_offset: rohditor_edit::MaskPoint { x: 0.3, y: 0.0 },
    };
    recipe.retouch.spots.push(spot(0.3));
    let options = PreviewOptions {
        max_long_edge: 13,
        ..Default::default()
    };
    let full = |cache: &mut SpatialCache, recipe: &EditRecipe| {
        let keys = PreviewCacheKeys::new(1, &frame, recipe, options);
        let token = CancellationToken::new();
        let (source, metrics) = cache
            .prepare_gpu_full(
                &CpuPipeline::default(),
                &frame,
                recipe,
                options,
                &keys,
                &token,
            )
            .expect("retouched Source 1:1");
        cache
            .render_gpu_full(&source, recipe, options.render.output_policy, &token)
            .expect("retouched Source 1:1 frame");
        assert!(metrics.sensor_gpu);
        metrics
    };

    let fit = prepare(&mut cache, &frame, &recipe, options);
    assert!(fit.sensor_gpu && !fit.retouch.is_zero());
    assert!(cache.sensor_source.is_some());

    // The fit preview's camera pixels serve the first 1:1 frame, then make room.
    let first = full(&mut cache, &recipe);
    assert_eq!(first.uploaded_bytes, 0);
    assert!(!first.retouch.is_zero());
    assert!(cache.sensor_source.is_none() && cache.retouched.is_some());

    recipe.light.exposure_ev = 0.5;
    recipe.color.hsl.channels[0].hue = 0.25;
    let edited = full(&mut cache, &recipe);
    assert!(edited.retouch.is_zero(), "a slider does not retouch again");
    assert_eq!(edited.uploaded_bytes, 0);

    recipe.retouch.spots.push(spot(0.6));
    let moved = full(&mut cache, &recipe);
    assert!(!moved.retouch.is_zero());
    assert_eq!(moved.uploaded_bytes, 117 * 2);

    // Without spots the camera pixels are what is kept.
    recipe.retouch.spots.clear();
    assert!(full(&mut cache, &recipe).retouch.is_zero());
    assert!(cache.sensor_source.is_some() && cache.retouched.is_none());

    recipe.retouch.spots.push(spot(0.3));
    full(&mut cache, &recipe);
    prepare(&mut cache, &frame, &recipe, options);
    assert!(
        cache.retouched.is_none(),
        "the fit preview has no use for it"
    );
    full(&mut cache, &recipe);
    cache.release_gpu_images();
    assert!(cache.retouched.is_none());
}
