//! What the viewport draws: the engine's GPU frame without a copy, or a CPU image.
//!
//! A CPU image is uploaded to a texture on GPUI's device. Where GPUI doesn't render with wgpu
//! (macOS, Windows) there is no such device: CPU images go through GPUI's sprite atlas instead,
//! and there are no GPU frames.

use std::sync::Arc;

use gpui::{App, RenderImage};
use gpui_renderer_wgpu::ExternalImage;
use rohditor_engine::preview::DocumentPreview;

use super::clipping::Clipping;
use super::upload::upload_rgb;
use crate::atlas_image::{AtlasImage, RetiredImages};
use crate::device;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// The camera's own preview.
    Embedded,
    Cpu,
    /// The engine's texture, drawn without a copy.
    Gpu,
}

/// An image GPUI draws: a texture on its device, or pixels in its sprite atlas.
pub(super) enum Picture {
    Texture(ExternalImage),
    Atlas(AtlasImage),
}

impl Picture {
    /// Showing `view`, through the handle of the `previous` picture if it had one.
    pub(super) fn texture(
        previous: Option<Self>,
        view: wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Self {
        match previous {
            Some(Self::Texture(image)) => {
                image.update(view, width, height);
                Self::Texture(image)
            }
            _ => Self::Texture(ExternalImage::new(view, width, height)),
        }
    }

    pub(super) fn image(&self) -> &Arc<RenderImage> {
        match self {
            Self::Texture(image) => image.image(),
            Self::Atlas(image) => image.image(),
        }
    }
}

/// The displayed frame of the open photo.
pub struct Display {
    kind: FrameKind,
    picture: Picture,
    /// The texture on GPUI's device, unless the frame is in the atlas.
    view: Option<wgpu::TextureView>,
    pub width: u32,
    pub height: u32,
}

impl Display {
    /// A frame of `view`, reusing the image handle of the `previous` frame.
    fn of_texture(
        previous: Option<Self>,
        kind: FrameKind,
        view: wgpu::TextureView,
        width: u32,
        height: u32,
    ) -> Self {
        let previous = previous.map(|display| display.picture);
        Self {
            kind,
            picture: Picture::texture(previous, view.clone(), width, height),
            view: Some(view),
            width,
            height,
        }
    }

    /// A frame of packed 8-bit RGB pixels: uploaded to GPUI's device, or else put in its atlas.
    fn of_pixels(
        previous: Option<Self>,
        kind: FrameKind,
        (width, height): (usize, usize),
        rgb: &[u8],
        retired: &RetiredImages,
    ) -> Option<Self> {
        let size = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        if let Some(context) = device::shared_context() {
            let view = upload_rgb(&context, width, height, rgb)?;
            return Some(Self::of_texture(previous, kind, view, size.0, size.1));
        }
        Some(Self {
            kind,
            picture: Picture::Atlas(AtlasImage::from_rgb(width, height, rgb, retired)?),
            view: None,
            width: size.0,
            height: size.1,
        })
    }

    pub fn image(&self) -> &Arc<RenderImage> {
        self.picture.image()
    }

    /// The frame's texture on GPUI's device. `None` for a frame in the atlas.
    pub(super) const fn view(&self) -> Option<&wgpu::TextureView> {
        self.view.as_ref()
    }

    pub fn is_developed(&self) -> bool {
        self.kind != FrameKind::Embedded
    }

    /// Whether the frame is drawn straight from the engine's texture.
    pub fn is_zero_copy(&self) -> bool {
        self.kind == FrameKind::Gpu
    }

    /// Whether the frame went through GPUI's sprite atlas.
    #[cfg(test)]
    pub const fn is_in_atlas(&self) -> bool {
        matches!(self.picture, Picture::Atlas(_))
    }
}

/// Holds the displayed frame and follows the engine's, plus the before frame of a comparison.
#[derive(Default)]
pub struct DisplaySlot {
    display: Option<Display>,
    synced_generation: u64,
    /// The comparison's before. It is always a CPU image.
    before: Option<Display>,
    pub(super) clipping: Clipping,
    /// Frames in the atlas that are no longer shown.
    retired: RetiredImages,
}

impl DisplaySlot {
    pub fn get(&self) -> Option<&Display> {
        self.display.as_ref()
    }

    /// The comparison's before frame, while one is shown.
    pub const fn before(&self) -> Option<&Display> {
        self.before.as_ref()
    }

    /// Forget the frames of a closed photo, and everything else that uses the GPU.
    pub fn clear(&mut self) {
        self.display = None;
        self.synced_generation = 0;
        self.before = None;
        self.clipping.release_gpu();
    }

    /// Show packed 8-bit RGB pixels as the comparison's before.
    pub fn show_before_image(&mut self, width: usize, height: usize, rgb: &[u8]) {
        let previous = self.before.take();
        let size = (width, height);
        self.before = Display::of_pixels(previous, FrameKind::Cpu, size, rgb, &self.retired);
        if self.before.is_none() {
            log::error!("could not show a before image of {width} × {height}");
        }
    }

    /// Drop the comparison's before frame, and its texture with it.
    pub fn clear_before(&mut self) {
        self.before = None;
    }

    /// Show packed 8-bit RGB pixels.
    pub fn show_cpu_image(&mut self, kind: FrameKind, width: usize, height: usize, rgb: &[u8]) {
        let previous = self.display.take();
        let display = Display::of_pixels(previous, kind, (width, height), rgb, &self.retired);
        if display.is_none() {
            log::error!("could not show a CPU image of {width} × {height}");
        }
        self.show(display);
    }

    /// Follow the engine's GPU frame. Cheap when nothing changed.
    pub fn sync(&mut self, preview: &DocumentPreview) {
        let generation = preview.display_generation();
        if self.synced_generation == generation {
            return;
        }
        self.synced_generation = generation;
        if let Some(frame) = preview.gpu_display() {
            let previous = self.display.take();
            let (view, width, height) = (frame.view.clone(), frame.width, frame.height);
            let display = Display::of_texture(previous, FrameKind::Gpu, view, width, height);
            self.show(Some(display));
        } else if self.display.as_ref().is_some_and(Display::is_zero_copy) {
            self.show(None);
        }
    }

    pub fn toggle_clipping(&mut self) {
        self.clipping.toggle(self.display.as_ref());
    }

    /// Take the frames that are no longer shown out of GPUI's sprite atlas.
    pub fn remove_retired(&self, cx: &mut App) {
        self.retired.remove_from_atlas(cx);
    }

    fn show(&mut self, display: Option<Display>) {
        self.display = display;
        self.clipping.follow(self.display.as_ref());
    }
}
