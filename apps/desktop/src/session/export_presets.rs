//! The user's saved **Export presets**, which the export dialogs choose from, save and manage.

use gpui::Context;
use rohditor_engine::export_choices::ExportChoices;
use rohditor_engine::export_presets::{ExportPreset, ExportPresetStore};

use super::Session;

impl Session {
    /// The saved export presets, sorted by name.
    pub fn export_presets(&self) -> &[ExportPreset] {
        self.export_presets.items()
    }

    /// Why export preset files could not be loaded.
    pub fn export_preset_warnings(&self) -> &[String] {
        self.export_presets.warnings()
    }

    /// Save `choices` as the preset `name`; a preset of that name is replaced.
    pub fn save_export_preset(
        &mut self,
        name: &str,
        choices: ExportChoices,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = ExportPreset::new(name, choices)
            .map_err(|error| error.to_string())
            .and_then(|preset| store_preset(&mut self.export_presets, preset));
        cx.notify();
        result
    }

    pub fn rename_export_preset(
        &mut self,
        name: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = self
            .export_presets
            .rename(name, new_name)
            .map_err(|error| error.to_string());
        cx.notify();
        result
    }

    pub fn delete_export_preset(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = self
            .export_presets
            .delete(name)
            .map_err(|error| error.to_string());
        cx.notify();
        result
    }
}

/// Add `preset`, or replace the saved one of the same name.
fn store_preset(store: &mut ExportPresetStore, preset: ExportPreset) -> Result<(), String> {
    let result = if store.get(preset.name()).is_some() {
        store.update(preset)
    } else {
        store.save(preset)
    };
    result.map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use rohditor_engine::export_options::ExportKind;

    use super::*;

    #[test]
    fn saving_under_a_taken_name_replaces_the_preset() {
        let config = tempfile::tempdir().expect("scratch");
        let mut store = ExportPresetStore::load(Some(config.path()));
        let mut choices = ExportChoices::default();
        let preset = |name: &str, choices: &ExportChoices| {
            ExportPreset::new(name, choices.clone()).expect("valid")
        };
        store_preset(&mut store, preset("Web", &choices)).expect("new");
        choices.options.kind = ExportKind::Png;
        // The same name up to case is the same preset.
        store_preset(&mut store, preset("web", &choices)).expect("replaced");
        assert_eq!(store.items().len(), 1);
        let saved = store.get("Web").expect("kept");
        assert_eq!(saved.choices(), &choices);
    }
}
