//! Writing smart previews in the background.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;

use rayon::{ThreadPool, ThreadPoolBuilder};
use rohditor_core::{CancellationToken, CpuPipeline, PipelineError, RenderOptions};
use rohditor_raw::{RawDecoder, RawFrame, RawlerDecoder};
use rohditor_smartpreview::encode_smart_preview;

use super::folder_run::{FolderJob, FolderRun};
use super::{RefreshError, SmartPreviews, outdated_in, store};
use crate::luts::LutLibrary;
use crate::models::ActiveDemosaicModel;
use crate::noise_cache::NoiseCache;
use crate::pipeline::session_pipeline;
use crate::wake::WakeFn;

/// A photo whose smart preview may be missing or out of date.
struct Request {
    raw_file: PathBuf,
    /// The decoded photo while the frontend still has it open. Not kept alive by the queue, which
    /// would otherwise hold every photo the user pages through.
    frame: Weak<RawFrame>,
    render_options: RenderOptions,
    automatic_noise_reduction: bool,
}

/// A folder whose outdated smart previews are to be renewed, with the editor's settings.
struct FolderRequest {
    folder: PathBuf,
    render_options: RenderOptions,
    automatic_noise_reduction: bool,
}

enum Job {
    Photo(Request),
    /// One step of a folder that the user asked for.
    Run(FolderJob),
    Folder(FolderRequest),
}

/// What the worker does outside the queue.
enum Work {
    Photo(Request, CancellationToken),
    Run(FolderJob),
}

#[derive(Default)]
struct Queue {
    /// Photos the user opened or edited. They go first.
    waiting: VecDeque<Request>,
    /// Folders the user asked for as a whole. The first one goes back to the front after each
    /// photo, so that opened photos come in between.
    runs: VecDeque<FolderJob>,
    /// Cancels the run whose photo is being developed.
    active_run: Option<CancellationToken>,
    /// Folders still to be looked through.
    folders: VecDeque<FolderRequest>,
    /// What was found in the folders.
    outdated: VecDeque<Request>,
    /// Cancels the photo being developed.
    active: Option<CancellationToken>,
    stopped: bool,
}

impl Queue {
    fn pop(&mut self) -> Option<Job> {
        let opened = self.waiting.pop_front().map(Job::Photo);
        opened
            .or_else(|| self.runs.pop_front().map(Job::Run))
            .or_else(|| self.folders.pop_front().map(Job::Folder))
            .or_else(|| self.outdated.pop_front().map(Job::Photo))
    }

    /// Forget everything but the folders that the user asked for.
    fn clear(&mut self) {
        self.waiting.clear();
        self.folders.clear();
        self.outdated.clear();
    }
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    /// Held while a file is written. A process that ends then would leave half of one behind.
    writing: Mutex<()>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hold off the end of the app while a file is written.
    fn start_writing(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<MutexGuard<'_, ()>, PipelineError> {
        let writing = (self.writing.lock()).unwrap_or_else(PoisonError::into_inner);
        cancellation.checkpoint()?;
        Ok(writing)
    }

    /// Wait for the next photo or run; `None` once the writer is gone.
    fn next(&self) -> Option<Work> {
        let mut queue = self.lock();
        loop {
            if queue.stopped {
                return None;
            }
            let Some(job) = queue.pop() else {
                queue = (self.changed.wait(queue)).unwrap_or_else(PoisonError::into_inner);
                continue;
            };
            let cancellation = CancellationToken::new();
            match job {
                Job::Photo(request) => {
                    queue.active = Some(cancellation.clone());
                    return Some(Work::Photo(request, cancellation));
                }
                Job::Run(run) => {
                    queue.active_run = Some(run.cancellation.clone());
                    return Some(Work::Run(run));
                }
                Job::Folder(request) => {
                    queue.active = Some(cancellation.clone());
                    drop(queue);
                    let found = find_outdated(&request);
                    queue = self.lock();
                    queue.active = None;
                    if cancellation.checkpoint().is_ok() {
                        // Shown again before all of it was renewed.
                        let folder = Some(request.folder.as_path());
                        (queue.outdated).retain(|photo| photo.raw_file.parent() != folder);
                        // The folder shown last goes first.
                        for photo in found.into_iter().rev() {
                            queue.outdated.push_front(photo);
                        }
                    }
                }
            }
        }
    }
}

/// Writes missing and outdated smart previews on a thread of its own, one photo at a time.
///
/// It shares neither the preview queue nor its thread pool, so a preview never waits for it.
/// Failures are logged only: the photo itself is fine, and it is tried again when next opened.
pub struct SmartPreviewWriter {
    shared: Arc<Shared>,
}

