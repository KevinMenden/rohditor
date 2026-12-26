#![allow(clippy::unwrap_used)]
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rohditor_image::DisplayColorSpace;

use super::testing::{FakeProvider, TIMEOUT};
use super::*;

pub(super) struct Fixture {
    pub(super) service: MaskService,
    pub(super) provider: Arc<FakeProvider>,
    /// Test side of the gate.
    started: mpsc::Receiver<()>,
    pub(super) release: mpsc::Sender<()>,
}

impl Fixture {
    pub(super) fn new() -> Self {
        Self::with_limits(MaskServiceLimits::default())
    }

    fn with_limits(limits: MaskServiceLimits) -> Self {
        let (provider, started, release) = FakeProvider::new();
        let service = MaskService::start(provider.clone(), limits, crate::wake::noop()).unwrap();
        Self {
            service,
            provider,
            started,
            release,
        }
    }

    fn passes(&self) -> usize {
        self.provider.passes()
    }

    pub(super) fn gate(&self) {
        self.provider.control.gated.store(true, Ordering::SeqCst);
    }

    pub(super) fn wait_for_pass(&self) {
        self.started.recv_timeout(TIMEOUT).expect("a network pass");
    }

    /// Events up to and including the `count`-th that ends a request.
    pub(super) fn finished(&self, count: usize) -> Vec<MaskEvent> {
        let deadline = Instant::now() + TIMEOUT;
        let mut events = Vec::new();
        let mut ended = 0;
        while ended < count {
            assert!(Instant::now() < deadline, "only got {events:?}");
            for event in self.service.try_events() {
                ended += usize::from(!matches!(event, MaskEvent::Progress { .. }));
                events.push(event);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        events
    }

    fn run(&self, request: MaskRequest) -> MaskEvent {
        self.service.request(request);
        self.finished(1).pop().unwrap()
    }
}

fn request(photo: &str, kind: AiMaskKind) -> MaskRequest {
    // 6x2: not square, so a stretch back to the proxy is visible.
    request_sized(photo, kind, 6, 2)
}

fn request_sized(photo: &str, kind: AiMaskKind, width: usize, height: usize) -> MaskRequest {
    let proxy = DisplayRgbImage::new(
        width,
        height,
        width * 3,
        DisplayColorSpace::SRGB,
        vec![100; width * height * 3],
    )
    .unwrap();
    MaskRequest {
        photo: photo.into(),
        kind,
        proxy: Arc::new(proxy),
    }
}

fn ready(event: MaskEvent) -> Arc<MaskResult> {
    match event {
        MaskEvent::Ready { result, .. } => result,
        other => panic!("expected a mask, got {other:?}"),
    }
}

pub(super) fn failed(event: MaskEvent) -> MaskFailure {
    match event {
        MaskEvent::Failed { failure, .. } => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn a_photo_is_segmented_and_reported() {
    let fixture = Fixture::new();
    let ticket = fixture.service.request(request("a.arw", AiMaskKind::Sky));
    let events = fixture.finished(1);
    assert!(matches!(
        events[..],
        [
            MaskEvent::Progress {
                stage: MaskStage::LoadingModel,
                ..
            },
            MaskEvent::Progress {
                stage: MaskStage::Segmenting,
                ..
            },
            MaskEvent::Ready { .. }
        ]
    ));
    let MaskEvent::Ready {
        ticket: answered,
        result,
    } = events.last().unwrap().clone()
    else {
        unreachable!()
    };
    assert_eq!(answered, ticket);
    assert_eq!((result.map.width(), result.map.height()), (6, 2));
    assert_eq!(result.execution_provider, "fake backend");
    assert!(!result.from_cache);
    assert_eq!(result.kind, AiMaskKind::Sky);
}

#[test]
fn masks_are_cached_by_photo_kind_and_model() {
    let fixture = Fixture::new();
    assert!(!ready(fixture.run(request("a.arw", AiMaskKind::Sky))).from_cache);
    assert_eq!(fixture.passes(), 1);

    let cached = ready(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert!(cached.from_cache);
    assert_eq!(fixture.passes(), 1, "no network pass for a cached mask");

    // Another photo, and another kind of mask of the same photo, are misses.
    ready(fixture.run(request("b.arw", AiMaskKind::Sky)));
    ready(fixture.run(request("a.arw", AiMaskKind::Subject)));
    assert_eq!(fixture.passes(), 3);
}

#[test]
fn a_cached_mask_is_never_returned_at_another_proxy_size() {
    let fixture = Fixture::new();
    let wide = ready(fixture.run(request_sized("a.arw", AiMaskKind::Sky, 6, 2)));
    assert_eq!((wide.map.width(), wide.map.height()), (6, 2));

    // Same photo and kind, a taller proxy: a miss, with a mask of that size.
    let tall = ready(fixture.run(request_sized("a.arw", AiMaskKind::Sky, 2, 5)));
    assert!(!tall.from_cache);
    assert_eq!((tall.map.width(), tall.map.height()), (2, 5));

    // Each size has its own entry.
    let again = ready(fixture.run(request_sized("a.arw", AiMaskKind::Sky, 6, 2)));
    assert!(again.from_cache);
    assert_eq!((again.map.width(), again.map.height()), (6, 2));
}

#[test]
fn a_new_model_version_invalidates_the_cache() {
    let fixture = Fixture::new();
    ready(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 1);

    // Without a change, the loaded model is reused.
    ready(fixture.run(request("b.arw", AiMaskKind::Sky)));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 1);

    fixture.provider.model_byte.store(2, Ordering::SeqCst);
    fixture.service.models_changed();
    let fresh = ready(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert!(!fresh.from_cache, "the old model's mask must not be served");
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 2);
    assert_eq!(fresh.model.sha256, [2; 32]);
}

#[test]
fn a_new_request_supersedes_the_running_job_and_the_queued_one() {
    let fixture = Fixture::new();
    fixture.gate();
    let first = fixture.service.request(request("a.arw", AiMaskKind::Sky));
    fixture.wait_for_pass();
    // `first` is inside the network; `second` queues; `third` replaces it.
    let second = fixture.service.request(request("b.arw", AiMaskKind::Sky));
    let third = fixture.service.request(request("c.arw", AiMaskKind::Sky));
    fixture.release.send(()).unwrap();
    fixture.release.send(()).unwrap();

    let events = fixture.finished(3);
    let ended: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            MaskEvent::Cancelled { ticket } => Some((*ticket, "cancelled")),
            MaskEvent::Ready { ticket, .. } => Some((*ticket, "ready")),
            _ => None,
        })
        .collect();
    assert_eq!(
        ended,
        [
            (second, "cancelled"),
            (first, "cancelled"),
            (third, "ready")
        ]
    );
    // The queued job never ran.
    assert_eq!(fixture.passes(), 2);
}

#[test]
fn cancel_stops_the_running_job_and_drops_the_queued_one() {
    let fixture = Fixture::new();
    fixture.gate();
    let running = fixture.service.request(request("a.arw", AiMaskKind::Sky));
    fixture.wait_for_pass();
    let queued = fixture.service.request(request("b.arw", AiMaskKind::Sky));
    fixture.service.cancel();
    fixture.release.send(()).unwrap();

    let events = fixture.finished(2);
    for ticket in [queued, running] {
        assert!(
            events
                .iter()
                .any(|event| matches!(event, MaskEvent::Cancelled { ticket: t } if *t == ticket)),
            "{ticket:?} in {events:?}"
        );
    }
    assert_eq!(fixture.passes(), 1);

    // A mask finished while being cancelled is still kept for later.
    fixture
        .provider
        .control
        .gated
        .store(false, Ordering::SeqCst);
    assert!(ready(fixture.run(request("a.arw", AiMaskKind::Sky))).from_cache);
}

#[test]
fn a_missing_model_fails_clearly_and_can_be_installed_later() {
    let fixture = Fixture::new();
    fixture.provider.missing.store(true, Ordering::SeqCst);
    let failure = failed(fixture.run(request("a.arw", AiMaskKind::Subject)));
    assert_eq!(
        failure,
        MaskFailure::ModelMissing {
            kind: AiMaskKind::Subject,
            path: "/models/model.onnx".to_owned()
        }
    );
    assert!(
        failure
            .to_string()
            .contains("subject model is not installed")
    );

    // A failed load is not remembered: once installed, the next request works.
    fixture.provider.missing.store(false, Ordering::SeqCst);
    ready(fixture.run(request("a.arw", AiMaskKind::Subject)));
}

#[test]
fn a_failing_or_panicking_model_does_not_stop_the_service() {
    let fixture = Fixture::new();
    let control = &fixture.provider.control;

    control.fail.store(true, Ordering::SeqCst);
    let failure = failed(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert!(matches!(&failure, MaskFailure::Failed { reason } if reason.contains("out of memory")));

    control.fail.store(false, Ordering::SeqCst);
    control.panic.store(true, Ordering::SeqCst);
    let failure = failed(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert!(matches!(&failure, MaskFailure::Failed { reason } if reason.contains("blew up")));

    control.panic.store(false, Ordering::SeqCst);
    ready(fixture.run(request("a.arw", AiMaskKind::Sky)));
}

#[test]
fn a_proxy_over_the_limit_is_refused_without_running_the_model() {
    let fixture = Fixture::with_limits(MaskServiceLimits {
        max_proxy_pixels: 11,
        ..MaskServiceLimits::default()
    });
    // 6x2 = 12 pixels.
    let failure = failed(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert_eq!(
        failure,
        MaskFailure::ProxyTooLarge {
            pixels: 12,
            max: 11
        }
    );
    assert_eq!(fixture.passes(), 0);
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 0);
}

#[test]
fn the_cache_evicts_the_least_recently_used_mask_within_its_budget() {
    // One 6x2 mask is 48 bytes; room for two.
    let fixture = Fixture::with_limits(MaskServiceLimits {
        cache_bytes: 100,
        ..MaskServiceLimits::default()
    });
    for photo in ["a.arw", "b.arw"] {
        ready(fixture.run(request(photo, AiMaskKind::Sky)));
    }
    // Touch `a`, so `b` is the oldest, then add `c`.
    assert!(ready(fixture.run(request("a.arw", AiMaskKind::Sky))).from_cache);
    ready(fixture.run(request("c.arw", AiMaskKind::Sky)));
    assert!(ready(fixture.run(request("a.arw", AiMaskKind::Sky))).from_cache);
    assert!(!ready(fixture.run(request("b.arw", AiMaskKind::Sky))).from_cache);
}

#[test]
fn dropping_the_service_ends_its_thread() {
    let fixture = Fixture::new();
    let Fixture {
        service, provider, ..
    } = fixture;
    drop(service);
    // The thread holds the provider only while alive; it lets go once closed.
    let deadline = Instant::now() + TIMEOUT;
    while Arc::strong_count(&provider) > 1 {
        assert!(
            Instant::now() < deadline,
            "the worker thread is still alive"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn set_gpu_and_release_gpu_reload_and_return_cleanly() {
    let fixture = Fixture::new();
    // Idle release returns immediately.
    fixture.service.release_gpu();

    ready(fixture.run(request("a.arw", AiMaskKind::Sky)));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 1);

    // Changing GPU state forces the loaded model to be dropped and reloaded.
    fixture.service.set_gpu(None);
    ready(fixture.run(request("b.arw", AiMaskKind::Sky)));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 2);

    // Releasing after work completes without hanging and invalidates cached model handles.
    fixture.service.release_gpu();
    ready(fixture.run(request("c.arw", AiMaskKind::Sky)));
    assert_eq!(fixture.provider.loads.load(Ordering::SeqCst), 3);
}

#[test]
fn release_gpu_does_not_block_on_cpu_load_with_gpu_attached_and_cached_gpu_model() {
    use rohditor_neural::{CONTRACT_VERSION, ModelId, TileRunner, TileTensor};

    struct SimpleRunner;
    impl TileRunner for SimpleRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            TileTensor::new(1, 320, 320, vec![0.5; 320 * 320])
        }
        fn description(&self) -> String {
            "fake gpu".to_owned()
        }
    }

    struct Provider {
        entered_subject: mpsc::Sender<()>,
        release_subject: Mutex<mpsc::Receiver<()>>,
        sky_alive: Arc<std::sync::atomic::AtomicUsize>,
    }

    struct DropTracker(Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for DropTracker {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    struct TrackedRunner {
        _tracker: DropTracker,
    }
    impl TileRunner for TrackedRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            TileTensor::new(1, 320, 320, vec![0.5; 320 * 320])
        }
        fn description(&self) -> String {
            "tracked gpu".to_owned()
        }
    }

    impl MaskModelProvider for Provider {
        fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
            let _ = self.entered_subject.send(());
            let _ = self.release_subject.lock().unwrap().recv();
            Ok(Segmenter::new(
                Box::new(SimpleRunner),
                SegmentationSpec::SUBJECT,
                ModelId {
                    contract_version: CONTRACT_VERSION,
                    sha256: [1; 32],
                },
            ))
        }

        fn load_with_gpu(
            &self,
            kind: AiMaskKind,
            gpu: &MaskGpuAccess<'_>,
        ) -> Result<LoadedSegmenter, NeuralError> {
            if kind == AiMaskKind::Sky
                && let Some(lease) = gpu.borrow()
            {
                self.sky_alive.fetch_add(1, Ordering::SeqCst);
                return Ok(LoadedSegmenter::gpu(
                    Segmenter::new(
                        Box::new(TrackedRunner {
                            _tracker: DropTracker(Arc::clone(&self.sky_alive)),
                        }),
                        SegmentationSpec::SKY,
                        ModelId {
                            contract_version: rohditor_neural::WGSL_GRAPH_CONTRACT_VERSION,
                            sha256: [2; 32],
                        },
                    ),
                    lease,
                ));
            }
            self.load(kind).map(LoadedSegmenter::cpu)
        }

        fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let sky_alive = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provider = Arc::new(Provider {
        entered_subject: entered_tx,
        release_subject: Mutex::new(release_rx),
        sky_alive: Arc::clone(&sky_alive),
    });
    let service =
        MaskService::start(provider, MaskServiceLimits::default(), crate::wake::noop()).unwrap();
    service.set_fake_gpu_for_test();

    // Cache a GPU-backed Sky model first.
    let _sky_ticket = service.request(request("sky.arw", AiMaskKind::Sky));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if service
            .try_events()
            .any(|event| matches!(event, MaskEvent::Ready { .. }))
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for sky mask");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(sky_alive.load(Ordering::SeqCst), 1);

    // Start a blocking CPU-only Subject load while GPU is attached and Sky is cached.
    let _subject_ticket = service.request(request("subj.arw", AiMaskKind::Subject));
    entered_rx.recv_timeout(TIMEOUT).unwrap();

    // Must return immediately AND drop the cached idle GPU Sky runner.
    let started = Instant::now();
    service.release_gpu();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(sky_alive.load(Ordering::SeqCst), 0);

    let _ = release_tx.send(());
}

#[test]
fn release_gpu_waits_for_in_flight_gpu_run() {
    use rohditor_neural::{ModelId, TileRunner, TileTensor};

    struct BlockingGpuRunner {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl TileRunner for BlockingGpuRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            TileTensor::new(1, 320, 320, vec![0.5; 320 * 320])
        }
        fn description(&self) -> String {
            "blocking gpu".to_owned()
        }
    }

    struct Provider {
        entered: Mutex<Option<mpsc::Sender<()>>>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }
    impl MaskModelProvider for Provider {
        fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
            unreachable!()
        }
        fn load_with_gpu(
            &self,
            _kind: AiMaskKind,
            gpu: &MaskGpuAccess<'_>,
        ) -> Result<LoadedSegmenter, NeuralError> {
            let lease = gpu.borrow().expect("fake gpu attached");
            Ok(LoadedSegmenter::gpu(
                Segmenter::new(
                    Box::new(BlockingGpuRunner {
                        entered: self.entered.lock().unwrap().take().unwrap(),
                        release: Mutex::new(self.release.lock().unwrap().take().unwrap()),
                    }),
                    SegmentationSpec::SKY,
                    ModelId {
                        contract_version: rohditor_neural::WGSL_GRAPH_CONTRACT_VERSION,
                        sha256: [3; 32],
                    },
                ),
                lease,
            ))
        }
        fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let provider = Arc::new(Provider {
        entered: Mutex::new(Some(entered_tx)),
        release: Mutex::new(Some(release_rx)),
    });
    let service =
        MaskService::start(provider, MaskServiceLimits::default(), crate::wake::noop()).unwrap();
    service.set_fake_gpu_for_test();
    let _ticket = service.request(request("sky.arw", AiMaskKind::Sky));
    entered_rx.recv_timeout(TIMEOUT).unwrap();

    let (done_tx, done_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        service.release_gpu();
        let _ = done_tx.send(());
    });

    // Still blocked while the GPU run is in flight.
    assert!(done_rx.recv_timeout(Duration::from_millis(80)).is_err());

    let _ = release_tx.send(());
    done_rx.recv_timeout(TIMEOUT).unwrap();
    waiter.join().unwrap();
}

#[test]
fn runtime_wgsl_failure_falls_back_to_cpu_until_models_changed() {
    use rohditor_neural::{CONTRACT_VERSION, ModelId, TileRunner, TileTensor};

    struct FailingGpuRunner;
    impl TileRunner for FailingGpuRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            Err(NeuralError::Runtime {
                reason: "device lost".to_owned(),
            })
        }
        fn description(&self) -> String {
            "failing gpu".to_owned()
        }
    }

    struct WorkingCpuRunner;
    impl TileRunner for WorkingCpuRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            TileTensor::new(1, 320, 320, vec![0.25; 320 * 320])
        }
        fn description(&self) -> String {
            "cpu fallback".to_owned()
        }
    }

    struct Provider {
        gpu_loads: std::sync::atomic::AtomicUsize,
        cpu_loads: std::sync::atomic::AtomicUsize,
    }
    impl MaskModelProvider for Provider {
        fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
            unreachable!()
        }
        fn load_with_gpu(
            &self,
            _kind: AiMaskKind,
            gpu: &MaskGpuAccess<'_>,
        ) -> Result<LoadedSegmenter, NeuralError> {
            if let Some(lease) = gpu.borrow() {
                self.gpu_loads.fetch_add(1, Ordering::SeqCst);
                Ok(LoadedSegmenter::gpu(
                    Segmenter::new(
                        Box::new(FailingGpuRunner),
                        SegmentationSpec::SKY,
                        ModelId {
                            contract_version: rohditor_neural::WGSL_GRAPH_CONTRACT_VERSION,
                            sha256: [4; 32],
                        },
                    ),
                    lease,
                ))
            } else {
                self.cpu_loads.fetch_add(1, Ordering::SeqCst);
                Ok(LoadedSegmenter::cpu(Segmenter::new(
                    Box::new(WorkingCpuRunner),
                    SegmentationSpec::SKY,
                    ModelId {
                        contract_version: CONTRACT_VERSION,
                        sha256: [5; 32],
                    },
                )))
            }
        }
        fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }
    }

    let provider = Arc::new(Provider {
        gpu_loads: std::sync::atomic::AtomicUsize::new(0),
        cpu_loads: std::sync::atomic::AtomicUsize::new(0),
    });
    let service = MaskService::start(
        Arc::clone(&provider) as Arc<dyn MaskModelProvider>,
        MaskServiceLimits::default(),
        crate::wake::noop(),
    )
    .unwrap();
    service.set_fake_gpu_for_test();

    let wait_ready = |service: &MaskService| {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            for event in service.try_events() {
                if let MaskEvent::Ready { result, .. } = event {
                    return result;
                }
                if let MaskEvent::Failed { failure, .. } = event {
                    panic!("unexpected failure: {failure}");
                }
            }
            assert!(Instant::now() < deadline, "timed out waiting for mask");
            std::thread::sleep(Duration::from_millis(2));
        }
    };

    // First request tries GPU, fails at runtime, falls back to CPU and succeeds.
    service.request(request("one.arw", AiMaskKind::Sky));
    let first = wait_ready(&service);
    assert_eq!(first.execution_provider, "cpu fallback");
    assert_eq!(provider.gpu_loads.load(Ordering::SeqCst), 1);
    assert_eq!(provider.cpu_loads.load(Ordering::SeqCst), 1);

    // Second request reuses CPU directly without retrying the broken GPU runner.
    service.request(request("two.arw", AiMaskKind::Sky));
    let second = wait_ready(&service);
    assert_eq!(second.execution_provider, "cpu fallback");
    assert_eq!(provider.gpu_loads.load(Ordering::SeqCst), 1);
    assert_eq!(provider.cpu_loads.load(Ordering::SeqCst), 1);

    // After models_changed(), GPU is tried again (and falls back cleanly again).
    service.models_changed();
    service.request(request("three.arw", AiMaskKind::Sky));
    let third = wait_ready(&service);
    assert_eq!(third.execution_provider, "cpu fallback");
    assert_eq!(provider.gpu_loads.load(Ordering::SeqCst), 2);
    assert_eq!(provider.cpu_loads.load(Ordering::SeqCst), 2);
}

