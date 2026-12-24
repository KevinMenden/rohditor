//! The sidecar format: reading, writing and changing one part of a file.
//!
//! Recipes live beside their source file and remain separate from the RAW
//! bytes. The core recipe owns schema migration and validation; this module
//! only owns the sidecar format and atomic replacement.
//!
//! The sidecar also holds the photo's [`PhotoMarks`] (rating, color label and pick flag) and
//! its [`PhotoMetadata`] (title, caption, keywords, creator and copyright, in
//! `photo_metadata`) and its [`Snapshot`]s (named versions of the edit, in `snapshots`).
//! Each part may be absent: a photo that was only rated has no recipe yet. A photo with no
//! marks of its own shows those of the XMP sidecar beside it (Lightroom, Capture One,
//! darktable) until its marks are first changed here; from then on the sidecar's marks win,
//! even when they are empty (`xmp_imported`).
//! Each writer replaces only its own part and keeps the others, under one lock,
//! so a recipe saved in the background and a rating never undo each other.
//! A sidecar that a newer version wrote is only read (`version`), and one that cannot be read is
//! kept as a copy before an edit is saved over it (`unreadable`).

mod changed_edit;
mod conflicts;
mod merge;
mod photo_metadata;
mod snapshots;
mod unreadable;
mod version;
mod virtual_copies;
mod whole;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rohditor_edit::{EditError, EditRecipe};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use thiserror::Error;
use tracing::warn;

use crate::PhotoId;
use crate::marks::PhotoMarks;
use crate::photo_metadata::PhotoMetadata;
use crate::storage;
pub use changed_edit::{CHANGED_EDIT_NAME, SavedRecipe, save_recipe_over};
pub use conflicts::{delete_conflict_copies, list_conflict_copies, use_conflict_copy};
pub use merge::{MergedSidecar, merge_sidecars};
pub use photo_metadata::{load_photo_metadata, update_photo_metadata};
pub use snapshots::{
    MAX_SNAPSHOTS, Snapshot, SnapshotError, SnapshotList, add_snapshot, delete_snapshot,
    load_snapshots, rename_snapshot, replace_snapshot,
};
pub use unreadable::UNREADABLE_SUFFIX;
pub use virtual_copies::{create_copy, delete_copy, list_copies};
pub use whole::{EMPTY_SIDECAR, is_removed_when_cleared, is_sidecar, replace_sidecar};

/// Raise it with every new field, so that versions without the field leave the file alone.
const PROJECT_FORMAT_VERSION: u32 = 1;

