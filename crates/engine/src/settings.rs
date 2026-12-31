//! Versioned desktop preferences and their tolerant JSON persistence.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rohditor_core::{NEURAL_FALLBACK_DEMOSAIC, OutputPolicy, RenderOptions};
use rohditor_demosaic::DemosaicAlgorithm;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::export_metadata::ExportCredits;
use crate::models::ModelRole;
use crate::publish::PublishTargetError;

const SCHEMA_VERSION: u32 = 1;
const SETTINGS_FILE_NAME: &str = "settings.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSettings {
    schema_version: u32,
    demosaic: DemosaicAlgorithm,
    output_policy: OutputPolicy,
    /// Disables all GPU image processing. Read once at startup, so a change
    /// takes effect on the next launch.
    cpu_only: bool,
    /// Estimate each newly opened photo's noise and start it with color noise
    /// reduction when it is noisy enough to matter. Photos with saved edits
    /// keep what they have.
    auto_noise_reduction: bool,
    color_theme: ColorTheme,
    /// Open the next photo after the open one is rated, labelled or flagged on its own, for
    /// culling with one key per photo.
    auto_advance: bool,
    /// Write ratings, labels and keywords to the XMP sidecar beside each photo, so Lightroom,
    /// Capture One and darktable show them. Off by default: it changes other editors' files.
    write_xmp_sidecars: bool,
    /// Keep a **Smart preview** beside each photo that is opened or edited, for the phone app.
    /// Off by default: each takes more than 10 MB.
    write_smart_previews: bool,
    /// The creator and copyright written into exports of photos that name none.
    export_credits: ExportCredits,
    /// The main folder for published **Albums**: each new **Publish target** is proposed inside it.
    publish_folder: Option<PathBuf>,
    /// The model chosen for each selectable [`ModelRole`] by its registry id. A role without
    /// one, or whose model is gone, uses the registry's default (`crate::models`).
    active_models: BTreeMap<ModelRole, String>,
    /// Ids of the installed **Plugins** the user turned off. A plugin is enabled unless it is
    /// listed here, so a newly installed one is on.
    disabled_plugins: BTreeSet<String>,
    /// **Capabilities** the user accepted for each plugin, by their stable manifest names.
    /// Unknown names are retained so a newer settings file remains tolerant.
    accepted_plugin_capabilities: BTreeMap<String, BTreeSet<String>>,
    /// Listen on a local socket so MCP agents can inspect and edit photos in the current folder,
    /// library folders and folders of open tabs.
    allow_agent_edits: bool,
    /// The id of the **Agent** the agent panel starts: one of `rohditor-agent`'s known agents,
    /// or `"custom"` for [`Self::custom_agent`]. `None` until the user picks one.
    agent: Option<String>,
    /// The user's own command for an **Agent**, kept while another one is picked.
    custom_agent: Option<CustomAgentCommand>,
}

/// A command line that starts an ACP **Agent** of the user's choice.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CustomAgentCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Extra environment variables for the agent. They are saved in plain text in the settings
    /// file, so a secret such as an API key is better set in the environment Rohditor starts in.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// The desktop's palette: the tint of its panels and text, and its accent. The photo surround
/// stays neutral in every theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorTheme {
    #[default]
    Violet,
    Ocean,
    Citrus,
    Ember,
}

impl ColorTheme {
    pub const ALL: [Self; 4] = [Self::Violet, Self::Ocean, Self::Citrus, Self::Ember];

    /// The name the settings file stores.
    pub const fn stable_name(self) -> &'static str {
        match self {
            Self::Violet => "violet",
            Self::Ocean => "ocean",
            Self::Citrus => "citrus",
            Self::Ember => "ember",
        }
    }

    pub fn from_stable_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.stable_name() == name)
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            demosaic: DemosaicAlgorithm::Amaze,
            output_policy: OutputPolicy::ClipToSrgb,
            cpu_only: false,
            auto_noise_reduction: true,
            color_theme: ColorTheme::default(),
            auto_advance: true,
            write_xmp_sidecars: false,
            write_smart_previews: false,
            export_credits: ExportCredits::default(),
            publish_folder: None,
            active_models: BTreeMap::new(),
            disabled_plugins: BTreeSet::new(),
            accepted_plugin_capabilities: BTreeMap::new(),
            allow_agent_edits: false,
            agent: None,
            custom_agent: None,
        }
    }
}

