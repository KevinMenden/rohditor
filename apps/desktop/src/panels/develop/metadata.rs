//! The section with the photo's title, caption, keywords, creator and copyright.

use gpui::{Context, IntoElement, div, prelude::*};

use super::DevelopPanel;
use super::control::Control;
use super::section::section_box;
use crate::panels::controls::{ControlPanel as _, Header, SectionHeaders as _};
use crate::panels::metadata::SEARCH_TEXT;
use crate::ui::matching;

impl DevelopPanel {
    /// Also there for a photo that cannot be developed (yet).
    pub(super) fn metadata(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let found = matching::words(SEARCH_TEXT, &self.query(cx));
        if !self.model.photo_open || self.edited_only || !found {
            return None;
        }
        let open = self.is_open(Control::Metadata, cx);
        Some(
            section_box(open)
                .child(
                    div()
                        .flex()
                        .child(self.title(Header::plain(Control::Metadata, "Metadata"), cx)),
                )
                .when(open, |section| section.child(self.metadata.clone())),
        )
    }

    /// Write what is typed there and not saved yet.
    pub fn save_metadata(&mut self, cx: &mut Context<Self>) {
        self.metadata.update(cx, |metadata, cx| metadata.save(cx));
    }

    /// Read it again, because another version of the photo's sidecar is in use.
    pub fn reload_metadata(&mut self, cx: &mut Context<Self>) {
        self.metadata.update(cx, |metadata, cx| metadata.load(cx));
    }
}
