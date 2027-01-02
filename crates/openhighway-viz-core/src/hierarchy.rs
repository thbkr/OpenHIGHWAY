//! The cell hierarchy with a spatial index per cell. Cells are never flattened: queries descend
//! only into instances that are visible and large enough on screen.

use openhighway_core::{CoreError, Result};
use rayon::prelude::*;
use std::collections::HashMap;
use std::ops::ControlFlow;

use crate::gds::{ArraySpec, Library, RawCell, RawRef};
use crate::geometry::{
    Affine, Bounds, DbuRect, EMPTY, area, decompose, intersects, to_bounds, union,
};
use crate::index::{Children, NodeId, PackedTree, fold_levels, sort_spatially};

mod hits;

pub(crate) use hits::distance;

/// Real designs have around ten levels. The limit protects the recursion below.
const MAX_DEPTH: u32 = 200;
/// Thin shapes are at least drawn this strongly, so that wires do not disappear.
const MIN_COVERAGE: f64 = 0.3;

/// Index into [`Hierarchy::layers`].
type LayerId = u16;

#[derive(Debug)]
pub(crate) struct Hierarchy {
    pub(crate) um_per_dbu: f64,
    /// (layer, datatype) in painting order.
    pub(crate) layers: Vec<(u16, u16)>,
    pub(crate) top: u32,
    cells: Vec<Cell>,
    matrices: Vec<[f64; 4]>,
    arrays: Vec<ArraySpec>,
    instance_count: u64,
}

#[derive(Debug, Default)]
struct Cell {
    name: String,
    bounds: Bounds,
    shapes: Vec<LayerShapes>,
    refs: Vec<Ref>,
    ref_tree: PackedTree,
    /// Drawn area per layer below each node of `ref_tree`.
    ref_areas: Vec<Vec<LayerAreas>>,
    /// Drawn area per layer of the whole cell.
    areas: LayerAreas,
    /// Shapes including those of all instances below.
    flat_shapes: f64,
}

type LayerAreas = Box<[(LayerId, f32)]>;

#[derive(Debug)]
struct LayerShapes {
    layer: LayerId,
    rects: Vec<DbuRect>,
    tree: PackedTree,
    /// Drawn area below each node of `tree`.
    areas: Vec<Vec<f32>>,
}

/// Kept small: a large design has tens of millions of these.
#[derive(Debug, Clone, Copy)]
struct Ref {
    cell: u32,
    origin: [i32; 2],
    matrix: u32,
    /// Index into [`Hierarchy::arrays`], or `NO_ARRAY`.
    array: u32,
}

const NO_ARRAY: u32 = u32::MAX;

/// What to extract. Coordinates are database units of the top cell.
pub(crate) struct Query<'a> {
    pub(crate) view: Bounds,
    /// Anything smaller than this in both directions is replaced by a box standing for it.
    pub(crate) detail: [f64; 2],
    /// By `LayerId`.
    pub(crate) visible: &'a [bool],
    pub(crate) max_shapes: usize,
}

/// A rectangle in database units of the top cell, and how much of it is actually covered.
pub(crate) type Shape = (Bounds, f32);