impl AppSettings {
    pub const fn demosaic(&self) -> DemosaicAlgorithm {
        self.demosaic
    }

    pub fn set_demosaic(&mut self, demosaic: DemosaicAlgorithm) {
        debug_assert!(demosaic != DemosaicAlgorithm::Bilinear);
        self.demosaic = demosaic;
    }

    pub const fn output_policy(&self) -> OutputPolicy {
        self.output_policy
    }

    pub fn set_output_policy(&mut self, output_policy: OutputPolicy) {
        self.output_policy = output_policy;
    }

    pub const fn cpu_only(&self) -> bool {
        self.cpu_only
    }

    pub fn set_cpu_only(&mut self, cpu_only: bool) {
        self.cpu_only = cpu_only;
    }

    pub const fn auto_noise_reduction(&self) -> bool {
        self.auto_noise_reduction
    }

    pub fn set_auto_noise_reduction(&mut self, enabled: bool) {
        self.auto_noise_reduction = enabled;
    }

    pub const fn color_theme(&self) -> ColorTheme {
        self.color_theme
    }

    pub fn set_color_theme(&mut self, color_theme: ColorTheme) {
        self.color_theme = color_theme;
    }

    pub const fn auto_advance(&self) -> bool {
        self.auto_advance
    }

    pub fn set_auto_advance(&mut self, enabled: bool) {
        self.auto_advance = enabled;
    }

    pub const fn write_xmp_sidecars(&self) -> bool {
        self.write_xmp_sidecars
    }

    pub fn set_write_xmp_sidecars(&mut self, enabled: bool) {
        self.write_xmp_sidecars = enabled;
    }

    pub const fn write_smart_previews(&self) -> bool {
        self.write_smart_previews
    }

    pub fn set_write_smart_previews(&mut self, enabled: bool) {
        self.write_smart_previews = enabled;
    }

    pub const fn export_credits(&self) -> &ExportCredits {
        &self.export_credits
    }

    pub fn set_export_credits(&mut self, credits: ExportCredits) {
        self.export_credits = credits;
    }

    /// The main folder for published albums, if the user chose one.
    pub fn publish_folder(&self) -> Option<&Path> {
        self.publish_folder.as_deref()
    }

    /// # Errors
    ///
    /// Fails, and keeps the folder, when the path is not valid UTF-8: the settings could not be
    /// saved with it.
    pub fn set_publish_folder(
        &mut self,
        folder: Option<PathBuf>,
    ) -> Result<(), PublishTargetError> {
        if let Some(folder) = folder.as_ref().filter(|folder| folder.to_str().is_none()) {
            return Err(PublishTargetError::NotUtf8(folder.clone()));
        }
        self.publish_folder = folder;
        Ok(())
    }

    /// The registry id of the model chosen for `role`, if any.
    pub fn active_model(&self, role: ModelRole) -> Option<&str> {
        self.active_models.get(&role).map(String::as_str)
    }

    /// Choose the model `id` for `role`, which must be selectable.
    pub fn set_active_model(&mut self, role: ModelRole, id: String) {
        debug_assert!(role.is_selectable());
        self.active_models.insert(role, id);
    }

    /// Clear the explicitly chosen model for `role`, returning to the registry default.
    pub fn clear_active_model(&mut self, role: ModelRole) {
        self.active_models.remove(&role);
    }

    /// Whether the user left the plugin `id` enabled.
    pub fn plugin_enabled(&self, id: &str) -> bool {
        !self.disabled_plugins.contains(id)
    }

    pub fn set_plugin_enabled(&mut self, id: &str, enabled: bool) {
        if enabled {
            self.disabled_plugins.remove(id);
        } else {
            self.disabled_plugins.insert(id.to_owned());
        }
    }

    /// The capability stable names the user accepted for plugin `id`.
    pub fn accepted_plugin_capabilities(&self, id: &str) -> Option<&BTreeSet<String>> {
        self.accepted_plugin_capabilities.get(id)
    }

    /// Replace the capabilities accepted for plugin `id`.
    pub fn set_accepted_plugin_capabilities(&mut self, id: &str, capabilities: BTreeSet<String>) {
        if capabilities.is_empty() {
            self.accepted_plugin_capabilities.remove(id);
        } else {
            self.accepted_plugin_capabilities
                .insert(id.to_owned(), capabilities);
        }
    }

