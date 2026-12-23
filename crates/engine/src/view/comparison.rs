//! How a before/after comparison divides the viewport between the two images.
//!
//! While linked, the default, both images follow one [`ViewState`]: each is
//! fitted, zoomed and panned the same way within its [`Pane`], so the same part
//! of the photo is shown on both sides. A candidate, being another photo, can be
//! unlinked to zoom and pan on its own.

use super::{FittedImage, ViewState};

type Pair = [f32; 2];

/// How a before/after comparison shows the before and the edit (the "after").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComparisonMode {
    /// Only the before, in place of the edit.
    Before,
    /// One image: the before left of a movable divider, the edit right of it.
    Split,
    /// One image: the before above a movable divider, the edit below it.
    SplitTopBottom,
    /// Two images: the before in the left half of the viewport, the edit in the right half.
    SideBySide,
}

impl ComparisonMode {
    pub const ALL: [Self; 4] = [
        Self::Before,
        Self::Split,
        Self::SplitTopBottom,
        Self::SideBySide,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Before => "Before",
            Self::Split => "Split",
            Self::SplitTopBottom => "Split top/bottom",
            Self::SideBySide => "Side by side",
        }
    }

    /// The axis a split divides the viewport along: `0` (x) for [`Self::Split`], `1` (y) for
    /// [`Self::SplitTopBottom`]. `None` for the modes without a divider.
    const fn split_axis(self) -> Option<usize> {
        match self {
            Self::Split => Some(0),
            Self::SplitTopBottom => Some(1),
            Self::Before | Self::SideBySide => None,
        }
    }
}

/// One of two photos that are compared.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum PhotoSide {
    /// The other photo, shown on the left.
    Candidate,
    /// The photo that is open for editing, shown on the right.
    #[default]
    Open,
}

impl PhotoSide {
    pub const fn other(self) -> Self {
        match self {
            Self::Candidate => Self::Open,
            Self::Open => Self::Candidate,
        }
    }
}

/// An axis-aligned rectangle in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewRect {
    /// Top-left corner.
    pub origin: Pair,
    pub size: Pair,
}

impl ViewRect {
    pub fn center(self) -> Pair {
        [0, 1].map(|axis| self.origin[axis] + self.size[axis] * 0.5)
    }

    pub fn contains(self, point: Pair) -> bool {
        (0..2).all(|axis| {
            let offset = point[axis] - self.origin[axis];
            (0.0..=self.size[axis]).contains(&offset)
        })
    }

    /// The columns `left..right` of this rectangle (clamped to it).
    fn columns(self, left: f32, right: f32) -> Self {
        self.span(0, left, right)
    }

    /// The part of this rectangle from `from` to `to` along `axis` (`0` = x, `1` = y), clamped
    /// to it; across the other axis it stays whole.
    fn span(self, axis: usize, from: f32, to: f32) -> Self {
        let start = self.origin[axis];
        let end = start + self.size[axis];
        let from = from.clamp(start, end);
        let to = to.clamp(from, end);
        let mut span = self;
        span.origin[axis] = from;
        span.size[axis] = to - from;
        span
    }
}

/// The split divider: a line across the whole viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Divider {
    /// The axis the line sits on: `0` for a vertical line at an x position, `1` for a
    /// horizontal line at a y position.
    pub axis: usize,
    /// Where on `axis` the line is.
    pub position: f32,
}

impl Divider {
    /// How far `point` is from the line.
    pub fn distance(self, point: Pair) -> f32 {
        (point[self.axis] - self.position).abs()
    }
}

/// Where one image of the comparison goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pane {
    /// The area the image is fitted into and centered in.
    pub area: ViewRect,
    /// The part of the viewport the image may draw in.
    pub visible: ViewRect,
}

impl Pane {
    const fn whole(area: ViewRect) -> Self {
        Self {
            area,
            visible: area,
        }
    }
}

/// The panes of the two images; an image without one is not shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComparisonLayout {
    pub before: Option<Pane>,
    pub after: Option<Pane>,
    /// The split divider, in the split modes.
    pub divider: Option<Divider>,
}

impl ComparisonLayout {
    /// The pane zoom, pan and the editing tools work in: the edit's, or the
    /// before's while it is shown alone.
    pub fn primary(&self) -> Option<Pane> {
        self.after.or(self.before)
    }

