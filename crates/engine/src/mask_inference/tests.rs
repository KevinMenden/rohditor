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
fn release_gpu_does_not_block_on_cpu_load() {
    struct BlockingLoadProvider {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl MaskModelProvider for BlockingLoadProvider {
        fn load(&self, _kind: AiMaskKind) -> Result<Segmenter, NeuralError> {
            let _ = self.entered.send(());
            let _ = self.release.lock().unwrap().recv();
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }

        fn load_interactive(&self, _: Option<&str>) -> Result<InteractiveSegmenter, NeuralError> {
            Err(NeuralError::ModelMissing {
                path: "missing.onnx".to_owned(),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let provider = Arc::new(BlockingLoadProvider {
        entered: entered_tx,
        release: Mutex::new(release_rx),
    });
    let service =
        MaskService::start(provider, MaskServiceLimits::default(), crate::wake::noop()).unwrap();
    let _ticket = service.request(request("a.arw", AiMaskKind::Subject));
    entered_rx.recv_timeout(TIMEOUT).unwrap();

    // Must return immediately even though the worker is blocked inside a CPU load.
    let started = Instant::now();
    service.release_gpu();
    assert!(started.elapsed() < Duration::from_secs(1));

    let _ = release_tx.send(());
}
