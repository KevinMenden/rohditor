//! Installing, downloading, selecting, and removing models from the settings dialog.
//!
//! Models go into `<data directory>/models`, shared with the CLI. Rohditor's own Sky mask and upscale
//! models can be downloaded from their pinned sources; nothing is downloaded unless the user asks.
//! Another demosaic model is used from the next preview or export on.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::{AppContext as _, Context, PathPromptOptions};
use rohditor_engine::models::{
    DownloadError, DownloadProgress, InstalledModel, ModelDownload, ModelListing, ModelRegistry,
    ModelRole,
};

use super::Session;
use super::settings::ModelInstall;

impl Session {
    /// Ask for a `.dtmodel` package or `.onnx` file and install it.
    pub fn prompt_neural_model(&mut self, cx: &mut Context<Self>) {
        if self.model_install() == Some(&ModelInstall::Installing) {
            return;
        }
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Install neural model (.dtmodel or .onnx)".into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        session.install_neural_model(path, cx);
                    }
                }
                Ok(Err(error)) => {
                    session.model_install_failed(format!("The file dialog failed: {error:#}"), cx);
                }
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Install `path` (`.dtmodel` or `.onnx`) in the background: unpacking, checking ONNX Runtime
    /// acceptance, and hashing can take a moment.
    pub fn install_neural_model(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(data) = self.settings_file.data.clone() else {
            self.model_install_failed(
                "The model cannot be installed: the Rohditor data directory is unknown.".into(),
                cx,
            );
            return;
        };
        // Keep the previous progress state unless the result says files may have changed.
        let previous = self
            .settings_file
            .model_install
            .replace(ModelInstall::Installing);
        self.settings_file.warning = None;
        cx.notify();
        let installed = cx.background_spawn(async move {
            let registry = ModelRegistry::new(&data);
            let result = registry.install(&path);
            let listing = registry.list();
            match result {
                Ok(model) => Ok((model, listing)),
                Err(error) => Err((error, listing)),
            }
        });
        cx.spawn(async move |this, cx| {
            let installed = installed.await;
            let _ = this.update(cx, |session, cx| match installed {
                Ok((model, listing)) => {
                    let name = model.name().to_owned();
                    let demosaic = model.role == ModelRole::Demosaic;
                    session.set_model_listing(listing, demosaic, cx);
                    // A mask model may have been replaced: load it afresh for the next mask.
                    session.masks.models_changed();
                    session.settings_file.model_install = Some(ModelInstall::Installed {
                        id: model.id,
                        name,
                        role: model.role,
                    });
                    cx.notify();
                }
                Err((error, listing)) => {
                    // Even a failed result can follow a committed replacement or an uncertain
                    // rollback. Refresh from disk instead of assuming the old files remain.
                    session.set_model_listing(listing, error.changed, cx);
                    session.masks.models_changed();
                    session.settings_file.model_install =
                        if error.changed { None } else { previous };
                    session.model_install_failed(error.to_string(), cx);
                }
            });
        })
        .detach();
    }

    /// Choose which installed model is active for a selectable role.
    pub fn select_model(&mut self, role: ModelRole, id: String, cx: &mut Context<Self>) {
        if !role.is_selectable() {
            return;
        }
        self.change_settings(|settings| settings.set_active_model(role, id), cx);
    }

    /// Remove an installed model or broken package directory by id.
    pub fn remove_model(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(data) = self.settings_file.data.clone() else {
            self.model_install_failed(
                "The model cannot be removed: the Rohditor data directory is unknown.".into(),
                cx,
            );
            return;
        };
        self.settings_file.warning = None;
        let removed_id = id.clone();
        let removed = cx.background_spawn(async move {
            let registry = ModelRegistry::new(&data);
            let result = registry.remove(&id);
            let listing = registry.list();
            match result {
                Ok(_) => Ok(listing),
                Err(error) => Err((error, listing)),
            }
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            let _ = this.update(cx, |session, cx| match removed {
                Ok(listing) => session.finish_model_removal(&removed_id, listing, cx),
                Err((error, listing)) => {
                    session.finish_model_removal(&removed_id, listing, cx);
                    session.model_install_failed(error.to_string(), cx);
                }
            });
        })
        .detach();
    }

    fn finish_model_removal(
        &mut self,
        removed_id: &str,
        listing: ModelListing,
        cx: &mut Context<Self>,
    ) {
        let remains = listing.models.iter().any(|model| model.id == removed_id)
            || listing.broken.iter().any(|model| model.id == removed_id);
        self.set_model_listing(listing, false, cx);
        self.masks.models_changed();
        if !remains {
            if matches!(
                &self.settings_file.model_install,
                Some(ModelInstall::Installed { id, .. }) if id == removed_id
            ) {
                self.settings_file.model_install = None;
            }
            self.change_settings(
                |settings| {
                    for role in ModelRole::SELECTABLE {
                        if settings.active_model(role) == Some(removed_id) {
                            settings.clear_active_model(role);
                        }
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The download of Rohditor's own model for `role`, while it runs.
    pub fn model_download(&self, role: ModelRole) -> Option<&ModelDownloading> {
        self.settings_file.downloads.get(&role)
    }

    /// Download and install Rohditor's own model for `role` on a background thread.
    pub fn download_model(&mut self, role: ModelRole, cx: &mut Context<Self>) {
        let Some(download) = ModelDownload::for_role(role) else {
            return;
        };
        if self.settings_file.downloads.contains_key(&role) {
            return;
        }
        let Some(data) = self.settings_file.data.clone() else {
            self.model_install_failed(
                "The model cannot be downloaded: the Rohditor data directory is unknown.".into(),
                cx,
            );
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (sender, mut receiver) = mpsc::unbounded();
        let worker_cancel = Arc::clone(&cancel);
        let spawned = std::thread::Builder::new()
            .name("model-download".into())
            .spawn(move || {
                let registry = ModelRegistry::new(&data);
                // The receiver only goes away while the application quits.
                let result = registry.download(download, &worker_cancel, &mut |progress| {
                    let _ = sender.unbounded_send(DownloadEvent::Progress(progress));
                });
                let listing = registry.list();
                let _ = sender.unbounded_send(DownloadEvent::Done(result, listing));
            });
        if let Err(error) = spawned {
            self.model_install_failed(format!("The download could not start: {error}"), cx);
            return;
        }
        let progress = DownloadProgress {
            received: 0,
            total: download.size,
        };
        let state = ModelDownloading { progress, cancel };
        self.settings_file.downloads.insert(role, state);
        self.settings_file.warning = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            while let Some(mut event) = receiver.next().await {
                // Only the latest progress matters.
                while let Ok(next) = receiver.try_recv() {
                    event = next;
                }
                let updated = this.update(cx, |session, cx| {
                    session.download_event(role, event, cx);
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Stop the download for `role`. It stays listed as cancelling until its thread ends; its
    /// partial file is removed and nothing is installed.
    pub fn cancel_model_download(&mut self, role: ModelRole, cx: &mut Context<Self>) {
        if let Some(download) = self.settings_file.downloads.get(&role) {
            download.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    /// Apply what the download thread of `role` reported. Only one runs per role: a new one
    /// can start only after the last one ended.
    fn download_event(&mut self, role: ModelRole, event: DownloadEvent, cx: &mut Context<Self>) {
        let Some(state) = self.settings_file.downloads.get_mut(&role) else {
            return;
        };
        match event {
            DownloadEvent::Progress(progress) => state.progress = progress,
            DownloadEvent::Done(result, listing) => {
                self.settings_file.downloads.remove(&role);
                self.set_model_listing(listing, false, cx);
                match result {
                    Ok(model) => self.finish_model_download(model, cx),
                    Err(DownloadError::Committed { model, error }) => {
                        self.finish_model_download(model, cx);
                        self.settings_file.warning = Some(error.to_string());
                    }
                    Err(DownloadError::Cancelled) => {}
                    Err(DownloadError::Failed(error)) => {
                        self.model_install_failed(error.to_string(), cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn finish_model_download(&mut self, model: InstalledModel, cx: &mut Context<Self>) {
        // Load the new mask model for the next mask.
        self.masks.models_changed();
        // A downloaded model is the one the user wants to use.
        if model.role.is_selectable() {
            let (role, id) = (model.role, model.id.clone());
            self.change_settings(|settings| settings.set_active_model(role, id), cx);
        }
        self.settings_file.model_install = Some(ModelInstall::Installed {
            name: model.name().to_owned(),
            id: model.id,
            role: model.role,
        });
    }

    fn model_install_failed(&mut self, message: String, cx: &mut Context<Self>) {
        log::warn!("the neural model was not installed: {message}");
        self.settings_file.warning = Some(message);
        cx.notify();
    }
}

/// A model download that is running.
pub struct ModelDownloading {
    progress: DownloadProgress,
    /// Shared with the download thread; set to stop it.
    cancel: Arc<AtomicBool>,
}

impl ModelDownloading {
    pub fn progress(&self) -> DownloadProgress {
        self.progress
    }

    /// Cancel was pressed; the thread has not ended yet.
    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// What a download thread reports.
enum DownloadEvent {
    Progress(DownloadProgress),
    /// The download ended, with the models directory as it is now.
    Done(Result<InstalledModel, DownloadError>, ModelListing),
}
