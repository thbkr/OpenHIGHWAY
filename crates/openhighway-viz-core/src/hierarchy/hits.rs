//! Finds what is at a place of a layout.

use super::{Hierarchy, LayerId, LayerShapes, array_shift, below, visible_elements};
use crate::geometry::{Affine, Bounds, intersects, to_bounds};
use crate::index::{Children, NodeId};

/// Only the nearest ones are of interest. More than these are not even kept until the end.
const MAX_HITS: usize = 4096;

/// A cell or a shape at a place, in database units of the top cell.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hit<T> {
    pub(crate) what: T,
    pub(crate) bounds: Bounds,
    /// Zero if it covers the place.
    pub(crate) distance: f64,
}

/// An instance of a cell, by its index and how it is turned.
pub(crate) type CellHit = Hit<(u32, [f64; 4])>;
pub(crate) type ShapeHit = Hit<LayerId>;

struct Search<'a> {
    hierarchy: &'a Hierarchy,
    at: [f64; 2],
    view: Bounds,
    /// By `LayerId`.
    visible: &'a [bool],
    cells: Vec<CellHit>,
    shapes: Vec<ShapeHit>,
}

/// From a point to the closest point of a box.
pub(crate) fn distance(at: [f64; 2], b: &Bounds) -> f64 {
    let outside = |v: f64, low: f64, high: f64| (low - v).max(v - high).max(0.0);
    outside(at[0], b[0], b[2]).hypot(outside(at[1], b[1], b[3]))
}

fn push<T>(hits: &mut Vec<Hit<T>>, hit: Hit<T>) {
    hits.push(hit);
    if hits.len() >= 2 * MAX_HITS {
        hits.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        hits.truncate(MAX_HITS);
    }
}

impl Hierarchy {
    pub(crate) fn cell_name(&self, id: u32) -> &str {
        &self.cells[id as usize].name
    }

    /// Instances at any depth and shapes that are within `radius` of a point, without any order.
    /// Cells without a shape on a visible layer do not count.
    pub(crate) fn hits(
        &self,
        at: [f64; 2],
        radius: f64,
        visible: &[bool],
    ) -> (Vec<CellHit>, Vec<ShapeHit>) {
        let [x, y] = at;
        let mut search = Search {
            hierarchy: self,
            at,
            view: [x - radius, y - radius, x + radius, y + radius],
            visible,
            cells: vec![],
            shapes: vec![],
        };
        search.cell(self.top, &Affine::IDENTITY);
        (search.cells, search.shapes)
    }
}

impl Search<'_> {
    fn cell(&mut self, id: u32, to_top: &Affine) {
        let cell = &self.hierarchy.cells[id as usize];
        let view = to_top.inverse().apply_bounds(&self.view);
        for shapes in &cell.shapes {
            if self.visible[usize::from(shapes.layer)] {
                self.layer(shapes, to_top, &view);
            }
        }
        let mut stack: Vec<NodeId> = cell.ref_tree.root().into_iter().collect();
        while let Some(node) = stack.pop() {
            if !intersects(cell.ref_tree.bounds(node), &view) {
                continue;
            }
            match cell.ref_tree.children(node, cell.refs.len()) {
                Children::Nodes(range) => stack.extend(below(node, range)),
                Children::Items(range) => {
                    for r in &cell.refs[range] {
                        self.instances(r, to_top, &view);
                    }
                }
            }
        }
    }

    /// Visits an instance, or all elements of an array that may be there.
    fn instances(&mut self, r: &super::Ref, to_top: &Affine, view: &Bounds) {
        let hierarchy = self.hierarchy;
        let cell = &hierarchy.cells[r.cell as usize];
        let is_visible = |(layer, _): &(LayerId, f32)| self.visible[usize::from(*layer)];
        if !cell.areas.iter().any(is_visible) {
            return;
        }
        let placement = hierarchy.placement(r);
        let first = placement.apply_bounds(&cell.bounds);
        let array = hierarchy.array(r);
        let [cols, rows] = array.map_or([[0, 1]; 2], |a| visible_elements(a, &first, view));
        for (col, row) in (rows[0]..rows[1]).flat_map(|r| (cols[0]..cols[1]).map(move |c| (c, r))) {
            let shift = array.map_or([0.0; 2], |a| array_shift(a, col, row));
            let placement = Affine {
                m: placement.m,
                t: [placement.t[0] + shift[0], placement.t[1] + shift[1]],
            };
            let to_top = to_top.compose(&placement);
            let bounds = to_top.apply_bounds(&cell.bounds);
            if !intersects(&bounds, &self.view) {
                continue;
            }
            let hit = Hit {
                what: (r.cell, to_top.m),
                bounds,
                distance: distance(self.at, &bounds),
            };
            push(&mut self.cells, hit);
            self.cell(r.cell, &to_top);
        }
    }

    fn layer(&mut self, shapes: &LayerShapes, to_top: &Affine, view: &Bounds) {
        let mut stack: Vec<NodeId> = shapes.tree.root().into_iter().collect();
        while let Some(node) = stack.pop() {
            if !intersects(shapes.tree.bounds(node), view) {
                continue;
            }
            match shapes.tree.children(node, shapes.rects.len()) {
                Children::Nodes(range) => stack.extend(below(node, range)),
                Children::Items(range) => {
                    for rect in &shapes.rects[range] {
                        let bounds = to_top.apply_bounds(&to_bounds(rect));
                        if intersects(&bounds, &self.view) {
                            let hit = Hit {
                                what: shapes.layer,
                                bounds,
                                distance: distance(self.at, &bounds),
                            };
                            push(&mut self.shapes, hit);
                        }
                    }
                }
            }
        }
    }
}