impl SmartPreviewWriter {
    /// Each photo is developed with the model that `demosaic_model` holds then. `noise_cache` is the
    /// one the editor uses, so that a photo is not profiled twice. `luts` are the installed LUTs.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub fn start(
        demosaic_model: ActiveDemosaicModel,
        noise_cache: Option<NoiseCache>,
        luts: LutLibrary,
    ) -> std::io::Result<Self> {
        let decoder = Arc::new(RawlerDecoder::default());
        Self::start_with(decoder, noise_cache, luts, demosaic_model, || {
            session_pipeline(None)
        })
    }

    /// `pipeline` runs on the worker for the first photo, because it loads the lens database.
    pub(super) fn start_with(
        decoder: Arc<dyn RawDecoder>,
        noise_cache: Option<NoiseCache>,
        luts: LutLibrary,
        demosaic_model: ActiveDemosaicModel,
        pipeline: impl FnOnce() -> CpuPipeline + Send + 'static,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let threads = background_pool()?;
        thread::Builder::new()
            .name("rohditor-smart-previews".to_owned())
            .spawn(move || {
                let previews = || SmartPreviews {
                    pipeline: pipeline(),
                    decoder,
                    // Set for each photo.
                    render_options: RenderOptions::default(),
                    automatic_noise_reduction: false,
                    noise_cache,
                    luts,
                };
                run(&worker, &threads, &demosaic_model, previews);
            })?;
        Ok(Self { shared })
    }

    /// Check the smart preview of `raw_file` against its saved edit, and write it if it is missing
    /// or out of date. The LUTs of the photo are copied beside it too. Call it after the photo is
    /// opened and after its edit is saved. `frame` is the decoded photo, if it is open. The last
    /// two are the editor's settings.
    pub fn refresh(
        &self,
        raw_file: PathBuf,
        frame: Option<&Arc<RawFrame>>,
        render_options: RenderOptions,
        automatic_noise_reduction: bool,
    ) {
        let mut queue = self.shared.lock();
        // One check per photo is enough: it reads the edit when its turn comes.
        queue.waiting.retain(|waiting| waiting.raw_file != raw_file);
        queue.waiting.push_back(Request {
            raw_file,
            frame: frame.map_or_else(Weak::new, Arc::downgrade),
            render_options,
            automatic_noise_reduction,
        });
        drop(queue);
        self.shared.changed.notify_one();
    }

    /// Renew the smart previews in `folder` that the phone calls out of date or cannot read, after
    /// the photos given to [`Self::refresh`]. An update of Rohditor can leave a whole folder of
    /// them. Photos without a smart preview get none. Call it when the folder is shown. The last two
    /// are the editor's settings.
    pub fn renew_outdated(
        &self,
        folder: PathBuf,
        render_options: RenderOptions,
        automatic_noise_reduction: bool,
    ) {
        let mut queue = self.shared.lock();
        queue.folders.retain(|waiting| waiting.folder != folder);
        queue.folders.push_back(FolderRequest {
            folder,
            render_options,
            automatic_noise_reduction,
        });
        drop(queue);
        self.shared.changed.notify_one();
    }

    /// Write the missing and outdated smart previews of `folder` and all its subfolders, except those
    /// of rejected photos. Photos given to [`Self::refresh`] still go first. Call it when the user
    /// asks for it: [`Self::cancel_all`] does not stop it, only the returned handle does. The edits
    /// are read from the sidecars, so save them first. `wake` is called after each event. The other
    /// two are the editor's settings.
    pub fn write_folder(
        &self,
        folder: PathBuf,
        render_options: RenderOptions,
        automatic_noise_reduction: bool,
        wake: WakeFn,
    ) -> FolderRun {
        let (job, run) = FolderJob::new(folder, render_options, automatic_noise_reduction, wake);
        self.shared.lock().runs.push_back(job);
        self.shared.changed.notify_one();
        run
    }

    /// Forget the waiting photos and folders, and stop the one being developed. A folder given to
    /// [`Self::write_folder`] goes on.
    pub fn cancel_all(&self) {
        let mut queue = self.shared.lock();
        queue.clear();
        if let Some(active) = &queue.active {
            active.cancel();
        }
    }

    /// Stop for good. Waits for a file being written, but not for a photo being developed, so that
    /// closing the app stays quick. Photos left out are written when they are next opened.
    pub fn shut_down(&self) {
        self.cancel_all();
        let mut queue = self.shared.lock();
        queue.stopped = true;
        queue.runs.clear();
        if let Some(run) = &queue.active_run {
            run.cancel();
        }
        drop(queue);
        self.shared.changed.notify_one();
        drop(self.shared.writing.lock());
    }
}

