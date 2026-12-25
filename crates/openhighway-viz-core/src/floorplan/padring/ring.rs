//! Checks the pads of a plan, and places them around the die.

use openhighway_core::{PadPlacement, PadRole, PadringPlan, PinEdge};
use std::collections::HashSet;

use super::super::validate::Issues;
use super::cells::{Bridge, Cell, Kind, Library};

/// Positions are whole numbers, so that nothing is rounded on the way.
const NM_PER_UM: f64 = 1e3;
const MAX_DIE_UM: f64 = 1e6;

pub(super) const EDGES: [PinEdge; 4] =
    [PinEdge::North, PinEdge::South, PinEdge::East, PinEdge::West];

pub(super) fn edge_name(edge: PinEdge) -> &'static str {
    match edge {
        PinEdge::North => "north",
        PinEdge::South => "south",
        PinEdge::East => "east",
        PinEdge::West => "west",
    }
}

fn nm(um: f64) -> i64 {
    (um * NM_PER_UM).round() as i64
}

pub(super) fn um(nm: i64) -> f64 {
    nm as f64 / NM_PER_UM
}

/// Letters, digits and underscores work in Verilog, Tcl and DEF alike.
pub(super) fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A pad of the plan with its cell.
#[derive(Clone)]
pub(super) struct Pad<'a> {
    pub(super) plan: &'a PadPlacement,
    pub(super) kind: Kind,
    /// None if only the space is taken, which fillers use then.
    pub(super) cell: Option<PadCell<'a>>,
    /// From the lower or left end of the edge to the pad, and along the edge.
    pub(super) start: i64,
    pub(super) width: i64,
}

#[derive(Clone, Copy)]
pub(super) struct PadCell<'a> {
    pub(super) name: &'a str,
    /// Of another cell if this one is not known.
    pub(super) model: &'static Cell,
}

/// Cells that connect rails, and where they are.
pub(super) struct PlacedBridge {
    pub(super) bridge: &'static Bridge,
    pub(super) edge: PinEdge,
    pub(super) start: i64,
}

pub(super) struct Ring<'a> {
    pub(super) library: &'static Library,
    pub(super) corner: &'a str,
    /// Width and height.
    pub(super) die: [f64; 2],
    /// Space from the edge of the die to the inner end of the cells, in µm.
    pub(super) depth: f64,
    /// Those of the same edge follow each other from left to right, or from bottom to top.
    pub(super) pads: Vec<Pad<'a>>,
    pub(super) bridges: Vec<PlacedBridge>,
    /// Names of the nets of the rails.
    pub(super) nets: Vec<String>,
}

/// Lower left corner, width and height in µm.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Outline(pub(super) [f64; 4]);

impl Outline {
    /// Something at an edge of the die. `depth` is counted from there.
    fn at(die: [f64; 2], edge: PinEdge, along: f64, depth: f64, size: [f64; 2]) -> Self {
        let [width, height] = size;
        let round = |um: f64| (um * NM_PER_UM).round() / NM_PER_UM;
        let outline = match edge {
            PinEdge::South => [along, depth, width, height],
            PinEdge::North => [along, die[1] - depth - height, width, height],
            PinEdge::West => [depth, along, height, width],
            PinEdge::East => [die[0] - depth - height, along, height, width],
        };
        Self(outline.map(round))
    }

    pub(super) fn center(self) -> [f64; 2] {
        let [x, y, width, height] = self.0;
        let half = |start: f64, size: f64| ((start + size / 2.0) * NM_PER_UM).round() / NM_PER_UM;
        [half(x, width), half(y, height)]
    }
}

impl Ring<'_> {
    pub(super) fn outline(&self, pad: &Pad) -> Option<Outline> {
        let size = [um(pad.width), pad.cell?.model.size[1]];
        let depth = self.library.offset;
        Some(Outline::at(
            self.die,
            pad.plan.edge,
            um(pad.start),
            depth,
            size,
        ))
    }

    /// Where the wire is bonded. None for cells without a pad.
    pub(super) fn opening(&self, pad: &Pad) -> Option<Outline> {
        let cell = pad.cell?.model;
        if cell.kind == Kind::Passive {
            return None;
        }
        let [left, depth, width, height] = cell.opening;
        // The cells at the upper and at the left edge are mirrored, so it is always the same end.
        Some(Outline::at(
            self.die,
            pad.plan.edge,
            um(pad.start) + left,
            self.library.offset + depth,
            [width, height],
        ))
    }
}

