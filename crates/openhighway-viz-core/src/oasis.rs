//! Reader for OASIS (SEMI P39) files. It makes the same [`Library`] as the GDSII reader, so the hierarchy
//! stays intact and regular grids of instances stay arrays.
//!
//! Tables of names may be anywhere, also after the cells that use them, so numbers become names only at
//! the end. The offsets of the tables are not needed for that.

use openhighway_core::Result;
use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use crate::gds::{ArraySpec, Library, RawCell, RawRef, add_path, add_polygon, matrix, push_rect};
use crate::geometry::DbuRect;

mod input;

use input::{Input, Offset, Repetition};

/// The most copies that all repetitions of a file may stand for. Grids of instances do not count, since they
/// are not expanded. A small file could fill the memory otherwise.
const MAX_COPIES: usize = 100_000_000;

mod record {
    pub const PAD: u64 = 0;
    pub const START: u64 = 1;
    pub const END: u64 = 2;
    pub const CELLNAME: u64 = 3;
    pub const CELLNAME_NUMBERED: u64 = 4;
    pub const TEXTSTRING: u64 = 5;
    pub const TEXTSTRING_NUMBERED: u64 = 6;
    pub const PROPNAME: u64 = 7;
    pub const PROPNAME_NUMBERED: u64 = 8;
    pub const PROPSTRING: u64 = 9;
    pub const PROPSTRING_NUMBERED: u64 = 10;
    pub const LAYERNAME: u64 = 11;
    pub const LAYERNAME_TEXT: u64 = 12;
    pub const CELL_NUMBER: u64 = 13;
    pub const CELL_NAME: u64 = 14;
    pub const XYABSOLUTE: u64 = 15;
    pub const XYRELATIVE: u64 = 16;
    pub const PLACEMENT: u64 = 17;
    pub const PLACEMENT_SCALED: u64 = 18;
    pub const TEXT: u64 = 19;
    pub const RECTANGLE: u64 = 20;
    pub const POLYGON: u64 = 21;
    pub const PATH: u64 = 22;
    pub const TRAPEZOID: u64 = 23;
    pub const TRAPEZOID_A: u64 = 24;
    pub const TRAPEZOID_B: u64 = 25;
    pub const CTRAPEZOID: u64 = 26;
    pub const CIRCLE: u64 = 27;
    pub const PROPERTY: u64 = 28;
    pub const PROPERTY_REPEATED: u64 = 29;
    pub const XNAME: u64 = 30;
    pub const XNAME_NUMBERED: u64 = 31;
    pub const XELEMENT: u64 = 32;
    pub const XGEOMETRY: u64 = 33;
    pub const CBLOCK: u64 = 34;
}

/// What elements have in common with the one before if they do not say it. Each cell starts anew.
#[derive(Debug, Default)]
struct Modal {
    /// Whether positions are relative to the one before.
    is_relative: bool,
    placement: Offset,
    geometry: Offset,
    text: Offset,
    cell: Option<u32>,
    layer: Option<u16>,
    datatype: Option<u16>,
    width: Option<i64>,
    height: Option<i64>,
    polygon: Option<Vec<Offset>>,
    path: Option<Vec<Offset>>,
    half_width: Option<i64>,
    path_start: Option<i64>,
    path_end: Option<i64>,
    trapezoid: Option<u64>,
    radius: Option<i64>,
    repetition: Option<Repetition>,
}

/// Whether a file begins like this, not like GDSII. Its name may say something else.
pub(crate) fn is_oasis(start: &[u8]) -> bool {
    start.starts_with(input::MAGIC)
}

struct Reader<R> {
    input: Input<R>,
    lib: Library,
    /// Indices into the cells of `lib`. A cell may be in both, until its number has a name.
    by_name: HashMap<String, u32>,
    by_number: BTreeMap<u64, u32>,
    names: HashMap<u64, String>,
    /// For names without a number.
    next_number: u64,
    /// The one being read.
    cell: Option<u32>,
    modal: Modal,
    /// Of the last element. Reused, so elements need no allocation of their own.
    shapes: Vec<DbuRect>,
    copies: usize,
    /// Whether the offsets of the tables are in END, and not in START.
    has_offsets_at_end: bool,
}

