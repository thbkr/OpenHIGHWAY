use super::*;
use crate::LayoutDocument;
use crate::geometry::{Affine, Point, area, decompose, to_bounds};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use input::MAGIC;
use openhighway_core::ViewportRequest;
use std::io::Write;

/// Builds OASIS files for tests.
#[derive(Default)]
pub(crate) struct Writer(pub(crate) Vec<u8>);

impl Writer {
    /// With 1000 database units per micrometer.
    pub(crate) fn new() -> Self {
        let mut w = Self(MAGIC.to_vec());
        w.unsigned(&[record::START]).string("1.0");
        w.unsigned(&[0, 1000, 0]).unsigned(&[0; 12]);
        w
    }

    fn unsigned(&mut self, values: &[u64]) -> &mut Self {
        for value in values {
            let mut rest = *value;
            while rest > 0x7F {
                self.0.push(rest as u8 | 0x80);
                rest >>= 7;
            }
            self.0.push(rest as u8);
        }
        self
    }

    fn signed(&mut self, values: &[i64]) -> &mut Self {
        for value in values {
            self.unsigned(&[value.unsigned_abs() << 1 | u64::from(*value < 0)]);
        }
        self
    }

    fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend(bytes);
        self
    }

    fn string(&mut self, text: &str) -> &mut Self {
        self.unsigned(&[text.len() as u64]).bytes(text.as_bytes())
    }

    pub(crate) fn cell(&mut self, name: &str) -> &mut Self {
        self.unsigned(&[record::CELL_NAME]).string(name)
    }

    /// The layer gets the datatype 20.
    pub(crate) fn rect(&mut self, layer: u64, [x0, y0, x1, y1]: DbuRect) -> &mut Self {
        let size = [x1 - x0, y1 - y0].map(|v| v as u64);
        self.unsigned(&[record::RECTANGLE]).bytes(&[0x7B]);
        self.unsigned(&[layer, 20]).unsigned(&size);
        self.signed(&[x0.into(), y0.into()])
    }

    /// `turned` has the angle in steps of 90 degrees, and whether it is mirrored before that.
    pub(crate) fn place(&mut self, name: &str, at: [i64; 2], turned: (u8, bool)) -> &mut Self {
        let info = 0xB0 | turned.0 << 1 | u8::from(turned.1);
        self.unsigned(&[record::PLACEMENT]).bytes(&[info]);
        self.string(name).signed(&at)
    }

    fn compressed(&mut self, contents: impl FnOnce(&mut Self)) -> &mut Self {
        let mut inner = Self::default();
        contents(&mut inner);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&inner.0).unwrap();
        let compressed = encoder.finish().unwrap();
        let lengths = [inner.0.len() as u64, compressed.len() as u64];
        self.unsigned(&[record::CBLOCK, 0]).unsigned(&lengths);
        self.bytes(&compressed)
    }

    /// END has a fixed length.
    pub(crate) fn finish(&mut self) -> &[u8] {
        self.unsigned(&[record::END]).unsigned(&[252]);
        self.bytes(&[0; 252]).unsigned(&[0]);
        &self.0
    }
}

fn library(build: impl FnOnce(&mut Writer)) -> Library {
    let mut w = Writer::new();
    build(&mut w);
    read(w.finish()).unwrap()
}

/// The error of a file.
fn problem(build: impl FnOnce(&mut Writer)) -> String {
    let mut w = Writer::new();
    build(&mut w);
    read(w.finish()).unwrap_err().to_string()
}

/// Rectangles of the first cell on the only layer that it has.
fn shapes_of(build: impl FnOnce(&mut Writer)) -> Vec<DbuRect> {
    let lib = library(|w| {
        w.cell("TOP");
        build(w);
    });
    assert_eq!(lib.cells[0].shapes.len(), 1);
    lib.cells[0].shapes.values().next().unwrap().clone()
}

/// What a polygon covers.
fn polygon(corners: &[[i32; 2]]) -> Vec<DbuRect> {
    let mut shapes = Vec::new();
    let corners: Vec<Point> = corners.iter().map(|c| c.map(f64::from)).collect();
    decompose(&[&corners], &mut shapes);
    shapes
}

