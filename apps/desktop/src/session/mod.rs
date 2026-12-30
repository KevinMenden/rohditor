//! The open photo: connects the toolkit-free engine to GPUI.
//!
//! Owns no widgets. Views observe the [`Session`] entity and call its methods; worker wake-ups
//! and timers arrive through [`Session::tick`].

mod ai_masks;
mod batch;
mod clipping;
mod comparison;
mod conflict_copies;
mod copy_paste;
mod display;
mod editing;
mod events;
mod export;
mod export_presets;
mod headroom;
mod luts;
mod mask_tint;
mod masks;
mod merge;
mod models;
mod object_selection;
mod optics;
mod picking;
mod plugin_commands;
mod plugin_edits;
mod plugins;
mod preset_batch;
mod preset_import;
mod presets;
mod profiles;
mod publish;
mod renderer;
mod retouch;
mod saving;
mod settings;
mod smart_previews;
mod snapshots;
mod tone_target;
mod tools;
mod upload;
mod zoom;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use gpui::{App, Context, EventEmitter, Task};
use rohditor_core::{OutputGeometry, PluginSet, default_recipe};
use rohditor_engine::WakeFn;
use rohditor_engine::batch_export::BatchNaming;
use rohditor_engine::camera_look_cache::CameraLookCache;
use rohditor_engine::camera_profiles::CameraProfileRegistry;
use rohditor_engine::catalog::CatalogState;
use rohditor_engine::coordinator::RenderCoordinator;
use rohditor_engine::copy_paste::CopiedSettings;
use rohditor_engine::diagnostics::{Diagnostics, DiagnosticsSources};
use rohditor_engine::disk_edit::DiskEdit;
use rohditor_engine::export_choices;
use rohditor_engine::export_options::ExportOptions;
use rohditor_engine::export_presets::ExportPresetStore;
use rohditor_engine::luts::LutLibrary;
use rohditor_engine::mask_inference::{
    MaskGpuDevice, MaskModelProvider, MaskService, MaskServiceLimits,
};
use rohditor_engine::noise_cache::NoiseCache;
use rohditor_engine::open_document::{BeforeBaseline, OpenDocument};
use rohditor_engine::plugins::PluginRegistry;
use rohditor_engine::presets::PresetStore;
use rohditor_engine::preview::WgpuContext;
use rohditor_engine::sidecar_watcher::SidecarWatcher;
use rohditor_engine::smart_previews::SmartPreviewWriter;
use rohditor_engine::tabs::OpenTabs;
use rohditor_engine::tools::{ActiveTool, ToneTargetDrag};
use rohditor_engine::view::ComparisonView;
use rohditor_neural::NeuralDemosaicer;
use rohditor_sidecar::SavedEdit;

pub use batch::{BatchEnded, BatchProgress};
pub use copy_paste::{SettingsPasted, without as without_photo};
pub use display::Display;
use display::DisplaySlot;
pub use editing::EditPhase;
pub use luts::{LutMessage, LutsChanged};
pub use mask_tint::TINT_BORDER;
pub use merge::{MergeChoices, MergeEnded, MergeProgress};
pub use plugin_commands::PluginCommandFailed;
pub use plugin_edits::UsedPlugin;
pub use preset_batch::{PhotoPreset, PresetApplied, PresetProgress};
pub use preset_import::PresetsImported;
pub use presets::PresetEntry;
use presets::Presets;
pub use publish::PublishedAlbum;
use renderer::Renderer;
use saving::Saves;
pub use saving::{EditChangedOnDisk, SaveFailed};
use settings::SettingsFile;
pub use settings::{ModelInstall, StartupChoices, StartupSettings};
pub use smart_previews::FolderPreviews;
pub use snapshots::{SnapshotChangeFailed, SnapshotEntry};

use crate::device;
use crate::wake::{self, Woken};

