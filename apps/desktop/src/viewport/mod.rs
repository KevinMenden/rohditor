//! The photo and the overlays on it. Drag pans, unless an overlay claims the drag; the wheel
//! zooms at the pointer, and a double click returns to fit.
//!
//! While comparing, the viewport is divided into the panes of the engine's comparison layout.
//! Both images share one zoom and pan, unless two photos are compared and unlinked. Overlays work
//! on the edit's image only. A press on one of two photos makes it the active one.

mod candidate;
mod clipping;
mod comparison;
mod crop;
mod draw;
mod headroom;
mod masks;
pub mod overlay;
mod picker;
mod retouch;
mod tone_target;
mod welcome;

use std::sync::Arc;

use gpui::{
    App, Bounds, ContentMask, Context, Corners, CursorStyle, DispatchPhase, Entity, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, RenderImage,
    Role, ScrollEvent, Window, canvas, div, point, prelude::*, px, size,
};
use rohditor_engine::open_document::OpenDocument;
use rohditor_engine::view::{
    ComparisonLayout, ComparisonMode, ImagePlacement, Pane, PhotoSide, SourceScaleFrame, ViewRect,
    ViewState, fit_scale,
};

use crate::library::Library;
use crate::session::{Display, Session};
use crate::theme::theme;
use crate::ui::test_id::TestId as _;
use clipping::ClippingOverlay;
use crop::CropOverlay;
use headroom::HeadroomOverlay;
use masks::MaskOverlay;
use overlay::{Overlay, pair};
use picker::PickerOverlay;
use retouch::RetouchOverlay;
use tone_target::ToneTargetOverlay;
use welcome::welcome;

/// Pixels per wheel line, for mice that report lines.
const LINE_HEIGHT: Pixels = px(20.0);
/// Space around a fitted photo.
const MARGIN: Pixels = px(20.0);
/// How far from the split divider a press still grabs it.
const DIVIDER_GRAB: f32 = 6.0;

pub struct Viewport {
    session: Entity<Session>,
    /// Has the marks of two photos that are compared.
    library: Entity<Library>,
    bounds: Bounds<Pixels>,
    /// Bottom to top.
    overlays: Vec<Box<dyn Overlay>>,
    drag: Option<Drag>,
    cursor: Option<CursorStyle>,
}

enum Drag {
    Pan {
        /// The pointer was last seen here.
        from: Point<Pixels>,
        /// The photo that was pressed.
        side: PhotoSide,
        /// See [`Viewport::edit_per_pixel`].
        edit_per_pixel: [f32; 2],
    },
    /// Moving the divider of a split comparison.
    Divider,
    /// Claimed by an overlay.
    Overlay {
        index: usize,
        /// What it is not told yet, which happens once per frame: mice move more often than that.
        moves: Vec<MouseMoveEvent>,
    },
}

/// Sizes in logical pixels, as `ViewState` expects them. At 100% one image pixel covers one
/// device pixel.
#[derive(Clone, Copy)]
struct Geometry {
    viewport: [f32; 2],
    image: [f32; 2],
}

impl Geometry {
    fn fit(self) -> f32 {
        fit_scale(self.viewport, self.image)
    }
}

impl Viewport {
    pub fn new(session: Entity<Session>, library: Entity<Library>, cx: &mut Context<Self>) -> Self {
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        Self {
            overlays: vec![
                Box::new(ClippingOverlay(session.clone())),
                Box::new(HeadroomOverlay(session.clone())),
                Box::new(CropOverlay(session.clone())),
                Box::new(RetouchOverlay::new(session.clone())),
                Box::new(MaskOverlay::new(session.clone())),
                Box::new(PickerOverlay(session.clone())),
                Box::new(ToneTargetOverlay(session.clone())),
            ],
            session,
            library,
            bounds: Bounds::default(),
            drag: None,
            cursor: None,
        }
    }

