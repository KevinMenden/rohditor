//! The menu bar macOS shows at the top of the screen, built from the commands in `actions.rs`.
//! Elsewhere there is no menu bar: the title bar's buttons and the command palette do this.

use gpui::{Action, App, Menu, MenuItem, OsAction};
use rohditor_sidecar::marks::{ColorLabel, MAX_RATING, PickFlag};

use crate::actions::{
    ActualPixels, ApplyPresetToSelection, CloseFile, Command, CopySettings, CreateVirtualCopy,
    DeleteVirtualCopy, Export, ExportSelection, FlagPhotos, Hide, LabelPhotos, MergePhotos,
    OpenFile, OpenFolder, OpenSettings, PasteSettings, Quit, RatePhotos, Redo, RefreshFolders,
    Save, SyncSettings, ToggleClipping, ToggleCommandPalette, ToggleDevelop, ToggleFiles,
    ToggleFilmstrip, ToggleHdrHeadroom, Undo, ZoomToFit,
};

/// Sets the menu bar on macOS. Its entries show the keys bound to their commands, so call it
/// after `actions::bind_keys`.
pub fn set(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.set_menus(menus());
}

fn menus() -> Vec<Menu> {
    vec![
        // macOS names the first menu after the app, whatever it is called here.
        Menu::new("Rohditor").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Hide Rohditor", Hide),
            MenuItem::separator(),
            MenuItem::action("Quit Rohditor", Quit),
        ]),
        Menu::new("File").items([
            item(OpenFile),
            item(OpenFolder),
            item(RefreshFolders),
            MenuItem::separator(),
            item(Save),
            item(Export),
            item(ExportSelection),
            MenuItem::separator(),
            item(CloseFile),
        ]),
        Menu::new("Edit").items([
            os_item(Undo, OsAction::Undo),
            os_item(Redo, OsAction::Redo),
            MenuItem::separator(),
            item(CopySettings),
            item(PasteSettings),
            item(SyncSettings),
            item(ApplyPresetToSelection),
        ]),
        Menu::new("Photo").items(photo_entries()),
        Menu::new("View").items([
            item(ZoomToFit),
            item(ActualPixels),
            item(ToggleClipping),
            item(ToggleHdrHeadroom),
            MenuItem::separator(),
            item(ToggleFiles),
            item(ToggleFilmstrip),
            item(ToggleDevelop),
            MenuItem::separator(),
            item(ToggleCommandPalette),
        ]),
    ]
}

/// Virtual copies, merging, rating, color label and pick flag of the selected photos.
fn photo_entries() -> Vec<MenuItem> {
    let mut entries = vec![
        item(CreateVirtualCopy),
        item(DeleteVirtualCopy),
        item(MergePhotos),
        MenuItem::separator(),
    ];
    entries.extend((0..=MAX_RATING).map(|rating| item(RatePhotos(rating))));
    entries.push(MenuItem::separator());
    let labels = ColorLabel::ALL.into_iter().map(Some).chain([None]);
    entries.extend(labels.map(|label| item(LabelPhotos(label))));
    entries.push(MenuItem::separator());
    let flags = [PickFlag::Picked, PickFlag::Rejected, PickFlag::Unflagged];
    entries.extend(flags.map(|flag| item(FlagPhotos(flag))));
    entries
}

/// The entry that runs `action`, named as the command palette names it.
fn item(action: impl Action) -> MenuItem {
    MenuItem::action(Command::of(&action).title(), action)
}

/// The same for an action macOS knows, such as undo.
fn os_item(action: impl Action, os_action: OsAction) -> MenuItem {
    MenuItem::os_action(Command::of(&action).title(), action, os_action)
}

#[cfg(test)]
mod tests {
    use gpui::MenuItem;

    use super::menus;

    /// Every entry names a command (`Command::of` panics otherwise) and has a name.
    #[test]
    fn every_entry_is_a_named_command() {
        let menus = menus();
        let names: Vec<_> = menus.iter().map(|menu| menu.name.as_ref()).collect();
        assert_eq!(names, ["Rohditor", "File", "Edit", "Photo", "View"]);
        for menu in &menus {
            for entry in &menu.items {
                if let MenuItem::Action { name, .. } = entry {
                    assert!(!name.is_empty(), "an entry in {} has no name", menu.name);
                }
            }
        }
    }

    #[test]
    fn the_photo_menu_marks_photos() {
        let menus = menus();
        let photo = menus.iter().find(|menu| menu.name.as_ref() == "Photo");
        let names: Vec<_> = photo
            .expect("a Photo menu")
            .items
            .iter()
            .filter_map(|entry| match entry {
                MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            [
                "Create virtual copy",
                "Delete virtual copy",
                "Merge selected photos",
                "No stars",
                "Rate 1 star",
                "Rate 2 stars",
                "Rate 3 stars",
                "Rate 4 stars",
                "Rate 5 stars",
                "Label red",
                "Label yellow",
                "Label green",
                "Label blue",
                "Label purple",
                "No label",
                "Pick",
                "Reject",
                "Unflag",
            ]
        );
    }
}