/// The session's background workers. Started before there is a window, so that a failure can be
/// reported.
pub struct SessionWorkers {
    coordinator: RenderCoordinator,
    /// Initial registry snapshot; replaced after every later lifecycle commit.
    plugins: PluginSet,
    saves: Saves,
    sidecar_watcher: SidecarWatcher,
    smart_previews: SmartPreviewWriter,
    woken: Woken,
    /// Wakes the session for the batch export, the presets, the merge and the smart previews of a folder, which
    /// have workers of their own.
    wake: WakeFn,
    neural: Option<Arc<NeuralDemosaicer>>,
    /// Runs the segmentation models of the AI masks (subject, sky).
    masks: MaskService,
    /// Where those models come from, for the agents' mask tools too.
    mask_models: Arc<dyn MaskModelProvider>,
}

impl SessionWorkers {
    /// Start the desktop workers with the initial enabled-plugin snapshot. `neural` is the model
    /// of the neural demosaic, if one is installed. `mask_models` supplies the segmentation models;
    /// nothing is loaded until a mask is requested. Previews and exports apply the LUTs of `luts`.
    pub fn start_with_plugins(
        neural: Option<Arc<NeuralDemosaicer>>,
        mask_models: Arc<dyn MaskModelProvider>,
        noise_cache: Option<PathBuf>,
        camera_look_cache: Option<PathBuf>,
        registry: &PluginRegistry,
        luts: LutLibrary,
    ) -> Result<Self> {
        Self::start_inner(
            neural,
            mask_models,
            noise_cache,
            camera_look_cache,
            registry,
            luts,
        )
    }

    fn start_inner(
        neural: Option<Arc<NeuralDemosaicer>>,
        mask_models: Arc<dyn MaskModelProvider>,
        noise_cache: Option<PathBuf>,
        camera_look_cache: Option<PathBuf>,
        registry: &PluginRegistry,
        luts: LutLibrary,
    ) -> Result<Self> {
        let (pipeline, plugins) =
            rohditor_engine::pipeline::session_pipeline_and_plugins(neural.clone(), registry);
        let (wake, woken) = wake::channel();
        let mut coordinator =
            RenderCoordinator::with_pipeline(wake.clone(), pipeline, luts.clone())
                .map_err(|e| anyhow!(e))?;
        let noise_cache = noise_cache.map(NoiseCache::new);
        if let Some(noise_cache) = &noise_cache {
            coordinator.use_noise_cache(noise_cache.clone());
        }
        if let Some(camera_look_cache) = camera_look_cache {
            coordinator.use_camera_look_cache(CameraLookCache::new(camera_look_cache));
        }
        Ok(Self {
            coordinator,
            plugins,
            masks: MaskService::start(
                Arc::clone(&mask_models),
                MaskServiceLimits::default(),
                wake.clone(),
            )?,
            mask_models,
            saves: Saves::start(wake.clone())?,
            sidecar_watcher: SidecarWatcher::start(wake.clone())?,
            smart_previews: SmartPreviewWriter::start(neural.clone(), noise_cache, luts)?,
            woken,
            wake,
            neural,
        })
    }
}

pub struct Session {
    renderer: Renderer,
    settings_file: SettingsFile,
    document: Option<OpenDocument>,
    /// The photos open as tabs; `document` is the active one. The others are reloaded when
    /// their tab is activated.
    tabs: OpenTabs,
    display: DisplaySlot,
    saves: Saves,
    sidecar_watcher: SidecarWatcher,
    smart_previews: SmartPreviewWriter,
    profiles: CameraProfileRegistry,
    presets: Presets,
    /// The settings that a paste applies.
    copied: Option<CopiedSettings>,
    tool: ActiveTool,
    /// Whether and how the viewport compares the edit with its before, or with a candidate: then
    /// it is side by side.
    comparison: ComparisonView,
    /// What the before shows. Like the mode it stays while photos are switched.
    compared_with: BeforeBaseline,
    /// A picked mixer color that is not announced yet.
    picked_channel: Option<usize>,
    /// The press of the tone targeting tool that is being dragged.
    tone_drag: Option<ToneTargetDrag>,
    /// The tone under the press that arrived from the worker and is not grabbed yet.
    tone_sampled: Option<f32>,
    mask_tint: mask_tint::MaskTint,
    headroom: headroom::Headroom,
    next_document_id: u64,
    next_export_id: u64,
    /// What the export dialog chose last.
    export_options: ExportOptions,
    /// What the batch export dialog chose last, besides the options above.
    batch_naming: BatchNaming,
    /// The user's saved export presets.
    export_presets: ExportPresetStore,
    /// The batch export or the publishing of an album that is running.
    batch: Option<batch::ActiveBatch>,
    /// The preset that is being applied in the background.
    preset_batch: Option<preset_batch::ActivePresetBatch>,
    /// The merge that is running.
    merge: Option<merge::ActiveMerge>,
    folder_previews: Option<smart_previews::ActiveFolder>,
    wake: WakeFn,
    neural: Option<Arc<NeuralDemosaicer>>,
    /// Makes the AI masks of the open document.
    masks: MaskService,
    /// Where the mask models come from.
    mask_models: Arc<dyn MaskModelProvider>,
    _wake: Task<()>,
    timer: Option<Task<()>>,
}

