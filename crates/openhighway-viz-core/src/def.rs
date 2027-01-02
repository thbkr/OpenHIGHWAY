//! Streaming reader for DEF, the layout of a design between the stages of a digital flow.
//!
//! It produces the same [`Library`] as the GDSII reader: cells and vias become instances, and
//! everything else is drawn in the top cell. Cells are shown as boxes, because a DEF only has their
//! names; see [`TechSizes`] for where their sizes come from.

use openhighway_core::{CoreError, Result};
use std::collections::HashMap;
use std::io::BufRead;

use crate::gds::{Library, RawCell, RawRef};
use crate::geometry::{DbuRect, Point, decompose};

mod design;
mod layers;
mod sizes;
mod statements;

pub use design::{NetTerminal, PlacedDesign, PlacedInstance, PlacedNet, PlacedPin, Wire};

use design::Names;
pub(crate) use design::middle;
pub(crate) use layers::{CELLS, CORE, DIE, FILLERS, MACROS, PINS};
pub(crate) use sizes::{TechSizes, cells_path};
use statements::{Statements, Tokens};

/// Key of a shape until all layer names are known: index into [`Reader::layers`], or one of the
/// layers that DEF has no name for.
type LayerKey = (u16, u16);
/// Second part of the key for named layers.
const NAMED: u16 = u16::MAX;

const IDENTITY: [f64; 4] = [1.0, 0.0, 0.0, 1.0];

const ORIENTATIONS: [&str; 8] = ["N", "S", "W", "E", "FN", "FS", "FW", "FE"];

fn orientation(name: &str) -> Option<[f64; 4]> {
    Some(match name {
        "N" => IDENTITY,
        "S" => [-1.0, 0.0, 0.0, -1.0],
        "W" => [0.0, -1.0, 1.0, 0.0],
        "E" => [0.0, 1.0, -1.0, 0.0],
        "FN" => [-1.0, 0.0, 0.0, 1.0],
        "FS" => [1.0, 0.0, 0.0, -1.0],
        "FW" => [0.0, 1.0, 1.0, 0.0],
        "FE" => [0.0, -1.0, -1.0, 0.0],
        _ => return None,
    })
}

/// The reverse of [`orientation`], whatever the scale.
pub(crate) fn orientation_name(matrix: [f64; 4]) -> Option<&'static str> {
    let signs = matrix.map(|v| if v.abs() < 1e-9 { 0.0 } else { v.signum() });
    let mut names = ORIENTATIONS.into_iter();
    names.find(|name| orientation(name) == Some(signs))
}

fn turned(rect: DbuRect, m: [f64; 4], origin: [i32; 2]) -> DbuRect {
    let at = |x: i32, y: i32| {
        let (x, y) = (f64::from(x), f64::from(y));
        [
            to_dbu(m[0] * x + m[1] * y + f64::from(origin[0])),
            to_dbu(m[2] * x + m[3] * y + f64::from(origin[1])),
        ]
    };
    let (a, b) = (at(rect[0], rect[1]), at(rect[2], rect[3]));
    ordered(a, b)
}

/// Saturates instead of wrapping around for positions beyond any layout.
fn to_dbu(value: f64) -> i32 {
    value.round() as i32
}

fn ordered(a: [i32; 2], b: [i32; 2]) -> DbuRect {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ]
}