/// The part of an edge that pads can use, in nm.
#[derive(Clone, Copy)]
struct Row {
    start: i64,
    end: i64,
}

fn row(library: &Library, die: [f64; 2], edge: PinEdge) -> Row {
    let (length, corner) = match edge {
        PinEdge::North | PinEdge::South => (die[0], library.corner_site.size[0]),
        PinEdge::East | PinEdge::West => (die[1], library.corner_site.size[1]),
    };
    let start = nm(library.offset) + nm(corner);
    Row {
        start,
        end: nm(length) - start,
    }
}

/// Whether the die and the margin make sense at all.
pub(super) fn check_size(plan: &PadringPlan, issues: &mut Issues) -> bool {
    let mut is_valid = true;
    for (value, what) in [(plan.die_width_um, "width"), (plan.die_height_um, "height")] {
        if !(value > 0.0 && value <= MAX_DIE_UM) {
            let message = format!("The die needs a {what} above 0 µm, not {value} µm");
            issues.error("invalid_die_size", None, message);
            is_valid = false;
        }
    }
    let margin = plan.pad_ring_margin_um;
    if !(margin > 0.0 && margin <= MAX_DIE_UM) {
        let message =
            format!("The margin between the die and the core must be above 0 µm, not {margin} µm");
        issues.error("invalid_pad_ring_margin", None, message);
        is_valid = false;
    } else if is_valid && 2.0 * margin >= plan.die_width_um.min(plan.die_height_um) {
        let message = format!(
            "Nothing is left for the core: the margin of {margin} µm is on both sides of a die of {} x {} µm",
            plan.die_width_um, plan.die_height_um
        );
        issues.error("empty_core_area", None, message);
        is_valid = false;
    }
    if let Some(pitch) = plan.pad_pitch_um
        && !(pitch > 0.0 && pitch <= MAX_DIE_UM)
    {
        let message = format!("The pad pitch must be above 0 µm, not {pitch} µm");
        issues.error("invalid_pad_pitch", None, message);
        is_valid = false;
    }
    is_valid
}

fn role_name(role: PadRole) -> &'static str {
    match role {
        PadRole::DigitalIn => "a digital input",
        PadRole::DigitalOut => "a digital output",
        PadRole::DigitalInout => "a bidirectional digital pad",
        PadRole::AnalogIo => "an analog pad",
        PadRole::VddCore => "a core supply",
        PadRole::VssCore => "a core ground",
        PadRole::VddIo => "an I/O supply",
        PadRole::VssIo => "an I/O ground",
        PadRole::Avdd => "an analog supply",
        PadRole::Avss => "an analog ground",
        PadRole::Corner => "a corner",
        PadRole::Spacer => "a spacer",
    }
}

/// Finds the cell of a pad.
fn choose<'a>(
    library: &'static Library,
    pad: &'a PadPlacement,
    kind: Kind,
    issues: &mut Issues,
) -> Option<PadCell<'a>> {
    let instance = Some(pad.instance_name.as_str());
    let default = library.cell(kind);
    let given = pad.cell_name.as_deref().map(str::trim);
    let Some(name) = given.filter(|name| !name.is_empty()) else {
        return default
            .filter(|_| kind != Kind::Passive)
            .map(|model| PadCell {
                name: model.name,
                model,
            });
    };
    if !is_name(name) {
        let message = format!("'{name}' is not the name of a cell");
        issues.error("invalid_pad_cell", instance, message);
        return None;
    }
    if let Some(model) = library.named(name).find(|cell| cell.kind == kind) {
        return Some(PadCell { name, model });
    }
    if library.named(name).next().is_some() || name == library.corner {
        let message = format!(
            "The cell '{name}' cannot be {}. Leave the cell out for the default one",
            role_name(pad.role)
        );
        issues.error("pad_cell_mismatch", instance, message);
        return None;
    }
    let model = default?;
    let message = format!(
        "The cell '{name}' is not known in {}. Its size and pins are assumed to be those of {}",
        library.name, model.name
    );
    issues.warning("unknown_pad_cell", instance, message);
    Some(PadCell { name, model })
}

