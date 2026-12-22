use rohditor_core::OutputGeometry;
use rohditor_edit::{RetouchAdjustments, RetouchMode};
use rohditor_image::Orientation;

use super::*;
use crate::tools::ToolView;

/// A 600x400 photo shown at its size: a long-edge unit is 600 screen pixels.
fn view() -> ToolView {
    turned(Orientation::Normal)
}

fn turned(orientation: Orientation) -> ToolView {
    let geometry = OutputGeometry::new(600, 400, orientation, None).expect("valid");
    let (width, _) = geometry.output_dimensions();
    ToolView::new(geometry, width as f64)
}

fn spot(x: f32, y: f32, offset: (f32, f32)) -> RetouchSpot {
    let mut spot = RetouchSettings::default().spot(vec![MaskPoint { x, y }]);
    spot.source_offset = MaskPoint {
        x: offset.0,
        y: offset.1,
    };
    spot
}

fn recipe(spots: Vec<RetouchSpot>) -> EditRecipe {
    let recipe = EditRecipe {
        retouch: RetouchAdjustments { spots },
        ..EditRecipe::default()
    };
    recipe.validate().expect("valid");
    recipe
}

#[track_caller]
fn assert_point(point: MaskPoint, x: f32, y: f32) {
    let near = (point.x - x).abs() < 1e-5 && (point.y - y).abs() < 1e-5;
    assert!(near, "{point:?} is not ({x}, {y})");
}

#[test]
fn a_click_that_slips_a_little_is_a_circle() {
    let recipe = EditRecipe::default();
    let mut tool = RetouchToolSession::default();
    tool.press(&recipe, &view(), (0.3, 0.6));
    // 1.8 and 1.2 pixels.
    assert_eq!(tool.drag_to(&recipe, &view(), (0.303, 0.603)), None);
    let placed = tool.release().expect("a spot");
    assert_eq!(placed.points.len(), 1);
    assert_point(placed.points[0], 0.3, 0.6);
    assert_eq!(placed.mode, RetouchMode::Heal);
    assert!(!tool.is_dragging());
}

#[test]
fn a_drag_paints_a_simplified_stroke_to_the_pointer() {
    let recipe = EditRecipe::default();
    let mut tool = RetouchToolSession::default();
    tool.press(&recipe, &view(), (0.2, 0.5));
    for step in 1..=37 {
        let at = (0.2 + f64::from(step) * 0.01, 0.5);
        assert_eq!(tool.drag_to(&recipe, &view(), at), None);
    }
    assert!(tool.drawn().expect("drawing").points.len() > 2);
    let placed = tool.release().expect("a spot");
    assert_eq!(placed.points.len(), 2);
    assert_point(placed.points[0], 0.2, 0.5);
    assert_point(placed.points[1], 0.57, 0.5);
}

#[test]
fn a_spot_is_placed_in_the_developed_frame_of_a_turned_photo() {
    let recipe = EditRecipe::default();
    let mut tool = RetouchToolSession::default();
    let view = turned(Orientation::Rotate90);
    // A quarter turn clockwise shows the bottom left corner at the top left.
    tool.press(&recipe, &view, (0.1, 0.2));
    let placed = tool.release().expect("a spot");
    assert_point(placed.points[0], 0.2, 0.9);
}

#[test]
fn dragging_the_target_leaves_the_source_and_the_other_way_round() {
    let recipe = recipe(vec![spot(0.3, 0.6, (0.2, -0.1))]);
    let mut tool = RetouchToolSession::default();
    tool.press(&recipe, &view(), (0.3, 0.6));
    assert_eq!(tool.selected(), Some(0));
    let next = tool
        .drag_to(&recipe, &view(), (0.35, 0.5))
        .expect("it moved");
    let moved = &next.retouch.spots[0];
    assert_point(moved.points[0], 0.35, 0.5);
    assert_point(moved.source_offset, 0.15, 0.0);
    assert_eq!(tool.release(), None, "nothing new was drawn");

    // The source is where it was, at (0.5, 0.5).
    tool.press(&next, &view(), (0.5, 0.5));
    let last = tool
        .drag_to(&next, &view(), (0.4, 0.7))
        .expect("the source moved");
    assert_point(last.retouch.spots[0].points[0], 0.35, 0.5);
    assert_point(last.retouch.spots[0].source_offset, 0.05, 0.2);
}

#[test]
fn a_move_beyond_the_recipes_range_is_not_made() {
    let recipe = recipe(vec![spot(0.9, 0.5, (-0.8, 0.0))]);
    let mut tool = RetouchToolSession::default();
    tool.press(&recipe, &view(), (0.9, 0.5));
    assert_eq!(tool.drag_to(&recipe, &view(), (1.2, 0.5)), None);
    assert!(tool.drag_to(&recipe, &view(), (1.05, 0.5)).is_some());
}

