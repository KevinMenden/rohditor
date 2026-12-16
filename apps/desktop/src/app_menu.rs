//! The menu bar macOS shows at the top of the screen, built from the commands in `actions.rs`.
//! Elsewhere there is no menu bar: the title bar's buttons and the command palette do this.

use gpui::{Action, App, Menu, MenuItem, OsAction};

use crate::actions::{
    ActualPixels, CloseFile, Command, CopySettings, Export, ExportSelection, Hide, OpenFile,
    OpenFolder, OpenSettings, PasteSettings, Quit, Redo, RefreshFolders, Save, SyncSettings,
    ToggleClipping, ToggleCommandPalette, ToggleDevelop, ToggleFiles, ToggleFilmstrip,
    ToggleHdrHeadroom, Undo, ZoomToFit,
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
        ]),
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
        assert_eq!(names, ["Rohditor", "File", "Edit", "View"]);
        for menu in &menus {
            for entry in &menu.items {
                if let MenuItem::Action { name, .. } = entry {
                    assert!(!name.is_empty(), "an entry in {} has no name", menu.name);
                }
            }
        }
    }
}