/// Reads an OASIS file up to its END record, without which it is not complete. References to undefined cells are
/// kept: such cells are empty.
pub(crate) fn read(input: impl Read) -> Result<Library> {
    let mut reader = Reader {
        input: Input::open(input)?,
        lib: Library::default(),
        by_name: HashMap::new(),
        by_number: BTreeMap::new(),
        names: HashMap::new(),
        next_number: 0,
        cell: None,
        modal: Modal::default(),
        shapes: Vec::new(),
        copies: 0,
        has_offsets_at_end: false,
    };
    reader.start()?;
    while reader.record()? {}
    Ok(reader.finish())
}

impl<R: Read> Reader<R> {
    fn start(&mut self) -> Result<()> {
        if self.input.unsigned()? != record::START {
            return Err(self.input.error("the START record is missing"));
        }
        let version = self.input.string()?;
        if version != "1.0" {
            let message = format!("version '{version}' is not supported");
            return Err(self.input.error(message));
        }
        self.lib.um_per_dbu = 1.0 / self.input.real()?;
        if !(self.lib.um_per_dbu.is_finite() && self.lib.um_per_dbu > 0.0) {
            return Err(self.input.error("missing or invalid units"));
        }
        // Where the tables of names are, unless END tells it: whether they are complete, and an offset.
        self.has_offsets_at_end = self.input.unsigned()? != 0;
        if !self.has_offsets_at_end {
            self.offsets()?;
        }
        Ok(())
    }

    /// The offsets of the six tables of names.
    fn offsets(&mut self) -> Result<()> {
        for _ in 0..12 {
            self.input.unsigned()?;
        }
        Ok(())
    }

    /// The rest of the last record, which has a fixed length. A copy that was interrupted may have only a part of it.
    fn end(&mut self) -> Result<()> {
        if self.has_offsets_at_end {
            self.offsets()?;
        }
        // Padding.
        self.input.string()?;
        match self.input.unsigned()? {
            0 => {}
            // CRC32 or a sum of the bytes. Not compared, like in other programs.
            1 | 2 => {
                for _ in 0..4 {
                    self.input.byte()?;
                }
            }
            kind => {
                let message = format!("unknown kind of validation {kind} in the END record");
                return Err(self.input.error(message));
            }
        }
        Ok(())
    }

    /// Whether there are more records.
    fn record(&mut self) -> Result<bool> {
        let kind = self.input.unsigned()?;
        match kind {
            record::PAD | record::PROPERTY_REPEATED => {}
            record::END => return self.end().map(|()| false),
            record::CELLNAME => {
                let name = self.input.string()?;
                self.names.insert(self.next_number, name);
                self.next_number += 1;
            }
            record::CELLNAME_NUMBERED => {
                let name = self.input.string()?;
                self.names.insert(self.input.unsigned()?, name);
            }
            record::TEXTSTRING | record::PROPNAME | record::PROPSTRING => {
                self.input.string()?;
            }
            record::TEXTSTRING_NUMBERED
            | record::PROPNAME_NUMBERED
            | record::PROPSTRING_NUMBERED => {
                self.input.string()?;
                self.input.unsigned()?;
            }
            record::LAYERNAME | record::LAYERNAME_TEXT => {
                let name = self.input.string()?;
                let numbers = [self.interval()?, self.interval()?];
                if let (record::LAYERNAME, [Some(layer), Some(datatype)]) = (kind, numbers) {
                    self.lib.layer_names.insert((layer, datatype), name);
                }
            }
            record::CELL_NUMBER | record::CELL_NAME => {
                self.cell = Some(self.cell_reference(kind == record::CELL_NUMBER)?);
                self.modal = Modal::default();
            }
            record::XYABSOLUTE => self.modal.is_relative = false,
            record::XYRELATIVE => self.modal.is_relative = true,
            record::PROPERTY => self.property()?,
            record::XNAME | record::XNAME_NUMBERED => {
                self.input.unsigned()?;
                self.input.string()?;
                if kind == record::XNAME_NUMBERED {
                    self.input.unsigned()?;
                }
            }
            record::XELEMENT => {
                self.input.unsigned()?;
                self.input.string()?;
            }
            record::CBLOCK => self.input.open_block()?,
            record::PLACEMENT..=record::XGEOMETRY => {
                let Some(cell) = self.cell else {
                    return Err(self.input.error("an element is outside of the cells"));
                };
                self.element(kind, cell)?;
            }
            _ => return Err(self.input.error(format!("unknown record {kind}"))),
        }
        Ok(true)
    }

