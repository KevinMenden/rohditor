//! The presets: the user's saved ones, which can be managed, and the read-only ones of enabled
//! **Preset packs**, and applying them.

use std::sync::Arc;

use gpui::{Context, SharedString};
use rohditor_edit::RecipeSection;
use rohditor_engine::presets::{PackListing, Preset, PresetStore};
use rohditor_engine::style_skills::StyleSkill;

use super::Session;

/// A preset as it is listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetEntry {
    /// What identifies it in the list and in [`Session::apply_preset`]: the name of a saved
    /// preset, or the pack preset's key (two packs may both have a "Warm").
    pub key: SharedString,
    pub name: SharedString,
    pub sections: Vec<RecipeSection>,
    /// Whether Auto tone runs on the photo first.
    pub auto_tone: bool,
    /// The plugin whose pack it is from. Such a preset is read-only.
    pub pack: Option<SharedString>,
}

pub(super) struct Presets {
    store: PresetStore,
    /// The presets of the enabled plugins' packs.
    packs: PackListing,
    entries: Arc<[PresetEntry]>,
    /// Why files of either kind were skipped.
    warnings: Vec<String>,
}

impl Presets {
    pub fn new(store: PresetStore, packs: PackListing) -> Self {
        let mut presets = Self {
            store,
            packs,
            entries: Arc::default(),
            warnings: Vec::new(),
        };
        presets.list();
        presets
    }

    /// Follow a plugin being turned on or off.
    pub fn set_packs(&mut self, packs: PackListing) {
        self.packs = packs;
        self.list();
    }

    fn list(&mut self) {
        let saved = self.store.presets().iter().map(|preset| PresetEntry {
            key: preset.name().to_owned().into(),
            name: preset.name().to_owned().into(),
            sections: preset.sections(),
            auto_tone: preset.auto_tone(),
            pack: None,
        });
        let packed = self.packs.presets.iter().map(|packed| PresetEntry {
            key: packed.key.clone().into(),
            name: packed.preset.name().to_owned().into(),
            sections: packed.preset.sections(),
            auto_tone: packed.preset.auto_tone(),
            pack: Some(packed.plugin_name.clone().into()),
        });
        self.entries = saved.chain(packed).collect();
        self.warnings = [self.store.warnings(), &self.packs.warnings].concat();
    }

    /// The user's own presets.
    pub(super) fn saved(&self) -> &PresetStore {
        &self.store
    }

    /// List the user's presets again after files were added to their folder.
    pub(super) fn reload(&mut self) {
        self.store.reload();
        self.list();
    }

    /// The preset listed under `key`.
    pub(super) fn find(&self, key: &str) -> Option<&Preset> {
        self.store.get(key).or_else(|| {
            let packed = self.packs.presets.iter().find(|packed| packed.key == key);
            packed.map(|packed| &packed.preset)
        })
    }
}

impl Session {
    pub fn presets(&self) -> Arc<[PresetEntry]> {
        Arc::clone(&self.presets.entries)
    }

    /// Why preset files could not be loaded.
    pub fn preset_warnings(&self) -> &[String] {
        &self.presets.warnings
    }

    /// Apply the preset listed under `key` ([`PresetEntry::key`]) to the open photo: at once, or
    /// in the background when Auto tone has to measure the photo first.
    pub fn apply_preset(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(preset) = self.presets.find(key)
            && let Some(document) = self.document.as_mut()
        {
            if preset.auto_tone() {
                let (preset, photo) = (preset.clone(), document.photo_id());
                return self.start_preset_batch(preset, vec![photo], cx);
            }
            if document.apply_preset(preset, 1.0) {
                self.queue_preview();
            }
        }
        self.tick(cx);
    }

    /// Change the amount of the preset applied last, as part of a gesture.
    pub fn set_preset_amount(&mut self, amount: f32, cx: &mut Context<Self>) {
        if self
            .document
            .as_mut()
            .is_some_and(|document| document.set_preset_amount(amount))
        {
            self.queue_preview();
            self.tick(cx);
        }
    }

    /// Save these sections of the open photo's recipe, with **Auto tone first** on or off.
    pub fn save_preset(
        &mut self,
        name: &str,
        sections: &[RecipeSection],
        auto_tone: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(document) = self.document.as_ref() else {
            return Err("There is no open photo".to_owned());
        };
        document.check_whole_edit()?;
        let result = Preset::new(name, document.edits.recipe(), sections)
            .and_then(|preset| Ok(self.presets.store.save(preset.with_auto_tone(auto_tone))?));
        self.presets_changed(result, cx)
    }

    pub fn rename_preset(
        &mut self,
        name: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let result = self.presets.store.rename(name, new_name);
        self.presets_changed(result, cx)
    }

    pub fn delete_preset(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let result = self.presets.store.delete(name);
        self.presets_changed(result, cx)
    }

    /// The enabled plugins changed: list the presets of their packs.
    pub(super) fn plugin_presets_changed(&mut self) {
        let packs = self.settings_file.plugins.preset_packs();
        self.presets.set_packs(packs);
    }

    fn presets_changed(
        &mut self,
        result: Result<(), impl std::fmt::Display>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.presets.list();
        cx.notify();
        result.map_err(|error| error.to_string())
    }

    pub fn agent_presets(&self) -> rohditor_mcp::PresetListing {
        let saved = self
            .presets
            .store
            .presets()
            .iter()
            .map(|preset| rohditor_mcp::ListedPreset {
                id: preset.name().to_owned(),
                preset: preset.clone(),
                plugin: None,
            });
        let packed = self
            .presets
            .packs
            .presets
            .iter()
            .map(|packed| rohditor_mcp::ListedPreset {
                id: packed.key.clone(),
                preset: packed.preset.clone(),
                plugin: Some(packed.plugin_name.clone()),
            });
        rohditor_mcp::PresetListing {
            presets: saved.chain(packed).collect(),
            warnings: self.presets.warnings.clone(),
        }
    }

    /// The style skills of the enabled plugins' packs, for the agent.
    pub fn packed_style_skills(&self) -> &[StyleSkill] {
        &self.presets.packs.styles
    }

    pub fn save_agent_preset(
        &mut self,
        preset: Preset,
        cx: &mut Context<Self>,
    ) -> Result<(), rohditor_mcp::HostError> {
        let name = preset.name().to_owned();
        let result = self.presets.store.save(preset);
        self.presets.list();
        cx.notify();
        result.map_err(|error| rohditor_mcp::HostError::PresetNotSaved {
            name,
            reason: error.to_string(),
        })
    }
}