    /// The pane whose visible part holds `point`, or the primary pane when none does. Zoom
    /// at the pointer works in the pane under it, so side by side the photo under the
    /// pointer stays put.
    pub fn pane_at(&self, point: Pair) -> Option<Pane> {
        [self.after, self.before]
            .into_iter()
            .flatten()
            .find(|pane| pane.visible.contains(point))
            .or_else(|| self.primary())
    }
}

/// A frame of the candidate that arrived.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CandidateFrame {
    /// In pixels.
    pub size: Pair,
    /// It has the photo's full resolution, not that of the fitted preview.
    pub source_scale: bool,
}

impl CandidateFrame {
    const fn long_edge(self) -> f32 {
        self.size[0].max(self.size[1])
    }
}

/// The source-scale frame of a candidate that is asked to be at Source 1:1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceScaleFrame {
    Shown,
    /// Still to come; the fitted one may be shown meanwhile.
    Awaited,
    /// It cannot be rendered, so the fitted one is shown instead.
    Refused,
}

/// Whether and how the viewport compares, and where the split divider is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComparisonView {
    mode: Option<ComparisonMode>,
    /// The divider's place, `0..1` along the split's axis of the viewport. Both splits
    /// share it.
    split: f32,
    /// The candidate's own view while it is unlinked from the edit's.
    own_view: Option<ViewState>,
    /// The unlinked candidate goes to 100% when its source-scale frame arrives.
    awaits_actual_size: bool,
    /// The last frame of a candidate.
    candidate_frame: Option<CandidateFrame>,
    /// That frame is of the candidate before this one.
    candidate_replaced: bool,
    /// The candidate has only a fitted frame, in place of the source-scale one of a candidate
    /// before it: how many times as long that fitted frame's long edge was as the replaced one's.
    fallback_factor: Option<f32>,
    /// The photo that ratings and other marks go to, when two are compared.
    active_side: PhotoSide,
}

impl Default for ComparisonView {
    fn default() -> Self {
        Self {
            mode: None,
            split: 0.5,
            own_view: None,
            awaits_actual_size: false,
            candidate_frame: None,
            candidate_replaced: false,
            fallback_factor: None,
            active_side: PhotoSide::default(),
        }
    }
}

impl ComparisonView {
    /// `None` while not comparing.
    pub const fn mode(&self) -> Option<ComparisonMode> {
        self.mode
    }

    /// Show `mode`, or stop comparing when it is shown already.
    pub fn toggle(&mut self, mode: ComparisonMode) {
        if self.mode == Some(mode) {
            self.stop();
        } else {
            self.mode = Some(mode);
        }
    }

    pub fn stop(&mut self) {
        self.mode = None;
        self.link();
        self.candidate_frame = None;
        self.candidate_replaced = false;
        self.active_side = PhotoSide::default();
    }

    /// Which of two compared photos ratings and other marks go to.
    pub const fn active_side(&self) -> PhotoSide {
        self.active_side
    }

    pub const fn activate(&mut self, side: PhotoSide) {
        self.active_side = side;
    }

    /// Whether the candidate is shown with the edit's zoom and pan.
    pub const fn is_linked(&self) -> bool {
        self.own_view.is_none()
    }

    /// The view to show the candidate with, next to the edit shown with `edit`.
    pub fn candidate_view(
        &self,
        edit: &ViewState,
        edit_image: FittedImage,
        candidate_image: FittedImage,
    ) -> ViewState {
        self.own_view
            .unwrap_or_else(|| edit.shown_on(edit_image, candidate_image))
    }

    /// Let the candidate zoom and pan on its own, starting from what it shows now.
    pub fn unlink(
        &mut self,
        edit: &ViewState,
        edit_image: FittedImage,
        candidate_image: FittedImage,
    ) {
        self.own_view = Some(self.candidate_view(edit, edit_image, candidate_image));
    }

    /// Show the candidate with the edit's zoom and pan again.
    pub fn link(&mut self) {
        self.own_view = None;
        self.awaits_actual_size = false;
        self.fallback_factor = None;
    }

    /// Fit the unlinked candidate into its pane.
    pub fn fit_candidate(&mut self) {
        self.awaits_actual_size = false;
        self.fallback_factor = None;
        if let Some(view) = self.own_view.as_mut() {
            view.fit();
        }
    }