    /// The only number in a range of layers. None if there are more.
    fn interval(&mut self) -> Result<Option<u16>> {
        let kind = self.input.unsigned()?;
        let [low, high] = match kind {
            0 => [0, u64::MAX],
            1 => [0, self.input.unsigned()?],
            2 => [self.input.unsigned()?, u64::MAX],
            3 => [self.input.unsigned()?; 2],
            4 => [self.input.unsigned()?, self.input.unsigned()?],
            _ => return Err(self.input.error(format!("unknown kind of interval {kind}"))),
        };
        Ok(u16::try_from(low).ok().filter(|_| low == high))
    }

    fn cell_reference(&mut self, is_number: bool) -> Result<u32> {
        let next = self.lib.cells.len() as u32;
        let (id, name) = if is_number {
            let number = self.input.unsigned()?;
            (*self.by_number.entry(number).or_insert(next), String::new())
        } else {
            let name = self.input.string()?;
            (*self.by_name.entry(name.clone()).or_insert(next), name)
        };
        if id == next {
            self.lib.cells.push(RawCell {
                name,
                ..RawCell::default()
            });
        }
        Ok(id)
    }

    fn property(&mut self) -> Result<()> {
        let info = self.input.byte()?;
        if info & 0x04 != 0 {
            if info & 0x02 != 0 {
                self.input.unsigned()?;
            } else {
                self.input.string()?;
            }
        }
        // Otherwise, the values are the same as before.
        if info & 0x08 == 0 {
            let count = match info >> 4 {
                15 => self.input.unsigned()?,
                count => count.into(),
            };
            for _ in 0..count {
                match self.input.unsigned()? {
                    kind @ 0..=7 => _ = self.input.real_of(kind)?,
                    // Numbers, and references to strings.
                    8 | 9 | 13..=15 => _ = self.input.unsigned()?,
                    10..=12 => _ = self.input.string()?,
                    kind => {
                        let message = format!("unknown kind of property value {kind}");
                        return Err(self.input.error(message));
                    }
                }
            }
        }
        Ok(())
    }