/// Held while a sidecar is read and replaced, so that two writers in this
/// process never interleave and drop each other's part.
static SIDECAR_WRITES: Mutex<()> = Mutex::new(());

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectFile {
    format_version: u32,
    /// When the file was last written, in seconds since the Unix epoch. Sidecars from before
    /// this field have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modified: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recipe: Option<EditRecipe>,
    #[serde(default, skip_serializing_if = "PhotoMarks::is_unmarked")]
    marks: PhotoMarks,
    /// Set when the marks were first taken over from an XMP sidecar, so clearing them here
    /// does not bring the XMP file's back.
    #[serde(default, skip_serializing_if = "is_false")]
    xmp_imported: bool,
    #[serde(default, skip_serializing_if = "PhotoMetadata::is_empty")]
    metadata: PhotoMetadata,
    /// Kept as the JSON that was read, so every write carries over also those that this
    /// version cannot load, and only `snapshots` builds their recipes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    snapshots: Vec<Box<RawValue>>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // the signature serde's skip_serializing_if wants
fn is_false(value: &bool) -> bool {
    !*value
}

/// Only the library data of a sidecar, which skips building its recipe and its snapshots: the
/// catalog reads the marks of every photo of a folder.
#[derive(Debug, Deserialize)]
struct LibraryPart {
    format_version: u32,
    #[serde(default)]
    marks: PhotoMarks,
    #[serde(default)]
    xmp_imported: bool,
    #[serde(default)]
    metadata: PhotoMetadata,
}

/// What the library shows of a photo and lets the user change there.
#[derive(Debug, Clone, Default)]
struct LibraryData {
    marks: PhotoMarks,
    xmp_imported: bool,
    metadata: PhotoMetadata,
}

impl LibraryData {
    fn is_empty(&self) -> bool {
        self.marks.is_unmarked() && !self.xmp_imported && self.metadata.is_empty()
    }
}

/// A sidecar taken apart, to change one part and write them all back.
#[derive(Debug, Clone, Default)]
struct SidecarParts {
    recipe: Option<EditRecipe>,
    library: LibraryData,
    snapshots: Vec<Box<RawValue>>,
}

impl SidecarParts {
    /// Whether there is nothing to keep a sidecar for.
    fn is_empty(&self) -> bool {
        self.recipe.is_none() && self.library.is_empty() && self.snapshots.is_empty()
    }

    /// The JSON of a sidecar with these parts, written now.
    fn into_json(self, path: &Path) -> Result<Vec<u8>, SidecarError> {
        let project = ProjectFile {
            format_version: PROJECT_FORMAT_VERSION,
            modified: Some(unix_time()),
            recipe: self.recipe,
            marks: self.library.marks,
            xmp_imported: self.library.xmp_imported,
            metadata: self.library.metadata,
            snapshots: self.snapshots,
        };
        serde_json::to_vec_pretty(&project).map_err(|source| SidecarError::Serialize {
            path: path.to_owned(),
            source,
        })
    }
}

/// The edit a sidecar holds, and whether it may be changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SavedEdit {
    /// `None` for a photo without a saved edit.
    pub recipe: Option<EditRecipe>,
    /// When the sidecar was last written, in seconds since the Unix epoch, if it says so.
    pub modified: Option<u64>,
    /// A newer version wrote the sidecar. The recipe then has only the settings this version
    /// knows, and every change to the sidecar is refused.
    pub read_only: bool,
}

#[derive(Debug, Error)]
pub enum SidecarError {
    #[error("could not derive a sidecar path for source {raw_file}")]
    InvalidSourcePath { raw_file: PathBuf },

    #[error("could not read recipe sidecar {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not parse recipe sidecar {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("recipe sidecar {path} uses unsupported format version {actual}; expected {expected}")]
    UnsupportedFormat {
        path: PathBuf,
        actual: u32,
        expected: u32,
    },

    #[error("sidecar {path} was made by a newer Rohditor, so it is not changed")]
    NewerVersion { path: PathBuf },

    #[error("sidecar {path} holds no recipe")]
    NoRecipe { path: PathBuf },

    #[error("sidecar {path} holds a rating above five stars")]
    InvalidMarks { path: PathBuf },

    #[error("recipe in sidecar {path} is invalid: {source}")]
    InvalidRecipe {
        path: PathBuf,
        #[source]
        source: EditError,
    },

    #[error("could not serialize recipe sidecar {path}: {source}")]
    Serialize {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("could not write recipe sidecar {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error(
        "could not keep a copy of the unreadable sidecar {path}, so it is not replaced: {source}"
    )]
    KeepUnreadable {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("could not update XMP sidecar {path}: {message}")]
    Xmp { path: PathBuf, message: String },

    #[error("cannot delete {id} as a virtual copy because it is the original photo")]
    NotAVirtualCopy { id: PhotoId },
}

impl SidecarError {
    /// Whether loading an edit failed because of what the sidecar holds. Saving an edit then
    /// replaces the file and keeps a copy of it, whose name ends in [`UNREADABLE_SUFFIX`].
    #[must_use]
    pub const fn is_unreadable_edit(&self) -> bool {
        matches!(
            self,
            Self::Parse { .. } | Self::UnsupportedFormat { .. } | Self::InvalidRecipe { .. }
        )
    }
}

