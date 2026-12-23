//! The snapshots of a photo: named versions of its edit, stored in its sidecar beside the
//! recipe and never in it.
//!
//! The sidecar's list is the source of truth, so every change reads it, changes one entry and
//! writes it back. The other entries stay the JSON they were: one that cannot be loaded (made
//! by a newer version, say) is reported and kept.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::PhotoId;
use rohditor_edit::EditRecipe;
use serde::{Deserialize, Serialize};
use serde_json::value::{RawValue, to_raw_value};
use thiserror::Error;

use super::{
    SidecarError, check_format, lock_sidecars, parse, read_parts, read_sidecar, sidecar_path,
    unix_time, write_or_remove,
};
use crate::label::{InvalidName, checked_label};

/// Most snapshots of one photo. Each can embed the maps of its raster masks, up to about 11 MB.
pub const MAX_SNAPSHOTS: usize = 20;

/// A named version of a photo's edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    /// Tells it from the photo's other snapshots, also after it is renamed.
    pub id: u64,
    pub name: String,
    /// When its recipe was saved, in seconds since the Unix epoch.
    pub saved_at: u64,
    pub recipe: EditRecipe,
}

/// The snapshots of one photo, oldest first.
#[derive(Debug, Clone, Default)]
pub struct SnapshotList {
    pub snapshots: Vec<Snapshot>,
    /// One line for each that could not be loaded.
    pub warnings: Vec<String>,
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error(transparent)]
    Name(#[from] InvalidName),

    #[error("a photo can have at most {MAX_SNAPSHOTS} snapshots")]
    TooMany,

    #[error("the snapshot does not exist any more")]
    NotFound,

    #[error("the snapshot could not be stored: {0}")]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Sidecar(#[from] SidecarError),
}

/// Only the snapshots of a sidecar.
#[derive(Deserialize)]
struct SnapshotsPart {
    format_version: u32,
    #[serde(default)]
    snapshots: Vec<Box<RawValue>>,
}

/// What can be told of an entry that does not load.
#[derive(Default, Deserialize)]
struct EntryHeader {
    id: Option<u64>,
    name: Option<String>,
}

impl EntryHeader {
    fn of(entry: &RawValue) -> Self {
        serde_json::from_str(entry.get()).unwrap_or_default()
    }
}

/// The snapshots of a photo or virtual copy. One that cannot be loaded is only reported.
pub fn load_snapshots(id: &PhotoId) -> Result<SnapshotList, SidecarError> {
    Ok(list(&read_entries(&sidecar_path(id)?)?))
}

/// Store `recipe` as a new snapshot of a photo or virtual copy.
pub fn add_snapshot(
    id: &PhotoId,
    name: &str,
    recipe: &EditRecipe,
) -> Result<SnapshotList, SnapshotError> {
    let name = checked_label(name)?.to_owned();
    change(id, |entries| {
        if entries.len() >= MAX_SNAPSHOTS {
            return Err(SnapshotError::TooMany);
        }
        Ok(push(entries, name, recipe)?)
    })
}

/// Append `recipe` as a new snapshot, also when there are [`MAX_SNAPSHOTS`] already.
pub(super) fn push(
    entries: &mut Vec<Box<RawValue>>,
    name: String,
    recipe: &EditRecipe,
) -> Result<(), serde_json::Error> {
    let ids = entries.iter().filter_map(|entry| EntryHeader::of(entry).id);
    let snapshot = Snapshot {
        id: next_id(ids, unix_time_ms()),
        name,
        saved_at: unix_time(),
        recipe: recipe.clone(),
    };
    entries.push(to_raw_value(&snapshot)?);
    Ok(())
}

/// An id above those in use and not below the current time, so that the id of a snapshot that was
/// deleted is not given out again.
fn next_id(used: impl Iterator<Item = u64>, now_ms: u64) -> u64 {
    used.max().unwrap_or(0).saturating_add(1).max(now_ms)
}

