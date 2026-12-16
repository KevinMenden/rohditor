//! Draws the HDR headroom overlay over the photo and the stop-band legend over the viewport.

use std::sync::Arc;

use gpui::{App, Corners, Div, Entity, ParentElement, Styled, Window, div, px, rgb};
use rohditor_engine::headroom_overlay::active_bands;
use rohditor_engine::view::ImagePlacement;

use super::bounds_of;
use super::overlay::Overlay;
use crate::session::Session;
use crate::theme::{SMALL_FONT_SIZE, theme};
use crate::ui::test_id::TestId as _;

pub struct HeadroomOverlay(pub Entity<Session>);

impl Overlay for HeadroomOverlay {
    fn paint(&self, photo: ImagePlacement, window: &mut Window, cx: &mut App) {
        let Some(image) = self.0.read(cx).hdr_headroom_image().map(Arc::clone) else {
            return;
        };
        let target = bounds_of(photo);
        if let Err(error) = window.paint_image(target, target, Corners::default(), image, 0, false)
        {
            log::error!("could not paint the HDR headroom overlay: {error:#}");
        }
    }
}

/// Compact bottom-left legend showing the active headroom stop bands in stops above diffuse white.
pub fn legend(stops: u8) -> Div {
    let theme = theme();
    div()
        .absolute()
        .bottom(px(10.0))
        .left(px(10.0))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded_sm()
        .bg(theme.editor.opacity(0.82))
        .border_1()
        .border_color(theme.border)
        .text_size(SMALL_FONT_SIZE)
        .text_color(theme.text)
        .test_id("hdr-headroom-legend")
        .child(div().text_color(theme.muted).child("HDR"))
        .children(active_bands(stops).iter().map(|band| {
            let [r, g, b, _] = band.rgba;
            let color = rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(div().size(px(8.0)).rounded(px(2.0)).bg(color))
                .child(band.label)
        }))
}
