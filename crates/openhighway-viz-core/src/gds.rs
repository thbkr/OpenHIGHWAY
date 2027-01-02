//! Streaming GDSII reader. Only the hierarchy and its rectangles are kept in memory. The readers of other
//! formats make the same [`Library`].

use openhighway_core::{CoreError, Result};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use crate::geometry::{DbuRect, Point, decompose};

/// Contents of a layout file, in database units and with the hierarchy intact.
#[derive(Debug, Default)]
pub(crate) struct Library {
    pub(crate) um_per_dbu: f64,
    pub(crate) cells: Vec<RawCell>,
    /// GDSII files have no names.
    pub(crate) layer_names: BTreeMap<(u16, u16), String>,
}

#[derive(Debug, Default)]
pub(crate) struct RawCell {
    pub(crate) name: String,
    /// By (layer, datatype).
    pub(crate) shapes: HashMap<(u16, u16), Vec<DbuRect>>,
    pub(crate) refs: Vec<RawRef>,
}

#[derive(Debug, Clone)]
pub(crate) struct RawRef {
    /// Index into [`Library::cells`].
    pub(crate) cell: u32,
    pub(crate) origin: [i32; 2],
    pub(crate) matrix: [f64; 4],
    pub(crate) array: Option<ArraySpec>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ArraySpec {
    pub(crate) cols: u32,
    pub(crate) rows: u32,
    pub(crate) col_step: Point,
    pub(crate) row_step: Point,
}

pub(crate) mod record {
    pub const HEADER: u8 = 0x00;
    pub const BGNLIB: u8 = 0x01;
    pub const UNITS: u8 = 0x03;
    pub const ENDLIB: u8 = 0x04;
    pub const BGNSTR: u8 = 0x05;
    pub const STRNAME: u8 = 0x06;
    pub const ENDSTR: u8 = 0x07;
    pub const BOUNDARY: u8 = 0x08;
    pub const PATH: u8 = 0x09;
    pub const SREF: u8 = 0x0A;
    pub const AREF: u8 = 0x0B;
    pub const TEXT: u8 = 0x0C;
    pub const LAYER: u8 = 0x0D;
    pub const DATATYPE: u8 = 0x0E;
    pub const WIDTH: u8 = 0x0F;
    pub const XY: u8 = 0x10;
    pub const ENDEL: u8 = 0x11;
    pub const SNAME: u8 = 0x12;
    pub const COLROW: u8 = 0x13;
    pub const NODE: u8 = 0x15;
    pub const STRANS: u8 = 0x1A;
    pub const MAG: u8 = 0x1B;
    pub const ANGLE: u8 = 0x1C;
    pub const PATHTYPE: u8 = 0x21;
    pub const BOX: u8 = 0x2D;
    pub const BOXTYPE: u8 = 0x2E;
    pub const BGNEXTN: u8 = 0x30;
    pub const ENDEXTN: u8 = 0x31;
}

pub(crate) struct Records<R> {
    input: R,
    /// Where the last record begins.
    pub(crate) offset: u64,
    /// Its contents, which come after four bytes.
    pub(crate) data: Vec<u8>,
}

impl<R: Read> Records<R> {
    /// Fails if it does not begin like a GDSII file.
    pub(crate) fn open(input: R) -> Result<Self> {
        let mut records = Self {
            input,
            offset: 0,
            data: Vec::new(),
        };
        match records.next() {
            Ok(record::HEADER) => Ok(records),
            _ => Err(records.error("not a GDSII stream file")),
        }
    }

    pub(crate) fn error(&self, message: impl std::fmt::Display) -> CoreError {
        CoreError::Runtime(format!(
            "invalid GDSII data at byte {}: {message}",
            self.offset
        ))
    }

    fn fill(&mut self, buf: &mut [u8]) -> Result<()> {
        self.input.read_exact(buf).map_err(|e| match e.kind() {
            std::io::ErrorKind::UnexpectedEof => self.error(
                "the file ends too early, without its ENDLIB record. It is truncated, so export or copy it again",
            ),
            _ => e.into(),
        })
    }

