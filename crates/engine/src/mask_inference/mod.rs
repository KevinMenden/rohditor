//! Background mask inference: a segmentation model turns a small proxy render
//! of a photo into a soft mask (AI masks, epic #160).
//!
//! UI-free, like [`crate::batch_export`]: a frontend starts a [`MaskService`],
//! sends a [`MaskRequest`] (Subject, Sky) or a [`SelectRequest`] (the clicks of
//! object selection) and polls [`MaskEvent`]s; it is woken through the same
//! [`WakeFn`] as the other workers.
//!
//! * The model runs on its own thread, never on the preview or export
//!   workers, so slider work is not delayed by a multi-second inference.
//! * One job at a time and a queue of one: a new request cancels the running
//!   job (before the network pass, which cannot be interrupted) and
//!   replaces a queued one. Every superseded job ends with a
//!   [`MaskEvent::Cancelled`].
//! * Results are cached by photo, kind and [`ModelId`] (contract version and
//!   file hash), so a new model never serves an old mask. The cache is bounded
//!   in bytes, and so is the proxy that may be segmented.
//! * Object selection runs the interactive model's heavy encoder once per photo
//!   and model, and keeps its [`ImageEmbedding`](rohditor_neural::ImageEmbedding)
//!   in a second byte-bounded cache; every click then only runs the small
//!   decoder. A [`SelectRequest`] without clicks only encodes, so that the
//!   first click is answered quickly.
//! * Loaded models stay in memory until [`MaskService::models_changed`]; the
//!   [`MaskModelProvider`] decides where they come from.
//! * A missing model, a failing model or a panic is reported as a
//!   [`MaskEvent::Failed`] and the service keeps working.
//!
//! The caller renders the proxy (a neutral, unedited render around 1024 px on
//! the long edge, so a mask never depends on the current edits) and owns what
//! to do with the map, for example a raster mask shape.

mod cache;
mod models;
mod select;
#[cfg(test)]
mod select_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use rohditor_core::CancellationToken;
use rohditor_edit::AiMaskKind;
use rohditor_image::DisplayRgbImage;
use rohditor_neural::{
    InteractiveSegmenter, MaskMap, ModelId, NeuralError, SegmentationSpec, Segmenter,
};
use thiserror::Error;

use crate::wake::WakeFn;
pub use models::{RegistryMaskModels, installed_mask_models, installed_mask_models_with_plugins};
pub use select::{Prompt, SelectRequest, Selection};

/// The input/output contract of the model that makes masks of `kind`; `None` for
/// [`AiMaskKind::Object`], which the interactive model makes from clicks.
#[must_use]
pub const fn spec(kind: AiMaskKind) -> Option<SegmentationSpec> {
    match kind {
        AiMaskKind::Subject => Some(SegmentationSpec::SUBJECT),
        AiMaskKind::Sky => Some(SegmentationSpec::SKY),
        AiMaskKind::Object => None,
    }
}

/// The frontend's wgpu device and queue, for optional WGSL mask inference.
#[derive(Clone, Debug)]
pub struct MaskGpuDevice {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

enum GpuSlot {
    Device(MaskGpuDevice),
    #[cfg(test)]
    Fake,
}

/// Keeps `State::gpu_in_flight` incremented until dropped, so `release_gpu()` cannot return
/// while a runner built from a GPU lease is still alive.
pub(super) struct GpuLeaseToken {
    shared: Option<Arc<Shared>>,
}

impl GpuLeaseToken {
    pub(super) const fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared: Some(shared),
        }
    }

    pub(super) const fn empty() -> Self {
        Self { shared: None }
    }
}

impl Drop for GpuLeaseToken {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let mut state = shared.lock();
            state.gpu_in_flight = state.gpu_in_flight.saturating_sub(1);
            let done = state.gpu_in_flight == 0;
            drop(state);
            if done {
                shared.released.notify_all();
            }
        }
    }
}

/// A loaded segmentation model and whether it holds resources on the frontend's wgpu device.
#[derive(Debug)]
pub struct LoadedSegmenter {
    pub segmenter: Segmenter,
    pub uses_frontend_gpu: bool,
    // Declared after `segmenter` so the runner drops before `gpu_in_flight` decrements.
    gpu_token: Option<GpuLeaseToken>,
}

impl std::fmt::Debug for GpuLeaseToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpuLeaseToken")
            .field("active", &self.shared.is_some())
            .finish()
    }
}

impl LoadedSegmenter {
    #[must_use]
    pub const fn cpu(segmenter: Segmenter) -> Self {
        Self {
            segmenter,
            uses_frontend_gpu: false,
            gpu_token: None,
        }
    }

