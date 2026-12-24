//! Toolkit-neutral zoom and pan state of the image viewport.
//!
//! Geometry is plain `f32` pairs (`[x, y]`) in logical pixels, so any frontend
//! can drive it from its own input events. Positions are relative to the
//! viewport's center: a `pan` of `[0, 0]` shows the image centered.

mod comparison;

pub use comparison::{
    CandidateFrame, ComparisonLayout, ComparisonMode, ComparisonView, Divider, Pane, PhotoSide,
    SourceScaleFrame, ViewRect,
};

use crate::preview::PreviewSource;

/// Smallest scale [`fit_scale`] returns, so a tiny viewport never collapses the image.
const MIN_FIT_SCALE: f32 = 0.01;
/// Zoom limits of the wheel/pinch gesture.
const ZOOM_RANGE: (f32, f32) = (0.03, 16.0);
/// Zoom change per scroll unit (exponential).
const ZOOM_PER_SCROLL: f32 = 0.002;

type Pair = [f32; 2];

/// Scale at which an image of `image` pixels fits entirely inside `viewport`.
pub fn fit_scale(viewport: Pair, image: Pair) -> f32 {
    if image[0] <= 0.0 || image[1] <= 0.0 {
        return 1.0;
    }
    (viewport[0] / image[0])
        .min(viewport[1] / image[1])
        .max(MIN_FIT_SCALE)
}

/// Where the image is on screen: maps pointer positions to image positions and back.
///
/// Screen positions are logical pixels in whatever system the frontend placed the image in.
/// Image positions are normalized, `0..1` over the image as displayed (oriented and cropped),
/// which is what the editing tools work in. They may lie outside that range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImagePlacement {
    /// Top-left corner.
    pub origin: Pair,
    pub size: Pair,
}

impl ImagePlacement {
    pub fn to_image(self, screen: Pair) -> (f64, f64) {
        let along = |axis: usize| f64::from((screen[axis] - self.origin[axis]) / self.size[axis]);
        (along(0), along(1))
    }

    /// Like [`Self::to_image`], for the nearest position on the image.
    pub fn to_image_clamped(self, screen: Pair) -> (f64, f64) {
        let (x, y) = self.to_image(screen);
        (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
    }

    pub fn to_screen(self, image: (f64, f64)) -> Pair {
        [
            self.origin[0] + image.0 as f32 * self.size[0],
            self.origin[1] + image.1 as f32 * self.size[1],
        ]
    }

    pub fn contains(self, screen: Pair) -> bool {
        (0..2).all(|axis| {
            let offset = screen[axis] - self.origin[axis];
            (0.0..=self.size[axis]).contains(&offset)
        })
    }
}

/// An image and the scale that fits it into its pane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittedImage {
    pub size: Pair,
    pub fit_scale: f32,
}

/// Whether the viewport fits the image or shows it at an explicit zoom, plus
/// the pan offset of the image center from the viewport center.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewState {
    fit: bool,
    zoom: f32,
    pan: Pair,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            fit: true,
            zoom: 1.0,
            pan: [0.0, 0.0],
        }
    }
}

impl ViewState {
    /// Fit the whole image into the viewport.
    pub fn fit(&mut self) {
        self.fit = true;
        self.pan = [0.0, 0.0];
    }

    /// Show one image pixel per logical pixel, centered.
    pub fn actual_size(&mut self) {
        self.fit = false;
        self.zoom = 1.0;
        self.pan = [0.0, 0.0];
    }

    /// A source-scale frame arrived: enter 1:1 unless one was already shown, so
    /// a refresh keeps the user's zoom and pan.
    pub fn source_scale_frame_ready(&mut self, previous_source: Option<PreviewSource>) {
        if !previous_source.is_some_and(PreviewSource::is_source_scale) {
            self.actual_size();
        }
    }

    pub const fn is_fit(&self) -> bool {
        self.fit
    }

    pub fn is_actual_size(&self) -> bool {
        !self.fit && (self.zoom - 1.0).abs() <= f32::EPSILON * 4.0
    }

    /// The scale to draw at: the fit scale in fit mode, the explicit zoom otherwise.
    pub const fn scale(&self, fit_scale: f32) -> f32 {
        if self.fit { fit_scale } else { self.zoom }
    }

    /// How large the photo is shown, as a share of its own pixels: at 1, one photo pixel covers
    /// one device pixel. The shown image may be a smaller preview of the photo; `image_long_edge`
    /// is its long edge and `photo_long_edge` that of the photo, both in pixels.
    pub fn photo_scale(&self, fit_scale: f32, image_long_edge: f32, photo_long_edge: f32) -> f32 {
        self.scale(fit_scale) * (image_long_edge / photo_long_edge)
    }

