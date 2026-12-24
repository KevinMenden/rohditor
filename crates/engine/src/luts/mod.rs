//! Installed LUTs: `.cube` files in the `luts` folder of an app-supplied directory.
//!
//! A recipe refers to its LUT by the hash of the file's contents, so a file can be renamed in the
//! folder, and the same file imported on another computer is the same LUT. A LUT is shown by its
//! file name. Opening the store only hashes the files; a table is parsed when a recipe needs it.
//!
//! [`LutLibrary`] shares one store between the parts of an application.

mod library;

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rohditor_core::LutSet;
use rohditor_edit::{EditRecipe, LUT_AMOUNT_RANGE, LutLook};
use rohditor_lut::{CubeLut, content_hash, read_cube_file, shared_lut_path};
use tracing::warn;

pub use library::LutLibrary;

const DIRECTORY: &str = "luts";
const EXTENSION: &str = "cube";
const MAX_INSTALLED_LUTS: usize = 256;

/// One file of the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledLut {
    /// The file name without its extension.
    pub name: String,
    /// SHA-256 of the file, in lowercase hexadecimal.
    pub content_hash: String,
    pub path: PathBuf,
}

impl InstalledLut {
    /// The recipe entry that applies this LUT at full strength.
    #[must_use]
    pub fn look(&self) -> LutLook {
        LutLook {
            name: self.name.clone(),
            content_hash: self.content_hash.clone(),
            amount: LUT_AMOUNT_RANGE.neutral,
        }
    }
}

/// Why a photo is rendered without the LUT of its recipe. The recipe keeps the LUT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LutWarning {
    /// No installed file has the contents the recipe asks for.
    Missing { name: String },
    /// The file is there but cannot be used.
    Unreadable { name: String, reason: String },
}

impl fmt::Display for LutWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { name } => write!(
                f,
                "The LUT \"{name}\" is not installed; it is kept in the edit but not applied."
            ),
            Self::Unreadable { name, reason } => write!(
                f,
                "The LUT \"{name}\" could not be read ({reason}); it is kept in the edit but not \
                 applied."
            ),
        }
    }
}

/// The installed LUTs. See the module documentation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LutStore {
    /// `None` when the application has no configuration directory; nothing is then installed.
    directory: Option<PathBuf>,
    /// Sorted by name, each content once.
    luts: Vec<InstalledLut>,
    /// One line per file that was skipped.
    warnings: Vec<String>,
}

