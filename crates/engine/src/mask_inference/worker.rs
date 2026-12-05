//! The service's thread: takes the queued job, loads the model, answers from
//! the cache or runs the network.

use std::any::Any;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use rohditor_neural::{NeuralError, Segmenter};
use tracing::{info, warn};

use super::cache::{MaskCache, MaskKey};
use super::{
    AiMaskKind, Job, MaskEvent, MaskFailure, MaskModelProvider, MaskResult, MaskServiceLimits,
    MaskStage, MaskTicket, Shared,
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

pub(super) struct Worker {
    shared: Arc<Shared>,
    provider: Arc<dyn MaskModelProvider>,
    limits: MaskServiceLimits,
    cache: MaskCache,
    /// Models stay loaded between jobs: loading takes seconds.
    models: HashMap<AiMaskKind, Arc<Segmenter>>,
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
        }
    }

    pub(super) fn run(mut self) {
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
                Ok(result) => MaskEvent::Ready { ticket, result },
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
            if state.closed {
                return None;
            }
            if std::mem::take(&mut state.models_changed) {
                self.models.clear();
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

    fn process(&mut self, job: &Job) -> Result<Arc<MaskResult>, Stopped> {
        let request = &job.request;
        let pixels = request.proxy.width().saturating_mul(request.proxy.height());
        if pixels > self.limits.max_proxy_pixels {
            return Err(Stopped::Failed(MaskFailure::ProxyTooLarge {
                pixels,
                max: self.limits.max_proxy_pixels,
            }));
        }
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
        if let Some(model) = self.models.get(&kind) {
            return Ok(Arc::clone(model));
        }
        self.shared.emit(MaskEvent::Progress {
            ticket,
            stage: MaskStage::LoadingModel,
        });
        let model = match self.provider.load(kind) {
            Ok(model) => Arc::new(model),
            Err(NeuralError::ModelMissing { path }) => {
                return Err(Stopped::Failed(MaskFailure::ModelMissing { kind, path }));
            }
            Err(error) => return Err(error.into()),
        };
        self.models.insert(kind, Arc::clone(&model));
        Ok(model)
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload")
}
