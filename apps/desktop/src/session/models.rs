//! Installing, selecting, and removing models from the settings dialog.
//!
//! Models go into `<data directory>/models`, shared with the CLI. The render worker takes its
//! demosaic model at startup, so installing, selecting, or removing a demosaic model takes effect
//! after a restart.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, PathPromptOptions};
use rohditor_engine::models::{ModelRegistry, ModelRole};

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
        // A failed install leaves the installed files, and so this state, as they were.
        let previous = self
            .settings_file
            .model_install
            .replace(ModelInstall::Installing);
        self.settings_file.warning = None;
        cx.notify();
        let installed = cx.background_spawn(async move {
            let registry = ModelRegistry::new(&data);
            let model = registry.install(&path)?;
            let listing = registry.list();
            Ok::<_, String>((model, listing))
        });
        cx.spawn(async move |this, cx| {
            let installed = installed.await;
            let _ = this.update(cx, |session, cx| match installed {
                Ok((model, listing)) => {
                    let name = model.name().to_owned();
                    session.settings_file.models = listing;
                    // A mask model may have been replaced: load it afresh for the next mask.
                    session.masks.models_changed();
                    session.settings_file.model_install = Some(ModelInstall::Installed {
                        id: model.id,
                        name,
                        role: model.role,
                    });
                    cx.notify();
                }
                Err(error) => {
                    session.settings_file.model_install = previous;
                    session.model_install_failed(error, cx);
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
            registry.remove(&id)?;
            Ok::<_, String>(registry.list())
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            let _ = this.update(cx, |session, cx| match removed {
                Ok(listing) => {
                    session.settings_file.models = listing;
                    session.masks.models_changed();
                    if matches!(
                        &session.settings_file.model_install,
                        Some(ModelInstall::Installed { id, .. }) if id == &removed_id
                    ) {
                        session.settings_file.model_install = None;
                    }
                    session.change_settings(
                        |settings| {
                            for role in ModelRole::SELECTABLE {
                                if settings.active_model(role) == Some(removed_id.as_str()) {
                                    settings.clear_active_model(role);
                                }
                            }
                        },
                        cx,
                    );
                    cx.notify();
                }
                Err(error) => session.model_install_failed(error, cx),
            });
        })
        .detach();
    }

    fn model_install_failed(&mut self, message: String, cx: &mut Context<Self>) {
        log::warn!("the neural model was not installed: {message}");
        self.settings_file.warning = Some(message);
        cx.notify();
    }
}