impl LutStore {
    /// Find the LUTs in the `luts` folder of `config_directory`. This reads every file, so call
    /// it off the interface thread.
    #[must_use]
    pub fn open(config_directory: Option<&Path>) -> Self {
        let mut store = Self {
            directory: config_directory.map(|directory| directory.join(DIRECTORY)),
            ..Self::default()
        };
        let Some(directory) = &store.directory else {
            return store;
        };
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return store,
            Err(error) => {
                store.warn(format!("The LUT folder could not be read: {error}"));
                return store;
            }
        };
        let mut paths = cube_files(entries);
        paths.sort();
        if paths.len() > MAX_INSTALLED_LUTS {
            store.warn(format!(
                "Only the first {MAX_INSTALLED_LUTS} of {} LUTs are used",
                paths.len()
            ));
            paths.truncate(MAX_INSTALLED_LUTS);
        }
        for path in paths {
            match read_limited(&path) {
                Ok(bytes) => store.add(path, content_hash(&bytes)),
                Err(reason) => store.warn(format!("Skipped LUT {}: {reason}", path.display())),
            }
        }
        store
    }

    /// The installed LUTs by name.
    #[must_use]
    pub fn luts(&self) -> &[InstalledLut] {
        &self.luts
    }

    /// What went wrong while finding the files, one line each.
    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Where imported files go.
    #[must_use]
    pub fn directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }

    /// Check a `.cube` file and copy it into the store, under its own name or a numbered one when
    /// that is taken. A file whose contents are installed already is not copied again.
    ///
    /// # Errors
    ///
    /// Returns the reason, for the user, when the file is no usable LUT or cannot be copied.
    pub fn import(&mut self, path: &Path) -> Result<InstalledLut, String> {
        let failed = |reason: String| format!("Could not import {}: {reason}", path.display());
        let bytes = read_limited(path).map_err(failed)?;
        CubeLut::parse(&bytes).map_err(|error| failed(error.to_string()))?;
        let content_hash = content_hash(&bytes);
        if let Some(installed) = self.find(&content_hash) {
            if read_limited(&installed.path).is_ok_and(|kept| kept == bytes) {
                return Ok(installed.clone());
            }
            // Its file was changed or deleted since the store was opened.
            self.luts.retain(|lut| lut.content_hash != content_hash);
        }
        let directory = (self.directory.as_deref())
            .ok_or_else(|| failed("there is no configuration directory to keep it in".into()))?;
        if self.luts.len() >= MAX_INSTALLED_LUTS {
            return Err(failed(format!(
                "at most {MAX_INSTALLED_LUTS} LUTs can be installed"
            )));
        }
        let destination = self.free_path(directory, &lut_name(path));
        rohditor_sidecar::write_transactionally(&destination, &bytes)
            .map_err(|error| failed(error.to_string()))?;
        self.add(destination, content_hash.clone());
        (self.find(&content_hash).cloned())
            .ok_or_else(|| failed("it could not be found after copying".into()))
    }

    /// Delete the installed LUT with these contents, with every copy of it in the folder. Recipes
    /// that use it keep it.
    ///
    /// # Errors
    ///
    /// Returns the reason, for the user, when a file cannot be deleted. The LUT then stays
    /// installed.
    pub fn remove(&mut self, content_hash: &str) -> Result<(), String> {
        let (Some(installed), Some(directory)) = (self.find(content_hash), &self.directory) else {
            return Ok(());
        };
        let failed = |error: io::Error| format!("Could not remove {}: {error}", installed.name);
        // By contents, so that a file which was replaced since is left alone.
        for path in cube_files(fs::read_dir(directory).map_err(failed)?) {
            if read_limited(&path)
                .is_ok_and(|bytes| rohditor_lut::content_hash(&bytes) == content_hash)
            {
                fs::remove_file(&path).map_err(failed)?;
            }
        }
        self.luts.retain(|lut| lut.content_hash != content_hash);
        Ok(())
    }

    /// The LUTs to render `recipe` with, and why its LUT is not among them if so. A LUT with the
    /// amount 0 is not needed, so it is neither loaded nor missed.
    #[must_use]
    pub fn load_for(&self, recipe: &EditRecipe) -> (LutSet, Option<LutWarning>) {
        let Some(look) = recipe.lut.as_ref().filter(|look| look.is_active()) else {
            return (LutSet::default(), None);
        };
        let name = look.name.clone();
        let Some(installed) = self.find(&look.content_hash) else {
            return (LutSet::default(), Some(LutWarning::Missing { name }));
        };
        match load(installed) {
            Ok(lut) => {
                let set = LutSet::default().with_lut(look.content_hash.clone(), Arc::new(lut));
                (set, None)
            }
            Err(reason) => (
                LutSet::default(),
                Some(LutWarning::Unreadable { name, reason }),
            ),
        }
    }

    /// Copy the LUT of `look` into `folder` for the phone app, unless it is there already. One that
    /// is not installed here is left out.
    ///
    /// # Errors
    ///
    /// Returns the reason, for the user, when the file cannot be read or copied.
    pub fn share(&self, look: &LutLook, folder: &Path) -> Result<(), String> {
        let hash = &look.content_hash;
        let destination = shared_lut_path(folder, hash);
        let is_intact = |bytes: &Vec<u8>| content_hash(bytes) == *hash;
        if read_limited(&destination).as_ref().is_ok_and(is_intact) {
            return Ok(());
        }
        let Some(installed) = self.find(hash) else {
            return Ok(());
        };
        let bytes = read_installed(installed)?;
        rohditor_sidecar::write_transactionally(&destination, &bytes)
            .map_err(|error| error.to_string())
    }

    /// The installed LUT with these contents.
    #[must_use]
    pub fn find(&self, content_hash: &str) -> Option<&InstalledLut> {
        (self.luts.iter()).find(|lut| lut.content_hash == content_hash)
    }

    fn add(&mut self, path: PathBuf, content_hash: String) {
        if self.find(&content_hash).is_some() {
            return;
        }
        self.luts.push(InstalledLut {
            name: lut_name(&path),
            content_hash,
            path,
        });
        self.luts
            .sort_by_cached_key(|lut| (lut.name.to_lowercase(), lut.path.clone()));
    }

    /// `name.cube` in `directory`, or `name-2.cube` and so on when that exists or a LUT of that
    /// name is installed. Names that differ only in case count as the same: they are looked up
    /// that way, and are one file on some systems.
    fn free_path(&self, directory: &Path, name: &str) -> PathBuf {
        let taken = |name: &str| {
            let name = name.to_lowercase();
            self.luts.iter().any(|lut| lut.name.to_lowercase() == name)
        };
        std::iter::once(name.to_owned())
            .chain((2..).map(|number| format!("{name}-{number}")))
            .filter(|name| !taken(name))
            .map(|name| directory.join(format!("{name}.{EXTENSION}")))
            .find(|path| !path.exists())
            .expect("the numbers do not run out")
    }

    fn warn(&mut self, warning: String) {
        warn!(message = %warning, "LUT store warning");
        self.warnings.push(warning);
    }
}