    fn element(&mut self, kind: u64, cell: u32) -> Result<()> {
        let info = self.input.byte()?;
        let has = |bit: u8| info & bit != 0;
        self.shapes.clear();
        match kind {
            record::PLACEMENT | record::PLACEMENT_SCALED => {
                return self.placement(info, kind == record::PLACEMENT_SCALED, cell);
            }
            record::TEXT => {
                if has(0x40) {
                    if has(0x20) {
                        self.input.unsigned()?;
                    } else {
                        self.input.string()?;
                    }
                }
                // Its layer and type are not those of shapes.
                for bit in [0x01, 0x02] {
                    if has(bit) {
                        self.input.unsigned()?;
                    }
                }
                position(&mut self.input, &mut self.modal, Position::Text, info)?;
                self.read_repetition(has(0x04))?;
                return Ok(());
            }
            record::XGEOMETRY => {
                self.input.unsigned()?;
                self.layer(info)?;
                self.input.string()?;
                position(&mut self.input, &mut self.modal, Position::Geometry, info)?;
                self.read_repetition(has(0x04))?;
                return Ok(());
            }
            _ => self.layer(info)?,
        }
        match kind {
            record::RECTANGLE => {
                self.size(info)?;
                if has(0x80) {
                    self.modal.height = self.modal.width;
                }
                let [w, h] = [self.width()?, self.height()?];
                self.add_shapes(info, &[[0, 0], [w, 0], [w, h], [0, h]])?;
            }
            record::POLYGON => {
                if has(0x20) {
                    self.modal.polygon = Some(self.input.points(true)?);
                }
                let points = self.modal.polygon.take();
                let points = points.ok_or_else(|| self.undefined("polygon"))?;
                self.add_shapes(info, &points)?;
                self.modal.polygon = Some(points);
            }
            record::PATH => self.path(info)?,
            record::TRAPEZOID | record::TRAPEZOID_A | record::TRAPEZOID_B => {
                self.size(info)?;
                let a = match kind {
                    record::TRAPEZOID_B => 0,
                    _ => self.input.signed()?,
                };
                let b = match kind {
                    record::TRAPEZOID_A => 0,
                    _ => self.input.signed()?,
                };
                let points = trapezoid(has(0x80), [self.width()?, self.height()?], [a, b]);
                self.add_shapes(info, &points)?;
            }
            record::CTRAPEZOID => {
                if has(0x80) {
                    self.modal.trapezoid = Some(self.input.unsigned()?);
                }
                self.size(info)?;
                let shape = self.modal.trapezoid;
                let shape = shape.ok_or_else(|| self.undefined("kind of trapezoid"))?;
                let Some(corners) = COMPACT_TRAPEZOIDS.get(shape as usize) else {
                    let message = format!("unknown kind of trapezoid {shape}");
                    return Err(self.input.error(message));
                };
                // Some have only one size. The other one is that of the shape then.
                let uses = |i: usize| corners.iter().any(|corner| corner[i] != 0);
                let has_size = [uses(0) || uses(2), uses(1) || uses(3)];
                let w = if has_size[0] { self.width()? } else { 0 };
                let h = if has_size[1] { self.height()? } else { 0 };
                let points: Vec<Offset> = corners
                    .iter()
                    .map(|[xw, xh, yw, yh]| [xw * w + xh * h, yw * w + yh * h])
                    .collect();
                if !has_size[0] {
                    self.modal.width = points.iter().map(|p| p[0]).max();
                }
                if !has_size[1] {
                    self.modal.height = points.iter().map(|p| p[1]).max();
                }
                self.add_shapes(info, &points)?;
            }
            // Drawn as the square around it.
            record::CIRCLE => {
                if has(0x20) {
                    self.modal.radius = Some(self.input.length()?);
                }
                let r = self.modal.radius.ok_or_else(|| self.undefined("radius"))?;
                self.add_shapes(info, &[[-r, -r], [r, -r], [r, r], [-r, r]])?;
            }
            _ => return Err(self.input.error(format!("unknown record {kind}"))),
        }
        self.copy_shapes(info, cell)
    }

    fn undefined(&self, what: &str) -> openhighway_core::CoreError {
        self.input
            .error(format!("the first element of a cell has no {what}"))
    }

    fn layer(&mut self, info: u8) -> Result<()> {
        for (bit, is_layer) in [(0x01, true), (0x02, false)] {
            if info & bit == 0 {
                continue;
            }
            let number = self.input.unsigned()?;
            let number = u16::try_from(number).map_err(|_| {
                let message = format!("layer or datatype {number} is above {}", u16::MAX);
                self.input.error(message)
            })?;
            match is_layer {
                true => self.modal.layer = Some(number),
                false => self.modal.datatype = Some(number),
            }
        }
        Ok(())
    }

    fn size(&mut self, info: u8) -> Result<()> {
        if info & 0x40 != 0 {
            self.modal.width = Some(self.input.length()?);
        }
        if info & 0x20 != 0 {
            self.modal.height = Some(self.input.length()?);
        }
        Ok(())
    }

    fn width(&self) -> Result<i64> {
        self.modal.width.ok_or_else(|| self.undefined("width"))
    }

    fn height(&self) -> Result<i64> {
        self.modal.height.ok_or_else(|| self.undefined("height"))
    }

    fn path(&mut self, info: u8) -> Result<()> {
        if info & 0x40 != 0 {
            self.modal.half_width = Some(self.input.length()?);
        }
        let half = self.modal.half_width;
        let half = half.ok_or_else(|| self.undefined("width"))?;
        if info & 0x80 != 0 {
            let scheme = self.input.unsigned()?;
            let mut extension = |scheme: u64, before: Option<i64>| match scheme & 3 {
                0 => Ok(before),
                1 => Ok(Some(0)),
                2 => Ok(Some(half)),
                _ => self.input.signed().map(Some),
            };
            self.modal.path_start = extension(scheme >> 2, self.modal.path_start)?;
            self.modal.path_end = extension(scheme, self.modal.path_end)?;
        }
        if info & 0x20 != 0 {
            self.modal.path = Some(self.input.points(false)?);
        }
        let ends = self.modal.path_start.zip(self.modal.path_end);
        let (start, end) = ends.ok_or_else(|| self.undefined("extension of paths"))?;
        let at = position(&mut self.input, &mut self.modal, Position::Geometry, info)?;
        let points = self.modal.path.as_ref();
        let points = points.ok_or_else(|| self.undefined("path"))?;
        let points = self.corners(points, at)?;
        let ends = [start as f64, end as f64];
        add_path(&points, half as f64, ends, &mut self.shapes);
        Ok(())
    }

