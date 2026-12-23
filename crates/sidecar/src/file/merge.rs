//! The **Sidecar merge**: combining two versions of a whole sidecar that were edited on two
//! devices, using the version both started from.
//!
//! Every part merges against the base: what only one side changed comes from that side. Where both
//! changed the same thing differently, the side that was written later is preferred. For the marks
//! that is all (the last writer wins); for the recipe, the photo metadata and a snapshot it is a
//! conflict, and the other side's whole file is returned to be kept as a conflict copy.

use std::path::Path;

use rohditor_edit::{EditRecipe, MergeSide, merge_recipes};
use serde_json::Value;
use serde_json::value::{RawValue, to_raw_value};

use super::{ProjectFile, parse_project, version};
use crate::marks::PhotoMarks;
use crate::photo_metadata::PhotoMetadata;

/// The result of [`merge_sidecars`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedSidecar {
    /// The merged sidecar file. Exactly the remote file when the local one adds nothing to it.
    pub bytes: Vec<u8>,
    /// The file of the side that lost a conflict, if there was one. Some of its edits are only
    /// here, so the caller must keep it.
    pub losing: Option<Vec<u8>>,
}

/// Merge two versions of one photo's sidecar. `base` is the version both started from, `None` if
/// there was none.
///
/// A side that cannot be merged, because it is damaged or a newer version wrote it, makes the whole
/// file a conflict. A newer version's file wins that one, because this version cannot carry its
/// contents over, and a damaged one loses it.
#[must_use]
pub fn merge_sidecars(base: Option<&[u8]>, local: &[u8], remote: &[u8]) -> MergedSidecar {
    // On a tie the remote side wins, which other devices may have already.
    let prefer = if precedence(local) > precedence(remote) {
        MergeSide::Local
    } else {
        MergeSide::Remote
    };
    let (preferred, other) = match prefer {
        MergeSide::Local => (local, remote),
        MergeSide::Remote => (remote, local),
    };
    merge_parts(base, local, remote, prefer).unwrap_or_else(|| MergedSidecar {
        bytes: preferred.to_vec(),
        losing: (preferred != other).then(|| other.to_vec()),
    })
}

/// Orders the two sides of a conflict: a damaged file, then a readable one, then one that a newer
/// version wrote, and by the time they were written.
fn precedence(bytes: &[u8]) -> (u8, Option<u64>) {
    if version::is_newer(bytes) {
        return (2, version::understood_edit(bytes).modified);
    }
    readable(bytes).map_or((0, None), |project| (1, project.modified))
}

fn readable(bytes: &[u8]) -> Option<ProjectFile> {
    if version::is_newer(bytes) {
        return None;
    }
    parse_project(Path::new(""), bytes).ok()
}

/// Merge part by part; `None` if one of the sides cannot be read completely.
fn merge_parts(
    base: Option<&[u8]>,
    local: &[u8],
    remote: &[u8],
    prefer: MergeSide,
) -> Option<MergedSidecar> {
    let (local_file, remote_file) = (readable(local)?, readable(remote)?);
    // Without a base, what differs between the sides counts as added by both.
    let base = base.and_then(readable).unwrap_or_else(empty);
    let (preferred, other, other_bytes) = match prefer {
        MergeSide::Local => (&local_file, &remote_file, remote),
        MergeSide::Remote => (&remote_file, &local_file, local),
    };

    let mut conflict = false;
    let merged = ProjectFile {
        format_version: preferred.format_version,
        // Not the time of the merge: a later edit elsewhere should still win over both sides.
        modified: preferred.modified.max(other.modified),
        recipe: merge_recipe(&base, preferred, other, &mut conflict),
        marks: merge_marks(base.marks, preferred.marks, other.marks),
        xmp_imported: preferred.xmp_imported || other.xmp_imported,
        metadata: merge_metadata(
            &base.metadata,
            &preferred.metadata,
            &other.metadata,
            &mut conflict,
        ),
        snapshots: merge_snapshots(
            &base.snapshots,
            &preferred.snapshots,
            &other.snapshots,
            &mut conflict,
        )?,
    };
    let bytes = if same_contents(&merged, &remote_file) {
        remote.to_vec()
    } else {
        serde_json::to_vec_pretty(&merged).ok()?
    };
    Some(MergedSidecar {
        bytes,
        losing: conflict.then(|| other_bytes.to_vec()),
    })
}

fn empty() -> ProjectFile {
    ProjectFile {
        format_version: super::PROJECT_FORMAT_VERSION,
        modified: None,
        recipe: None,
        marks: PhotoMarks::default(),
        xmp_imported: false,
        metadata: PhotoMetadata::default(),
        snapshots: Vec::new(),
    }
}

/// Whether two sidecars differ at most in when they were written.
fn same_contents(a: &ProjectFile, b: &ProjectFile) -> bool {
    a.recipe == b.recipe
        && a.marks == b.marks
        && a.xmp_imported == b.xmp_imported
        && a.metadata == b.metadata
        && a.snapshots.len() == b.snapshots.len()
        && (a.snapshots.iter().zip(&b.snapshots)).all(|(a, b)| a.get() == b.get())
}

/// The value of the side that changed it, or the preferred one, with `conflict` set, if both
/// changed it differently.
fn pick<T: PartialEq + Clone>(base: &T, preferred: &T, other: &T, conflict: &mut bool) -> T {
    if preferred == base {
        return other.clone();
    }
    *conflict |= other != base && other != preferred;
    preferred.clone()
}

