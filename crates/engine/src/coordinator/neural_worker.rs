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
//! it. The model itself is loaded here too, when a preview first asks for it.
//! Exports run the neural demosaic directly and never come here.
//!
//! The edit and the comparison ([`PreviewLane`]) each have a pass of their own. The thread runs
//! them one after the other, in the order they were asked for, and neither cancels the other's.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;
use std::time::Instant;

use rohditor_core::{
    CancellationToken, DemosaicedCameraSource, NEURAL_FALLBACK_DEMOSAIC, PipelineError,
    PreviewOptions, RenderOptions, resolve_demosaic,
};
use rohditor_demosaic::DemosaicAlgorithm;
use rohditor_edit::EditRecipe;
use rohditor_neural::LazyDemosaicer;
use rohditor_raw::RawFrame;
use tracing::info;

use super::*;
use crate::preview_cache::{NeuralKey, PreviewCacheKeys};

/// One neural camera source to build.
struct NeuralJob {
    id: u64,
    lane: PreviewLane,
    pipeline: CpuPipeline,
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

/// The latest preview of a lane, which waits for its model to load.
struct Loading {
    model: LazyDemosaicer,
    document_id: u64,
    frame: Arc<RawFrame>,
    recipe: EditRecipe,
    options: PreviewOptions,
}

/// What the background thread does.
enum Work {
    Load(LazyDemosaicer),
    Develop(Box<NeuralJob>),
}

/// Render-worker side: decides which demosaic a job uses now, and owns the
/// background jobs.
pub(super) struct NeuralStage {
    requests: mpsc::Sender<WorkerRequest>,
    /// The background thread, started for the first photo that needs it.
    work: Option<mpsc::Sender<Work>>,
    /// Indexed by [`PreviewLane::index`], like `active` and `failed`.
    loading: [Option<Loading>; 2],
    active: [Option<Active>; 2],
    /// The last key that failed and why, so a broken model is not retried on every preview.
    failed: [Option<(NeuralKey, String)>; 2],
    /// The [`NeuralJob::id`] of the next pass.
    next_id: u64,
}

impl NeuralStage {
    pub(super) const fn new(requests: mpsc::Sender<WorkerRequest>) -> Self {
        Self {
            requests,
            work: None,
            loading: [None, None],
            active: [None, None],
            failed: [None, None],
            next_id: 0,
        }
    }

    /// Set the options `job` runs with now; see [`Self::route`].
    pub(super) fn route_job(
        &mut self,
        pipeline: &CpuPipeline,
        job: &mut impl RoutedJob,
        cache: &PreviewCache,
        schedule: Option<PreviewLane>,
    ) {
        let (document_id, frame, recipe, options) = job.routing();
        *options = self.route(
            pipeline,
            document_id,
            frame,
            recipe,
            *options,
            cache,
            schedule,
        );
    }