/// The pads of an edge, without places yet.
fn pads_of<'a>(
    library: &'static Library,
    plan: &'a PadringPlan,
    edge: PinEdge,
    issues: &mut Issues,
) -> Vec<Pad<'a>> {
    let on_edge = plan.pads.iter().filter(|pad| pad.edge == edge);
    let mut on_edge: Vec<&PadPlacement> = on_edge.collect();
    on_edge.sort_by_key(|pad| pad.order);
    let empty = library.cells.first().map_or(1.0, |cell| cell.size[0]);
    let mut pads = Vec::new();
    for pad in on_edge {
        if pad.role == PadRole::Corner {
            let message = format!(
                "'{}' is left out: all four corners get a cell anyway, and 'corner_cell' chooses it",
                pad.instance_name
            );
            issues.warning("corner_pad_ignored", Some(&pad.instance_name), message);
            continue;
        }
        let kind = library.kind(pad.role);
        let cell = choose(library, pad, kind, issues);
        let width = nm(cell.map_or(empty, |cell| cell.model.size[0]));
        pads.push(Pad {
            plan: pad,
            kind,
            cell,
            start: 0,
            width,
        });
    }
    pads
}

/// Gives the pads of an edge their places. Those that do not fit are placed beyond its end.
fn place(library: &Library, row: Row, pitch: Option<f64>, pads: &mut [Pad]) -> Result<(), String> {
    let site = nm(library.site.size[0]);
    let length = row.end - row.start;
    let snap = |nm: i64| nm.div_euclid(site) * site;
    let widths: i64 = pads.iter().map(|pad| pad.width).sum();
    // From the start of a pad to that of the next one, unless the pitch is not given.
    let steps: Vec<i64> = match pitch.map(nm) {
        Some(pitch) => pads
            .windows(2)
            .map(|pair| {
                let (own, next) = (pair[0].width, pair[1].width);
                // The pitch is from center to center.
                own.max(pitch + (own - next) / 2)
            })
            .collect(),
        None => {
            let gap = snap((length - widths).max(0) / (pads.len() as i64 + 1));
            let others = pads.iter().take(pads.len().saturating_sub(1));
            others.map(|pad| pad.width + gap).collect()
        }
    };
    let last = pads.last().map_or(0, |pad| pad.width);
    let needed = steps.iter().sum::<i64>() + last;
    let mut position = snap((length - needed).max(0) / 2);
    for (i, pad) in pads.iter_mut().enumerate() {
        pad.start = row.start + snap(position);
        position += steps.get(i).copied().unwrap_or_default();
    }
    if needed <= length {
        return Ok(());
    }
    let at = match pitch {
        Some(pitch) => format!(" at a pitch of {pitch} µm"),
        None => String::new(),
    };
    Err(format!(
        "{} pads{at} need {} µm, but there are {} µm between the corners",
        pads.len(),
        um(needed),
        um(length.max(0))
    ))
}

/// Finds a free place between the pads.
fn gap(
    library: &Library,
    rows: &[(PinEdge, Row)],
    taken: &[(PinEdge, i64, i64)],
    width: i64,
) -> Option<(PinEdge, i64)> {
    let site = nm(library.site.size[0]);
    rows.iter().find_map(|(edge, row)| {
        let mut on_edge: Vec<(i64, i64)> = taken
            .iter()
            .filter(|(other, _, _)| other == edge)
            .map(|(_, start, end)| (*start, *end))
            .collect();
        on_edge.push((row.end, row.end));
        on_edge.sort_unstable();
        let mut free = row.start;
        for (start, end) in on_edge {
            // The rest of the space has to be a multiple of the site for the fillers.
            if start - free >= width && (start - free - width) % site == 0 {
                return Some((*edge, free));
            }
            free = free.max(end);
        }
        None
    })
}