    /// Where the panes of the images are: the whole viewport unless comparing.
    fn layout(&self, cx: &App) -> ComparisonLayout {
        let rect = ViewRect {
            origin: pair(self.bounds.origin),
            size: [
                self.bounds.size.width.as_f32(),
                self.bounds.size.height.as_f32(),
            ],
        };
        self.session.read(cx).comparison().layout(rect)
    }

    /// The pane zoom and pan work in, with the photo's geometry in it.
    fn primary(&self, window: &Window, cx: &App) -> Option<(Pane, Geometry)> {
        let pane = self.layout(cx).primary()?;
        let display = self.session.read(cx).display()?;
        Some((pane, geometry(display, pane, window)))
    }

    /// Change the view that `side` is shown with, which is the edit's for a linked candidate.
    fn change_view(
        &mut self,
        side: PhotoSide,
        window: &Window,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut ViewState, Geometry),
    ) {
        if side == PhotoSide::Candidate && !self.session.read(cx).comparison().is_linked() {
            if let Some((_, geometry)) = self.unlinked_candidate(window, cx) {
                self.session.update(cx, |session, cx| {
                    session.change_candidate_view(|view| change(view, geometry), cx);
                });
            }
            return;
        }
        let Some((_, geometry)) = self.primary(window, cx) else {
            return;
        };
        self.session.update(cx, |session, cx| {
            if let Some(document) = session.document_mut() {
                change(&mut document.preview.view, geometry);
                cx.notify();
            }
        });
    }

    pub fn zoom_to_fit(&mut self, cx: &mut Context<Self>) {
        match self.zoomed_side(cx) {
            PhotoSide::Open => self.session.update(cx, Session::show_fit),
            PhotoSide::Candidate => self.session.update(cx, |session, cx| {
                session.show_candidate_fit(cx);
            }),
        }
    }

    /// Source resolution: the photo is rendered again at its full size. The two photos compared
    /// both are while linked, or else only the active one.
    pub fn actual_pixels(&mut self, cx: &mut Context<Self>) {
        match self.zoomed_side(cx) {
            PhotoSide::Open => self.session.update(cx, Session::show_actual_size),
            PhotoSide::Candidate => self.session.update(cx, Session::show_candidate_actual_size),
        }
    }

    /// Where the photo is in `pane`, if one is shown. The before of a comparison takes the edit's
    /// size too, so they line up even when it has another resolution.
    fn placement_in(&self, pane: Pane, window: &Window, cx: &App) -> Option<ImagePlacement> {
        let session = self.session.read(cx);
        let geometry = geometry(session.display()?, pane, window);
        let view = &session.document()?.preview.view;
        Some(view.placement(geometry.fit(), pane.area.center(), geometry.image))
    }

    /// Where the photo is in the pane zoom and pan work in, if one is shown.
    fn placement(&self, window: &Window, cx: &App) -> Option<ImagePlacement> {
        self.placement_in(self.layout(cx).primary()?, window, cx)
    }

    /// Where the edit's photo is, if `position` is on the edit's visible part: overlays only
    /// work there.
    fn overlay_photo(
        &self,
        position: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<ImagePlacement> {
        let after = self.layout(cx).after?;
        after
            .visible
            .contains(pair(position))
            .then(|| self.placement_in(after, window, cx))
            .flatten()
    }

    fn near_divider(&self, position: Point<Pixels>, cx: &App) -> bool {
        self.layout(cx)
            .divider
            .is_some_and(|divider| divider.distance(pair(position)) <= DIVIDER_GRAB)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.end_drag(window, cx);
        let side = self.side_at(pair(event.position), cx);
        self.session
            .update(cx, |session, cx| session.activate_side(side, cx));
        if self.placement(window, cx).is_none() {
            return;
        }
        if self.near_divider(event.position, cx) {
            self.drag = Some(Drag::Divider);
            return;
        }
        // The topmost overlay comes first.
        let photo = self.overlay_photo(event.position, window, cx);
        let claimed = photo.and_then(|photo| {
            (0..self.overlays.len())
                .rev()
                .find(|&index| self.overlays[index].press(event, photo, window, cx))
        });
        if let Some(index) = claimed {
            self.drag = Some(Drag::Overlay {
                index,
                moves: Vec::new(),
            });
            return;
        }
        self.drag = Some(Drag::Pan {
            from: event.position,
            side,
            edit_per_pixel: self.edit_per_pixel(pair(event.position), window, cx),
        });
        if event.click_count == 2 {
            self.zoom_to_fit(cx);
        }
    }

    /// The pointer moved anywhere in the window.
    fn drag_to(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !event.dragging() {
            // Also a release the window never saw.
            self.end_drag(window, cx);
            return;
        }
        match &mut self.drag {
            Some(Drag::Pan {
                from,
                side,
                edit_per_pixel,
            }) => {
                let side = *side;
                let moved = pair(event.position - *from);
                let delta = [0, 1].map(|axis| moved[axis] * edit_per_pixel[axis]);
                *from = event.position;
                self.change_view(side, window, cx, |view, geometry| {
                    view.pan_by(geometry.fit(), geometry.viewport, geometry.image, delta);
                });
            }
            Some(Drag::Divider) => {
                let viewport = self.layout(cx).after.map(|pane| pane.area);
                if let Some(viewport) = viewport {
                    let point = pair(event.position);
                    self.session
                        .update(cx, |session, cx| session.move_divider(viewport, point, cx));
                }
            }
            Some(Drag::Overlay { moves, .. }) => {
                moves.push(event.clone());
                if moves.len() == 1 {
                    cx.on_next_frame(window, Self::continue_drag);
                }
            }
            None => {}
        }
    }

    /// Tell the overlay that claimed the drag how the pointer moved.
    fn continue_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Drag::Overlay { index, moves }) = &mut self.drag else {
            return;
        };
        let (index, moves) = (*index, std::mem::take(moves));
        if !moves.is_empty()
            && let Some(photo) = self
                .layout(cx)
                .after
                .and_then(|after| self.placement_in(after, window, cx))
        {
            self.overlays[index].drag(&moves, photo, window, cx);
        }
    }

    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.continue_drag(window, cx);
        if let Some(Drag::Overlay { index, .. }) = self.drag.take() {
            self.overlays[index].release(window, cx);
        }
    }

    /// Follow the pointer, with the cursor of the overlay under it.
    fn hover(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        let cursor = if self.near_divider(event.position, cx) {
            Some(CursorStyle::ResizeLeftRight)
        } else {
            self.overlay_photo(event.position, window, cx)
                .and_then(|photo| {
                    let mut topmost = self.overlays.iter().rev();
                    topmost.find_map(|overlay| overlay.cursor(event.position, photo, cx))
                })
        };
        let follows = self.overlays.iter().any(|one| one.follows_pointer(cx));
        if self.cursor != cursor || follows {
            self.cursor = cursor;
            cx.notify();
        }
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The positions so far are on the photo as it is still shown.
        self.continue_drag(window, cx);
        let delta = event.delta.pixel_delta(LINE_HEIGHT).y;
        if let Some(photo) = self.overlay_photo(event.position, window, cx) {
            let mut topmost = self.overlays.iter_mut().rev();
            if topmost.any(|one| one.scroll(delta / LINE_HEIGHT, event.modifiers, photo, cx)) {
                return;
            }
        }
        let position = pair(event.position);
        let Some(pane) = self.layout(cx).pane_at(position) else {
            return;
        };
        let center = pane.area.center();
        let edit_per_pixel = self.edit_per_pixel(position, window, cx);
        let pointer = [0, 1].map(|axis| (position[axis] - center[axis]) * edit_per_pixel[axis]);
        let amount = delta.as_f32();
        let side = self.side_at(position, cx);
        self.change_view(side, window, cx, |view, geometry| {
            view.zoom_by(
                geometry.fit(),
                geometry.viewport,
                geometry.image,
                Some(pointer),
                amount,
            );
        });
    }

    fn paint(&mut self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.bounds = bounds;
        let layout = self.layout(cx);
        let session = self.session.read(cx);
        let before = layout.before.and_then(|pane| {
            let photo = match session.candidate() {
                Some(_) => self.candidate_placement(pane, window, cx),
                None => self.placement_in(pane, window, cx),
            };
            Some((pane, photo?, session.before_display()?))
        });
        let after = layout.after.and_then(|pane| {
            let photo = self.placement_in(pane, window, cx)?;
            Some((pane, photo, session.display()?))
        });
        for (pane, photo, display) in [before, after].into_iter().flatten() {
            paint_photo(window, pane, photo, Arc::clone(display.image()));
        }
        // Overlays are about the edit: they stay on its part of the viewport.
        let Some(after) = layout.after else {
            return;
        };
        let Some(photo) = self.placement_in(after, window, cx) else {
            return;
        };
        window.with_content_mask(Some(visible_mask(after)), |window| {
            for overlay in &self.overlays {
                overlay.paint(photo, window, cx);
            }
        });
    }

    /// How large the photo that the zoom commands change is shown.
    pub fn zoom(&self, window: &Window, cx: &App) -> Option<Zoom> {
        let session = self.session.read(cx);
        let (document, display, view, geometry, whole) = match self.zoomed_side(cx) {
            PhotoSide::Open => {
                let document = session.document()?;
                let display = session.display()?;
                // The camera's own preview is not cropped either.
                let whole = document.preview.full_frame_shown() || !display.is_developed();
                let (_, geometry) = self.primary(window, cx)?;
                (document, display, document.preview.view, geometry, whole)
            }
            PhotoSide::Candidate => {
                let (view, geometry) = self.unlinked_candidate(window, cx)?;
                let display = session.before_display()?;
                (session.candidate()?, display, view, geometry, false)
            }
        };
        let photo = session.output_geometry(document)?;
        let (width, height) = if whole {
            photo.full_dimensions()
        } else {
            photo.output_dimensions()
        };
        Some(Zoom {
            fit: view.is_fit(),
            scale: view.photo_scale(
                geometry.fit(),
                display.width.max(display.height) as f32,
                width.max(height) as f32,
            ),
        })
    }
}