/// Return the recipe sidecar path for one photo or **Virtual copy**.
pub fn sidecar_path(id: &PhotoId) -> Result<PathBuf, SidecarError> {
    id.sidecar_path()
        .ok_or_else(|| SidecarError::InvalidSourcePath {
            raw_file: id.path().to_owned(),
        })
}

/// Load the saved edit of a photo or virtual copy to show it. One that a newer version wrote is
/// read-only and has only what this version understands.
pub fn load_edit(id: &PhotoId) -> Result<SavedEdit, SidecarError> {
    let path = sidecar_path(id)?;
    let Some(bytes) = read_sidecar(&path)? else {
        return Ok(SavedEdit::default());
    };
    if version::is_newer(&bytes) {
        return Ok(version::understood_edit(&bytes));
    }
    let project = parse_valid_project(&path, &bytes)?;
    Ok(SavedEdit {
        recipe: project.recipe,
        modified: project.modified,
        read_only: false,
    })
}

/// Load the saved recipe for a photo or virtual copy, if its sidecar exists and holds one.
/// Fails for a sidecar that a newer version wrote, whose edit is not known exactly;
/// [`load_edit`] shows what is.
pub fn load_recipe(id: &PhotoId) -> Result<Option<EditRecipe>, SidecarError> {
    let path = sidecar_path(id)?;
    let project = read_project(&path)?;
    project
        .and_then(|project| project.recipe)
        .map_or(Ok(None), |recipe| {
            validate_recipe(&path, &recipe)?;
            Ok(Some(recipe))
        })
}

/// Load and validate the recipe stored in one sidecar-format file, wherever it
/// lives. A sidecar copied elsewhere can be applied to other photos this way.
pub fn load_recipe_file(path: &Path) -> Result<EditRecipe, SidecarError> {
    let project = read_project(path)?.ok_or_else(|| SidecarError::Read {
        path: path.to_owned(),
        source: io::ErrorKind::NotFound.into(),
    })?;
    let recipe = project.recipe.ok_or_else(|| SidecarError::NoRecipe {
        path: path.to_owned(),
    })?;
    validate_recipe(path, &recipe)?;
    Ok(recipe)
}

/// Persist the current recipe without touching the source RAW file or the
/// photo's marks, metadata and snapshots. It replaces the saved recipe whatever that is;
/// [`save_recipe_over`] keeps one that somebody else saved meanwhile. Both keep a copy of a
/// sidecar that cannot be read, and fail if they cannot.
pub fn save_recipe(id: &PhotoId, recipe: &EditRecipe) -> Result<PathBuf, SidecarError> {
    let path = sidecar_path(id)?;
    validate_recipe(&path, recipe)?;
    let _writing = lock_sidecars();
    recipe_to_replace(&path)?;
    replace_recipe(&path, recipe, None)?;
    Ok(path)
}

/// The recipe that a save is about to replace, if there is one. A sidecar that cannot be read is
/// first kept as a copy, and one that a newer version wrote is refused. The caller holds the lock.
fn recipe_to_replace(path: &Path) -> Result<Option<EditRecipe>, SidecarError> {
    let Some(bytes) = read_sidecar(path)? else {
        return Ok(None);
    };
    version::refuse_newer(path, &bytes)?;
    match parse_valid_project(path, &bytes) {
        Ok(project) => Ok(project.recipe),
        Err(error) => {
            let kept = unreadable::keep_copy(path, &bytes)?;
            warn!(%error, kept = %kept.display(), "replacing a sidecar that could not be read");
            Ok(None)
        }
    }
}