    /// Show the unlinked candidate at 100%: at once when its source-scale frame is shown, or when
    /// that arrives. When it cannot be rendered the view stays as it is.
    pub fn show_candidate_actual_size(&mut self, frame: SourceScaleFrame) {
        let Some(view) = self.own_view.as_mut() else {
            return;
        };
        self.awaits_actual_size = frame == SourceScaleFrame::Awaited;
        if frame == SourceScaleFrame::Shown {
            view.actual_size();
        }
    }

    /// Another photo takes the candidate's place; its frames are still to come.
    pub const fn candidate_replaced(&mut self) {
        self.candidate_replaced = true;
    }

    /// A frame of the candidate arrived. An unlinked view that waits to go to 100% does so with
    /// a source-scale frame; a fitted one means that there will be none.
    ///
    /// Otherwise it keeps showing the same place. That place stays equally large when a frame of
    /// the other resolution arrives. Another photo at the same resolution keeps the zoom instead,
    /// whatever its size, so that 100% stays 100%, also after photos in between that could only be
    /// shown fitted.
    pub fn candidate_frame_ready(&mut self, frame: CandidateFrame) {
        let previous = self.candidate_frame.replace(frame);
        let another_photo = std::mem::take(&mut self.candidate_replaced);
        let awaited = std::mem::take(&mut self.awaits_actual_size);
        let fallback = self.fallback_factor;
        if frame.source_scale {
            self.fallback_factor = None;
        }
        let Some(view) = self.own_view.as_mut() else {
            return;
        };
        if awaited && frame.source_scale {
            view.actual_size();
            return;
        }
        let Some(previous) = previous else {
            return;
        };
        let resized = frame.long_edge() / previous.long_edge();
        let factor = match (previous.source_scale, frame.source_scale) {
            _ if !another_photo => resized,
            (true, false) => {
                self.fallback_factor = Some(resized);
                resized
            }
            // Take back what the fallback did to the zoom.
            (false, true) => fallback.map_or(resized, f32::recip),
            _ => 1.0,
        };
        view.image_resized(factor);
        if another_photo {
            view.scale_pan([0, 1].map(|axis| frame.size[axis] / (previous.size[axis] * factor)));
        }
    }

    /// The candidate's own view while it is unlinked.
    pub const fn unlinked_view(&self) -> Option<ViewState> {
        self.own_view
    }

    /// The view that zoom and pan over the candidate change while it is unlinked. While linked
    /// they change the edit's view.
    pub fn unlinked_view_mut(&mut self) -> Option<&mut ViewState> {
        self.own_view.as_mut()
    }

    /// The divider's place, `0..1` along the split's axis of the viewport: from the left in
    /// [`ComparisonMode::Split`], from the top in [`ComparisonMode::SplitTopBottom`].
    pub const fn split(&self) -> f32 {
        self.split
    }

    /// Put the divider through `point` in `viewport`, along the shown split's axis. Without a
    /// split, or in a viewport without extent along that axis, it stays where it is.
    pub fn move_divider(&mut self, viewport: ViewRect, point: Pair) {
        let Some(axis) = self.mode.and_then(ComparisonMode::split_axis) else {
            return;
        };
        if viewport.size[axis] > 0.0 {
            self.split =
                ((point[axis] - viewport.origin[axis]) / viewport.size[axis]).clamp(0.0, 1.0);
        }
    }

    /// The panes in `viewport`.
    pub fn layout(&self, viewport: ViewRect) -> ComparisonLayout {
        let whole = Pane::whole(viewport);
        match self.mode {
            None => ComparisonLayout {
                before: None,
                after: Some(whole),
                divider: None,
            },
            Some(ComparisonMode::Before) => ComparisonLayout {
                before: Some(whole),
                after: None,
                divider: None,
            },
            Some(ComparisonMode::Split) => self.split_layout(viewport, 0),
            Some(ComparisonMode::SplitTopBottom) => self.split_layout(viewport, 1),
            Some(ComparisonMode::SideBySide) => {
                let left = viewport.origin[0];
                let middle = left + viewport.size[0] * 0.5;
                let right = left + viewport.size[0];
                ComparisonLayout {
                    before: Some(Pane::whole(viewport.columns(left, middle))),
                    after: Some(Pane::whole(viewport.columns(middle, right))),
                    divider: None,
                }
            }
        }
    }