    /// Reads the next record. Its contents are in `self.data`.
    pub(crate) fn next(&mut self) -> Result<u8> {
        self.offset += if self.offset == 0 && self.data.is_empty() {
            0
        } else {
            self.data.len() as u64 + 4
        };
        let mut head = [0u8; 4];
        self.data.clear();
        self.fill(&mut head)?;
        let length = usize::from(u16::from_be_bytes([head[0], head[1]]));
        if length < 4 {
            return Err(self.error(format!("record of length {length}")));
        }
        let mut data = std::mem::take(&mut self.data);
        data.resize(length - 4, 0);
        let filled = self.fill(&mut data);
        self.data = data;
        filled.map(|()| head[2])
    }

    fn i16(&self) -> Result<i16> {
        match self.data[..] {
            [a, b, ..] => Ok(i16::from_be_bytes([a, b])),
            _ => Err(self.error("missing integer")),
        }
    }

    /// Layer numbers above 32767 are out of spec, but common tools store them unsigned.
    pub(crate) fn u16(&self) -> Result<u16> {
        self.i16().map(|v| v as u16)
    }

    pub(crate) fn i32s(&self) -> impl Iterator<Item = i32> {
        self.data
            .chunks_exact(4)
            .map(|b| i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i32(&self) -> Result<i32> {
        self.i32s()
            .next()
            .ok_or_else(|| self.error("missing integer"))
    }

    pub(crate) fn f64(&self, index: usize) -> Result<f64> {
        self.data
            .chunks_exact(8)
            .nth(index)
            .map(|b| real8(b.try_into().expect("chunk of 8")))
            .ok_or_else(|| self.error("missing number"))
    }

    pub(crate) fn string(&self) -> String {
        let end = self.data.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
        String::from_utf8_lossy(&self.data[..end]).into_owned()
    }
}

/// Excess-64 base-16 floating point.
fn real8(b: [u8; 8]) -> f64 {
    let bits = u64::from_be_bytes(b);
    let mantissa = (bits & 0x00FF_FFFF_FFFF_FFFF) as f64 / (1u64 << 56) as f64;
    let magnitude = mantissa * 16f64.powi(i32::from(b[0] & 0x7F) - 64);
    if b[0] & 0x80 != 0 {
        -magnitude
    } else {
        magnitude
    }
}

/// Fields of the element being read. Reused, so elements need no allocation of their own.
#[derive(Default)]
struct Element {
    layer: u16,
    datatype: u16,
    width: i32,
    path_type: i16,
    begin_extension: i32,
    end_extension: i32,
    xy: Vec<[i32; 2]>,
    name: String,
    mirrored: bool,
    mag: f64,
    angle: f64,
    cols: i16,
    rows: i16,
}

impl Element {
    fn reset(&mut self) {
        let (mut xy, mut name) = (std::mem::take(&mut self.xy), std::mem::take(&mut self.name));
        xy.clear();
        name.clear();
        *self = Self {
            xy,
            name,
            mag: 1.0,
            ..Self::default()
        };
    }

    /// How far a path goes beyond its first and its last point.
    fn extensions(&self, half_width: f64) -> [f64; 2] {
        match self.path_type {
            0 => [0.0; 2],
            4 => [self.begin_extension, self.end_extension].map(f64::from),
            // Round ends are drawn as squares.
            _ => [half_width; 2],
        }
    }
}

/// Reads a GDSII stream up to its ENDLIB record. References to undefined cells are kept: such
/// cells are empty.
pub(crate) fn read(input: impl Read) -> Result<Library> {
    let mut records = Records::open(input)?;
    let mut lib = Library::default();
    let mut index: HashMap<String, u32> = HashMap::new();
    let mut element = Element::default();
    loop {
        match records.next()? {
            record::UNITS => lib.um_per_dbu = records.f64(1)? * 1e6,
            record::BGNSTR => {
                if records.next()? != record::STRNAME {
                    return Err(records.error("cell without a name"));
                }
                let cell = lib.cell_index(&mut index, &records.string());
                read_cell(&mut records, &mut lib, &mut index, cell, &mut element)?;
            }
            record::ENDLIB => break,
            _ => {}
        }
    }
    if !(lib.um_per_dbu.is_finite() && lib.um_per_dbu > 0.0) {
        return Err(records.error("missing or invalid units"));
    }
    Ok(lib)
}

impl Library {
    fn cell_index(&mut self, index: &mut HashMap<String, u32>, name: &str) -> u32 {
        if let Some(i) = index.get(name) {
            return *i;
        }
        let i = self.cells.len() as u32;
        self.cells.push(RawCell {
            name: name.into(),
            ..RawCell::default()
        });
        index.insert(name.into(), i);
        i
    }
}

fn read_cell(
    records: &mut Records<impl Read>,
    lib: &mut Library,
    index: &mut HashMap<String, u32>,
    cell: u32,
    element: &mut Element,
) -> Result<()> {
    loop {
        let kind = records.next()?;
        match kind {
            record::ENDSTR => return Ok(()),
            record::BOUNDARY
            | record::BOX
            | record::PATH
            | record::SREF
            | record::AREF
            | record::TEXT
            | record::NODE => {
                read_element(records, element)?;
                let is_ref = matches!(kind, record::SREF | record::AREF);
                if is_ref {
                    let child = lib.cell_index(index, &element.name);
                    let reference = reference(element, child, kind == record::AREF)
                        .map_err(|e| records.error(e))?;
                    lib.cells[cell as usize].refs.push(reference);
                } else if !matches!(kind, record::TEXT | record::NODE) {
                    let shapes = lib.cells[cell as usize]
                        .shapes
                        .entry((element.layer, element.datatype))
                        .or_default();
                    if kind == record::PATH {
                        // A negative width means that it is not scaled with the cell, which nothing relies on.
                        let half = f64::from(element.width.unsigned_abs()) / 2.0;
                        add_path(&element.xy, half, element.extensions(half), shapes);
                    } else {
                        add_polygon(&element.xy, shapes);
                    }
                }
            }
            _ => {}
        }
    }
}

fn read_element(records: &mut Records<impl Read>, e: &mut Element) -> Result<()> {
    e.reset();
    loop {
        match records.next()? {
            record::ENDEL => return Ok(()),
            record::LAYER => e.layer = records.u16()?,
            record::DATATYPE | record::BOXTYPE => e.datatype = records.u16()?,
            record::WIDTH => e.width = records.i32()?,
            record::PATHTYPE => e.path_type = records.i16()?,
            record::BGNEXTN => e.begin_extension = records.i32()?,
            record::ENDEXTN => e.end_extension = records.i32()?,
            // Long polygons may be spread over several records.
            record::XY => {
                let points = records.data.chunks_exact(8).map(|b| {
                    [
                        i32::from_be_bytes([b[0], b[1], b[2], b[3]]),
                        i32::from_be_bytes([b[4], b[5], b[6], b[7]]),
                    ]
                });
                e.xy.extend(points);
            }
            record::SNAME => e.name = records.string(),
            record::STRANS => e.mirrored = records.u16()? & 0x8000 != 0,
            record::MAG => e.mag = records.f64(0)?,
            record::ANGLE => e.angle = records.f64(0)?,
            record::COLROW => {
                e.cols = records.i16()?;
                e.rows = match records.data[..] {
                    [_, _, a, b, ..] => i16::from_be_bytes([a, b]),
                    _ => return Err(records.error("missing row count")),
                };
            }
            record::ENDSTR | record::BGNSTR | record::ENDLIB => {
                return Err(records.error("unterminated element"));
            }
            _ => {}
        }
    }
}

fn reference(e: &Element, cell: u32, is_array: bool) -> std::result::Result<RawRef, String> {
    let Some(&origin) = e.xy.first() else {
        return Err(format!("reference to '{}' without a position", e.name));
    };
    if !(e.mag.is_finite() && e.mag > 0.0 && e.angle.is_finite()) {
        return Err(format!("reference to '{}' with an invalid scale", e.name));
    }
    let array = if is_array {
        let (&[_, col_end, row_end, ..], 1.., 1..) = (&e.xy[..], e.cols, e.rows) else {
            return Err(format!("incomplete array of '{}'", e.name));
        };
        let step = |end: [i32; 2], n: i16| {
            [0, 1].map(|i| (f64::from(end[i]) - f64::from(origin[i])) / f64::from(n))
        };
        Some(ArraySpec {
            cols: e.cols as u32,
            rows: e.rows as u32,
            col_step: step(col_end, e.cols),
            row_step: step(row_end, e.rows),
        })
    } else {
        None
    };
    Ok(RawRef {
        cell,
        origin,
        matrix: matrix(e.mirrored, e.angle, e.mag),
        array,
    })
}

/// How an instance is turned (in degrees) and scaled. Mirroring at the x axis comes before the rotation.
pub(crate) fn matrix(is_mirrored: bool, angle: f64, magnification: f64) -> [f64; 4] {
    // Exact values for right angles, so that rectangles stay rectangles.
    let (sin, cos) = match angle.rem_euclid(360.0) {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        angle => angle.to_radians().sin_cos(),
    };
    let flip = if is_mirrored { -1.0 } else { 1.0 };
    [cos, -sin * flip, sin, cos * flip].map(|v| v * magnification + 0.0)
}

pub(crate) fn add_polygon(xy: &[[i32; 2]], out: &mut Vec<DbuRect>) {
    let points = match xy {
        [first, middle @ .., last] if first == last && !middle.is_empty() => &xy[..xy.len() - 1],
        _ => xy,
    };
    if let &[a, b, c, d] = points {
        let along_x = a[1] == b[1] && b[0] == c[0] && c[1] == d[1] && d[0] == a[0];
        let along_y = a[0] == b[0] && b[1] == c[1] && c[0] == d[0] && d[1] == a[1];
        if along_x || along_y {
            push_rect([a[0], a[1], c[0], c[1]], out);
            return;
        }
    }
    let contour: Vec<Point> = points.iter().map(|p| p.map(f64::from)).collect();
    decompose(&[&contour], out);
}

pub(crate) fn push_rect([x0, y0, x1, y1]: DbuRect, out: &mut Vec<DbuRect>) {
    if x0 != x1 && y0 != y1 {
        out.push([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]);
    }
}

pub(crate) fn add_path(xy: &[[i32; 2]], half: f64, [begin, end]: [f64; 2], out: &mut Vec<DbuRect>) {
    let mut points: Vec<Point> = xy.iter().map(|p| p.map(f64::from)).collect();
    points.dedup();
    if half == 0.0 {
        return;
    }
    if let [p] = points[..] {
        let quad = [
            [p[0] - begin, p[1] - half],
            [p[0] + end, p[1] - half],
            [p[0] + end, p[1] + half],
            [p[0] - begin, p[1] + half],
        ];
        return decompose(&[&quad], out);
    }
    let directions: Vec<Point> = points
        .windows(2)
        .map(|s| {
            let d = [s[1][0] - s[0][0], s[1][1] - s[0][1]];
            let length = d[0].hypot(d[1]);
            d.map(|v| v / length)
        })
        .collect();
    // Segments are extended at bends until their outer edges meet.
    let bend = |a: Point, b: Point| {
        let cos = (a[0] * b[0] + a[1] * b[1]).clamp(-1.0, 1.0);
        half * ((1.0 - cos) / (1.0 + cos)).sqrt().min(1.0)
    };
    let last = directions.len() - 1;
    let quads: Vec<[Point; 4]> = directions
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let before = if i == 0 {
                begin
            } else {
                bend(directions[i - 1], d)
            };
            let after = if i == last {
                end
            } else {
                bend(d, directions[i + 1])
            };
            let normal = [-d[1] * half, d[0] * half];
            let start = [points[i][0] - d[0] * before, points[i][1] - d[1] * before];
            let stop = [
                points[i + 1][0] + d[0] * after,
                points[i + 1][1] + d[1] * after,
            ];
            [
                [start[0] - normal[0], start[1] - normal[1]],
                [stop[0] - normal[0], stop[1] - normal[1]],
                [stop[0] + normal[0], stop[1] + normal[1]],
                [start[0] + normal[0], start[1] + normal[1]],
            ]
        })
        .collect();
    let contours: Vec<&[Point]> = quads.iter().map(|q| &q[..]).collect();
    decompose(&contours, out);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds GDSII streams for tests.
    pub(crate) struct Writer(pub(crate) Vec<u8>);

