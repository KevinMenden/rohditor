//! Read-only model contributions. The plugin registry publishes enabled packs through a
//! shared handle, so mask workers see enable/disable changes without restarting. Archives
//! are extracted transactionally into a content-addressed cache, never into user models.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use rohditor_neural::{ModelManifest, ModelPackage};
use rohditor_plugin::{Manifest, Plugin, PluginBundle, resolve_bundle_path};
use sha2::{Digest, Sha256};

use crate::staging::Scratch;

use super::archive::{self, Limits};
use super::{BrokenModel, InstalledModel, ModelListing, ModelSource, role_of};

/// Attribution retained alongside the model's own manifest and model card.
#[derive(Debug, Clone)]
pub struct PluginModelSource {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest: ModelManifest,
    /// Keeps the exact bundle alive for queued loads, including temporary snapshots without a
    /// cache directory. Attribution equality deliberately does not compare this owner.
    _bundle: PluginBundle,
}

impl PartialEq for PluginModelSource {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.version == other.version
            && self.manifest == other.manifest
    }
}

/// A live, cloneable view of enabled plugins' model contributions.
#[derive(Clone, Default)]
pub struct PluginModels(Arc<RwLock<Vec<RegisteredModels>>>);

impl std::fmt::Debug for PluginModels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginModels").finish_non_exhaustive()
    }
}

pub(crate) struct RegisteredModels {
    /// Live install used only to notice an external removal before the registry reloads.
    pub installed_dir: PathBuf,
    pub runtime: Option<Arc<Plugin>>,
    pub listing: ModelListing,
}

impl PluginModels {
    pub(crate) fn replace(&self, models: Vec<RegisteredModels>) {
        *self.0.write().unwrap_or_else(|error| error.into_inner()) = models;
    }

    /// Append enabled read-only packs to a listing of user-installed models.
    /// Call once per fresh listing; it also restores deterministic id ordering.
    pub fn append_to(&self, listing: &mut ModelListing) {
        let registered = self.0.read().unwrap_or_else(|error| error.into_inner());
        for group in registered.iter() {
            // A removed plugin or one disabled by a Wasm fault supplies no choices, even
            // when its extracted cache or a previously loaded ONNX session still exists.
            if !group
                .installed_dir
                .join(rohditor_plugin::MANIFEST_FILE)
                .is_file()
                || group
                    .runtime
                    .as_ref()
                    .is_some_and(|plugin| plugin.fault().is_some())
            {
                continue;
            }
            listing.models.extend(
                group
                    .listing
                    .models
                    .iter()
                    .filter(|model| model.path.is_dir())
                    .cloned(),
            );
            listing.broken.extend(group.listing.broken.iter().cloned());
        }
        listing.models.sort_by(|a, b| a.id.cmp(&b.id));
        listing.broken.sort_by(|a, b| a.id.cmp(&b.id));
    }
}

/// Load each contribution independently: a broken pack does not disable sibling packs or
/// adjustments. IDs are namespaced by plugin and contribution, not the package's own id.
pub(crate) fn register(
    manifest: &Manifest,
    bundle: PluginBundle,
    cache: Option<&Path>,
) -> ModelListing {
    let directory = bundle.path();
    let mut listing = ModelListing::default();
    for contribution in &manifest.models {
        let id = format!("plugin:{}:{}", manifest.id, contribution.id);
        let result = (|| {
            let bundled = resolve_bundle_path(directory, &contribution.path)?;
            let path = if bundled.is_dir() {
                bundled
            } else if bundled.is_file() && bundled.extension().is_some_and(|ext| ext == "dtmodel") {
                unpack(&bundled, cache)?
            } else {
                return Err("expected a .dtmodel archive or a model package directory".to_owned());
            };
            // Like a user-installed package in a listing, a pack is checked by its manifest and
            // files only: ONNX Runtime loads its weights when a task first uses it, so startup
            // never pays for loading every bundled model.
            let package = safe_package(&path)?;
            Ok(InstalledModel {
                id: id.clone(),
                role: role_of(package.manifest())?,
                path,
                source: ModelSource::Plugin(Box::new(PluginModelSource {
                    id: manifest.id.clone(),
                    name: manifest.name.clone(),
                    version: manifest.version.clone(),
                    manifest: package.manifest().clone(),
                    _bundle: bundle.clone(),
                })),
            })
        })();
        match result {
            Ok(model) => listing.models.push(model),
            Err(reason) => listing.broken.push(BrokenModel {
                id,
                path: directory.join(&contribution.path),
                reason: format!("Plugin {} ({}): {reason}", manifest.name, manifest.id),
                plugin_id: Some(manifest.id.clone()),
            }),
        }
    }
    listing
}

/// The existing package parser validates contracts and filenames; additionally refuse
/// symlinks before the parser or ONNX Runtime can follow one out of a plugin bundle.
fn safe_package(path: &Path) -> Result<ModelPackage, String> {
    resolve_bundle_path(path, "config.json")?;
    let manifest = ModelManifest::read_dtmodel(&path.join("config.json"))
        .map_err(|error| error.to_string())?;
    for file in manifest.task.onnx_files() {
        resolve_bundle_path(path, file)?;
    }
    ModelPackage::open(path).map_err(|error| error.to_string())
}

fn unpack(archive: &Path, cache: Option<&Path>) -> Result<PathBuf, String> {
    let cache = cache
        .ok_or_else(|| "no plugin cache directory is available for .dtmodel archives".to_owned())?
        .join("model-packs");
    let mut file = fs::File::open(archive).map_err(|error| error.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    fs::create_dir_all(&cache).map_err(|error| error.to_string())?;
    let digest = format!("{:x}", hash.finalize());
    let target = cache.join(&digest);
    if target.exists() {
        return resolve_bundle_path(&cache, &digest);
    }
    let staging = Scratch::create(&cache, "plugin-model")?;
    let top = archive::extract(archive, staging.path(), Limits::DEFAULT)?;
    let extracted = staging.path().join(top);
    safe_package(&extracted)?;
    // Another process may have cached the identical archive in the meantime. It is
    // immutable and content-addressed, so retain that copy rather than replacing it.
    if let Err(error) = fs::rename(&extracted, &target)
        && !target.is_dir()
    {
        return Err(format!("could not cache model package: {error}"));
    }
    resolve_bundle_path(&cache, &digest)
}