/// Read and parse an installed file, which may have changed since the store was opened.
fn load(installed: &InstalledLut) -> Result<CubeLut, String> {
    CubeLut::parse(&read_installed(installed)?).map_err(|error| error.to_string())
}

fn read_installed(installed: &InstalledLut) -> Result<Vec<u8>, String> {
    let bytes = read_limited(&installed.path)?;
    if content_hash(&bytes) != installed.content_hash {
        return Err("the file has changed".to_owned());
    }
    Ok(bytes)
}

/// The contents of `path`, or why they cannot be used, for the user.
fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    read_cube_file(path).map_err(|error| error.to_string())
}

/// The `.cube` files among the entries of a folder.
fn cube_files(entries: fs::ReadDir) -> Vec<PathBuf> {
    let is_cube = |path: &PathBuf| {
        path.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(is_cube)
        .collect()
}

fn lut_name(path: &Path) -> String {
    let stem = path.file_stem().unwrap_or(path.as_os_str());
    stem.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A valid file whose colors are all `value`.
    fn cube(value: &str) -> String {
        format!("LUT_3D_SIZE 2\n{}", format!("{value} 0 0\n").repeat(8))
    }

    fn write(directory: &Path, name: &str, contents: &str) -> PathBuf {
        let path = directory.join(name);
        fs::write(&path, contents).expect("write fixture");
        path
    }

    fn names(store: &LutStore) -> Vec<&str> {
        store.luts().iter().map(|lut| lut.name.as_str()).collect()
    }

    fn recipe(lut: LutLook) -> EditRecipe {
        EditRecipe {
            lut: Some(lut),
            ..EditRecipe::default()
        }
    }

    #[test]
    fn an_imported_lut_is_found_by_its_contents_after_a_rename() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut store = LutStore::open(Some(config.path()));
        let installed = store
            .import(&write(downloads.path(), "Warm Film.CUBE", &cube("0.5")))
            .expect("import");
        assert_eq!(installed.name, "Warm Film");
        assert_eq!(installed.path, config.path().join("luts/Warm Film.cube"));
        let recipe = recipe(installed.look());
        recipe.validate().expect("valid entry");

        fs::rename(&installed.path, config.path().join("luts/Renamed.cube")).unwrap();
        let reopened = LutStore::open(Some(config.path()));
        assert_eq!(names(&reopened), ["Renamed"]);
        let (luts, warning) = reopened.load_for(&recipe);
        assert_eq!(warning, None);
        let (lut, amount) = luts.active(&recipe).expect("loaded");
        assert_eq!((lut.sample([0.0; 3])[0], amount), (0.5, 1.0));
    }

    #[test]
    fn importing_never_replaces_a_file_and_the_same_contents_are_installed_once() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut store = LutStore::open(Some(config.path()));
        let file = write(downloads.path(), "Film.cube", &cube("0.1"));
        let first = store.import(&file).unwrap();
        assert_eq!(store.import(&file).unwrap(), first);
        write(downloads.path(), "Film.cube", &cube("0.2"));
        assert_eq!(store.import(&file).unwrap().name, "Film-2");
        assert_eq!(names(&store), ["Film", "Film-2"]);
        assert_eq!(fs::read_to_string(&first.path).unwrap(), cube("0.1"));
        // Also not a name that differs only in case, which could not be told apart.
        let other = write(downloads.path(), "film.cube", &cube("0.3"));
        assert_eq!(store.import(&other).unwrap().name, "film-3");
    }

    #[test]
    fn removing_a_lut_deletes_its_copies_but_not_a_file_that_was_replaced() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut store = LutStore::open(Some(config.path()));
        let mut import = |name: &str, value: &str| {
            let file = write(downloads.path(), name, &cube(value));
            store.import(&file).unwrap()
        };
        let (film, kept) = (import("Film.cube", "0.1"), import("Kept.cube", "0.2"));
        let replaced = import("Replaced.cube", "0.3");
        fs::copy(&film.path, config.path().join("luts/Copy.cube")).unwrap();
        fs::write(&replaced.path, cube("0.4")).unwrap();

        store.remove(&film.content_hash).expect("removed");
        store.remove(&replaced.content_hash).expect("removed");
        assert_eq!(store.luts(), [kept]);
        // An installed LUT that is gone already is nothing to complain about.
        store.remove(&film.content_hash).expect("nothing to do");
        let reopened = LutStore::open(Some(config.path()));
        assert_eq!(names(&reopened), ["Kept", "Replaced"]);
    }

    #[test]
    fn a_refused_file_says_why_and_is_not_copied() {
        let (config, downloads) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let mut store = LutStore::open(Some(config.path()));
        let file = write(
            downloads.path(),
            "curve.cube",
            "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n",
        );
        let error = store.import(&file).unwrap_err();
        assert!(
            error.contains("curve.cube") && error.contains("1D"),
            "{error}"
        );
        assert!(store.import(&downloads.path().join("none.cube")).is_err());
        assert!(!config.path().join("luts").exists());

        let mut nowhere = LutStore::open(None);
        let file = write(downloads.path(), "ok.cube", &cube("0"));
        assert!(nowhere.import(&file).is_err());
    }

    #[test]
    fn a_lut_that_cannot_be_applied_is_reported_unless_its_amount_is_zero() {
        let config = tempfile::tempdir().unwrap();
        let mut store = LutStore::open(Some(config.path()));
        let look = LutLook {
            name: "Gone".to_owned(),
            content_hash: "0".repeat(64),
            amount: 0.5,
        };
        let (luts, warning) = store.load_for(&recipe(look.clone()));
        assert!(luts.active(&recipe(look.clone())).is_none());
        let warning = warning.expect("missing");
        assert_eq!(
            warning,
            LutWarning::Missing {
                name: "Gone".into()
            }
        );
        assert!(warning.to_string().contains("\"Gone\" is not installed"));
        let unused = LutLook {
            amount: 0.0,
            ..look
        };
        assert_eq!(store.load_for(&recipe(unused)).1, None);
        assert_eq!(store.load_for(&EditRecipe::default()).1, None);

        // Replaced or damaged after the store was opened.
        let file = write(config.path(), "Film.cube", &cube("0.3"));
        let installed = store.import(&file).unwrap();
        fs::write(&installed.path, cube("0.4")).unwrap();
        let (_, warning) = store.load_for(&recipe(installed.look()));
        assert!(matches!(warning, Some(LutWarning::Unreadable { .. })));
    }
}
