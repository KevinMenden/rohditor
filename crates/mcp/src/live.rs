//! The live **Photo host**: serves photos open in the desktop app, applying edits as
//! undoable steps and falling back to **Sidecars** on disk for photos that are not open.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rohditor_core::{CancellationToken, CpuPipeline, LutSet, RenderOptions};
use rohditor_edit::{AiMaskKind, EditRecipe, RasterMask, WhiteBalance};
use rohditor_engine::mask_inference::MaskModelProvider;
use rohditor_engine::presets::Preset;
use rohditor_engine::style_skills::{self, NewStyleSkill, StyleSkill, StyleSkills};
use rohditor_image::DisplayRgbImage;
use rohditor_raw::{RawDecoder, RawFileInfo, RawFrame};
use rohditor_sidecar::load_marks;

use crate::disk::{DiskStore, checkpoint};
use crate::host::{
    ChangedEdits, HistoryOutcome, HostError, PhotoEdits, PhotoHost, PhotoListing, PhotoRecord,
    PresetListing, PreviewVariant,
};
use crate::jpeg::fit_long_edge;
use crate::roots::Roots;

const MAX_REVISION_RETRIES: usize = 4;

/// What the desktop app currently has open and selected. The live host serves the photos below
/// these folders (and the folders of open photos) and refuses every other path.
#[derive(Debug, Clone, Default)]
pub struct LiveAppState {
    /// The folder the library shows, if any; `list_photos` lists it when no folder is named.
    pub current_folder: Option<PathBuf>,
    /// The folders the user added to the library.
    pub library_roots: Vec<PathBuf>,
    /// The photos open in tabs.
    pub open_tabs: Vec<PathBuf>,
    /// The photo of the active tab, whose edits the agent changes live.
    pub active_photo: Option<PathBuf>,
    /// The photos selected in the library, in selection order.
    pub selection: Vec<PathBuf>,
}

/// Snapshot of the document currently active in the desktop app.
#[derive(Debug, Clone)]
pub struct LiveDocumentSnapshot {
    pub path: PathBuf,
    /// The document's edit revision: it changes with every edit, undo and redo, so
    /// [`LiveApp::apply_recipe`] can tell whether `recipe` is still current.
    pub revision: u64,
    /// The recipe the editor shows, unsaved changes included.
    pub recipe: EditRecipe,
    /// The recipe the photo starts from without edits.
    pub defaults: EditRecipe,
    /// Whether `recipe` differs from `defaults` or has unsaved changes.
    pub has_edits: bool,
    /// The RAW file's metadata, once the document has read it.
    pub info: Option<RawFileInfo>,
    /// A newer version wrote the photo's sidecar, so `recipe` lacks what this one does not know.
    pub read_only: bool,
    /// The decoded RAW, once the document has decoded it; renders reuse it instead of
    /// decoding the file again.
    pub frame: Option<Arc<RawFrame>>,
}

impl LiveDocumentSnapshot {
    /// The edits of the document as a tool sees them: no saved recipe while it is unedited.
    fn edits(&self) -> PhotoEdits {
        PhotoEdits {
            path: self.path.clone(),
            saved: self.has_edits.then(|| self.recipe.clone()),
            defaults: self.defaults.clone(),
        }
    }
}

/// Result of attempting to apply an edit to the active document in the desktop app.
#[derive(Debug, Clone)]
pub enum LiveApplyOutcome {
    /// The recipe is the document's now, as one undo step if it `changed` anything.
    Applied {
        changed: bool,
        edits: Box<PhotoEdits>,
    },
    /// The photo is no longer the active document; the host saves the change to its sidecar
    /// instead.
    NotOpen,
    /// The document was edited since the snapshot the change was made from; the host takes a
    /// new snapshot and makes the change again.
    RevisionConflict,
}