    impl Writer {
        pub(crate) fn new() -> Self {
            let mut w = Self(Vec::new());
            w.record(record::HEADER, &600i16.to_be_bytes());
            // 0.001 user units and 1e-9 m per database unit.
            let units = [
                [0x3E, 0x41, 0x89, 0x37, 0x4B, 0xC6, 0xA7, 0xF0],
                [0x39, 0x44, 0xB8, 0x2F, 0xA0, 0x9B, 0x5A, 0x54],
            ];
            w.record(record::UNITS, &units.concat());
            w
        }

        pub(crate) fn record(&mut self, kind: u8, data: &[u8]) -> &mut Self {
            self.0.extend((data.len() as u16 + 4).to_be_bytes());
            self.0.extend([kind, 0]);
            self.0.extend(data);
            self
        }

        fn text(&mut self, kind: u8, text: &str) -> &mut Self {
            let mut bytes = text.as_bytes().to_vec();
            bytes.resize(bytes.len().next_multiple_of(2), 0);
            self.record(kind, &bytes)
        }

        fn xy(&mut self, points: &[[i32; 2]]) -> &mut Self {
            let bytes: Vec<u8> = points
                .iter()
                .flatten()
                .flat_map(|v| v.to_be_bytes())
                .collect();
            self.record(record::XY, &bytes)
        }

