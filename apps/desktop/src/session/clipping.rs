//! The clipping overlay: a tint over the displayed frame's clipped pixels.
//!
//! A view aid only: it is not saved and never reaches the recipe or an export. The setting stays
//! for the next photo.
//!
//! It is rendered on the GPU from the displayed frame's texture. On GPUI's device it is drawn
//! without a copy. Where GPUI doesn't render with wgpu, the engine renders it with each copied
//! GPU frame on its own device and reads it back with the frame ([`DisplaySlot::show_copy`]);
//! CPU frames, which are in the atlas there, get no overlay.
//!
//! [`DisplaySlot::show_copy`]: super::display::DisplaySlot::show_copy

use std::sync::Arc;

use gpui::{Context, RenderImage};
use rohditor_engine::preview::WgpuContext;
use rohditor_gpu::{ClippingTints, GpuClippingOverlay};

use super::Session;
use super::display::{Display, Picture};
use crate::atlas_image::{AtlasImage, RetiredImages};
use crate::device;

/// Blown highlights red, crushed shadows blue.
const TINTS: ClippingTints = ClippingTints {
    highlight: [1.0, 0.24, 0.24, 0.75],
    shadow: [0.24, 0.45, 1.0, 0.75],
};

#[derive(Default)]
pub struct Clipping {
    shown: bool,
    overlay: Option<GpuClippingOverlay>,
    picture: Option<Picture>,
}

impl Clipping {
    pub fn image(&self) -> Option<&Arc<RenderImage>> {
        self.picture.as_ref().map(Picture::image)
    }

    /// Follow a new frame, or the disappearance of the last one.
    pub fn follow(&mut self, display: Option<&Display>) {
        // The embedded preview is the camera's picture, not the one being judged.
        let display = display.filter(|display| self.shown && display.is_developed());
        // A frame in the atlas has no texture on GPUI's device to tint. A copied GPU frame
        // brings its overlay along (`show_copy`).
        let Some((display, frame)) = display.and_then(|display| Some((display, display.view()?)))
        else {
            self.picture = None;
            return;
        };
        if self.overlay.is_none() {
            self.overlay = device::shared_context()
                .map(|gpu| GpuClippingOverlay::new(&gpu.device, &gpu.queue, TINTS));
        }
        let Some(overlay) = self.overlay.as_mut() else {
            return;
        };
        let (width, height) = (display.width, display.height);
        let view = overlay.render(frame, width, height);
        self.picture = Some(Picture::texture(self.picture.take(), view, width, height));
    }

    /// The overlay to render with the next copy of a GPU frame, on the engine's device `gpu`.
    /// `None` while the overlay is hidden.
    pub fn overlay_for_copies(&mut self, gpu: &WgpuContext) -> Option<&mut GpuClippingOverlay> {
        if !self.shown {
            return None;
        }
        Some(
            self.overlay
                .get_or_insert_with(|| GpuClippingOverlay::new(&gpu.device, &gpu.queue, TINTS)),
        )
    }

    /// Show the overlay read back with a copied GPU frame of `size`.
    pub fn show_copy(
        &mut self,
        (width, height): (usize, usize),
        rgba: Option<&[u8]>,
        retired: &RetiredImages,
    ) {
        let rgba = rgba.filter(|_| self.shown);
        self.picture = rgba.and_then(|rgba| {
            let pixels = rgba.as_chunks::<4>().0;
            AtlasImage::from_rgba(width, height, pixels, retired).map(Picture::Atlas)
        });
    }

    pub fn toggle(&mut self, display: Option<&Display>) {
        self.shown = !self.shown;
        if !self.shown {
            self.release_gpu();
        }
        self.follow(display);
    }

    /// Let go of the GPU.
    pub fn release_gpu(&mut self) {
        self.overlay = None;
        self.picture = None;
    }
}

impl Session {
    pub fn clipping_shown(&self) -> bool {
        self.display.clipping.shown
    }

    /// Whether the overlay can be shown: it needs GPUI's device, or GPU frames shown as copies.
    pub fn clipping_available(&self) -> bool {
        device::shared_context().is_some()
            || (self.display.copies() && self.renderer.runtime().gpu().is_some())
    }

    /// The tint to draw over the displayed frame.
    pub fn clipping_image(&self) -> Option<&Arc<RenderImage>> {
        self.display.clipping.image()
    }

    pub fn toggle_clipping(&mut self, cx: &mut Context<Self>) {
        if !self.clipping_available() {
            return;
        }
        self.display.toggle_clipping();
        if self.display.copies() {
            // The overlay comes with the next copy of the frame.
            self.tick(cx);
        }
        cx.notify();
    }
}
