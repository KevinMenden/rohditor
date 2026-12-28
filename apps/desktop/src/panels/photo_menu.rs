//! The context menu entries of files and folders.

use std::path::Path;

use gpui::{Action, ClipboardItem};

use crate::actions::{
    AddToAlbum, ApplyPresetToSelection, ComparePhotos, CreateVirtualCopy, DeleteVirtualCopy,
    ExportSelection, MergePhotos, PasteSettings, RemoveFromAlbum, SyncSettings,
};
use crate::ui::menu::MenuEntry;

pub fn path_entries(path: &Path) -> Vec<MenuEntry> {
    let (reveal, copy) = (path.to_path_buf(), path.display().to_string());
    vec![
        MenuEntry::new("Show in File Manager", move |_, cx| cx.reveal_path(&reveal)),
        MenuEntry::new("Copy Path", move |_, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
        }),
    ]
}

/// Adds the selected photos to an album.
pub fn add_to_album() -> MenuEntry {
    entry("Add to Album…", AddToAlbum)
}

/// Creates a **Virtual copy** of the photo.
pub fn create_virtual_copy() -> MenuEntry {
    entry("Create Virtual Copy", CreateVirtualCopy)
}

/// Deletes the selected **Virtual copy** after asking.
pub fn delete_virtual_copy() -> MenuEntry {
    entry("Delete Virtual Copy…", DeleteVirtualCopy)
}

/// Exports the selected photos with one set of options.
pub fn export_selection() -> MenuEntry {
    entry("Export Selection…", ExportSelection)
}

/// Merges the selected photos into a new one.
pub fn merge_photos() -> MenuEntry {
    entry("Merge Photos…", MergePhotos)
}

/// Pastes the copied settings onto the selected photos.
pub fn paste_settings() -> MenuEntry {
    entry("Paste Settings", PasteSettings)
}

/// Applies a preset, which is chosen next, to the selected photos.
pub fn apply_preset() -> MenuEntry {
    entry("Apply Preset…", ApplyPresetToSelection)
}

/// Makes the selected photos match the open one.
pub fn sync_settings() -> MenuEntry {
    entry("Sync Settings…", SyncSettings)
}

/// Shows two of the selected photos side by side; the arrow keys step through the others.
pub fn compare_photos() -> MenuEntry {
    entry("Compare Photos", ComparePhotos)
}

/// Removes the selected photos from the album shown.
pub fn remove_from_album() -> MenuEntry {
    entry("Remove from Album", RemoveFromAlbum)
}

fn entry(label: &'static str, action: impl Action) -> MenuEntry {
    MenuEntry::new(label, move |window, cx| {
        window.dispatch_action(action.boxed_clone(), cx);
    })
}