        pub(crate) fn cell(&mut self, name: &str, body: impl FnOnce(&mut Self)) {
            self.record(record::BGNSTR, &[0; 24]);
            self.text(record::STRNAME, name);
            body(self);
            self.record(record::ENDSTR, &[]);
        }

        pub(crate) fn polygon(&mut self, layer: i16, points: &[[i32; 2]]) {
            self.record(record::BOUNDARY, &[])
                .record(record::LAYER, &layer.to_be_bytes())
                .record(record::DATATYPE, &20i16.to_be_bytes())
                .xy(points)
                .record(record::ENDEL, &[]);
        }

        pub(crate) fn rect(&mut self, layer: i16, [x0, y0, x1, y1]: DbuRect) {
            self.polygon(layer, &[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]])
        }

        /// Like `rect`, on a layer that is given as `(number, datatype)`.
        pub(crate) fn rect_on(&mut self, layer: (u16, u16), [x0, y0, x1, y1]: DbuRect) {
            self.record(record::BOUNDARY, &[])
                .record(record::LAYER, &layer.0.to_be_bytes())
                .record(record::DATATYPE, &layer.1.to_be_bytes())
                .xy(&[[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]])
                .record(record::ENDEL, &[]);
        }

        fn path(&mut self, path_type: i16, width: i32, points: &[[i32; 2]]) {
            self.record(record::PATH, &[])
                .record(record::LAYER, &1i16.to_be_bytes())
                .record(record::DATATYPE, &0i16.to_be_bytes())
                .record(record::PATHTYPE, &path_type.to_be_bytes())
                .record(record::WIDTH, &width.to_be_bytes())
                .xy(points)
                .record(record::ENDEL, &[]);
        }

