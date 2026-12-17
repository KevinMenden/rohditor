//! Moving a cursor through photos laid out in rows, as a gallery shows them.

/// A move of the cursor by key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridStep {
    Left,
    Right,
    Up,
    Down,
    /// The first photo.
    First,
    /// The last photo.
    Last,
}

/// The position `step` leads to from `position`, among `count` photos in rows of `columns`.
/// The cursor stays at the edges; down into a shorter last row it goes to that row's last photo.
pub fn grid_step(position: usize, count: usize, columns: usize, step: GridStep) -> usize {
    let last = count.saturating_sub(1);
    let columns = columns.max(1);
    let position = position.min(last);
    match step {
        GridStep::Left => position.saturating_sub(1),
        GridStep::Right => (position + 1).min(last),
        GridStep::Up => position.checked_sub(columns).unwrap_or(position),
        GridStep::Down if position / columns == last / columns => position,
        GridStep::Down => (position + columns).min(last),
        GridStep::First => 0,
        GridStep::Last => last,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ten photos in rows of four: 0-3, 4-7 and 8-9.
    fn step(position: usize, step: GridStep) -> usize {
        grid_step(position, 10, 4, step)
    }

    #[test]
    fn left_and_right_run_along_the_order_across_rows() {
        assert_eq!(step(3, GridStep::Right), 4);
        assert_eq!(step(4, GridStep::Left), 3);
        assert_eq!(step(0, GridStep::Left), 0);
        assert_eq!(step(9, GridStep::Right), 9);
    }

    #[test]
    fn up_and_down_keep_the_column_and_stop_at_the_edges() {
        assert_eq!(step(5, GridStep::Down), 9);
        assert_eq!(step(9, GridStep::Up), 5);
        assert_eq!(step(2, GridStep::Up), 2);
        assert_eq!(step(8, GridStep::Down), 8);
        // Into the shorter last row.
        assert_eq!(step(7, GridStep::Down), 9);
        assert_eq!(step(6, GridStep::Down), 9);
    }

    #[test]
    fn first_and_last_and_degenerate_layouts() {
        assert_eq!(step(6, GridStep::First), 0);
        assert_eq!(step(1, GridStep::Last), 9);
        assert_eq!(grid_step(0, 1, 4, GridStep::Down), 0);
        assert_eq!(grid_step(3, 5, 0, GridStep::Down), 4, "at least one column");
        assert_eq!(grid_step(42, 10, 4, GridStep::Left), 8, "beyond the end");
        assert_eq!(grid_step(0, 0, 4, GridStep::Right), 0);
    }
}
