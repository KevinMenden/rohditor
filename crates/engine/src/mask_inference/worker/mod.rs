//! The service's thread: takes the queued job, loads the model, answers from
//! the cache or runs the network. Object selection's jobs are in `select`.

mod select;

use std::any::Any;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use rohditor_neural::{InteractiveSegmenter, NeuralError, Segmenter};
use tracing::{info, warn};

use super::cache::{EmbeddingCache, MaskCache, MaskKey};
use super::{
    AiMaskKind, Job, JobRequest, MaskEvent, MaskFailure, MaskModelProvider, MaskRequest,
    MaskResult, MaskServiceLimits, MaskStage, MaskTicket, Shared,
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
        state.worker_holds_gpu = false;
        state.exited = true;
        drop(state);
        self.0.released.notify_all();
    }
}

/// Recomputes `worker_holds_gpu` and wakes `release_gpu()` if a `load_with_gpu` call returns
/// an error or unwinds.
struct LoadGpuGuard<'a> {
    shared: &'a Shared,
    has_gpu_models: bool,
    defused: bool,
}

impl Drop for LoadGpuGuard<'_> {
    fn drop(&mut self) {
        if self.defused {
            return;
        }
        let mut state = self.shared.lock();
        state.worker_holds_gpu = self.has_gpu_models;
        drop(state);
        self.shared.released.notify_all();
    }
}

pub(super) struct Worker {
    shared: Arc<Shared>,
    provider: Arc<dyn MaskModelProvider>,
    limits: MaskServiceLimits,
    cache: MaskCache,
    /// Models stay loaded between jobs: loading takes seconds. The bool records whether the
    /// model runs on the frontend's wgpu device (WGSL).
    models: HashMap<AiMaskKind, (Arc<Segmenter>, bool)>,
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
            let gpu_changed = state.gpu_applied_generation != state.gpu_generation;
            if std::mem::take(&mut state.models_changed) || gpu_changed {
                self.models.clear();
                self.interactive = None;
                state.worker_holds_gpu = false;
                if gpu_changed {
                    state.gpu_applied_generation = state.gpu_generation;
                    self.shared.released.notify_all();
                }
            }
            if state.closed {
                self.models.clear();
                self.interactive = None;
                state.worker_holds_gpu = false;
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
        let segmenter = self.model(request.kind, job.ticket)?;
        if job.cancellation.is_cancelled() {
            return Err(Stopped::Cancelled);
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
        let map = segmenter.segment(&request.proxy, &|| job.cancellation.is_cancelled())?;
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
            return Err(Stopped::Cancelled);
        }
        Ok(result)
    }

    /// The loaded model of `kind`, loading it first when needed.
    fn model(&mut self, kind: AiMaskKind, ticket: MaskTicket) -> Result<Arc<Segmenter>, Stopped> {
        if let Some((model, _)) = self.models.get(&kind) {
            return Ok(Arc::clone(model));
        }
        self.shared.emit(MaskEvent::Progress {
            ticket,
            stage: MaskStage::LoadingModel,
        });
        let had_gpu_models = self.models.values().any(|(_, uses_gpu)| *uses_gpu);
        let gpu = {
            let mut state = self.shared.lock();
            if let Some(gpu) = state.gpu.clone() {
                state.worker_holds_gpu = true;
                Some(gpu)
            } else {
                None
            }
        };
        let gpu_was_some = gpu.is_some();
        let mut guard = gpu_was_some.then_some(LoadGpuGuard {
            shared: &self.shared,
            has_gpu_models: had_gpu_models,
            defused: false,
        });
        let loaded = self.provider.load_with_gpu(kind, gpu.as_ref());
        // Drop the temporary device handle before doing anything else.
        drop(gpu);
        let model = match loaded {
            Ok(model) => Arc::new(model),
            Err(NeuralError::ModelMissing { path }) => {
                return Err(Stopped::Failed(MaskFailure::ModelMissing { kind, path }));
            }
            Err(error) => return Err(error.into()),
        };
        let uses_gpu = gpu_was_some && model.execution_provider() == "GPU (WGSL)";
        self.models.insert(kind, (Arc::clone(&model), uses_gpu));
        if let Some(guard) = guard.as_mut() {
            guard.defused = true;
            let mut state = self.shared.lock();
            state.worker_holds_gpu = had_gpu_models || uses_gpu;
            drop(state);
            self.shared.released.notify_all();
        }
        Ok(model)
    }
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