/// Names and roles that cannot be right.
fn check_names(library: &Library, plan: &PadringPlan, issues: &mut Issues) {
    let mut instances = HashSet::new();
    let mut signals = HashSet::new();
    let mut supplies = HashSet::new();
    let pads = plan.pads.iter().filter(|pad| pad.role != PadRole::Corner);
    for pad in pads {
        let instance = pad.instance_name.as_str();
        if !is_name(instance) {
            let message = format!(
                "'{instance}' cannot be the name of an instance: use letters, digits and underscores"
            );
            issues.error("invalid_pad_instance", Some(instance), message);
        } else if !instances.insert(instance) {
            let message = format!("There are several pads with the name '{instance}'");
            issues.error("duplicate_pad_instance", Some(instance), message);
        }
        let Some(signal) = signal(pad) else {
            if matches!(
                library.kind(pad.role),
                Kind::Input | Kind::Output | Kind::InOut
            ) || pad.role == PadRole::AnalogIo
            {
                let message = format!("The pad '{instance}' has no signal, so it is not connected");
                issues.warning("missing_pad_signal", Some(instance), message);
            }
            continue;
        };
        if pad.role == PadRole::Spacer {
            continue;
        }
        let is_supply = is_supply(pad.role);
        if split(signal).is_none_or(|(_, bit)| is_supply && bit.is_some()) {
            let message = match is_supply {
                true => format!("'{signal}' cannot be the name of a supply"),
                false => format!("'{signal}' is neither a port like clk nor a bit like data[3]"),
            };
            issues.error("invalid_pad_signal", Some(instance), message);
            continue;
        }
        // Supplies usually have several pads.
        let is_twice = match is_supply {
            true => {
                supplies.insert(signal);
                signals.contains(signal)
            }
            false => !signals.insert(signal) || supplies.contains(signal),
        };
        if is_twice {
            let message = format!("The signal '{signal}' has several pads");
            issues.error("duplicate_pad_signal", Some(instance), message);
        }
    }
}

pub(super) fn is_supply(role: PadRole) -> bool {
    use PadRole::{Avdd, Avss, VddCore, VddIo, VssCore, VssIo};
    matches!(role, VddCore | VssCore | VddIo | VssIo | Avdd | Avss)
}

/// The signal of a pad if there is one.
pub(super) fn signal(pad: &PadPlacement) -> Option<&str> {
    let signal = pad.signal_name.as_deref().map(str::trim);
    signal.filter(|signal| !signal.is_empty())
}

/// Name and bit of `data[3]`.
pub(super) fn split(signal: &str) -> Option<(&str, Option<u32>)> {
    /// No port has more bits.
    const MAX_BIT: u32 = 4095;
    let (name, bit) = match signal.strip_suffix(']') {
        Some(signal) => {
            let (name, bit) = signal.split_once('[')?;
            let is_number = !bit.is_empty() && bit.bytes().all(|b| b.is_ascii_digit());
            let bit = bit
                .parse()
                .ok()
                .filter(|bit| is_number && *bit <= MAX_BIT)?;
            (name, Some(bit))
        }
        None => (signal, None),
    };
    is_name(name).then_some((name, bit))
}

/// The nets of the rails, as named by the pads that provide them.
fn supply_nets(library: &Library, plan: &PadringPlan, issues: &mut Issues) -> Vec<String> {
    let mut nets = Vec::new();
    for rail in library.rails {
        let pads: Vec<&PadPlacement> = plan
            .pads
            .iter()
            .filter(|pad| rail.roles.contains(&pad.role))
            .collect();
        // Those of the core come first if they share the rail with others.
        let named = rail.roles.iter().flat_map(|role| {
            let own = pads.iter().filter(move |pad| pad.role == *role);
            own.filter_map(|pad| signal(pad))
        });
        let mut named = named.filter(|name| is_name(name));
        let net = named.next().unwrap_or(rail.net);
        let mut others: Vec<&str> = named.filter(|name| *name != net).collect();
        others.sort_unstable();
        others.dedup();
        if !others.is_empty() {
            let message = format!(
                "{} is the same supply as {net}: the cells of {} have one rail for both",
                others.join(", "),
                library.name
            );
            issues.warning("shared_supply_rail", None, message);
        }
        nets.push(net.to_string());
    }
    nets
}

fn check_supplies(library: &Library, plan: &PadringPlan, issues: &mut Issues) {
    let has = |roles: &[PadRole]| plan.pads.iter().any(|pad| roles.contains(&pad.role));
    let bridged = |rail: usize| {
        let bridges = library.bridges.iter();
        let mut bridges = bridges.filter(|bridge| !has(bridge.unless));
        bridges.any(|bridge| bridge.joins.iter().any(|(own, _)| *own == rail))
    };
    for (i, rail) in library.rails.iter().enumerate() {
        if has(rail.roles) || bridged(i) {
            continue;
        }
        let roles: Vec<&str> = rail
            .roles
            .iter()
            .map(|role| {
                role_name(*role)
                    .trim_start_matches("a ")
                    .trim_start_matches("an ")
            })
            .collect();
        let message = format!(
            "No pad provides the {} ({}). At least one is needed, and usually several per edge",
            roles.join(" and "),
            rail.net
        );
        issues.warning("missing_power_pad", None, message);
    }
}