#[test]
fn reads_numbers() {
    let number = |bytes: &[u8]| {
        let data = [MAGIC, bytes].concat();
        Input::open(&data[..]).unwrap().unsigned()
    };
    assert_eq!(number(&[0x7F]).unwrap(), 127);
    assert_eq!(number(&[0x80, 0x01]).unwrap(), 128);
    assert_eq!(number(&[0xFF, 0x7F]).unwrap(), 16_383);
    // Zeros at the end are allowed, but more than 64 bits are not.
    assert_eq!(
        number(&[&[0x81][..], &[0x80; 20], &[0]].concat()).unwrap(),
        1
    );
    let max = [&[0xFF; 9][..], &[0x01]].concat();
    assert_eq!(number(&max).unwrap(), u64::MAX);
    let error = number(&[&[0xFF; 9][..], &[0x02]].concat()).unwrap_err();
    assert!(error.to_string().contains("64 bits"), "{error}");
    assert!(number(&[0x80]).is_err());

    let real = |bytes: &[u8]| {
        let data = [MAGIC, bytes].concat();
        Input::open(&data[..]).unwrap().real().unwrap()
    };
    assert_eq!(real(&[0, 5]), 5.0);
    assert_eq!(real(&[1, 5]), -5.0);
    assert_eq!(real(&[2, 4]), 0.25);
    assert_eq!(real(&[3, 4]), -0.25);
    assert_eq!(real(&[4, 5, 2]), 2.5);
    assert_eq!(real(&[5, 5, 2]), -2.5);
    assert_eq!(real(&[&[6][..], &1.5f32.to_le_bytes()].concat()), 1.5);
    assert_eq!(real(&[&[7][..], &0.1f64.to_le_bytes()].concat()), 0.1);
}

#[test]
fn reads_rectangles_with_modal_values() {
    let shapes = shapes_of(|w| {
        w.rect(68, [10, 20, 110, 70]);
        // The same size and layer at another x.
        w.unsigned(&[record::RECTANGLE])
            .bytes(&[0x10])
            .signed(&[-500]);
        // A square relative to that.
        w.unsigned(&[record::XYRELATIVE, record::RECTANGLE]);
        w.bytes(&[0xD8]).unsigned(&[30]).signed(&[500, -20]);
        // Its height is the one of the square.
        w.unsigned(&[record::XYABSOLUTE, record::RECTANGLE]);
        w.bytes(&[0x50]).unsigned(&[7]).signed(&[1000]);
    });
    let expected = [
        [10, 20, 110, 70],
        [-500, 20, -400, 70],
        [0, 0, 30, 30],
        [1000, 0, 1007, 30],
    ];
    assert_eq!(shapes, expected);
}

#[test]
fn reads_polygons_with_all_kinds_of_points() {
    // An L with the corners (0, 0), (30, 0), (30, 10), (10, 10), (10, 20), (0, 20), moved by (100, 200).
    let corners = [[0, 0], [30, 0], [30, 10], [10, 10], [10, 20], [0, 20]];
    let expected = polygon(&corners.map(|[x, y]| [x + 100, y + 200]));
    let with_points = |points: &dyn Fn(&mut Writer)| {
        shapes_of(|w| {
            w.unsigned(&[record::POLYGON]).bytes(&[0x3B]);
            w.unsigned(&[1, 0]);
            points(w);
            w.signed(&[100, 200]);
        })
    };
    // Horizontal and vertical in turns. The last corner follows from the others.
    let horizontal_first = with_points(&|w| {
        w.unsigned(&[0, 4]).signed(&[30, 10, -20, 10]);
    });
    assert_eq!(horizontal_first, expected);
    // The same one the other way round.
    let vertical_first = with_points(&|w| {
        w.unsigned(&[1, 4]).signed(&[20, 10, -10, 20]);
    });
    assert_eq!(vertical_first, expected);
    let (e, n, west) = (0, 1, 2);
    let manhattan = with_points(&|w| {
        let steps = [(30, e), (10, n), (20, west), (10, n), (10, west)];
        w.unsigned(&[2, 5])
            .unsigned(&steps.map(|(length, direction)| length << 2 | direction));
    });
    assert_eq!(manhattan, expected);
    let octangular = with_points(&|w| {
        let steps = [(30, e), (10, n), (20, west), (10, n), (10, west)];
        w.unsigned(&[3, 5])
            .unsigned(&steps.map(|(length, direction)| length << 3 | direction));
    });
    assert_eq!(octangular, expected);
    // The first form has a direction, the second one two distances.
    let any = |w: &mut Writer, [x, y]: [i64; 2]| {
        let sign = u64::from(x < 0) << 1;
        w.unsigned(&[x.unsigned_abs() << 2 | sign | 1]).signed(&[y]);
    };
    let any_angle = with_points(&|w| {
        w.unsigned(&[4, 5]).unsigned(&[30 << 4 | e << 1]);
        for step in [[0, 10], [-20, 0], [0, 10], [-10, 0]] {
            any(w, step);
        }
    });
    assert_eq!(any_angle, expected);
    let changes = with_points(&|w| {
        w.unsigned(&[5, 5]);
        for change in [[30, 0], [-30, 10], [-20, -10], [20, 10], [-10, -10]] {
            any(w, change);
        }
    });
    assert_eq!(changes, expected);
}