/// A photo (or **Virtual copy**) was opened.
pub struct PhotoOpened(pub rohditor_sidecar::PhotoId);

impl EventEmitter<PhotoOpened> for Session {}

/// A color of the mixer was picked on the photo.
pub struct MixerColorPicked(pub usize);

impl EventEmitter<MixerColorPicked> for Session {}

/// A photo's sidecar was saved to disk; the catalog index refreshes its row.
pub struct SidecarSaved(pub rohditor_sidecar::PhotoId);

impl EventEmitter<SidecarSaved> for Session {}

impl Session {
    /// `gpu` is the device previews render on ([`device::engine_context`]): GPUI's, or else
    /// one whose frames are shown as copies. Without one the CPU renders previews.
    pub fn new(
        workers: SessionWorkers,
        settings: StartupSettings,
        profiles: CameraProfileRegistry,
        presets: PresetStore,
        gpu: Option<WgpuContext>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The export dialogs start from what the user chose last, also in an earlier run.
        let last_export = export_choices::load_last(settings.config.as_deref());
        let export_presets = ExportPresetStore::load(settings.config.as_deref());
        let (settings, processor, mut settings_file) = SettingsFile::new(settings);
        // Both files can be unusable at once; the user should hear of each.
        settings_file.warning = settings::join_warnings(settings_file.warning, last_export.warning);
        let packs = settings_file.plugins.preset_packs();
        Self::open_luts(workers.coordinator.luts().clone(), cx);
        let copies = gpu.is_some() && device::shared_context().is_none();
        let renderer = Renderer::new(
            workers.coordinator,
            settings,
            workers.plugins,
            processor,
            gpu,
        );
        if let Some(gpu) = renderer.runtime().gpu() {
            let wgpu = gpu.context();
            workers.masks.set_gpu(Some(MaskGpuDevice {
                device: wgpu.device.clone(),
                queue: wgpu.queue.clone(),
            }));
        }
        Self {
            renderer,
            settings_file,
            document: None,
            tabs: OpenTabs::default(),
            display: DisplaySlot::new(copies),
            saves: workers.saves,
            sidecar_watcher: workers.sidecar_watcher,
            smart_previews: workers.smart_previews,
            profiles,
            presets: Presets::new(presets, packs),
            copied: None,
            tool: ActiveTool::default(),
            comparison: ComparisonView::default(),
            compared_with: BeforeBaseline::default(),
            picked_channel: None,
            tone_drag: None,
            tone_sampled: None,
            mask_tint: mask_tint::MaskTint::default(),
            headroom: headroom::Headroom::default(),
            next_document_id: 1,
            next_export_id: 1,
            export_options: last_export.choices.options,
            batch_naming: last_export.choices.naming,
            export_presets,
            batch: None,
            preset_batch: None,
            merge: None,
            folder_previews: None,
            wake: workers.wake,
            neural: workers.neural,
            masks: workers.masks,
            mask_models: workers.mask_models,
            _wake: workers.woken.run(cx, Self::tick),
            timer: None,
        }
    }

    /// Where the segmentation models of the AI masks come from.
    pub fn mask_models(&self) -> Arc<dyn MaskModelProvider> {
        Arc::clone(&self.mask_models)
    }

    /// Where fitted camera looks are kept, for the agent's pictures.
    pub fn camera_look_cache(&self) -> Option<&CameraLookCache> {
        self.renderer.coordinator.camera_look_cache()
    }

