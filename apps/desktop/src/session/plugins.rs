//! Local plugin installation, update and removal from the Settings dialog.
//!
//! Filesystem work runs in the background. A staged candidate stays alive while the user reviews
//! its capabilities; operation serials prevent late results from changing a newer operation.

use std::collections::BTreeSet;
use std::path::PathBuf;

use gpui::{AppContext as _, Context, PathPromptOptions};
use rohditor_engine::models::ModelRole;
use rohditor_engine::plugins::{
    PluginStatus, PluginUpdate, StagedPlugin, fingerprint_plugin_bundle,
    remove_plugin as remove_plugin_unchecked, remove_plugin_if_unchanged as remove_plugin_dir,
};
use rohditor_engine::settings::{self, AppSettings};

use super::Session;
use super::settings::{PluginConfirmation, PluginOperation, join_warnings, save as save_settings};

struct CommitSuccess {
    settings: AppSettings,
}

struct CommitFailure {
    message: String,
    settings: AppSettings,
}

struct RemoveFailure {
    message: String,
    settings: AppSettings,
}

/// The per-plugin part of a lifecycle settings snapshot. Applying this delta to the latest
/// settings preserves unrelated changes made while filesystem work was running.
struct PluginSettingsDelta {
    before: AppSettings,
    after: AppSettings,
}