    /// Reads the position of a shape with corners relative to that.
    fn add_shapes(&mut self, info: u8, corners: &[Offset]) -> Result<()> {
        let at = position(&mut self.input, &mut self.modal, Position::Geometry, info)?;
        if let [[x0, y0], [x1, _], [_, y1], [x3, _]] = *corners
            && x0 == x3
            && [corners[1][1], corners[2][0]] == [y0, x1]
            && corners[3][1] == y1
        {
            let [a, b] = [[x0, y0], [x1, y1]].map(|corner| self.point(corner, at));
            let ([x0, y0], [x1, y1]) = (a?, b?);
            push_rect([x0, y0, x1, y1], &mut self.shapes);
            return Ok(());
        }
        let points = self.corners(corners, at)?;
        add_polygon(&points, &mut self.shapes);
        Ok(())
    }

    fn corners(&self, corners: &[Offset], at: Offset) -> Result<Vec<[i32; 2]>> {
        corners.iter().map(|c| self.point(*c, at)).collect()
    }

    fn point(&self, corner: Offset, at: Offset) -> Result<[i32; 2]> {
        let coordinate = |i: usize| {
            i32::try_from(corner[i] + at[i])
                .map_err(|_| self.input.error("a coordinate has more than 32 bits"))
        };
        Ok([coordinate(0)?, coordinate(1)?])
    }

    fn read_repetition(&mut self, is_repeated: bool) -> Result<Option<&Repetition>> {
        if !is_repeated {
            return Ok(None);
        }
        if let Some(repetition) = self.input.repetition()? {
            self.modal.repetition = Some(repetition);
        }
        match &self.modal.repetition {
            None => Err(self.undefined("repetition")),
            repetition => Ok(repetition.as_ref()),
        }
    }

    /// Fails if too much memory would be necessary.
    fn count_copies(&mut self, count: usize) -> Result<()> {
        self.copies = self.copies.saturating_add(count);
        match self.copies <= MAX_COPIES {
            true => Ok(()),
            false => Err(self.input.error(format!(
                "the repetitions stand for more than {} million shapes",
                MAX_COPIES / 1_000_000
            ))),
        }
    }

    /// Adds the last shapes to a cell, as often as they are repeated.
    fn copy_shapes(&mut self, info: u8, cell: u32) -> Result<()> {
        let repetition = self.read_repetition(info & 0x04 != 0)?.cloned();
        let key = self.modal.layer.zip(self.modal.datatype);
        let key = key.ok_or_else(|| self.undefined("layer or datatype"))?;
        if let Some(repetition) = &repetition {
            self.count_copies(repetition.count().saturating_mul(self.shapes.len()))?;
        }
        let out = self.lib.cells[cell as usize].shapes.entry(key).or_default();
        let Some(repetition) = repetition else {
            out.append(&mut self.shapes);
            return Ok(());
        };
        for [dx, dy] in repetition.offsets() {
            for rect in &self.shapes {
                let mut copy = *rect;
                for (value, shift) in copy.iter_mut().zip([dx, dy, dx, dy]) {
                    let moved = i32::try_from(i64::from(*value) + shift);
                    *value = moved
                        .map_err(|_| self.input.error("a coordinate has more than 32 bits"))?;
                }
                out.push(copy);
            }
        }
        Ok(())
    }

