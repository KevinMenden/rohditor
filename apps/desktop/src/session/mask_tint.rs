//! The red tint over the selected mask, as an image to draw.

use std::sync::Arc;

use gpui::{App, RenderImage};
use rohditor_core::MaskAlphaImage;
use rohditor_engine::document::PreviewTicket;
use rohditor_engine::open_document::TintUpdate;
use rohditor_engine::tools::tint_pixels;

use super::Session;
use super::display::Picture;
use super::upload::upload_rgba;
use crate::atlas_image::{AtlasImage, RetiredImages};
use crate::device;

/// On GPUI's device, or else in its sprite atlas.
#[derive(Default)]
pub(super) struct MaskTint {
    picture: Option<Picture>,
    retired: RetiredImages,
}

impl MaskTint {
    fn update(&mut self, update: TintUpdate) {
        match update {
            TintUpdate::Keep => {}
            TintUpdate::Clear => self.clear(),
            TintUpdate::Show(alpha) => self.show(&alpha),
        }
    }

    fn show(&mut self, alpha: &MaskAlphaImage) {
        let (width, height) = (alpha.width(), alpha.height());
        let previous = self.picture.take();
        self.picture = Self::picture(
            previous,
            width,
            height,
            &tint_pixels(alpha.data()),
            &self.retired,
        );
        if self.picture.is_none() {
            log::error!("could not show a mask of {width} × {height}");
        }
    }

    fn picture(
        previous: Option<Picture>,
        width: usize,
        height: usize,
        pixels: &[[u8; 4]],
        retired: &RetiredImages,
    ) -> Option<Picture> {
        let Some(context) = device::shared_context() else {
            return AtlasImage::from_rgba(width, height, pixels, retired).map(Picture::Atlas);
        };
        let view = upload_rgba(&context, width, height, pixels)?;
        let size = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        Some(Picture::texture(previous, view, size.0, size.1))
    }

    pub fn clear(&mut self) {
        self.picture = None;
    }

    /// Take tints that are no longer shown out of GPUI's sprite atlas.
    pub fn remove_retired(&self, cx: &mut App) {
        self.retired.remove_from_atlas(cx);
    }
}

impl Session {
    /// The tint to draw over the photo.
    pub fn mask_tint(&self) -> Option<&Arc<RenderImage>> {
        // Not while the photo is shown without its crop, which the tint has.
        self.mask_geometry()?;
        let shown = self.document()?.shows_mask_tint(self.masks()?);
        let picture = self.mask_tint.picture.as_ref().filter(|_| shown)?;
        Some(picture.image())
    }

    /// Follow the recipe and the selected mask. Cheap when nothing changed.
    pub(super) fn refresh_mask_tint(&mut self) {
        let Some(document) = self.document.as_mut() else {
            return;
        };
        let Some(masks) = self.tool.masks() else {
            self.mask_tint.clear();
            document.forget_mask_tint();
            return;
        };
        let options = self.renderer.preview_options();
        let update = document.refresh_mask_tint(&self.renderer.coordinator, masks, options);
        self.mask_tint.update(update);
    }

    /// The worker measured a mask, or failed to.
    pub(super) fn mask_measured(
        &mut self,
        ticket: PreviewTicket,
        layer: u32,
        overlay: Option<MaskAlphaImage>,
    ) {
        let policy = self.renderer.settings.render_options().raw_crop_policy;
        let Some(document) = self.current(ticket.document_id) else {
            return;
        };
        let update = match overlay {
            Some(overlay) => document.mask_overlay_ready(ticket, layer, overlay, policy),
            None => document.mask_overlay_failed(ticket),
        };
        self.mask_tint.update(update);
    }
}
