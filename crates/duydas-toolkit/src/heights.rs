//! Row heights with prefix sums, for lists that lay out only the rows in view.

/// Row heights in a Fenwick tree, so the offset of a row and the row at an offset are found in
/// O(log n) at any length. Offsets are `f64`: far down a long list, `f32` steps by more than
/// a pixel.
#[derive(Debug, Clone, Default)]
pub(crate) struct Heights {
    heights: Vec<f32>,
    /// 1-based Fenwick tree.
    tree: Vec<f64>,
}

impl Heights {
    /// An index of these heights. Heights that are not finite count as zero.
    pub(crate) fn new(heights: Vec<f32>) -> Self {
        let mut index = Self {
            heights: heights.into_iter().map(valid).collect(),
            tree: Vec::new(),
        };
        index.rebuild();
        index
    }

    pub(crate) fn len(&self) -> usize {
        self.heights.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// The height of row `i`.
    pub(crate) fn height(&self, i: usize) -> Option<f32> {
        self.heights.get(i).copied()
    }

    /// Sets the height of row `i`; whether it changed. A height that is not finite counts as
    /// zero, so a bad measurement cannot break the sums.
    pub(crate) fn set(&mut self, i: usize, height: f32) -> bool {
        let height = valid(height);
        let Some(old) = self.heights.get(i).copied() else {
            return false;
        };
        if height == old {
            return false;
        }
        self.heights[i] = height;
        let delta = f64::from(height) - f64::from(old);
        let mut node = i + 1;
        while node < self.tree.len() {
            self.tree[node] += delta;
            node += lowest_bit(node);
        }
        true
    }

    /// The height of all rows.
    pub(crate) fn total(&self) -> f64 {
        self.prefix(self.len())
    }

    /// The distance from the first row's top to row `i`'s top; past the end, the total.
    pub(crate) fn offset_of(&self, i: usize) -> f64 {
        self.prefix(i.min(self.len()))
    }

    /// The distance from row `a`'s top to row `b`'s, negative when `b` comes first.
    pub(crate) fn between(&self, a: usize, b: usize) -> f64 {
        self.offset_of(b) - self.offset_of(a)
    }

    /// The row holding the position `y` from the first row's top, clamped to the rows. A row
    /// holds its top edge, not its bottom one.
    pub(crate) fn index_at(&self, y: f64) -> usize {
        if self.is_empty() {
            return 0;
        }
        let mut remaining = if y.is_nan() { 0.0 } else { y.max(0.0) };
        let mut node = 0;
        let mut step = (self.tree.len() - 1).next_power_of_two();
        while step > 0 {
            let next = node + step;
            if next < self.tree.len() && self.tree[next] <= remaining {
                node = next;
                remaining -= self.tree[next];
            }
            step /= 2;
        }
        node.min(self.len() - 1)
    }

    fn prefix(&self, count: usize) -> f64 {
        let mut node = count;
        let mut sum = 0.0;
        while node > 0 {
            sum += self.tree[node];
            node -= lowest_bit(node);
        }
        sum
    }

    fn rebuild(&mut self) {
        self.tree = vec![0.0; self.heights.len() + 1];
        for (i, height) in self.heights.iter().enumerate() {
            let node = i + 1;
            self.tree[node] += f64::from(*height);
            let parent = node + lowest_bit(node);
            if parent < self.tree.len() {
                self.tree[parent] += self.tree[node];
            }
        }
    }
}

fn valid(height: f32) -> f32 {
    if height.is_finite() {
        height.max(0.0)
    } else {
        0.0
    }
}

fn lowest_bit(n: usize) -> usize {
    n.isolate_lowest_one()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(heights: &[f32], i: usize) -> f64 {
        heights[..i].iter().map(|&h| f64::from(h)).sum()
    }

    #[test]
    fn prefix_sums_follow_updates() {
        let mut expected = vec![50.0_f32; 1000];
        let mut index = Heights::new(expected.clone());
        for i in (0..1000).step_by(7) {
            let h = 20.0 + (i % 13) as f32 * 9.0;
            index.set(i, h);
            expected[i] = h;
        }
        for i in [0, 1, 2, 63, 64, 65, 500, 999, 1000, 5000] {
            let clamped = i.min(1000);
            assert!(
                (index.offset_of(i) - brute(&expected, clamped)).abs() < 1e-6,
                "{i}"
            );
        }
        assert!((index.total() - brute(&expected, 1000)).abs() < 1e-6);
    }

    #[test]
    fn distances_between_far_rows_stay_exact() {
        // Ten million rows of a third of a pixel: offsets near 3.3 million, where f32 steps by
        // a quarter of a pixel.
        let index = Heights::new(vec![1.0 / 3.0; 10_000_000]);
        let (a, b) = (9_000_000, 9_000_003);
        assert!((index.between(a, b) - 1.0).abs() < 1e-4);
        assert!((index.between(b, a) + 1.0).abs() < 1e-4);
        assert_eq!(index.between(5, 5), 0.0);
    }

    #[test]
    fn the_row_at_a_position_holds_its_top_edge() {
        let mut index = Heights::new(vec![10.0; 5]);
        index.set(2, 30.0);
        // Rows span 0-10, 10-20, 20-50, 50-60 and 60-70.
        for (y, row) in [
            (-5.0, 0),
            (0.0, 0),
            (9.9, 0),
            (10.0, 1),
            (49.0, 2),
            (50.0, 3),
            (1e9, 4),
            (f64::NAN, 0),
        ] {
            assert_eq!(index.index_at(y), row, "{y}");
        }
        assert_eq!(Heights::default().index_at(5.0), 0);
    }

    #[test]
    fn bad_heights_count_as_zero() {
        let mut index = Heights::new(vec![50.0, f32::NAN, -3.0]);
        assert_eq!(index.total(), 50.0);
        assert!(index.set(0, f32::INFINITY));
        assert_eq!(index.height(0), Some(0.0));
        assert!(!index.set(0, -1.0), "still zero");
        assert!(!index.set(9, 10.0));
        assert_eq!(index.total(), 0.0);
    }
}