    fn placement(&mut self, info: u8, is_scaled: bool, cell: u32) -> Result<()> {
        if info & 0x80 != 0 {
            self.modal.cell = Some(self.cell_reference(info & 0x40 != 0)?);
        }
        let child = self.modal.cell;
        let child = child.ok_or_else(|| self.undefined("cell to place"))?;
        let (mut magnification, mut angle) = (1.0, 0.0);
        if !is_scaled {
            angle = f64::from(info >> 1 & 3) * 90.0;
        } else {
            if info & 0x04 != 0 {
                magnification = self.input.real()?;
            }
            if info & 0x02 != 0 {
                angle = self.input.real()?;
            }
        }
        if !(magnification.is_finite() && magnification > 0.0 && angle.is_finite()) {
            return Err(self.input.error("a cell is placed with an invalid scale"));
        }
        // The bits are one place further than those of shapes.
        let at = position(
            &mut self.input,
            &mut self.modal,
            Position::Placement,
            info >> 1,
        )?;
        let mut reference = RawRef {
            cell: child,
            origin: self.point(at, [0, 0])?,
            matrix: matrix(info & 0x01 != 0, angle, magnification),
            array: None,
        };
        let repetition = self.read_repetition(info & 0x08 != 0)?;
        if let Some(array) = repetition.and_then(Repetition::array) {
            reference.array = Some(array);
        } else if let Some(repetition) = repetition.cloned() {
            self.count_copies(repetition.count())?;
            for shift in repetition.offsets() {
                let mut copy = reference.clone();
                copy.origin = self.point(at, shift)?;
                self.lib.cells[cell as usize].refs.push(copy);
            }
            return Ok(());
        }
        self.lib.cells[cell as usize].refs.push(reference);
        Ok(())
    }

    /// Gives the cells their names. One may have been referred to by its number and by its name.
    fn finish(mut self) -> Library {
        let mut same: HashMap<u32, u32> = HashMap::new();
        for (number, id) in std::mem::take(&mut self.by_number) {
            // Files without the name are wrong, but there is no doubt about what they mean.
            let name = self.names.remove(&number);
            let name = name.unwrap_or_else(|| format!("#{number}"));
            let named = *self.by_name.entry(name.clone()).or_insert(id);
            if named == id {
                self.lib.cells[id as usize].name = name;
            } else {
                same.insert(id, named);
            }
        }
        if !same.is_empty() {
            self.merge(&same);
        }
        self.lib
    }

    /// Moves the contents of cells to others which are the same.
    fn merge(&mut self, same: &HashMap<u32, u32>) {
        let cells = std::mem::take(&mut self.lib.cells);
        let mut ids = Vec::with_capacity(cells.len());
        let mut next = 0;
        for id in 0..cells.len() as u32 {
            ids.push(next);
            next += u32::from(!same.contains_key(&id));
        }
        let new_id = |id: u32| ids[*same.get(&id).unwrap_or(&id) as usize];
        let (mut kept, mut others) = (Vec::with_capacity(next as usize), Vec::new());
        for (id, cell) in (0..).zip(cells) {
            match same.contains_key(&id) {
                true => others.push((new_id(id), cell)),
                false => kept.push(cell),
            }
        }
        for (id, cell) in others {
            let target: &mut RawCell = &mut kept[id as usize];
            target.refs.extend(cell.refs);
            for (key, mut shapes) in cell.shapes {
                target.shapes.entry(key).or_default().append(&mut shapes);
            }
        }
        for reference in kept.iter_mut().flat_map(|cell| &mut cell.refs) {
            reference.cell = new_id(reference.cell);
        }
        self.lib.cells = kept;
    }
}

/// Elements of each kind have positions of their own.
enum Position {
    Placement,
    Geometry,
    Text,
}

fn position(
    input: &mut Input<impl Read>,
    modal: &mut Modal,
    kind: Position,
    info: u8,
) -> Result<Offset> {
    let position = match kind {
        Position::Placement => &mut modal.placement,
        Position::Geometry => &mut modal.geometry,
        Position::Text => &mut modal.text,
    };
    for (value, bit) in position.iter_mut().zip([0x10, 0x08]) {
        if info & bit != 0 {
            let before = if modal.is_relative { *value } else { 0 };
            *value = input.signed()? + before;
            input.limited(*value)?;
        }
    }
    Ok(*position)
}

impl Repetition {
    fn count(&self) -> usize {
        match self {
            Self::Grid([cols, rows], _) => (*cols as usize).saturating_mul(*rows as usize),
            Self::Offsets(offsets) => offsets.len(),
        }
    }