    #[must_use]
    pub fn gpu(segmenter: Segmenter, lease: MaskGpuLease<'_>) -> Self {
        Self {
            segmenter,
            uses_frontend_gpu: true,
            gpu_token: Some(lease.into_token()),
        }
    }

    #[cfg(test)]
    pub(crate) fn gpu_for_test(segmenter: Segmenter, lease: TestGpuLease) -> Self {
        Self {
            segmenter,
            uses_frontend_gpu: true,
            gpu_token: Some(lease.token),
        }
    }

    pub(super) fn into_parts(self) -> (Segmenter, Option<GpuLeaseToken>) {
        (self.segmenter, self.gpu_token)
    }
}

enum GpuAccessInner<'a> {
    None,
    Direct(&'a MaskGpuDevice),
    Shared(&'a Arc<Shared>),
}

/// Lazy access to the frontend's wgpu device during model loading.
///
/// Providers call [`Self::borrow`] only when they are actually about to load a GPU graph, so
/// [`MaskService::release_gpu`] never waits on CPU-only ONNX loads.
pub struct MaskGpuAccess<'a>(GpuAccessInner<'a>);

impl<'a> MaskGpuAccess<'a> {
    #[must_use]
    pub const fn none() -> Self {
        Self(GpuAccessInner::None)
    }

    #[must_use]
    pub const fn from_device(device: &'a MaskGpuDevice) -> Self {
        Self(GpuAccessInner::Direct(device))
    }

    pub(super) const fn from_shared(shared: &'a Arc<Shared>) -> Self {
        Self(GpuAccessInner::Shared(shared))
    }