impl PluginSettingsDelta {
    fn apply(&self, id: &str, settings: &mut AppSettings) {
        let accepted = self.after.accepted_plugin_capabilities(id).cloned();
        settings.set_accepted_plugin_capabilities(id, accepted.unwrap_or_default());
        settings.set_plugin_enabled(id, self.after.plugin_enabled(id));

        for role in ModelRole::SELECTABLE {
            let before = self.before.active_model(role).map(str::to_owned);
            let after = self.after.active_model(role).map(str::to_owned);
            // Copy a model choice only when this lifecycle changed it and the user has not
            // chosen something else since the operation started.
            if before == after || settings.active_model(role) != before.as_deref() {
                continue;
            }
            if let Some(active) = after {
                settings.set_active_model(role, active);
            } else {
                settings.clear_active_model(role);
            }
        }
    }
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
            self.settings_file.warning = save_settings(
                self.settings_file.config.as_deref(),
                &self.renderer.settings,
            );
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
        let before = original.clone();
        let mut blocked_settings = original.clone();
        blocked_settings.set_accepted_plugin_capabilities(&id, BTreeSet::new());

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
                // Consent belongs to the reviewed candidate, not to whatever old or future
                // bundle happens to use this id after a failed operation.
                return Err(CommitFailure {
                    message: error,
                    settings: blocked_settings,
                });
            }
            if settings_changed
                && let Err(error) = settings::save(config.as_deref(), &final_settings)
            {
                return Err(CommitFailure {
                    message: format!(
                        "The plugin was installed, but its settings could not be saved: {error}. It may require approval."
                    ),
                    settings: blocked_settings,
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
                    Ok(success) => session.finish_plugin_operation(
                        &completed_id,
                        before,
                        success.settings,
                        None,
                        cx,
                    ),
                    Err(failure) => {
                        // Failure revokes consent rather than lending the candidate's approval to
                        // an old or future bundle. The delta leaves unrelated newer settings intact.
                        session.finish_plugin_operation(
                            &completed_id,
                            before,
                            failure.settings,
                            Some(failure.message),
                            cx,
                        );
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
        let (installed_dir, broken) = match self.plugins().get(&id) {
            Some(installed) => (
                installed.dir.clone(),
                matches!(installed.status(), PluginStatus::LoadError(_)),
            ),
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

        // Before touching the bundle, disable the id and revoke its consent. A crash or failed
        // removal therefore cannot re-enable a disabled plugin or lend its approval to a later
        // manual bundle. Success applies the full cleanup below; failure keeps this safe state.
        let mut prepared_settings = original.clone();
        prepared_settings.set_accepted_plugin_capabilities(&id, BTreeSet::new());
        prepared_settings.set_plugin_enabled(&id, false);
        let settings_changed = prepared_settings != original;
        let before = original.clone();
        let removed = cx.background_spawn(async move {
            let fingerprint = fingerprint_plugin_bundle(&installed_dir);
            if settings_changed
                && let Err(error) = settings::save(config.as_deref(), &prepared_settings)
            {
                return Err(RemoveFailure {
                    message: format!("Could not save plugin settings cleanup: {error}"),
                    settings: prepared_settings,
                });
            }
            let mut warning = None;
            let result = match fingerprint {
                Ok(expected) => remove_plugin_dir(&plugins_dir, &id, &expected),
                Err(error) if broken => {
                    warning = Some(format!(
                        "Could not fingerprint the broken plugin: {error}. It was removed without a change check."
                    ));
                    remove_plugin_unchecked(&plugins_dir, &id)
                }
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                return Err(RemoveFailure {
                    message: error,
                    settings: prepared_settings,
                });
            }
            Ok((final_settings, warning))
        });
        cx.spawn(async move |this, cx| {
            let removed = removed.await;
            let _ = this.update(cx, |session, cx| {
                if session.settings_file.plugin_operation_serial != serial {
                    return;
                }
                match removed {
                    Ok((settings, warning)) => session.finish_plugin_operation(
                        &completed_id,
                        before,
                        settings,
                        warning,
                        cx,
                    ),
                    Err(failure) => session.finish_plugin_operation(
                        &completed_id,
                        before,
                        failure.settings,
                        Some(failure.message),
                        cx,
                    ),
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
        self.refresh_models(cx);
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

    /// Whether settings changes are in memory until the filesystem operation completes.
    pub fn plugin_settings_save_deferred(&self) -> bool {
        matches!(
            &self.settings_file.plugin_operation,
            Some(PluginOperation::Committing { .. } | PluginOperation::Removing(_))
        )
    }

    fn next_plugin_operation(&mut self) -> u64 {
        self.settings_file.plugin_operation_serial += 1;
        self.settings_file.plugin_operation_serial
    }

    fn finish_plugin_operation(
        &mut self,
        changed_id: &str,
        before: AppSettings,
        after: AppSettings,
        warning: Option<String>,
        cx: &mut Context<Self>,
    ) {
        PluginSettingsDelta { before, after }.apply(changed_id, &mut self.renderer.settings);
        let save_warning = save_settings(
            self.settings_file.config.as_deref(),
            &self.renderer.settings,
        );
        self.reload_plugins(changed_id, cx);
        self.settings_file.warning = join_warnings(warning, save_warning);
        cx.notify();
    }

    fn reload_plugins(&mut self, changed_id: &str, cx: &mut Context<Self>) {
        let settings = self.renderer.settings.clone();
        self.settings_file.plugins.reload(&settings, changed_id);
        self.settings_file.plugin_operation = None;
        self.refresh_models(cx);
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
        let save_warning = save_settings(
            self.settings_file.config.as_deref(),
            &self.renderer.settings,
        );
        self.settings_file.warning = join_warnings(Some(message), save_warning);
        cx.notify();
    }
}

fn capability_names(names: impl IntoIterator<Item = String>) -> BTreeSet<String> {
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_model(id: &str) -> AppSettings {
        let mut settings = AppSettings::default();
        settings.set_active_model(ModelRole::Upscale, id.to_owned());
        settings
    }

    #[test]
    fn model_delta_preserves_newer_choices_and_clears_the_removed_owner() {
        let old = "plugin:one:old";
        let new = "plugin:two:new";
        let before = with_model(old);

        let mut current = with_model(new);
        PluginSettingsDelta {
            before: before.clone(),
            after: before.clone(),
        }
        .apply("one", &mut current);
        assert_eq!(current.active_model(ModelRole::Upscale), Some(new));

        let mut current = with_model(new);
        PluginSettingsDelta {
            before: before.clone(),
            after: AppSettings::default(),
        }
        .apply("one", &mut current);
        assert_eq!(current.active_model(ModelRole::Upscale), Some(new));

        let mut current = with_model(old);
        PluginSettingsDelta {
            before,
            after: AppSettings::default(),
        }
        .apply("one", &mut current);
        assert_eq!(current.active_model(ModelRole::Upscale), None);
    }
}
