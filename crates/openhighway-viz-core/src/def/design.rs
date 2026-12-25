//! Names, positions and connections of what a DEF consists of. The layout itself only has shapes.

use openhighway_core::{CoreError, Result};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;

use super::statements::Tokens;
use super::{NAMED, ORIENTATIONS, Parsed, Reader, TechSizes, enclosing, is_macro, layers};
use crate::gds::RawCell;
use crate::geometry::{Bounds, DbuRect, to_bounds, union};
use crate::index::SpatialIndex;

/// A cell or macro at its place.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedInstance {
    /// As in the netlist: without the backslashes that a DEF puts before brackets.
    pub name: String,
    pub bounds_um: [f64; 4],
    /// As in DEF, such as `FS`.
    pub orientation: &'static str,
    pub is_macro: bool,
    /// Inserted by the tools to fill gaps, without a function in the circuit.
    pub is_filler: bool,
    /// Index of its type.
    master: u32,
}

/// Where a net leaves the design. A pin with several ports is listed several times.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedPin {
    pub name: String,
    pub net: String,
    pub layer: Option<String>,
    pub bounds_um: [f64; 4],
}

/// What a net connects. Only what has been placed is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetTerminal {
    /// Index into [`PlacedDesign::instances`].
    Instance(u32),
    /// Index into [`PlacedDesign::pins`].
    Pin(u32),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlacedNet {
    pub name: String,
    pub terminals: Vec<NetTerminal>,
}

/// A piece of the wiring of a net.
#[derive(Debug, Clone, Copy)]
pub struct Wire<'a> {
    pub net: &'a str,
    /// GDSII layer and datatype.
    pub layer: (u16, u16),
    pub bounds_um: [f64; 4],
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    rect: DbuRect,
    net: u32,
    layer: u16,
}

/// The contents of a DEF by name, with indexes for finding them by position.
#[derive(Debug)]
pub struct PlacedDesign {
    pub name: String,
    /// The die, or if the file does not have it, everything that has been placed.
    pub die_um: [f64; 4],
    pub instances: Vec<PlacedInstance>,
    pub pins: Vec<PlacedPin>,
    pub nets: Vec<PlacedNet>,
    /// Height of a row of standard cells.
    pub row_height_um: f64,
    /// Routing tracks per micrometer, of all layers together. Zero if the file has none.
    pub tracks_per_um: f64,
    dbu_per_um: f64,
    masters: Vec<String>,
    layers: Vec<(u16, u16)>,
    segments: Vec<Segment>,
    instance_ids: HashMap<String, u32>,
    pin_ids: HashMap<String, u32>,
    /// Nets of the instances: those of instance `i` are `net_ids[net_starts[i]..net_starts[i + 1]]`.
    net_starts: Vec<u32>,
    net_ids: Vec<u32>,
    instance_index: SpatialIndex,
    segment_index: SpatialIndex,
}

