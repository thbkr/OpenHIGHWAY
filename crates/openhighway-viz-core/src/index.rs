//! Packed R-tree: built once, without pointers, by sorting the items along a Hilbert curve.

use rayon::prelude::*;
use std::ops::Range;

use crate::geometry::{Bounds, EMPTY, intersects, union};

const FANOUT: usize = 16;

/// Bounds of all nodes, from the leaves up to a single root. Node `i` of a level covers the nodes
/// (or items) `i * FANOUT..(i + 1) * FANOUT` of the level below.
#[derive(Debug, Default)]
pub(crate) struct PackedTree {
    levels: Vec<Vec<Bounds>>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct NodeId {
    pub(crate) level: usize,
    pub(crate) index: usize,
}

pub(crate) enum Children {
    Nodes(Range<usize>),
    /// Indices into the sorted items.
    Items(Range<usize>),
}

/// Sorts items so that neighbours in the slice are neighbours in the plane.
pub(crate) fn sort_spatially<T: Send + Copy + Sync>(
    items: &mut Vec<T>,
    bounds: impl Fn(&T) -> Bounds + Sync,
) {
    if items.len() <= FANOUT {
        return;
    }
    let all = items.par_iter().map(&bounds).reduce(|| EMPTY, union);
    let scale = |low: f64, high: f64| 65535.0 / (high - low).max(1.0);
    let (sx, sy) = (scale(all[0], all[2]), scale(all[1], all[3]));
    let mut keyed: Vec<(u32, T)> = items
        .par_iter()
        .map(|item| {
            let b = bounds(item);
            let x = ((b[0] + b[2]) / 2.0 - all[0]) * sx;
            let y = ((b[1] + b[3]) / 2.0 - all[1]) * sy;
            (hilbert(x as u32, y as u32), *item)
        })
        .collect();
    keyed.par_sort_by_key(|(key, _)| *key);
    items.clear();
    items.extend(keyed.into_iter().map(|(_, item)| item));
}

/// Position of a point on a Hilbert curve through a 65536 x 65536 grid.
fn hilbert(mut x: u32, mut y: u32) -> u32 {
    let mut d = 0;
    let mut s = 1 << 15;
    while s > 0 {
        let rx = u32::from(x & s != 0);
        let ry = u32::from(y & s != 0);
        d += s * s * ((3 * rx) ^ ry);
        if ry == 0 {
            if rx == 1 {
                x = !x & 0xFFFF;
                y = !y & 0xFFFF;
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    d
}

/// Folds groups of `FANOUT` until one value is left; returns all levels.
pub(crate) fn fold_levels<I, T>(
    items: &[I],
    first: impl Fn(&[I]) -> T,
    merge: impl Fn(&[T]) -> T,
) -> Vec<Vec<T>> {
    let mut levels: Vec<Vec<T>> = Vec::new();
    if items.is_empty() {
        return levels;
    }
    levels.push(items.chunks(FANOUT).map(first).collect());
    while levels[levels.len() - 1].len() > 1 {
        let level = levels[levels.len() - 1]
            .chunks(FANOUT)
            .map(&merge)
            .collect();
        levels.push(level);
    }
    levels
}

impl PackedTree {
    /// `items` must have been sorted with [`sort_spatially`].
    pub(crate) fn new<T>(items: &[T], bounds: impl Fn(&T) -> Bounds) -> Self {
        Self {
            levels: fold_levels(
                items,
                |group| group.iter().map(&bounds).fold(EMPTY, union),
                |nodes| nodes.iter().copied().fold(EMPTY, union),
            ),
        }
    }

    pub(crate) fn root(&self) -> Option<NodeId> {
        self.levels
            .len()
            .checked_sub(1)
            .map(|level| NodeId { level, index: 0 })
    }

    pub(crate) fn bounds(&self, node: NodeId) -> &Bounds {
        &self.levels[node.level][node.index]
    }

    pub(crate) fn total_bounds(&self) -> Bounds {
        self.root().map_or(EMPTY, |root| *self.bounds(root))
    }

    pub(crate) fn children(&self, node: NodeId, item_count: usize) -> Children {
        let start = node.index * FANOUT;
        let clip = |count: usize| start..(start + FANOUT).min(count);
        match node.level.checked_sub(1) {
            Some(below) => Children::Nodes(clip(self.levels[below].len())),
            None => Children::Items(clip(item_count)),
        }
    }
}

/// Finds items of a slice by position, which stays in its order.
#[derive(Debug, Default)]
pub(crate) struct SpatialIndex {
    order: Vec<u32>,
    tree: PackedTree,
}

impl SpatialIndex {
    pub(crate) fn new(count: usize, bounds: impl Fn(usize) -> Bounds + Sync) -> Self {
        let mut order: Vec<u32> = (0..count as u32).collect();
        sort_spatially(&mut order, |i| bounds(*i as usize));
        let tree = PackedTree::new(&order, |i| bounds(*i as usize));
        Self { order, tree }
    }

    /// Indices of all items that touch a box, in ascending order. `bounds` must be the same as before.
    pub(crate) fn touching(&self, view: Bounds, bounds: impl Fn(usize) -> Bounds) -> Vec<usize> {
        let mut found = Vec::new();
        let mut stack: Vec<NodeId> = self.tree.root().into_iter().collect();
        while let Some(node) = stack.pop() {
            if !intersects(self.tree.bounds(node), &view) {
                continue;
            }
            match self.tree.children(node, self.order.len()) {
                Children::Nodes(range) => stack.extend(range.map(|index| NodeId {
                    level: node.level - 1,
                    index,
                })),
                Children::Items(range) => {
                    let items = self.order[range].iter().map(|i| *i as usize);
                    found.extend(items.filter(|i| intersects(&bounds(*i), &view)));
                }
            }
        }
        found.sort_unstable();
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hilbert_curve_visits_neighbours() {
        let mut cells: Vec<(u32, i64, i64)> = (0..32i64)
            .flat_map(|x| (0..32i64).map(move |y| (x, y)))
            .map(|(x, y)| (hilbert((x as u32) << 11, (y as u32) << 11), x, y))
            .collect();
        cells.sort_unstable();
        for pair in cells.windows(2) {
            let distance = (pair[0].1 - pair[1].1).abs() + (pair[0].2 - pair[1].2).abs();
            assert_eq!(distance, 1, "{pair:?}");
        }
    }

    #[test]
    fn finds_the_same_items_as_a_full_scan() {
        // Deterministic pseudo random boxes of very different sizes.
        let mut state = 1u64;
        let mut random = |range: u64| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((state >> 33) % range) as f64
        };
        let mut items: Vec<Bounds> = (0..5000)
            .map(|i| {
                let size = if i % 100 == 0 { 3000 } else { 40 };
                let (x, y) = (random(10_000), random(10_000));
                [x, y, x + random(size), y + random(size)]
            })
            .collect();
        let original = items.clone();
        sort_spatially(&mut items, |b| *b);
        let tree = PackedTree::new(&items, |b| *b);

        for _ in 0..50 {
            let (x, y) = (random(10_000), random(10_000));
            let view = [x, y, x + random(2000), y + random(2000)];
            let mut found: Vec<&Bounds> = Vec::new();
            let mut visited = 0;
            let mut stack = vec![tree.root().unwrap()];
            while let Some(node) = stack.pop() {
                visited += 1;
                if !intersects(tree.bounds(node), &view) {
                    continue;
                }
                match tree.children(node, items.len()) {
                    Children::Nodes(range) => stack.extend(range.map(|index| NodeId {
                        level: node.level - 1,
                        index,
                    })),
                    Children::Items(range) => {
                        found.extend(items[range].iter().filter(|b| intersects(b, &view)));
                    }
                }
            }
            let mut expected: Vec<_> = original.iter().filter(|b| intersects(b, &view)).collect();
            found.sort_by(|a, b| a.partial_cmp(b).unwrap());
            expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(found, expected);
            assert!(visited < 250, "{visited} of 334 nodes visited");
        }
    }
}