impl Hierarchy {
    pub(crate) fn build(library: Library, paint_order: impl Fn((u16, u16)) -> u32) -> Result<Self> {
        let order = children_first(&library.cells)?;
        let top = top_cell(&library.cells, &order)?;

        let mut layers: Vec<(u16, u16)> = library
            .cells
            .iter()
            .flat_map(|c| c.shapes.keys().copied())
            .collect();
        layers.sort_unstable_by_key(|key| (paint_order(*key), *key));
        layers.dedup();
        let layer_ids: HashMap<_, _> = layers.iter().zip(0..).map(|(k, i)| (*k, i)).collect();

        // Before those without any shapes are left out below.
        let placed = library.cells.iter().flat_map(|c| &c.refs);
        let counts = placed.map(|r| r.array.map_or(1, |a| u64::from(a.cols) * u64::from(a.rows)));
        let instance_count = counts.fold(0, u64::saturating_add);
        let mut matrix_ids: HashMap<[u64; 4], u32> = HashMap::new();
        let mut this = Self {
            um_per_dbu: library.um_per_dbu,
            layers,
            top,
            cells: Vec::new(),
            matrices: Vec::new(),
            arrays: Vec::new(),
            instance_count,
        };
        let mut raw_refs = Vec::new();
        let mut shapes = Vec::new();
        for cell in library.cells {
            this.cells.push(Cell {
                name: cell.name,
                bounds: EMPTY,
                ..Cell::default()
            });
            raw_refs.push(cell.refs);
            shapes.push(cell.shapes);
        }
        let indexed: Vec<Vec<LayerShapes>> = shapes
            .into_par_iter()
            .map(|by_layer| {
                let mut shapes: Vec<LayerShapes> = by_layer
                    .into_iter()
                    .filter(|(_, rects)| !rects.is_empty())
                    .map(|(key, rects)| LayerShapes::new(layer_ids[&key], rects))
                    .collect();
                shapes.sort_unstable_by_key(|s| s.layer);
                shapes
            })
            .collect();
        for (cell, shapes) in this.cells.iter_mut().zip(indexed) {
            cell.shapes = shapes;
        }

        for id in order {
            let mut refs = Vec::new();
            for r in std::mem::take(&mut raw_refs[id as usize]) {
                if this.cells[r.cell as usize].flat_shapes > 0.0 {
                    refs.push(this.store_ref(r, &mut matrix_ids));
                }
            }
            this.finish_cell(id, refs);
        }
        Ok(this)
    }

    fn store_ref(&mut self, r: RawRef, matrix_ids: &mut HashMap<[u64; 4], u32>) -> Ref {
        let next = self.matrices.len() as u32;
        let matrix = *matrix_ids.entry(r.matrix.map(f64::to_bits)).or_insert(next);
        if matrix == next {
            self.matrices.push(r.matrix);
        }
        let array = r.array.map_or(NO_ARRAY, |spec| {
            self.arrays.push(spec);
            self.arrays.len() as u32 - 1
        });
        Ref {
            cell: r.cell,
            origin: r.origin,
            matrix,
            array,
        }
    }

    /// Computes everything that depends on the cells below, which must be finished.
    fn finish_cell(&mut self, id: u32, mut refs: Vec<Ref>) {
        sort_spatially(&mut refs, |r| self.ref_bounds(r));
        let ref_tree = PackedTree::new(&refs, |r| self.ref_bounds(r));
        let ref_areas = fold_levels(
            &refs,
            |group| {
                sum_areas(group.iter().map(|r| {
                    let scale = self.placement(r).determinant().abs() * f64::from(self.count(r));
                    (&self.cells[r.cell as usize].areas, scale as f32)
                }))
            },
            |nodes: &[LayerAreas]| sum_areas(nodes.iter().map(|areas| (areas, 1.0))),
        );

        let cell = &self.cells[id as usize];
        let own_areas: LayerAreas = cell
            .shapes
            .iter()
            .map(|s| (s.layer, s.areas[s.areas.len() - 1][0]))
            .collect();
        let below = ref_areas.last().map(|root| &root[0]);
        let areas = sum_areas([&own_areas].into_iter().chain(below).map(|a| (a, 1.0)));
        let bounds = cell
            .shapes
            .iter()
            .map(|s| s.tree.total_bounds())
            .fold(ref_tree.total_bounds(), union);
        let own_shapes: usize = cell.shapes.iter().map(|s| s.rects.len()).sum();
        let flat_shapes = refs.iter().fold(own_shapes as f64, |sum, r| {
            sum + self.cells[r.cell as usize].flat_shapes * f64::from(self.count(r))
        });

        let cell = &mut self.cells[id as usize];
        cell.refs = refs;
        cell.ref_tree = ref_tree;
        cell.ref_areas = ref_areas;
        cell.areas = areas;
        cell.bounds = bounds;
        cell.flat_shapes = flat_shapes;
    }

    /// Transform of the (first) instance into its parent cell.
    fn placement(&self, r: &Ref) -> Affine {
        Affine {
            m: self.matrices[r.matrix as usize],
            t: r.origin.map(f64::from),
        }
    }

