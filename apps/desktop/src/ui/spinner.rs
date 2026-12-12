//! The busy indicator: a light running along the strokes of the app icon's pixel "R".
//!
//! The icon is a 9×9 grid of sensor cells with the 18 cells of the R lit. The spinner draws that
//! grid with the R dimmed and moves a bright head with a fading tail along the R, cell by cell,
//! the way a pen writes it. It advances in whole steps, so it re-renders only about 14 times a
//! second, and every spinner shares one clock, so many of them move together.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, Bounds, ElementId, Hsla, IntoElement, Pixels, Rgba, Window,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};

use crate::theme::theme;

/// Cells per side of the icon's grid.
const GRID: usize = 9;

/// The R's cells as `(column, row)`, in the order a pen draws them: up the stem, across the top,
/// down the bowl, back along the middle and down the leg.
const STROKE: [(usize, usize); 18] = [
    (2, 7),
    (2, 6),
    (2, 5),
    (2, 4),
    (2, 3),
    (2, 2),
    (2, 1),
    (3, 1),
    (4, 1),
    (5, 1),
    (6, 2),
    (6, 3),
    (5, 4),
    (4, 4),
    (3, 4),
    (4, 5),
    (5, 6),
    (6, 7),
];

/// From one cell to the next, and the gap between two. Whole pixels keep the gaps sharp.
const PITCH: f32 = 4.0;
const GAP: f32 = 1.0;
/// Around the grid, inside the tile.
const PADDING: f32 = 3.0;
/// The spinner's width and height.
pub const SIZE: Pixels = px(GRID as f32 * PITCH - GAP + 2.0 * PADDING);

/// How many cells the light's tail covers, its head included.
const TAIL: usize = 5;
/// Steps per round: along the whole stroke, then until the tail has left it.
const STEPS: usize = STROKE.len() + TAIL;
/// How long the light stays on one cell.
const STEP: Duration = Duration::from_millis(70);

/// The opacity of the cells off the R; a little less than the icon's, so the dimmed R stands out.
const UNLIT_ALPHA: f32 = 0.12;
/// The opacity of the R where the light is not.
const LETTER_ALPHA: f32 = 0.45;
/// The icon's tile, a little see-through so the photo under it still shows.
const TILE: u32 = 0x100f1a;
const TILE_ALPHA: f32 = 0.85;

/// The spinner. `id` keeps its animation state; it must be unique among its siblings.
pub fn logo_spinner(id: impl Into<ElementId>) -> impl IntoElement {
    let gradient = theme().logo_gradient;
    let round = Animation::new(STEP * STEPS as u32)
        .repeat_synced()
        .with_steps(STEPS);
    div()
        .flex_none()
        .size(SIZE)
        .rounded(px(8.0))
        .bg(Hsla::from(rgb(TILE)).opacity(TILE_ALPHA))
        .with_animation(id, round, move |tile, delta| {
            let step = (delta * STEPS as f32).round() as usize % STEPS;
            tile.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, _| paint(bounds, step, &gradient, window),
                )
                .size_full(),
            )
        })
}

/// Paint the grid at `step` of the round.
fn paint(bounds: Bounds<Pixels>, step: usize, gradient: &[(f32, Rgba); 3], window: &mut Window) {
    let mut alpha = [[UNLIT_ALPHA; GRID]; GRID];
    for (index, &(column, row)) in STROKE.iter().enumerate() {
        alpha[row][column] = stroke_alpha(index, step);
    }
    let origin = bounds.origin + point(px(PADDING), px(PADDING));
    let cell = size(px(PITCH - GAP), px(PITCH - GAP));
    for (row, alphas) in alpha.iter().enumerate() {
        for (column, &alpha) in alphas.iter().enumerate() {
            let at = origin + point(px(column as f32 * PITCH), px(row as f32 * PITCH));
            let color = Rgba {
                a: alpha,
                ..color_at(gradient, column, row)
            };
            window.paint_quad(fill(Bounds::new(at, cell), color).corner_radii(px(0.75)));
        }
    }
}

/// The opacity of the stroke's cell `index` at `step`: the letter's, raised along the tail and
/// full at the head.
fn stroke_alpha(index: usize, step: usize) -> f32 {
    match step.checked_sub(index).filter(|&behind| behind < TAIL) {
        Some(behind) => {
            let light = 1.0 - behind as f32 / TAIL as f32;
            LETTER_ALPHA + (1.0 - LETTER_ALPHA) * light
        }
        None => LETTER_ALPHA,
    }
}

