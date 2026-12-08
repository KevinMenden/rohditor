//! The photos a frontend keeps open as tabs, in the order the user sees them.
//!
//! Only one photo is loaded at a time; the others are remembered by path and reloaded when their
//! tab is activated. This type holds no photo state, just which tabs exist and which is active.

use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct OpenTabs {
    paths: Vec<PathBuf>,
    /// Index into `paths`; `None` exactly when there are no tabs.
    active: Option<usize>,
}

impl OpenTabs {
    /// The tabs, left to right.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn active(&self) -> Option<&Path> {
        self.active.map(|index| self.paths[index].as_path())
    }

    /// Make `path` the active tab. A photo without a tab gets one right of the active tab.
    pub fn activate(&mut self, path: &Path) {
        let index = match self.paths.iter().position(|open| open == path) {
            Some(index) => index,
            None => {
                let index = self.active.map_or(0, |active| active + 1);
                self.paths.insert(index, path.to_owned());
                index
            }
        };
        self.active = Some(index);
    }

    /// Remove the tab of `path`. Returns the tab that becomes active when `path` was the active
    /// one: its right neighbor, or its left one when it was the last tab. Closing any other tab
    /// returns `None` and leaves the active tab as it is.
    pub fn close(&mut self, path: &Path) -> Option<PathBuf> {
        let index = self.paths.iter().position(|open| open == path)?;
        self.paths.remove(index);
        match self.active {
            Some(active) if active == index => {
                self.active = self.paths.len().checked_sub(1).map(|last| index.min(last));
                self.active().map(Path::to_owned)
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

    fn tabs(names: &[&str], active: &str) -> OpenTabs {
        let mut tabs = OpenTabs::default();
        for name in names {
            tabs.activate(Path::new(name));
        }
        tabs.activate(Path::new(active));
        tabs
    }

    fn names(tabs: &OpenTabs) -> Vec<&str> {
        tabs.paths()
            .iter()
            .map(|p| p.to_str().expect("UTF-8 test path"))
            .collect()
    }

    #[test]
    fn a_new_photo_opens_right_of_the_active_tab() {
        let mut tabs = tabs(&["a", "b", "c"], "a");
        tabs.activate(Path::new("d"));
        assert_eq!(names(&tabs), ["a", "d", "b", "c"]);
        assert_eq!(tabs.active(), Some(Path::new("d")));
    }

    #[test]
    fn an_open_photo_is_activated_in_place() {
        let mut tabs = tabs(&["a", "b", "c"], "c");
        tabs.activate(Path::new("a"));
        assert_eq!(names(&tabs), ["a", "b", "c"]);
        assert_eq!(tabs.active(), Some(Path::new("a")));
    }

    #[test]
    fn closing_the_active_tab_activates_its_right_neighbor() {
        let mut tabs = tabs(&["a", "b", "c"], "b");
        assert_eq!(tabs.close(Path::new("b")), Some(PathBuf::from("c")));
        assert_eq!(names(&tabs), ["a", "c"]);
        assert_eq!(tabs.active(), Some(Path::new("c")));
    }

    #[test]
    fn closing_the_last_active_tab_activates_its_left_neighbor() {
        let mut tabs = tabs(&["a", "b", "c"], "c");
        assert_eq!(tabs.close(Path::new("c")), Some(PathBuf::from("b")));
        assert_eq!(tabs.active(), Some(Path::new("b")));
    }

    #[test]
    fn closing_the_only_tab_leaves_none() {
        let mut tabs = tabs(&["a"], "a");
        assert_eq!(tabs.close(Path::new("a")), None);
        assert_eq!(tabs.active(), None);
        assert!(tabs.paths().is_empty());
    }

    #[test]
    fn closing_another_tab_keeps_the_active_photo() {
        // Left of the active tab: the index shifts, the photo does not change.
        let mut tabs = tabs(&["a", "b", "c"], "c");
        assert_eq!(tabs.close(Path::new("a")), None);
        assert_eq!(tabs.active(), Some(Path::new("c")));
        // Right of it.
        let mut tabs = self::tabs(&["a", "b", "c"], "a");
        assert_eq!(tabs.close(Path::new("c")), None);
        assert_eq!(tabs.active(), Some(Path::new("a")));
        // One that is not open.
        assert_eq!(tabs.close(Path::new("zzz")), None);
        assert_eq!(names(&tabs), ["a", "b"]);
    }
}
