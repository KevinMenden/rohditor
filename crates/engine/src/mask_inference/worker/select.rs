//! Object selection on the service's thread: load the interactive model, encode the photo once
//! (or take its encoding from the cache), then decode the clicks.

use std::sync::Arc;
use std::time::Instant;

use rohditor_edit::AiMaskKind;
use rohditor_neural::{ImageEmbedding, InteractiveSegmenter, NeuralError};
use tracing::info;

use super::{Stopped, Worker};
use crate::mask_inference::cache::EmbeddingKey;
use crate::mask_inference::{
    Job, MaskEvent, MaskFailure, MaskStage, MaskTicket, SelectRequest, Selection,
};

impl Worker {
    pub(super) fn select(
        &mut self,
        job: &Job,
        request: &SelectRequest,
    ) -> Result<Arc<Selection>, Stopped> {
        self.check_proxy(request.proxy.width(), request.proxy.height())?;
        let segmenter = self.interactive_model(request.model.as_deref(), job.ticket)?;
        let cancelled = || job.cancellation.is_cancelled();
        if cancelled() {
            return Err(Stopped::Cancelled);
        }
        let started = Instant::now();
        let (embedding, from_cache) = self.embedding(&segmenter, job, request)?;
        let mask = match &request.prompt {
            Some(prompt) => Some(segmenter.decode(
                &embedding,
                &prompt.points,
                prompt.previous.as_deref(),
                &cancelled,
            )?),
            None => None,
        };
        let selection = Selection {
            photo: request.photo.clone(),
            model: segmenter.model_id(),
            mask,
            execution_provider: segmenter.execution_provider(),
            from_cache,
            elapsed: started.elapsed(),
        };
        info!(
            photo = %request.photo.display(),
            provider = %selection.execution_provider,
            points = request.prompt.as_ref().map_or(0, |prompt| prompt.points.len()),
            encoded = !from_cache,
            elapsed_ms = selection.elapsed.as_millis(),
            "object selection answered"
        );
        Ok(Arc::new(selection))
    }

    /// The encoding of the photo, from the cache or made now. The encoder cannot be stopped once
    /// it runs, so a finished encoding is cached even when the job was cancelled meanwhile: the
    /// next click on the photo needs it.
    fn embedding(
        &mut self,
        segmenter: &InteractiveSegmenter,
        job: &Job,
        request: &SelectRequest,
    ) -> Result<(Arc<ImageEmbedding>, bool), Stopped> {
        let key = EmbeddingKey {
            photo: request.photo.clone(),
            model: segmenter.model_id(),
            proxy_size: (request.proxy.width(), request.proxy.height()),
        };
        if let Some(cached) = self.embeddings.get(&key) {
            return Ok((cached, true));
        }
        self.shared.emit(MaskEvent::Progress {
            ticket: job.ticket,
            stage: MaskStage::Encoding,
        });
        let cancelled = || job.cancellation.is_cancelled();
        let embedding = Arc::new(segmenter.encode(&request.proxy, &cancelled)?);
        self.embeddings.insert(key, Arc::clone(&embedding));
        if job.cancellation.is_cancelled() {
            return Err(Stopped::Cancelled);
        }
        Ok((embedding, false))
    }

    /// The interactive model for the id `selected`, loading it first when needed or when
    /// another one was chosen meanwhile.
    fn interactive_model(
        &mut self,
        selected: Option<&str>,
        ticket: MaskTicket,
    ) -> Result<Arc<InteractiveSegmenter>, Stopped> {
        if let Some((loaded_for, model)) = &self.interactive
            && loaded_for.as_deref() == selected
        {
            return Ok(Arc::clone(model));
        }
        self.interactive = None;
        self.shared.emit(MaskEvent::Progress {
            ticket,
            stage: MaskStage::LoadingModel,
        });
        let model = match self.provider.load_interactive(selected) {
            Ok(model) => Arc::new(model),
            Err(NeuralError::ModelMissing { path }) => {
                return Err(Stopped::Failed(MaskFailure::ModelMissing {
                    kind: AiMaskKind::Object,
                    path,
                }));
            }
            Err(error) => return Err(error.into()),
        };
        self.interactive = Some((selected.map(str::to_owned), Arc::clone(&model)));
        Ok(model)
    }
}