#[test]
fn release_gpu_waits_for_gpu_load_and_drops_runner() {
    use rohditor_neural::{ModelId, TileRunner, TileTensor};

    struct DropTracker(Arc<std::sync::atomic::AtomicUsize>);
    impl Drop for DropTracker {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    struct TrackedRunner {
        _tracker: DropTracker,
        ran: Arc<std::sync::atomic::AtomicBool>,
    }
    impl TileRunner for TrackedRunner {
        fn run_tile(&self, _input: &TileTensor) -> Result<TileTensor, NeuralError> {
            self.ran.store(true, Ordering::SeqCst);
            TileTensor::new(1, 320, 320, vec![0.5; 320 * 320])
        }
        fn description(&self) -> String {
            "tracked gpu".to_owned()
        }
    }

    struct BlockingGpuLoadProvider {
        entered: mpsc::Sender<()>,
        built: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
        alive: Arc<std::sync::atomic::AtomicUsize>,
        ran: Arc<std::sync::atomic::AtomicBool>,
    }
    impl MaskModelProvider for BlockingGpuLoadProvider {
        fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
            unreachable!()
        }
        fn load_with_gpu(
            &self,
            _kind: AiMaskKind,
            gpu: &MaskGpuAccess<'_>,
        ) -> Result<LoadedSegmenter, NeuralError> {
            let lease = gpu.borrow().expect("fake gpu attached");
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            self.alive.fetch_add(1, Ordering::SeqCst);
            let loaded = LoadedSegmenter::gpu(
                Segmenter::new(
                    Box::new(TrackedRunner {
                        _tracker: DropTracker(Arc::clone(&self.alive)),
                        ran: Arc::clone(&self.ran),
                    }),
                    SegmentationSpec::SKY,
                    ModelId {
                        contract_version: rohditor_neural::WGSL_GRAPH_CONTRACT_VERSION,
                        sha256: [6; 32],
                    },
                ),
                lease,
            );
            // Stop again: the lease is gone, but the model still holds the device.
            let _ = self.built.send(());
            let _ = self.release.lock().unwrap().recv();
            Ok(loaded)
        }
        fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (built_tx, built_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let alive = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let provider = Arc::new(BlockingGpuLoadProvider {
        entered: entered_tx,
        built: built_tx,
        release: Mutex::new(release_rx),
        alive: Arc::clone(&alive),
        ran: Arc::clone(&ran),
    });
    let service =
        MaskService::start(provider, MaskServiceLimits::default(), crate::wake::noop()).unwrap();
    service.set_fake_gpu_for_test();
    let _ticket = service.request(request("sky.arw", AiMaskKind::Sky));
    entered_rx.recv_timeout(TIMEOUT).unwrap();

    let (done_tx, done_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        service.release_gpu();
        let _ = done_tx.send(alive.load(Ordering::SeqCst));
    });

    // Still blocked while the GPU load lease is held.
    assert!(done_rx.recv_timeout(Duration::from_millis(80)).is_err());

    // The handover from the lease to the loaded model keeps the count held.
    let _ = release_tx.send(());
    built_rx.recv_timeout(TIMEOUT).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(80)).is_err());

    let _ = release_tx.send(());
    let alive_after_release = done_rx.recv_timeout(TIMEOUT).unwrap();
    waiter.join().unwrap();

    assert_eq!(
        alive_after_release, 0,
        "runner must be dropped before release_gpu returns"
    );
    assert!(
        !ran.load(Ordering::SeqCst),
        "inference must not run on a released device"
    );
}
