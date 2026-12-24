//! Copying the settings of the open photo and pasting them onto others.
//!
//! The open photo is pasted onto through its document, which makes the paste one undo step.
//! Other photos get their recipe sidecar written by the engine, on a background thread.

use gpui::{AppContext as _, Context, EventEmitter};
use rohditor_edit::RecipeSection;
use rohditor_engine::copy_paste::{CopiedSettings, PasteOutcome, PhotoPaste, paste_to_sidecars};
use rohditor_sidecar::PhotoId;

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
        document.check_whole_edit()?;
        let copied = CopiedSettings::new(&document.path, document.edits.recipe(), sections)
            .map_err(|error| error.to_string())?;
        self.copied = Some(copied);
        Ok(())
    }

    /// Paste the copied settings onto `photos`, and announce what happened to each with
    /// [`SettingsPasted`]. Does nothing when nothing is copied.
    pub fn paste_settings(&mut self, photos: Vec<PhotoId>, cx: &mut Context<Self>) {
        let Some(copied) = self.copied.clone() else {
            return;
        };
        self.apply_tool(cx);
        let open = self.document.as_ref().map(|document| document.photo_id());
        // One slot per photo; the photos that are not settled now are written in the background.
        let slots: Vec<Option<PhotoPaste>> = photos
            .iter()
            .map(|photo| {
                let outcome = if open.as_ref() == Some(photo) {
                    self.paste_onto_open(&copied)
                } else if self.saves.failure(photo).is_some() {
                    PasteOutcome::Failed("its edits could not be saved".to_owned())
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
        let to_write: Vec<PhotoId> = unsettled(&photos, &slots);
        // Pasting again works once what kept the edits from being saved is gone.
        self.saves.retry();
        self.tick(cx);
        if to_write.is_empty() {
            return cx.emit(SettingsPasted(fill_in_order(&photos, slots, Vec::new())));
        }
        let to_paste = copied.clone();
        let written =
            cx.background_spawn(async move { paste_to_sidecars(&to_paste, &to_write, None) });
        cx.spawn(async move |this, cx| {
            let written = written.await;
            // Gone only while the application quits.
            let _ = this.update(cx, |session, cx| {
                let report = fill_in_order(&photos, slots, written);
                session.paste_onto_photo_opened_meanwhile(&report, &copied);
                session.tick(cx);
                cx.emit(SettingsPasted(report));
            });
        })
        .detach();
    }

    /// A photo can be opened while its sidecar is being written: it then loaded the old sidecar,
    /// and its next autosave would overwrite the paste. Paste onto the document as well, which
    /// does nothing if it already loaded the new sidecar.
    fn paste_onto_photo_opened_meanwhile(
        &mut self,
        report: &[PhotoPaste],
        copied: &CopiedSettings,
    ) {
        let open = self.document.as_ref().map(|document| document.photo_id());
        let written_open = report.iter().any(|paste| {
            paste.outcome == PasteOutcome::Pasted && open.as_ref() == Some(&paste.photo)
        });
        if written_open {
            self.paste_onto_open(copied);
        }
    }

    fn paste_onto_open(&mut self, copied: &CopiedSettings) -> PasteOutcome {
        let Some(document) = self.document.as_mut() else {
            return PasteOutcome::Failed("the photo is not open".to_owned());
        };
        if document.read_only {
            return PasteOutcome::Failed("it was edited in a newer Rohditor".to_owned());
        }
        if document.paste_settings(copied, None) {
            self.queue_preview();
            PasteOutcome::Pasted
        } else {
            PasteOutcome::Unchanged
        }
    }
}

/// The photos whose slot is still empty.
fn unsettled(photos: &[PhotoId], slots: &[Option<PhotoPaste>]) -> Vec<PhotoId> {
    let empty = photos.iter().zip(slots).filter(|(_, slot)| slot.is_none());
    empty.map(|(photo, _)| photo.clone()).collect()
}

/// The slots of `photos` with the empty ones filled by `written`, which has one entry per empty
/// slot, in order. A photo that got no entry is reported as failed instead of vanishing.
fn fill_in_order(
    photos: &[PhotoId],
    slots: Vec<Option<PhotoPaste>>,
    written: Vec<PhotoPaste>,
) -> Vec<PhotoPaste> {
    let mut written = written.into_iter();
    photos
        .iter()
        .zip(slots)
        .map(|(photo, slot)| {
            slot.or_else(|| written.next())
                .unwrap_or_else(|| PhotoPaste {
                    photo: photo.clone(),
                    outcome: PasteOutcome::Failed("the paste gave no result".to_owned()),
                })
        })
        .collect()
}

/// The photos to sync onto: the selection without the photo whose settings are synced.
pub fn without(photos: Vec<PhotoId>, source: &PhotoId) -> Vec<PhotoId> {
    photos.into_iter().filter(|photo| photo != source).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pasted(name: &str) -> PhotoPaste {
        PhotoPaste {
            photo: PhotoId::original(name),
            outcome: PasteOutcome::Pasted,
        }
    }

    #[test]
    fn written_photos_take_the_empty_slots_in_order() {
        let photos: Vec<PhotoId> = ["a", "b", "c", "d"].map(PhotoId::original).to_vec();
        let slots = vec![None, Some(pasted("b")), None, Some(pasted("d"))];
        assert_eq!(
            unsettled(&photos, &slots),
            [PhotoId::original("a"), PhotoId::original("c")]
        );

        let report = fill_in_order(&photos, slots, vec![pasted("a"), pasted("c")]);
        let names: Vec<_> = report.iter().map(|paste| paste.photo.clone()).collect();
        assert_eq!(names, photos);
    }

    #[test]
    fn a_photo_without_a_result_is_reported_as_failed() {
        let photos: Vec<PhotoId> = ["a", "b"].map(PhotoId::original).to_vec();
        let report = fill_in_order(&photos, vec![None, None], vec![pasted("a")]);
        assert_eq!(report.len(), 2);
        assert!(matches!(report[1].outcome, PasteOutcome::Failed(_)));
    }

    #[test]
    fn syncing_leaves_out_the_source() {
        let photos: Vec<PhotoId> = ["a", "b", "c"].map(PhotoId::original).to_vec();
        assert_eq!(
            without(photos, &PhotoId::original("b")),
            [PhotoId::original("a"), PhotoId::original("c")]
        );
    }
}