    fn offsets(&self) -> Box<dyn Iterator<Item = Offset> + '_> {
        match self {
            Self::Offsets(offsets) => Box::new(offsets.iter().copied()),
            &Self::Grid([cols, rows], [col, row]) => {
                let at = move |c: i64, r: i64| [0, 1].map(|i| c * col[i] + r * row[i]);
                let rows = 0..i64::from(rows);
                Box::new(rows.flat_map(move |r| (0..i64::from(cols)).map(move |c| at(c, r))))
            }
        }
    }

    /// None if the elements have to be placed one by one, also those of grids whose rows and columns have the
    /// same direction: the visible part of such an array cannot be told.
    fn array(&self) -> Option<ArraySpec> {
        let &Self::Grid([cols, rows], [col, row]) = self else {
            return None;
        };
        let is_grid = match (cols, rows) {
            (_, 1) => col != [0, 0],
            (1, _) => row != [0, 0],
            _ => i128::from(col[0]) * i128::from(row[1]) != i128::from(col[1]) * i128::from(row[0]),
        };
        // More than that would not be counted correctly.
        let fits = cols.checked_mul(rows).is_some();
        (is_grid && fits).then(|| ArraySpec {
            cols,
            rows,
            col_step: col.map(|v| v as f64),
            row_step: row.map(|v| v as f64),
        })
    }
}

/// Corners of a trapezoid with two horizontal sides, or two vertical ones. The deltas tell how much further
/// right (or up) the left and the right (or the lower and the upper) end of one of them is than that of the
/// other.
fn trapezoid(is_vertical: bool, [w, h]: [i64; 2], [a, b]: [i64; 2]) -> [Offset; 4] {
    if is_vertical {
        [
            [0, a.max(0)],
            [0, h + b.min(0)],
            [w, h - b.max(0)],
            [w, -a.min(0)],
        ]
    } else {
        [
            [a.max(0), h],
            [w + b.min(0), h],
            [w - b.max(0), 0],
            [-a.min(0), 0],
        ]
    }
}

/// Corners of the trapezoids with fixed angles, as multiples of width and height: those of x, then those of y.
const COMPACT_TRAPEZOIDS: [&[[i64; 4]]; 26] = [
    &[[0, 0, 0, 0], [0, 0, 0, 1], [1, -1, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 0, 1], [1, 0, 0, 1], [1, -1, 0, 0]],
    &[[0, 0, 0, 0], [0, 1, 0, 1], [1, 0, 0, 1], [1, 0, 0, 0]],
    &[[0, 1, 0, 0], [0, 0, 0, 1], [1, 0, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 1, 0, 1], [1, -1, 0, 1], [1, 0, 0, 0]],
    &[[0, 1, 0, 0], [0, 0, 0, 1], [1, 0, 0, 1], [1, -1, 0, 0]],
    &[[0, 0, 0, 0], [0, 1, 0, 1], [1, 0, 0, 1], [1, -1, 0, 0]],
    &[[0, 1, 0, 0], [0, 0, 0, 1], [1, -1, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 0, 1], [1, 0, -1, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, -1, 1], [1, 0, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 0, 1], [1, 0, 0, 1], [1, 0, 1, 0]],
    &[[0, 0, 1, 0], [0, 0, 0, 1], [1, 0, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 0, 1], [1, 0, -1, 1], [1, 0, 1, 0]],
    &[[0, 0, 1, 0], [0, 0, -1, 1], [1, 0, 0, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, -1, 1], [1, 0, 0, 1], [1, 0, 1, 0]],
    &[[0, 0, 1, 0], [0, 0, 0, 1], [1, 0, -1, 1], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 1, 0], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 1, 0], [1, 0, 1, 0]],
    &[[0, 0, 0, 0], [1, 0, 1, 0], [1, 0, 0, 0]],
    &[[0, 0, 1, 0], [1, 0, 1, 0], [1, 0, 0, 0]],
    &[[0, 0, 0, 0], [0, 1, 0, 1], [0, 2, 0, 0]],
    &[[0, 0, 0, 1], [0, 2, 0, 1], [0, 1, 0, 0]],
    &[[0, 0, 0, 0], [0, 0, 2, 0], [1, 0, 1, 0]],
    &[[1, 0, 0, 0], [0, 0, 1, 0], [1, 0, 2, 0]],
    &[[0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 0, 1], [0, 0, 0, 1]],
    &[[0, 0, 0, 0], [1, 0, 0, 0], [1, 0, 1, 0], [0, 0, 1, 0]],
];

#[cfg(test)]
pub(crate) mod tests;
