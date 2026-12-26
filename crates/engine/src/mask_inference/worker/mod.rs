//! The service's thread: takes the queued job, loads the model, answers from
//! the cache or runs the network. Object selection's jobs are in `select`.

mod select;

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use rohditor_neural::{InteractiveSegmenter, NeuralError, Segmenter};
use tracing::{info, warn};

use super::cache::{EmbeddingCache, MaskCache, MaskKey};
use super::{
    AiMaskKind, Job, JobRequest, MaskEvent, MaskFailure, MaskGpuAccess, MaskModelProvider,
    MaskRequest, MaskResult, MaskServiceLimits, MaskStage, MaskTicket, Shared,
};

/// How a job ended, short of a mask.
enum Stopped {
    Cancelled,
    Failed(MaskFailure),
}

impl From<NeuralError> for Stopped {
    fn from(error: NeuralError) -> Self {
        match error {
            NeuralError::Cancelled => Self::Cancelled,
            other => Self::Failed(MaskFailure::Failed {
                reason: other.to_string(),
            }),
        }
    }
}

/// Ensures `release_gpu()` cannot block forever if the worker exits or unwinds.
struct ExitGuard(Arc<Shared>);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.gpu_models.clear();
        state.gpu_in_flight = 0;
        state.exited = true;
        drop(state);
        self.0.released.notify_all();
    }
}

/// A model checked out for the current job. Dropping `Gpu` releases the runner reference before
/// decrementing `gpu_in_flight` and waking `release_gpu()`.
enum ActiveModel {
    Cpu(Arc<Segmenter>),
    Gpu {
        shared: Arc<Shared>,
        segmenter: Option<Arc<Segmenter>>,
    },
}

impl ActiveModel {
    fn segmenter(&self) -> &Segmenter {
        match self {
            Self::Cpu(segmenter) => segmenter,
            // Only cleared in `Drop`.
            Self::Gpu { segmenter, .. } => segmenter.as_ref().expect("active model is alive"),
        }
    }

    const fn is_gpu(&self) -> bool {
        matches!(self, Self::Gpu { .. })
    }
}

