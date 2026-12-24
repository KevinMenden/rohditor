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

/// Pixels around the tint that repeat its edge.
pub const TINT_BORDER: usize = 1;

/// The tint to draw over the photo.
pub struct ShownTint<'a> {
    pub image: &'a Arc<RenderImage>,
    /// The size of the tint in pixels, without its border of [`TINT_BORDER`].
    pub size: [usize; 2],
}

/// On GPUI's device, or else in its sprite atlas.
///
/// The image is the tint with a border of [`TINT_BORDER`] pixels around it, to draw outside of
/// the photo. The atlas packs small images side by side and is sampled smoothly, so without one
/// the edges of the tint would mix with the images beside it.
#[derive(Default)]
pub(super) struct MaskTint {
    picture: Option<Picture>,
    /// Of the tint in the picture, without its border.
    size: [usize; 2],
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
        self.size = [width, height];
        self.picture = Self::picture(
            previous,
            width + 2 * TINT_BORDER,
            height + 2 * TINT_BORDER,
            &with_border(width, height, &tint_pixels(alpha.data())),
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

/// These rows of `width` pixels with [`TINT_BORDER`] pixels around them that repeat the edge.
fn with_border(width: usize, height: usize, pixels: &[[u8; 4]]) -> Vec<[u8; 4]> {
    let inside = |at: usize, length: usize| at.saturating_sub(TINT_BORDER).min(length - 1);
    (0..height + 2 * TINT_BORDER)
        .flat_map(|y| {
            let row = &pixels[inside(y, height) * width..][..width];
            (0..width + 2 * TINT_BORDER).map(move |x| row[inside(x, width)])
        })
        .collect()
}

impl Session {
    /// The tint to draw over the photo.
    pub fn mask_tint(&self) -> Option<ShownTint<'_>> {
        // Not while the photo is shown without its crop, which the tint has.
        self.tool_geometry()?;
        let shown = self.document()?.shows_mask_tint(self.masks()?);
        let picture = self.mask_tint.picture.as_ref().filter(|_| shown)?;
        Some(ShownTint {
            image: picture.image(),
            size: self.mask_tint.size,
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_border_repeats_the_edge() {
        let [a, b, c, d, e, f] = [1, 2, 3, 4, 5, 6].map(|value| [255, 0, 0, value]);
        #[rustfmt::skip]
        let expected = [
            a, a, b, c, c,
            a, a, b, c, c,
            d, d, e, f, f,
            d, d, e, f, f,
        ];
        assert_eq!(with_border(3, 2, &[a, b, c, d, e, f]), expected);
    }
}