/// How large a photo is shown, for the status bar.
#[derive(Debug, Clone, Copy)]
pub struct Zoom {
    /// The whole photo is fitted into the viewport.
    pub fit: bool,
    /// A share of the photo's own pixels, whatever the resolution of the shown preview.
    scale: f32,
}

impl Zoom {
    pub fn label(self) -> String {
        let percent = format!("{:.0}%", self.scale * 100.0);
        if self.fit {
            format!("Fit {percent}")
        } else {
            percent
        }
    }

    /// One photo pixel covers one device pixel.
    pub fn is_actual_size(self) -> bool {
        !self.fit && (self.scale - 1.0).abs() < 1.0e-3
    }
}

/// What the label of the candidate says after its name, when it isn't shown as it should be.
fn candidate_note(
    open: &OpenDocument,
    candidate: &OpenDocument,
    shown: bool,
) -> Option<&'static str> {
    if candidate.error.is_some() {
        Some("could not be opened")
    } else if !shown {
        Some("opening…")
    } else {
        match open.candidate_source_scale()? {
            // So that the enlarged fitted preview isn't taken for a photo that is out of focus.
            SourceScaleFrame::Awaited => Some("loading 1:1…"),
            SourceScaleFrame::Refused => Some("no 1:1 view, shown softer"),
            SourceScaleFrame::Shown => None,
        }
    }
}

