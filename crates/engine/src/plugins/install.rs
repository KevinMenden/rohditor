//! Transactional local installation of **Plugins**.
//!
//! A candidate is copied or unpacked into hidden staging and validated before the installed
//! bundle changes. The frontend can inspect the staged manifest and capability delta, then commit
//! that exact candidate. Dropping it without committing leaves the installed plugins untouched.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use rohditor_plugin::{Capability, Manifest, PluginHost, fingerprint_bundle};

use super::{InstalledPlugin, PluginStatus};
use crate::staging::{self, BundleLayout, Limits, StagedBundle};

/// Plugins may contain nested presets, styles and model packages, unlike flat `.dtmodel` files.
const PLUGIN_LIMITS: Limits = Limits {
    entries: 4096,
    bytes: 4 << 30,
};

/// The installed plugin an update is expected to replace.
#[derive(Debug, Clone)]
pub struct PluginUpdate {
    pub id: String,
    /// `None` for a broken installed bundle; all new capabilities then need review.
    pub manifest: Option<Manifest>,
    /// The installed bundle has a load error and may need an unchecked repair if hashing fails.
    pub broken: bool,
}

impl PluginUpdate {
    #[must_use]
    pub fn new(installed: &InstalledPlugin) -> Self {
        Self {
            id: installed.id.clone(),
            // Only a manifest validated during discovery proves the old capabilities. Reading a
            // broken bundle again here could follow a manifest symlink the registry refused.
            manifest: installed.manifest().cloned(),
            broken: matches!(installed.status(), PluginStatus::LoadError(_)),
        }
    }
}

/// A validated candidate that has not changed the installed plugins yet.
pub struct StagedPlugin {
    bundle: StagedBundle,
    manifest: Manifest,
    update: Option<PluginUpdate>,
    added_capabilities: BTreeSet<Capability>,
    /// Whole-bundle fingerprint when staging began, used to reject a competing update at commit.
    installed_fingerprint: Option<String>,
    /// A protection that could not be provided for this candidate, shown during review.
    warning: Option<String>,
}

impl StagedPlugin {
    /// Stage and validate `source`. `update` requires the candidate id to match the installed id;
    /// without one, an existing destination is rejected rather than overwritten.
    pub fn stage(
        source: &Path,
        plugins_dir: &Path,
        cache_dir: Option<&Path>,
        update: Option<PluginUpdate>,
    ) -> Result<Self, String> {
        Self::stage_with_limits(source, plugins_dir, cache_dir, update, PLUGIN_LIMITS)
    }