    fn array(&self, r: &Ref) -> Option<&ArraySpec> {
        (r.array != NO_ARRAY).then(|| &self.arrays[r.array as usize])
    }

    fn count(&self, r: &Ref) -> u32 {
        self.array(r).map_or(1, |a| a.cols * a.rows)
    }

    /// Bounds in the parent cell, of all elements in case of an array.
    fn ref_bounds(&self, r: &Ref) -> Bounds {
        let first = self
            .placement(r)
            .apply_bounds(&self.cells[r.cell as usize].bounds);
        match self.array(r) {
            Some(a) => block_bounds(&first, a, [0, a.cols], [0, a.rows]),
            None => first,
        }
    }

    pub(crate) fn top_name(&self) -> &str {
        &self.cells[self.top as usize].name
    }

    /// Number of different cells, also of those that the top cell does not use.
    pub(crate) fn cell_count(&self) -> u64 {
        self.cells.len() as u64
    }

    /// Number of instances in all cells, each cell taken once. Every element of an array counts.
    pub(crate) fn instance_count(&self) -> u64 {
        self.instance_count
    }

    /// Bounds of the top cell in database units.
    pub(crate) fn bounds(&self) -> Bounds {
        self.cells[self.top as usize].bounds
    }

    /// Number of rectangles if the design was flattened.
    pub(crate) fn flat_shapes(&self) -> f64 {
        self.cells[self.top as usize].flat_shapes
    }

    /// Layers used below the top cell.
    pub(crate) fn used_layers(&self) -> impl Iterator<Item = (u16, u16)> {
        let areas = &self.cells[self.top as usize].areas;
        areas.iter().map(|(id, _)| self.layers[usize::from(*id)])
    }

    /// Collects visible shapes by layer. Returns `None` if there are more than allowed.
    pub(crate) fn extract(&self, query: &Query) -> Option<Vec<Vec<Shape>>> {
        let mut visitor = Visitor {
            hierarchy: self,
            query,
            shapes: vec![Vec::new(); self.layers.len()],
            count: 0,
        };
        match visitor.cell(self.top, &Affine::IDENTITY) {
            ControlFlow::Continue(()) => Some(visitor.shapes),
            ControlFlow::Break(()) => None,
        }
    }
}

impl LayerShapes {
    fn new(layer: LayerId, mut rects: Vec<DbuRect>) -> Self {
        rects.shrink_to_fit();
        sort_spatially(&mut rects, to_bounds);
        let tree = PackedTree::new(&rects, to_bounds);
        let areas = fold_levels(
            &rects,
            |group| group.iter().map(|r| area(&to_bounds(r)) as f32).sum(),
            |nodes: &[f32]| nodes.iter().sum(),
        );
        Self {
            layer,
            rects,
            tree,
            areas,
        }
    }
}

fn sum_areas<'a>(parts: impl Iterator<Item = (&'a LayerAreas, f32)>) -> LayerAreas {
    let mut sum: Vec<(LayerId, f32)> = Vec::new();
    for (areas, scale) in parts {
        for &(layer, area) in areas {
            match sum.binary_search_by_key(&layer, |(l, _)| *l) {
                Ok(i) => sum[i].1 += area * scale,
                Err(i) => sum.insert(i, (layer, area * scale)),
            }
        }
    }
    sum.into()
}

/// Bounds of the array elements `cols[0]..cols[1]` x `rows[0]..rows[1]`.
fn block_bounds(first: &Bounds, a: &ArraySpec, cols: [u32; 2], rows: [u32; 2]) -> Bounds {
    let mut all = EMPTY;
    for c in [cols[0], cols[1] - 1] {
        for r in [rows[0], rows[1] - 1] {
            let shift = array_shift(a, c, r);
            all = union(
                all,
                [
                    first[0] + shift[0],
                    first[1] + shift[1],
                    first[2] + shift[0],
                    first[3] + shift[1],
                ],
            );
        }
    }
    all
}

fn array_shift(a: &ArraySpec, col: u32, row: u32) -> [f64; 2] {
    let (c, r) = (f64::from(col), f64::from(row));
    [0, 1].map(|i| c * a.col_step[i] + r * a.row_step[i])
}

