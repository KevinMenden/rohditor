//! What the panels that show the library's photos as thumbnails share: the filmstrip and the
//! gallery.

mod badge;
mod cell;
mod header;

use std::path::PathBuf;

use rohditor_sidecar::PhotoId;

pub use badge::marks_row;
pub use cell::{DraggedPhoto, thumbnail_cell};
pub use header::{empty_message, filters_and_sort, summary};

use crate::session::Session;

/// What the thumbnails show of the session: the open photo, which stands out, and the photos
/// being worked on, which get a spinner.
#[derive(Default)]
pub struct PhotoActivity {
    open: Option<PhotoId>,
    /// Whether the open photo is being worked on (opened, rendered, exported or masked).
    open_busy: bool,
    /// The photo the batch export is at.
    exporting: Option<PathBuf>,
}

impl PhotoActivity {
    /// Follow the session. Returns whether anything changed.
    pub fn follow(&mut self, session: &Session) -> bool {
        let open = session.document().map(|document| document.photo_id());
        let busy = session.busy();
        let exporting = session.batch().and_then(|batch| batch.current.as_ref());
        if self.open == open && self.open_busy == busy && self.exporting.as_ref() == exporting {
            return false;
        }
        self.open = open;
        self.open_busy = busy;
        self.exporting = exporting.cloned();
        true
    }

    pub fn open(&self) -> Option<&PhotoId> {
        self.open.as_ref()
    }

    /// Whether `photo` is being opened, rendered or exported.
    fn working_on(&self, photo: &PhotoId) -> bool {
        (self.open() == Some(photo) && self.open_busy)
            || self.exporting.as_deref() == Some(photo.path())
    }
}