#[test]
fn reads_paths_with_extensions() {
    let path = |scheme: u64, ends: &[i64]| {
        shapes_of(|w| {
            // Ten wide, 100 to the right.
            w.unsigned(&[record::PATH]).bytes(&[0xFB]);
            w.unsigned(&[1, 0, 5, scheme]).signed(ends);
            w.unsigned(&[0, 1]).signed(&[100]).signed(&[1000, 2000]);
        })
    };
    assert_eq!(path(0b0101, &[]), [[1000, 1995, 1100, 2005]]);
    assert_eq!(path(0b1010, &[]), [[995, 1995, 1105, 2005]]);
    assert_eq!(path(0b1101, &[7]), [[993, 1995, 1100, 2005]]);
    assert_eq!(path(0b1111, &[-3, 4]), [[1003, 1995, 1104, 2005]]);

    // The second one takes everything but its position from the first one.
    let bent = shapes_of(|w| {
        w.unsigned(&[record::PATH]).bytes(&[0xFB]);
        w.unsigned(&[1, 0, 5, 0b0101, 0, 2]).signed(&[100, 50]);
        w.signed(&[0, 0]);
        w.unsigned(&[record::PATH]).bytes(&[0x08]).signed(&[1000]);
    });
    let one = [[0, -5, 105, 5], [95, 5, 105, 50]];
    let both = one
        .into_iter()
        .chain(one.map(|[a, b, c, d]| [a, b + 1000, c, d + 1000]));
    assert_eq!(bent, both.collect::<Vec<_>>());
}

#[test]
fn reads_trapezoids() {
    let trapezoid = |kind: u64, info: u8, deltas: &[i64]| {
        shapes_of(|w| {
            w.unsigned(&[kind]).bytes(&[0x7B | info]);
            w.unsigned(&[1, 0, 100, 40]).signed(deltas);
            w.signed(&[0, 0]);
        })
    };
    let horizontal = trapezoid(record::TRAPEZOID, 0, &[10, -20]);
    assert_eq!(horizontal, polygon(&[[0, 0], [100, 0], [80, 40], [10, 40]]));
    let left = trapezoid(record::TRAPEZOID_A, 0, &[-10]);
    assert_eq!(left, polygon(&[[10, 0], [100, 0], [100, 40], [0, 40]]));
    let right = trapezoid(record::TRAPEZOID_B, 0, &[30]);
    assert_eq!(right, polygon(&[[0, 0], [70, 0], [100, 40], [0, 40]]));
    let vertical = trapezoid(record::TRAPEZOID, 0x80, &[10, -20]);
    assert_eq!(vertical, polygon(&[[0, 10], [100, 0], [100, 40], [0, 20]]));

    let compact = |kind: u64, info: u8, size: &[u64]| {
        shapes_of(|w| {
            w.unsigned(&[record::CTRAPEZOID]).bytes(&[0x9B | info]);
            w.unsigned(&[1, 0, kind]).unsigned(size).signed(&[0, 0]);
        })
    };
    let cut = compact(4, 0x60, &[100, 20]);
    assert_eq!(cut, polygon(&[[0, 0], [100, 0], [80, 20], [20, 20]]));
    let triangle = compact(16, 0x40, &[50]);
    assert_eq!(triangle, polygon(&[[0, 0], [50, 0], [0, 50]]));
    let flat = compact(20, 0x20, &[30]);
    assert_eq!(flat, polygon(&[[0, 0], [60, 0], [30, 30]]));
    assert_eq!(compact(24, 0x60, &[30, 40]), [[0, 0, 30, 40]]);
    assert_eq!(compact(25, 0x40, &[30]), [[0, 0, 30, 30]]);

    // KLayout and gdstk agree about the size of a rectangle that comes next.
    for (kind, has_size, size) in [(22, 0x40, [30, 60]), (20, 0x20, [60, 30])] {
        let shapes = shapes_of(|w| {
            w.unsigned(&[record::CTRAPEZOID]).bytes(&[0x9B | has_size]);
            w.unsigned(&[1, 0, kind, 30]).signed(&[0, 0]);
            w.unsigned(&[record::RECTANGLE]).bytes(&[0x18]);
            w.signed(&[1000, 0]);
        });
        let expected = [1000, 0, 1000 + size[0], size[1]];
        assert_eq!(shapes.last(), Some(&expected));
    }
}