/// Write `recipe` into the sidecar at `path`, and `replaced` as a snapshot of it. The caller
/// validated the recipe, holds the lock and called [`recipe_to_replace`].
fn replace_recipe(
    path: &Path,
    recipe: &EditRecipe,
    replaced: Option<&EditRecipe>,
) -> Result<(), SidecarError> {
    // The other parts are carried over as they are, even marks this version would
    // reject. Those that cannot be read are then only in the copy of the sidecar.
    let library = read_library_data(path).unwrap_or_else(|error| {
        warn!(%error, "replacing a sidecar whose rating and metadata could not be read");
        LibraryData::default()
    });
    let mut snapshots = snapshots::read_entries(path).unwrap_or_else(|error| {
        warn!(%error, "replacing a sidecar whose snapshots could not be read");
        Vec::new()
    });
    if let Some(replaced) = replaced {
        snapshots::push(&mut snapshots, CHANGED_EDIT_NAME.to_owned(), replaced).map_err(
            |source| SidecarError::Serialize {
                path: path.to_owned(),
                source,
            },
        )?;
    }
    let parts = SidecarParts {
        recipe: Some(recipe.clone()),
        library,
        snapshots,
    };
    write_project(path, parts)
}

/// The rating, color label and pick flag of a photo or virtual copy: those of its sidecar, or,
/// for an original photo with no marks of its own, those of the XMP sidecar beside it.
/// Unmarked when it has neither. Virtual copies never read XMP sidecars.
pub fn load_marks(id: &PhotoId) -> Result<PhotoMarks, SidecarError> {
    let path = sidecar_path(id)?;
    let stored = read_library_data(&path)?;
    check_marks(&path, stored.marks)?;
    Ok(effective_marks(id, &stored).marks)
}

/// Change the rating, color label or pick flag of a photo or virtual copy and return the new
/// marks. The rest of the sidecar is kept. For an original photo, a sidecar left with nothing is
/// removed; a virtual copy keeps its sidecar file.
pub fn update_marks(
    id: &PhotoId,
    change: impl FnOnce(PhotoMarks) -> PhotoMarks,
) -> Result<PhotoMarks, SidecarError> {
    let path = sidecar_path(id)?;
    let _writing = lock_sidecars();
    let parts = read_parts(&path)?;
    // The change applies to the marks the photo shows, which may be the XMP file's. Keep the
    // fact that they came from there, so that clearing them here is not undone.
    let shown = effective_marks(id, &parts.library);
    let marks = change(shown.marks);
    check_marks(&path, marks)?;
    let library = LibraryData {
        marks,
        xmp_imported: shown.xmp_imported,
        ..parts.library
    };
    write_or_remove(id, &path, SidecarParts { library, ..parts })?;
    Ok(marks)
}

/// The parts of a sidecar, to change one of them and write all back. Unlike a recipe save, a
/// change to another part never replaces a sidecar it cannot read. Like a recipe save, it is
/// refused for one that a newer version wrote.
fn read_parts(path: &Path) -> Result<SidecarParts, SidecarError> {
    Ok(read_project(path)?
        .map(|project| SidecarParts {
            recipe: project.recipe,
            library: LibraryData {
                marks: project.marks,
                xmp_imported: project.xmp_imported,
                metadata: project.metadata,
            },
            snapshots: project.snapshots,
        })
        .unwrap_or_default())
}

/// Write a sidecar, or remove it when there is nothing to keep in it.
///
/// Virtual copies always keep their sidecar file because its existence defines
/// the copy.
fn write_or_remove(id: &PhotoId, path: &Path, parts: SidecarParts) -> Result<(), SidecarError> {
    if !parts.is_empty() || id.is_copy() {
        return write_project(path, parts);
    }
    match fs::remove_file(path) {
        Err(source) if source.kind() != io::ErrorKind::NotFound => Err(SidecarError::Write {
            path: path.to_owned(),
            source,
        }),
        _ => Ok(()),
    }
}

/// The marks a photo shows.
#[derive(Debug, Clone, Copy)]
struct ShownMarks {
    marks: PhotoMarks,
    /// Whether they were first taken over from an XMP sidecar.
    xmp_imported: bool,
}

