//! How a before/after comparison divides the viewport between the two images.
//!
//! Both images share one [`super::ViewState`]: each is fitted, zoomed and
//! panned the same way within its [`Pane`], so the same part of the photo is
//! always shown on both sides.

type Pair = [f32; 2];

/// How a before/after comparison shows the reference ("before") and the edit
/// ("after").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComparisonMode {
    /// Only the reference, in place of the edit.
    Before,
    /// One image: the reference left of a movable divider, the edit right of it.
    Split,
    /// Both images next to each other.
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
    /// reference's while it is shown alone.
    pub fn primary(&self) -> Option<Pane> {
        self.after.or(self.before)
    }

    /// The pane under `point`, preferring the edit's where both overlap.
    pub fn pane_at(&self, point: Pair) -> Option<Pane> {
        [self.after, self.before]
            .into_iter()
            .flatten()
            .find(|pane| pane.area.contains(point))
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

    /// Put the divider at `x` in `viewport`.
    pub fn move_divider(&mut self, viewport: ViewRect, x: f32) {
        if viewport.size[0] > 0.0 {
            self.split = ((x - viewport.origin[0]) / viewport.size[0]).clamp(0.0, 1.0);
        }
    }

    /// The panes in `viewport`; side by side they are `gap` apart.
    pub fn layout(&self, viewport: ViewRect, gap: f32) -> ComparisonLayout {
        let whole = Pane::whole(viewport);
        let only = |before, after| ComparisonLayout {
            before,
            after,
            divider: None,
        };
        match self.mode {
            None => only(None, Some(whole)),
            Some(ComparisonMode::Before) => only(Some(whole), None),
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
                let right = left + viewport.size[0];
                let half = ((viewport.size[0] - gap) * 0.5).max(0.0);
                only(
                    Some(Pane::whole(viewport.columns(left, left + half))),
                    Some(Pane::whole(viewport.columns(right - half, right))),
                )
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
    }

    #[test]
    fn without_a_comparison_the_edit_fills_the_viewport() {
        let layout = ComparisonView::default().layout(VIEWPORT, 8.0);
        assert_eq!(layout.before, None);
        assert_eq!(layout.after, Some(Pane::whole(VIEWPORT)));
        assert_eq!(layout.primary(), layout.after);

        let before = view(ComparisonMode::Before).layout(VIEWPORT, 8.0);
        assert_eq!(before.after, None);
        assert_eq!(before.primary(), Some(Pane::whole(VIEWPORT)));
    }

    #[test]
    fn a_split_shows_the_reference_left_of_the_divider_over_the_same_area() {
        let mut split = view(ComparisonMode::Split);
        split.move_divider(VIEWPORT, 300.0);
        assert_eq!(split.split(), 0.25);
        let layout = split.layout(VIEWPORT, 8.0);
        assert_eq!(layout.divider, Some(300.0));
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area, after.area, "both images line up");
        assert_eq!(before.visible.origin, [100.0, 40.0]);
        assert_eq!(before.visible.size, [200.0, 600.0]);
        assert_eq!(after.visible.origin, [300.0, 40.0]);
        assert_eq!(after.visible.size, [600.0, 600.0]);

        split.move_divider(VIEWPORT, -50.0);
        assert_eq!(split.split(), 0.0, "clamped to the viewport");
        let layout = split.layout(VIEWPORT, 8.0);
        assert_eq!(layout.before.expect("before").visible.size[0], 0.0);
    }

    #[test]
    fn side_by_side_halves_keep_the_gap_and_find_the_pane_under_the_pointer() {
        let layout = view(ComparisonMode::SideBySide).layout(VIEWPORT, 8.0);
        let (before, after) = (layout.before.expect("before"), layout.after.expect("after"));
        assert_eq!(before.area.origin, [100.0, 40.0]);
        assert_eq!(before.area.size, [396.0, 600.0]);
        assert_eq!(after.area.origin, [504.0, 40.0]);
        assert_eq!(after.area.size, [396.0, 600.0]);
        assert_eq!(after.area.center(), [702.0, 340.0]);
        assert_eq!(layout.pane_at([150.0, 100.0]), Some(before));
        assert_eq!(layout.pane_at([800.0, 100.0]), Some(after));
        assert_eq!(layout.pane_at([500.0, 100.0]), None, "in the gap");
    }
}