#[test]
fn draws_circles_as_squares() {
    let circle = shapes_of(|w| {
        w.unsigned(&[record::CIRCLE]).bytes(&[0x3B]);
        w.unsigned(&[1, 0, 25]).signed(&[100, 200]);
    });
    assert_eq!(circle, [[75, 175, 125, 225]]);
}

#[test]
fn repeats_shapes() {
    let repeated = |repetition: &dyn Fn(&mut Writer)| -> Vec<[i32; 2]> {
        let shapes = shapes_of(|w| {
            w.unsigned(&[record::RECTANGLE]).bytes(&[0xDF]);
            w.unsigned(&[1, 0, 1]).signed(&[10, 20]);
            repetition(w);
        });
        shapes.iter().map(|s| [s[0] - 10, s[1] - 20]).collect()
    };
    // Counts are stored without the first two.
    let numbers = |numbers: &'static [u64]| {
        move |w: &mut Writer| {
            w.unsigned(numbers);
        }
    };
    let grid = [[0, 0], [5, 0], [10, 0], [0, 7], [5, 7], [10, 7]];
    assert_eq!(repeated(&numbers(&[1, 1, 0, 5, 7])), grid);
    assert_eq!(repeated(&numbers(&[2, 1, 5])), grid[..3]);
    assert_eq!(repeated(&numbers(&[3, 1, 7])), [[0, 0], [0, 7], [0, 14]]);
    let row = [[0, 0], [4, 0], [10, 0]];
    assert_eq!(repeated(&numbers(&[4, 1, 4, 6])), row);
    assert_eq!(repeated(&numbers(&[5, 1, 2, 2, 3])), row);
    let column = [[0, 0], [0, 4], [0, 10]];
    assert_eq!(repeated(&numbers(&[6, 1, 4, 6])), column);
    assert_eq!(repeated(&numbers(&[7, 1, 2, 2, 3])), column);
    // 3 to the north-east, and (-4, 1).
    let (diagonal, any) = (3 << 4 | 4 << 1, 4 << 2 | 1 << 1 | 1);
    let slanted = repeated(&|w| {
        w.unsigned(&[8, 0, 0, diagonal, any]).signed(&[1]);
    });
    assert_eq!(slanted, [[0, 0], [3, 3], [-4, 1], [-1, 4]]);
    let line = repeated(&|w| {
        w.unsigned(&[9, 1, any]).signed(&[1]);
    });
    assert_eq!(line, [[0, 0], [-4, 1], [-8, 2]]);
    let scattered = repeated(&|w| {
        w.unsigned(&[10, 1, diagonal, any]).signed(&[1]);
    });
    assert_eq!(scattered, [[0, 0], [3, 3], [-1, 4]]);
    let on_grid = repeated(&|w| {
        w.unsigned(&[11, 1, 10, diagonal, any]).signed(&[1]);
    });
    assert_eq!(on_grid, [[0, 0], [30, 30], [-10, 40]]);

    // Also the one of a text can be used again.
    let same = shapes_of(|w| {
        w.unsigned(&[record::TEXT]).bytes(&[0x5F]).string("label");
        w.unsigned(&[1, 0]).signed(&[0, 0]).unsigned(&[2, 1, 5]);
        w.unsigned(&[record::RECTANGLE]).bytes(&[0xDF]);
        w.unsigned(&[1, 0, 1]).signed(&[0, 0]).unsigned(&[0]);
    });
    assert_eq!(same, [[0, 0, 1, 1], [5, 0, 6, 1], [10, 0, 11, 1]]);
}

#[test]
fn keeps_grids_of_instances() {
    let lib = library(|w| {
        w.cell("LEAF").rect(1, [0, 0, 10, 10]);
        w.cell("TOP");
        let mut place = |repetition: &[u64]| {
            w.unsigned(&[record::PLACEMENT]).bytes(&[0xB8]);
            w.string("LEAF").signed(&[100, 200]).unsigned(repetition);
        };
        place(&[1, 98, 48, 20, 30]);
        // Not regular.
        place(&[4, 1, 40, 60]);
        // All at the same position.
        place(&[2, 1, 0]);
    });
    let refs = &lib.cells[1].refs;
    let array = ArraySpec {
        cols: 100,
        rows: 50,
        col_step: [20.0, 0.0],
        row_step: [0.0, 30.0],
    };
    assert_eq!(refs[0].array, Some(array));
    let others: Vec<_> = refs[1..].iter().map(|r| (r.origin[0], r.array)).collect();
    let expected = [100, 140, 200, 100, 100, 100].map(|x| (x, None));
    assert_eq!(others, expected);
}