/// Toolkit-free command interface implemented by a live frontend (such as `apps/desktop`).
///
/// The host calls it from the MCP server's threads, never from the frontend's UI thread. A
/// method may block until the frontend has answered, and should fail with a [`HostError`]
/// rather than wait forever when the frontend cannot answer (closing, stalled).
pub trait LiveApp: Send + Sync {
    /// What the app has open and selected now.
    fn state(&self) -> Result<LiveAppState, HostError>;
    /// A snapshot of the active document, or `None` when no photo is open.
    fn active_document(&self) -> Result<Option<LiveDocumentSnapshot>, HostError>;
    /// Make `recipe` the recipe of the document at `path` as one undo step labelled `label`,
    /// if that document is still active and still at `expected_revision`. Answers
    /// [`LiveApplyOutcome::NotOpen`] when it is not the active document and
    /// [`LiveApplyOutcome::RevisionConflict`] when it was edited since; neither changes it.
    /// The recipe is already validated.
    fn apply_recipe(
        &self,
        path: &Path,
        expected_revision: u64,
        recipe: EditRecipe,
        label: &str,
    ) -> Result<LiveApplyOutcome, HostError>;
    /// Undo the latest agent edit of the active document, leaving the user's own steps and an
    /// unfinished tool modification untouched. `photo`, when given, must be the active document;
    /// any other photo is refused.
    fn undo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError>;
    /// Redo the last undone agent edit, like [`Self::undo`].
    fn redo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError>;
    /// The presets the app offers: the user's and those of enabled preset packs.
    fn presets(&self) -> Result<PresetListing, HostError>;
    /// Save `preset` to the user's presets, refused when a preset of that name exists.
    fn save_preset(&self, preset: Preset) -> Result<(), HostError>;
    /// The style skills of the enabled preset packs. The user's own are files the host reads.
    fn packed_style_skills(&self) -> Result<Vec<StyleSkill>, HostError>;
    /// The host wrote the sidecar of `path`, a photo not open in the app, so the library can
    /// show its new edits and marks. Must not block.
    fn notify_sidecar_saved(&self, path: &Path);
}

/// Serves photos from a running desktop app: active-document edits go through [`LiveApp`]
/// as single undo steps, while non-open photos use [`DiskStore`] and notify the app on write.
pub struct LiveHost {
    app: Arc<dyn LiveApp>,
    disk: DiskStore,
    /// Where the user's own style skills are; they are files, so the app need not be asked.
    config_directory: Option<PathBuf>,
}

impl LiveHost {
    #[must_use]
    pub fn new(app: Arc<dyn LiveApp>, decoder: Arc<dyn RawDecoder>, pipeline: CpuPipeline) -> Self {
        Self {
            app,
            disk: DiskStore::new(decoder, pipeline, RenderOptions::default()),
            config_directory: None,
        }
    }

    /// Serve the style skills in `<config_directory>/style-skills`, where the editor's
    /// configuration lives, and render with the LUTs installed there.
    #[must_use]
    pub fn with_config_directory(mut self, config_directory: Option<PathBuf>) -> Self {
        self.disk = self.disk.with_config_directory(config_directory.clone());
        self.config_directory = config_directory;
        self
    }

    #[must_use]
    pub fn with_render_options(mut self, options: RenderOptions) -> Self {
        self.disk = self.disk.with_render_options(options);
        self
    }

    /// Share render options with a live frontend so changes to settings (such as demosaic or
    /// gamut policy) take effect on subsequent tool calls without restarting the socket.
    #[must_use]
    pub fn with_shared_render_options(mut self, options: Arc<Mutex<RenderOptions>>) -> Self {
        self.disk = self.disk.with_shared_render_options(options);
        self
    }

    /// Make AI masks with the models of `provider`; without it `add_mask` is refused.
    #[must_use]
    pub fn with_mask_models(mut self, provider: Arc<dyn MaskModelProvider>) -> Self {
        self.disk = self.disk.with_mask_models(provider);
        self
    }

    fn roots_from_state(&self, state: &LiveAppState) -> Result<Roots, HostError> {
        let mut folders = Vec::new();
        if let Some(folder) = &state.current_folder {
            folders.push(folder.clone());
        }
        folders.extend(state.library_roots.iter().cloned());
        if let Some(active) = &state.active_photo
            && let Some(parent) = active.parent()
        {
            folders.push(parent.to_path_buf());
        }
        for tab in &state.open_tabs {
            if let Some(parent) = tab.parent() {
                folders.push(parent.to_path_buf());
            }
        }
        folders.retain(|folder| folder.is_dir());
        if folders.is_empty() {
            return Err(HostError::NoFolderOpen);
        }
        Roots::new(folders).map_err(|error| HostError::Failed {
            context: "invalid app folders",
            path: PathBuf::new(),
            reason: error.to_string(),
        })
    }

    fn resolve_photo(&self, photo: &Path) -> Result<PathBuf, HostError> {
        let state = self.app.state()?;
        let roots = self.roots_from_state(&state)?;
        let path = roots.resolve(photo)?;
        if !path.is_file() {
            return Err(HostError::NotAPhoto { path });
        }
        Ok(path)
    }