    /// The neural demosaic model loaded for this run, if any.
    pub fn neural_demosaicer(&self) -> Option<Arc<NeuralDemosaicer>> {
        self.neural.clone()
    }

    pub fn document(&self) -> Option<&OpenDocument> {
        self.document.as_ref()
    }

    pub fn document_mut(&mut self) -> Option<&mut OpenDocument> {
        self.document.as_mut()
    }

    pub fn tabs(&self) -> &OpenTabs {
        &self.tabs
    }

    pub fn display(&self) -> Option<&Display> {
        self.display.get()
    }

    /// The geometry an export of `document` at original size has (the open photo or the
    /// candidate).
    pub fn output_geometry(&self, document: &OpenDocument) -> Option<OutputGeometry> {
        document.output_geometry(self.renderer.settings.render_options().raw_crop_policy)
    }

    /// The adapter previews render on, or that the CPU does.
    pub fn processor(&self) -> String {
        self.renderer.processor()
    }

    /// What the preview pipeline did last, for the diagnostics panel. `catalog` is the shown
    /// folder's.
    pub fn diagnostics(&self, catalog: &CatalogState) -> Diagnostics {
        rohditor_engine::diagnostics::build(&DiagnosticsSources {
            ui_renderer: "GPUI",
            runtime: self.renderer.runtime(),
            queue: self.renderer.coordinator.preview_queue_stats(),
            document: self.document.as_ref(),
            catalog: Some(catalog),
            output_policy: self.renderer.settings.output_policy(),
        })
    }

    /// Whether the open photo needs the CPU.
    pub fn busy(&self) -> bool {
        self.document.as_ref().is_some_and(|document| {
            document.open_status.is_some()
                || document.preview.status.is_some()
                || document
                    .comparison()
                    .is_some_and(|c| c.preview().status.is_some())
                || document
                    .candidate()
                    .is_some_and(|candidate| candidate.open_status.is_some())
                || document.export_status.is_some()
                || document.running_command().is_some()
                || document
                    .ai_mask_status()
                    .is_some_and(|status| status.is_running())
        })
    }

    /// Whether the picture is final for now: no photo, a failed one, or a settled preview.
    pub fn preview_settled(&self) -> bool {
        self.document
            .as_ref()
            .is_none_or(|document| document.error.is_some() || document.is_settled())
    }