#[test]
fn names_cells_after_their_use() {
    let lib = library(|w| {
        // By numbers whose names come at the end, in a compressed table.
        w.unsigned(&[record::CELL_NUMBER, 1]);
        w.unsigned(&[record::PLACEMENT]).bytes(&[0xF0, 0]);
        w.signed(&[100, 200]);
        // The same cell by its name.
        w.place("LEAF", [300, 400], (0, false));
        w.unsigned(&[record::CELL_NUMBER, 0]);
        w.rect(68, [0, 0, 10, 10]);
        w.compressed(|w| {
            w.unsigned(&[record::CELLNAME]).string("LEAF");
            w.unsigned(&[record::CELLNAME]).string("TOP");
            w.unsigned(&[record::LAYERNAME]).string("met1");
            w.unsigned(&[3, 68, 3, 20]);
            w.unsigned(&[record::LAYERNAME]).string("all");
            w.unsigned(&[0, 1, 5]);
        });
    });
    let mut cells: Vec<_> = lib.cells.iter().collect();
    cells.sort_by_key(|cell| &cell.name);
    let names: Vec<_> = cells.iter().map(|cell| cell.name.as_str()).collect();
    assert_eq!(names, ["LEAF", "TOP"]);
    assert_eq!(cells[0].shapes[&(68, 20)], [[0, 0, 10, 10]]);
    let refs = cells[1].refs.iter();
    let refs: Vec<_> = refs
        .map(|r| (lib.cells[r.cell as usize].name.as_str(), r.origin))
        .collect();
    assert_eq!(refs, [("LEAF", [100, 200]), ("LEAF", [300, 400])]);
    let layers = BTreeMap::from([((68, 20), "met1".to_string())]);
    assert_eq!(lib.layer_names, layers);

    // Numbers of their own, in any order.
    let lib = library(|w| {
        w.unsigned(&[record::CELLNAME_NUMBERED]).string("B");
        w.unsigned(&[7, record::CELLNAME_NUMBERED]).string("A");
        w.unsigned(&[300, record::CELL_NUMBER, 300]);
        w.unsigned(&[record::CELL_NUMBER, 7]);
    });
    let names: Vec<_> = lib.cells.iter().map(|cell| cell.name.as_str()).collect();
    assert_eq!(names, ["A", "B"]);
}

#[test]
fn skips_what_is_not_drawn() {
    let shapes = shapes_of(|w| {
        // A name and three values: a number, a text and a reference.
        w.unsigned(&[record::PROPERTY]).bytes(&[0x34]).string("P");
        w.unsigned(&[4, 1, 3, 10]).string("text").unsigned(&[13, 9]);
        // More than 14 values, of a property with a number.
        w.unsigned(&[record::PROPERTY]).bytes(&[0xF6]);
        w.unsigned(&[5, 15]).unsigned(&[8, 1].repeat(15));
        w.unsigned(&[record::PROPERTY_REPEATED, record::PAD]);
        w.unsigned(&[record::XNAME, 1]).string("x");
        w.unsigned(&[record::XNAME_NUMBERED, 1]).string("x");
        w.unsigned(&[3, record::XELEMENT, 1]).string("x");
        w.unsigned(&[record::XGEOMETRY]).bytes(&[0x1B]);
        w.unsigned(&[1, 9, 9]).string("x").signed(&[5, 5]);
        w.unsigned(&[record::PROPNAME]).string("P");
        w.unsigned(&[record::PROPSTRING]).string("S");
        w.unsigned(&[record::TEXTSTRING]).string("T");
        w.unsigned(&[record::LAYERNAME_TEXT]).string("L");
        w.unsigned(&[4, 1, 2, 2, 5]);
        w.rect(1, [0, 0, 5, 5]);
    });
    assert_eq!(shapes, [[0, 0, 5, 5]]);
}

/// The offsets of the tables may be in either of them, and a checksum may follow.
#[test]
fn reads_every_kind_of_end() {
    for has_offsets in [false, true] {
        for (validation, signature) in [(0, &[][..]), (1, &[1, 2, 3, 4]), (2, &[5, 6, 7, 8])] {
            let mut w = Writer(MAGIC.to_vec());
            w.unsigned(&[record::START]).string("1.0");
            w.unsigned(&[0, 1000, u64::from(has_offsets)]);
            if !has_offsets {
                w.unsigned(&[0; 12]);
            }
            w.cell("TOP").rect(1, [0, 0, 5, 5]);
            w.unsigned(&[record::END]);
            if has_offsets {
                w.unsigned(&[0; 12]);
            }
            w.string("padding").unsigned(&[validation]).bytes(signature);
            let what = format!("{has_offsets} {validation}");
            assert_eq!(read(&w.0[..]).unwrap().cells.len(), 1, "{what}");
            let error = read(&w.0[..w.0.len() - 1]).unwrap_err().to_string();
            assert!(error.contains("truncated"), "{what}: {error}");
        }
    }
}