    pub(super) fn stage_with_limits(
        source: &Path,
        plugins_dir: &Path,
        cache_dir: Option<&Path>,
        update: Option<PluginUpdate>,
        limits: Limits,
    ) -> Result<Self, String> {
        let mut installed_fingerprint = None;
        let mut warning = None;
        if let Some(current) = &update {
            let target = plugin_target(plugins_dir, &current.id)?;
            check_destination(&target, Some(current))?;
            installed_fingerprint = match fingerprint_bundle(&target) {
                Ok(fingerprint) => Some(fingerprint),
                Err(error) if current.manifest.is_some() && !current.broken => {
                    return Err(error.to_string());
                }
                Err(error) => {
                    // A broken bundle may be unreadable precisely because it is broken. Allow the
                    // user to repair it, but show that review race protection was skipped.
                    warning = Some(format!(
                        "Could not fingerprint the broken plugin: {error}. The update will not check for changes during review."
                    ));
                    tracing::warn!(
                        "could not fingerprint broken plugin '{}': {error}; updating without a change check",
                        current.id
                    );
                    None
                }
            };
        }
        let metadata = fs::symlink_metadata(source)
            .map_err(|error| format!("could not inspect {}: {error}", source.display()))?;
        if metadata.file_type().is_symlink() {
            return Err(format!("{} is a symbolic link", source.display()));
        }
        if !metadata.is_dir() && !metadata.file_type().is_file() {
            return Err(format!(
                "{} is not a regular file or plugin folder",
                source.display()
            ));
        }
        let bundle = if metadata.is_dir() {
            staging::stage_folder(source, plugins_dir, BundleLayout::NestedSingleRoot, limits)?
        } else {
            let name = source
                .file_name()
                .and_then(|name| name.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if name.ends_with(".tar.gz") {
                staging::stage_tar_gz(source, plugins_dir, BundleLayout::NestedSingleRoot, limits)?
            } else if name.ends_with(".zip") {
                staging::stage_zip(source, plugins_dir, BundleLayout::NestedSingleRoot, limits)?
            } else {
                return Err(format!(
                    "{} is not a plugin folder, .zip or .tar.gz archive",
                    source.display()
                ));
            }
        };

        let manifest = Manifest::read(bundle.root()).map_err(|error| error.to_string())?;
        if let Some(update) = &update
            && manifest.id != update.id
        {
            return Err(format!(
                "the candidate id '{}' does not match the installed id '{}'",
                manifest.id, update.id
            ));
        }
        let target = plugin_target(plugins_dir, &manifest.id)?;
        check_destination(&target, update.as_ref())?;
        if !manifest.adjustments.is_empty() {
            // Loading checks compilation, imports, linking and WIT compatibility. It does not run
            // an adjustment; the loaded value is discarded because its bundle path is staging.
            PluginHost::new(cache_dir)
                .map_err(|error| error.to_string())?
                .load(bundle.root())
                .map_err(|error| error.to_string())?;
        }

        let added_capabilities = match update.as_ref().and_then(|update| update.manifest.as_ref()) {
            Some(previous) => manifest
                .capabilities
                .difference(&previous.capabilities)
                .copied()
                .collect(),
            // Installs review every capability. A broken old manifest cannot prove what was
            // accepted, so an update conservatively reviews every new one too.
            None => manifest.capabilities.clone(),
        };
        Ok(Self {
            bundle,
            manifest,
            update,
            added_capabilities,
            installed_fingerprint,
            warning,
        })
    }

    #[must_use]
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    #[must_use]
    pub fn is_update(&self) -> bool {
        self.update.is_some()
    }

    #[must_use]
    pub fn previous_version(&self) -> Option<&str> {
        self.update
            .as_ref()?
            .manifest
            .as_ref()
            .map(|manifest| manifest.version.as_str())
    }

    /// Capabilities added by an update, or all capabilities for an install/broken old bundle.
    #[must_use]
    pub fn added_capabilities(&self) -> &BTreeSet<Capability> {
        &self.added_capabilities
    }

    /// A protection that could not be provided for this candidate, shown during review.
    #[must_use]
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Move the validated bundle into `<plugins_dir>/<id>`. The destination is checked again to
    /// avoid overwriting a conflicting operation that completed while the user was reviewing.
    pub fn commit(self, plugins_dir: &Path) -> Result<Manifest, String> {
        let lock = plugin_lock(plugins_dir, &self.manifest.id);
        let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let target = plugin_target(plugins_dir, &self.manifest.id)?;
        check_destination(&target, self.update.as_ref())?;
        if let Some(expected) = &self.installed_fingerprint {
            let current = fingerprint_bundle(&target).map_err(|error| error.to_string())?;
            if &current != expected {
                return Err(format!(
                    "plugin '{}' changed during review; start the update again",
                    self.manifest.id
                ));
            }
        }
        staging::replace_directory(self.bundle.root(), &target)?;
        Ok(self.manifest)
    }
}

/// Remove an installed or broken plugin by its direct-child folder id.
pub fn remove_plugin(plugins_dir: &Path, id: &str) -> Result<PathBuf, String> {
    remove_plugin_inner(plugins_dir, id, None)
}

/// Remove only if the whole bundle still has the fingerprint shown during review.
pub fn remove_plugin_if_unchanged(
    plugins_dir: &Path,
    id: &str,
    expected_fingerprint: &str,
) -> Result<PathBuf, String> {
    remove_plugin_inner(plugins_dir, id, Some(expected_fingerprint))
}

fn remove_plugin_inner(
    plugins_dir: &Path,
    id: &str,
    expected_fingerprint: Option<&str>,
) -> Result<PathBuf, String> {
    let lock = plugin_lock(plugins_dir, id);
    let _guard = lock.lock().unwrap_or_else(|error| error.into_inner());
    let target = plugin_target(plugins_dir, id)?;
    match fs::symlink_metadata(&target) {
        Ok(_) => {
            if let Some(expected) = expected_fingerprint {
                let current = fingerprint_bundle(&target).map_err(|error| error.to_string())?;
                if current != expected {
                    return Err(format!(
                        "plugin '{id}' changed during review; start the removal again"
                    ));
                }
            }
            Ok(staging::remove_directory(&target)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(format!("no plugin '{id}' is installed"))
        }
        Err(error) => Err(format!("could not inspect {}: {error}", target.display())),
    }
}

fn plugin_lock(plugins_dir: &Path, id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut locks = locks.lock().unwrap_or_else(|error| error.into_inner());
    Arc::clone(
        locks
            .entry(plugin_target(plugins_dir, id).unwrap_or_else(|_| plugins_dir.join(id)))
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

fn check_destination(target: &Path, update: Option<&PluginUpdate>) -> Result<(), String> {
    let existing = fs::symlink_metadata(target);
    match (update, existing) {
        (None, Ok(_)) => Err(format!(
            "plugin '{}' is already installed; use Update",
            target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
        )),
        (Some(update), Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            Err(format!("no plugin '{}' is installed", update.id))
        }
        (Some(update), Ok(_)) => {
            let id = target
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if id == update.id {
                Ok(())
            } else {
                Err(format!(
                    "the candidate id '{id}' does not match the installed id '{}'",
                    update.id
                ))
            }
        }
        (None, Err(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        (_, Err(error)) => Err(format!("could not inspect {}: {error}", target.display())),
    }
}

/// Restrict removal and installation to one direct child, including for broken folder names.
fn plugin_target(plugins_dir: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty()
        || id.starts_with('.')
        || id.contains('/')
        || id.contains('\\')
        || id.contains(':')
        || id.contains('\0')
        || id == "."
        || id == ".."
        || !staging::portable_component(id)
    {
        return Err(format!("unsafe plugin id {id:?}"));
    }
    Ok(plugins_dir.join(id))
}