/// The marks a sidecar's photo shows: its own, or the XMP sidecar's while it is an original photo
/// with none. Virtual copies never read XMP sidecars.
fn effective_marks(id: &PhotoId, stored: &LibraryData) -> ShownMarks {
    let own = ShownMarks {
        marks: stored.marks,
        xmp_imported: stored.xmp_imported,
    };
    if id.is_copy() || stored.xmp_imported || !stored.marks.is_unmarked() {
        return own;
    }
    match crate::xmp::read_beside(id.path()) {
        Some((_, found)) if !found.marks.is_unmarked() => ShownMarks {
            marks: found.marks,
            xmp_imported: true,
        },
        _ => own,
    }
}

pub(crate) fn lock_sidecars() -> std::sync::MutexGuard<'static, ()> {
    // The lock guards no data, so a writer that panicked left nothing broken.
    SIDECAR_WRITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The library data of a sidecar as stored, not checked.
fn read_library_data(path: &Path) -> Result<LibraryData, SidecarError> {
    let Some(bytes) = read_sidecar(path)? else {
        return Ok(LibraryData::default());
    };
    let part = parse::<LibraryPart>(path, &bytes)?;
    check_format(path, part.format_version)?;
    Ok(LibraryData {
        marks: part.marks,
        xmp_imported: part.xmp_imported,
        metadata: part.metadata,
    })
}

/// Read and parse a sidecar-format file; `None` if it does not exist. Fails for one that a newer
/// version wrote. Neither the recipe, the marks nor the snapshots are validated here.
fn read_project(path: &Path) -> Result<Option<ProjectFile>, SidecarError> {
    let Some(bytes) = read_sidecar(path)? else {
        return Ok(None);
    };
    version::refuse_newer(path, &bytes)?;
    parse_project(path, &bytes).map(Some)
}

fn parse_project(path: &Path, bytes: &[u8]) -> Result<ProjectFile, SidecarError> {
    let project = parse::<ProjectFile>(path, bytes)?;
    check_format(path, project.format_version)?;
    // The marks are not checked: a bad rating must not keep the recipe from
    // loading. Whoever uses the marks checks them.
    Ok(project)
}

/// Like [`parse_project`], but the recipe has to be valid too.
fn parse_valid_project(path: &Path, bytes: &[u8]) -> Result<ProjectFile, SidecarError> {
    let project = parse_project(path, bytes)?;
    if let Some(recipe) = &project.recipe {
        validate_recipe(path, recipe)?;
    }
    Ok(project)
}

/// The bytes of a sidecar; `None` if it does not exist.
fn read_sidecar(path: &Path) -> Result<Option<Vec<u8>>, SidecarError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SidecarError::Read {
            path: path.to_owned(),
            source,
        }),
    }
}

fn parse<'a, T: Deserialize<'a>>(path: &Path, bytes: &'a [u8]) -> Result<T, SidecarError> {
    serde_json::from_slice(bytes).map_err(|source| SidecarError::Parse {
        path: path.to_owned(),
        source,
    })
}

/// Reject a format version that never existed. A newer one passes, because its marks, metadata and
/// snapshots are shown as far as they are understood; changes check for it on their own.
fn check_format(path: &Path, actual: u32) -> Result<(), SidecarError> {
    if actual >= PROJECT_FORMAT_VERSION {
        return Ok(());
    }
    Err(SidecarError::UnsupportedFormat {
        path: path.to_owned(),
        actual,
        expected: PROJECT_FORMAT_VERSION,
    })
}

fn check_marks(path: &Path, marks: PhotoMarks) -> Result<(), SidecarError> {
    if marks.is_valid() {
        return Ok(());
    }
    Err(SidecarError::InvalidMarks {
        path: path.to_owned(),
    })
}

fn validate_recipe(path: &Path, recipe: &EditRecipe) -> Result<(), SidecarError> {
    recipe
        .validate()
        .map_err(|source| SidecarError::InvalidRecipe {
            path: path.to_owned(),
            source,
        })
}