    /// Offset of the image center from the viewport center.
    pub const fn pan(&self) -> Pair {
        self.pan
    }

    /// The view that shows the same part of the image `to` as this view shows of `from`: the
    /// same zoom relative to fit, and the same place relative to the displayed size.
    pub fn shown_on(self, from: FittedImage, to: FittedImage) -> Self {
        if self.fit {
            return self;
        }
        // The ratios are exactly 1 for equal images, which then get an identical view.
        let zoom = self.zoom * (to.fit_scale / from.fit_scale);
        let pan = [0, 1].map(|axis| {
            let shown = from.size[axis] * self.zoom;
            if shown > 0.0 {
                self.pan[axis] * (to.size[axis] * zoom / shown)
            } else {
                self.pan[axis]
            }
        });
        Self {
            fit: false,
            zoom,
            pan,
        }
    }

    /// Keep showing the same when the image is replaced by one of another resolution, whose long
    /// edge is `factor` times as long.
    fn image_resized(&mut self, factor: f32) {
        self.zoom /= factor;
    }

    /// Show the same place, relative to the displayed size, when that becomes `factor` times as
    /// large along each axis.
    fn scale_pan(&mut self, factor: Pair) {
        self.pan = [0, 1].map(|axis| self.pan[axis] * factor[axis]);
    }

    /// Where an image of `image_size` pixels is in a viewport centered at `viewport_center`.
    pub fn placement(
        &self,
        fit_scale: f32,
        viewport_center: Pair,
        image_size: Pair,
    ) -> ImagePlacement {
        let size = image_size.map(|extent| extent * self.scale(fit_scale));
        ImagePlacement {
            origin: [0, 1].map(|axis| viewport_center[axis] + self.pan[axis] - size[axis] * 0.5),
            size,
        }
    }

    /// Drag the image by `delta`. Leaves fit mode at the current fit scale.
    pub fn pan_by(&mut self, fit_scale: f32, viewport_size: Pair, image_size: Pair, delta: Pair) {
        if self.fit {
            self.fit = false;
            self.zoom = fit_scale;
        }
        self.pan[0] += delta[0];
        self.pan[1] += delta[1];
        self.clamp_pan(viewport_size, image_size);
    }

    /// Zoom by a scroll amount, keeping the image point under `pointer` fixed.
    /// `pointer` is relative to the viewport center; it anchors the zoom only
    /// while it is over the image, otherwise the image center stays put.
    pub fn zoom_by(
        &mut self,
        fit_scale: f32,
        viewport_size: Pair,
        image_size: Pair,
        pointer: Option<Pair>,
        scroll_delta: f32,
    ) {
        let old_scale = self.scale(fit_scale);
        let old_center = self.pan;
        let half = [
            image_size[0] * old_scale * 0.5,
            image_size[1] * old_scale * 0.5,
        ];
        let anchor = pointer
            .filter(|p| {
                (p[0] - old_center[0]).abs() <= half[0] && (p[1] - old_center[1]).abs() <= half[1]
            })
            .unwrap_or(old_center);
        self.fit = false;
        self.zoom =
            (old_scale * (scroll_delta * ZOOM_PER_SCROLL).exp()).clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);

