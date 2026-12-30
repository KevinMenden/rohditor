//! Background neural demosaic for interactive previews.
//!
//! A full-resolution neural pass takes seconds on the CPU, far too long for
//! the newest-wins preview queue, where every slider move cancels the active
//! job. So previews that ask for [`DemosaicAlgorithm::Neural`] are developed
//! with the classic stand-in ([`NEURAL_FALLBACK_DEMOSAIC`]) at once, while this
//! thread builds the neural camera source. Only a change of the camera source
//! itself (another photo, crop, highlights, camera profile) cancels it; edits
//! after the demosaic do not. The finished source goes to the render worker's
//! cache and the frontend is told to ask for a fresh preview, which then uses
//! it. Exports run the neural demosaic directly and never come here.
//!
//! The edit and the comparison ([`PreviewLane`]) each have a pass of their own. The thread runs
//! them one after the other, in the order they were asked for, and neither cancels the other's.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;
use std::time::Instant;

use rohditor_core::{
    CancellationToken, DemosaicedCameraSource, NEURAL_FALLBACK_DEMOSAIC, PipelineError,
    PreviewOptions, RenderOptions,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_raw::RawFrame;
use tracing::info;

use super::*;
use crate::preview_cache::{NeuralKey, PreviewCacheKeys};

/// One neural camera source to build.
struct NeuralJob {
    id: u64,
    lane: PreviewLane,
    document_id: u64,
    keys: PreviewCacheKeys,
    key: NeuralKey,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    options: PreviewOptions,
    cancellation: CancellationToken,
}

/// A finished (or failed) job, handed back to the render worker.
#[derive(Debug)]
pub struct NeuralResult {
    id: u64,
    lane: PreviewLane,
    document_id: u64,
    keys: PreviewCacheKeys,
    key: NeuralKey,
    result: Result<DemosaicedCameraSource, PipelineError>,
}

impl NeuralResult {
    pub(super) const fn document_id(&self) -> u64 {
        self.document_id
    }

    pub(super) const fn lane(&self) -> PreviewLane {
        self.lane
    }
}

/// An interactive job developed from a document's frame, whose demosaic the
/// neural stage may swap for the stand-in.
pub(super) trait RoutedJob {
    /// The photo, frame and recipe the job develops, and its options to route.
    fn routing(&mut self) -> (u64, &Arc<RawFrame>, &EditRecipe, &mut PreviewOptions);
}

macro_rules! routed_jobs {
    ($($job:ty),+ $(,)?) => {$(
        impl RoutedJob for $job {
            fn routing(&mut self) -> (u64, &Arc<RawFrame>, &EditRecipe, &mut PreviewOptions) {
                (self.ticket.document_id, &self.frame, &self.recipe, &mut self.options)
            }
        }
    )+};
}

impl RoutedJob for PreviewJob {
    fn routing(&mut self) -> (u64, &Arc<RawFrame>, &EditRecipe, &mut PreviewOptions) {
        (self.photo_id, &self.frame, &self.recipe, &mut self.options)
    }
}

routed_jobs!(
    WhiteBalanceSampleJob,
    MixerSampleJob,
    ToneSampleJob,
    ColorSampleJob,
    MaskOverlayJob,
    MaskProxyJob,
    CommandJob,
    HeadroomOverlayJob,
    RetouchSourceJob,
);

struct Active {
    id: u64,
    document_id: u64,
    key: NeuralKey,
    cancellation: CancellationToken,
}

/// What [`NeuralStage::route_compared`] decided.
pub(super) enum ComparedRoute {
    /// Render it, with the demosaic that it asks for.
    Ready,
    /// Its neural pass has not finished.
    Running,
    /// Its neural pass failed, with this reason.
    Failed(String),
}

/// Render-worker side: decides which demosaic a job uses now, and owns the
/// background jobs.
pub(super) struct NeuralStage {
    /// Shared with the render worker; used for cache keys.
    pipeline: CpuPipeline,
    jobs: Option<mpsc::Sender<NeuralJob>>,
    /// Indexed by [`PreviewLane::index`], like `failed`.
    active: [Option<Active>; 2],
    /// The last key that failed and why, so a broken model is not retried on every preview.
    failed: [Option<(NeuralKey, String)>; 2],
    /// The [`NeuralJob::id`] of the next pass.
    next_id: u64,
}

impl NeuralStage {
    /// Starts the thread only when the pipeline has a model.
    pub(super) fn start(pipeline: &CpuPipeline, requests: mpsc::Sender<WorkerRequest>) -> Self {
        let jobs = pipeline
            .neural()
            .is_some()
            .then(|| spawn(pipeline.clone(), requests))
            .flatten();
        Self {
            pipeline: pipeline.clone(),
            jobs,
            active: [None, None],
            failed: [None, None],
            next_id: 0,
        }
    }

    /// Set the options `job` runs with now; see [`Self::route`].
    pub(super) fn route_job(
        &mut self,
        job: &mut impl RoutedJob,
        cache: &PreviewCache,
        schedule: Option<PreviewLane>,
    ) {
        let (document_id, frame, recipe, options) = job.routing();
        *options = self.route(document_id, frame, recipe, *options, cache, schedule);
    }

    /// Like [`Self::route_job`] for the edit compared with another demosaic, where the stand-in
    /// must not be taken for the neural one: says when the job cannot be rendered yet or at all.
    pub(super) fn route_compared(
        &mut self,
        job: &mut PreviewJob,
        cache: &PreviewCache,
    ) -> ComparedRoute {
        let wanted = self.pipeline.options_for(&job.recipe, job.options.render);
        self.route_job(job, cache, Some(PreviewLane::Comparison));
        if job.options.render.demosaic == wanted.demosaic {
            return ComparedRoute::Ready;
        }
        if self.is_running(PreviewLane::Comparison) {
            return ComparedRoute::Running;
        }
        let failed = &self.failed[PreviewLane::Comparison.index()];
        ComparedRoute::Failed(failed.as_ref().map_or_else(
            || "the neural demosaic is not running".to_owned(),
            |(_, reason)| reason.clone(),
        ))
    }

    /// The options an interactive job runs with now, with the demosaic that its recipe or else
    /// the app's default asks for. Neural requests use it only when its source is cached; otherwise they get the stand-in and,
    /// with `schedule`, the neural pass of that lane is started in the background.
    fn route(
        &mut self,
        document_id: u64,
        frame: &Arc<RawFrame>,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cache: &PreviewCache,
        schedule: Option<PreviewLane>,
    ) -> PreviewOptions {
        let options = PreviewOptions {
            render: self.pipeline.options_for(recipe, options.render),
            ..options
        };
        if options.render.demosaic != DemosaicAlgorithm::Neural {
            return options;
        }
        let stand_in = PreviewOptions {
            render: RenderOptions {
                demosaic: NEURAL_FALLBACK_DEMOSAIC,
                ..options.render
            },
            ..options
        };
        if self.jobs.is_none() {
            return stand_in;
        }
        let keys =
            PreviewCacheKeys::new_for_pipeline(document_id, frame, recipe, options, &self.pipeline);
        let key = NeuralKey::new(&keys, options, recipe);
        if cache.has_neural(&key) {
            return options;
        }
        let Some(lane) = schedule else {
            return stand_in;
        };
        let running = self.active[lane.index()]
            .as_ref()
            .is_some_and(|active| active.key == key);
        let failed = self.failed[lane.index()]
            .as_ref()
            .is_some_and(|(failed, _)| *failed == key);
        if running || failed {
            return stand_in;
        }
        self.cancel(lane);
        let id = self.next_id;
        self.next_id += 1;
        let cancellation = CancellationToken::new();
        let job = NeuralJob {
            id,
            lane,
            document_id,
            keys,
            key: key.clone(),
            frame: Arc::clone(frame),
            recipe: recipe.clone(),
            options,
            cancellation: cancellation.clone(),
        };
        if self
            .jobs
            .as_ref()
            .is_some_and(|jobs| jobs.send(job).is_ok())
        {
            info!(
                document_id,
                ?lane,
                "neural demosaic started in the background"
            );
            self.active[lane.index()] = Some(Active {
                id,
                document_id,
                key,
                cancellation,
            });
        }
        stand_in
    }

    /// Install a finished source in `cache`, that of the result's lane, and tell the frontend;
    /// report failures once. The worker itself goes on with a comparison that waited for it.
    pub(super) fn finish(
        &mut self,
        result: NeuralResult,
        cache: &mut PreviewCache,
        sink: &EventSink<WorkerEvent>,
    ) {
        let active = &mut self.active[result.lane.index()];
        if active.as_ref().is_some_and(|active| active.id == result.id) {
            *active = None;
        }
        let NeuralResult {
            id: _,
            lane,
            document_id,
            keys,
            key,
            result,
        } = result;
        match result {
            Ok(source) => {
                if cache.install_neural(&keys, key, source) && lane == PreviewLane::Edited {
                    sink.send(WorkerEvent::NeuralDemosaicReady { document_id });
                }
            }
            Err(PipelineError::Cancelled) => {}
            Err(error) => {
                tracing::warn!(%error, "neural demosaic failed");
                self.failed[lane.index()] = Some((key, error.to_string()));
                if lane == PreviewLane::Comparison {
                    return;
                }
                sink.send(WorkerEvent::Warning {
                    document_id,
                    message: format!(
                        "The neural demosaic failed ({error}); showing {} instead.",
                        NEURAL_FALLBACK_DEMOSAIC.stable_name()
                    ),
                });
            }
        }
    }

    /// Stop work for a document that was closed.
    pub(super) fn abandon(&mut self, document_id: u64) {
        for lane in PreviewLane::ALL {
            if self.active[lane.index()]
                .as_ref()
                .is_some_and(|active| active.document_id == document_id)
            {
                self.cancel(lane);
            }
        }
    }

    /// Stop the pass of `lane`, if one is waiting or running.
    pub(super) fn cancel(&mut self, lane: PreviewLane) {
        if let Some(active) = self.active[lane.index()].take() {
            active.cancellation.cancel();
        }
    }

    /// Whether the pass of `lane` is waiting or running.
    pub(super) const fn is_running(&self, lane: PreviewLane) -> bool {
        self.active[lane.index()].is_some()
    }
}

fn spawn(
    pipeline: CpuPipeline,
    requests: mpsc::Sender<WorkerRequest>,
) -> Option<mpsc::Sender<NeuralJob>> {
    let (jobs, receiver) = mpsc::channel::<NeuralJob>();
    let worker = thread::Builder::new()
        .name("rohditor-neural-worker".to_owned())
        .spawn(move || {
            while let Ok(job) = receiver.recv() {
                if job.cancellation.is_cancelled() {
                    continue;
                }
                let started = Instant::now();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    pipeline.prepare_camera_source(
                        &job.frame,
                        &job.recipe,
                        job.options,
                        &job.cancellation,
                    )
                }))
                .unwrap_or_else(|payload| {
                    Err(PipelineError::Neural {
                        reason: panic_message(payload.as_ref()).to_owned(),
                    })
                });
                info!(
                    document_id = job.document_id,
                    elapsed_ms = started.elapsed().as_millis(),
                    ok = result.is_ok(),
                    "neural demosaic finished"
                );
                let finished = NeuralResult {
                    id: job.id,
                    lane: job.lane,
                    document_id: job.document_id,
                    keys: job.keys,
                    key: job.key,
                    result,
                };
                if requests
                    .send(WorkerRequest::NeuralFinished(Box::new(finished)))
                    .is_err()
                {
                    break;
                }
            }
        });
    match worker {
        Ok(_) => Some(jobs),
        Err(error) => {
            tracing::warn!(%error, "could not start the neural demosaic worker");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use rohditor_edit::{DemosaicMethod, HighlightMethod};

    use crate::coordinator::test_support::flat_neural;

    fn neural_pipeline() -> CpuPipeline {
        CpuPipeline::default().with_neural(flat_neural())
    }

    fn neural_options() -> PreviewOptions {
        PreviewOptions {
            render: RenderOptions {
                demosaic: DemosaicAlgorithm::Neural,
                ..RenderOptions::default()
            },
            ..PreviewOptions::default()
        }
    }

    fn next_result(receiver: &mpsc::Receiver<WorkerRequest>) -> Box<NeuralResult> {
        match receiver.recv_timeout(Duration::from_secs(30)) {
            Ok(WorkerRequest::NeuralFinished(result)) => result,
            other => panic!("expected a neural result, got {other:?}"),
        }
    }

    #[test]
    fn previews_use_the_stand_in_until_the_background_pass_is_installed() {
        let pipeline = neural_pipeline();
        let (requests, finished) = mpsc::channel();
        let (events, received) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        let mut stage = NeuralStage::start(&pipeline, requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);

        let route = |stage: &mut NeuralStage, cache: &PreviewCache, recipe: &EditRecipe| {
            stage
                .route(5, &frame, recipe, options, cache, Some(PreviewLane::Edited))
                .render
                .demosaic
        };
        assert_eq!(route(&mut stage, &cache, &recipe), NEURAL_FALLBACK_DEMOSAIC);
        // The same source is not scheduled twice while it runs.
        assert_eq!(route(&mut stage, &cache, &recipe), NEURAL_FALLBACK_DEMOSAIC);
        let result = next_result(&finished);
        assert!(finished.try_recv().is_err(), "one job only");

        stage.finish(*result, &mut cache, &sink);
        assert!(matches!(
            received.try_recv(),
            Ok(WorkerEvent::NeuralDemosaicReady { document_id: 5 })
        ));
        assert_eq!(
            route(&mut stage, &cache, &recipe),
            DemosaicAlgorithm::Neural
        );

        // Edits after the demosaic reuse the neural source...
        recipe.light.exposure_ev = 1.0;
        assert_eq!(
            route(&mut stage, &cache, &recipe),
            DemosaicAlgorithm::Neural
        );
        // ...a highlight change needs a new pass.
        recipe.raw.highlights.method = HighlightMethod::Clip;
        assert_eq!(route(&mut stage, &cache, &recipe), NEURAL_FALLBACK_DEMOSAIC);
        assert!(next_result(&finished).result.is_ok());
    }

    /// The cached neural source applies the denoise strength itself, so a new
    /// strength develops another image without a second neural pass.
    #[test]
    fn a_new_denoise_strength_reuses_the_neural_source() {
        let pipeline = neural_pipeline();
        let (requests, finished) = mpsc::channel();
        let (events, _received) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        let mut stage = NeuralStage::start(&pipeline, requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);
        stage.route(
            5,
            &frame,
            &recipe,
            options,
            &cache,
            Some(PreviewLane::Edited),
        );
        stage.finish(*next_result(&finished), &mut cache, &sink);

        let mut develop = |strength: f32| {
            recipe.noise_reduction.neural = strength;
            let routed = stage.route(
                5,
                &frame,
                &recipe,
                options,
                &cache,
                Some(PreviewLane::Edited),
            );
            assert_eq!(routed.render.demosaic, DemosaicAlgorithm::Neural);
            let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
            cache
                .prepare_spatial(
                    &pipeline,
                    &frame,
                    &recipe,
                    options,
                    &keys,
                    false,
                    &CancellationToken::new(),
                )
                .expect("spatial")
                .image()
                .data()
                .to_vec()
        };
        let denoised = develop(1.0);
        let grainy = develop(0.0);
        assert_ne!(denoised, grainy);
        assert_eq!(develop(1.0), denoised);
        assert!(finished.try_recv().is_err(), "no second neural pass");
    }

    #[test]
    fn source_scale_previews_keep_the_neural_source() {
        let pipeline = neural_pipeline();
        let (requests, finished) = mpsc::channel();
        let (events, _received) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        let mut stage = NeuralStage::start(&pipeline, requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);
        stage.route(
            5,
            &frame,
            &recipe,
            options,
            &cache,
            Some(PreviewLane::Edited),
        );
        stage.finish(*next_result(&finished), &mut cache, &sink);

        for step in 0..3 {
            recipe.light.exposure_ev = step as f32 * 0.5;
            let routed = stage.route(
                5,
                &frame,
                &recipe,
                options,
                &cache,
                Some(PreviewLane::Edited),
            );
            assert_eq!(routed.render.demosaic, DemosaicAlgorithm::Neural);
            let job = PreviewJob {
                ticket: crate::document::PreviewTicket::edited(5, step, step),
                photo_id: 5,
                development: Development::Edit,
                frame: Arc::clone(&frame),
                recipe: recipe.clone(),
                options: routed,
                plugins: rohditor_core::PluginSet::default(),
                backend: PreviewBackend::Cpu,
                resolution: PreviewResolution::SourceScale,
            };
            let done = super::super::preview_job::process_source_scale_preview(
                job,
                &sink,
                &CancellationToken::new(),
                &pipeline,
                &mut cache,
            );
            assert_eq!(
                done,
                super::super::super::scheduler::PreviewCompletion::Completed
            );
        }
        assert!(finished.try_recv().is_err(), "no second neural pass");
    }

    #[test]
    fn the_method_of_the_edit_decides_whether_a_neural_pass_runs() {
        let pipeline = neural_pipeline();
        let (requests, finished) = mpsc::channel();
        let mut stage = NeuralStage::start(&pipeline, requests);
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut route = |demosaic, options| {
            let recipe = EditRecipe {
                demosaic: Some(demosaic),
                ..EditRecipe::default()
            };
            stage
                .route(
                    1,
                    &frame,
                    &recipe,
                    options,
                    &PreviewCache::default(),
                    Some(PreviewLane::Edited),
                )
                .render
                .demosaic
        };
        assert_eq!(
            route(DemosaicMethod::Rcd, neural_options()),
            DemosaicAlgorithm::Rcd
        );
        assert!(finished.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(
            route(DemosaicMethod::Neural, PreviewOptions::default()),
            NEURAL_FALLBACK_DEMOSAIC
        );
        assert!(next_result(&finished).result.is_ok());
    }

    #[test]
    fn without_a_model_neural_requests_get_the_stand_in() {
        let pipeline = CpuPipeline::default();
        let (requests, _finished) = mpsc::channel();
        let mut stage = NeuralStage::start(&pipeline, requests);
        let frame = Arc::new(crate::coordinator::fake_frame());
        let routed = stage.route(
            1,
            &frame,
            &EditRecipe::default(),
            neural_options(),
            &PreviewCache::default(),
            Some(PreviewLane::Edited),
        );
        assert_eq!(routed.render.demosaic, NEURAL_FALLBACK_DEMOSAIC);
    }
}