/// Orders cells so that each one comes after the cells it contains.
fn children_first(cells: &[RawCell]) -> Result<Vec<u32>> {
    let mut parents: Vec<Vec<u32>> = vec![Vec::new(); cells.len()];
    let mut open_children = vec![0u32; cells.len()];
    for (id, cell) in cells.iter().enumerate() {
        let mut children: Vec<u32> = cell.refs.iter().map(|r| r.cell).collect();
        children.sort_unstable();
        children.dedup();
        open_children[id] = children.len() as u32;
        for child in children {
            parents[child as usize].push(id as u32);
        }
    }
    let mut depth = vec![0u32; cells.len()];
    let mut order: Vec<u32> = (0..cells.len() as u32)
        .filter(|id| open_children[*id as usize] == 0)
        .collect();
    let mut next = 0;
    while let Some(&id) = order.get(next) {
        next += 1;
        for &parent in &parents[id as usize] {
            let p = parent as usize;
            depth[p] = depth[p].max(depth[id as usize] + 1);
            if depth[p] > MAX_DEPTH {
                return Err(CoreError::Runtime(format!(
                    "layout cell '{}' is nested too deeply",
                    cells[p].name
                )));
            }
            open_children[p] -= 1;
            if open_children[p] == 0 {
                order.push(parent);
            }
        }
    }
    if order.len() < cells.len() {
        let cell = open_children.iter().position(|n| *n > 0).unwrap_or(0);
        return Err(CoreError::Runtime(format!(
            "layout cell '{}' contains itself",
            cells[cell].name
        )));
    }
    Ok(order)
}

/// The cell that no other cell uses. Libraries may have several; the design is the one with the
/// most content.
fn top_cell(cells: &[RawCell], order: &[u32]) -> Result<u32> {
    let mut is_used = vec![false; cells.len()];
    let mut size = vec![0f64; cells.len()];
    for &id in order {
        let cell = &cells[id as usize];
        size[id as usize] = cell.shapes.values().map(|s| s.len() as f64).sum();
        for r in &cell.refs {
            is_used[r.cell as usize] = true;
            let count = r
                .array
                .map_or(1.0, |a| f64::from(a.cols) * f64::from(a.rows));
            size[id as usize] += size[r.cell as usize] * count;
        }
    }
    (0..cells.len())
        .filter(|id| !is_used[*id])
        .max_by(|a, b| size[*a].total_cmp(&size[*b]))
        .map(|id| id as u32)
        .ok_or_else(|| CoreError::Runtime("the layout contains no cells".into()))
}

struct Visitor<'a> {
    hierarchy: &'a Hierarchy,
    query: &'a Query<'a>,
    shapes: Vec<Vec<Shape>>,
    count: usize,
}