        // Keep the same image-space point below the pointer as the scale changes.
        // `pan` moves the displayed image center relative to the viewport center.
        let scale_ratio = self.zoom / old_scale;
        self.pan[0] += (anchor[0] - old_center[0]) * (1.0 - scale_ratio);
        self.pan[1] += (anchor[1] - old_center[1]) * (1.0 - scale_ratio);
        self.clamp_pan(viewport_size, image_size);
    }

    fn clamp_pan(&mut self, viewport_size: Pair, image_size: Pair) {
        // Keep at least half of the smaller extent overlapping on each axis. These
        // limits remain continuous when an image dimension crosses the viewport.
        for axis in 0..2 {
            let displayed = image_size[axis] * self.zoom;
            let limit = displayed.max(viewport_size[axis]) * 0.5;
            self.pan[axis] = self.pan[axis].clamp(-limit, limit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(fit: bool, zoom: f32, pan: Pair) -> ViewState {
        ViewState { fit, zoom, pan }
    }

    /// The image-space offset (in image pixels) under a viewport-relative pointer.
    fn image_space_offset(state: &ViewState, pointer: Pair) -> Pair {
        [
            (pointer[0] - state.pan[0]) / state.zoom,
            (pointer[1] - state.pan[1]) / state.zoom,
        ]
    }

    fn assert_close(expected: Pair, actual: Pair) {
        let distance = (expected[0] - actual[0]).hypot(expected[1] - actual[1]);
        assert!(distance < 0.0001, "{expected:?} != {actual:?}");
    }

    #[test]
    fn fit_scale_respects_both_axes_and_never_reaches_zero() {
        assert_eq!(fit_scale([800.0, 600.0], [1600.0, 900.0]), 0.5);
        assert_eq!(fit_scale([600.0, 800.0], [900.0, 1600.0]), 0.5);
        assert_eq!(fit_scale([0.0, 0.0], [100.0, 100.0]), 0.01);
        assert_eq!(fit_scale([800.0, 600.0], [0.0, 100.0]), 1.0);
    }

    #[test]
    fn screen_and_image_positions_round_trip() {
        let placement = ImagePlacement {
            origin: [40.0, 20.0],
            size: [300.0, 200.0],
        };
        assert_eq!(placement.to_image([190.0, 70.0]), (0.5, 0.25));
        assert_eq!(placement.to_screen((0.5, 0.25)), [190.0, 70.0]);

        let beside = [-20.0, 320.0];
        assert_eq!(placement.to_image(beside), (f64::from(-0.2_f32), 1.5));
        assert_eq!(placement.to_image_clamped(beside), (0.0, 1.0));
        assert!(!placement.contains(beside));
        assert!(!placement.contains([39.0, 70.0]));
        assert!(placement.contains([40.0, 20.0]) && placement.contains([340.0, 220.0]));
    }

    #[test]
    fn the_placement_follows_fit_zoom_and_pan() {
        let fitted = ViewState::default().placement(0.5, [400.0, 300.0], [1_000.0, 600.0]);
        assert_eq!(fitted.origin, [150.0, 150.0]);
        assert_eq!(fitted.size, [500.0, 300.0]);

        let zoomed = state(false, 2.0, [30.0, -10.0]);
        let zoomed = zoomed.placement(0.5, [400.0, 300.0], [1_000.0, 600.0]);
        assert_eq!(zoomed.size, [2_000.0, 1_200.0]);
        // The image center is off the viewport center by the pan.
        assert_eq!(zoomed.to_screen((0.5, 0.5)), [430.0, 290.0]);
    }

    #[test]
    fn view_commands_reset_pan_and_report_their_mode() {
        let mut view = state(false, 2.0, [40.0, -12.0]);
        view.fit();
        assert!(view.is_fit());
        assert_eq!(view.pan(), [0.0, 0.0]);
        view.actual_size();
        assert!(!view.is_fit());
        assert!(view.is_actual_size());
    }

    #[test]
    fn the_photo_scale_is_the_same_for_a_preview_and_the_full_resolution() {
        let (preview, photo) = ([2_560.0, 1_707.0], [6_000.0, 4_000.0]);
        let viewport = [3_379.0, 2_400.0];
        let mut view = ViewState::default();
        let share = |view: &ViewState, image: Pair| {
            view.photo_scale(fit_scale(viewport, image), image[0], photo[0])
        };
        // The preview is enlarged to 132%, but the photo is still shown smaller than it is.
        assert!((fit_scale(viewport, preview) - 1.32).abs() < 1.0e-3);
        assert!((share(&view, preview) - 0.563).abs() < 1.0e-3);
        assert!((share(&view, photo) - 0.563).abs() < 1.0e-3);

        view.actual_size();
        assert_eq!(share(&view, photo), 1.0);
        assert!((share(&view, preview) - 0.427).abs() < 1.0e-3);
    }

    #[test]
    fn source_scale_frame_resets_zoom_on_entry_and_preserves_it_on_refresh() {
        let mut view = state(false, 0.4, [28.0, -16.0]);

        view.source_scale_frame_ready(Some(PreviewSource::HighQualityCpu));
        assert_eq!(view.zoom, 1.0);
        assert_eq!(view.pan, [0.0, 0.0]);

        view.zoom = 0.35;
        view.pan = [-42.0, 19.0];
        view.source_scale_frame_ready(Some(PreviewSource::OneToOneGpu));
        assert_eq!(view.zoom, 0.35);
        assert_eq!(view.pan, [-42.0, 19.0]);
    }

    #[test]
    fn pan_and_wheel_zoom_leave_fit_mode_and_anchor_to_the_pointer() {
        let mut view = ViewState::default();
        let viewport = [800.0, 600.0];
        let image = [1_000.0, 1_000.0];
        view.pan_by(0.5, viewport, image, [12.0, -8.0]);
        assert!(!view.is_fit());
        assert_eq!(view.zoom, 0.5);
        assert_eq!(view.pan, [12.0, -8.0]);

        view.zoom_by(0.5, viewport, image, Some([0.0, 0.0]), 120.0);
        assert!(view.zoom > 0.5);
        let grow = view.zoom / 0.5;
        assert_close([12.0 * grow, -8.0 * grow], view.pan);
    }

    #[test]
    fn wheel_zoom_keeps_corner_image_points_under_the_pointer() {
        let viewport = [900.0, 500.0];
        let image = [2_400.0, 1_600.0];
        let corners = [
            [-438.0, -238.0],
            [438.0, -238.0],
            [-438.0, 238.0],
            [438.0, 238.0],
        ];

        for pointer in corners {
            let mut view = state(false, 0.8, [20.0, -15.0]);
            let before = image_space_offset(&view, pointer);

            view.zoom_by(0.4, viewport, image, Some(pointer), 160.0);

            assert_close(before, image_space_offset(&view, pointer));
        }
    }

    #[test]
    fn repeated_zoom_in_and_out_restores_scale_and_pan() {
        let viewport = [900.0, 500.0];
        let image = [2_400.0, 1_600.0];
        let pointer = [-410.0, -190.0];
        let mut view = state(false, 0.9, [50.0, -30.0]);

        for _ in 0..8 {
            view.zoom_by(0.4, viewport, image, Some(pointer), 120.0);
            view.zoom_by(0.4, viewport, image, Some(pointer), -120.0);
        }

        assert!((view.zoom - 0.9).abs() < 0.0001);
        assert_close([50.0, -30.0], view.pan);
    }

    #[test]
    fn zoom_across_viewport_dimensions_keeps_the_pointer_anchor_stable() {
        let viewport = [900.0, 500.0];
        let image = [1_600.0, 900.0];
        let pointer = [-200.0, -70.0];
        let mut view = state(false, 0.45, [0.0, 0.0]);
        let original_offset = image_space_offset(&view, pointer);

        assert!(image[0] * view.zoom < viewport[0]);
        assert!(image[1] * view.zoom < viewport[1]);
        for _ in 0..4 {
            view.zoom_by(0.45, viewport, image, Some(pointer), 60.0);
            assert_close(original_offset, image_space_offset(&view, pointer));
        }
        assert!(image[0] * view.zoom > viewport[0]);
        assert!(image[1] * view.zoom > viewport[1]);

        for _ in 0..4 {
            view.zoom_by(0.45, viewport, image, Some(pointer), -60.0);
            assert_close(original_offset, image_space_offset(&view, pointer));
        }
        assert!((view.zoom - 0.45).abs() < 0.0001);
        assert_close([0.0, 0.0], view.pan);
    }

    #[test]
    fn wheel_over_empty_canvas_keeps_the_image_center_stable() {
        let mut view = state(false, 1.0, [40.0, -20.0]);

        view.zoom_by(
            1.0,
            [900.0, 500.0],
            [400.0, 200.0],
            Some([-400.0, -200.0]),
            120.0,
        );

        assert_close([40.0, -20.0], view.pan);
    }

    #[test]
    fn wheel_zoom_from_fit_mode_starts_at_the_fit_scale() {
        let mut view = ViewState::default();
        assert!(view.is_fit());

        view.zoom_by(0.25, [800.0, 600.0], [2_000.0, 1_000.0], None, 120.0);

        assert!(!view.is_fit());
        assert_eq!(view.zoom, (0.25 * (120.0_f32 * ZOOM_PER_SCROLL).exp()));
        assert_close([0.0, 0.0], view.pan);
    }

    #[test]
    fn a_pointer_exactly_on_the_image_edge_still_anchors_the_zoom() {
        // The image spans x in [-100, 100] around the viewport center.
        let mut on_edge = state(false, 1.0, [0.0, 0.0]);
        on_edge.zoom_by(
            1.0,
            [900.0, 500.0],
            [200.0, 100.0],
            Some([100.0, 0.0]),
            120.0,
        );
        assert!(
            on_edge.pan[0] < 0.0,
            "the edge point stays under the pointer"
        );

        let mut outside = state(false, 1.0, [0.0, 0.0]);
        outside.zoom_by(
            1.0,
            [900.0, 500.0],
            [200.0, 100.0],
            Some([100.5, 0.0]),
            120.0,
        );
        assert_eq!(
            outside.pan,
            [0.0, 0.0],
            "outside the image the center anchors"
        );
    }

    #[test]
    fn pan_bounds_keep_half_of_the_smaller_extent_overlapping_the_viewport() {
        let viewport = [900.0, 500.0];

        let mut small_image = ViewState::default();
        small_image.pan_by(1.0, viewport, [100.0, 200.0], [1_000.0, -1_000.0]);
        assert_eq!(small_image.pan, [450.0, -250.0]);

        let mut large_image = ViewState::default();
        large_image.pan_by(1.0, viewport, [1_800.0, 1_200.0], [1_000.0, -1_000.0]);
        assert_eq!(large_image.pan, [900.0, -600.0]);
    }
}