    /// Forget the per-plugin choices when the plugin is removed.
    pub fn remove_plugin(&mut self, id: &str) {
        self.disabled_plugins.remove(id);
        self.accepted_plugin_capabilities.remove(id);
    }

    pub const fn allow_agent_edits(&self) -> bool {
        self.allow_agent_edits
    }

    pub fn set_allow_agent_edits(&mut self, enabled: bool) {
        self.allow_agent_edits = enabled;
    }

    /// The id of the **Agent** the user picked, if any.
    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn set_agent(&mut self, id: Option<String>) {
        self.agent = id;
    }

    pub const fn custom_agent(&self) -> Option<&CustomAgentCommand> {
        self.custom_agent.as_ref()
    }

    pub fn set_custom_agent(&mut self, command: Option<CustomAgentCommand>) {
        self.custom_agent = command;
    }

    /// Whether going from `self` to `other` changes the developed pixels.
    /// The processor is chosen at startup, so `cpu_only` does not count. Neither do the
    /// active models: `ActiveDemosaicModel::choose` says whether the demosaic model
    /// changed, and the others do not develop photos. Automatic noise reduction only applies to
    /// photos opened afterwards. Turning a plugin on or off changes photos that use it.
    pub fn changes_pixels(&self, other: &Self) -> bool {
        self.demosaic != other.demosaic
            || self.output_policy != other.output_policy
            || self.disabled_plugins != other.disabled_plugins
            || self.accepted_plugin_capabilities != other.accepted_plugin_capabilities
    }

    pub fn render_options(&self) -> RenderOptions {
        RenderOptions {
            demosaic: self.demosaic,
            output_policy: self.output_policy,
            ..RenderOptions::default()
        }
    }
}

#[derive(Debug)]
pub struct SettingsLoad {
    pub settings: AppSettings,
    pub warning: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredSettings {
    schema_version: u32,
    #[serde(default)]
    demosaic: Option<String>,
    #[serde(default)]
    output_policy: Option<String>,
    #[serde(default)]
    cpu_only: Option<bool>,
    #[serde(default)]
    auto_noise_reduction: Option<bool>,
    #[serde(default)]
    color_theme: Option<String>,
    #[serde(default)]
    auto_advance: Option<bool>,
    #[serde(default)]
    write_xmp_sidecars: Option<bool>,
    #[serde(default)]
    write_smart_previews: Option<bool>,
    #[serde(default)]
    export_credits: ExportCredits,
    #[serde(default)]
    publish_folder: Option<PathBuf>,
    /// Role stable name to model id. Unknown roles are ignored, so that a newer
    /// file still loads.
    #[serde(default)]
    active_models: BTreeMap<String, String>,
    /// Plugin ids, sorted.
    #[serde(default)]
    disabled_plugins: BTreeSet<String>,
    /// Plugin id to accepted capability stable names.
    #[serde(default)]
    accepted_plugin_capabilities: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    allow_agent_edits: Option<bool>,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    custom_agent: Option<CustomAgentCommand>,
}

/// Load settings from `config_directory`; `None` means the application could
/// not determine one, which is reported as a warning with default settings.
pub fn load(config_directory: Option<&Path>) -> SettingsLoad {
    let Some(directory) = config_directory else {
        return load_failure("Could not determine the Rohditor configuration directory");
    };
    load_from_path(&directory.join(SETTINGS_FILE_NAME))
}

pub fn save(config_directory: Option<&Path>, settings: &AppSettings) -> io::Result<()> {
    let directory = config_directory.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "could not determine the Rohditor configuration directory",
        )
    })?;
    save_to_path(&directory.join(SETTINGS_FILE_NAME), settings)
}

/// The demosaic algorithms the settings can hold; bilinear is a command-line-only override.
pub const SAVED_DEMOSAICS: [DemosaicAlgorithm; 4] = [
    DemosaicAlgorithm::MalvarHeCutler,
    DemosaicAlgorithm::Rcd,
    DemosaicAlgorithm::Amaze,
    DemosaicAlgorithm::Neural,
];

/// The saved demosaic algorithm of this stable name.
pub fn saved_demosaic(name: &str) -> Option<DemosaicAlgorithm> {
    SAVED_DEMOSAICS
        .into_iter()
        .find(|algorithm| algorithm.stable_name() == name)
}

