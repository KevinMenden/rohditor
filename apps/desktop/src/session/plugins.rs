//! Local plugin installation, update and removal from the Settings dialog.
//!
//! Filesystem work runs in the background. A staged candidate stays alive while the user reviews
//! its capabilities; operation serials prevent late results from changing a newer operation.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::{AppContext as _, Context, PathPromptOptions};
use rohditor_engine::models::ModelRole;
use rohditor_engine::plugins::{
    PluginUpdate, StagedPlugin, remove_plugin_if_unchanged as remove_plugin_dir,
};
use rohditor_engine::settings::{self, AppSettings};

use super::Session;
use super::settings::{PluginConfirmation, PluginOperation};

struct CommitSuccess {
    settings: AppSettings,
}

struct CommitFailure {
    message: String,
    settings: AppSettings,
}

impl Session {
    /// Ask for a plugin folder, `.zip` or `.tar.gz`, optionally to replace `update`.
    pub fn prompt_plugin(&mut self, update: Option<String>, cx: &mut Context<Self>) {
        if self.settings_file.plugin_operation.is_some() {
            return;
        }
        let serial = self.next_plugin_operation();
        let prompt = if update.is_some() {
            "Update plugin from a folder, .zip or .tar.gz"
        } else {
            "Install plugin from a folder, .zip or .tar.gz"
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let chosen = chosen.await;
            let _ = this.update(cx, |session, cx| {
                if session.settings_file.plugin_operation_serial != serial {
                    return;
                }
                match chosen {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            session.stage_plugin(path, update, cx);
                        }
                    }
                    Ok(Err(error)) => {
                        session.plugin_failed(format!("The file dialog failed: {error:#}"), cx)
                    }
                    Ok(Ok(None)) | Err(_) => {}
                }
            });
        })
        .detach();
    }

    /// Stage a chosen source. Kept separate from the native picker so UI tests can drive it.
    pub fn stage_plugin(
        &mut self,
        source: PathBuf,
        update_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.settings_file.plugin_operation.is_some() {
            return;
        }
        let Some(plugins_dir) = self.plugins().dir().map(PathBuf::from) else {
            self.plugin_failed(
                "The plugin cannot be installed: the Rohditor data directory is unknown.".into(),
                cx,
            );
            return;
        };
        let cache_dir = self.plugins().cache_dir().map(PathBuf::from);
        let update = match update_id.as_deref() {
            Some(id) => match self.plugins().get(id) {
                Some(installed) => Some(PluginUpdate::new(installed)),
                None => {
                    self.plugin_failed(format!("No plugin '{id}' is installed."), cx);
                    return;
                }
            },
            None => None,
        };
        let serial = self.next_plugin_operation();
        self.settings_file.plugin_confirmation = None;
        self.settings_file.plugin_operation = Some(PluginOperation::Preparing { id: update_id });
        self.settings_file.warning = None;
        cx.notify();

        let staged = cx.background_spawn(async move {
            StagedPlugin::stage(&source, &plugins_dir, cache_dir.as_deref(), update)
        });
        cx.spawn(async move |this, cx| {
            let staged = staged.await;
            let _ = this.update(cx, |session, cx| {
                if session.settings_file.plugin_operation_serial != serial {
                    return;
                }
                match staged {
                    Ok(staged) => {
                        session.settings_file.plugin_operation =
                            Some(PluginOperation::Review(Box::new(staged)));
                        cx.notify();
                    }
                    Err(error) => session.plugin_failed(error, cx),
                }
            });
        })
        .detach();
    }

    #[must_use]
    pub fn plugin_remove_confirmation(&self) -> Option<&str> {
        match &self.settings_file.plugin_confirmation {
            Some(PluginConfirmation::Remove(id)) => Some(id),
            _ => None,
        }
    }

    #[must_use]
    pub fn plugin_capability_confirmation(&self) -> Option<&str> {
        match &self.settings_file.plugin_confirmation {
            Some(PluginConfirmation::Capabilities(id)) => Some(id),
            _ => None,
        }
    }

    pub fn confirm_plugin_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_file.plugin_confirmation = Some(PluginConfirmation::Remove(id.to_owned()));
        cx.notify();
    }

    pub fn confirm_plugin_capabilities(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings_file.plugin_confirmation =
            Some(PluginConfirmation::Capabilities(id.to_owned()));
        cx.notify();
    }

    /// Cancel inline confirmation, preparation or review. Returns whether Escape was handled.
    /// Commit and removal already changing files cannot be cancelled.
    pub fn cancel_plugin_operation(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings_file.plugin_confirmation.take().is_some() {
            cx.notify();
            return true;
        }
        if matches!(
            &self.settings_file.plugin_operation,
            Some(PluginOperation::Preparing { .. } | PluginOperation::Review(_))
        ) {
            self.next_plugin_operation();
            self.settings_file.plugin_operation = None;
            cx.notify();
            return true;
        }
        false
    }

    /// Accept the reviewed candidate and replace its destination after validation.
    pub fn accept_staged_plugin(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            &self.settings_file.plugin_operation,
            Some(PluginOperation::Review(_))
        ) {
            return;
        }
        let Some(PluginOperation::Review(staged)) = self.settings_file.plugin_operation.take()
        else {
            return;
        };
        let manifest = staged.manifest().clone();
        let id = manifest.id.clone();
        let completed_id = id.clone();
        let updating = staged.is_update();
        let Some(plugins_dir) = self.plugins().dir().map(PathBuf::from) else {
            self.settings_file.plugin_operation = Some(PluginOperation::Review(staged));
            self.plugin_failed("The Rohditor data directory is unknown.".into(), cx);
            return;
        };

        let original = self.renderer.settings.clone();
        let capabilities = capability_names(
            manifest
                .capabilities
                .iter()
                .map(|capability| capability.stable_name().to_owned()),
        );
        let mut final_settings = original.clone();
        final_settings.set_accepted_plugin_capabilities(&id, capabilities);
        if !updating {
            // A previous removal or manual disable must not make a new install start off.
            final_settings.set_plugin_enabled(&id, true);
        }
        let settings_changed = final_settings != original;

        let serial = self.next_plugin_operation();
        self.settings_file.plugin_operation = Some(PluginOperation::Committing {
            id,
            update: updating,
        });
        self.settings_file.warning = None;
        cx.notify();
        let config = self.settings_file.config.clone();
        let committed = cx.background_spawn(async move {
            // Commit first: a crash or failed save leaves the candidate consent-blocked rather
            // than granting capabilities to a bundle that was never installed.
            if let Err(error) = (*staged).commit(&plugins_dir) {
                return Err(CommitFailure {
                    message: error,
                    settings: original,
                });
            }
            if settings_changed
                && let Err(error) = settings::save(config.as_deref(), &final_settings)
            {
                return Err(CommitFailure {
                    message: format!(
                        "The plugin was installed, but its settings could not be saved: {error}. It may require approval."
                    ),
                    settings: original,
                });
            }
            Ok(CommitSuccess {
                settings: final_settings,
            })
        });
        cx.spawn(async move |this, cx| {
            let committed = committed.await;
            let _ = this.update(cx, |session, cx| {
                if session.settings_file.plugin_operation_serial != serial {
                    return;
                }
                match committed {
                    Ok(success) => {
                        session.renderer.settings = success.settings;
                        session.reload_plugins(&completed_id, cx);
                        session.settings_file.warning = None;
                    }
                    Err(failure) => {
                        // Reload with the old settings. New capabilities are therefore blocked
                        // until the user accepts them again; a failed commit keeps the old bundle.
                        session.renderer.settings = failure.settings;
                        session.reload_plugins(&completed_id, cx);
                        session.settings_file.warning = Some(failure.message);
                    }
                }
            });
        })
        .detach();
    }

    /// Remove an installed or broken plugin after the card's inline confirmation.
    pub fn remove_plugin(&mut self, id: String, cx: &mut Context<Self>) {
        let completed_id = id.clone();
        if self.settings_file.plugin_operation.is_some() {
            return;
        }
        let Some(plugins_dir) = self.plugins().dir().map(PathBuf::from) else {
            self.plugin_failed("The Rohditor data directory is unknown.".into(), cx);
            return;
        };
        let expected_fingerprint = match self.plugins().get(&id) {
            Some(installed) => match installed.fingerprint() {
                Ok(fingerprint) => fingerprint,
                Err(error) => {
                    self.plugin_failed(error, cx);
                    return;
                }
            },
            None => {
                self.plugin_failed(format!("No plugin '{id}' is installed."), cx);
                return;
            }
        };
        let serial = self.next_plugin_operation();
        self.settings_file.plugin_confirmation = None;
        self.settings_file.plugin_operation = Some(PluginOperation::Removing(id.clone()));
        self.settings_file.warning = None;
        cx.notify();
        let config = self.settings_file.config.clone();
        let original = self.renderer.settings.clone();
        let mut final_settings = original.clone();
        final_settings.remove_plugin(&id);
        let model_prefix = format!("plugin:{id}:");
        for role in ModelRole::SELECTABLE {
            if final_settings
                .active_model(role)
                .is_some_and(|active| active.starts_with(&model_prefix))
            {
                final_settings.clear_active_model(role);
            }
        }

        let settings_changed = final_settings != original;
        let removed = cx.background_spawn(async move {
            // Clean up consent first. A crash then leaves an installed plugin consent-blocked,
            // never a removed id whose capabilities a later manual bundle could inherit.
            if settings_changed
                && let Err(error) = settings::save(config.as_deref(), &final_settings)
            {
                return Err(format!("Could not save plugin settings cleanup: {error}"));
            }
            if let Err(error) = remove_plugin_dir(&plugins_dir, &id, &expected_fingerprint) {
                let warning = if settings_changed {
                    settings::save(config.as_deref(), &original)
                        .err()
                        .map(|restore| {
                            format!("The previous settings also could not be restored: {restore}")
                        })
                } else {
                    None
                };
                return Err(match warning {
                    Some(warning) => format!("{error} {warning}"),
                    None => error,
                });
            }
            Ok(final_settings)
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            let _ = this.update(cx, |session, cx| {
                if session.settings_file.plugin_operation_serial != serial {
                    return;
                }
                match removed {
                    Ok(settings) => {
                        session.renderer.settings = settings;
                        session.reload_plugins(&completed_id, cx);
                        session.settings_file.warning = None;
                    }
                    Err(error) => {
                        session.reload_plugins(&completed_id, cx);
                        session.plugin_failed(error, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Accept the declared capabilities of a manually installed or previously blocked plugin.
    pub fn accept_plugin_capabilities(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.settings_file.plugin_operation.is_some() {
            return;
        }
        let Some(manifest) = self
            .plugins()
            .get(id)
            .and_then(|plugin| plugin.manifest())
            .cloned()
        else {
            self.plugin_failed(format!("Plugin '{id}' has no valid manifest."), cx);
            return;
        };
        let mut accepted = self
            .settings()
            .accepted_plugin_capabilities(id)
            .cloned()
            .unwrap_or_default();
        accepted.extend(capability_names(
            manifest
                .capabilities
                .iter()
                .map(|capability| capability.stable_name().to_owned()),
        ));
        self.settings_file.plugin_confirmation = None;
        self.change_settings(
            |settings| settings.set_accepted_plugin_capabilities(id, accepted),
            cx,
        );
        self.refresh_models();
        self.masks.models_changed();
    }

    /// Indeterminate progress text, or `None` while reviewing a candidate.
    pub fn plugin_operation_label(&self) -> Option<&'static str> {
        match &self.settings_file.plugin_operation {
            Some(PluginOperation::Preparing { .. }) => Some("Preparing…"),
            Some(PluginOperation::Review(_)) => None,
            Some(PluginOperation::Committing { update: false, .. }) => Some("Installing…"),
            Some(PluginOperation::Committing { update: true, .. }) => Some("Updating…"),
            Some(PluginOperation::Removing(_)) => Some("Removing…"),
            None => None,
        }
    }

    #[must_use]
    pub fn plugin_operation_id(&self) -> Option<&str> {
        match &self.settings_file.plugin_operation {
            Some(PluginOperation::Preparing { id, .. }) => id.as_deref(),
            Some(PluginOperation::Review(staged)) => Some(staged.manifest().id.as_str()),
            Some(PluginOperation::Committing { id, .. } | PluginOperation::Removing(id)) => {
                Some(id)
            }
            None => None,
        }
    }

    #[must_use]
    pub fn plugin_review(&self) -> Option<&StagedPlugin> {
        match &self.settings_file.plugin_operation {
            Some(PluginOperation::Review(staged)) => Some(staged.as_ref()),
            _ => None,
        }
    }

    #[must_use]
    pub fn plugin_operation_active(&self) -> bool {
        self.settings_file.plugin_operation.is_some()
    }

    fn next_plugin_operation(&mut self) -> u64 {
        self.settings_file.plugin_operation_serial += 1;
        self.settings_file.plugin_operation_serial
    }

    fn reload_plugins(&mut self, changed_id: &str, cx: &mut Context<Self>) {
        let settings = self.renderer.settings.clone();
        self.settings_file.plugins.reload(&settings, changed_id);
        self.settings_file.plugin_operation = None;
        self.refresh_models();
        self.masks.models_changed();
        self.plugin_presets_changed();
        self.stop_picking(cx);
        // Lifecycle changes do not edit the recipe, so always queue rather than relying on
        // AppSettings::changes_pixels. Request snapshots carry the new plugin generations.
        self.refresh_plugin_snapshot();
        self.refresh_headroom_overlay();
        self.remove_retired_images(cx);
        self.queue_preview();
        cx.notify();
    }

    fn plugin_failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.next_plugin_operation();
        self.settings_file.plugin_operation = None;
        self.settings_file.warning = Some(message);
        cx.notify();
    }
}

fn capability_names(names: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    names.into_iter().collect()
}
