//! The selected photos, shared by every panel that shows photos.

use std::collections::HashSet;

use rohditor_sidecar::PhotoId;

/// A set of photos (or **Virtual copies**), by [`PhotoId`], beside the open photo.
///
/// Panels show photos in different orders, so whatever depends on an order
/// takes it from the caller. The open photo need not be selected.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhotoSelection {
    selected: HashSet<PhotoId>,
    /// Where a range starts.
    anchor: Option<PhotoId>,
    open: Option<PhotoId>,
}

impl PhotoSelection {
    /// A photo was opened: it becomes the whole selection.
    pub fn set_open(&mut self, photo: &PhotoId) {
        self.open = Some(photo.clone());
        self.select_only(photo);
    }

    /// The photo was closed. The selection stays.
    pub fn clear_open(&mut self) {
        self.open = None;
    }

    pub fn open(&self) -> Option<&PhotoId> {
        self.open.as_ref()
    }

    /// The photo last clicked without Shift, where a range starts and a gallery's cursor is.
    pub fn anchor(&self) -> Option<&PhotoId> {
        self.anchor.as_ref()
    }

    pub fn contains(&self, photo: &PhotoId) -> bool {
        self.selected.contains(photo)
    }

    pub fn len(&self) -> usize {
        self.selected.len()
    }

    pub fn is_empty(&self) -> bool {
        self.selected.is_empty()
    }

    /// A click.
    pub fn select_only(&mut self, photo: &PhotoId) {
        self.selected.clear();
        self.selected.insert(photo.clone());
        self.anchor = Some(photo.clone());
    }

    /// A click with Ctrl.
    pub fn toggle(&mut self, photo: &PhotoId) {
        if !self.selected.remove(photo) {
            self.selected.insert(photo.clone());
        }
        self.anchor = Some(photo.clone());
    }

    /// A click with Shift: everything in `order` between the last photo
    /// clicked without Shift and this one.
    pub fn select_range<'a>(
        &mut self,
        photo: &PhotoId,
        order: impl IntoIterator<Item = &'a PhotoId>,
    ) {
        let order: Vec<&PhotoId> = order.into_iter().collect();
        let position = |wanted: &PhotoId| order.iter().position(|id| *id == wanted);
        let ends = self.anchor.as_ref().and_then(position).zip(position(photo));
        let Some((start, end)) = ends else {
            self.select_only(photo);
            return;
        };
        self.selected = order[start.min(end)..=start.max(end)]
            .iter()
            .map(|id| (*id).clone())
            .collect();
    }

    pub fn select_all<'a>(&mut self, photos: impl IntoIterator<Item = &'a PhotoId>) {
        self.selected = photos.into_iter().cloned().collect();
    }

    /// Take a photo out, for example because it is gone.
    pub fn remove(&mut self, photo: &PhotoId) {
        self.selected.remove(photo);
        if self.anchor.as_ref() == Some(photo) {
            self.anchor = None;
        }
    }

    /// Select just the open photo, or nothing.
    pub fn reset(&mut self) {
        self.selected = self.open.iter().cloned().collect();
        self.anchor = self.open.clone();
    }

    /// The selected photos as `order` has them, then the ones it does not have
    /// sorted by [`PhotoId`].
    pub fn in_order<'a>(&self, order: impl IntoIterator<Item = &'a PhotoId>) -> Vec<PhotoId> {
        let mut ordered: Vec<PhotoId> = order
            .into_iter()
            .filter(|id| self.contains(id))
            .cloned()
            .collect();
        let known: HashSet<PhotoId> = ordered.iter().cloned().collect();
        let mut rest: Vec<PhotoId> = self.selected.difference(&known).cloned().collect();
        rest.sort();
        ordered.extend(rest);
        ordered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> PhotoId {
        PhotoId::original(name)
    }

    fn order() -> Vec<PhotoId> {
        ["e", "b", "d", "a", "c"].into_iter().map(id).collect()
    }

    fn selected(selection: &PhotoSelection) -> Vec<String> {
        let order = order();
        selection
            .in_order(&order)
            .iter()
            .map(|id| id.path().display().to_string())
            .collect()
    }

    #[test]
    fn a_click_selects_one_and_ctrl_toggles() {
        let mut selection = PhotoSelection::default();
        assert!(selection.is_empty());
        selection.select_only(&id("a"));
        selection.select_only(&id("b"));
        assert_eq!(selected(&selection), ["b"]);
        selection.toggle(&id("a"));
        assert_eq!(selected(&selection), ["b", "a"]);
        selection.toggle(&id("b"));
        assert_eq!(selected(&selection), ["a"]);
        assert_eq!(selection.len(), 1);
    }

    #[test]
    fn a_range_follows_the_given_order_from_the_anchor_in_both_directions() {
        let order = order();
        let mut selection = PhotoSelection::default();
        selection.select_only(&id("d"));
        selection.select_range(&id("c"), &order);
        assert_eq!(selected(&selection), ["d", "a", "c"]);
        // The anchor stays, so the next range replaces this one.
        selection.select_range(&id("e"), &order);
        assert_eq!(selected(&selection), ["e", "b", "d"]);
        // Ctrl moves the anchor.
        selection.toggle(&id("a"));
        selection.select_range(&id("c"), &order);
        assert_eq!(selected(&selection), ["a", "c"]);
    }

    #[test]
    fn a_range_without_a_usable_anchor_selects_one() {
        let order = order();
        let mut selection = PhotoSelection::default();
        selection.select_range(&id("b"), &order);
        assert_eq!(selected(&selection), ["b"]);
        selection.select_only(&id("elsewhere"));
        selection.select_range(&id("a"), &order);
        assert_eq!(selected(&selection), ["a"]);
    }

    #[test]
    fn opening_selects_the_photo_and_resetting_returns_to_it() {
        let order = order();
        let mut selection = PhotoSelection::default();
        selection.set_open(&id("a"));
        selection.select_all(&order);
        assert_eq!(selection.len(), 5);
        assert_eq!(selection.open(), Some(&id("a")));
        selection.reset();
        assert_eq!(selected(&selection), ["a"]);
        selection.select_range(&id("c"), &order);
        assert_eq!(selected(&selection), ["a", "c"]);
        selection.clear_open();
        assert_eq!(selected(&selection), ["a", "c"]);
        selection.reset();
        assert!(selection.is_empty());
    }

    #[test]
    fn photos_outside_the_order_come_last() {
        let order = order();
        let mut selection = PhotoSelection::default();
        for path in ["z", "c", "y", "e"] {
            selection.toggle(&id(path));
        }
        assert_eq!(selected(&selection), ["e", "c", "y", "z"]);
        selection.remove(&id("e"));
        assert_eq!(selected(&selection), ["c", "y", "z"]);
        selection.select_range(&id("a"), &order);
        assert_eq!(selected(&selection), ["a"], "the anchor was removed");
    }

    #[test]
    fn original_and_virtual_copy_select_independently() {
        let original = PhotoId::original("a.ARW");
        let copy = PhotoId::virtual_copy("a.ARW", 2);
        let mut selection = PhotoSelection::default();
        selection.select_only(&copy);
        assert!(selection.contains(&copy));
        assert!(!selection.contains(&original));
        selection.toggle(&original);
        assert_eq!(selection.len(), 2);
        assert_eq!(selection.in_order([&original, &copy]), vec![original, copy]);
    }
}