#[test]
fn refuses_damaged_files() {
    let error = read(&b"not a layout"[..]).unwrap_err().to_string();
    assert!(error.contains("not an OASIS file"), "{error}");

    let mut w = Writer::new();
    w.cell("TOP").rect(1, [0, 0, 5, 5]);
    let complete = w.0.len();
    let data = w.finish().to_vec();
    for length in 0..=complete {
        assert!(read(&data[..length]).is_err(), "{length}");
    }

    // Also if only a part of the last record is there.
    for length in complete + 1..data.len() {
        let error = read(&data[..length]).unwrap_err().to_string();
        assert!(error.contains("truncated"), "{length}: {error}");
        assert!(error.contains("END record"), "{length}: {error}");
    }
    assert!(read(&data[..]).is_ok());

    // The most that fits into a number.
    let huge = u64::MAX >> 1;
    let far = i64::from(i32::MAX);
    type Build = fn(&mut Writer, u64, i64);
    let cases: [(Build, &str); 13] = [
        (|w, _, _| _ = w.unsigned(&[99]), "unknown record 99"),
        (|w, _, _| _ = w.rect(1, [0; 4]), "outside of the cells"),
        (
            |w, _, _| _ = w.cell("A").unsigned(&[record::RECTANGLE, 0x60, 1, 1]),
            "no layer",
        ),
        (
            |w, _, _| _ = w.cell("A").unsigned(&[record::PLACEMENT, 0]),
            "no cell to place",
        ),
        (
            |w, _, _| _ = w.cell("A").rect(70_000, [0; 4]),
            "70000 is above 65535",
        ),
        (
            |w, _, far| {
                w.cell("A").unsigned(&[record::RECTANGLE, 0x7B, 1, 1, 9, 9]);
                w.signed(&[far, 0]);
            },
            "more than 32 bits",
        ),
        (
            |w, huge, _| {
                w.cell("A");
                w.unsigned(&[record::RECTANGLE, 0x63, 1, 1, huge, 1]);
            },
            "coordinate is too large",
        ),
        // A small file that would fill the memory.
        (
            |w, _, _| {
                w.cell("A").unsigned(&[record::RECTANGLE, 0x67, 1, 1, 1, 1]);
                w.unsigned(&[1, 100_000, 100_000, 1, 1]);
            },
            "more than 100 million shapes",
        ),
        (
            |w, huge, _| {
                w.cell("A").unsigned(&[record::RECTANGLE, 0x67, 1, 1, 1, 1]);
                w.unsigned(&[1, huge, 1, 1, 1]);
            },
            "too many elements",
        ),
        (
            |w, huge, _| _ = w.unsigned(&[record::CELL_NAME, huge]),
            "ends too early",
        ),
        (
            |w, _, _| _ = w.unsigned(&[record::CBLOCK, 0, 100, 3, 1, 2, 3]),
            "block is damaged",
        ),
        (
            |w, _, _| _ = w.unsigned(&[record::CBLOCK, 1, 1, 1, 0]),
            "unknown kind of compression 1",
        ),
        (
            |w, _, _| {
                w.compressed(|w| {
                    w.compressed(|w| _ = w.cell("A"));
                    w.cell("B");
                });
            },
            "inside another one",
        ),
    ];
    for (build, expected) in cases {
        let error = problem(|w| build(w, huge, far));
        assert!(error.contains(expected), "{error}, not {expected}");
    }
}