fn enclosing(a: DbuRect, b: DbuRect) -> DbuRect {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

fn center(rect: [f64; 4]) -> DbuRect {
    rect.map(to_dbu)
}

struct Row {
    origin: [i32; 2],
    /// Zero if unknown.
    width: i32,
}

struct Component {
    master: u32,
    origin: [i32; 2],
    /// Width and height are swapped.
    turned: bool,
    /// Inserted by the tools to fill gaps, without a function in the circuit.
    is_filler: bool,
}

#[derive(Default)]
struct Reader {
    design: String,
    dbu_per_um: f64,
    sizes: TechSizes,
    layers: Vec<String>,
    layer_ids: HashMap<String, u16>,
    /// Wire widths by layer.
    widths: HashMap<u16, f64>,
    /// Smallest distance between routing tracks by layer.
    pitches: HashMap<u16, f64>,
    /// Wire widths of non-default rules by layer.
    rules: HashMap<String, HashMap<u16, f64>>,
    /// Box around the die.
    die: Option<DbuRect>,
    rows: Vec<Row>,
    masters: Vec<String>,
    master_ids: HashMap<String, u32>,
    components: Vec<Component>,
    top: RawCell,
    /// Vias. The top cell is added last.
    cells: Vec<RawCell>,
    via_ids: HashMap<String, u32>,
    /// Stand-ins for vias defined in the LEF, by layer and width.
    contact_ids: HashMap<(u16, i32), u32>,
    /// Only collected for a [`PlacedDesign`].
    names: Option<Names>,
}

/// Reads a DEF. `sizes` has what it does not contain, as far as that is known.
pub(crate) fn read(input: impl BufRead, sizes: TechSizes) -> Result<Library> {
    let reader = Reader {
        sizes,
        ..Reader::default()
    };
    Ok(reader.read(input)?.finish())
}

type Parsed<T> = std::result::Result<T, String>;

impl Reader {
    fn read(mut self, input: impl BufRead) -> Result<Self> {
        let mut statements = Statements::new(input);
        let mut section = String::new();
        while let Some(tokens) = statements.next()? {
            self.statement(&mut section, tokens).map_err(|e| {
                CoreError::Runtime(format!(
                    "invalid DEF data near line {}: {e}",
                    statements.line()
                ))
            })?;
        }
        if self.dbu_per_um == 0.0 || self.design.is_empty() {
            return Err(CoreError::Runtime(
                "invalid DEF data: DESIGN or UNITS is missing".into(),
            ));
        }
        if !section.is_empty() {
            return Err(CoreError::Runtime(format!(
                "invalid DEF data: the file ends within {section}"
            )));
        }
        Ok(self)
    }

    fn statement(&mut self, section: &mut String, mut t: Tokens) -> Parsed<()> {
        let Some(keyword) = t.next() else {
            return Ok(());
        };
        match keyword {
            "END" => section.clear(),
            "-" => match section.as_str() {
                "VIAS" => self.via(t)?,
                "NONDEFAULTRULES" => self.rule(t)?,
                "COMPONENTS" => self.component(t)?,
                "PINS" => self.pin(t)?,
                "SPECIALNETS" => self.net(t, true)?,
                "NETS" => self.net(t, false)?,
                "FILLS" => self.fill(t)?,
                _ => {}
            },
            "DESIGN" => self.design = t.word()?.into(),
            "UNITS" => {
                // UNITS DISTANCE MICRONS 1000
                self.dbu_per_um = t.nth(2).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                if !(self.dbu_per_um >= 1.0 && self.dbu_per_um.is_finite()) {
                    return Err("invalid UNITS".into());
                }
                for (layer, width) in self.sizes.widths.clone() {
                    let layer = self.layer(&layer);
                    self.widths.insert(layer, width * self.dbu_per_um);
                }
            }
            "DIEAREA" => {
                let points = t.points()?;
                let corners = points.iter().map(|[x, y]| [*x, *y, *x, *y]);
                self.die = corners.reduce(enclosing);
                self.polygon(DIE, &points);
            }
            "ROW" => self.row(t)?,
            "TRACKS" => {
                // TRACKS X 230 DO 435 STEP 460 [MASK 1] LAYER met1 [met2 ...]
                let mut step = None;
                while let Some(word) = t.next() {
                    match word {
                        "STEP" => step = Some(t.number()?),
                        "LAYER" => {
                            let step = step.filter(|s| *s > 0.0).unwrap_or(f64::INFINITY);
                            for name in t.by_ref() {
                                let layer = self.layer(name);
                                let pitch = self.pitches.entry(layer).or_insert(step);
                                *pitch = pitch.min(step);
                            }
                        }
                        _ => {}
                    }
                }
            }
            // Sections start with their name and the number of entries.
            "VIAS"
            | "NONDEFAULTRULES"
            | "REGIONS"
            | "COMPONENTS"
            | "PINS"
            | "PINPROPERTIES"
            | "BLOCKAGES"
            | "SPECIALNETS"
            | "NETS"
            | "FILLS"
            | "SCANCHAINS"
            | "GROUPS"
            | "SLOTS"
            | "STYLES"
            | "PROPERTYDEFINITIONS" => *section = keyword.into(),
            _ => {}
        }
        Ok(())
    }

    fn layer(&mut self, name: &str) -> u16 {
        if let Some(id) = self.layer_ids.get(name) {
            return *id;
        }
        // No technology comes anywhere near the limit. Malformed files end up in the last layer.
        let id = self.layers.len().min(usize::from(u16::MAX - 1)) as u16;
        self.layers.push(name.into());
        self.layer_ids.insert(name.into(), id);
        id
    }

    fn key(&mut self, name: &str) -> LayerKey {
        (self.layer(name), NAMED)
    }

    /// Width of regular wires.
    fn width(&self, layer: u16, rule: Option<&str>) -> f64 {
        let rule = rule.and_then(|r| self.rules.get(r)?.get(&layer));
        let known = rule.or_else(|| self.widths.get(&layer)).copied();
        known.filter(|w| *w > 0.0).unwrap_or_else(|| {
            // Wires are usually a bit narrower than the space between them.
            let pitch = self.pitches.get(&layer).copied();
            let pitch = pitch.filter(|p| p.is_finite());
            pitch.unwrap_or(self.dbu_per_um * 0.4) * 0.45
        })
    }

    fn add(&mut self, layer: LayerKey, rect: DbuRect) {
        if rect[0] < rect[2] && rect[1] < rect[3] {
            self.top.shapes.entry(layer).or_default().push(rect);
        }
    }

    /// A rectangle given by two corners, or a polygon.
    fn polygon(&mut self, layer: LayerKey, points: &[[i32; 2]]) {
        polygon(&mut self.top, layer, points);
    }

    fn row(&mut self, mut t: Tokens) -> Parsed<()> {
        // ROW ROW_0 unithd 10120 10880 N DO 397 BY 1 STEP 460 0
        let (_name, _site) = (t.word()?, t.word()?);
        let origin = [to_dbu(t.number()?), to_dbu(t.number()?)];
        let mut width = 0;
        while let Some(word) = t.next() {
            if word == "DO" {
                let count = t.number()?;
                if t.any(|w| w == "STEP") {
                    width = to_dbu(count * t.number()?);
                }
                break;
            }
        }
        self.rows.push(Row { origin, width });
        Ok(())
    }

    fn rule(&mut self, mut t: Tokens) -> Parsed<()> {
        let name = t.word()?.to_string();
        let mut widths = HashMap::new();
        let mut layer = None;
        while let Some(word) = t.next() {
            match word {
                "LAYER" => layer = Some(t.word()?),
                "WIDTH" => {
                    if let Some(layer) = layer {
                        widths.insert(self.layer(layer), t.number()?);
                    }
                }
                _ => {}
            }
        }
        self.rules.insert(name, widths);
        Ok(())
    }

    fn via(&mut self, mut t: Tokens) -> Parsed<()> {
        let name = t.word()?.to_string();
        let mut cell = RawCell {
            name: name.clone(),
            ..RawCell::default()
        };
        let mut layers = None;
        let (mut cut, mut spacing, mut origin) = ([0.0; 2], [0.0; 2], [0.0; 2]);
        let (mut enclosure, mut offset, mut count) = ([0.0; 4], [0.0; 4], [1.0; 2]);
        while let Some(word) = t.next() {
            match word {
                "RECT" => {
                    let layer = self.key(t.word()?);
                    polygon(&mut cell, layer, &t.points_after_mask(2)?);
                }
                "POLYGON" => {
                    let layer = self.key(t.word()?);
                    polygon(&mut cell, layer, &t.points_after_mask(usize::MAX)?);
                }
                "LAYERS" => {
                    let names = [t.word()?, t.word()?, t.word()?];
                    layers = Some(names.map(|n| self.key(n)));
                }
                "CUTSIZE" => cut = t.numbers()?,
                "CUTSPACING" => spacing = t.numbers()?,
                "ORIGIN" => origin = t.numbers()?,
                "ENCLOSURE" => enclosure = t.numbers()?,
                "OFFSET" => offset = t.numbers()?,
                "ROWCOL" => count = t.numbers()?,
                _ => {}
            }
        }
        if let Some([bottom, middle, top]) = layers {
            // Generated from a rule: an array of cuts centered on the origin, and metal around it.
            let [rows, cols] = count.map(|c: f64| c.clamp(1.0, 1000.0));
            let size = [
                cols * cut[0] + (cols - 1.0) * spacing[0],
                rows * cut[1] + (rows - 1.0) * spacing[1],
            ];
            let low = [0, 1].map(|i| origin[i] - size[i] / 2.0);
            let mut metal = |layer, e: [f64; 2], o: [f64; 2]| {
                let rect = center([
                    low[0] - e[0] + o[0],
                    low[1] - e[1] + o[1],
                    low[0] + size[0] + e[0] + o[0],
                    low[1] + size[1] + e[1] + o[1],
                ]);
                cell.shapes.entry(layer).or_default().push(rect);
            };
            metal(bottom, [enclosure[0], enclosure[1]], [offset[0], offset[1]]);
            metal(top, [enclosure[2], enclosure[3]], [offset[2], offset[3]]);
            let cuts = cell.shapes.entry(middle).or_default();
            for row in 0..rows as u32 {
                for col in 0..cols as u32 {
                    let x = low[0] + f64::from(col) * (cut[0] + spacing[0]);
                    let y = low[1] + f64::from(row) * (cut[1] + spacing[1]);
                    cuts.push(center([x, y, x + cut[0], y + cut[1]]));
                }
            }
        }
        let id = self.push_cell(cell);
        self.via_ids.insert(name, id);
        Ok(())
    }

    fn push_cell(&mut self, cell: RawCell) -> u32 {
        self.cells.push(cell);
        self.cells.len() as u32 - 1
    }

    fn component(&mut self, mut t: Tokens) -> Parsed<()> {
        // - instance master + SOURCE DIST + PLACED ( 1380 2720 ) N
        let (instance, master) = (t.word()?, t.word()?);
        let mut is_filler = false;
        while let Some(word) = t.next() {
            match word {
                "SOURCE" => is_filler = t.word()? == "DIST",
                "PLACED" | "FIXED" | "COVER" => {
                    let origin = t.point()?;
                    let name = t.word()?;
                    let m = orientation(name).ok_or("invalid orientation")?;
                    let master = self.master(master);
                    if let Some(names) = &mut self.names {
                        names.add_instance(instance, name);
                    }
                    self.components.push(Component {
                        master,
                        origin,
                        turned: m[0] == 0.0,
                        is_filler,
                    });
                    break;
                }
                _ => {}
            }
        }
        // Without a position, it has not been placed yet.
        Ok(())
    }

    fn master(&mut self, name: &str) -> u32 {
        if let Some(id) = self.master_ids.get(name) {
            return *id;
        }
        let id = self.masters.len() as u32;
        self.masters.push(name.into());
        self.master_ids.insert(name.into(), id);
        id
    }

    fn pin(&mut self, mut t: Tokens) -> Parsed<()> {
        let name = t.word()?;
        let (mut net, mut port_layer) = (None, None);
        let mut port = RawCell::default();
        let mut placed = Vec::new();
        while let Some(word) = t.next() {
            match word {
                // These cover whole power straps, which the special nets contain anyway.
                "USE" if matches!(t.peek(), Some("POWER" | "GROUND")) => return Ok(()),
                "NET" => net = Some(t.word()?),
                "PORT" => port.shapes.clear(),
                "LAYER" => {
                    port_layer = Some(t.word()?);
                    polygon(&mut port, PINS, &t.points_after_mask(2)?);
                }
                "POLYGON" => {
                    port_layer = Some(t.word()?);
                    polygon(&mut port, PINS, &t.points_after_mask(usize::MAX)?);
                }
                "PLACED" | "FIXED" | "COVER" => {
                    let origin = t.point()?;
                    let m = orientation(t.word()?).ok_or("invalid orientation")?;
                    let shapes = port.shapes.remove(&PINS).unwrap_or_default();
                    let shapes = shapes.into_iter().map(|rect| turned(rect, m, origin));
                    let shapes: Vec<DbuRect> = shapes.collect();
                    if let Some(names) = &mut self.names {
                        names.add_pin(name, net, port_layer, origin, &shapes);
                    }
                    placed.extend(shapes);
                }
                _ => {}
            }
        }
        for rect in placed {
            self.add(PINS, rect);
        }
        Ok(())
    }

    fn fill(&mut self, mut t: Tokens) -> Parsed<()> {
        // - LAYER met1 + OPC RECT ( 0 0 ) ( 100 100 ) RECT ...
        if t.next() != Some("LAYER") {
            return Ok(());
        }
        let layer = self.key(t.word()?);
        while let Some(word) = t.next() {
            match word {
                "RECT" => {
                    let points = t.points_after_mask(2)?;
                    self.polygon(layer, &points);
                }
                "POLYGON" => {
                    let points = t.points_after_mask(usize::MAX)?;
                    self.polygon(layer, &points);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn net(&mut self, t: Tokens, is_special: bool) -> Parsed<()> {
        let Some(mut names) = self.names.take() else {
            return self.wires(t, is_special);
        };
        names.add_net(t.clone(), is_special)?;
        // Nothing but the shapes of this net is of interest from here on.
        self.top = RawCell::default();
        self.wires(t, is_special)?;
        names.add_wires(&mut self.top);
        self.names = Some(names);
        Ok(())
    }

    /// Wires of a net, and shapes given directly.
    fn wires(&mut self, mut t: Tokens, is_special: bool) -> Parsed<()> {
        let _name = t.word()?;
        let mut rule: Option<&str> = None;
        let mut path: Option<Path> = None;
        while let Some(word) = t.next() {
            match word {
                "+" => match t.word()? {
                    kind @ ("ROUTED" | "FIXED" | "COVER" | "NOSHIELD" | "SHIELD") => {
                        if kind == "SHIELD" {
                            let _net = t.word()?;
                        }
                        // Shapes may follow instead of a path.
                        path = match t.peek() {
                            Some("+") => None,
                            _ => Some(self.path(&mut t, is_special, rule)?),
                        };
                    }
                    "SHAPE" | "STYLE" | "MASK" => {
                        t.word()?;
                    }
                    "RECT" => {
                        let layer = self.key(t.word()?);
                        let points = t.points_after_mask(2)?;
                        self.polygon(layer, &points);
                    }
                    "POLYGON" => {
                        let layer = self.key(t.word()?);
                        let points = t.points_after_mask(usize::MAX)?;
                        self.polygon(layer, &points);
                    }
                    "VIA" => {
                        let via = t.word()?;
                        let turn = t.peek().and_then(orientation);
                        if turn.is_some() {
                            t.next();
                        }
                        for origin in t.points()? {
                            self.place_via(via, None, origin, turn.unwrap_or(IDENTITY));
                        }
                    }
                    "NONDEFAULTRULE" => rule = Some(t.word()?),
                    _ => path = None,
                },
                "NEW" => path = Some(self.path(&mut t, is_special, rule)?),
                _ => {
                    if let Some(path) = &mut path {
                        self.path_element(path, word, &mut t)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn path<'t>(
        &mut self,
        t: &mut Tokens<'t>,
        is_special: bool,
        rule: Option<&'t str>,
    ) -> Parsed<Path> {
        let layer = self.layer(t.word()?);
        let width = if is_special {
            t.number()?
        } else {
            self.width(layer, rule)
        };
        Ok(Path {
            layer,
            width,
            // Regular wires extend beyond their end points, special ones do not.
            extension: if is_special { 0.0 } else { width / 2.0 },
            last: None,
            last_via: None,
            is_virtual: false,
        })
    }

    fn path_element(&mut self, path: &mut Path, word: &str, t: &mut Tokens) -> Parsed<()> {
        let layer = (path.layer, NAMED);
        match word {
            "(" => {
                let (position, extension) = t.path_point(path.last.map(|(p, _)| p))?;
                let extension = extension.unwrap_or(path.extension);
                if let Some((last, last_extension)) = path.last
                    && !path.is_virtual
                {
                    let ends = [(last, last_extension), (position, extension)];
                    wire(&mut self.top, layer, ends, path.width);
                }
                path.is_virtual = false;
                path.last = Some((position, extension));
                path.last_via = None;
            }
            "VIRTUAL" => path.is_virtual = true,
            "TAPER" => path.set_width(self.width(path.layer, None)),
            "TAPERRULE" => {
                let rule = t.word()?;
                path.set_width(self.width(path.layer, Some(rule)));
            }
            "STYLE" | "MASK" => {
                t.word()?;
            }
            // A patch around the last point.
            "RECT" => {
                let [x0, y0, x1, y1] = t.offsets()?;
                if let Some(([x, y], _)) = path.last {
                    let rect = center([x + x0, y + y0, x + x1, y + y1]);
                    self.add(layer, ordered([rect[0], rect[1]], [rect[2], rect[3]]));
                }
            }
            // Repeats the via before it: DO 4 BY 1 STEP 500 0
            "DO" => {
                let [cols] = t.numbers()?;
                t.word()?;
                let [rows] = t.numbers()?;
                t.word()?;
                let step: [f64; 2] = t.numbers()?;
                let via = path.last_via.and_then(|i| self.top.refs.get(i).cloned());
                if let Some(via) = via {
                    let [cols, rows] = [cols, rows].map(|n: f64| n.clamp(1.0, 10_000.0) as u32);
                    for (col, row) in (0..rows).flat_map(|r| (0..cols).map(move |c| (c, r))) {
                        if (col, row) != (0, 0) {
                            let mut copy = via.clone();
                            let shift = [f64::from(col) * step[0], f64::from(row) * step[1]];
                            copy.origin =
                                [0, 1].map(|i| to_dbu(f64::from(via.origin[i]) + shift[i]));
                            self.top.refs.push(copy);
                        }
                    }
                }
            }
            name => {
                let Some((position, _)) = path.last else {
                    return Ok(());
                };
                match (orientation(name), path.last_via) {
                    (Some(m), Some(via)) => self.top.refs[via].matrix = m,
                    _ => {
                        path.last_via = Some(self.top.refs.len());
                        let contact = Some((path.layer, path.width));
                        self.place_via(name, contact, position.map(to_dbu), IDENTITY);
                    }
                }
            }
        }
        Ok(())
    }

    /// Vias of the technology are only defined in its LEF. They are drawn as a square on the layer
    /// of the wire, as wide as that.
    fn place_via(
        &mut self,
        name: &str,
        contact: Option<(u16, f64)>,
        origin: [i32; 2],
        matrix: [f64; 4],
    ) {
        let cell = match (self.via_ids.get(name), contact) {
            (Some(id), _) => *id,
            (None, Some((layer, width))) => {
                let half = to_dbu(width / 2.0).max(1);
                match self.contact_ids.get(&(layer, half)) {
                    Some(id) => *id,
                    None => {
                        let square = [-half, -half, half, half];
                        let id = self.push_cell(RawCell {
                            name: name.into(),
                            shapes: HashMap::from([((layer, NAMED), vec![square])]),
                            refs: vec![],
                        });
                        self.contact_ids.insert((layer, half), id);
                        id
                    }
                }
            }
            (None, None) => return,
        };
        self.top.refs.push(RawRef {
            cell,
            origin,
            matrix,
            array: None,
        });
    }

    fn finish(mut self) -> Library {
        let row_height = self.row_height();
        if let Some(core) = self.core(row_height) {
            self.add(CORE, core);
        }
        self.add_components(row_height);
        self.top.name = std::mem::take(&mut self.design);
        self.cells.push(self.top);

        let numbers = layers::gds_numbers(&self.layers);
        for cell in &mut self.cells {
            cell.shapes = std::mem::take(&mut cell.shapes)
                .into_iter()
                .map(|((layer, kind), rects)| match kind {
                    NAMED => (numbers[usize::from(layer)], rects),
                    _ => ((layer, kind), rects),
                })
                .collect();
        }
        Library {
            um_per_dbu: 1.0 / self.dbu_per_um,
            cells: self.cells,
            layer_names: numbers.into_iter().zip(self.layers).collect(),
        }
    }

    fn row_height(&self) -> i32 {
        let step = |mut ys: Vec<i32>| {
            ys.sort_unstable();
            ys.dedup();
            ys.windows(2).map(|w| w[1].saturating_sub(w[0])).min()
        };
        step(self.rows.iter().map(|r| r.origin[1]).collect())
            .or_else(|| step(self.components.iter().map(|c| c.origin[1]).collect()))
            .unwrap_or_else(|| to_dbu(self.dbu_per_um * 2.0))
            .max(1)
    }

    /// The core is the area with rows for standard cells.
    fn core(&self, row_height: i32) -> Option<DbuRect> {
        let bounds = self.rows.iter().filter(|r| r.width > 0).map(|r| {
            let [x, y] = r.origin;
            [
                x,
                y,
                x.saturating_add(r.width),
                y.saturating_add(row_height),
            ]
        });
        bounds.reduce(enclosing)
    }

    /// Width and height of each master in its usual orientation.
    fn master_sizes(&self, row_height: i32) -> Vec<[i32; 2]> {
        let guessed = self.guess_widths(row_height);
        let sizes = self.masters.iter().zip(guessed);
        let sizes = sizes.map(|(name, width)| match self.sizes.masters.get(name) {
            Some(size) => size.map(|s| to_dbu(s * self.dbu_per_um).max(1)),
            None => [width, row_height],
        });
        sizes.collect()
    }

    fn add_components(&mut self, row_height: i32) {
        let sizes = self.master_sizes(row_height);
        let mut cells: HashMap<(u32, bool, bool), u32> = HashMap::new();
        for c in std::mem::take(&mut self.components) {
            let id = cells
                .entry((c.master, c.turned, c.is_filler))
                .or_insert_with(|| {
                    let [mut w, mut h] = sizes[c.master as usize];
                    let layer = if is_macro(h, row_height) {
                        MACROS
                    } else if c.is_filler {
                        FILLERS
                    } else {
                        CELLS
                    };
                    if c.turned {
                        (w, h) = (h, w);
                    }
                    // A small gap keeps neighbours apart.
                    let gap = (w.min(h).min(row_height) / 24).max(0);
                    self.cells.push(RawCell {
                        name: self.masters[c.master as usize].clone(),
                        shapes: HashMap::from([(layer, vec![[gap, gap, w - gap, h - gap]])]),
                        refs: vec![],
                    });
                    self.cells.len() as u32 - 1
                });
            self.top.refs.push(RawRef {
                cell: *id,
                origin: c.origin,
                matrix: IDENTITY,
                array: None,
            });
        }
    }

    /// Widths of masters whose size is unknown: no cell reaches into its right neighbour. That is
    /// exact once the gaps are filled, and an upper bound before.
    fn guess_widths(&self, row_height: i32) -> Vec<i32> {
        let mut widths = vec![row_height.saturating_mul(6); self.masters.len()];
        let is_known = |c: &&Component| {
            let name = &self.masters[c.master as usize];
            self.sizes.masters.contains_key(name)
        };
        if self.components.iter().all(|c| is_known(&c)) {
            return widths;
        }
        let mut order: Vec<&Component> = self.components.iter().collect();
        order.sort_unstable_by_key(|c| (c.origin[1], c.origin[0]));
        for pair in order.windows(2) {
            let ([x0, y0], [x1, y1]) = (pair[0].origin, pair[1].origin);
            if y0 == y1 && x1 > x0 {
                let width = &mut widths[pair[0].master as usize];
                *width = (*width).min(x1.saturating_sub(x0));
            }
        }
        widths
    }
}

/// Standard cells are one or a few rows high. The class in the LEF does not help: some libraries
/// declare standard cells as blocks.
fn is_macro(height: i32, row_height: i32) -> bool {
    height > row_height.saturating_mul(4)
}

struct Path {
    layer: u16,
    width: f64,
    extension: f64,
    /// Position and extension of the last point.
    last: Option<(Point, f64)>,
    /// Index into the references of the top cell.
    last_via: Option<usize>,
    is_virtual: bool,
}

impl Path {
    fn set_width(&mut self, width: f64) {
        self.width = width;
        self.extension = width / 2.0;
    }
}

fn polygon(cell: &mut RawCell, layer: LayerKey, points: &[[i32; 2]]) {
    let rects = cell.shapes.entry(layer).or_default();
    match points {
        [a, b] => {
            let rect = ordered(*a, *b);
            if rect[0] < rect[2] && rect[1] < rect[3] {
                rects.push(rect);
            }
        }
        _ => {
            let contour: Vec<Point> = points.iter().map(|p| p.map(f64::from)).collect();
            decompose(&[&contour], rects);
        }
    }
}

/// One straight piece of a wire, given by its ends and how far it extends beyond them.
fn wire(cell: &mut RawCell, layer: LayerKey, ends: [(Point, f64); 2], width: f64) {
    let [(a, before), (b, after)] = ends;
    let length = (b[0] - a[0]).hypot(b[1] - a[1]);
    if length == 0.0 || width <= 0.0 {
        return;
    }
    let along = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
    let across = [-along[1] * width / 2.0, along[0] * width / 2.0];
    let start = [0, 1].map(|i| a[i] - along[i] * before);
    let end = [0, 1].map(|i| b[i] + along[i] * after);
    let corner = |p: Point, side: f64| [0, 1].map(|i| p[i] + across[i] * side);
    let rects = cell.shapes.entry(layer).or_default();
    if along[0] == 0.0 || along[1] == 0.0 {
        let (p, q) = (corner(start, -1.0), corner(end, 1.0));
        rects.push(ordered(p.map(to_dbu), q.map(to_dbu)));
    } else {
        let contour = [
            corner(start, -1.0),
            corner(end, -1.0),
            corner(end, 1.0),
            corner(start, 1.0),
        ];
        decompose(&[&contour], rects);
    }
}

#[cfg(test)]
mod tests;