impl Drop for SmartPreviewWriter {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn find_outdated(request: &FolderRequest) -> Vec<Request> {
    let found = outdated_in(&request.folder).unwrap_or_else(|error| {
        let folder = request.folder.display();
        tracing::warn!(%folder, %error, "could not look for outdated smart previews");
        Vec::new()
    });
    (found.into_iter())
        .map(|raw_file| Request {
            raw_file,
            frame: Weak::new(),
            render_options: request.render_options,
            automatic_noise_reduction: request.automatic_noise_reduction,
        })
        .collect()
}

/// A quarter of the processor, so that developing a full-size photo here leaves the rest to the
/// previews, which use the global pool.
fn background_pool() -> std::io::Result<ThreadPool> {
    let threads = thread::available_parallelism().map_or(1, |count| count.get().div_ceil(4));
    ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|index| format!("rohditor-smart-previews-{index}"))
        .build()
        .map_err(std::io::Error::other)
}

fn run(
    shared: &Shared,
    threads: &ThreadPool,
    demosaic_model: &ActiveDemosaicModel,
    previews: impl FnOnce() -> SmartPreviews,
) {
    let Some(mut work) = shared.next() else {
        return;
    };
    let mut previews = previews();
    loop {
        previews.pipeline = (previews.pipeline).with_neural_model(demosaic_model.current());
        match work {
            Work::Photo(request, cancellation) => {
                previews.render_options = request.render_options;
                previews.automatic_noise_reduction = request.automatic_noise_reduction;
                let frame = request.frame.upgrade();
                // Logged there, and tried again when the photo is next opened.
                let _ = threads.install(|| {
                    refresh(shared, &previews, &request.raw_file, frame, &cancellation)
                });
                shared.lock().active = None;
            }
            Work::Run(mut run) => {
                previews.render_options = run.render_options;
                previews.automatic_noise_reduction = run.automatic_noise_reduction;
                let cancellation = run.cancellation.clone();
                let more = run.step(|raw_file| {
                    threads.install(|| refresh(shared, &previews, raw_file, None, &cancellation))
                });
                let mut queue = shared.lock();
                queue.active_run = None;
                if more {
                    queue.runs.push_front(run);
                }
            }
        }
        work = match shared.next() {
            Some(work) => work,
            None => return,
        };
    }
}

/// Bring the smart preview of `raw_file` up to date, and return whether it was written. Failures are
/// logged. A panic is one too: a damaged photo must not end the smart previews of the others.
fn refresh(
    shared: &Shared,
    previews: &SmartPreviews,
    raw_file: &Path,
    frame: Option<Arc<RawFrame>>,
    cancellation: &CancellationToken,
) -> Result<bool, RefreshError> {
    let attempt = AssertUnwindSafe(|| try_refresh(shared, previews, raw_file, frame, cancellation));
    let result = catch_unwind(attempt).unwrap_or(Err(RefreshError::Panicked));
    if let Err(error) = &result
        && !matches!(error, RefreshError::Develop(PipelineError::Cancelled))
    {
        tracing::warn!(file = %raw_file.display(), %error, "could not write the smart preview");
    }
    result
}

fn try_refresh(
    shared: &Shared,
    previews: &SmartPreviews,
    raw_file: &Path,
    frame: Option<Arc<RawFrame>>,
    cancellation: &CancellationToken,
) -> Result<bool, RefreshError> {
    share_luts(shared, previews, raw_file, cancellation)?;
    if previews.is_current(raw_file)? {
        return Ok(false);
    }
    let preview = previews.develop(raw_file, frame, cancellation)?;
    // Before taking the lock, which closing the app waits for: this takes seconds.
    let bytes = encode_smart_preview(&preview)?;
    let _writing = shared.start_writing(cancellation)?;
    store(raw_file, &bytes)?;
    Ok(true)
}

/// Copy the LUTs of the photo. One that cannot be copied is no reason to go without the smart
/// preview.
fn share_luts(
    shared: &Shared,
    previews: &SmartPreviews,
    raw_file: &Path,
    cancellation: &CancellationToken,
) -> Result<(), PipelineError> {
    let _writing = shared.start_writing(cancellation)?;
    if let Err(error) = previews.share_luts(raw_file) {
        tracing::warn!(file = %raw_file.display(), %error, "could not share a LUT");
    }
    Ok(())
}
