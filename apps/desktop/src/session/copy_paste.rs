//! Copying the settings of the open photo and pasting them onto others.
//!
//! The open photo is pasted onto through its document, which makes the paste one undo step.
//! Other photos get their recipe sidecar written by the engine, on a background thread.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, EventEmitter};
use rohditor_edit::RecipeSection;
use rohditor_engine::copy_paste::{CopiedSettings, PasteOutcome, PhotoPaste, paste_to_sidecars};

use super::Session;

/// A paste ended: what happened to each photo, in the order they were asked for.
pub struct SettingsPasted(pub Vec<PhotoPaste>);

impl EventEmitter<SettingsPasted> for Session {}

impl Session {
    /// The settings that a paste would apply.
    pub fn copied_settings(&self) -> Option<&CopiedSettings> {
        self.copied.as_ref()
    }

    /// Copy `sections` of the open photo's settings as they are now.
    pub fn copy_settings(
        &mut self,
        sections: &[RecipeSection],
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        // The crop being drawn is part of the photo's settings.
        self.apply_tool(cx);
        let document = self.document.as_ref().ok_or("There is no open photo")?;
        let copied = CopiedSettings::new(&document.path, document.edits.recipe(), sections)
            .map_err(|error| error.to_string())?;
        self.copied = Some(copied);
        Ok(())
    }

    /// Paste the copied settings onto `photos`, and announce what happened to each with
    /// [`SettingsPasted`]. Does nothing when nothing is copied.
    pub fn paste_settings(&mut self, photos: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(copied) = self.copied.clone() else {
            return;
        };
        self.apply_tool(cx);
        let open = self.document.as_ref().map(|document| document.path.clone());
        // One slot per photo; the photos that are not settled now are written in the background.
        let slots: Vec<Option<PhotoPaste>> = photos
            .iter()
            .map(|photo| {
                let outcome = if open.as_deref() == Some(photo.as_path()) {
                    self.paste_onto_open(&copied)
                } else if self.saves.queued_recipe(photo).is_some() {
                    // The sidecar on disk is older than the photo's edits, and the save would
                    // overwrite the paste.
                    PasteOutcome::Failed("its edits are still being saved, try again".to_owned())
                } else {
                    return None;
                };
                Some(PhotoPaste {
                    photo: photo.clone(),
                    outcome,
                })
            })
            .collect();
        let to_write: Vec<PathBuf> = unsettled(&photos, &slots);
        self.tick(cx);
        if to_write.is_empty() {
            return cx.emit(SettingsPasted(fill_in_order(slots, Vec::new())));
        }
        let written =
            cx.background_spawn(async move { paste_to_sidecars(&copied, &to_write, None) });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |_, cx| {
                cx.emit(SettingsPasted(fill_in_order(slots, written)));
            });
        })
        .detach();
    }

    fn paste_onto_open(&mut self, copied: &CopiedSettings) -> PasteOutcome {
        let Some(document) = self.document.as_mut() else {
            return PasteOutcome::Failed("the photo is not open".to_owned());
        };
        if document.paste_settings(copied, None) {
            self.queue_preview();
            PasteOutcome::Pasted
        } else {
            PasteOutcome::Unchanged
        }
    }
}

/// The photos whose slot is still empty.
fn unsettled(photos: &[PathBuf], slots: &[Option<PhotoPaste>]) -> Vec<PathBuf> {
    let empty = photos.iter().zip(slots).filter(|(_, slot)| slot.is_none());
    empty.map(|(photo, _)| photo.clone()).collect()
}

/// The slots with the empty ones filled by `written`, which has one entry per empty slot, in order.
fn fill_in_order(slots: Vec<Option<PhotoPaste>>, written: Vec<PhotoPaste>) -> Vec<PhotoPaste> {
    let mut written = written.into_iter();
    slots
        .into_iter()
        .filter_map(|slot| slot.or_else(|| written.next()))
        .collect()
}

/// The photos to sync onto: the selection without the photo whose settings are synced.
pub fn without(photos: Vec<PathBuf>, source: &Path) -> Vec<PathBuf> {
    photos.into_iter().filter(|photo| photo != source).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(name: &str) -> PhotoPaste {
        PhotoPaste {
            photo: PathBuf::from(name),
            outcome: PasteOutcome::Pasted,
        }
    }

    #[test]
    fn written_photos_take_the_empty_slots_in_order() {
        let photos: Vec<PathBuf> = ["a", "b", "c", "d"].map(PathBuf::from).to_vec();
        let slots = vec![None, Some(pasted("b")), None, Some(pasted("d"))];
        assert_eq!(
            unsettled(&photos, &slots),
            [PathBuf::from("a"), PathBuf::from("c")]
        );

        let report = fill_in_order(slots, vec![pasted("a"), pasted("c")]);
        let names: Vec<_> = report.iter().map(|paste| paste.photo.clone()).collect();
        assert_eq!(names, photos);
    }

    #[test]
    fn syncing_leaves_out_the_source() {
        let photos: Vec<PathBuf> = ["a", "b", "c"].map(PathBuf::from).to_vec();
        assert_eq!(
            without(photos, Path::new("b")),
            [PathBuf::from("a"), PathBuf::from("c")]
        );
    }
}