/// Checks everything about a plan with a valid size, and places its pads.
pub(super) fn arrange<'a>(
    library: &'static Library,
    plan: &'a PadringPlan,
    issues: &mut Issues,
) -> Ring<'a> {
    let die = [plan.die_width_um, plan.die_height_um];
    check_names(library, plan, issues);
    check_supplies(library, plan, issues);
    let mut nets = supply_nets(library, plan, issues);

    let mut pads: Vec<Pad> = Vec::new();
    let mut rows = Vec::new();
    let mut pitch = plan.pad_pitch_um;
    let mut widest = 0;
    for edge in EDGES {
        let row = row(library, die, edge);
        rows.push((edge, row));
        let mut on_edge = pads_of(library, plan, edge, issues);
        widest = on_edge.iter().map(|pad| pad.width).fold(widest, i64::max);
        if let Err(problem) = place(library, row, pitch, &mut on_edge) {
            let message = format!("The {} edge is too short: {problem}", edge_name(edge));
            issues.error("padring_edge_overflow", None, message);
        } else if row.end < row.start {
            let message = format!(
                "The die is too small for the corners of the {} edge, which need {} µm each",
                edge_name(edge),
                um(row.start)
            );
            issues.error("padring_edge_overflow", None, message);
        } else if (row.end - row.start) % nm(library.site.size[0]) != 0 {
            let message = format!(
                "There will be a gap next to a corner of the {} edge: its length must be a multiple of {} µm, like the widths of the cells",
                edge_name(edge),
                library.site.size[0]
            );
            issues.warning("padring_off_grid", None, message);
        }
        pads.extend(on_edge);
    }
    if let Some(given) = pitch.take()
        && nm(given) < widest
    {
        let message = format!(
            "A pitch of {given} µm is less than the width of the pads, so they are placed next to each other with {} µm",
            um(widest)
        );
        issues.warning("pad_pitch_too_small", None, message);
    }

    let corner = plan.corner_cell.as_deref().map(str::trim);
    let corner = corner.filter(|name| !name.is_empty());
    if let Some(name) = corner.filter(|name| !is_name(name)) {
        let message = format!("'{name}' is not the name of a cell");
        issues.error("invalid_pad_cell", None, message);
    }

    let used = pads.iter().filter_map(|pad| pad.cell);
    let deepest = used.map(|cell| cell.model.size[1]);
    let deepest = deepest.fold(library.corner_site.size[1], f64::max);
    let ring = library.offset + deepest;
    if plan.pad_ring_margin_um < ring {
        let message = format!(
            "The core begins {} µm from the edge of the die, but the pads of {} take {ring} µm",
            plan.pad_ring_margin_um, library.name
        );
        issues.warning("pad_ring_margin_too_small", None, message);
    }

    let mut bridges = Vec::new();
    let mut taken: Vec<(PinEdge, i64, i64)> = pads
        .iter()
        .map(|pad| (pad.plan.edge, pad.start, pad.start + pad.width))
        .collect();
    let has = |roles: &[PadRole]| plan.pads.iter().any(|pad| roles.contains(&pad.role));
    for bridge in library.bridges.iter().filter(|b| !has(b.unless)) {
        for (own, other) in bridge.joins {
            nets[*own] = nets[*other].clone();
        }
        let width = nm(bridge.width);
        match gap(library, &rows, &taken, width) {
            Some((edge, start)) => {
                taken.push((edge, start, start + width));
                bridges.push(PlacedBridge {
                    bridge,
                    edge,
                    start,
                });
            }
            None => {
                let message = format!(
                    "The ring needs the cell {} once, which connects {}, but no gap between two pads has {} µm",
                    bridge.cell,
                    bridge.pins.join(", "),
                    bridge.width
                );
                issues.warning("missing_ring_connection", None, message);
            }
        }
    }
    Ring {
        library,
        corner: corner.unwrap_or(library.corner),
        die,
        depth: ring,
        pads,
        bridges,
        nets,
    }
}