impl Visitor<'_> {
    fn cell(&mut self, id: u32, to_top: &Affine) -> ControlFlow<()> {
        let cell = &self.hierarchy.cells[id as usize];
        let view = to_top.inverse().apply_bounds(&self.query.view);
        let size = LocalSize::new(to_top, self.query.detail);
        for shapes in &cell.shapes {
            if self.query.visible[usize::from(shapes.layer)] {
                self.layer(shapes, to_top, &view, &size)?;
            }
        }
        self.instances(cell, to_top, &view, &size)
    }

    fn layer(
        &mut self,
        shapes: &LayerShapes,
        to_top: &Affine,
        view: &Bounds,
        size: &LocalSize,
    ) -> ControlFlow<()> {
        let mut stack: Vec<NodeId> = shapes.tree.root().into_iter().collect();
        while let Some(node) = stack.pop() {
            let bounds = shapes.tree.bounds(node);
            if !intersects(bounds, view) {
                continue;
            }
            if size.is_detail(bounds) {
                let covered = f64::from(shapes.areas[node.level][node.index]) / area(bounds);
                self.emit(shapes.layer, to_top, bounds, covered)?;
                continue;
            }
            match shapes.tree.children(node, shapes.rects.len()) {
                Children::Nodes(range) => stack.extend(below(node, range)),
                Children::Items(range) => {
                    for rect in &shapes.rects[range] {
                        let bounds = to_bounds(rect);
                        if intersects(&bounds, view) {
                            self.emit(shapes.layer, to_top, &bounds, size.coverage(&bounds))?;
                        }
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    fn instances(
        &mut self,
        cell: &Cell,
        to_top: &Affine,
        view: &Bounds,
        size: &LocalSize,
    ) -> ControlFlow<()> {
        let hierarchy = self.hierarchy;
        let mut stack: Vec<NodeId> = cell.ref_tree.root().into_iter().collect();
        while let Some(node) = stack.pop() {
            let bounds = cell.ref_tree.bounds(node);
            if !intersects(bounds, view) {
                continue;
            }
            if size.is_detail(bounds) {
                self.summary(&cell.ref_areas[node.level][node.index], 1.0, to_top, bounds)?;
                continue;
            }
            match cell.ref_tree.children(node, cell.refs.len()) {
                Children::Nodes(range) => stack.extend(below(node, range)),
                Children::Items(range) => {
                    for r in &cell.refs[range] {
                        let placement = hierarchy.placement(r);
                        let first =
                            placement.apply_bounds(&hierarchy.cells[r.cell as usize].bounds);
                        match hierarchy.array(r) {
                            None => self.instance(r, &placement, &first, 1, to_top, view, size)?,
                            Some(a) => {
                                self.elements(r, a, &placement, &first, to_top, view, size)?;
                            }
                        }
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    /// Visits the visible elements of an array, in blocks if they are tiny.
    #[allow(clippy::too_many_arguments)]
    fn elements(
        &mut self,
        r: &Ref,
        a: &ArraySpec,
        placement: &Affine,
        first: &Bounds,
        to_top: &Affine,
        view: &Bounds,
        size: &LocalSize,
    ) -> ControlFlow<()> {
        // Without any size there is nothing to see, and blocks could not be formed.
        let block = |step: [f64; 2], count: u32| {
            let fits = size.steps_within_detail(step).min(f64::from(count));
            if size.is_detail(first) {
                fits.max(1.0) as u32
            } else {
                1
            }
        };
        let (block_cols, block_rows) = (block(a.col_step, a.cols), block(a.row_step, a.rows));
        let [cols, rows] = visible_elements(a, first, view);
        // Blocks start at fixed positions, so they do not flicker while panning.
        let mut col = cols[0] / block_cols * block_cols;
        while col < cols[1] {
            let col_end = (col + block_cols).min(a.cols);
            let mut row = rows[0] / block_rows * block_rows;
            while row < rows[1] {
                let row_end = (row + block_rows).min(a.rows);
                let bounds = block_bounds(first, a, [col, col_end], [row, row_end]);
                let shift = array_shift(a, col, row);
                let placement = Affine {
                    m: placement.m,
                    t: [placement.t[0] + shift[0], placement.t[1] + shift[1]],
                };
                let count = (col_end - col) * (row_end - row);
                self.instance(r, &placement, &bounds, count, to_top, view, size)?;
                row = row_end;
            }
            col = col_end;
        }
        ControlFlow::Continue(())
    }

    /// Visits one instance, or a block of `count` tiny ones, with `bounds` in the parent cell.
    #[allow(clippy::too_many_arguments)]
    fn instance(
        &mut self,
        r: &Ref,
        placement: &Affine,
        bounds: &Bounds,
        count: u32,
        to_top: &Affine,
        view: &Bounds,
        size: &LocalSize,
    ) -> ControlFlow<()> {
        if !intersects(bounds, view) {
            return ControlFlow::Continue(());
        }
        if count == 1 && !size.is_detail(bounds) {
            return self.cell(r.cell, &to_top.compose(placement));
        }
        let scale = placement.determinant().abs() * f64::from(count);
        let areas = &self.hierarchy.cells[r.cell as usize].areas;
        self.summary(areas, scale, to_top, bounds)
    }

    /// Draws one box per layer in place of everything inside `bounds`.
    fn summary(
        &mut self,
        areas: &LayerAreas,
        scale: f64,
        to_top: &Affine,
        bounds: &Bounds,
    ) -> ControlFlow<()> {
        for &(layer, covered) in areas {
            if self.query.visible[usize::from(layer)] {
                let coverage = f64::from(covered) * scale / area(bounds);
                self.emit(layer, to_top, bounds, coverage)?;
            }
        }
        ControlFlow::Continue(())
    }

    fn emit(
        &mut self,
        layer: LayerId,
        to_top: &Affine,
        bounds: &Bounds,
        coverage: f64,
    ) -> ControlFlow<()> {
        let coverage = coverage.min(1.0) as f32;
        let out = &mut self.shapes[usize::from(layer)];
        let before = out.len();
        if to_top.is_orthogonal() {
            out.push((to_top.apply_bounds(bounds), coverage));
        } else {
            let mut rects = Vec::new();
            decompose(&[&to_top.corners(bounds)], &mut rects);
            out.extend(rects.iter().map(|r| (to_bounds(r), coverage)));
        }
        self.count += out.len() - before;
        if self.count > self.query.max_shapes {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}

fn below(node: NodeId, range: std::ops::Range<usize>) -> impl Iterator<Item = NodeId> {
    range.map(move |index| NodeId {
        level: node.level - 1,
        index,
    })
}

/// Sizes on screen, in multiples of the detail limit, for boxes in the coordinates of a cell.
struct LocalSize {
    x: [f64; 2],
    y: [f64; 2],
}

impl LocalSize {
    fn new(to_top: &Affine, detail: [f64; 2]) -> Self {
        let m = to_top.m.map(f64::abs);
        Self {
            x: [m[0] / detail[0], m[1] / detail[0]],
            y: [m[2] / detail[1], m[3] / detail[1]],
        }
    }

    fn of(&self, b: &Bounds) -> [f64; 2] {
        let (w, h) = (b[2] - b[0], b[3] - b[1]);
        [self.x[0] * w + self.x[1] * h, self.y[0] * w + self.y[1] * h]
    }

    fn is_detail(&self, b: &Bounds) -> bool {
        let [w, h] = self.of(b);
        w < 1.0 && h < 1.0
    }

    /// Share of the covered pixels that a shape thinner than a pixel fills.
    fn coverage(&self, b: &Bounds) -> f64 {
        let [w, h] = self.of(b).map(|s| (s * PIXELS_PER_DETAIL).min(1.0));
        (w * h).max(MIN_COVERAGE)
    }

    fn steps_within_detail(&self, step: [f64; 2]) -> f64 {
        let [w, h] = self.of(&[0.0, 0.0, step[0].abs(), step[1].abs()]);
        1.0 / w.max(h)
    }
}

/// Size of the smallest boxes drawn, see [`Query::detail`].
pub(crate) const PIXELS_PER_DETAIL: f64 = 2.0;

/// Ranges of columns and rows that may be visible.
fn visible_elements(a: &ArraySpec, first: &Bounds, view: &Bounds) -> [[u32; 2]; 2] {
    // A single column or row has no meaningful step. Any other direction will do.
    let mut col = a.col_step;
    let mut row = a.row_step;
    if a.cols == 1 {
        col = [-row[1], row[0]];
    }
    if a.rows == 1 {
        row = [-col[1], col[0]];
    }
    let lattice = Affine {
        m: [col[0], row[0], col[1], row[1]],
        t: [0.0, 0.0],
    };
    if lattice.determinant() == 0.0 {
        return [[0, a.cols], [0, a.rows]];
    }
    // Shifts for which the first element would reach into the view.
    let shifts = [
        view[0] - first[2],
        view[1] - first[3],
        view[2] - first[0],
        view[3] - first[1],
    ];
    let index = lattice.inverse().apply_bounds(&shifts);
    // One more on each side makes up for rounding.
    let range = |low: f64, high: f64, count: u32| {
        let start = (low.ceil() - 1.0).clamp(0.0, f64::from(count)) as u32;
        let end = (high.floor() + 2.0).clamp(f64::from(start), f64::from(count)) as u32;
        [start, end]
    };
    [
        range(index[0], index[2], a.cols),
        range(index[1], index[3], a.rows),
    ]
}