/// A chip in the way that tools write them: compressed cells, numbers for names, and the names at the end.
fn chip() -> Vec<u8> {
    let mut w = Writer::new();
    w.compressed(|w| {
        // LEAF, 1 um x 2 um: a rectangle, a triangle, a wire and a trapezoid.
        w.unsigned(&[record::CELL_NUMBER, 0]);
        w.rect(68, [0, 0, 1000, 2000]);
        w.unsigned(&[record::POLYGON]).bytes(&[0x3B]);
        w.unsigned(&[69, 20, 4, 2]);
        w.unsigned(&[400 << 4, 200 << 2 | 2 | 1]).signed(&[400]);
        w.signed(&[100, 100]);
        w.unsigned(&[record::PATH]).bytes(&[0xFB]);
        w.unsigned(&[70, 20, 50, 0b0101, 1, 1]).signed(&[1000]);
        w.signed(&[500, 500]);
        w.unsigned(&[record::TRAPEZOID_A]).bytes(&[0x7B]);
        w.unsigned(&[71, 20, 600, 200]).signed(&[100]);
        w.signed(&[100, 1700]);
    });
    w.compressed(|w| {
        w.unsigned(&[record::CELL_NUMBER, 1]);
        // 30 x 20 of them, on a grid of 2 um x 3 um.
        w.unsigned(&[record::PLACEMENT]).bytes(&[0xF8, 0]);
        w.signed(&[0, 0]).unsigned(&[1, 28, 18, 2000, 3000]);
        // Turned by 90 degrees after it was mirrored: 2 um x 1 um.
        w.unsigned(&[record::PLACEMENT]).bytes(&[0xF3, 0]);
        w.signed(&[70_000, 10_000]);
        // Twice as large, turned by 180 degrees.
        w.unsigned(&[record::PLACEMENT_SCALED]).bytes(&[0xF6, 0]);
        w.unsigned(&[0, 2, 0, 180]).signed(&[90_000, 60_000]);
    });
    w.compressed(|w| {
        w.unsigned(&[record::CELLNAME]).string("LEAF");
        w.unsigned(&[record::CELLNAME]).string("TOP");
    });
    w.finish().to_vec()
}

#[test]
fn opens_documents_without_flattening() {
    let document = LayoutDocument::from_oas("chip.oas", &chip()).unwrap();
    assert_eq!(document.top_cell, "TOP");
    assert_eq!(document.bounds_um, [0.0, 0.0, 90.0, 60.0]);
    let info = document.info();
    assert_eq!(info.format.as_deref(), Some("oasis"));
    assert_eq!((info.cell_count, info.instance_count), (Some(2), Some(602)));
    let layers = info.layers.iter().map(|l| (l.gds_layer, l.gds_datatype));
    let mut layers: Vec<_> = layers.collect();
    layers.sort();
    assert_eq!(layers, [(68, 20), (69, 20), (70, 20), (71, 20)]);

    let view = |world_bounds_um: [f64; 4], layer: (u16, u16)| {
        let request = ViewportRequest {
            document_id: "chip.oas".into(),
            world_bounds_um,
            width_px: 800,
            height_px: 600,
            visible_layers: vec![layer],
            show_overlays: false,
        };
        document.extract_scene(&request).unwrap()
    };
    let bounds = |scene: &crate::ViewportScene| {
        let [x, y] = scene.geometry.origin_um;
        let rects = scene.geometry.rects.iter();
        let mut bounds: Vec<_> = rects
            .map(|r| {
                let at = r.bounds.map(f64::from);
                [at[0] + x, at[1] + y, at[2] + x, at[3] + y].map(|v| (v * 1000.0).round() as i32)
            })
            .collect();
        bounds.sort();
        bounds
    };
    // Close to one element of the array, the turned one and the large one.
    let array = view([4.1, 3.1, 4.9, 3.7], (68, 20));
    assert!(bounds(&array).contains(&[4000, 3000, 5000, 5000]));
    assert!(array.geometry.rects.len() < 10);
    let turned = view([70.0, 10.0, 72.0, 11.5], (68, 20));
    assert_eq!(bounds(&turned), [[70_000, 10_000, 72_000, 11_000]]);
    let wire = view([70.0, 10.0, 72.0, 11.5], (70, 20));
    assert_eq!(bounds(&wire), [[70_500, 10_450, 71_500, 10_550]]);
    let large = view([87.0, 55.0, 91.0, 61.0], (68, 20));
    assert_eq!(bounds(&large), [[88_000, 56_000, 90_000, 60_000]]);
    // The whole chip.
    let all = view([-5.0, -5.0, 95.0, 70.0], (68, 20));
    assert_eq!(bounds(&all).len(), 602);
}

#[test]
fn layers_are_called_as_in_gdsii() {
    let named = |layers: [(u16, &str); 4]| {
        let mut w = Writer::new();
        w.unsigned(&[record::CELL_NUMBER, 0]);
        for (layer, _) in layers {
            w.rect(layer.into(), [0, 0, 1000, 1000]);
        }
        w.unsigned(&[record::CELLNAME]).string("TOP");
        for (layer, name) in layers {
            w.unsigned(&[record::LAYERNAME]).string(name);
            w.unsigned(&[3, layer.into(), 3, 20]);
        }
        let document = LayoutDocument::from_oas("chip.oas", &w.finish()).unwrap();
        let layers = document.info().layers.into_iter();
        let mut names: Vec<_> = layers.map(|l| (l.gds_layer, l.name)).collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|(_, name)| name)
            .collect::<Vec<_>>()
    };
    // KLayout adds the purpose to the names of sky130. Only the PDK does not know the last one.
    let sky130 = [
        (68, "met1.drawing"),
        (69, "met2.drawing"),
        (70, "met3.drawing"),
        (250, "own"),
    ];
    assert_eq!(named(sky130), ["met1", "met2", "met3", "own"]);
    let unknown = [(201, "a"), (202, "b"), (203, "c"), (204, "d")];
    assert_eq!(named(unknown), ["a", "b", "c", "d"]);
}