#[test]
fn only_the_selected_spot_can_be_grabbed_by_its_source() {
    let recipe = recipe(vec![
        spot(0.2, 0.5, (0.4, 0.0)),
        spot(0.8, 0.5, (-0.4, 0.0)),
    ]);
    let mut tool = RetouchToolSession::default();
    let source = (0.6, 0.5);
    assert_eq!(tool.hit_test(&recipe, &view(), source), None);
    tool.select(&recipe, Some(0));
    let hit = tool.hit_test(&recipe, &view(), source);
    assert_eq!(hit, Some(RetouchHandle::Source(0)));
    let other = tool.hit_test(&recipe, &view(), (0.8, 0.51));
    assert_eq!(other, Some(RetouchHandle::Target(1)));
}

#[test]
fn a_stroke_is_grabbed_anywhere_along_it() {
    let mut stroke = spot(0.2, 0.2, (0.0, 0.3));
    stroke.points.push(MaskPoint { x: 0.6, y: 0.2 });
    let recipe = recipe(vec![stroke]);
    let tool = RetouchToolSession::default();
    let hit = |at| tool.hit_test(&recipe, &view(), at);
    assert_eq!(hit((0.4, 0.2)), Some(RetouchHandle::Target(0)));
    assert_eq!(hit((0.4, 0.3)), None);
}

#[test]
fn settings_change_the_selected_spot_and_the_next_one() {
    let recipe = recipe(vec![spot(0.2, 0.5, (0.4, 0.0)); 2]);
    let mut tool = RetouchToolSession::default();
    let clone = RetouchSettings {
        mode: RetouchMode::Clone,
        ..RetouchSlider::Size.with(tool.settings(), 0.05)
    };
    assert_eq!(tool.change_settings(&recipe, clone), None);
    assert_eq!(tool.settings(), clone);

    tool.select(&recipe, Some(1));
    assert_eq!(tool.settings(), RetouchSettings::default(), "of the spot");
    let next = tool.change_settings(&recipe, clone).expect("changed");
    assert_eq!(next.retouch.spots[0], recipe.retouch.spots[0]);
    assert_eq!(RetouchSettings::of(&next.retouch.spots[1]), clone);
    assert_eq!(next.retouch.spots[1].points, recipe.retouch.spots[1].points);
    // Undo.
    tool.sync(&recipe);
    assert_eq!(tool.settings(), RetouchSettings::default());
}

#[test]
fn the_brush_keys_are_for_the_next_spot() {
    let recipe = recipe(vec![spot(0.2, 0.5, (0.4, 0.0))]);
    let mut tool = RetouchToolSession::default();
    tool.select(&recipe, Some(0));
    tool.step_brush(BrushKeySteps {
        size: 1,
        feather: -1,
    });
    assert_eq!(tool.selected(), None);
    assert!((tool.settings().radius - 0.02 * 1.15).abs() < 1e-6);
    assert!((tool.settings().feather - 0.45).abs() < 1e-6);
}

#[test]
fn a_placed_spot_is_selected_unless_the_user_went_on() {
    let recipe = recipe(vec![spot(0.2, 0.5, (0.4, 0.0))]);
    let mut tool = RetouchToolSession::default();
    tool.select_placed(&recipe, 0);
    assert_eq!(tool.selected(), Some(0));

    let mut resized = RetouchToolSession::default();
    resized.step_brush(BrushKeySteps {
        size: 2,
        feather: 0,
    });
    resized.select_placed(&recipe, 0);
    assert_eq!(resized.selected(), None);

    let mut drawing = RetouchToolSession::default();
    drawing.press(&recipe, &view(), (0.7, 0.7));
    drawing.select_placed(&recipe, 0);
    assert_eq!(drawing.selected(), None);
}

#[test]
fn deleting_takes_the_selected_spot_only() {
    let recipe = recipe(vec![
        spot(0.2, 0.5, (0.4, 0.0)),
        spot(0.8, 0.5, (-0.4, 0.0)),
    ]);
    let mut tool = RetouchToolSession::default();
    assert_eq!(tool.delete_selected(&recipe), None);
    tool.select(&recipe, Some(0));
    let next = tool.delete_selected(&recipe).expect("deleted");
    assert_eq!(next.retouch.spots, recipe.retouch.spots[1..]);
    assert_eq!(tool.selected(), None);
}

#[test]
fn a_full_recipe_takes_no_more_spots() {
    let one = spot(0.2, 0.5, (0.1, 0.0));
    let full = recipe(vec![one.clone(); MAX_RETOUCH_SPOTS]);
    let limit = RetouchLimit::reached(&full, &one);
    assert_eq!(limit, Some(RetouchLimit::Spots));
    let mut long = one.clone();
    long.points = vec![one.points[0]; MAX_RETOUCH_POINTS];
    assert_eq!(RetouchLimit::reached(&recipe(vec![]), &long), None);
    let limit = RetouchLimit::reached(&recipe(vec![one]), &long);
    assert_eq!(limit, Some(RetouchLimit::Points));
}