/// The icon's gradient at the center of a cell. Like the icon's, it runs from the top left to the
/// bottom right and blends in sRGB.
fn color_at(gradient: &[(f32, Rgba); 3], column: usize, row: usize) -> Rgba {
    // The icon's gradient line and cell pitch, in its 256-unit square.
    const START: (f32, f32) = (40.0, 20.0);
    const END: (f32, f32) = (216.0, 236.0);
    const ICON_PITCH: f32 = 256.0 / GRID as f32;
    let center = |cell: usize| (cell as f32 + 0.5) * ICON_PITCH;
    let (dx, dy) = (END.0 - START.0, END.1 - START.1);
    let along =
        ((center(column) - START.0) * dx + (center(row) - START.1) * dy) / (dx * dx + dy * dy);
    let mut color = gradient[0].1;
    for pair in gradient.windows(2) {
        let ((from, low), (to, high)) = (pair[0], pair[1]);
        if along > from {
            let t = ((along - from) / (to - from)).min(1.0);
            let mix = |a: f32, b: f32| a + (b - a) * t;
            color = Rgba {
                r: mix(low.r, high.r),
                g: mix(low.g, high.g),
                b: mix(low.b, high.b),
                a: 1.0,
            };
        }
    }
    color
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// The lit cells of the icon's SVG: the rects after the dimmed grid's group.
    fn icon_letter() -> HashSet<(usize, usize)> {
        let svg = include_str!("../../../../assets/app-icons/violet.svg");
        let (_, lit) = svg
            .split_once(r#"<g opacity="0.14">"#)
            .and_then(|(_, rest)| rest.split_once("</g>"))
            .expect("the icon has a dimmed grid");
        let cell = |attribute: &str, rect: &str| {
            let value = rect.split(&format!(r#"{attribute}=""#)).nth(1)?;
            let value: f32 = value.split('"').next()?.parse().ok()?;
            Some((value / (256.0 / GRID as f32)) as usize)
        };
        lit.split("<rect")
            .skip(1)
            .filter_map(|rect| Some((cell("x", rect)?, cell("y", rect)?)))
            .collect()
    }

    #[test]
    fn the_stroke_is_the_icons_letter() {
        let stroke: HashSet<_> = STROKE.into_iter().collect();
        assert_eq!(stroke.len(), STROKE.len());
        assert_eq!(stroke, icon_letter());
    }

    #[test]
    fn the_stroke_moves_from_cell_to_neighbouring_cell() {
        for pair in STROKE.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            assert!(
                a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1,
                "{a:?} to {b:?}"
            );
        }
    }

    #[test]
    fn the_light_has_a_full_head_and_a_fading_tail() {
        let step = 8;
        assert_eq!(stroke_alpha(step, step), 1.0);
        let tail: Vec<_> = (step + 1 - TAIL..=step)
            .map(|index| stroke_alpha(index, step))
            .collect();
        assert!(tail.windows(2).all(|pair| pair[0] < pair[1]), "{tail:?}");
        assert!(tail[0] > LETTER_ALPHA);
        assert_eq!(stroke_alpha(step - TAIL, step), LETTER_ALPHA);
        assert_eq!(stroke_alpha(step + 1, step), LETTER_ALPHA);
    }

    #[test]
    fn the_light_has_left_the_letter_before_the_round_starts_again() {
        for index in 0..STROKE.len() {
            assert_eq!(stroke_alpha(index, STEPS - 1), LETTER_ALPHA);
        }
    }

    #[test]
    fn the_gradient_runs_from_the_first_color_to_the_last() {
        let gradient = [
            (0.05, rgb(0x000000)),
            (0.5, rgb(0x808080)),
            (0.95, rgb(0xffffff)),
        ];
        assert_eq!(color_at(&gradient, 0, 0).r, 0.0);
        assert_eq!(color_at(&gradient, GRID - 1, GRID - 1).r, 1.0);
        let middle = color_at(&gradient, 4, 4).r;
        assert!((middle - 0x80 as f32 / 255.0).abs() < 0.05, "{middle}");
    }
}