    fn active_matching(&self, path: &Path) -> Result<Option<LiveDocumentSnapshot>, HostError> {
        let Some(doc) = self.app.active_document()? else {
            return Ok(None);
        };
        if same_path(&doc.path, path) {
            Ok(Some(doc))
        } else {
            Ok(None)
        }
    }

    /// The open document of `path`, for reading and changing its edits. There is none for a
    /// photo edited in a newer version: the sidecar then says why it is refused.
    fn active_editable(&self, path: &Path) -> Result<Option<LiveDocumentSnapshot>, HostError> {
        Ok(self.active_matching(path)?.filter(|doc| !doc.read_only))
    }
}

impl PhotoHost for LiveHost {
    fn list_photos(&self, folder: Option<&Path>) -> Result<PhotoListing, HostError> {
        let state = self.app.state()?;
        let roots = self.roots_from_state(&state)?;
        let target = match folder {
            Some(folder) => roots.resolve(folder)?,
            None => state
                .current_folder
                .clone()
                .or_else(|| {
                    state
                        .active_photo
                        .as_deref()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                })
                .or_else(|| state.library_roots.first().cloned())
                .ok_or(HostError::NoFolderOpen)?,
        };
        let mut listing = DiskStore::list_folder_filtered(&target, &roots)?;
        if let Some(doc) = self.app.active_document()? {
            for entry in &mut listing.photos {
                if same_path(&entry.path, &doc.path) {
                    entry.edited = doc.has_edits;
                }
            }
        }
        listing.active = state.active_photo;
        listing.selection = state.selection;
        Ok(listing)
    }

    fn photo(&self, photo: &Path) -> Result<PhotoRecord, HostError> {
        let path = self.resolve_photo(photo)?;
        if let Some(doc) = self.active_matching(&path)? {
            let info = match doc.info {
                Some(info) => info,
                None => self.disk.probe(&path)?,
            };
            let marks =
                load_marks(&rohditor_sidecar::PhotoId::original(&path)).map_err(|error| {
                    HostError::failed("could not read the sidecar of", &path, error)
                })?;
            return Ok(PhotoRecord {
                path: doc.path,
                info,
                marks,
                recipe: doc.has_edits.then_some(doc.recipe),
            });
        }
        self.disk.photo_record(&path)
    }

    fn luts(&self, recipe: &EditRecipe) -> LutSet {
        self.disk.luts(recipe)
    }

    fn render(
        &self,
        photo: &Path,
        variant: PreviewVariant,
        max_long_edge: usize,
        cancel: &CancellationToken,
    ) -> Result<DisplayRgbImage<u8>, HostError> {
        let path = self.resolve_photo(photo)?;
        let image = match variant {
            PreviewVariant::Camera => self.disk.camera_preview(&path)?,
            PreviewVariant::Edited | PreviewVariant::Unedited | PreviewVariant::Mask { .. } => {
                if let Some(doc) = self.active_matching(&path)? {
                    let recipe = match variant {
                        PreviewVariant::Unedited => doc.defaults,
                        _ => doc.recipe,
                    };
                    if let Some(frame) = doc.frame {
                        checkpoint(cancel)?;
                        self.disk.render_frame(
                            &path,
                            &frame,
                            &recipe,
                            variant,
                            max_long_edge,
                            cancel,
                        )?
                    } else {
                        self.disk
                            .develop(&path, variant, Some(recipe), max_long_edge, cancel)?
                    }
                } else {
                    self.disk
                        .develop(&path, variant, None, max_long_edge, cancel)?
                }
            }
        };
        fit_long_edge(image, max_long_edge)
            .map_err(|error| HostError::failed("could not scale the preview of", &path, error))
    }

    fn edits(&self, photo: &Path, cancel: &CancellationToken) -> Result<PhotoEdits, HostError> {
        let path = self.resolve_photo(photo)?;
        if let Some(doc) = self.active_editable(&path)? {
            return Ok(doc.edits());
        }
        self.disk.edits(&path, cancel)
    }

