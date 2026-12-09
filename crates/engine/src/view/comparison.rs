//! How a before/after comparison divides the viewport between the two images.
//!
//! Both images share one [`super::ViewState`]: each is fitted, zoomed and
//! panned the same way within its [`Pane`], so the same part of the photo is
//! always shown on both sides.

type Pair = [f32; 2];

/// How a before/after comparison shows the before and the edit (the "after").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComparisonMode {
    /// Only the before, in place of the edit.
    Before,
    /// One image: the before left of a movable divider, the edit right of it.
    Split,
    /// Two images: the before in the left half of the viewport, the edit in the right half.
    SideBySide,
}

impl ComparisonMode {
    pub const ALL: [Self; 3] = [Self::Before, Self::Split, Self::SideBySide];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Before => "Before",
            Self::Split => "Split",
            Self::SideBySide => "Side by side",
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
        let start = self.origin[0];
        let end = start + self.size[0];
        let left = left.clamp(start, end);
        let right = right.clamp(left, end);
        Self {
            origin: [left, self.origin[1]],
            size: [right - left, self.size[1]],
        }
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
    /// The x position of the split divider, in [`ComparisonMode::Split`].
    pub divider: Option<f32>,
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

/// Whether and how the viewport compares, and where the split divider is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComparisonView {
    mode: Option<ComparisonMode>,
    /// The divider's place, `0..1` across the viewport.
    split: f32,
}

impl Default for ComparisonView {
    fn default() -> Self {
        Self {
            mode: None,
            split: 0.5,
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
        self.mode = (self.mode != Some(mode)).then_some(mode);
    }

    pub fn stop(&mut self) {
        self.mode = None;
    }

    /// The divider's place, `0..1` across the viewport.
    pub const fn split(&self) -> f32 {
        self.split
    }

    /// Put the divider at `x` in `viewport`. A viewport without width keeps it.
    pub fn move_divider(&mut self, viewport: ViewRect, x: f32) {
        if viewport.size[0] > 0.0 {
            self.split = ((x - viewport.origin[0]) / viewport.size[0]).clamp(0.0, 1.0);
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
            Some(ComparisonMode::Split) => {
                let left = viewport.origin[0];
                let right = left + viewport.size[0];
                let x = left + self.split * viewport.size[0];
                ComparisonLayout {
                    before: Some(Pane {
                        area: viewport,
                        visible: viewport.columns(left, x),
                    }),
                    after: Some(Pane {
                        area: viewport,
                        visible: viewport.columns(x, right),
                    }),
                    divider: Some(x),
                }
            }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWPORT: ViewRect = ViewRect {
        origin: [100.0, 40.0],
        size: [800.0, 600.0],
    };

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
        split.move_divider(VIEWPORT, 300.0);
        assert_eq!(split.split(), 0.25);
        let layout = split.layout(VIEWPORT);
        assert_eq!(layout.divider, Some(300.0));
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area, after.area, "both images line up");
        assert_eq!(before.visible.origin, [100.0, 40.0]);
        assert_eq!(before.visible.size, [200.0, 600.0]);
        assert_eq!(after.visible.origin, [300.0, 40.0]);
        assert_eq!(after.visible.size, [600.0, 600.0]);
        assert_eq!(layout.primary(), Some(after), "tools work on the edit");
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
        split.move_divider(VIEWPORT, -50.0);
        assert_eq!(split.split(), 0.0);
        let layout = split.layout(VIEWPORT);
        assert_eq!(layout.before.expect("before").visible.size[0], 0.0);
        assert_eq!(layout.after.expect("after").visible.size[0], 800.0);

        split.move_divider(VIEWPORT, 5000.0);
        assert_eq!(split.split(), 1.0);
        let layout = split.layout(VIEWPORT);
        assert_eq!(layout.before.expect("before").visible.size[0], 800.0);
        assert_eq!(layout.after.expect("after").visible.size[0], 0.0);
    }

    #[test]
    fn a_viewport_without_width_leaves_the_divider_alone() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, 300.0);
        let empty = ViewRect {
            origin: [100.0, 40.0],
            size: [0.0, 600.0],
        };
        split.move_divider(empty, 100.0);
        assert_eq!(split.split(), 0.25);
    }
}