    /// Borrow the frontend's wgpu device if one is attached. While the returned lease (or any
    /// [`LoadedSegmenter::gpu`] created from it) is alive, [`MaskService::release_gpu`] waits.
    #[must_use]
    pub fn borrow(&self) -> Option<MaskGpuLease<'a>> {
        match self.0 {
            GpuAccessInner::None => None,
            GpuAccessInner::Direct(device) => Some(MaskGpuLease {
                device: Some(device.clone()),
                token: Some(GpuLeaseToken::empty()),
                _marker: std::marker::PhantomData,
            }),
            GpuAccessInner::Shared(shared) => {
                let mut state = shared.lock();
                match state.gpu.as_ref() {
                    Some(GpuSlot::Device(device)) => {
                        let device = device.clone();
                        state.gpu_in_flight += 1;
                        Some(MaskGpuLease {
                            device: Some(device),
                            token: Some(GpuLeaseToken::new(Arc::clone(shared))),
                            _marker: std::marker::PhantomData,
                        })
                    }
                    _ => None,
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn borrow_test_slot(&self) -> Option<TestGpuLease> {
        match self.0 {
            GpuAccessInner::Shared(shared) => {
                let mut state = shared.lock();
                if state.gpu.is_some() {
                    state.gpu_in_flight += 1;
                    Some(TestGpuLease {
                        token: GpuLeaseToken::new(Arc::clone(shared)),
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

/// Scoped handle to the frontend's wgpu device obtained from [`MaskGpuAccess::borrow`].
pub struct MaskGpuLease<'a> {
    // Declared before `token` so device/queue clones drop before `gpu_in_flight` decrements.
    device: Option<MaskGpuDevice>,
    token: Option<GpuLeaseToken>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl MaskGpuLease<'_> {
    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        // Only cleared in `Drop` or `into_token`.
        &self.device.as_ref().expect("lease is alive").device
    }

    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        // Only cleared in `Drop` or `into_token`.
        &self.device.as_ref().expect("lease is alive").queue
    }

    /// Release the temporary device/queue clones while keeping `gpu_in_flight` held until the
    /// returned token is dropped.
    pub(super) fn into_token(mut self) -> GpuLeaseToken {
        self.device = None;
        self.token.take().unwrap_or_else(GpuLeaseToken::empty)
    }
}

impl Drop for MaskGpuLease<'_> {
    fn drop(&mut self) {
        self.device = None;
        self.token = None;
    }
}

#[cfg(test)]
pub(crate) struct TestGpuLease {
    token: GpuLeaseToken,
}

/// Where segmentation models come from. Called on the service's thread, so
/// loading a large model never blocks the caller.
pub trait MaskModelProvider: Send + Sync {
    /// The model that finds masks of `kind` on its own (Subject, Sky).
    fn load(&self, kind: AiMaskKind) -> Result<Segmenter, NeuralError>;

    /// Like [`Self::load`], with lazy access to the frontend's wgpu device.
    fn load_with_gpu(
        &self,
        kind: AiMaskKind,
        gpu: &MaskGpuAccess<'_>,
    ) -> Result<LoadedSegmenter, NeuralError> {
        let _ = gpu;
        self.load(kind).map(LoadedSegmenter::cpu)
    }

    /// The interactive model of object selection: the installed one with the id `selected`
    /// if there is one, otherwise the default one.
    fn load_interactive(&self, selected: Option<&str>)
    -> Result<InteractiveSegmenter, NeuralError>;
}

/// Bounds of a [`MaskService`].
#[derive(Debug, Clone, Copy)]
pub struct MaskServiceLimits {
    /// Largest proxy, in pixels, that is segmented; a bigger one fails
    /// instead of allocating. Proxies are meant to be around 1024 px.
    pub max_proxy_pixels: usize,
    /// Memory the cached masks may use together.
    pub cache_bytes: usize,
    /// Memory the cached encodings of object selection may use together. One photo takes
    /// about 16 MB with SAM 2.1.
    pub embedding_cache_bytes: usize,
}

impl Default for MaskServiceLimits {
    fn default() -> Self {
        Self {
            max_proxy_pixels: 2048 * 2048,
            cache_bytes: 64 * 1024 * 1024,
            embedding_cache_bytes: 64 * 1024 * 1024,
        }
    }
}

/// One photo to segment.
#[derive(Debug, Clone)]
pub struct MaskRequest {
    /// Identifies the photo in the cache. RAW files are immutable, so the
    /// path is its identity.
    pub photo: PathBuf,
    pub kind: AiMaskKind,
    /// Neutral proxy render of the photo. The mask has this size.
    pub proxy: Arc<DisplayRgbImage<u8>>,
}

/// Names one request in the events that answer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaskTicket(u64);

/// Where a job is, for a progress display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskStage {
    LoadingModel,
    /// The interactive model's encoder looks at the photo, once per photo and model.
    Encoding,
    Segmenting,
}

/// A finished mask.
#[derive(Debug)]
pub struct MaskResult {
    pub photo: PathBuf,
    pub kind: AiMaskKind,
    pub model: ModelId,
    pub map: Arc<MaskMap>,
    /// Which execution provider ran the model, such as "GPU (WebGPU)".
    pub execution_provider: String,
    /// The mask came from the cache; no model ran.
    pub from_cache: bool,
    /// Time the model took (not the one of the cached run).
    pub elapsed: Duration,
}

/// Why a request produced no mask.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MaskFailure {
    #[error("the {} model is not installed ({path})", kind_name(*.kind))]
    ModelMissing { kind: AiMaskKind, path: String },
    #[error("the proxy has {pixels} pixels; at most {max} are segmented")]
    ProxyTooLarge { pixels: usize, max: usize },
    #[error("{reason}")]
    Failed { reason: String },
}

fn kind_name(kind: AiMaskKind) -> &'static str {
    match kind {
        AiMaskKind::Subject => "subject",
        AiMaskKind::Sky => "sky",
        AiMaskKind::Object => "object selection",
    }
}

/// What happened to a request. Every request ends with exactly one of
/// `Ready` (a [`MaskRequest`]), `Selected` (a [`SelectRequest`]), `Cancelled` or `Failed`.
#[derive(Debug, Clone)]
pub enum MaskEvent {
    Progress {
        ticket: MaskTicket,
        stage: MaskStage,
    },
    Ready {
        ticket: MaskTicket,
        result: Arc<MaskResult>,
    },
    Selected {
        ticket: MaskTicket,
        result: Arc<Selection>,
    },
    /// Superseded by a newer request, or cancelled.
    Cancelled { ticket: MaskTicket },
    Failed {
        ticket: MaskTicket,
        failure: MaskFailure,
    },
}

/// What a job does.
enum JobRequest {
    Detect(MaskRequest),
    Select(SelectRequest),
}

/// A job waiting for the worker, or being run by it.
struct Job {
    ticket: MaskTicket,
    request: JobRequest,
    cancellation: CancellationToken,
}

#[derive(Default)]
struct State {
    next_ticket: u64,
    /// The queue of one.
    pending: Option<Job>,
    /// Cancels the running job.
    active: Option<CancellationToken>,
    /// Loaded models are stale.
    models_changed: bool,
    /// The frontend's wgpu device, when one is attached.
    gpu: Option<GpuSlot>,
    /// Idle GPU-backed runners live here so `release_gpu()` can drop them immediately without
    /// waiting for the worker thread.
    gpu_models: HashMap<AiMaskKind, Arc<Segmenter>>,
    /// Active `MaskGpuLease`s and active GPU `segment()` runs.
    gpu_in_flight: usize,
    exited: bool,
    closed: bool,
}

/// What the service handle and its thread share.
pub(super) struct Shared {
    state: Mutex<State>,
    signal: Condvar,
    /// Signaled when `gpu_in_flight` drops to 0 or the worker exits.
    released: Condvar,
    events: mpsc::Sender<MaskEvent>,
    wake: WakeFn,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // The state is only ever left consistent, so a poisoned lock is usable.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn emit(&self, event: MaskEvent) {
        // The receiver is gone when the service was dropped.
        if self.events.send(event).is_ok() {
            (self.wake)();
        }
    }
}

/// The mask inference service. Dropping it cancels the running job and ends
/// its thread.
pub struct MaskService {
    shared: Arc<Shared>,
    events: mpsc::Receiver<MaskEvent>,
}

impl MaskService {
    pub fn start(
        provider: Arc<dyn MaskModelProvider>,
        limits: MaskServiceLimits,
        wake: WakeFn,
    ) -> std::io::Result<Self> {
        let (sender, events) = mpsc::channel();
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            signal: Condvar::new(),
            released: Condvar::new(),
            events: sender,
            wake,
        });
        let worker = worker::Worker::new(Arc::clone(&shared), provider, limits);
        thread::Builder::new()
            .name("rohditor-mask-inference".to_owned())
            .spawn(move || worker.run())?;
        Ok(Self { shared, events })
    }