fn merge_recipe(
    base: &ProjectFile,
    preferred: &ProjectFile,
    other: &ProjectFile,
    conflict: &mut bool,
) -> Option<EditRecipe> {
    let (base, preferred, other) = (&base.recipe, &preferred.recipe, &other.recipe);
    // The preferred side goes in as the local one; the merge treats both alike.
    if let (Some(base), Some(preferred), Some(other)) = (base, preferred, other)
        && let Ok(merged) = merge_recipes(base, preferred, other, MergeSide::Local)
    {
        *conflict |= !merged.conflicts.is_empty();
        return Some(merged.recipe);
    }
    // Without a base recipe there is no telling which settings a side changed: what an unedited
    // photo starts with depends on its camera. So two first edits are one conflict.
    pick(base, preferred, other, conflict)
}

/// The last writer wins, for each of the marks on its own.
fn merge_marks(base: PhotoMarks, preferred: PhotoMarks, other: PhotoMarks) -> PhotoMarks {
    let ignored = &mut false;
    PhotoMarks {
        rating: pick(&base.rating, &preferred.rating, &other.rating, ignored),
        label: pick(&base.label, &preferred.label, &other.label, ignored),
        flag: pick(&base.flag, &preferred.flag, &other.flag, ignored),
    }
}

fn merge_metadata(
    base: &PhotoMetadata,
    preferred: &PhotoMetadata,
    other: &PhotoMetadata,
    conflict: &mut bool,
) -> PhotoMetadata {
    macro_rules! merge_field {
        ($field:ident) => {
            pick(&base.$field, &preferred.$field, &other.$field, conflict)
        };
    }
    PhotoMetadata {
        title: merge_field!(title),
        caption: merge_field!(caption),
        keywords: merge_field!(keywords),
        creator: merge_field!(creator),
        copyright: merge_field!(copyright),
    }
}

/// A stored snapshot: its text, which is written back as it was, and its value to compare.
#[derive(Clone)]
struct Entry {
    text: Box<RawValue>,
    value: Value,
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl Entry {
    fn read(text: &RawValue) -> Option<Self> {
        Some(Self {
            text: text.to_owned(),
            value: serde_json::from_str(text.get()).ok()?,
        })
    }

    fn id(&self) -> Option<u64> {
        self.value["id"].as_u64()
    }

    /// The same snapshot under another id. Only for one that has an id.
    fn with_id(&self, id: u64) -> Option<Self> {
        self.id()?;
        let mut value = self.value.clone();
        value["id"] = id.into();
        let text = to_raw_value(&value).ok()?;
        Some(Self { text, value })
    }
}

/// Merge the snapshots by id. One that a side added stays, under a new id if the other side gave
/// its id to another one, and one that a side changed stays although the other deleted it. `None`
/// if an entry is not JSON, which a parsed sidecar rules out.
///
/// The result can have more than [`super::MAX_SNAPSHOTS`]; that only keeps new ones from being
/// added.
fn merge_snapshots(
    base: &[Box<RawValue>],
    preferred: &[Box<RawValue>],
    other: &[Box<RawValue>],
    conflict: &mut bool,
) -> Option<Vec<Box<RawValue>>> {
    let read = |entries: &[Box<RawValue>]| -> Option<Vec<Entry>> {
        entries.iter().map(|entry| Entry::read(entry)).collect()
    };
    let (base, preferred, other) = (read(base)?, read(preferred)?, read(other)?);

    let mut merged = Vec::new();
    for ours in &preferred {
        match (matching(&base, ours), matching(&other, ours)) {
            // The other side deleted it, and this one did not touch it.
            (Some(before), None) if before == ours => {}
            (Some(before), Some(theirs)) => merged.push(pick(before, ours, theirs, conflict)),
            _ => merged.push(ours.clone()),
        }
    }
    let all_ids = [&base, &preferred, &other].into_iter().flatten();
    let mut last_id = all_ids.filter_map(Entry::id).max().unwrap_or(0);
    for theirs in &other {
        match (matching(&base, theirs), matching(&preferred, theirs)) {
            // Both sides gave this id to a new snapshot, so they are two different ones, unless
            // an earlier merge of the same files has added it already.
            (None, Some(ours)) if ours != theirs => {
                let id = theirs.id()?;
                if !(preferred.iter()).any(|ours| ours.with_id(id).as_ref() == Some(theirs)) {
                    last_id = last_id.checked_add(1)?;
                    merged.push(theirs.with_id(last_id)?);
                }
            }
            (_, Some(_)) => {}
            // The preferred side deleted it, and this one did not touch it.
            (Some(before), None) if before == theirs => {}
            (_, None) => merged.push(theirs.clone()),
        }
    }
    Some(merged.into_iter().map(|entry| entry.text).collect())
}

/// The entry of `entries` that is another version of `entry`: the one with its id, or the same one
/// if it has none.
fn matching<'a>(entries: &'a [Entry], entry: &Entry) -> Option<&'a Entry> {
    entries.iter().find(|candidate| match entry.id() {
        Some(id) => candidate.id() == Some(id),
        None => *candidate == entry,
    })
}

#[cfg(test)]
mod tests;