impl PlacedDesign {
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => CoreError::NotFound(format!("layout '{}'", path.display())),
            _ => e.into(),
        })?;
        Self::read(
            BufReader::with_capacity(1 << 20, file),
            TechSizes::find(path)?,
        )
    }

    pub(crate) fn read(input: impl BufRead, sizes: TechSizes) -> Result<Self> {
        let reader = Reader {
            sizes,
            names: Some(Names::default()),
            ..Reader::default()
        };
        Ok(Self::new(reader.read(input)?))
    }

    fn new(mut reader: Reader) -> Self {
        let names = reader.names.take().unwrap_or_default();
        let dbu_per_um = reader.dbu_per_um;
        let to_um = |rect: &DbuRect| to_bounds(rect).map(|v| v / dbu_per_um);
        let row_height = reader.row_height();
        let sizes = reader.master_sizes(row_height);

        let mut instances = Vec::with_capacity(reader.components.len());
        for (component, (name, orientation)) in reader.components.iter().zip(names.instances) {
            let [mut width, mut height] = sizes[component.master as usize];
            let is_macro = is_macro(height, row_height);
            if component.turned {
                (width, height) = (height, width);
            }
            let [x, y] = component.origin;
            let bounds = [x, y, x.saturating_add(width), y.saturating_add(height)];
            instances.push(PlacedInstance {
                name,
                bounds_um: to_um(&bounds),
                orientation,
                is_macro,
                is_filler: component.is_filler,
                master: component.master,
            });
        }
        let pins = names.pins.into_iter().map(|pin| PlacedPin {
            name: pin.name,
            net: pin.net,
            layer: pin.layer,
            bounds_um: to_um(&pin.rect),
        });
        let pins: Vec<PlacedPin> = pins.collect();

        let core = reader.core(row_height).as_ref().map(to_um);
        let placed = instances.iter().map(|i| i.bounds_um);
        let placed = placed.chain(pins.iter().map(|p| p.bounds_um)).chain(core);
        let die_um = reader.die.as_ref().map(to_um);
        let die_um = die_um.or_else(|| placed.reduce(union)).unwrap_or_default();

        let mut net_starts = vec![0u32; instances.len() + 1];
        let of_instances = |net: &PlacedNet| {
            let ids = net.terminals.iter().filter_map(|t| match t {
                NetTerminal::Instance(id) => Some(*id as usize),
                NetTerminal::Pin(_) => None,
            });
            ids.collect::<Vec<usize>>()
        };
        for net in &names.nets {
            for id in of_instances(net) {
                net_starts[id + 1] += 1;
            }
        }
        for i in 1..net_starts.len() {
            net_starts[i] += net_starts[i - 1];
        }
        let mut next = net_starts.clone();
        let mut net_ids = vec![0u32; net_starts[instances.len()] as usize];
        for (net_id, net) in (0u32..).zip(&names.nets) {
            for id in of_instances(net) {
                net_ids[next[id] as usize] = net_id;
                next[id] += 1;
            }
        }

        // From the lowest layer on, so that the sum does not depend on the order of a map.
        let mut pitches: Vec<(u16, f64)> = reader.pitches.into_iter().collect();
        pitches.sort_unstable_by_key(|(layer, _)| *layer);
        let pitches = pitches.into_iter().map(|(_, pitch)| pitch);
        let tracks = pitches.filter(|pitch| pitch.is_finite() && *pitch > 0.0);
        Self {
            name: reader.design,
            die_um,
            row_height_um: f64::from(row_height) / dbu_per_um,
            tracks_per_um: tracks.map(|pitch| dbu_per_um / pitch).sum(),
            dbu_per_um,
            masters: reader.masters,
            layers: layers::gds_numbers(&reader.layers),
            instance_index: SpatialIndex::new(instances.len(), |i| instances[i].bounds_um),
            segment_index: SpatialIndex::new(names.segments.len(), |i| {
                to_bounds(&names.segments[i].rect)
            }),
            segments: names.segments,
            instance_ids: names.instance_ids,
            pin_ids: names.pin_ids,
            nets: names.nets,
            net_starts,
            net_ids,
            instances,
            pins,
        }
    }

    /// By its name in the netlist.
    pub fn instance(&self, name: &str) -> Option<&PlacedInstance> {
        let id = self.instance_ids.get(name)?;
        self.instances.get(*id as usize)
    }

    pub fn pin(&self, name: &str) -> Option<&PlacedPin> {
        self.pins.get(*self.pin_ids.get(name)? as usize)
    }

    /// The type of an instance, such as `sky130_fd_sc_hd__inv_1`.
    pub fn cell_type(&self, instance: &PlacedInstance) -> &str {
        &self.masters[instance.master as usize]
    }

    /// Names of the nets that an instance is connected to, except for its supply.
    pub fn nets_of(&self, instance: &PlacedInstance) -> Vec<&str> {
        let Some(id) = self.instance_ids.get(&instance.name) else {
            return vec![];
        };
        let id = *id as usize;
        let range = self.net_starts[id] as usize..self.net_starts[id + 1] as usize;
        let mut nets = Vec::new();
        for net in &self.net_ids[range] {
            let name = self.nets[*net as usize].name.as_str();
            // Several pins may be connected to the same one.
            if !nets.contains(&name) {
                nets.push(name);
            }
        }
        nets
    }

    /// Instances that touch a box.
    pub fn instances_in(&self, bounds_um: [f64; 4]) -> Vec<&PlacedInstance> {
        let bounds = |i: usize| self.instances[i].bounds_um;
        let ids = self.instance_index.touching(bounds_um, bounds);
        ids.into_iter().map(|i| &self.instances[i]).collect()
    }

    /// Wires that touch a box.
    pub fn wires_in(&self, bounds_um: [f64; 4]) -> Vec<Wire<'_>> {
        let bounds = |i: usize| to_bounds(&self.segments[i].rect);
        let view = bounds_um.map(|v| v * self.dbu_per_um);
        let ids = self.segment_index.touching(view, bounds);
        let wires = ids.into_iter().map(|i| {
            let segment = &self.segments[i];
            Wire {
                net: &self.nets[segment.net as usize].name,
                layer: self.layers[usize::from(segment.layer)],
                bounds_um: bounds(i).map(|v| v / self.dbu_per_um),
            }
        });
        wires.collect()
    }

    /// Middle of an instance or pin.
    pub fn position(&self, terminal: NetTerminal) -> [f64; 2] {
        middle(&match terminal {
            NetTerminal::Instance(id) => self.instances[id as usize].bounds_um,
            NetTerminal::Pin(id) => self.pins[id as usize].bounds_um,
        })
    }
}