    /// One image split along `axis`: the before before the divider (left or above), the edit
    /// after it. Both fill the whole viewport, so they line up.
    fn split_layout(&self, viewport: ViewRect, axis: usize) -> ComparisonLayout {
        let start = viewport.origin[axis];
        let end = start + viewport.size[axis];
        let position = start + self.split * viewport.size[axis];
        ComparisonLayout {
            before: Some(Pane {
                area: viewport,
                visible: viewport.span(axis, start, position),
            }),
            after: Some(Pane {
                area: viewport,
                visible: viewport.span(axis, position, end),
            }),
            divider: Some(Divider { axis, position }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: ViewRect = ViewRect {
        origin: [100.0, 40.0],
        size: [800.0, 600.0],
    };

    fn fitted_frame(size: Pair) -> CandidateFrame {
        CandidateFrame {
            size,
            source_scale: false,
        }
    }

    fn source_frame(size: Pair) -> CandidateFrame {
        CandidateFrame {
            size,
            source_scale: true,
        }
    }

    fn view(mode: ComparisonMode) -> ComparisonView {
        let mut view = ComparisonView::default();
        view.toggle(mode);
        view
    }

    #[test]
    fn toggling_a_shown_mode_stops_comparing() {
        let mut view = ComparisonView::default();
        view.toggle(ComparisonMode::Split);
        assert_eq!(view.mode(), Some(ComparisonMode::Split));
        view.toggle(ComparisonMode::Before);
        assert_eq!(view.mode(), Some(ComparisonMode::Before));
        view.toggle(ComparisonMode::Before);
        assert_eq!(view.mode(), None);
        view.toggle(ComparisonMode::Split);
        view.stop();
        assert_eq!(view.mode(), None);
    }

    #[test]
    fn without_a_comparison_the_edit_fills_the_viewport() {
        let layout = ComparisonView::default().layout(VIEWPORT);
        assert_eq!(layout.before, None);
        assert_eq!(layout.after, Some(Pane::whole(VIEWPORT)));
        assert_eq!(layout.divider, None);
        assert_eq!(layout.primary(), layout.after);
    }

    #[test]
    fn the_before_alone_fills_the_viewport_and_is_primary() {
        let layout = view(ComparisonMode::Before).layout(VIEWPORT);
        assert_eq!(layout.after, None);
        assert_eq!(layout.before, Some(Pane::whole(VIEWPORT)));
        assert_eq!(layout.primary(), Some(Pane::whole(VIEWPORT)));
    }

    #[test]
    fn a_split_shows_the_before_left_of_the_divider_over_the_same_area() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, [300.0, 500.0]);
        assert_eq!(split.split(), 0.25);
        let layout = split.layout(VIEWPORT);
        assert_eq!(
            layout.divider,
            Some(Divider {
                axis: 0,
                position: 300.0
            })
        );
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area, after.area, "both images line up");
        assert_eq!(before.visible.origin, [100.0, 40.0]);
        assert_eq!(before.visible.size, [200.0, 600.0]);
        assert_eq!(after.visible.origin, [300.0, 40.0]);
        assert_eq!(after.visible.size, [600.0, 600.0]);
        assert_eq!(layout.primary(), Some(after), "tools work on the edit");
    }