    /// Like [`Self::route_job`] for the edit compared with another demosaic, where the stand-in
    /// must not be taken for the neural one: says when the job cannot be rendered yet or at all.
    pub(super) fn route_compared(
        &mut self,
        pipeline: &CpuPipeline,
        job: &mut PreviewJob,
        cache: &PreviewCache,
    ) -> ComparedRoute {
        let wanted = asked_demosaic(&job.recipe, job.options);
        if wanted == DemosaicAlgorithm::Neural {
            match pipeline.neural_model(&job.recipe) {
                None => {
                    return ComparedRoute::Failed("the neural model is not installed".to_owned());
                }
                Some(model) => {
                    if let Some(Err(reason)) = model.loaded() {
                        return ComparedRoute::Failed(format!(
                            "the neural model could not be loaded ({reason})"
                        ));
                    }
                }
            }
        }
        self.route_job(pipeline, job, cache, Some(PreviewLane::Comparison));
        if job.options.render.demosaic == wanted {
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
    /// the app's default asks for. Neural requests use it only when the source that the photo's
    /// model in `pipeline` made is cached; otherwise they get the stand-in and,
    /// with `schedule`, the model is loaded and the neural pass of that lane is started in the
    /// background.
    #[allow(clippy::too_many_arguments)]
    fn route(
        &mut self,
        pipeline: &CpuPipeline,
        document_id: u64,
        frame: &Arc<RawFrame>,
        recipe: &EditRecipe,
        options: PreviewOptions,
        cache: &PreviewCache,
        schedule: Option<PreviewLane>,
    ) -> PreviewOptions {
        let with_demosaic = |demosaic| PreviewOptions {
            render: RenderOptions {
                demosaic,
                ..options.render
            },
            ..options
        };
        let asks = asked_demosaic(recipe, options) == DemosaicAlgorithm::Neural;
        // Only ask for a model that the photo needs, because the last two are kept. Not with
        // `CpuPipeline::options_for`, which would load it here.
        let installed = asks.then(|| pipeline.neural_model(recipe)).flatten();
        let model = installed.as_ref().filter(|model| model.is_usable());
        let resolved = resolve_demosaic(recipe, options.render.demosaic, model.is_some());
        let options = with_demosaic(resolved.algorithm);
        let (DemosaicAlgorithm::Neural, Some(model)) = (resolved.algorithm, model) else {
            // Only the latest preview of a lane may start a pass or a warning once the model is
            // there. One that still asks for a model that did not load waits for that report.
            let failed = installed.is_some();
            if let Some(lane) = schedule.filter(|_| !failed) {
                self.loading[lane.index()] = None;
            }
            return options;
        };
        let stand_in = with_demosaic(NEURAL_FALLBACK_DEMOSAIC);
        // Known also while a model that was loaded before is unloaded: what it made still counts.
        let keys = model.id().map(|_| {
            let keys =
                PreviewCacheKeys::new_for_pipeline(document_id, frame, recipe, options, pipeline);
            let key = NeuralKey::new(&keys, options, recipe);
            (keys, key)
        });
        let cached = (keys.as_ref()).is_some_and(|(_, key)| cache.has_neural(key));
        let Some(lane) = schedule else {
            return if cached { options } else { stand_in };
        };
        let (active, failed) = (&self.active[lane.index()], &self.failed[lane.index()]);
        let running_or_failed = keys.as_ref().is_some_and(|(_, key)| {
            (active.as_ref()).is_some_and(|active| active.key == *key)
                || (failed.as_ref()).is_some_and(|(failed, _)| failed == key)
        });
        if cached || running_or_failed {
            self.loading[lane.index()] = None;
            return if cached { options } else { stand_in };
        }
        let (Some((keys, key)), Some(_)) = (keys, model.loaded()) else {
            self.load(
                lane,
                Loading {
                    model: model.clone(),
                    document_id,
                    frame: Arc::clone(frame),
                    recipe: recipe.clone(),
                    options,
                },
            );
            return stand_in;
        };
        self.cancel(lane);
        let id = self.next_id;
        self.next_id += 1;
        let cancellation = CancellationToken::new();
        let job = NeuralJob {
            id,
            lane,
            pipeline: pipeline.clone(),
            document_id,
            keys,
            key: key.clone(),
            frame: Arc::clone(frame),
            recipe: recipe.clone(),
            options,
            cancellation: cancellation.clone(),
        };
        if self.send(Work::Develop(Box::new(job))) {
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

    /// Load a model in the background for the preview of `lane` that waits for it.
    /// [`Self::model_loaded`] goes on from there.
    fn load(&mut self, lane: PreviewLane, loading: Loading) {
        let on_its_way = (self.loading.iter().flatten()).any(|one| one.model == loading.model);
        // The thread is not to finish a pass of the lane's last model first.
        self.cancel(lane);
        if on_its_way || self.send(Work::Load(loading.model.clone())) {
            self.loading[lane.index()] = Some(loading);
        }
    }

    /// Start the pass of each preview whose model is there now, or report that it did not load.
    pub(super) fn model_loaded(
        &mut self,
        pipeline: &CpuPipeline,
        edit_cache: &PreviewCache,
        compared_cache: &PreviewCache,
        sink: &EventSink<WorkerEvent>,
    ) {
        for lane in PreviewLane::ALL {
            let Some(waiting) =
                self.loading[lane.index()].take_if(|loading| loading.model.loaded().is_some())
            else {
                continue;
            };
            let document_id = waiting.document_id;
            // Another model may have taken its place, or it was unloaded for others meanwhile:
            // then the preview goes on with the one that is there now.
            let current = pipeline.neural_model(&waiting.recipe);
            if let Some(Err(reason)) = waiting.model.loaded()
                && current.as_ref() == Some(&waiting.model)
            {
                if lane == PreviewLane::Edited {
                    sink.send(WorkerEvent::Warning {
                        document_id,
                        message: format!(
                            "The neural model could not be loaded ({reason}); showing {} instead.",
                            NEURAL_FALLBACK_DEMOSAIC.stable_name()
                        ),
                    });
                }
                continue;
            }
            let cache = match lane {
                PreviewLane::Edited => edit_cache,
                PreviewLane::Comparison => compared_cache,
            };
            let routed = self.route(
                pipeline,
                document_id,
                &waiting.frame,
                &waiting.recipe,
                waiting.options,
                cache,
                Some(lane),
            );
            // The source of a model that was chosen before may still be there.
            if routed.render.demosaic == DemosaicAlgorithm::Neural && lane == PreviewLane::Edited {
                sink.send(WorkerEvent::NeuralDemosaicReady { document_id });
            }
        }
    }

    /// Hand `work` to the background thread; `false` when there is none.
    fn send(&mut self, work: Work) -> bool {
        if self.work.is_none() {
            self.work = spawn(self.requests.clone());
        }
        self.work
            .as_ref()
            .is_some_and(|sender| sender.send(work).is_ok())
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
            self.loading[lane.index()].take_if(|waiting| waiting.document_id == document_id);
        }
    }

    /// Stop the pass of `lane`, if one is waiting or running.
    pub(super) fn cancel(&mut self, lane: PreviewLane) {
        if let Some(active) = self.active[lane.index()].take() {
            active.cancellation.cancel();
        }
        self.loading[lane.index()] = None;
    }

    /// Whether the pass of `lane` is waiting for a model or running.
    pub(super) fn is_running(&self, lane: PreviewLane) -> bool {
        self.active[lane.index()].is_some() || self.loading[lane.index()].is_some()
    }
}

/// What a photo asks to be developed with, whether or not there is a model for it.
fn asked_demosaic(recipe: &EditRecipe, options: PreviewOptions) -> DemosaicAlgorithm {
    resolve_demosaic(recipe, options.render.demosaic, true).algorithm
}

fn spawn(requests: mpsc::Sender<WorkerRequest>) -> Option<mpsc::Sender<Work>> {
    let (sender, receiver) = mpsc::channel::<Work>();
    let worker = thread::Builder::new()
        .name("rohditor-neural-worker".to_owned())
        .spawn(move || {
            while let Ok(work) = receiver.recv() {
                let job = match work {
                    Work::Load(model) => {
                        // What came of it stays with the model.
                        let _ = model.get();
                        if requests.send(WorkerRequest::NeuralModelLoaded).is_err() {
                            break;
                        }
                        continue;
                    }
                    Work::Develop(job) => *job,
                };
                if job.cancellation.is_cancelled() {
                    continue;
                }
                let started = Instant::now();
                let result = catch_unwind(AssertUnwindSafe(|| {
                    job.pipeline.prepare_camera_source(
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
        Ok(_) => Some(sender),
        Err(error) => {
            tracing::warn!(%error, "could not start the neural demosaic worker");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rohditor_neural::NeuralDemosaicer;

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
        let mut stage = NeuralStage::new(requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);

        let route = |stage: &mut NeuralStage, cache: &PreviewCache, recipe: &EditRecipe| {
            stage
                .route(
                    &pipeline,
                    5,
                    &frame,
                    recipe,
                    options,
                    cache,
                    Some(PreviewLane::Edited),
                )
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
        let mut stage = NeuralStage::new(requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        recipe.raw.highlights.method = HighlightMethod::Off;
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);
        stage.route(
            &pipeline,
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
                &pipeline,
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
        let mut stage = NeuralStage::new(requests);
        let mut cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut recipe = EditRecipe::default();
        let options = neural_options();
        let keys = PreviewCacheKeys::new_for_pipeline(5, &frame, &recipe, options, &pipeline);
        cache.prepare(&keys, &frame);
        stage.route(
            &pipeline,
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
                &pipeline,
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
        let mut stage = NeuralStage::new(requests);
        let frame = Arc::new(crate::coordinator::fake_frame());
        let mut route = |demosaic, options| {
            let recipe = EditRecipe {
                demosaic: Some(demosaic),
                ..EditRecipe::default()
            };
            stage
                .route(
                    &pipeline,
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

    /// The first preview asks for Neural, the second one comes when the model is loaded but the
    /// stage has not heard of it yet. Returns the demosaic pass that runs then and the warnings.
    fn after_a_newer_preview(
        load: impl Fn() -> Result<Arc<NeuralDemosaicer>, String> + Send + Sync + 'static,
        newer: &EditRecipe,
    ) -> (Option<NeuralKey>, Vec<String>) {
        let pipeline =
            CpuPipeline::default().with_neural_models(Arc::new(LazyDemosaicer::new(load)));
        let (requests, reports) = mpsc::channel();
        let (events, received) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        let mut stage = NeuralStage::new(requests);
        let cache = PreviewCache::default();
        let compared_cache = PreviewCache::default();
        let frame = Arc::new(crate::coordinator::fake_frame());
        let route = |stage: &mut NeuralStage, recipe: &EditRecipe| {
            stage.route(
                &pipeline,
                1,
                &frame,
                recipe,
                neural_options(),
                &cache,
                Some(PreviewLane::Edited),
            );
        };
        route(&mut stage, &EditRecipe::default());
        assert!(matches!(
            reports.recv_timeout(Duration::from_secs(30)),
            Ok(WorkerRequest::NeuralModelLoaded)
        ));
        route(&mut stage, newer);
        stage.model_loaded(&pipeline, &cache, &compared_cache, &sink);
        let warnings = received.try_iter().filter_map(|event| match event {
            WorkerEvent::Warning { message, .. } => Some(message),
            _ => None,
        });
        (
            stage.active[PreviewLane::Edited.index()]
                .as_ref()
                .map(|active| active.key.clone()),
            warnings.collect(),
        )
    }

    #[test]
    fn a_loaded_model_serves_the_latest_preview_only() {
        let rcd = EditRecipe {
            demosaic: Some(DemosaicMethod::Rcd),
            ..EditRecipe::default()
        };
        let mut clipped = EditRecipe::default();
        clipped.raw.highlights.method = HighlightMethod::Clip;
        let load = || Ok(flat_neural());
        assert_eq!(after_a_newer_preview(load, &rcd).0, None);

        let frame = Arc::new(crate::coordinator::fake_frame());
        let options = neural_options();
        let (running, _) = after_a_newer_preview(load, &clipped);
        let running = running.expect("the pass of the newer preview");
        // The key names the model too, so compare what the two edits change.
        let expected = {
            let pipeline = neural_pipeline();
            let keys = PreviewCacheKeys::new_for_pipeline(1, &frame, &clipped, options, &pipeline);
            NeuralKey::new(&keys, options, &clipped)
        };
        assert_eq!(running, expected);
    }

    #[test]
    fn a_model_that_does_not_load_is_reported_only_while_the_photo_asks_for_it() {
        let rcd = EditRecipe {
            demosaic: Some(DemosaicMethod::Rcd),
            ..EditRecipe::default()
        };
        let load = || Err("damaged".to_owned());
        assert!(after_a_newer_preview(load, &rcd).1.is_empty());
        let (_, warnings) = after_a_newer_preview(load, &EditRecipe::default());
        assert_eq!(warnings.len(), 1);
    }

    /// Hands out a model of its own for each answer, as if others were asked for in between.
    #[derive(Debug)]
    struct Unloading(std::sync::Mutex<LazyDemosaicer>);

    impl rohditor_core::NeuralModels for Unloading {
        fn model(&self, _: Option<&rohditor_edit::NeuralModel>) -> Option<LazyDemosaicer> {
            Some(self.0.lock().expect("the model").clone())
        }
    }

    #[test]
    fn a_model_that_was_unloaded_for_others_loads_again_and_its_source_stays() {
        let models = Arc::new(Unloading(std::sync::Mutex::new(LazyDemosaicer::new(
            || Ok(flat_neural()),
        ))));
        let unload = || {
            let mut model = models.0.lock().expect("the model");
            *model = model.unloaded();
        };
        let pipeline = CpuPipeline::default().with_neural_models(models.clone());
        let (requests, reports) = mpsc::channel();
        let (events, _received) = mpsc::channel();
        let sink = EventSink::new(events, crate::wake::noop());
        let mut stage = NeuralStage::new(requests);
        let (mut cache, compared) = (PreviewCache::default(), PreviewCache::default());
        let frame = Arc::new(crate::coordinator::fake_frame());
        let route = |stage: &mut NeuralStage, cache: &PreviewCache| {
            let (recipe, lane) = (EditRecipe::default(), Some(PreviewLane::Edited));
            let options = neural_options();
            (stage
                .route(&pipeline, 1, &frame, &recipe, options, cache, lane)
                .render)
                .demosaic
        };
        let loaded = || {
            let report = reports.recv_timeout(Duration::from_secs(30));
            assert!(matches!(report, Ok(WorkerRequest::NeuralModelLoaded)));
        };
        let edited = PreviewLane::Edited.index();

        // Unloaded before the stage hears that it was loaded: the preview waits for it again.
        route(&mut stage, &cache);
        loaded();
        unload();
        stage.model_loaded(&pipeline, &cache, &compared, &sink);
        assert!(stage.loading[edited].is_some());
        loaded();
        stage.model_loaded(&pipeline, &cache, &compared, &sink);
        assert!(stage.active[edited].is_some());

        // Unloaded while its pass runs and after it: neither loads it again.
        unload();
        route(&mut stage, &cache);
        assert!(stage.active[edited].is_some() && stage.loading[edited].is_none());
        let result = next_result(&reports);
        cache.prepare(&result.keys, &frame);
        stage.finish(*result, &mut cache, &sink);
        assert_eq!(route(&mut stage, &cache), DemosaicAlgorithm::Neural);
        assert!(stage.loading[edited].is_none());
    }

    #[test]
    fn without_a_model_neural_requests_get_the_stand_in() {
        let pipeline = CpuPipeline::default();
        let (requests, _finished) = mpsc::channel();
        let mut stage = NeuralStage::new(requests);
        let frame = Arc::new(crate::coordinator::fake_frame());
        let routed = stage.route(
            &pipeline,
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