/// The settings to run with when the neural demosaic is unavailable for
/// `reason`: a saved "neural" choice falls back to the classic stand-in for
/// this run, with a warning. The saved file is not changed.
pub fn without_neural(settings: &AppSettings, reason: &str) -> (AppSettings, Option<String>) {
    if settings.demosaic != DemosaicAlgorithm::Neural {
        return (settings.clone(), None);
    }
    let mut fallback = settings.clone();
    fallback.demosaic = NEURAL_FALLBACK_DEMOSAIC;
    let warning = format!(
        "The neural demosaic is unavailable ({reason}); using {} instead.",
        NEURAL_FALLBACK_DEMOSAIC.stable_name()
    );
    (fallback, Some(warning))
}

fn load_from_path(path: &Path) -> SettingsLoad {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return SettingsLoad {
                settings: AppSettings::default(),
                warning: None,
            };
        }
        Err(error) => {
            return load_failure(format!("Could not read {}: {error}", path.display()));
        }
    };
    match decode(&bytes) {
        Ok(settings) => SettingsLoad {
            settings,
            warning: None,
        },
        Err(error) => load_failure(format!(
            "Could not load {}: {error}. Defaults are active; the file was not changed.",
            path.display()
        )),
    }
}

fn load_failure(message: impl Into<String>) -> SettingsLoad {
    let message = message.into();
    warn!(message, "desktop settings could not be loaded");
    SettingsLoad {
        settings: AppSettings::default(),
        warning: Some(message),
    }
}

fn decode(bytes: &[u8]) -> Result<AppSettings, String> {
    let stored: StoredSettings =
        serde_json::from_slice(bytes).map_err(|error| format!("malformed JSON ({error})"))?;
    if stored.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "unsupported schema version {}",
            stored.schema_version
        ));
    }
    let name = stored.demosaic.as_deref().unwrap_or("amaze");
    let demosaic =
        saved_demosaic(name).ok_or_else(|| format!("unknown demosaic algorithm {name:?}"))?;
    let output_policy = match stored.output_policy.as_deref().unwrap_or("clip_to_srgb") {
        "clip_to_srgb" => OutputPolicy::ClipToSrgb,
        "chroma_compress_to_srgb" => OutputPolicy::ChromaCompressToSrgb,
        value => return Err(format!("unknown output gamut policy {value:?}")),
    };
    let theme = stored.color_theme.as_deref().unwrap_or("violet");
    let color_theme = ColorTheme::from_stable_name(theme)
        .ok_or_else(|| format!("unknown color theme {theme:?}"))?;
    let active_models = stored
        .active_models
        .into_iter()
        .filter_map(|(role, id)| {
            let role = ModelRole::from_stable_name(&role).filter(|role| role.is_selectable())?;
            Some((role, id))
        })
        .collect();
    Ok(AppSettings {
        schema_version: SCHEMA_VERSION,
        demosaic,
        output_policy,
        cpu_only: stored.cpu_only.unwrap_or(false),
        auto_noise_reduction: stored.auto_noise_reduction.unwrap_or(true),
        color_theme,
        auto_advance: stored.auto_advance.unwrap_or(true),
        write_xmp_sidecars: stored.write_xmp_sidecars.unwrap_or(false),
        write_smart_previews: stored.write_smart_previews.unwrap_or(false),
        export_credits: stored.export_credits,
        publish_folder: stored.publish_folder,
        active_models,
        disabled_plugins: stored.disabled_plugins,
        accepted_plugin_capabilities: stored.accepted_plugin_capabilities,
        allow_agent_edits: stored.allow_agent_edits.unwrap_or(false),
        agent: stored.agent,
        custom_agent: stored.custom_agent,
    })
}

