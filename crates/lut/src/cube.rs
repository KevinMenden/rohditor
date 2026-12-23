//! The table and its lookup.

/// Most grid points per axis. A table of this size takes about 3 MiB in memory.
pub const MAX_CUBE_SIZE: usize = 65;

/// A 3D LUT: output colors on a regular grid over the input domain.
#[derive(Debug, Clone, PartialEq)]
pub struct CubeLut {
    pub(crate) title: Option<String>,
    /// Grid points per axis, `2..=MAX_CUBE_SIZE`.
    pub(crate) size: usize,
    /// The input value of the first grid point of each axis.
    pub(crate) domain_min: [f32; 3],
    /// The input value of the last grid point of each axis, above `domain_min`.
    pub(crate) domain_max: [f32; 3],
    /// `size³` finite colors. Red changes fastest, as in the file.
    pub(crate) table: Vec<[f32; 3]>,
}

impl CubeLut {
    /// The file's `TITLE`, when it has one that is not empty.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// Grid points per axis.
    #[must_use]
    pub fn size(&self) -> usize {
        self.size
    }

    /// The input values of the first and of the last grid point of each axis.
    #[must_use]
    pub fn domain(&self) -> ([f32; 3], [f32; 3]) {
        (self.domain_min, self.domain_max)
    }

    /// The `size³` output colors. Red changes fastest.
    #[must_use]
    pub fn table(&self) -> &[[f32; 3]] {
        &self.table
    }

    /// Look `color` up with tetrahedral interpolation: the grid cell is split into six
    /// tetrahedra along its gray diagonal, and the four corners of the one that holds the color
    /// are mixed. Inputs outside the domain take the value at its edge. `color` must be finite.
    #[must_use]
    pub fn sample(&self, color: [f32; 3]) -> [f32; 3] {
        let last_cell = self.size - 2;
        let mut cell = [0_usize; 3];
        let mut fraction = [0.0_f32; 3];
        for axis in 0..3 {
            let (low, high) = (self.domain_min[axis], self.domain_max[axis]);
            let position =
                ((color[axis] - low) / (high - low)).clamp(0.0, 1.0) * (self.size - 1) as f32;
            cell[axis] = (position as usize).min(last_cell);
            fraction[axis] = position - cell[axis] as f32;
        }
        // From the cell's low corner to its high one, one axis at a time, the axis with the
        // largest fraction first.
        let steps = [1, self.size, self.size * self.size];
        let mut order = [0, 1, 2];
        if fraction[order[0]] < fraction[order[1]] {
            order.swap(0, 1);
        }
        if fraction[order[1]] < fraction[order[2]] {
            order.swap(1, 2);
        }
        if fraction[order[0]] < fraction[order[1]] {
            order.swap(0, 1);
        }
        let [first, second, third] = order.map(|axis| fraction[axis]);
        let weights = [1.0 - first, first - second, second - third, third];

        let mut corner = cell[0] * steps[0] + cell[1] * steps[1] + cell[2] * steps[2];
        let mut result = self.table[corner].map(|value| value * weights[0]);
        for (axis, weight) in order.into_iter().zip(&weights[1..]) {
            corner += steps[axis];
            for (sum, value) in result.iter_mut().zip(self.table[corner]) {
                *sum += value * weight;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table of `size` over the domain with the color `f(input)` at each grid point.
    fn lut(
        size: usize,
        (domain_min, domain_max): ([f32; 3], [f32; 3]),
        f: impl Fn([f32; 3]) -> [f32; 3],
    ) -> CubeLut {
        let table = (0..size * size * size)
            .map(|index| {
                let grid = [index % size, index / size % size, index / (size * size)];
                f(std::array::from_fn(|axis| {
                    let t = grid[axis] as f32 / (size - 1) as f32;
                    domain_min[axis] + t * (domain_max[axis] - domain_min[axis])
                }))
            })
            .collect();
        CubeLut {
            title: None,
            size,
            domain_min,
            domain_max,
            table,
        }
    }

    const UNIT: ([f32; 3], [f32; 3]) = ([0.0; 3], [1.0; 3]);

    fn assert_close(actual: [f32; 3], expected: [f32; 3]) {
        for (a, e) in actual.into_iter().zip(expected) {
            assert!((a - e).abs() < 1.0e-6, "{actual:?}, expected {expected:?}");
        }
    }

    #[test]
    fn a_linear_table_is_reproduced_in_every_tetrahedron() {
        // Swaps the axes and scales each differently, so a mixed-up axis shows.
        let map = |[r, g, b]: [f32; 3]| [0.5 * b, 0.9 * r, 0.25 * g + 0.1];
        let table = lut(5, UNIT, map);
        for color in [
            [0.9, 0.5, 0.1],
            [0.9, 0.1, 0.5],
            [0.5, 0.9, 0.1],
            [0.1, 0.9, 0.5],
            [0.5, 0.1, 0.9],
            [0.1, 0.5, 0.9],
            [0.3, 0.3, 0.3],
            [0.0, 1.0, 0.25],
            [1.0; 3],
        ] {
            assert_close(table.sample(color), map(color));
        }
    }

    #[test]
    fn interpolation_is_tetrahedral_not_trilinear() {
        // Only the white corner is bright. Trilinear would give 0.8 * 0.5 * 0.2 = 0.08.
        let table = lut(2, UNIT, |color| [f32::from(color == [1.0; 3]); 3]);
        assert_close(table.sample([0.8, 0.5, 0.2]), [0.2; 3]);
    }

    #[test]
    fn inputs_are_placed_in_the_domain_and_held_at_its_edges() {
        let table = lut(3, ([-1.0, 0.0, 0.5], [1.0, 2.0, 1.0]), |color| color);
        assert_close(table.sample([-0.25, 1.5, 0.6]), [-0.25, 1.5, 0.6]);
        assert_close(table.sample([-7.0, 9.0, 0.0]), [-1.0, 2.0, 0.5]);
    }
}