    pub fn open_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.open_photo(rohditor_sidecar::PhotoId::original(path), cx);
    }

    pub fn open_photo(&mut self, id: rohditor_sidecar::PhotoId, cx: &mut Context<Self>) {
        if self
            .document
            .as_ref()
            .is_some_and(|open| open.photo_id() == id)
        {
            return;
        }
        // The photo being left keeps its tab; its edits are saved and it is reloaded when its
        // tab is activated again.
        self.close_document(cx);
        self.tabs.activate(&id);
        let mut document = self.new_document(id.clone());
        document.load_snapshots();
        if let Err(error) = self
            .renderer
            .coordinator
            .open(document.id, id.path().to_path_buf())
        {
            document.open_status = None;
            document.error = Some(error);
        }
        self.sidecar_watcher
            .watch(id.clone(), document.disk.clone());
        self.document = Some(document);
        // The mode stays while photos are switched.
        self.start_comparison();
        cx.emit(PhotoOpened(id));
        cx.notify();
    }

    /// A document of `photo` with its saved edits, under an id of its own. Nothing is decoded yet.
    fn new_document(&mut self, photo: rohditor_sidecar::PhotoId) -> OpenDocument {
        let (edit, warning) = self.stored_edit(&photo);
        let new_photo = edit.recipe.is_none();
        let disk = match self.saves.queued_disk_edit(&photo) {
            Some(queued) => queued.clone(),
            None => DiskEdit::new(&edit),
        };
        let recipe = edit.recipe.unwrap_or_else(|| default_recipe(None));
        let id = self.next_document_id;
        self.next_document_id += 1;
        let mut document = OpenDocument::opening(id, photo.path.clone(), recipe, warning)
            .with_copy(photo.copy)
            .with_disk_edit(disk);
        if new_photo {
            document.mark_new_photo(self.renderer.settings.auto_noise_reduction());
        }
        if edit.read_only {
            document.mark_read_only();
        }
        if self.saves.failure(&document.photo_id()).is_some() {
            document.mark_unsaved();
        }
        document
    }

    /// The edit to open `photo` with, and a warning when the saved one cannot be read.
    fn stored_edit(&self, photo: &rohditor_sidecar::PhotoId) -> (SavedEdit, Option<String>) {
        // Edits still on their way to disk are newer than the sidecar.
        if let Some(recipe) = self.saves.queued_recipe(photo) {
            let queued = SavedEdit {
                recipe: Some(recipe.clone()),
                ..SavedEdit::default()
            };
            return (queued, None);
        }
        match rohditor_sidecar::load_edit(photo) {
            Ok(edit) => (edit, None),
            Err(error) => (SavedEdit::default(), Some(unreadable_edit_warning(&error))),
        }
    }

    /// Close the active photo's tab.
    pub fn close_active_tab(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active().cloned() {
            self.close_tab(&id, cx);
        }
    }

    /// Close the tab of `id`. Closing the active tab opens its neighbor.
    pub fn close_tab(&mut self, id: &rohditor_sidecar::PhotoId, cx: &mut Context<Self>) {
        let was_active = self.tabs.active() == Some(id);
        let next = self.tabs.close(id);
        if !was_active {
            cx.notify();
        } else if let Some(next) = next {
            self.open_photo(next, cx);
        } else {
            self.close_document(cx);
        }
    }

    /// Create a **Virtual copy** of `source` with its edits, also those not saved yet if it is open.
    pub fn create_copy(
        &self,
        source: &rohditor_sidecar::PhotoId,
    ) -> Result<rohditor_sidecar::PhotoId, String> {
        let copy = rohditor_sidecar::create_copy(source).map_err(|error| error.to_string())?;
        if let Some(open) =
            (self.document.as_ref()).filter(|open| open.photo_id() == *source && open.is_dirty())
        {
            rohditor_sidecar::save_recipe(&copy, open.edits.recipe())
                .map_err(|error| error.to_string())?;
        }
        Ok(copy)
    }

    /// Delete a **Virtual copy** and close it if it is open. Its unsaved edits go with it: saving
    /// them would bring it back.
    pub fn delete_copy(
        &mut self,
        id: &rohditor_sidecar::PhotoId,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.saves.check_idle(id)?;
        rohditor_sidecar::delete_copy(id).map_err(|error| error.to_string())?;
        self.saves.forget(id);
        if (self.document.as_ref()).is_some_and(|open| open.photo_id() == *id) {
            self.unload_document(cx);
        }
        self.close_tab(id, cx);
        Ok(())
    }

    /// Unload the open photo, saving its edits. Its tab stays.
    pub fn close_document(&mut self, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut() {
            // Nothing is shown any more, so nothing has to be rendered.
            let _ = self.tool.apply(document);
        }
        self.save_now();
        self.unload_document(cx);
    }

    /// Unload the open photo without saving its edits.
    fn unload_document(&mut self, cx: &mut Context<Self>) {
        self.end_photo_comparison(cx);
        self.tool = ActiveTool::default();
        self.sidecar_watcher.stop_watching();
        self.display.clear();
        self.mask_tint.clear();
        self.headroom.clear();
        if let Some(mut document) = self.document.take() {
            // The model should not go on for a photo that is not shown any more.
            document.cancel_ai_mask(&self.masks);
            document.end_object_selection(&self.masks);
            self.renderer.coordinator.abandon(document.id);
        }
        self.remove_retired_images(cx);
        cx.notify();
    }

    /// Save without waiting for the autosave.
    pub fn save_now(&mut self) {
        if let Some(document) = self.document.as_mut() {
            self.saves.save(document);
        }
    }

    /// Release everything that uses GPUI's device. Must run before GPUI shuts down: its wgpu
    /// instance may not outlive the display connection.
    pub fn shut_down(&mut self, cx: &mut Context<Self>) {
        self.close_document(cx);
        self.saves.shut_down();
        self.sidecar_watcher.shut_down();
        self.smart_previews.shut_down();
        self.masks.release_gpu();
        self.renderer.release_gpu();
    }

    /// The current immutable plugin snapshot for batch and agent hosts.
    #[must_use]
    pub fn plugin_set(&self) -> PluginSet {
        self.renderer.plugins().clone()
    }

    /// Identity of the current runtimes, used by long-lived hosts to notice lifecycle changes.
    #[must_use]
    pub fn plugin_runtime_provenance(&self) -> String {
        self.renderer.plugins().runtime_provenance()
    }

    /// Pull the latest committed registry generations into subsequent render requests.
    /// Lifecycle callers must do this before [`Self::queue_preview`].
    fn refresh_plugin_snapshot(&mut self) {
        let plugins = rohditor_engine::pipeline::session_plugin_set(&self.settings_file.plugins);
        self.renderer.set_plugins(plugins);
    }

    fn queue_preview(&mut self) {
        if let Some(document) = self.document.as_mut() {
            self.renderer.queue_preview(document, &mut self.display);
        }
    }

    /// Process everything that arrived since the last call and schedule the next one.
    pub fn tick(&mut self, cx: &mut Context<Self>) {
        self.process_worker_events();
        self.process_mask_events();
        self.process_batch_events(cx);
        self.process_preset_events(cx);
        self.process_merge_events(cx);
        self.process_folder_previews();
        self.announce_pick(cx);
        self.grab_sampled_tone(cx);
        self.process_saves(cx);
        self.load_disk_change(cx);
        self.begin_batch(cx);
        self.begin_publish(cx);
        self.begin_merge(cx);
        self.begin_folder_previews();
        let mut delays = Vec::new();
        if let Some(document) = self.document.as_mut() {
            self.tool.sync(document.edits.recipe());
            if document.sync_camera_look(&self.renderer.coordinator) {
                self.renderer.queue_preview(document, &mut self.display);
            }
            if document.exact_preview_due() {
                self.renderer.queue_preview(document, &mut self.display);
            }
            // A mask that waited for a slider gesture to end joins the recipe now.
            if document.sync_ai_mask(self.tool.masks_mut()) {
                self.renderer.queue_preview(document, &mut self.display);
            }
        }
        self.sync_plugin_command(cx);
        if self.sync_placed_spots() {
            self.queue_preview();
        }
        if self.sync_object_selection() {
            self.queue_preview();
        }
        if let Some(document) = self.document.as_mut() {
            delays.extend(self.renderer.poll(document, &mut self.display));
            delays.extend(self.saves.autosave(document));
        }
        self.refresh_mask_tint();
        self.refresh_headroom_overlay();
        self.remove_retired_images(cx);
        self.timer = delays.into_iter().min().map(|delay| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                // Gone only while the application quits.
                let _ = this.update(cx, Self::tick);
            })
        });
        cx.notify();
    }

    /// Take the images that are no longer shown out of GPUI's sprite atlas, which keeps
    /// whatever it painted until told otherwise.
    fn remove_retired_images(&self, cx: &mut App) {
        self.display.remove_retired(cx);
        self.mask_tint.remove_retired(cx);
        self.headroom.remove_retired(cx);
    }
}

/// What to tell about a saved edit that cannot be loaded. The status bar cuts off what does not fit,
/// so the details come last.
fn unreadable_edit_warning(error: &rohditor_sidecar::SidecarError) -> String {
    if !error.is_unreadable_edit() {
        return format!("Could not load saved edits: {error}; using the defaults.");
    }
    format!(
        "The saved edits are damaged. When you change the photo, their file is kept with “{}” \
         added to its name. ({error})",
        rohditor_sidecar::UNREADABLE_SUFFIX
    )
}

#[cfg(test)]
impl Session {
    /// Show these pixels as if the CPU had rendered them.
    pub fn show_test_image(
        &mut self,
        width: usize,
        height: usize,
        rgb: &[u8],
        cx: &mut Context<Self>,
    ) {
        self.display
            .show_cpu_image(display::FrameKind::Cpu, width, height, rgb);
        self.remove_retired_images(cx);
        cx.notify();
    }

    /// Show this copy as if the engine had read it back.
    pub fn show_test_copy(
        &mut self,
        copy: &rohditor_engine::preview::DisplayCopy,
        cx: &mut Context<Self>,
    ) {
        self.display.show_copy(copy);
        self.remove_retired_images(cx);
        cx.notify();
    }
}