        /// `rotation` is 0, 90 or 45 degrees.
        pub(crate) fn sref(&mut self, name: &str, at: [i32; 2], mirrored: bool, rotation: u8) {
            let flags = if mirrored { 0x8000u16 } else { 0 };
            self.record(record::SREF, &[])
                .text(record::SNAME, name)
                .record(record::STRANS, &flags.to_be_bytes())
                .record(record::ANGLE, &[0x42, rotation, 0, 0, 0, 0, 0, 0])
                .xy(&[at])
                .record(record::ENDEL, &[]);
        }

        pub(crate) fn aref(&mut self, name: &str, count: [i16; 2], corners: [[i32; 2]; 3]) {
            let count: Vec<u8> = count.iter().flat_map(|v| v.to_be_bytes()).collect();
            self.record(record::AREF, &[])
                .text(record::SNAME, name)
                .record(record::COLROW, &count)
                .xy(&corners)
                .record(record::ENDEL, &[]);
        }

        pub(crate) fn finish(&mut self) -> &[u8] {
            self.record(record::ENDLIB, &[]);
            // Tapes were padded to full blocks.
            self.0.extend([0; 64]);
            &self.0
        }
    }

    fn shapes_of(build: impl FnOnce(&mut Writer)) -> Vec<DbuRect> {
        let mut w = Writer::new();
        w.cell("TOP", build);
        let mut lib = read(w.finish()).unwrap();
        lib.cells[0].shapes.drain().flat_map(|(_, r)| r).collect()
    }

