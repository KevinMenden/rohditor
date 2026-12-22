//! The snapshots of the open photo.

use gpui::{Context, SharedString};
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::persistence::SnapshotError;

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

impl Session {
    pub fn snapshots(&self) -> Vec<SnapshotEntry> {
        let Some(document) = self.document.as_ref() else {
            return Vec::new();
        };
        let recipe = document.edits.recipe();
        let snapshots = document.snapshots().iter();
        snapshots
            .map(|snapshot| SnapshotEntry {
                id: snapshot.id,
                name: snapshot.name.clone().into(),
                saved_at: snapshot.saved_at,
                current: snapshot.recipe == *recipe,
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

    /// Save the photo's current edit as a new snapshot.
    pub fn create_snapshot(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_snapshots(|document| document.create_snapshot(name), cx)
    }

    pub fn rename_snapshot(
        &mut self,
        id: u64,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.change_snapshots(|document| document.rename_snapshot(id, name), cx)
    }

    /// Store the photo's current edit in the snapshot.
    pub fn update_snapshot(&mut self, id: u64, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_snapshots(|document| document.update_snapshot(id), cx)
    }

    pub fn delete_snapshot(&mut self, id: u64, cx: &mut Context<Self>) -> Result<(), String> {
        self.change_snapshots(|document| document.delete_snapshot(id), cx)
    }

    fn change_snapshots(
        &mut self,
        change: impl FnOnce(&mut OpenDocument) -> Result<(), SnapshotError>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(document) = self.document.as_mut() else {
            return Err("There is no open photo".to_owned());
        };
        change(document).map_err(|error| error.to_string())?;
        cx.emit(SidecarSaved(document.path.clone()));
        cx.notify();
        Ok(())
    }
}
