//! Background mask inference: a segmentation model turns a small proxy render
//! of a photo into a soft mask (AI masks, epic #160).
//!
//! UI-free, like [`crate::batch_export`]: a frontend starts a [`MaskService`],
//! sends a [`MaskRequest`] and polls [`MaskEvent`]s; it is woken through the
//! same [`WakeFn`] as the other workers.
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
#[cfg(test)]
mod tests;
mod worker;

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use rohditor_core::CancellationToken;
use rohditor_image::DisplayRgbImage;
use rohditor_neural::{MaskMap, ModelId, NeuralError, SegmentationSpec, Segmenter};
use thiserror::Error;

use crate::wake::WakeFn;
pub use models::MaskModelDirectory;

/// What a mask selects, which also picks the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MaskKind {
    /// The salient subject.
    Subject,
    Sky,
}

impl MaskKind {
    /// The input/output contract of this kind's model.
    pub const fn spec(self) -> SegmentationSpec {
        match self {
            Self::Subject => SegmentationSpec::SUBJECT,
            Self::Sky => SegmentationSpec::SKY,
        }
    }
}

/// Where segmentation models come from. Called on the service's thread, so
/// loading a large model never blocks the caller.
pub trait MaskModelProvider: Send + Sync {
    fn load(&self, kind: MaskKind) -> Result<Segmenter, NeuralError>;
}

/// Bounds of a [`MaskService`].
#[derive(Debug, Clone, Copy)]
pub struct MaskServiceLimits {
    /// Largest proxy, in pixels, that is segmented; a bigger one fails
    /// instead of allocating. Proxies are meant to be around 1024 px.
    pub max_proxy_pixels: usize,
    /// Memory the cached masks may use together.
    pub cache_bytes: usize,
}

impl Default for MaskServiceLimits {
    fn default() -> Self {
        Self {
            max_proxy_pixels: 2048 * 2048,
            cache_bytes: 64 * 1024 * 1024,
        }
    }
}

/// One photo to segment.
#[derive(Debug, Clone)]
pub struct MaskRequest {
    /// Identifies the photo in the cache. RAW files are immutable, so the
    /// path is its identity.
    pub photo: PathBuf,
    pub kind: MaskKind,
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
    Segmenting,
}

/// A finished mask.
#[derive(Debug)]
pub struct MaskResult {
    pub photo: PathBuf,
    pub kind: MaskKind,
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
    ModelMissing { kind: MaskKind, path: String },
    #[error("the proxy has {pixels} pixels; at most {max} are segmented")]
    ProxyTooLarge { pixels: usize, max: usize },
    #[error("{reason}")]
    Failed { reason: String },
}

fn kind_name(kind: MaskKind) -> &'static str {
    match kind {
        MaskKind::Subject => "subject",
        MaskKind::Sky => "sky",
    }
}

/// What happened to a request. Every request ends with exactly one of
/// `Ready`, `Cancelled` or `Failed`.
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
    /// Superseded by a newer request, or cancelled.
    Cancelled { ticket: MaskTicket },
    Failed {
        ticket: MaskTicket,
        failure: MaskFailure,
    },
}

/// A job waiting for the worker, or being run by it.
struct Job {
    ticket: MaskTicket,
    request: MaskRequest,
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
    closed: bool,
}

/// What the service handle and its thread share.
struct Shared {
    state: Mutex<State>,
    signal: Condvar,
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