fn unix_time_ms() -> u64 {
    // A clock before 1970 only leaves the ids that are in use to count from.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

pub fn rename_snapshot(
    id: &PhotoId,
    snapshot_id: u64,
    name: &str,
) -> Result<SnapshotList, SnapshotError> {
    let name = checked_label(name)?.to_owned();
    change_one(id, snapshot_id, |snapshot| snapshot.name = name)
}

/// Store `recipe` in place of the one a snapshot holds. Its name and place stay.
pub fn replace_snapshot(
    id: &PhotoId,
    snapshot_id: u64,
    recipe: &EditRecipe,
) -> Result<SnapshotList, SnapshotError> {
    change_one(id, snapshot_id, |snapshot| {
        snapshot.recipe = recipe.clone();
        snapshot.saved_at = unix_time();
    })
}

/// Remove a snapshot. For an original photo, a sidecar left with nothing is removed; a virtual
/// copy keeps its sidecar file.
pub fn delete_snapshot(id: &PhotoId, snapshot_id: u64) -> Result<SnapshotList, SnapshotError> {
    change(id, |entries| {
        entries.remove(position(entries, snapshot_id)?);
        Ok(())
    })
}

/// The snapshots of a sidecar as stored, not checked; none if it does not exist.
pub(super) fn read_entries(path: &Path) -> Result<Vec<Box<RawValue>>, SidecarError> {
    let Some(bytes) = read_sidecar(path)? else {
        return Ok(Vec::new());
    };
    let part = parse::<SnapshotsPart>(path, &bytes)?;
    check_format(path, part.format_version)?;
    Ok(part.snapshots)
}

/// Change the stored snapshots, keep the rest of the sidecar, and return the new list.
fn change(
    id: &PhotoId,
    change: impl FnOnce(&mut Vec<Box<RawValue>>) -> Result<(), SnapshotError>,
) -> Result<SnapshotList, SnapshotError> {
    let path = sidecar_path(id)?;
    let _writing = lock_sidecars();
    let mut parts = read_parts(&path)?;
    change(&mut parts.snapshots)?;
    let list = list(&parts.snapshots);
    write_or_remove(id, &path, parts)?;
    Ok(list)
}

fn change_one(
    id: &PhotoId,
    snapshot_id: u64,
    edit: impl FnOnce(&mut Snapshot),
) -> Result<SnapshotList, SnapshotError> {
    change(id, |entries| {
        let position = position(entries, snapshot_id)?;
        let mut snapshot: Snapshot = serde_json::from_str(entries[position].get())?;
        edit(&mut snapshot);
        entries[position] = to_raw_value(&snapshot)?;
        Ok(())
    })
}

fn position(entries: &[Box<RawValue>], id: u64) -> Result<usize, SnapshotError> {
    entries
        .iter()
        .position(|entry| EntryHeader::of(entry).id == Some(id))
        .ok_or(SnapshotError::NotFound)
}

fn list(entries: &[Box<RawValue>]) -> SnapshotList {
    let mut list = SnapshotList::default();
    for entry in entries {
        match load(entry) {
            Ok(snapshot) => list.snapshots.push(snapshot),
            Err(reason) => {
                let name = EntryHeader::of(entry).name;
                let name =
                    name.map_or_else(|| "A snapshot".to_owned(), |name| format!("\"{name}\""));
                list.warnings
                    .push(format!("{name} could not be loaded: {reason}"));
            }
        }
    }
    list
}

/// A stored snapshot, its recipe migrated and checked like the photo's own.
fn load(entry: &RawValue) -> Result<Snapshot, String> {
    let snapshot: Snapshot =
        serde_json::from_str(entry.get()).map_err(|error| error.to_string())?;
    let valid = snapshot.recipe.validate();
    valid.map_err(|error| error.to_string())?;
    Ok(snapshot)
}

#[cfg(test)]
// Tests unwrap freely; a failure panics with a useful backtrace anyway.
#[allow(clippy::unwrap_used)]
mod tests {
    use std::fs;

    use crate::marks::MarksChange;

    use super::super::{
        load_marks, load_photo_metadata, load_recipe, save_recipe, update_marks,
        update_photo_metadata,
    };
    use super::*;

    fn exposed(exposure_ev: f32) -> EditRecipe {
        let mut recipe = EditRecipe::default();
        recipe.light.exposure_ev = exposure_ev;
        recipe
    }

    fn names(list: &SnapshotList) -> Vec<&str> {
        let snapshots = list.snapshots.iter();
        snapshots.map(|snapshot| snapshot.name.as_str()).collect()
    }

    /// Puts `entry` first into the snapshots of a sidecar that has some.
    fn insert_entry(path: &Path, entry: &str) {
        let text = fs::read_to_string(path).unwrap();
        let start = "\"snapshots\": [";
        assert!(text.contains(start), "{text}");
        fs::write(path, text.replacen(start, &format!("{start}{entry},"), 1)).unwrap();
    }

    #[test]
    fn snapshots_are_added_renamed_replaced_and_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        assert!(load_snapshots(&source).unwrap().snapshots.is_empty());

        add_snapshot(&source, " Before the crop ", &exposed(0.37)).unwrap();
        let list = add_snapshot(&source, "Dark", &exposed(-1.0)).unwrap();
        assert_eq!(names(&list), ["Before the crop", "Dark"]);
        let [first, second] = [&list.snapshots[0], &list.snapshots[1]];
        assert_ne!(first.id, second.id);
        assert!(first.saved_at > 0);
        assert_eq!(first.recipe, exposed(0.37));

        rename_snapshot(&source, first.id, "Bright").unwrap();
        replace_snapshot(&source, second.id, &exposed(-2.0)).unwrap();
        let list = load_snapshots(&source).unwrap();
        assert_eq!(names(&list), ["Bright", "Dark"]);
        assert_eq!(list.snapshots[0].recipe, exposed(0.37));
        assert_eq!(list.snapshots[1].recipe, exposed(-2.0));

        let left = delete_snapshot(&source, first.id).unwrap();
        assert_eq!(left.snapshots, list.snapshots[1..]);
        assert!(matches!(
            delete_snapshot(&source, first.id),
            Err(SnapshotError::NotFound)
        ));
    }

    #[test]
    fn a_sidecar_with_only_snapshots_stays_until_the_last_is_deleted() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        let path = sidecar_path(&source).unwrap();
        let id = add_snapshot(&source, "Only", &exposed(1.0))
            .unwrap()
            .snapshots[0]
            .id;
        update_marks(&source, |marks| marks.with(MarksChange::Rating(0))).unwrap();
        assert!(path.exists());
        assert_eq!(load_recipe(&source).unwrap(), None);
        delete_snapshot(&source, id).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn every_other_write_keeps_the_snapshots_and_they_keep_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        let made = add_snapshot(&source, "First", &exposed(1.0)).unwrap();

        save_recipe(&source, &exposed(0.5)).unwrap();
        assert_eq!(load_snapshots(&source).unwrap().snapshots, made.snapshots);
        update_marks(&source, |marks| marks.with(MarksChange::Rating(4))).unwrap();
        assert_eq!(load_snapshots(&source).unwrap().snapshots, made.snapshots);
        update_photo_metadata(&source, |mut metadata| {
            metadata.title = "Dawn".to_owned();
            metadata
        })
        .unwrap();
        assert_eq!(load_snapshots(&source).unwrap().snapshots, made.snapshots);

        add_snapshot(&source, "Second", &exposed(2.0)).unwrap();
        assert_eq!(load_recipe(&source).unwrap(), Some(exposed(0.5)));
        assert_eq!(load_marks(&source).unwrap().rating, 4);
        assert_eq!(load_photo_metadata(&source).unwrap().title, "Dawn");
    }

    #[test]
    fn an_old_recipe_in_a_snapshot_is_migrated() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        fs::write(
            sidecar_path(&source).unwrap(),
            br#"{"format_version":1,"snapshots":[{"id":7,"name":"Old","saved_at":1,"recipe":{"schema_version":24,"light":{"exposure_ev":0.5},"color":{},"geometry":{}}}]}"#,
        )
        .unwrap();
        let list = load_snapshots(&source).unwrap();
        assert!(list.warnings.is_empty(), "{:?}", list.warnings);
        assert_eq!(list.snapshots[0].id, 7);
        assert_eq!(list.snapshots[0].recipe.light.exposure_ev, 0.5);
        let list = add_snapshot(&source, "New", &exposed(1.0)).unwrap();
        assert!(list.snapshots[1].id > 7);
    }

    #[test]
    fn the_id_of_a_deleted_snapshot_is_not_used_again() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        let deleted = add_snapshot(&source, "First", &exposed(1.0))
            .unwrap()
            .snapshots[0]
            .id;
        delete_snapshot(&source, deleted).unwrap();
        // Ids have the resolution of a millisecond.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let list = add_snapshot(&source, "Second", &exposed(1.0)).unwrap();
        assert!(list.snapshots[0].id > deleted);
    }

    #[test]
    fn ids_follow_the_clock_and_stay_unique() {
        assert_eq!(next_id([].into_iter(), 1000), 1000);
        assert_eq!(next_id([3, 1].into_iter(), 1000), 1000);
        assert_eq!(next_id([1000].into_iter(), 1000), 1001, "the same moment");
        assert_eq!(next_id([5000].into_iter(), 1000), 5001, "a clock set back");
    }

    #[test]
    fn a_broken_snapshot_is_reported_and_no_write_drops_it() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        let path = sidecar_path(&source).unwrap();
        save_recipe(&source, &exposed(0.5)).unwrap();
        let good = add_snapshot(&source, "Good", &exposed(1.0))
            .unwrap()
            .snapshots[0]
            .id;
        // One from a later version, one with a value out of range, and no snapshot at all.
        let later = r#"{"id":9,"name":"Later","saved_at":1,"recipe":{"schema_version":9999}}"#;
        let mut invalid = serde_json::to_value(exposed(0.0)).unwrap();
        invalid["light"]["exposure_ev"] = 1.0e6.into();
        let invalid = format!(r#"{{"id":10,"name":"Wild","saved_at":1,"recipe":{invalid}}}"#);
        for entry in [later, &invalid, "42"] {
            insert_entry(&path, entry);
        }

        assert_eq!(load_recipe(&source).unwrap(), Some(exposed(0.5)));
        let list = load_snapshots(&source).unwrap();
        assert_eq!(names(&list), ["Good"]);
        assert_eq!(list.warnings.len(), 3, "{:?}", list.warnings);
        assert!(list.warnings.iter().any(|line| line.contains("\"Later\"")));

        save_recipe(&source, &exposed(0.75)).unwrap();
        update_marks(&source, |marks| marks.with(MarksChange::Rating(2))).unwrap();
        rename_snapshot(&source, good, "Better").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        for entry in [later, &invalid, "42"] {
            assert!(text.contains(entry), "{entry} is gone from {text}");
        }
    }

    #[test]
    fn a_photo_has_a_bounded_number_of_named_snapshots() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        assert!(matches!(
            add_snapshot(&source, "  ", &exposed(1.0)),
            Err(SnapshotError::Name(_))
        ));
        for index in 0..MAX_SNAPSHOTS {
            // The same name twice is fine: the id tells them apart.
            add_snapshot(&source, &format!("Take {}", index / 2), &exposed(1.0)).unwrap();
        }
        assert!(matches!(
            add_snapshot(&source, "One more", &exposed(1.0)),
            Err(SnapshotError::TooMany)
        ));
    }

    #[test]
    fn a_change_never_replaces_an_unreadable_sidecar() {
        let folder = tempfile::tempdir().unwrap();
        let source = PhotoId::original(folder.path().join("photo.ARW"));
        let path = sidecar_path(&source).unwrap();
        fs::write(&path, b"not json").unwrap();
        assert!(load_snapshots(&source).is_err());
        assert!(add_snapshot(&source, "First", &exposed(1.0)).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"not json");
    }
}
