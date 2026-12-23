//! Preview-resolution HDR headroom overlay: shows where the extended rendition exceeds diffuse white.

use std::sync::Arc;

use gpui::{App, Context, RenderImage};
use rohditor_core::{HDR_HEADROOM_STOPS_MAX, HDR_HEADROOM_STOPS_MIN, HeadroomMap};
use rohditor_engine::document::PreviewTicket;
use rohditor_engine::headroom_overlay::headroom_overlay_pixels;
use rohditor_engine::open_document::{HeadroomUpdate, OpenDocument};

use super::Session;
use super::display::{Display, Picture};
use super::upload::upload_rgba;
use crate::atlas_image::{AtlasImage, RetiredImages};
use crate::device;

/// On GPUI's device, or else in its sprite atlas.
#[derive(Default)]
pub(super) struct Headroom {
    shown: bool,
    picture: Option<Picture>,
    retired: RetiredImages,
}

impl Headroom {
    fn update(&mut self, update: HeadroomUpdate) {
        match update {
            HeadroomUpdate::Keep => {}
            HeadroomUpdate::Clear => self.clear(),
            HeadroomUpdate::Show(map) => self.show(&map),
        }
    }

    fn show(&mut self, map: &HeadroomMap) {
        let (width, height) = (map.width(), map.height());
        let previous = self.picture.take();
        let pixels = headroom_overlay_pixels(map);
        self.picture = Self::picture(previous, width, height, &pixels, &self.retired);
        if self.picture.is_none() {
            log::error!("could not show an HDR headroom overlay of {width} × {height}");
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

    /// Release the GPU texture or atlas image; preserves `self.shown` across photo switches.
    pub fn clear(&mut self) {
        self.picture = None;
    }

    /// Take overlays that are no longer shown out of GPUI's sprite atlas.
    pub fn remove_retired(&self, cx: &mut App) {
        self.retired.remove_from_atlas(cx);
    }
}

impl Session {
    pub const fn hdr_headroom_shown(&self) -> bool {
        self.headroom.shown
    }

    pub const fn hdr_headroom_stops(&self) -> u8 {
        self.export_options.hdr_headroom_stops
    }

    /// The HDR headroom overlay image to draw over the developed photo.
    pub fn hdr_headroom_image(&self) -> Option<&Arc<RenderImage>> {
        if !self.headroom.shown
            || !self.display().is_some_and(Display::is_developed)
            || !self
                .document()
                .is_some_and(OpenDocument::shows_headroom_overlay)
        {
            return None;
        }
        self.headroom.picture.as_ref().map(Picture::image)
    }

    pub fn toggle_hdr_headroom(&mut self, cx: &mut Context<Self>) {
        self.headroom.shown = !self.headroom.shown;
        self.refresh_headroom_overlay();
        self.remove_retired_images(cx);
        cx.notify();
    }

    pub fn set_hdr_headroom_stops(&mut self, stops: u8, cx: &mut Context<Self>) {
        let stops = stops.clamp(HDR_HEADROOM_STOPS_MIN, HDR_HEADROOM_STOPS_MAX);
        if self.export_options.hdr_headroom_stops == stops {
            return;
        }
        self.export_options.hdr_headroom_stops = stops;
        self.refresh_headroom_overlay();
        self.remove_retired_images(cx);
        cx.notify();
    }

    /// Keep the headroom overlay in sync with the open document, recipe, and headroom ceiling.
    pub(super) fn refresh_headroom_overlay(&mut self) {
        let Some(document) = self.document.as_mut() else {
            self.headroom.clear();
            return;
        };
        let options = self.renderer.preview_options();
        let update = document.refresh_headroom_overlay_with_plugins(
            &self.renderer.coordinator,
            self.headroom.shown,
            self.export_options.hdr_headroom_stops,
            options,
            self.renderer.plugins().clone(),
        );
        self.headroom.update(update);
    }

    pub(super) fn headroom_overlay_ready(
        &mut self,
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        overlay: HeadroomMap,
    ) {
        let Some(document) = self.current(ticket.document_id) else {
            return;
        };
        let update = document.headroom_overlay_ready(ticket, headroom_stops, full_frame, overlay);
        self.headroom.update(update);
    }

    pub(super) fn headroom_overlay_failed(
        &mut self,
        ticket: PreviewTicket,
        headroom_stops: u8,
        full_frame: bool,
        message: &str,
    ) {
        let Some(document) = self.current(ticket.document_id) else {
            return;
        };
        let update = document.headroom_overlay_failed(ticket, headroom_stops, full_frame, message);
        self.headroom.update(update);
    }
}