impl Drop for ActiveModel {
    fn drop(&mut self) {
        if let Self::Gpu { shared, segmenter } = self {
            // Drop our runner handle before waking `release_gpu()`.
            *segmenter = None;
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

pub(super) struct Worker {
    shared: Arc<Shared>,
    provider: Arc<dyn MaskModelProvider>,
    limits: MaskServiceLimits,
    cache: MaskCache,
    /// CPU-backed models stay loaded between jobs. GPU-backed runners live in `Shared::gpu_models`
    /// so `release_gpu()` can drop idle ones immediately.
    models: HashMap<AiMaskKind, Arc<Segmenter>>,
    /// Mask kinds whose WGSL runner failed at runtime; stay on CPU/ONNX until `set_gpu` or
    /// `models_changed`.
    gpu_disabled: HashSet<AiMaskKind>,
    /// Encodings of object selection, by photo and model.
    embeddings: EmbeddingCache,
    /// The interactive model, with the id it was asked for (`None`: the default one).
    interactive: Option<(Option<String>, Arc<InteractiveSegmenter>)>,
}

impl Worker {
    pub(super) fn new(
        shared: Arc<Shared>,
        provider: Arc<dyn MaskModelProvider>,
        limits: MaskServiceLimits,
    ) -> Self {
        Self {
            shared,
            provider,
            limits,
            cache: MaskCache::new(limits.cache_bytes),
            models: HashMap::new(),
            gpu_disabled: HashSet::new(),
            embeddings: EmbeddingCache::new(limits.embedding_cache_bytes),
            interactive: None,
        }
    }

    pub(super) fn run(mut self) {
        let _exit_guard = ExitGuard(Arc::clone(&self.shared));
        while let Some(job) = self.next_job() {
            let ticket = job.ticket;
            let outcome =
                catch_unwind(AssertUnwindSafe(|| self.process(&job))).unwrap_or_else(|payload| {
                    Err(Stopped::Failed(MaskFailure::Failed {
                        reason: format!("mask inference panicked: {}", panic_message(&*payload)),
                    }))
                });
            self.shared.lock().active = None;
            self.shared.emit(match outcome {
                Ok(Answer::Mask(result)) => MaskEvent::Ready { ticket, result },
                Ok(Answer::Selection(result)) => MaskEvent::Selected { ticket, result },
                Err(Stopped::Cancelled) => MaskEvent::Cancelled { ticket },
                Err(Stopped::Failed(failure)) => {
                    warn!(%failure, "mask inference failed");
                    MaskEvent::Failed { ticket, failure }
                }
            });
        }
    }

    /// Blocks until a job is queued; `None` when the service was dropped.
    fn next_job(&mut self) -> Option<Job> {
        let mut state = self.shared.lock();
        loop {
            if std::mem::take(&mut state.models_changed) {
                self.models.clear();
                self.gpu_disabled.clear();
                self.interactive = None;
                let _ = std::mem::take(&mut state.gpu_models);
            }
            if state.closed {
                self.models.clear();
                self.interactive = None;
                let _ = std::mem::take(&mut state.gpu_models);
                return None;
            }
            if let Some(job) = state.pending.take() {
                state.active = Some(job.cancellation.clone());
                return Some(job);
            }
            state = self
                .shared
                .signal
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn process(&mut self, job: &Job) -> Result<Answer, Stopped> {
        match &job.request {
            JobRequest::Detect(request) => self.detect(job, request).map(Answer::Mask),
            JobRequest::Select(request) => self.select(job, request).map(Answer::Selection),
        }
    }

    /// Refuses a proxy larger than the limits allow, before anything is allocated for it.
    fn check_proxy(&self, width: usize, height: usize) -> Result<(), Stopped> {
        let pixels = width.saturating_mul(height);
        if pixels > self.limits.max_proxy_pixels {
            return Err(Stopped::Failed(MaskFailure::ProxyTooLarge {
                pixels,
                max: self.limits.max_proxy_pixels,
            }));
        }
        Ok(())
    }

    /// Finds the subject or the sky of a photo.
    fn detect(&mut self, job: &Job, request: &MaskRequest) -> Result<Arc<MaskResult>, Stopped> {
        self.check_proxy(request.proxy.width(), request.proxy.height())?;
        let active = self.model(request.kind, job.ticket, true)?;
        match self.run_detect(job, request, active.segmenter()) {
            Ok(result) => Ok(result),
            Err(DetectError::Stopped(stopped)) => Err(stopped),
            Err(DetectError::Runtime(error)) => {
                if !active.is_gpu() {
                    return Err(error.into());
                }
                warn!(
                    kind = ?request.kind,
                    %error,
                    "WGSL mask inference failed; falling back to ONNX Runtime"
                );
                drop(active);
                let removed = self.shared.lock().gpu_models.remove(&request.kind);
                drop(removed);
                self.gpu_disabled.insert(request.kind);
                if job.cancellation.is_cancelled() {
                    return Err(Stopped::Cancelled);
                }
                let fallback = self.model(request.kind, job.ticket, false)?;
                self.run_detect(job, request, fallback.segmenter())
                    .map_err(|err| match err {
                        DetectError::Stopped(stopped) => stopped,
                        DetectError::Runtime(err) => err.into(),
                    })
            }
        }
    }

    fn run_detect(
        &mut self,
        job: &Job,
        request: &MaskRequest,
        segmenter: &Segmenter,
    ) -> Result<Arc<MaskResult>, DetectError> {
        if job.cancellation.is_cancelled() {
            return Err(DetectError::Stopped(Stopped::Cancelled));
        }

        // The model is loaded before the cache lookup on purpose: the cache key needs the
        // `ModelId`, and after `models_changed()` the file may differ, so the id must come from
        // the file this service will actually use. A hash-only lookup before loading could skip
        // the load for cached masks later.
        let key = MaskKey {
            photo: request.photo.clone(),
            kind: request.kind,
            model: segmenter.model_id(),
            proxy_size: (request.proxy.width(), request.proxy.height()),
        };
        if let Some(cached) = self.cache.get(&key) {
            info!(photo = %request.photo.display(), "mask served from the cache");
            return Ok(Arc::new(MaskResult {
                photo: cached.photo.clone(),
                kind: cached.kind,
                model: cached.model,
                map: Arc::clone(&cached.map),
                execution_provider: cached.execution_provider.clone(),
                from_cache: true,
                elapsed: cached.elapsed,
            }));
        }

        self.shared.emit(MaskEvent::Progress {
            ticket: job.ticket,
            stage: MaskStage::Segmenting,
        });
        let started = Instant::now();
        let map = match segmenter.segment(&request.proxy, &|| job.cancellation.is_cancelled()) {
            Ok(map) => map,
            Err(NeuralError::Cancelled) => return Err(DetectError::Stopped(Stopped::Cancelled)),
            Err(error) => return Err(DetectError::Runtime(error)),
        };
        let result = Arc::new(MaskResult {
            photo: request.photo.clone(),
            kind: request.kind,
            model: key.model,
            map: Arc::new(map),
            execution_provider: segmenter.execution_provider(),
            from_cache: false,
            elapsed: started.elapsed(),
        });
        info!(
            photo = %request.photo.display(),
            provider = %result.execution_provider,
            width = result.map.width(),
            height = result.map.height(),
            elapsed_ms = result.elapsed.as_millis(),
            "mask segmented"
        );
        // A finished mask is worth keeping even when a newer request has
        // already superseded it: the user may come back to this photo.
        self.cache.insert(key, Arc::clone(&result));
        if job.cancellation.is_cancelled() {
            return Err(DetectError::Stopped(Stopped::Cancelled));
        }
        Ok(result)
    }

    /// The loaded model of `kind`, loading it first when needed.
    fn model(
        &mut self,
        kind: AiMaskKind,
        ticket: MaskTicket,
        allow_gpu: bool,
    ) -> Result<ActiveModel, Stopped> {
        let try_gpu = allow_gpu && !self.gpu_disabled.contains(&kind);
        if try_gpu {
            let mut state = self.shared.lock();
            if let Some(model) = state.gpu_models.get(&kind).cloned() {
                state.gpu_in_flight += 1;
                return Ok(ActiveModel::Gpu {
                    shared: Arc::clone(&self.shared),
                    segmenter: Some(model),
                });
            }
        }
        if let Some(model) = self.models.get(&kind) {
            return Ok(ActiveModel::Cpu(Arc::clone(model)));
        }
        self.shared.emit(MaskEvent::Progress {
            ticket,
            stage: MaskStage::LoadingModel,
        });
        let gpu_access = if try_gpu {
            MaskGpuAccess::from_shared(&self.shared)
        } else {
            MaskGpuAccess::none()
        };
        let loaded = match self.provider.load_with_gpu(kind, &gpu_access) {
            Ok(loaded) => loaded,
            Err(NeuralError::ModelMissing { path }) => {
                return Err(Stopped::Failed(MaskFailure::ModelMissing { kind, path }));
            }
            Err(error) => return Err(error.into()),
        };
        let model = Arc::new(loaded.segmenter);
        if loaded.uses_frontend_gpu {
            let mut state = self.shared.lock();
            // Do not cache into `gpu_models` if `release_gpu()` ran while we were loading.
            if state.gpu.is_some() {
                state.gpu_models.insert(kind, Arc::clone(&model));
            }
            state.gpu_in_flight += 1;
            return Ok(ActiveModel::Gpu {
                shared: Arc::clone(&self.shared),
                segmenter: Some(model),
            });
        }
        self.models.insert(kind, Arc::clone(&model));
        Ok(ActiveModel::Cpu(model))
    }
}

enum DetectError {
    Stopped(Stopped),
    Runtime(NeuralError),
}

/// What a finished job produced.
enum Answer {
    Mask(Arc<MaskResult>),
    Selection(Arc<super::Selection>),
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}