/// The photo's geometry when fitted into `pane`, with a margin around it.
fn geometry(display: &Display, pane: Pane, window: &Window) -> Geometry {
    let scale = window.scale_factor();
    let margin = MARGIN.as_f32() * 2.0;
    Geometry {
        viewport: pane.area.size.map(|extent| (extent - margin).max(1.0)),
        image: [display.width as f32 / scale, display.height as f32 / scale],
    }
}

/// Clips drawing to the part of the viewport the pane may draw in.
fn visible_mask(pane: Pane) -> ContentMask<Pixels> {
    ContentMask {
        bounds: rect_bounds(pane.visible.origin, pane.visible.size),
    }
}

/// Draw `image` at `photo`, cut to the pane's visible part. The image is always placed whole
/// and clipped, so the two sides of a split meet exactly at the divider.
fn paint_photo(window: &mut Window, pane: Pane, photo: ImagePlacement, image: Arc<RenderImage>) {
    let target = bounds_of(photo);
    window.with_content_mask(Some(visible_mask(pane)), |window| {
        if let Err(error) = window.paint_image(target, target, Corners::default(), image, 0, false)
        {
            log::error!("could not paint the preview: {error:#}");
        }
    });
}

/// Where the photo is, in the window.
fn bounds_of(photo: ImagePlacement) -> Bounds<Pixels> {
    rect_bounds(photo.origin, photo.size)
}