fn write_project(path: &Path, parts: SidecarParts) -> Result<(), SidecarError> {
    let bytes = parts.into_json(path)?;
    storage::write_transactionally(path, &bytes).map_err(|source| SidecarError::Write {
        path: path.to_owned(),
        source,
    })
}

/// Now, in seconds since the Unix epoch.
fn unix_time() -> u64 {
    // A clock before 1970 is not worth failing for.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::marks::{ColorLabel, MarksChange, PickFlag};

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("rohditor-sidecar-{}-{id}", std::process::id()));
            fs::create_dir(&path).expect("create sidecar test directory");
            Self(path)
        }

        fn source(&self) -> PathBuf {
            self.0.join("photo.ARW")
        }

        fn id(&self) -> PhotoId {
            PhotoId::original(self.source())
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// The text of a sidecar without the line that says when it was written.
    fn without_modified(sidecar: &[u8]) -> String {
        let text = std::str::from_utf8(sidecar).expect("a text file");
        let (before, rest) = text.split_once("\"modified\": ").expect("a time");
        let (_, after) = rest.split_once(',').expect("more fields");
        format!("{before}{after}")
    }

    #[test]
    fn every_write_says_when_and_older_sidecars_load_without() {
        let directory = TestDirectory::new();
        let source = directory.id();
        assert_eq!(
            load_edit(&source).expect("no sidecar"),
            SavedEdit::default()
        );
        let path = sidecar_path(&source).expect("sidecar path");
        fs::write(&path, br#"{"format_version":1,"marks":{"rating":2}}"#).expect("write");
        assert_eq!(load_edit(&source).expect("load").modified, None);

        let start = unix_time();
        save_recipe(&source, &EditRecipe::default()).expect("save");
        let saved = load_edit(&source).expect("load");
        assert!(saved.modified >= Some(start));
        assert!(!saved.read_only);
        assert_eq!(saved.recipe, Some(EditRecipe::default()));

        let text = fs::read_to_string(&path).expect("read");
        let long_ago = text.replace(&format!("{}", saved.modified.expect("a time")), "5");
        fs::write(&path, long_ago).expect("write");
        assert_eq!(load_edit(&source).expect("load").modified, Some(5));
        update_marks(&source, |marks| marks.with(MarksChange::Rating(4))).expect("rate");
        assert!(load_edit(&source).expect("load").modified >= Some(start));
    }

    #[test]
    fn sidecar_path_keeps_the_source_name_and_adds_a_known_suffix() {
        let path = sidecar_path(&PhotoId::original("/photos/holiday.ARW")).expect("sidecar path");
        assert_eq!(path, PathBuf::from("/photos/holiday.ARW.rohdit"));
        let copy =
            sidecar_path(&PhotoId::virtual_copy("/photos/holiday.ARW", 2)).expect("copy path");
        assert_eq!(copy, PathBuf::from("/photos/holiday.ARW.copy-2.rohdit"));
        assert!(sidecar_path(&PhotoId::original("/")).is_err());
    }

    #[test]
    fn recipes_round_trip_with_an_application_format_version() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let mut expected = EditRecipe::default();
        expected.light.exposure_ev = 1.25;
        expected.color.saturation = 1.2;
        expected.capture_sharpening = rohditor_edit::CaptureSharpening {
            enabled: true,
            amount: 0.7,
            radius: 0.8,
            noise_protection: 0.3,
        };

        let path = save_recipe(&source, &expected).expect("save recipe");
        let text = fs::read_to_string(&path).expect("read sidecar");
        assert!(text.contains("\"format_version\": 1"));
        assert_eq!(load_recipe(&source).expect("load recipe"), Some(expected));
    }

    #[test]
    fn plugin_adjustments_round_trip_verbatim_whatever_is_installed() {
        use rohditor_edit::{PluginEdit, PluginParamValue};

        let directory = TestDirectory::new();
        let source = directory.id();
        let edit = |instance_id: &str, plugin_id: &str, version: &str| PluginEdit {
            instance_id: instance_id.to_owned(),
            plugin_id: plugin_id.to_owned(),
            contribution: "mixer".to_owned(),
            plugin_version: version.to_owned(),
            enabled: true,
            params: [
                ("red".to_owned(), PluginParamValue::Number(0.37)),
                ("mode".to_owned(), PluginParamValue::Choice(3)),
                ("invert".to_owned(), PluginParamValue::Toggle(true)),
            ]
            .into(),
        };
        // Neither plugin is installed anywhere, and the order is not alphabetical.
        let mut off = edit("z-second", "nowhere.plugin", "0.0.1-beta");
        off.enabled = false;
        let expected = EditRecipe {
            plugins: vec![edit("b-first", "bw.mixer", "9.9.9"), off],
            ..EditRecipe::default()
        };

        let path = save_recipe(&source, &expected).expect("save recipe");
        let first = fs::read(&path).expect("read sidecar");
        let loaded = load_recipe(&source)
            .expect("load recipe")
            .expect("a recipe");
        assert_eq!(loaded, expected);
        save_recipe(&source, &loaded).expect("save again");
        let again = fs::read(&path).expect("read sidecar");
        assert_eq!(without_modified(&again), without_modified(&first));
    }

    #[test]
    fn a_sidecar_from_before_plugins_opens_with_none() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let path = sidecar_path(&source).expect("sidecar path");
        fs::write(
            &path,
            br#"{"format_version":1,"recipe":{"schema_version":24,"light":{"exposure_ev":0.5},"color":{},"geometry":{}}}"#,
        )
        .expect("write an old sidecar");
        let recipe = load_recipe(&source)
            .expect("load recipe")
            .expect("a recipe");
        assert!(recipe.plugins.is_empty());
        assert_eq!(recipe.light.exposure_ev, 0.5);
    }

    #[test]
    fn absent_sidecars_are_distinct_from_load_errors() {
        let directory = TestDirectory::new();
        assert_eq!(load_recipe(&directory.id()).expect("missing sidecar"), None);
    }

    #[test]
    fn a_recipe_file_loads_from_any_path_and_must_exist() {
        let directory = TestDirectory::new();
        let mut expected = EditRecipe::default();
        expected.light.exposure_ev = -0.5;
        let saved = save_recipe(&directory.id(), &expected).expect("save recipe");
        let copy = directory.0.join("shared-look.rohdit");
        fs::copy(&saved, &copy).expect("copy sidecar");

        assert_eq!(load_recipe_file(&copy).expect("load copy"), expected);
        assert!(matches!(
            load_recipe_file(&directory.0.join("absent.rohdit")),
            Err(SidecarError::Read { .. })
        ));
    }

    #[test]
    fn malformed_and_unknown_sidecars_are_reported() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let path = sidecar_path(&source).expect("sidecar path");

        fs::write(&path, b"not json").expect("write malformed sidecar");
        assert!(matches!(
            load_recipe(&source),
            Err(SidecarError::Parse { .. })
        ));

        fs::write(
            &path,
            br#"{"format_version":0,"recipe":{"schema_version":10,"light":{},"color":{},"geometry":{}}}"#,
        )
        .expect("write a sidecar of no known format");
        assert!(matches!(
            load_recipe(&source),
            Err(SidecarError::UnsupportedFormat { .. })
        ));
    }

    #[test]
    fn marks_and_the_recipe_keep_each_other() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let path = sidecar_path(&source).expect("sidecar path");
        let three_red = PhotoMarks {
            rating: 3,
            label: Some(ColorLabel::Red),
            flag: PickFlag::Picked,
        };
        assert_eq!(
            load_marks(&source).expect("no sidecar"),
            PhotoMarks::default()
        );

        // A rated photo has no recipe yet.
        let marks = update_marks(&source, |_| three_red).expect("rate");
        assert_eq!(marks, three_red);
        assert_eq!(load_recipe(&source).expect("load recipe"), None);
        assert!(matches!(
            load_recipe_file(&path),
            Err(SidecarError::NoRecipe { .. })
        ));

        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.75;
        save_recipe(&source, &recipe).expect("save recipe");
        assert_eq!(load_marks(&source).expect("load marks"), three_red);

        let cleared = update_marks(&source, |marks| marks.with(MarksChange::Rating(0)))
            .expect("clear the rating");
        assert_eq!(cleared.label, Some(ColorLabel::Red));
        assert_eq!(cleared.flag, PickFlag::Picked);
        let rejected = update_marks(&source, |marks| {
            marks.with(MarksChange::Flag(PickFlag::Rejected))
        })
        .expect("reject");
        assert_eq!((rejected.rating, rejected.flag), (0, PickFlag::Rejected));
        assert_eq!(load_marks(&source).expect("load marks"), rejected);
        assert_eq!(load_recipe(&source).expect("load recipe"), Some(recipe));
    }

    #[test]
    fn a_sidecar_left_with_nothing_is_removed() {
        let directory = TestDirectory::new();
        let source = directory.id();
        update_marks(&source, |marks| marks.with(MarksChange::Rating(2))).expect("rate");
        assert!(sidecar_path(&source).expect("sidecar path").exists());
        update_marks(&source, |marks| marks.with(MarksChange::Rating(0))).expect("unrate");
        assert!(!sidecar_path(&source).expect("sidecar path").exists());
        // A flag alone keeps a sidecar too.
        let flag = |flag| move |marks: PhotoMarks| marks.with(MarksChange::Flag(flag));
        update_marks(&source, flag(PickFlag::Rejected)).expect("reject");
        assert!(sidecar_path(&source).expect("sidecar path").exists());
        update_marks(&source, flag(PickFlag::Unflagged)).expect("unflag");
        assert!(!sidecar_path(&source).expect("sidecar path").exists());
        // Clearing an unmarked photo writes nothing either.
        update_marks(&source, |marks| marks).expect("nothing to do");
        assert!(!sidecar_path(&source).expect("sidecar path").exists());
    }

    #[test]
    fn marks_never_replace_an_unreadable_sidecar_and_are_checked() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let path = sidecar_path(&source).expect("sidecar path");
        fs::write(&path, b"not json").expect("write malformed sidecar");
        assert!(matches!(
            update_marks(&source, |marks| marks.with(MarksChange::Rating(4))),
            Err(SidecarError::Parse { .. })
        ));
        assert_eq!(fs::read(&path).expect("still there"), b"not json");

        fs::write(&path, br#"{"format_version":1,"marks":{"rating":6}}"#)
            .expect("write a sidecar with too many stars");
        assert!(matches!(
            load_marks(&source),
            Err(SidecarError::InvalidMarks { .. })
        ));
    }

    #[test]
    fn a_bad_rating_neither_blocks_the_recipe_nor_is_dropped_by_a_save() {
        let directory = TestDirectory::new();
        let source = directory.id();
        let path = sidecar_path(&source).expect("sidecar path");
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = 0.5;
        save_recipe(&source, &recipe).expect("save recipe");
        let text = fs::read_to_string(&path).expect("read sidecar");
        let text = text.replacen('{', r#"{"marks":{"rating":6},"#, 1);
        fs::write(&path, text).expect("give the sidecar too many stars");

        assert_eq!(
            load_recipe(&source).expect("load recipe"),
            Some(recipe.clone())
        );
        assert_eq!(load_recipe_file(&path).expect("load recipe file"), recipe);
        save_recipe(&source, &recipe).expect("save again");
        assert!(
            fs::read_to_string(&path)
                .expect("read sidecar")
                .contains("\"rating\": 6")
        );
        assert!(matches!(
            update_marks(&source, |marks| marks.with(MarksChange::Label(None))),
            Err(SidecarError::InvalidMarks { .. })
        ));
    }
}
