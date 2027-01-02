//! Maps of how full a placed design is, and of how crowded its wiring will be.

use openhighway_core::{HeatmapKind, LayoutHeatmap};

use crate::def::{PlacedDesign, middle};
use crate::geometry::{Bounds, area, union};

/// Bins along each side of the die.
const MIN_BINS: f64 = 16.0;
const MAX_BINS: f64 = 64.0;
/// A bin should have room for a few rows of cells. Smaller ones would show single cells.
const ROWS_PER_BIN: f64 = 2.0;

/// Columns and rows of a map over an area, with bins that are about square. None if the area is empty.
pub fn heatmap_bins(bounds_um: [f64; 4], row_height_um: f64) -> Option<[usize; 2]> {
    let [x0, y0, x1, y1] = bounds_um;
    let size = [x1 - x0, y1 - y0];
    if !size.iter().all(|s| s.is_finite() && *s > 0.0) {
        return None;
    }
    let bin = row_height_um * ROWS_PER_BIN;
    Some(size.map(|s| (s / bin).ceil().clamp(MIN_BINS, MAX_BINS) as usize))
}

/// Bins over the die, the lowest row first.
struct Grid {
    bounds: Bounds,
    cols: usize,
    rows: usize,
    values: Vec<f64>,
}

impl Grid {
    /// None if the design has no area.
    fn new(design: &PlacedDesign) -> Option<Self> {
        let bounds = design.die_um;
        let [cols, rows] = heatmap_bins(bounds, design.row_height_um)?;
        Some(Self {
            bounds,
            cols,
            rows,
            values: vec![0.0; cols * rows],
        })
    }

    fn bin_size(&self) -> [f64; 2] {
        let [x0, y0, x1, y1] = self.bounds;
        [(x1 - x0) / self.cols as f64, (y1 - y0) / self.rows as f64]
    }

    /// Adds `weight` for every square micrometer of a box, to the bins it covers.
    fn add(&mut self, bounds: &Bounds, weight: f64) {
        let [width, height] = self.bin_size();
        // First and last bin along an axis, and how much of a bin is covered.
        let range = |low: f64, high: f64, origin: f64, bin: f64, count: usize| {
            let first = ((low - origin) / bin).floor().max(0.0) as usize;
            let end = ((high - origin) / bin).ceil().max(0.0) as usize;
            first..end.min(count)
        };
        let overlap = |low: f64, high: f64, start: f64, bin: f64| {
            (high.min(start + bin) - low.max(start)).max(0.0)
        };
        let [x0, y0, x1, y1] = *bounds;
        for row in range(y0, y1, self.bounds[1], height, self.rows) {
            let start = self.bounds[1] + row as f64 * height;
            let covered = overlap(y0, y1, start, height);
            for col in range(x0, x1, self.bounds[0], width, self.cols) {
                let start = self.bounds[0] + col as f64 * width;
                let covered = covered * overlap(x0, x1, start, width);
                self.values[row * self.cols + col] += covered * weight;
            }
        }
    }

    /// `scale` applies to the average of the weights over a bin.
    fn finish(self, kind: HeatmapKind, label: &str, unit: &str, scale: f64) -> LayoutHeatmap {
        let [width, height] = self.bin_size();
        let scale = scale / (width * height);
        let values = self.values.into_iter().map(|v| (v * scale) as f32);
        heatmap(kind, label, unit, self.bounds, self.cols, values.collect())
    }
}

/// `values` are in rows of `cols` bins, the lowest row first.
pub fn heatmap(
    kind: HeatmapKind,
    label: &str,
    unit: &str,
    bounds_um: [f64; 4],
    cols: usize,
    values: Vec<f32>,
) -> LayoutHeatmap {
    let range = values
        .iter()
        .fold([f32::INFINITY, f32::NEG_INFINITY], |r, v| {
            [r[0].min(*v), r[1].max(*v)]
        });
    let [min_value, max_value] = if values.is_empty() { [0.0; 2] } else { range };
    LayoutHeatmap {
        kind,
        label: label.into(),
        unit: unit.into(),
        bounds_um,
        cols: cols as u32,
        rows: (values.len() / cols.max(1)) as u32,
        min_value: f64::from(min_value),
        max_value: f64::from(max_value),
        values,
    }
}

impl PlacedDesign {
    /// Share of the area that cells and macros take up, in percent. Filler cells do not count: with
    /// them, the whole core is always full. None if nothing has been placed.
    pub fn density(&self) -> Option<LayoutHeatmap> {
        let mut grid = Grid::new(self)?;
        let mut placed = self.instances.iter().filter(|i| !i.is_filler).peekable();
        placed.peek()?;
        for instance in placed {
            grid.add(&instance.bounds_um, 1.0);
        }
        Some(grid.finish(HeatmapKind::Density, "Placement density", "%", 100.0))
    }

    /// Estimate of the wiring demand by RUDY (rectangular uniform wire density): each net needs at
    /// least half the perimeter of the box around its pins, spread evenly over that box. In percent of
    /// the routing tracks of all layers, or if the file has none, as wire length per area. None if no
    /// net connects anything that has been placed.
    pub fn congestion(&self) -> Option<LayoutHeatmap> {
        let mut grid = Grid::new(self)?;
        let mut has_nets = false;
        for net in &self.nets {
            let pins = net.terminals.iter().map(|t| {
                let [x, y] = self.position(*t);
                [x, y, x, y]
            });
            let Some(mut around) = pins.reduce(union).filter(|_| net.terminals.len() > 1) else {
                continue;
            };
            has_nets = true;
            let length = (around[2] - around[0]) + (around[3] - around[1]);
            // Wires need some room, even if all pins are in one row.
            let [x, y] = middle(&around);
            let half = self.row_height_um / 2.0;
            around = union(around, [x - half, y - half, x + half, y + half]);
            around = inside(around, &self.die_um);
            let size = area(&around);
            if size > 0.0 {
                grid.add(&around, length / size);
            }
        }
        if !has_nets {
            return None;
        }
        let label = "Routing congestion (RUDY estimate)";
        let kind = HeatmapKind::Congestion;
        Some(if self.tracks_per_um > 0.0 {
            grid.finish(kind, label, "%", 100.0 / self.tracks_per_um)
        } else {
            grid.finish(kind, label, "µm/µm²", 1.0)
        })
    }
}

fn inside(b: Bounds, limits: &Bounds) -> Bounds {
    [
        b[0].max(limits[0]),
        b[1].max(limits[1]),
        b[2].min(limits[2]),
        b[3].min(limits[3]),
    ]
}
