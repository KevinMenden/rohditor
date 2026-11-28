//! What the viewport draws: the engine's GPU frame without a copy, or an uploaded CPU image.

use std::sync::Arc;

use gpui::RenderImage;
use gpui_wgpu::ExternalImage;
use rohditor_engine::preview::{ComparisonPreview, DocumentPreview};

use super::clipping::Clipping;
use super::upload::upload_rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind {
    /// The camera's own preview.
    Embedded,
    Cpu,
    /// The engine's texture, drawn without a copy.
    Gpu,
}

/// The displayed frame of the open photo.
pub struct Display {
    kind: FrameKind,
    image: ExternalImage,
    view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl Display {
    pub fn image(&self) -> &Arc<RenderImage> {
        self.image.image()
    }

    pub(super) const fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    pub fn is_developed(&self) -> bool {
        self.kind != FrameKind::Embedded
    }

    /// Whether the frame is drawn straight from the engine's texture.
    pub fn is_zero_copy(&self) -> bool {
        self.kind == FrameKind::Gpu
    }
}

/// One displayed frame that follows a preview lane of the engine.
#[derive(Default)]
struct Frame {
    display: Option<Display>,
    synced_generation: u64,
}

impl Frame {
    fn show_cpu_image(&mut self, kind: FrameKind, width: usize, height: usize, rgb: &[u8]) {
        match upload_rgb(width, height, rgb) {
            Some(view) => self.show(kind, view, width as u32, height as u32),
            None => {
                log::error!("could not show a CPU image of {width} × {height}");
                self.display = None;
            }
        }
    }

    /// Follow the lane's GPU frame. Returns whether the shown frame changed.
    fn sync(&mut self, preview: &DocumentPreview) -> bool {
        let generation = preview.display_generation();
        if self.synced_generation == generation {
            return false;
        }
        self.synced_generation = generation;
        if let Some(frame) = preview.gpu_display() {
            let view = frame.view.clone();
            self.show(FrameKind::Gpu, view, frame.width, frame.height);
        } else if self.display.as_ref().is_some_and(Display::is_zero_copy) {
            self.display = None;
        }
        true
    }

    fn show(&mut self, kind: FrameKind, view: wgpu::TextureView, width: u32, height: u32) {
        let image = match self.display.take() {
            Some(Display { image, .. }) => {
                image.update(view.clone(), width, height);
                image
            }
            None => ExternalImage::new(view.clone(), width, height),
        };
        self.display = Some(Display {
            kind,
            image,
            view,
            width,
            height,
        });
    }
}

/// Holds the displayed frame and follows the engine's, plus the reference frame of a
/// before/after comparison.
#[derive(Default)]
pub struct DisplaySlot {
    edited: Frame,
    reference: Frame,
    pub(super) clipping: Clipping,
}

impl DisplaySlot {
    pub fn get(&self) -> Option<&Display> {
        self.edited.display.as_ref()
    }

    /// The comparison's reference frame, while one is shown.
    pub fn reference(&self) -> Option<&Display> {
        self.reference.display.as_ref()
    }

    /// Forget the frame of a closed photo, and everything else that uses the GPU.
    pub fn clear(&mut self) {
        self.edited = Frame::default();
        self.reference = Frame::default();
        self.clipping.release_gpu();
    }

    /// Show the comparison's CPU reference frame.
    pub fn show_reference_image(&mut self, width: usize, height: usize, rgb: &[u8]) {
        self.reference
            .show_cpu_image(FrameKind::Cpu, width, height, rgb);
    }

    /// Follow the comparison's GPU reference frame, or drop it when not comparing.
    pub fn sync_reference(&mut self, comparison: Option<&ComparisonPreview>) {
        match comparison {
            Some(comparison) => {
                self.reference.sync(comparison.preview());
            }
            None => self.reference = Frame::default(),
        }
    }

    /// Show packed 8-bit RGB pixels.
    pub fn show_cpu_image(&mut self, kind: FrameKind, width: usize, height: usize, rgb: &[u8]) {
        self.edited.show_cpu_image(kind, width, height, rgb);
        self.clipping.follow(self.edited.display.as_ref());
    }

    /// Follow the engine's GPU frame. Cheap when nothing changed.
    pub fn sync(&mut self, preview: &DocumentPreview) {
        if self.edited.sync(preview) {
            self.clipping.follow(self.edited.display.as_ref());
        }
    }

    pub fn toggle_clipping(&mut self) {
        self.clipping.toggle(self.edited.display.as_ref());
    }
}
