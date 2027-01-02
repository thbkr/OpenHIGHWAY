//! Where the pads are, for the package and the board.

use openhighway_core::{PinEdge, Result};
use serde::Serialize;

use super::cells::Kind;
use super::ring::{Outline, Pad, Ring};

#[derive(Serialize)]
struct PinMap<'a> {
    generator: &'a str,
    chip: &'a str,
    core: &'a str,
    pdk: &'a str,
    io_library: &'a str,
    /// Of all coordinates, which begin at the lower left corner of the die.
    unit: &'a str,
    die_size: [f64; 2],
    core_bounds: [f64; 4],
    /// Counterclockwise from the upper end of the west edge, as the pins of packages.
    pads: Vec<PadEntry<'a>>,
}

#[derive(Serialize)]
struct PadEntry<'a> {
    /// None for cells without a bond pad.
    pin: Option<usize>,
    instance: &'a str,
    cell: &'a str,
    role: openhighway_core::PadRole,
    edge: PinEdge,
    /// Position on the edge from the left or the bottom, beginning with zero.
    position: usize,
    /// Port of the chip or supply.
    net: Option<&'a str>,
    /// Port of the core.
    signal: Option<&'a str>,
    outline: Rectangle,
    bondpad: Option<BondpadEntry>,
}

#[derive(Serialize)]
struct Rectangle {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Serialize)]
struct BondpadEntry {
    center: [f64; 2],
    outline: Rectangle,
}

impl From<Outline> for Rectangle {
    fn from(Outline([x, y, width, height]): Outline) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// `nets` has one entry for each pad of the ring.
pub(super) fn pin_map(
    ring: &Ring,
    nets: &[Option<String>],
    [chip, core, pdk]: [&str; 3],
    core_bounds: [f64; 4],
) -> Result<String> {
    let mut entries = Vec::new();
    for edge in [PinEdge::West, PinEdge::South, PinEdge::East, PinEdge::North] {
        let pads = ring.pads.iter().zip(nets);
        let on_edge = pads.filter(|(pad, _)| pad.plan.edge == edge);
        let mut on_edge: Vec<(usize, (&Pad, &Option<String>))> = on_edge.enumerate().collect();
        if matches!(edge, PinEdge::West | PinEdge::North) {
            on_edge.reverse();
        }
        entries.extend(on_edge);
    }
    let mut pins = 1..;
    let pads = entries.into_iter().filter_map(|(position, (pad, net))| {
        let cell = pad.cell?;
        let bondpad = ring.opening(pad).filter(|_| pad.plan.bondpad);
        let signal = super::ring::signal(pad.plan);
        Some(PadEntry {
            pin: bondpad.and_then(|_| pins.next()),
            instance: &pad.plan.instance_name,
            cell: cell.name,
            role: pad.plan.role,
            edge: pad.plan.edge,
            position,
            net: net.as_deref(),
            signal: signal.filter(|_| !matches!(pad.kind, Kind::Supply(_) | Kind::Passive)),
            outline: ring.outline(pad)?.into(),
            bondpad: bondpad.map(|outline| BondpadEntry {
                center: outline.center(),
                outline: outline.into(),
            }),
        })
    });
    let map = PinMap {
        generator: "OpenHIGHWAY",
        chip,
        core,
        pdk,
        io_library: ring.library.name,
        unit: "um",
        die_size: ring.die,
        core_bounds,
        pads: pads.collect(),
    };
    Ok(serde_json::to_string_pretty(&map)? + "\n")
}