fn save_to_path(path: &Path, settings: &AppSettings) -> io::Result<()> {
    if settings.demosaic == DemosaicAlgorithm::Bilinear {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "bilinear is a command-line-only demosaic override",
        ));
    }
    let stored = StoredSettings {
        schema_version: settings.schema_version,
        demosaic: Some(settings.demosaic.stable_name().to_owned()),
        output_policy: Some(
            match settings.output_policy {
                OutputPolicy::ClipToSrgb => "clip_to_srgb",
                OutputPolicy::ChromaCompressToSrgb => "chroma_compress_to_srgb",
            }
            .to_owned(),
        ),
        cpu_only: Some(settings.cpu_only),
        auto_noise_reduction: Some(settings.auto_noise_reduction),
        color_theme: Some(settings.color_theme.stable_name().to_owned()),
        auto_advance: Some(settings.auto_advance),
        write_xmp_sidecars: Some(settings.write_xmp_sidecars),
        write_smart_previews: Some(settings.write_smart_previews),
        export_credits: settings.export_credits.clone(),
        publish_folder: settings.publish_folder.clone(),
        active_models: settings
            .active_models
            .iter()
            .map(|(role, id)| (role.stable_name().to_owned(), id.clone()))
            .collect(),
        disabled_plugins: settings.disabled_plugins.clone(),
        accepted_plugin_capabilities: settings.accepted_plugin_capabilities.clone(),
        allow_agent_edits: Some(settings.allow_agent_edits),
        agent: settings.agent.clone(),
        custom_agent: settings.custom_agent.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?;
    bytes.push(b'\n');
    rohditor_sidecar::write_transactionally(path, &bytes)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rohditor-desktop-settings-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&path).expect("create settings test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn defaults_are_schema_one_and_amaze() {
        let settings = AppSettings::default();
        assert_eq!(settings.schema_version, 1);
        assert_eq!(settings.demosaic(), DemosaicAlgorithm::Amaze);
    }

    #[test]
    fn supported_algorithms_round_trip_with_stable_names() {
        for (algorithm, stable_name) in [
            (DemosaicAlgorithm::MalvarHeCutler, "mhc"),
            (DemosaicAlgorithm::Rcd, "rcd"),
            (DemosaicAlgorithm::Amaze, "amaze"),
            (DemosaicAlgorithm::Neural, "neural"),
        ] {
            let directory = TestDirectory::new();
            let path = directory.path().join("settings.json");
            let mut settings = AppSettings::default();
            settings.set_demosaic(algorithm);
            save_to_path(&path, &settings).expect("save settings");
            let text = fs::read_to_string(&path).expect("read saved settings");
            assert!(text.contains(&format!("\"demosaic\": \"{stable_name}\"")));
            assert_eq!(load_from_path(&path).settings, settings);
        }
    }

    #[test]
    fn output_gamut_policy_round_trips_and_defaults_to_clip() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing policy uses default");
        assert_eq!(defaults.output_policy(), OutputPolicy::ClipToSrgb);

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_output_policy(OutputPolicy::ChromaCompressToSrgb);
        save_to_path(&path, &settings).expect("save output gamut setting");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"output_policy\": \"chroma_compress_to_srgb\""));
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn cpu_only_defaults_to_false_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(!defaults.cpu_only());

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_cpu_only(true);
        save_to_path(&path, &settings).expect("save cpu-only setting");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"cpu_only\": true"));
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn auto_noise_reduction_defaults_to_on_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(defaults.auto_noise_reduction());

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_auto_noise_reduction(false);
        save_to_path(&path, &settings).expect("save auto noise reduction setting");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"auto_noise_reduction\": false"));
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn color_theme_defaults_to_violet_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert_eq!(defaults.color_theme(), ColorTheme::Violet);

        for theme in ColorTheme::ALL {
            let directory = TestDirectory::new();
            let path = directory.path().join("settings.json");
            let mut settings = AppSettings::default();
            settings.set_color_theme(theme);
            save_to_path(&path, &settings).expect("save color theme");
            let text = fs::read_to_string(&path).expect("read saved settings");
            assert!(text.contains(&format!("\"color_theme\": \"{}\"", theme.stable_name())));
            assert_eq!(load_from_path(&path).settings, settings);
        }
        assert!(decode(br#"{"schema_version":1,"color_theme":"neon"}"#).is_err());
    }

    #[test]
    fn auto_advance_defaults_to_on_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(defaults.auto_advance());

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_auto_advance(false);
        save_to_path(&path, &settings).expect("save auto-advance setting");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"auto_advance\": false"), "{text}");
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn writing_xmp_sidecars_defaults_to_off_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(!defaults.write_xmp_sidecars());
        assert_eq!(defaults.export_credits(), &ExportCredits::default());

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_write_xmp_sidecars(true);
        settings.set_export_credits(ExportCredits {
            creator: "Zoë".to_owned(),
            copyright: "© Zoë".to_owned(),
        });
        save_to_path(&path, &settings).expect("save XMP setting");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"write_xmp_sidecars\": true"), "{text}");
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn writing_smart_previews_defaults_to_off_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(!defaults.write_smart_previews());

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_write_smart_previews(true);
        save_to_path(&path, &settings).expect("save smart preview setting");
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn the_publish_folder_defaults_to_none_and_round_trips() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert_eq!(defaults.publish_folder(), None);

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings
            .set_publish_folder(Some(directory.path().join("Published")))
            .expect("a usable folder");
        save_to_path(&path, &settings).expect("save the publish folder");
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[cfg(unix)]
    #[test]
    fn a_publish_folder_that_cannot_be_saved_is_refused() {
        use std::os::unix::ffi::OsStringExt as _;

        let mut settings = AppSettings::default();
        let folder = PathBuf::from(std::ffi::OsString::from_vec(b"/photos/\xff".to_vec()));
        assert!(settings.set_publish_folder(Some(folder)).is_err());
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn active_models_round_trip_and_unknown_roles_are_ignored() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert_eq!(defaults.active_model(ModelRole::Demosaic), None);

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_active_model(ModelRole::Demosaic, "rawdenoise-nind".to_owned());
        settings.set_active_model(ModelRole::Upscale, "upscale-bsrgan".to_owned());
        save_to_path(&path, &settings).expect("save active models");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(text.contains("\"demosaic\": \"rawdenoise-nind\""), "{text}");
        assert!(text.contains("\"upscale\": \"upscale-bsrgan\""), "{text}");
        assert_eq!(load_from_path(&path).settings, settings);

        let tolerant = decode(
            br#"{"schema_version":1,"active_models":{"denoise":"x","sky_mask":"y","interactive_mask":"sam"}}"#,
        )
        .expect("unknown and fixed roles are ignored");
        assert_eq!(tolerant.active_model(ModelRole::SkyMask), None);
        assert_eq!(
            tolerant.active_model(ModelRole::InteractiveMask),
            Some("sam")
        );
    }

    #[test]
    fn plugins_are_enabled_by_default_and_disabled_ones_round_trip() {
        let defaults = decode(br#"{"schema_version":1}"#).expect("missing field uses default");
        assert!(defaults.plugin_enabled("any.plugin"));

        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_plugin_enabled("b.second", false);
        settings.set_plugin_enabled("a.first", false);
        settings.set_plugin_enabled("c.third", false);
        settings.set_plugin_enabled("c.third", true);
        save_to_path(&path, &settings).expect("save disabled plugins");
        let text = fs::read_to_string(&path).expect("read saved settings");
        assert!(
            text.contains("\"disabled_plugins\": [\n    \"a.first\",\n    \"b.second\"\n  ]"),
            "{text}"
        );
        let loaded = load_from_path(&path).settings;
        assert_eq!(loaded, settings);
        assert!(!loaded.plugin_enabled("a.first"));
        assert!(!loaded.plugin_enabled("b.second"));
        assert!(loaded.plugin_enabled("c.third"));
    }

    #[test]
    fn accepted_plugin_capabilities_round_trip_and_are_removed_with_the_plugin() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        settings.set_accepted_plugin_capabilities(
            "test.fixture",
            BTreeSet::from(["bundle-read".to_owned(), "future-capability".to_owned()]),
        );
        settings.set_plugin_enabled("test.fixture", false);
        save_to_path(&path, &settings).expect("save capability consent");

        let loaded = load_from_path(&path).settings;
        assert_eq!(loaded, settings);
        assert_eq!(
            loaded.accepted_plugin_capabilities("test.fixture"),
            Some(&BTreeSet::from([
                "bundle-read".to_owned(),
                "future-capability".to_owned()
            ]))
        );

        let mut removed = loaded;
        removed.remove_plugin("test.fixture");
        assert!(removed.plugin_enabled("test.fixture"));
        assert_eq!(removed.accepted_plugin_capabilities("test.fixture"), None);
    }

    #[test]
    fn missing_fields_default_and_unknown_fields_are_ignored() {
        let settings = decode(br#"{"schema_version":1,"future":true}"#)
            .expect("supported schema remains forward compatible");
        assert_eq!(settings, AppSettings::default());
    }

    #[test]
    fn missing_file_is_silent_but_invalid_files_warn_and_use_defaults() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let missing = load_from_path(&path);
        assert_eq!(missing.settings, AppSettings::default());
        assert!(missing.warning.is_none());

        for invalid in [
            "not json",
            r#"{"schema_version":1,"demosaic":"bilinear"}"#,
            r#"{"schema_version":2,"demosaic":"rcd"}"#,
        ] {
            fs::write(&path, invalid).expect("write invalid settings");
            let loaded = load_from_path(&path);
            assert_eq!(loaded.settings, AppSettings::default());
            assert!(loaded.warning.is_some());
            assert_eq!(fs::read_to_string(&path).expect("file remains"), invalid);
        }
    }

    #[test]
    fn save_creates_parent_directories_and_replaces_old_file() {
        let directory = TestDirectory::new();
        let path = directory.path().join("nested/rohditor/settings.json");
        let mut settings = AppSettings::default();
        settings.set_demosaic(DemosaicAlgorithm::Rcd);
        save_to_path(&path, &settings).expect("first save creates directories");
        settings.set_demosaic(DemosaicAlgorithm::Amaze);
        save_to_path(&path, &settings).expect("second save replaces file");
        assert_eq!(load_from_path(&path).settings, settings);
    }

    #[test]
    fn bilinear_remains_a_non_persisted_development_override() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let settings = AppSettings {
            demosaic: DemosaicAlgorithm::Bilinear,
            ..AppSettings::default()
        };
        let error = save_to_path(&path, &settings).expect_err("bilinear must not be persisted");
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        assert!(!path.exists());
    }

    #[test]
    fn only_demosaic_gamut_and_plugin_changes_alter_pixels() {
        let settings = AppSettings::default();
        let mut other = settings.clone();
        other.set_cpu_only(true);
        other.set_active_model(ModelRole::Demosaic, "rawdenoise-nind".to_owned());
        other.set_auto_noise_reduction(false);
        other.set_auto_advance(false);
        assert!(!settings.changes_pixels(&other));
        other.set_demosaic(DemosaicAlgorithm::Rcd);
        assert!(settings.changes_pixels(&other));
        let mut gamut = settings.clone();
        gamut.set_output_policy(OutputPolicy::ChromaCompressToSrgb);
        assert!(settings.changes_pixels(&gamut));
        let mut plugin = settings.clone();
        plugin.set_plugin_enabled("bw.mixer", false);
        assert!(settings.changes_pixels(&plugin));
    }

    #[test]
    fn an_unavailable_model_falls_back_with_a_warning() {
        let mut neural = AppSettings::default();
        neural.set_demosaic(DemosaicAlgorithm::Neural);
        let (fallback, warning) = without_neural(&neural, "no model");
        assert_eq!(fallback.demosaic(), NEURAL_FALLBACK_DEMOSAIC);
        assert!(warning.is_some_and(|warning| warning.contains("no model")));

        let classic = AppSettings::default();
        assert_eq!(without_neural(&classic, "no model"), (classic, None));
    }

    #[test]
    fn allow_agent_edits_defaults_to_false_and_round_trips() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        assert!(!settings.allow_agent_edits());
        assert!(!settings.changes_pixels(&{
            let mut other = settings.clone();
            other.set_allow_agent_edits(true);
            other
        }));

        settings.set_allow_agent_edits(true);
        save_to_path(&path, &settings).expect("save settings");
        let loaded = load_from_path(&path);
        assert!(loaded.settings.allow_agent_edits());
    }

    #[test]
    fn the_agent_choice_and_custom_command_round_trip() {
        let directory = TestDirectory::new();
        let path = directory.path().join("settings.json");
        let mut settings = AppSettings::default();
        assert_eq!((settings.agent(), settings.custom_agent()), (None, None));

        let command = CustomAgentCommand {
            program: "/opt/agent/bin/agent".into(),
            args: vec!["--acp".into()],
            env: BTreeMap::from([("AGENT_KEY".into(), "secret".into())]),
        };
        settings.set_agent(Some("custom".into()));
        settings.set_custom_agent(Some(command.clone()));
        save_to_path(&path, &settings).expect("save settings");
        let loaded = load_from_path(&path).settings;
        assert_eq!(loaded.agent(), Some("custom"));
        assert_eq!(loaded.custom_agent(), Some(&command));
    }
}