/// Compares files that other tools have written in both formats. `OPENHIGHWAY_OASIS_DIR` has pairs of them:
/// `NAME.oas` and `NAME.gds`.
#[test]
#[ignore = "needs layouts of other tools"]
fn reads_the_same_as_from_gdsii() {
    let dir = std::env::var("OPENHIGHWAY_OASIS_DIR").unwrap();
    let mut compared = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "oas") {
            continue;
        }
        let open = |path: &std::path::Path| std::fs::read(path).unwrap();
        let oasis = read(&open(&path)[..]).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let gds = crate::gds::read(&open(&path.with_extension("gds"))[..]).unwrap();
        let ratio = gds.um_per_dbu / oasis.um_per_dbu;
        assert!((ratio - 1.0).abs() < 1e-9, "{}", path.display());
        let (oasis, gds) = (contents(&oasis), contents(&gds));
        assert_eq!(oasis.len(), gds.len(), "{}", path.display());
        for (name, (shapes, placed)) in &gds {
            let other = &oasis[name];
            assert_eq!(&other.1, placed, "{name} in {}", path.display());
            let keys = |shapes: &BTreeMap<_, _>| shapes.keys().copied().collect::<Vec<_>>();
            assert_eq!(keys(&other.0), keys(shapes), "{name} in {}", path.display());
            for (key, rects) in shapes {
                // Slanted edges are drawn as stairs, whose steps depend on where the first copy of a shape is.
                let area =
                    |rects: &[DbuRect]| rects.iter().map(|r| area(&to_bounds(r))).sum::<f64>();
                let both = covered([&other.0[key][..], rects].concat().iter());
                let differs = 2.0 * area(&both) - area(&other.0[key]) - area(rects);
                let limit = area(&both) / 100.0 + 10.0;
                assert!(
                    differs <= limit,
                    "{differs} of {key:?} in {name} in {}",
                    path.display()
                );
            }
        }
        compared += 1;
    }
    assert!(compared > 0);
}

/// The same area, without overlaps.
fn covered<'a>(rects: impl Iterator<Item = &'a DbuRect>) -> Vec<DbuRect> {
    let corners = rects.map(|r| Affine::IDENTITY.corners(&to_bounds(r)));
    let corners: Vec<[Point; 4]> = corners.collect();
    let contours: Vec<&[Point]> = corners.iter().map(|c| &c[..]).collect();
    let mut rects = Vec::new();
    decompose(&contours, &mut rects);
    rects
}

/// By cell, what each layer covers and where the other cells are: their names, origins and matrices.
type Contents = (BTreeMap<(u16, u16), Vec<DbuRect>>, Vec<(String, [i64; 6])>);

fn contents(lib: &Library) -> BTreeMap<String, Contents> {
    let mut cells = BTreeMap::new();
    for cell in &lib.cells {
        let shapes = cell.shapes.iter().filter(|(_, rects)| !rects.is_empty());
        let shapes = shapes
            .map(|(key, rects)| (*key, covered(rects.iter())))
            .collect();
        let mut placed = Vec::new();
        for r in &cell.refs {
            let name = &lib.cells[r.cell as usize].name;
            let a = r.array.unwrap_or(ArraySpec {
                cols: 1,
                rows: 1,
                col_step: [0.0; 2],
                row_step: [0.0; 2],
            });
            let [m0, m1, m2, m3] = r.matrix.map(|v| (v * 1e6).round() as i64);
            for (col, row) in (0..a.cols).flat_map(|c| (0..a.rows).map(move |r| (c, r))) {
                let [x, y] = [0, 1].map(|i| {
                    let shift = f64::from(col) * a.col_step[i] + f64::from(row) * a.row_step[i];
                    i64::from(r.origin[i]) + shift.round() as i64
                });
                placed.push((name.clone(), [x, y, m0, m1, m2, m3]));
            }
        }
        placed.sort();
        cells.insert(cell.name.clone(), (shapes, placed));
    }
    cells
}
