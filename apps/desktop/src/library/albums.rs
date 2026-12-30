//! The albums, the album tree, and showing one of them.

use std::path::Path;

use gpui::{Context, Modifiers};
use rohditor_engine::albums::{Album, AlbumError, AlbumTree, AlbumTreePlace};
use rohditor_engine::library_file::Shown;
use rohditor_engine::publish::PublishTarget;
use rohditor_sidecar::PhotoId;

use super::Library;

impl Library {
    pub fn albums(&self) -> &[Album] {
        self.albums.albums()
    }

    pub fn album(&self, name: &str) -> Option<&Album> {
        self.albums.get(name)
    }

    /// Why album files could not be loaded.
    pub fn album_warnings(&self) -> &[String] {
        self.albums.warnings()
    }

    /// The album shown.
    pub fn shown_album(&self) -> Option<&str> {
        match &self.file.shown {
            Some(Shown::Album(name)) => Some(name),
            _ => None,
        }
    }

    pub fn album_tree(&self) -> &AlbumTree {
        &self.album_tree
    }

    /// Change the album tree, which is given the current albums.
    pub fn change_album_tree<R>(
        &mut self,
        change: impl FnOnce(&mut AlbumTree, &[Album]) -> R,
        cx: &mut Context<Self>,
    ) -> R {
        let result = change(&mut self.album_tree, self.albums.albums());
        cx.notify();
        result
    }

    /// Open or close an album in the tree, and show it.
    pub fn click_album(&mut self, name: &str, cx: &mut Context<Self>) {
        let was_shown = self.shown_album() == Some(name);
        self.change_album_tree(|tree, albums| tree.click_album(name, was_shown, albums), cx);
        if !was_shown {
            self.show_album(name, cx);
        }
    }

    /// A click on a photo of an album in the tree, which shows the album. Returns
    /// whether to open the photo.
    pub fn click_album_photo(
        &mut self,
        album: &str,
        photo: &PhotoId,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(photos) = self.albums.get(album).map(|album| album.photos().to_vec()) else {
            return false;
        };
        if self.shown_album() != Some(album) {
            self.show_album(album, cx);
        }
        self.album_tree
            .set_cursor(AlbumTreePlace::photo(album, photo));
        cx.notify();
        let selection = &mut self.state.selection;
        if modifiers.shift {
            selection.select_range(photo, photos.iter());
        } else if modifiers.secondary(cx) {
            selection.toggle(photo);
        } else {
            selection.select_only(photo);
            return true;
        }
        false
    }

    /// Does nothing if there is no such album.
    pub fn show_album(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(album) = self.albums.get(name) {
            let shown = Shown::Album(album.name().to_owned());
            self.show(album.source(), shown, cx);
        }
    }

    pub fn create_album(
        &mut self,
        name: &str,
        photos: &[PhotoId],
        cx: &mut Context<Self>,
    ) -> Result<(), AlbumError> {
        self.albums.save(Album::new(name, photos)?)?;
        self.album_tree.sync(self.albums.albums());
        cx.notify();
        Ok(())
    }

    pub fn rename_album(
        &mut self,
        name: &str,
        new_name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), AlbumError> {
        self.albums.rename(name, new_name)?;
        self.album_tree.rename(name, new_name, self.albums.albums());
        if self.shown_album() == Some(name) {
            self.show_album(new_name, cx);
        }
        cx.notify();
        Ok(())
    }

    /// The photos stay. If it was shown, the open photo's folder is instead.
    pub fn delete_album(&mut self, name: &str, cx: &mut Context<Self>) -> Result<(), AlbumError> {
        self.albums.delete(name)?;
        self.album_tree.sync(self.albums.albums());
        if self.shown_album() == Some(name) {
            let open = self.state.selection.open();
            match open
                .and_then(|id| id.path().parent())
                .map(Path::to_path_buf)
            {
                Some(folder) => self.show_folder(folder, cx),
                None => {
                    self.catalog.clear();
                    self.file.shown = None;
                    self.save();
                    self.tick(cx);
                }
            }
        }
        cx.notify();
        Ok(())
    }

    /// Returns how many photos were not in the album yet.
    pub fn add_to_album(
        &mut self,
        name: &str,
        photos: &[PhotoId],
        cx: &mut Context<Self>,
    ) -> Result<usize, AlbumError> {
        let added = self.albums.add_photos(name, photos)?;
        self.album_changed(name, cx);
        Ok(added)
    }

    /// Link an album to where it is published, or remove the link.
    pub fn set_publish_target(
        &mut self,
        name: &str,
        target: Option<PublishTarget>,
        cx: &mut Context<Self>,
    ) -> Result<(), AlbumError> {
        self.albums.set_publish_target(name, target)?;
        cx.notify();
        Ok(())
    }

    /// Take the selected photos out of an album.
    pub fn remove_from_album(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), AlbumError> {
        let photos = self.selected_photos();
        self.albums.remove_photos(name, &photos)?;
        self.album_changed(name, cx);
        Ok(())
    }

    fn album_changed(&mut self, name: &str, cx: &mut Context<Self>) {
        self.album_tree.sync(self.albums.albums());
        if self.shown_album() == Some(name) {
            self.show_album(name, cx);
        }
        cx.notify();
    }
}