    fn change_recipe(
        &self,
        photo: &Path,
        label: &str,
        change: &mut dyn FnMut(&PhotoEdits) -> EditRecipe,
        cancel: &CancellationToken,
    ) -> Result<ChangedEdits, HostError> {
        let path = self.resolve_photo(photo)?;
        for _ in 0..MAX_REVISION_RETRIES {
            checkpoint(cancel)?;
            let Some(doc) = self.active_editable(&path)? else {
                // Not open in the app: write sidecar on disk and notify the library.
                let result = self.disk.change_recipe_on_disk(&path, change, cancel)?;
                if result.changed {
                    self.app.notify_sidecar_saved(&path);
                }
                return Ok(result);
            };
            let current = doc.edits();
            let next = change(&current);
            if next == *current.recipe() {
                return Ok(ChangedEdits {
                    edits: current,
                    changed: false,
                });
            }
            next.validate().map_err(|error| HostError::InvalidRecipe {
                path: doc.path.clone(),
                reason: error.to_string(),
            })?;
            match self
                .app
                .apply_recipe(&doc.path, doc.revision, next, label)?
            {
                LiveApplyOutcome::Applied { changed, edits } => {
                    return Ok(ChangedEdits {
                        edits: *edits,
                        changed,
                    });
                }
                LiveApplyOutcome::RevisionConflict => continue,
                LiveApplyOutcome::NotOpen => {
                    let result = self.disk.change_recipe_on_disk(&path, change, cancel)?;
                    if result.changed {
                        self.app.notify_sidecar_saved(&path);
                    }
                    return Ok(result);
                }
            }
        }
        Err(HostError::failed(
            "could not apply edit to",
            &path,
            "the document changed concurrently",
        ))
    }

    fn find_ai_mask(
        &self,
        photo: &Path,
        kind: AiMaskKind,
        cancel: &CancellationToken,
    ) -> Result<RasterMask, HostError> {
        let path = self.resolve_photo(photo)?;
        // The open photo is masked as the editor shows it: with its unsaved white balance.
        let Some(doc) = self.active_matching(&path)? else {
            return self.disk.find_ai_mask(&path, None, None, kind, cancel);
        };
        let frame = doc.frame.as_deref();
        self.disk
            .find_ai_mask(&path, frame, Some(doc.recipe), kind, cancel)
    }

    fn auto_white_balance(
        &self,
        photo: &Path,
        cancel: &CancellationToken,
    ) -> Result<Option<WhiteBalance>, HostError> {
        let path = self.resolve_photo(photo)?;
        // The open photo is judged as the editor shows it: with its unsaved raw settings.
        let Some(doc) = self.active_matching(&path)? else {
            return self.disk.auto_white_balance(&path, None, None, cancel);
        };
        let frame = doc.frame.as_deref();
        self.disk
            .auto_white_balance(&path, frame, Some(doc.recipe), cancel)
    }

    fn presets(&self) -> Result<PresetListing, HostError> {
        self.app.presets()
    }

    fn save_preset(&self, preset: Preset) -> Result<(), HostError> {
        self.app.save_preset(preset)
    }

    fn style_skills(&self) -> StyleSkills {
        let own = StyleSkills::load(self.config_directory.as_deref());
        match self.app.packed_style_skills() {
            Ok(packed) => own.with_packs(&packed),
            // The user's own skills still work.
            Err(error) => {
                let mut own = own;
                (own.warnings).push(format!("could not read the plugins' style skills: {error}"));
                own
            }
        }
    }

    fn save_style_skill(&self, skill: &NewStyleSkill) -> Result<StyleSkill, HostError> {
        style_skills::create(self.config_directory.as_deref(), skill)
            .map_err(|reason| HostError::style_not_saved(&skill.name, reason))
    }

    fn supports_history(&self) -> bool {
        true
    }

    fn undo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        let resolved = photo.map(|p| self.resolve_photo(p)).transpose()?;
        self.app.undo(resolved.as_deref())
    }

    fn redo(&self, photo: Option<&Path>) -> Result<HistoryOutcome, HostError> {
        let resolved = photo.map(|p| self.resolve_photo(p)).transpose()?;
        self.app.redo(resolved.as_deref())
    }

    fn check_export(
        &self,
        _request: &crate::host::ExportRequest,
    ) -> Result<crate::host::ExportRequest, HostError> {
        Err(HostError::Unsupported(
            "export is not yet available through the live desktop host",
        ))
    }

    fn export(
        &self,
        _request: &crate::host::ExportRequest,
        _cancel: &CancellationToken,
    ) -> Result<rohditor_engine::batch_export::BatchSummary, HostError> {
        Err(HostError::Unsupported(
            "export is not yet available through the live desktop host",
        ))
    }
}

/// Whether two paths name the same file, following symlinks.
///
/// Equal paths match without touching the disk, and paths with different file names are
/// treated as different files, so listing a folder of thousands of photos against the active
/// document costs no stat calls for the non-matching entries.
#[must_use]
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || (a.file_name() == b.file_name() && same_file::is_same_file(a, b).unwrap_or(false))
}
