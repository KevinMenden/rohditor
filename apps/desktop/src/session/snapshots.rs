//! The snapshots of the open photo.

use gpui::{Context, EventEmitter, SharedString};
use rohditor_edit::EditRecipe;
use rohditor_engine::open_document::{OpenDocument, file_name};
use rohditor_engine::persistence::{SnapshotChange, SnapshotResult};
use rohditor_sidecar::{MAX_SNAPSHOTS, SnapshotError, checked_label};

use super::{Session, SidecarSaved};

/// A snapshot as it is listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub id: u64,
    pub name: SharedString,
    /// In seconds since the Unix epoch.
    pub saved_at: u64,
    /// The photo's edit is what the snapshot holds.
    pub current: bool,
}

/// A change to a photo's snapshots could not be written, with what to tell the user. The photo
/// may be closed by then.
pub struct SnapshotChangeFailed(pub String);

impl EventEmitter<SnapshotChangeFailed> for Session {}

impl Session {
    pub fn snapshots(&self) -> Vec<SnapshotEntry> {
        let Some(document) = self.document.as_ref() else {
            return Vec::new();
        };
        let current = document.current_snapshots();
        let snapshots = document.snapshots().iter();
        snapshots
            .map(|snapshot| SnapshotEntry {
                id: snapshot.id,
                name: snapshot.name.clone().into(),
                saved_at: snapshot.saved_at,
                current: current.contains(&snapshot.id),
            })
            .collect()
    }

    pub fn apply_snapshot(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(document) = self.document.as_mut()
            && document.apply_snapshot(id, &mut self.tool)
        {
            self.queue_preview();
        }
        self.tick(cx);
    }

    /// Whether a change to the photo's snapshots is still on its way to disk.
    pub fn changing_snapshots(&self) -> bool {
        self.document
            .as_ref()
            .is_some_and(|document| self.saves.changing_snapshots(&document.photo_id()))
    }

    /// Save the photo's current edit as a new snapshot. As with the other changes, the list
    /// follows when it is on disk, and [`SnapshotChangeFailed`] tells if that failed.
    pub fn create_snapshot(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let name = checked_name(name)?;
        if self
            .document
            .as_ref()
            .is_some_and(|document| document.snapshots().len() >= MAX_SNAPSHOTS)
        {
            return Err(SnapshotError::TooMany.to_string());
        }
        let add = |recipe| SnapshotChange::Add { name, recipe };
        self.change_snapshots(|document| add(current_recipe(document)), cx)
    }

    pub fn rename_snapshot(
        &mut self,
        id: u64,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let name = checked_name(name)?;
        self.change_snapshots(|_| SnapshotChange::Rename { id, name }, cx)
    }

    /// Store the photo's current edit in the snapshot.
    pub fn update_snapshot(&mut self, id: u64, cx: &mut Context<Self>) -> Result<(), String> {
        let update = |recipe| SnapshotChange::Update { id, recipe };
        self.change_snapshots(|document| update(current_recipe(document)), cx)
    }

    pub fn delete_snapshot(&mut self, id: u64, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_snapshots(|_| SnapshotChange::Delete { id }, cx)
    }

    fn change_snapshots(
        &mut self,
        change: impl FnOnce(&OpenDocument) -> SnapshotChange,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(document) = self.document.as_ref() else {
            return Err("There is no open photo".to_owned());
        };
        self.saves
            .change_snapshots(document.photo_id(), change(document))?;
        cx.notify();
        Ok(())
    }

    /// Show the snapshot changes that the worker finished, also when their photo was closed and
    /// opened again since.
    pub(super) fn process_snapshot_results(&mut self, cx: &mut Context<Self>) {
        for SnapshotResult { photo, result } in self.saves.snapshot_results() {
            match result {
                Ok(list) => {
                    if let Some(document) = self.document.as_mut()
                        && document.photo_id() == photo
                    {
                        document.set_snapshots(list);
                    }
                    cx.emit(SidecarSaved(photo));
                }
                Err(error) => {
                    let name = file_name(photo.path());
                    cx.emit(SnapshotChangeFailed(format!(
                        "Could not change the snapshots of {name}: {error}"
                    )));
                }
            }
        }
    }
}

fn checked_name(name: &str) -> Result<String, String> {
    let name = checked_label(name).map_err(|error| error.to_string())?;
    Ok(name.to_owned())
}

fn current_recipe(document: &OpenDocument) -> Box<EditRecipe> {
    Box::new(document.edits.recipe().clone())
}
