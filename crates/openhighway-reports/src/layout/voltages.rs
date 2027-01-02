//! Maps of the voltage drop from what `analyze_power_grid -voltage_file` of OpenROAD writes: a table
//! with the voltage at every cell.

use openhighway_core::{HeatmapKind, IrDropNetSummary, LayoutHeatmap};
use openhighway_viz_core::{PlacedDesign, heatmap, heatmap_bins};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Bins of a layout whose rows are unknown.
const ROW_HEIGHT_UM: f64 = 3.0;

struct Node {
    at_um: [f64; 2],
    volts: f64,
}

/// One map for each net, that with the worst drop first, and warnings.
pub(super) fn heatmaps(
    files: &[(String, PathBuf)],
    supplies: &[IrDropNetSummary],
    design: Option<&PlacedDesign>,
) -> (Vec<LayoutHeatmap>, Vec<String>) {
    let mut maps = Vec::new();
    let mut warnings = Vec::new();
    for (net, file) in files {
        let nodes = read(file).filter(|nodes| !nodes.is_empty());
        let Some(nodes) = nodes else {
            warnings.push(format!("The voltages of net {net} cannot be read"));
            continue;
        };
        let supply = supplies.iter().find(|s| s.net_name == *net);
        let supply = supply.and_then(|s| s.supply_v);
        let die = design.map(|design| (design.die_um, design.row_height_um));
        let label = format!("IR drop {net}");
        maps.extend(map(HeatmapKind::IrDrop, &label, &nodes, supply, die));
    }
    maps.sort_by(|a, b| b.max_value.total_cmp(&a.max_value));
    (maps, warnings)
}

/// A map of the drop in one net, from a file with the voltage at every cell. `supply` is the voltage that the
/// report tells, and `die` the area of the layout and the height of its rows, both in µm. None if the file cannot
/// be read, or if it has no cells.
pub fn ir_drop_heatmap(
    kind: HeatmapKind,
    label: &str,
    file: &Path,
    supply: Option<f64>,
    die: Option<([f64; 4], f64)>,
) -> Option<LayoutHeatmap> {
    let nodes = read(file).filter(|nodes| !nodes.is_empty())?;
    map(kind, label, &nodes, supply, die)
}

/// `Instance,Terminal,Layer,X location,Y location,Voltage`. Older versions have fewer columns.
fn read(file: &Path) -> Option<Vec<Node>> {
    let mut lines = BufReader::new(File::open(file).ok()?).split(b'\n');
    let first = String::from_utf8_lossy(&lines.next()?.ok()?).to_lowercase();
    let names: Vec<&str> = first.split(',').map(str::trim).collect();
    let column = |start: &str| names.iter().position(|name| name.starts_with(start));
    let columns = [column("x")?, column("y")?, column("voltage")?];
    let mut nodes = Vec::new();
    for line in lines {
        let line = line.ok()?;
        let line = String::from_utf8_lossy(&line);
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        let number = |i: usize| cells.get(i)?.parse::<f64>().ok().filter(|v| v.is_finite());
        // The last line is not complete if the disk was full.
        if let [Some(x), Some(y), Some(volts)] = columns.map(number) {
            let at_um = [x, y];
            nodes.push(Node { at_um, volts });
        }
    }
    Some(nodes)
}

/// The worst drop in each bin, in millivolts. For a ground net, that is how much it is lifted.
fn map(
    kind: HeatmapKind,
    label: &str,
    nodes: &[Node],
    supply: Option<f64>,
    die: Option<([f64; 4], f64)>,
) -> Option<LayoutHeatmap> {
    let highest = nodes.iter().map(|n| n.volts).fold(f64::MIN, f64::max);
    let lowest = nodes.iter().map(|n| n.volts).fold(f64::MAX, f64::min);
    // Without its report, the supply is about the highest voltage. The report of a ground net has
    // the supply that its drop is compared with.
    let is_ground = match supply {
        Some(supply) => highest < supply * 0.5,
        None => lowest.abs() < highest.abs() * 0.5 || highest < 0.1,
    };
    let ideal = if is_ground {
        0.0
    } else {
        supply.unwrap_or(highest)
    };

    let (bounds, row_height) = match die {
        Some(die) => die,
        None => {
            let points = nodes
                .iter()
                .map(|n| [n.at_um[0], n.at_um[1], n.at_um[0], n.at_um[1]]);
            (points.reduce(super::enclosing)?, ROW_HEIGHT_UM)
        }
    };
    let [cols, rows] = heatmap_bins(bounds, row_height)?;
    let bin = |at: f64, low: f64, high: f64, count: usize| {
        let position = (at - low) / (high - low) * count as f64;
        (position.max(0.0) as usize).min(count - 1)
    };
    let mut worst: Vec<Option<f64>> = vec![None; cols * rows];
    for node in nodes {
        let col = bin(node.at_um[0], bounds[0], bounds[2], cols);
        let row = bin(node.at_um[1], bounds[1], bounds[3], rows);
        let drop = (ideal - node.volts).abs() * 1e3;
        let value = &mut worst[row * cols + col];
        *value = Some(value.map_or(drop, |known| known.max(drop)));
    }
    let values = spread(worst, cols, rows);
    let values = values.into_iter().map(|v| v as f32).collect();
    Some(heatmap(kind, label, "mV", bounds, cols, values))
}

/// Gives bins without a cell the value of the closest one that has some. The voltage does not jump
/// between them, and a zero there would look like a perfect supply.
fn spread(mut values: Vec<Option<f64>>, cols: usize, rows: usize) -> Vec<f64> {
    let known = (0..values.len()).filter(|i| values[*i].is_some());
    let mut queue: VecDeque<usize> = known.collect();
    while let Some(i) = queue.pop_front() {
        let (col, row) = (i % cols, i / cols);
        let neighbours = [
            (col > 0).then(|| i - 1),
            (col + 1 < cols).then(|| i + 1),
            (row > 0).then(|| i - cols),
            (row + 1 < rows).then(|| i + cols),
        ];
        for neighbour in neighbours.into_iter().flatten() {
            if values[neighbour].is_none() {
                values[neighbour] = values[i];
                queue.push_back(neighbour);
            }
        }
    }
    values.into_iter().map(Option::unwrap_or_default).collect()
}