    #[test]
    fn decodes_excess_64_numbers() {
        assert_eq!(real8([0x41, 0x10, 0, 0, 0, 0, 0, 0]), 1.0);
        assert_eq!(real8([0xC2, 0x5A, 0, 0, 0, 0, 0, 0]), -90.0);
        assert_eq!(real8([0; 8]), 0.0);
    }

    #[test]
    fn reads_cells_units_and_references() {
        let mut w = Writer::new();
        w.cell("TOP", |w| {
            w.sref("LEAF", [100, 200], true, 90);
            w.aref("LEAF", [4, 2], [[0, 0], [400, 0], [0, 100]]);
        });
        w.cell("LEAF", |w| {
            w.rect(68, [30, 40, 10, 20]);
        });
        let lib = read(w.finish()).unwrap();
        assert!((lib.um_per_dbu - 0.001).abs() < 1e-15);
        let names: Vec<_> = lib.cells.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["TOP", "LEAF"]);
        assert_eq!(lib.cells[1].shapes[&(68, 20)], [[10, 20, 30, 40]]);
        let [single, array] = &lib.cells[0].refs[..] else {
            panic!("two references expected");
        };
        assert_eq!((single.cell, single.origin), (1, [100, 200]));
        // (x, y) is mirrored to (x, -y), then rotated to (y, x).
        assert_eq!(single.matrix, [0.0, 1.0, 1.0, 0.0]);
        let expected = ArraySpec {
            cols: 4,
            rows: 2,
            col_step: [100.0, 0.0],
            row_step: [0.0, 50.0],
        };
        assert_eq!(array.array, Some(expected));
    }

    #[test]
    fn converts_paths() {
        let line = [[0, 0], [100, 0]];
        assert_eq!(shapes_of(|w| w.path(0, 20, &line)), [[0, -10, 100, 10]]);
        assert_eq!(shapes_of(|w| w.path(2, 20, &line)), [[-10, -10, 110, 10]]);
        let bend = [[0, 0], [100, 0], [100, 100]];
        let rects = shapes_of(|w| w.path(0, 20, &bend));
        assert_eq!(rects, [[0, -10, 110, 10], [90, 10, 110, 100]]);
    }

    #[test]
    fn rejects_damaged_files() {
        let error = |data: &[u8]| read(data).unwrap_err().to_string();
        assert!(error(b"PK\x03\x04 some other format").contains("not a GDSII"));
        assert!(error(b"").contains("not a GDSII"));
        let mut w = Writer::new();
        w.cell("TOP", |w| w.rect(1, [0, 0, 5, 5]));
        assert!(error(&w.0).contains("ends too early"));
        assert!(error(&w.0[..w.0.len() - 7]).contains("ends too early"));
        w.0.extend([0, 2, 0, 0]);
        assert!(error(&w.0).contains("record of length 2"));
    }
}
