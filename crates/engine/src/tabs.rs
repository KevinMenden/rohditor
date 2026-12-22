//! The photos a frontend keeps open as tabs, in the order the user sees them.
//!
//! Only one photo is loaded at a time; the others are remembered by [`PhotoId`] and reloaded when
//! their tab is activated. This type holds no photo state, just which tabs exist and which is
//! active.

use rohditor_catalog::PhotoId;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OpenTabs {
    ids: Vec<PhotoId>,
    /// Index into `ids`; `None` exactly when there are no tabs.
    active: Option<usize>,
}

impl OpenTabs {
    /// The tabs, left to right.
    pub fn ids(&self) -> &[PhotoId] {
        &self.ids
    }

    pub fn active(&self) -> Option<&PhotoId> {
        self.active.map(|index| &self.ids[index])
    }

    /// Make `id` the active tab. A photo without a tab gets one right of the active tab.
    pub fn activate(&mut self, id: &PhotoId) {
        let index = match self.ids.iter().position(|open| open == id) {
            Some(index) => index,
            None => {
                let index = self.active.map_or(0, |active| active + 1);
                self.ids.insert(index, id.clone());
                index
            }
        };
        self.active = Some(index);
    }

    /// Remove the tab of `id`. Returns the tab that becomes active when `id` was the active
    /// one: its right neighbor, or its left one when it was the last tab. Closing any other tab
    /// returns `None` and leaves the active tab as it is.
    pub fn close(&mut self, id: &PhotoId) -> Option<PhotoId> {
        let index = self.ids.iter().position(|open| open == id)?;
        self.ids.remove(index);
        match self.active {
            Some(active) if active == index => {
                self.active = self.ids.len().checked_sub(1).map(|last| index.min(last));
                self.active().cloned()
            }
            // A tab left of the active one went: the active tab moved one place left.
            Some(active) if index < active => {
                self.active = Some(active - 1);
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> PhotoId {
        PhotoId::original(name)
    }

    fn tabs(names: &[&str], active: &str) -> OpenTabs {
        let mut tabs = OpenTabs::default();
        for name in names {
            tabs.activate(&id(name));
        }
        tabs.activate(&id(active));
        tabs
    }

    fn names(tabs: &OpenTabs) -> Vec<&str> {
        tabs.ids()
            .iter()
            .map(|p| p.path().to_str().expect("UTF-8 test path"))
            .collect()
    }

    #[test]
    fn a_new_photo_opens_right_of_the_active_tab() {
        let mut tabs = tabs(&["a", "b", "c"], "a");
        tabs.activate(&id("d"));
        assert_eq!(names(&tabs), ["a", "d", "b", "c"]);
        assert_eq!(tabs.active(), Some(&id("d")));
    }

    #[test]
    fn an_open_photo_is_activated_in_place() {
        let mut tabs = tabs(&["a", "b", "c"], "c");
        tabs.activate(&id("a"));
        assert_eq!(names(&tabs), ["a", "b", "c"]);
        assert_eq!(tabs.active(), Some(&id("a")));
    }

    #[test]
    fn closing_the_active_tab_activates_its_right_neighbor() {
        let mut tabs = tabs(&["a", "b", "c"], "b");
        assert_eq!(tabs.close(&id("b")), Some(id("c")));
        assert_eq!(names(&tabs), ["a", "c"]);
        assert_eq!(tabs.active(), Some(&id("c")));
    }

    #[test]
    fn closing_the_last_active_tab_activates_its_left_neighbor() {
        let mut tabs = tabs(&["a", "b", "c"], "c");
        assert_eq!(tabs.close(&id("c")), Some(id("b")));
        assert_eq!(tabs.active(), Some(&id("b")));
    }

    #[test]
    fn closing_the_only_tab_leaves_none() {
        let mut tabs = tabs(&["a"], "a");
        assert_eq!(tabs.close(&id("a")), None);
        assert_eq!(tabs.active(), None);
        assert!(tabs.ids().is_empty());
    }

    #[test]
    fn closing_another_tab_keeps_the_active_photo() {
        // Left of the active tab: the index shifts, the photo does not change.
        let mut tabs = tabs(&["a", "b", "c"], "c");
        assert_eq!(tabs.close(&id("a")), None);
        assert_eq!(tabs.active(), Some(&id("c")));
        // Right of it.
        let mut tabs = self::tabs(&["a", "b", "c"], "a");
        assert_eq!(tabs.close(&id("c")), None);
        assert_eq!(tabs.active(), Some(&id("a")));
        // One that is not open.
        assert_eq!(tabs.close(&id("zzz")), None);
        assert_eq!(names(&tabs), ["a", "b"]);
    }

    #[test]
    fn a_virtual_copy_gets_its_own_tab_beside_its_original() {
        let mut tabs = OpenTabs::default();
        let original = PhotoId::original("a.ARW");
        let copy = PhotoId::virtual_copy("a.ARW", 2);
        tabs.activate(&original);
        tabs.activate(&copy);
        assert_eq!(tabs.ids(), &[original.clone(), copy.clone()]);
        assert_eq!(tabs.active(), Some(&copy));
        assert_eq!(tabs.close(&copy), Some(original.clone()));
        assert_eq!(tabs.ids(), &[original]);
    }
}