pub(crate) fn middle(b: &Bounds) -> [f64; 2] {
    [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
}

struct NamedPin {
    name: String,
    net: String,
    layer: Option<String>,
    rect: DbuRect,
}

/// What the layout reader has no use for.
#[derive(Default)]
pub(super) struct Names {
    /// Name and orientation, in the order of [`Reader::components`].
    instances: Vec<(String, &'static str)>,
    instance_ids: HashMap<String, u32>,
    pins: Vec<NamedPin>,
    pin_ids: HashMap<String, u32>,
    nets: Vec<PlacedNet>,
    segments: Vec<Segment>,
}

impl Names {
    pub(super) fn add_instance(&mut self, name: &str, orientation: &str) {
        let known = ORIENTATIONS.into_iter().find(|o| *o == orientation);
        let name = unescaped(name);
        let id = self.instances.len() as u32;
        self.instance_ids.insert(name.clone(), id);
        self.instances.push((name, known.unwrap_or("N")));
    }

    pub(super) fn add_pin(
        &mut self,
        name: &str,
        net: Option<&str>,
        layer: Option<&str>,
        origin: [i32; 2],
        shapes: &[DbuRect],
    ) {
        let name = unescaped(name);
        let [x, y] = origin;
        let id = self.pins.len() as u32;
        self.pin_ids.entry(name.clone()).or_insert(id);
        self.pins.push(NamedPin {
            net: net.map_or_else(|| name.clone(), unescaped),
            name,
            layer: layer.map(String::from),
            rect: shapes
                .iter()
                .copied()
                .reduce(enclosing)
                .unwrap_or([x, y, x, y]),
        });
    }

    /// `- net ( instance pin ) ( PIN port ) + ...`
    pub(super) fn add_net(&mut self, mut t: Tokens, is_special: bool) -> Parsed<()> {
        let mut net = PlacedNet {
            name: unescaped(t.word()?),
            terminals: vec![],
        };
        // Every cell is connected to the supply, usually as `( * VPWR )`.
        while !is_special && t.peek() == Some("(") {
            t.next();
            let (instance, pin) = (t.word()?, t.word()?);
            let terminal = match instance {
                "PIN" => {
                    let id = self.pin_ids.get(&unescaped(pin));
                    id.map(|id| NetTerminal::Pin(*id))
                }
                _ => {
                    let id = self.instance_ids.get(&unescaped(instance));
                    id.map(|id| NetTerminal::Instance(*id))
                }
            };
            net.terminals.extend(terminal);
            // There may be options before the parenthesis.
            t.by_ref().find(|word| *word == ")");
        }
        self.nets.push(net);
        Ok(())
    }

    /// Takes the shapes of the last net out of the cell they were drawn into.
    pub(super) fn add_wires(&mut self, drawn: &mut RawCell) {
        let net = self.nets.len() as u32 - 1;
        let mut shapes: Vec<_> = std::mem::take(&mut drawn.shapes).into_iter().collect();
        shapes.sort_unstable_by_key(|(key, _)| *key);
        for ((layer, kind), rects) in shapes {
            if kind == NAMED {
                let own = rects.into_iter().map(|rect| Segment { rect, net, layer });
                self.segments.extend(own);
            }
        }
        drawn.refs.clear();
    }
}

fn unescaped(name: &str) -> String {
    name.replace('\\', "")
}

#[cfg(test)]
mod tests;
