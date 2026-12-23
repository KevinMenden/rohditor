//! Which photo's thumbnail the catalog worker works on next.

use std::collections::{HashMap, HashSet};

use rohditor_catalog::{CatalogEntry, EditFingerprint};
use rohditor_sidecar::PhotoId;

/// What there is to do for a photo's thumbnail, in the order it is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Step {
    /// Show the photo's thumbnail from the cache or the embedded preview.
    Load,
    /// Render the photo's edit, which decodes the RAW.
    Render,
}

/// What the frontend was last given for a photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    Nothing,
    /// The embedded preview, or that there is none.
    Unedited,
    Edited(EditFingerprint),
}

#[derive(Debug)]
pub(super) struct QueuedPhoto {
    pub entry: CatalogEntry,
    pub shown: Shown,
    step: Option<Step>,
    visible: bool,
}

/// The photos of a scan with what is left to do for them. Photos on screen come first, and
/// loading comes before rendering, which takes far longer.
#[derive(Debug, Default)]
pub(super) struct ThumbnailQueue {
    photos: Vec<QueuedPhoto>,
    index_by_id: HashMap<PhotoId, usize>,
    /// Kept across scans: it may be told before the scan that finds the photos.
    visible: HashSet<PhotoId>,
}

impl ThumbnailQueue {
    /// Start over with the photos of a scan.
    pub fn replace(&mut self, entries: impl IntoIterator<Item = CatalogEntry>) {
        self.photos = entries
            .into_iter()
            .map(|entry| QueuedPhoto {
                visible: self.visible.contains(&entry.id()),
                entry,
                shown: Shown::Nothing,
                step: Some(Step::Load),
            })
            .collect();
        self.index_by_id = self
            .photos
            .iter()
            .enumerate()
            .map(|(index, photo)| (photo.entry.id(), index))
            .collect();
    }

    pub fn set_visible(&mut self, visible: HashSet<PhotoId>) {
        for photo in &mut self.photos {
            photo.visible = visible.contains(&photo.entry.id());
        }
        self.visible = visible;
    }

    /// The sidecar of a photo changed. Photos that are not in the scan are ignored.
    pub fn refresh(&mut self, id: &PhotoId) {
        if let Some(&index) = self.index_by_id.get(id) {
            self.push(index, Step::Load);
        }
    }

    /// Look at every photo again.
    pub fn refresh_all(&mut self) {
        for photo in &mut self.photos {
            photo.step = Some(Step::Load);
        }
    }

    pub fn push(&mut self, index: usize, step: Step) {
        self.photos[index].step = Some(step);
    }

    /// Take the most urgent step, in scan order among equals.
    pub fn next(&mut self) -> Option<(usize, Step)> {
        let (index, step) = (self.photos.iter().enumerate())
            .filter_map(|(index, photo)| Some((index, photo.step?)))
            .min_by_key(|&(index, step)| (!self.photos[index].visible, step))?;
        self.photos[index].step = None;
        Some((index, step))
    }

    pub fn photo(&self, index: usize) -> &QueuedPhoto {
        &self.photos[index]
    }

    pub fn set_shown(&mut self, index: usize, shown: Shown) {
        self.photos[index].shown = shown;
    }
}

#[cfg(test)]
mod tests {
    use rohditor_catalog::scan_folder;

    use super::*;
    use crate::catalog::test_directory::TestDirectory;

    #[test]
    fn visible_photos_come_first_and_loading_before_rendering() {
        let directory = TestDirectory::new();
        let ids =
            ["a.arw", "b.arw", "c.arw"].map(|name| PhotoId::original(directory.create_arw(name)));
        let mut queue = ThumbnailQueue::default();
        queue.set_visible(HashSet::from([ids[2].clone()]));
        queue.replace(scan_folder(directory.path()).expect("scan test folder"));

        assert_eq!(queue.next(), Some((2, Step::Load)));
        queue.push(2, Step::Render);
        assert_eq!(queue.next(), Some((2, Step::Render)));
        assert_eq!(queue.next(), Some((0, Step::Load)));
        queue.push(0, Step::Render);
        assert_eq!(queue.next(), Some((1, Step::Load)));
        queue.push(1, Step::Render);
        queue.set_visible(HashSet::from([ids[1].clone()]));
        assert_eq!(queue.next(), Some((1, Step::Render)));
        assert_eq!(queue.next(), Some((0, Step::Render)));
        assert_eq!(queue.next(), None);

        queue.refresh(&ids[1]);
        queue.refresh(&PhotoId::original(directory.path().join("elsewhere.arw")));
        assert_eq!(queue.next(), Some((1, Step::Load)));
        assert_eq!(queue.next(), None);
    }
}