/// A rectangle in the window.
fn rect_bounds(origin: [f32; 2], extent: [f32; 2]) -> Bounds<Pixels> {
    let [x, y] = origin.map(px);
    let [width, height] = extent.map(px);
    Bounds::new(point(x, y), size(width, height))
}

/// Follow the pointer wherever it goes while a drag lasts.
fn follow_drag(viewport: Entity<Viewport>, window: &mut Window) {
    let moved = viewport.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture {
            moved.update(cx, |viewport, cx| viewport.drag_to(event, window, cx));
        }
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            viewport.update(cx, |viewport, cx| viewport.end_drag(window, cx));
        }
    });
}

impl Render for Viewport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = theme();
        let viewport = cx.entity();
        let session = self.session.read(cx);
        let empty = session.document().is_none();
        let opening = session.display().is_none() && !empty;
        let marks = match session.document().zip(session.candidate()) {
            Some((open, candidate)) => {
                let library = self.library.read(cx);
                let marks_of =
                    |photo: &rohditor_sidecar::PhotoId| library.marks_of(photo).unwrap_or_default();
                Some(comparison::photo_marks(
                    candidate,
                    candidate_note(open, candidate, session.before_display().is_some()),
                    open,
                    session.comparison().active_side(),
                    marks_of,
                ))
            }
            None => comparison::marks(session.comparison(), session.before_baseline())
                .filter(|_| !empty),
        };
        let headroom_legend = (!empty
            && session.hdr_headroom_shown()
            && session.hdr_headroom_image().is_some()
            && session.comparison().mode() != Some(ComparisonMode::Before))
        .then(|| headroom::legend(session.hdr_headroom_stops()));
        div()
            .id("viewport")
            .role(Role::Image)
            .aria_label("Photo")
            .relative()
            .flex_1()
            .min_h_0()
            .bg(if empty { theme.editor } else { theme.viewport })
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::hover))
            // What is drawn at the pointer leaves with it.
            .on_hover(cx.listener(|_, _, _, cx| cx.notify()))
            .when_some(self.cursor, |view, cursor| view.cursor(cursor))
            .on_scroll(cx.listener(Self::scroll))
            .test_id("viewport")
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        viewport.update(cx, |viewport, cx| viewport.paint(bounds, window, cx));
                        follow_drag(viewport, window);
                    },
                )
                .size_full(),
            )
            .children(marks)
            .children(headroom_legend)
            .when(empty, |view| view.child(welcome()))
            .when(opening, |view| {
                view.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.faint)
                        .child("Opening…"),
                )
            })
    }
}

#[cfg(test)]
impl Viewport {
    pub fn push_overlay(&mut self, overlay: Box<dyn Overlay>, cx: &mut Context<Self>) {
        self.overlays.push(overlay);
        cx.notify();
    }
}