    #[test]
    fn a_top_bottom_split_shows_the_before_above_the_divider_over_the_same_area() {
        let mut split = view(ComparisonMode::SplitTopBottom);
        split.move_divider(VIEWPORT, [700.0, 190.0]);
        assert_eq!(split.split(), 0.25);
        let layout = split.layout(VIEWPORT);
        let divider = layout.divider.expect("divider");
        assert_eq!(
            divider,
            Divider {
                axis: 1,
                position: 190.0
            }
        );
        assert_eq!(
            divider.distance([123.0, 194.0]),
            4.0,
            "only the height counts"
        );
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area, VIEWPORT, "both images line up");
        assert_eq!(after.area, VIEWPORT);
        assert_eq!(before.visible.origin, [100.0, 40.0]);
        assert_eq!(before.visible.size, [800.0, 150.0]);
        assert_eq!(after.visible.origin, [100.0, 190.0]);
        assert_eq!(after.visible.size, [800.0, 450.0]);
        assert_eq!(layout.primary(), Some(after), "tools work on the edit");
    }

    #[test]
    fn both_splits_share_the_divider_place_and_only_a_split_moves_it() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, [300.0, 40.0]);
        split.toggle(ComparisonMode::SplitTopBottom);
        assert_eq!(split.split(), 0.25, "kept when the divider turns");
        assert_eq!(
            split
                .layout(VIEWPORT)
                .divider
                .map(|divider| divider.position),
            Some(190.0)
        );

        let mut side_by_side = view(ComparisonMode::SideBySide);
        side_by_side.move_divider(VIEWPORT, [300.0, 190.0]);
        assert_eq!(side_by_side.split(), 0.5, "no divider to move");
    }

    #[test]
    fn side_by_side_gives_each_image_a_half_of_the_viewport() {
        let layout = view(ComparisonMode::SideBySide).layout(VIEWPORT);
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area.origin, [100.0, 40.0]);
        assert_eq!(before.area.size, [400.0, 600.0]);
        assert_eq!(after.area.origin, [500.0, 40.0]);
        assert_eq!(after.area.size, [400.0, 600.0]);
        assert_eq!(before.visible, before.area, "each draws in all of its half");
        assert_eq!(after.visible, after.area);
        assert_eq!(layout.divider, None, "nothing to drag");
        assert_eq!(layout.primary(), Some(after), "tools work on the edit");
    }

    #[test]
    fn the_pane_under_a_point_is_found_else_the_primary_one() {
        let layout = view(ComparisonMode::SideBySide).layout(VIEWPORT);
        assert_eq!(layout.pane_at([150.0, 100.0]), layout.before);
        assert_eq!(layout.pane_at([700.0, 100.0]), layout.after);
        assert_eq!(layout.pane_at([50.0, 100.0]), layout.after, "outside both");
        let before_alone = view(ComparisonMode::Before).layout(VIEWPORT);
        assert_eq!(before_alone.pane_at([150.0, 100.0]), before_alone.before);
    }

    #[test]
    fn a_rect_knows_its_center_and_its_points() {
        assert_eq!(VIEWPORT.center(), [500.0, 340.0]);
        assert!(VIEWPORT.contains([100.0, 40.0]), "the corner is inside");
        assert!(VIEWPORT.contains([900.0, 640.0]));
        assert!(!VIEWPORT.contains([99.0, 100.0]));
        assert!(!VIEWPORT.contains([500.0, 641.0]));
    }

    #[test]
    fn the_divider_is_clamped_to_the_viewport() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, [-50.0, 100.0]);
        assert_eq!(split.split(), 0.0);
        let layout = split.layout(VIEWPORT);
        assert_eq!(layout.before.expect("before").visible.size[0], 0.0);
        assert_eq!(layout.after.expect("after").visible.size[0], 800.0);

        split.move_divider(VIEWPORT, [5000.0, 100.0]);
        assert_eq!(split.split(), 1.0);
        let layout = split.layout(VIEWPORT);
        assert_eq!(layout.before.expect("before").visible.size[0], 800.0);
        assert_eq!(layout.after.expect("after").visible.size[0], 0.0);
    }

    /// The viewport both panes of the view tests have.
    const PANE: Pair = [400.0, 600.0];

    fn fitted(size: Pair) -> FittedImage {
        FittedImage {
            size,
            fit_scale: crate::view::fit_scale(PANE, size),
        }
    }

    fn zoom_and_pan(view: &mut ViewState, image: FittedImage, delta: Pair) {
        view.zoom_by(image.fit_scale, PANE, image.size, None, 500.0);
        view.pan_by(image.fit_scale, PANE, image.size, delta);
    }

    /// The image position `0..1` at the pane's center, and the zoom relative to fit.
    fn shown(view: ViewState, image: FittedImage) -> [f64; 3] {
        let placement = view.placement(image.fit_scale, [0.0, 0.0], image.size);
        let (x, y) = placement.to_image([0.0, 0.0]);
        [
            x,
            y,
            f64::from(view.scale(image.fit_scale) / image.fit_scale),
        ]
    }

    fn assert_same_place(a: [f64; 3], b: [f64; 3]) {
        assert!(
            (0..3).all(|i| (a[i] - b[i]).abs() < 1.0e-5),
            "{a:?} != {b:?}"
        );
    }

    #[test]
    fn linked_views_of_equal_images_are_identical_and_move_together() {
        let image = fitted([3000.0, 2000.0]);
        let compare = view(ComparisonMode::SideBySide);
        let mut edit = ViewState::default();
        assert!(compare.is_linked());
        assert_eq!(compare.candidate_view(&edit, image, image), edit);
        zoom_and_pan(&mut edit, image, [30.0, -17.0]);
        assert_eq!(compare.candidate_view(&edit, image, image), edit);
    }

    #[test]
    fn a_portrait_next_to_a_landscape_keeps_relative_zoom_and_place() {
        let landscape = fitted([3000.0, 2000.0]);
        let portrait = fitted([2000.0, 3000.0]);
        let compare = view(ComparisonMode::SideBySide);
        let mut edit = ViewState::default();
        assert!(compare.candidate_view(&edit, landscape, portrait).is_fit());
        zoom_and_pan(&mut edit, landscape, [30.0, -17.0]);
        let candidate = compare.candidate_view(&edit, landscape, portrait);
        assert_same_place(shown(edit, landscape), shown(candidate, portrait));
    }

    #[test]
    fn unlinked_views_stay_put_until_linked_again() {
        let landscape = fitted([3000.0, 2000.0]);
        let portrait = fitted([2000.0, 3000.0]);
        let mut compare = view(ComparisonMode::SideBySide);
        let mut edit = ViewState::default();
        zoom_and_pan(&mut edit, landscape, [30.0, -17.0]);
        assert_eq!(compare.unlinked_view_mut(), None);

        let linked = compare.candidate_view(&edit, landscape, portrait);
        compare.unlink(&edit, landscape, portrait);
        assert!(!compare.is_linked());
        assert_eq!(
            compare.candidate_view(&edit, landscape, portrait),
            linked,
            "nothing jumps"
        );

        zoom_and_pan(&mut edit, landscape, [-50.0, 8.0]);
        assert_eq!(compare.candidate_view(&edit, landscape, portrait), linked);
        compare.unlink(&edit, landscape, portrait);
        assert_eq!(
            compare.candidate_view(&edit, landscape, portrait),
            linked,
            "unlinking again changes nothing"
        );

        let kept = edit;
        zoom_and_pan(
            compare.unlinked_view_mut().expect("unlinked"),
            portrait,
            [5.0, 40.0],
        );
        assert_eq!(edit, kept);
        assert_ne!(compare.candidate_view(&edit, landscape, portrait), linked);

        compare.link();
        assert_eq!(
            compare.candidate_view(&edit, landscape, portrait),
            edit.shown_on(landscape, portrait)
        );

        for end in [ComparisonView::stop as fn(&mut ComparisonView), |compare| {
            compare.toggle(ComparisonMode::SideBySide)
        }] {
            let mut compare = view(ComparisonMode::SideBySide);
            compare.unlink(&edit, landscape, portrait);
            end(&mut compare);
            assert!(compare.is_linked());
        }
    }

    #[test]
    fn the_active_side_stays_until_the_comparison_stops() {
        let mut compare = view(ComparisonMode::SideBySide);
        assert_eq!(compare.active_side(), PhotoSide::Open);
        compare.activate(compare.active_side().other());
        assert_eq!(compare.active_side(), PhotoSide::Candidate);
        compare.stop();
        assert_eq!(compare.active_side(), PhotoSide::Open);
    }

    #[test]
    fn a_viewport_without_width_leaves_the_divider_alone() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, [300.0, 100.0]);
        let empty = ViewRect {
            origin: [100.0, 40.0],
            size: [0.0, 600.0],
        };
        split.move_divider(empty, [100.0, 100.0]);
        assert_eq!(split.split(), 0.25);

        let mut top_bottom = view(ComparisonMode::SplitTopBottom);
        let flat = ViewRect {
            origin: [100.0, 40.0],
            size: [800.0, 0.0],
        };
        top_bottom.move_divider(flat, [300.0, 40.0]);
        assert_eq!(
            top_bottom.split(),
            0.5,
            "a viewport without height keeps it"
        );
    }

    #[test]
    fn an_unlinked_view_shows_the_same_when_a_frame_of_another_resolution_arrives() {
        let fitted = FittedImage {
            size: [2_560.0, 1_600.0],
            fit_scale: 0.25,
        };
        let mut edit = ViewState::default();
        edit.zoom_by(0.25, [640.0, 400.0], fitted.size, None, 700.0);
        edit.pan_by(0.25, [640.0, 400.0], fitted.size, [40.0, -25.0]);
        let mut view = ComparisonView::default();
        view.candidate_frame_ready(fitted_frame(fitted.size));
        view.unlink(&edit, fitted, fitted);

        let center = [320.0, 200.0];
        let place = |view: &ComparisonView, fit_scale: f32, size: Pair| {
            let own = view.unlinked_view().expect("unlinked");
            own.placement(fit_scale, center, size)
        };
        let before = place(&view, 0.25, fitted.size);
        view.candidate_frame_ready(source_frame([6_400.0, 4_000.0]));
        assert_eq!(place(&view, 0.1, [6_400.0, 4_000.0]), before);
        view.candidate_frame_ready(fitted_frame(fitted.size));
        assert_eq!(view.unlinked_view(), Some(edit));
    }

    #[test]
    fn the_unlinked_candidate_goes_to_100_percent_with_its_source_scale_frame() {
        let image = FittedImage {
            size: [2_560.0, 1_600.0],
            fit_scale: 0.25,
        };
        let mut view = ComparisonView::default();
        view.show_candidate_actual_size(SourceScaleFrame::Shown);
        assert_eq!(view.unlinked_view(), None, "it is linked");
        view.candidate_frame_ready(fitted_frame(image.size));
        view.unlink(&ViewState::default(), image, image);

        let at_100_percent =
            |view: &ComparisonView| view.unlinked_view().is_some_and(|own| own.is_actual_size());
        view.show_candidate_actual_size(SourceScaleFrame::Awaited);
        assert!(!at_100_percent(&view), "the fitted frame is still shown");
        view.candidate_frame_ready(source_frame([6_400.0, 4_000.0]));
        assert!(at_100_percent(&view));

        view.fit_candidate();
        view.show_candidate_actual_size(SourceScaleFrame::Refused);
        assert!(view.unlinked_view().is_some_and(|own| own.is_fit()));
        view.show_candidate_actual_size(SourceScaleFrame::Shown);
        assert!(at_100_percent(&view));

        // Fit takes the wait back.
        view.show_candidate_actual_size(SourceScaleFrame::Awaited);
        view.fit_candidate();
        view.candidate_frame_ready(fitted_frame(image.size));
        assert!(view.unlinked_view().is_some_and(|own| own.is_fit()));

        // So does a fitted frame, which arrives when there is no source-scale one.
        view.show_candidate_actual_size(SourceScaleFrame::Awaited);
        view.candidate_frame_ready(fitted_frame(image.size));
        assert!(view.unlinked_view().is_some_and(|own| own.is_fit()));
        view.candidate_frame_ready(source_frame([6_400.0, 4_000.0]));
        assert!(view.unlinked_view().is_some_and(|own| own.is_fit()));
    }

    #[test]
    fn the_next_candidate_keeps_100_percent_and_the_relative_place_at_another_size() {
        let image = FittedImage {
            size: [6_000.0, 4_000.0],
            fit_scale: 0.1,
        };
        let mut edit = ViewState::default();
        edit.actual_size();
        edit.pan_by(0.1, [600.0, 400.0], image.size, [1_500.0, -400.0]);
        let mut view = ComparisonView::default();
        view.candidate_frame_ready(source_frame(image.size));
        view.unlink(&edit, image, image);
        let own = |view: &ComparisonView| view.unlinked_view().expect("unlinked");

        // The same size changes nothing.
        view.candidate_replaced();
        view.candidate_frame_ready(source_frame(image.size));
        assert_eq!(own(&view), edit);

        view.candidate_replaced();
        view.candidate_frame_ready(source_frame([3_000.0, 1_000.0]));
        assert!(own(&view).is_actual_size());
        assert_eq!(own(&view).pan(), [750.0, -100.0]);

        // The next one can only be shown fitted: its enlarged preview fills the same space.
        view.candidate_replaced();
        view.candidate_frame_ready(fitted_frame([1_500.0, 500.0]));
        assert_eq!(own(&view).scale(1.0), 2.0);
        assert_eq!(own(&view).pan(), [750.0, -100.0]);

        // Another one like it, and then one of a third size at 100% again.
        view.candidate_replaced();
        view.candidate_frame_ready(fitted_frame([1_200.0, 400.0]));
        view.candidate_replaced();
        view.candidate_frame_ready(source_frame([4_000.0, 2_000.0]));
        assert!(own(&view).is_actual_size());
    }
}