    /// Segment a photo. Cancels the running job and replaces a queued one.
    pub fn request(&self, request: MaskRequest) -> MaskTicket {
        self.enqueue(JobRequest::Detect(request))
    }

    /// Select what the clicks of `request` point at, or only prepare the photo for that. Like
    /// [`Self::request`], it cancels the running job and replaces a queued one; an encoding that
    /// has started is still finished and cached, so the next request on the photo reuses it.
    pub fn select(&self, request: SelectRequest) -> MaskTicket {
        self.enqueue(JobRequest::Select(request))
    }

    fn enqueue(&self, request: JobRequest) -> MaskTicket {
        let mut state = self.shared.lock();
        state.next_ticket += 1;
        let ticket = MaskTicket(state.next_ticket);
        if let Some(active) = &state.active {
            active.cancel();
        }
        let replaced = state.pending.replace(Job {
            ticket,
            request,
            cancellation: CancellationToken::new(),
        });
        drop(state);
        if let Some(job) = replaced {
            self.shared
                .emit(MaskEvent::Cancelled { ticket: job.ticket });
        }
        self.shared.signal.notify_one();
        ticket
    }

    /// Cancel the running job and drop the queued one.
    pub fn cancel(&self) {
        let mut state = self.shared.lock();
        if let Some(active) = &state.active {
            active.cancel();
        }
        let dropped = state.pending.take();
        drop(state);
        if let Some(job) = dropped {
            self.shared
                .emit(MaskEvent::Cancelled { ticket: job.ticket });
        }
    }

    /// The installed models changed: load them again for the next request.
    pub fn models_changed(&self) {
        self.shared.lock().models_changed = true;
        self.shared.signal.notify_one();
    }

    /// Attach (or clear) the frontend's wgpu device for optional WGSL mask inference.
    /// Existing loaded models are dropped before the next request.
    pub fn set_gpu(&self, gpu: Option<MaskGpuDevice>) {
        self.set_gpu_slot(gpu.map(GpuSlot::Device));
    }

    #[cfg(test)]
    pub(crate) fn set_fake_gpu_for_test(&self) {
        self.set_gpu_slot(Some(GpuSlot::Fake));
    }

    fn set_gpu_slot(&self, slot: Option<GpuSlot>) {
        let mut state = self.shared.lock();
        state.gpu = slot;
        let dropped = std::mem::take(&mut state.gpu_models);
        state.models_changed = true;
        drop(state);
        drop(dropped);
        self.shared.signal.notify_one();
    }

    /// Detach the wgpu device, drop idle GPU-backed models immediately, and wait only while a
    /// WGSL load lease or GPU `segment()` run is actively in flight. Returns immediately when
    /// idle or running CPU-only ONNX work, so quitting never blocks on CPU inference.
    pub fn release_gpu(&self) {
        let mut state = self.shared.lock();
        state.gpu = None;
        let dropped = std::mem::take(&mut state.gpu_models);
        state.models_changed = true;
        if state.gpu_in_flight == 0 {
            drop(state);
            drop(dropped);
            self.shared.signal.notify_one();
            return;
        }
        if let Some(active) = &state.active {
            active.cancel();
        }
        self.shared.signal.notify_one();
        // Release idle GPU runners without holding the mutex.
        let mut state = {
            drop(state);
            drop(dropped);
            self.shared.lock()
        };
        while !state.exited && state.gpu_in_flight > 0 {
            state = self
                .shared
                .released
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    pub fn try_events(&self) -> impl Iterator<Item = MaskEvent> + '_ {
        self.events.try_iter()
    }
}

impl Drop for MaskService {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.closed = true;
        if let Some(active) = &state.active {
            active.cancel();
        }
        drop(state);
        self.shared.signal.notify_one();
    }
}
