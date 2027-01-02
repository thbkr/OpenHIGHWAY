//! Edits GDSII files in place, without a loss of anything that the reader does not know.

use openhighway_core::{CoreError, Result};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;

use crate::gds::{Records, record};

/// How the layout of a macro is made ready for digital flows.
#[derive(Debug, Clone)]
pub struct MacroGdsEdit<'a> {
    pub cell: &'a str,
    /// Where the cell gets its content, so that its origin is at another place. Other cells stay as
    /// they are.
    pub move_um: [f64; 2],
    /// Layer and datatype for the outline of placement and routing. None for no outline.
    pub outline_layer: Option<[u16; 2]>,
    /// The outline from the origin on. It is drawn unless the cell already has something on that layer.
    pub size_um: [f64; 2],
    /// Without them, files that are made of the same layout are the same.
    pub keep_dates: bool,
}

/// Layers and datatypes of all shapes in a GDSII file. Labels do not count.
pub fn gds_layers(gds: &[u8]) -> Result<BTreeSet<[u16; 2]>> {
    let mut records = Records::open(gds)?;
    let mut layers = BTreeSet::new();
    let mut layer = 0;
    loop {
        match records.next()? {
            record::LAYER => layer = records.u16()?,
            record::DATATYPE | record::BOXTYPE => {
                layers.insert([layer, records.u16()?]);
            }
            record::ENDLIB => return Ok(layers),
            _ => {}
        }
    }
}

/// Edits a cell of a GDSII file.
pub fn edit_macro_gds(mut gds: Vec<u8>, edit: &MacroGdsEdit) -> Result<Vec<u8>> {
    let cell = edit.cell;
    let mut edits: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut records = Records::open(&gds[..])?;
    let mut um_per_dbu = None;
    let mut is_inside = false;
    // The last layer and datatype in the cell.
    let mut layer = [0, 0];
    let mut has_outline = false;
    let mut end_of_cell = None;
    loop {
        let kind = records.next()?;
        let start = records.offset as usize + 4;
        let to_dbu = |um: [f64; 2]| -> Result<[f64; 2]> {
            let um_per_dbu: f64 = um_per_dbu.ok_or_else(|| records.error("missing units"))?;
            Ok(um.map(|um| (um / um_per_dbu).round()))
        };
        match kind {
            record::BGNLIB | record::BGNSTR if !edit.keep_dates => {
                edits.push((start, vec![0; records.data.len()]));
            }
            record::UNITS => {
                let value = records.f64(1)? * 1e6;
                if !(value.is_finite() && value > 0.0) {
                    return Err(records.error("invalid units"));
                }
                um_per_dbu = Some(value);
            }
            record::STRNAME => is_inside = records.string() == cell,
            record::ENDSTR => {
                if is_inside {
                    let [width, height] = to_dbu(edit.size_um)?;
                    end_of_cell = Some((start - 4, width as i32, height as i32));
                }
                is_inside = false;
            }
            record::LAYER if is_inside => layer[0] = records.u16()?,
            record::DATATYPE | record::BOXTYPE if is_inside => {
                layer[1] = records.u16()?;
                has_outline |= Some(layer) == edit.outline_layer;
            }
            // Of shapes, labels and references. The corners of an array move as well.
            record::XY if is_inside => {
                let by = to_dbu(edit.move_um)?;
                if by == [0.0; 2] {
                    continue;
                }
                let mut moved = Vec::with_capacity(records.data.len());
                for (i, value) in records.i32s().enumerate() {
                    let value = f64::from(value) + by[i % 2];
                    if value < f64::from(i32::MIN) || value > f64::from(i32::MAX) {
                        return Err(records.error("the cell cannot be moved that far"));
                    }
                    moved.extend((value as i32).to_be_bytes());
                }
                edits.push((start, moved));
            }
            record::ENDLIB => break,
            _ => {}
        }
    }
    let Some((end, width, height)) = end_of_cell else {
        return Err(CoreError::Config(format!(
            "the GDSII file has no cell '{cell}'"
        )));
    };
    for (start, bytes) in edits {
        gds[start..start + bytes.len()].copy_from_slice(&bytes);
    }
    if let Some(layer) = edit.outline_layer.filter(|_| !has_outline) {
        gds.splice(end..end, rectangle(layer, width, height));
    }
    Ok(gds)
}

/// Gives a cell of a GDSII file another name.
pub fn rename_cell(gds: Vec<u8>, cell: &str, name: &str) -> Result<Vec<u8>> {
    if cell == name {
        return Ok(gds);
    }
    let mut renamed = Vec::with_capacity(gds.len() + name.len());
    let mut copied = 0;
    let mut has_cell = false;
    let mut records = Records::open(&gds[..])?;
    loop {
        let kind = records.next()?;
        match kind {
            record::STRNAME | record::SNAME => {}
            record::ENDLIB => break,
            _ => continue,
        }
        let found = records.string();
        if kind == record::STRNAME && found == name {
            return Err(CoreError::Config(format!(
                "the GDSII file already has another cell '{name}'"
            )));
        }
        if found != cell {
            continue;
        }
        has_cell |= kind == record::STRNAME;
        let start = records.offset as usize;
        renamed.extend_from_slice(&gds[copied..start]);
        let mut bytes = name.as_bytes().to_vec();
        bytes.resize(name.len().next_multiple_of(2), 0);
        renamed.extend((bytes.len() as u16 + 4).to_be_bytes());
        // The kind of the record and of its data.
        renamed.extend_from_slice(&gds[start + 2..start + 4]);
        renamed.extend(bytes);
        copied = start + 4 + records.data.len();
    }
    if !has_cell {
        return Err(CoreError::Config(format!(
            "the GDSII file has no cell '{cell}'"
        )));
    }
    renamed.extend_from_slice(&gds[copied..]);
    Ok(renamed)
}

/// A layout without its empty cells.
#[derive(Debug, PartialEq)]
pub struct WithoutEmptyCells {
    pub gds: Vec<u8>,
    /// Names of the cells that are gone.
    pub removed: Vec<String>,
    /// Names of cells that others refer to, but that are not in the file.
    pub missing: Vec<String>,
}

/// Removes all cells with nothing in them, and references to them. KLayout takes them for cells that a
/// library still has to provide, so flows that merge the layouts of macros fail. The cell `top` stays.
pub fn remove_empty_cells(gds: Vec<u8>, top: &str) -> Result<WithoutEmptyCells> {
    struct Cell {
        bytes: Range<usize>,
        name: String,
        has_shapes: bool,
        /// Names of cells, and the bytes of the references to them.
        references: Vec<(String, Range<usize>)>,
    }
    let mut cells: Vec<Cell> = Vec::new();
    let mut records = Records::open(&gds[..])?;
    // The reference that is being read.
    let mut reference: Option<(String, usize)> = None;
    loop {
        let kind = records.next()?;
        let start = records.offset as usize;
        let end = start + 4 + records.data.len();
        if kind == record::ENDLIB {
            break;
        }
        if kind == record::BGNSTR {
            cells.push(Cell {
                bytes: start..end,
                name: String::new(),
                has_shapes: false,
                references: vec![],
            });
        }
        let Some(cell) = cells.last_mut() else {
            continue;
        };
        match kind {
            record::STRNAME => cell.name = records.string(),
            record::ENDSTR => cell.bytes.end = end,
            record::SREF | record::AREF => reference = Some((String::new(), start)),
            record::SNAME => {
                if let Some((name, _)) = &mut reference {
                    *name = records.string();
                }
            }
            record::ENDEL => match reference.take() {
                Some((name, start)) => cell.references.push((name, start..end)),
                None => cell.has_shapes = true,
            },
            _ => {}
        }
    }

    // A cell that only refers to empty ones is empty as well.
    let mut empty: BTreeSet<&str> = BTreeSet::new();
    loop {
        let found = cells.iter().filter(|cell| {
            let mut references = cell.references.iter();
            let is_empty =
                !cell.has_shapes && references.all(|(name, _)| empty.contains(name.as_str()));
            is_empty && cell.name != top && !empty.contains(cell.name.as_str())
        });
        let found: Vec<&str> = found.map(|cell| cell.name.as_str()).collect();
        if found.is_empty() {
            break;
        }
        empty.extend(found);
    }

    let mut kept = Vec::with_capacity(gds.len());
    let mut copied = 0;
    let mut leave_out = |range: &Range<usize>| {
        kept.extend_from_slice(&gds[copied..range.start]);
        copied = range.end;
    };
    for cell in &cells {
        if empty.contains(cell.name.as_str()) {
            leave_out(&cell.bytes);
            continue;
        }
        let references = cell.references.iter();
        let gone = references.filter(|(name, _)| empty.contains(name.as_str()));
        gone.for_each(|(_, range)| leave_out(range));
    }
    kept.extend_from_slice(&gds[copied..]);
    let defined: HashSet<&str> = cells.iter().map(|cell| cell.name.as_str()).collect();
    let references = cells.iter().flat_map(|cell| &cell.references);
    let missing = references.filter(|(name, _)| !defined.contains(name.as_str()));
    let missing: BTreeSet<&String> = missing.map(|(name, _)| name).collect();
    Ok(WithoutEmptyCells {
        removed: empty.iter().map(|name| name.to_string()).collect(),
        missing: missing.into_iter().cloned().collect(),
        gds: kept,
    })
}

/// The records of a rectangle from the origin on.
fn rectangle([layer, datatype]: [u16; 2], width: i32, height: i32) -> Vec<u8> {
    let corners = [0, 0, width, 0, width, height, 0, height, 0, 0];
    // The second byte is the type of the data: none, or integers with two or four bytes.
    let records = [
        ([record::BOUNDARY, 0], vec![]),
        ([record::LAYER, 2], layer.to_be_bytes().to_vec()),
        ([record::DATATYPE, 2], datatype.to_be_bytes().to_vec()),
        (
            [record::XY, 3],
            corners.into_iter().flat_map(i32::to_be_bytes).collect(),
        ),
        ([record::ENDEL, 0], vec![]),
    ];
    let mut bytes = Vec::new();
    for (kind, data) in records {
        bytes.extend((data.len() as u16 + 4).to_be_bytes());
        bytes.extend(kind);
        bytes.extend(data);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gds::read;
    use crate::gds::tests::Writer;

    fn library() -> Vec<u8> {
        let mut writer = Writer::new();
        writer.cell("LEAF", |w| w.rect(1, [0, 0, 10, 10]));
        writer.cell("TOP", |w| {
            w.rect(2, [-500, -20, 100, 30]);
            w.sref("LEAF", [100, 200], true, 90);
            w.aref("LEAF", [4, 2], [[0, 0], [400, 0], [0, 100]]);
        });
        writer.finish().to_vec()
    }

    /// Changes nothing in the library above, which has shapes on the layer for the outline.
    const NOTHING: MacroGdsEdit = MacroGdsEdit {
        cell: "TOP",
        move_um: [0.0; 2],
        outline_layer: Some([2, 20]),
        size_um: [0.6, 0.05],
        keep_dates: true,
    };

    #[test]
    fn moves_one_cell_with_its_references() {
        let gds = library();
        assert_eq!(edit_macro_gds(gds.clone(), &NOTHING).unwrap(), gds);
        let edit = MacroGdsEdit {
            move_um: [0.5, 0.02],
            ..NOTHING
        };
        let moved = edit_macro_gds(gds.clone(), &edit).unwrap();
        assert_eq!(moved.len(), gds.len());
        let library = read(&moved[..]).unwrap();
        let [leaf, top] = &library.cells[..] else {
            panic!("two cells expected");
        };
        assert_eq!(leaf.shapes[&(1, 20)], [[0, 0, 10, 10]]);
        assert_eq!(top.shapes[&(2, 20)], [[0, 0, 600, 50]]);
        assert_eq!(top.refs[0].origin, [600, 220]);
        assert_eq!(top.refs[1].origin, [500, 20]);
        // The distance of its cells is the same.
        let array = top.refs[1].array.unwrap();
        assert_eq!(
            (array.col_step, array.row_step),
            ([100.0, 0.0], [0.0, 50.0])
        );
    }

    #[test]
    fn draws_the_outline_if_there_is_none() {
        // The leaf has something on layer 1, but that is another cell.
        for (outline_layer, cell) in [([235, 4], "TOP"), ([1, 20], "TOP"), ([0, 0], "LEAF")] {
            let edit = MacroGdsEdit {
                cell,
                move_um: [0.5, 0.02],
                outline_layer: Some(outline_layer),
                ..NOTHING
            };
            let outlined = edit_macro_gds(library(), &edit).unwrap();
            let library = read(&outlined[..]).unwrap();
            let [layer, datatype] = outline_layer;
            for found in &library.cells {
                let outline = found.shapes.get(&(layer, datatype));
                match found.name == cell {
                    true => assert_eq!(outline.unwrap(), &[[0, 0, 600, 50]]),
                    false => assert!(outline.is_none_or(|o| o == &[[0, 0, 10, 10]])),
                }
            }
            let edit = MacroGdsEdit {
                move_um: [0.0; 2],
                ..edit
            };
            assert_eq!(edit_macro_gds(outlined.clone(), &edit).unwrap(), outlined);
        }
        let edit = MacroGdsEdit {
            outline_layer: None,
            ..NOTHING
        };
        assert_eq!(edit_macro_gds(library(), &edit).unwrap(), library());
    }

    #[test]
    fn cells_get_other_names() {
        for name in ["a", "LEAVES", "a_long_name"] {
            let renamed = rename_cell(library(), "LEAF", name).unwrap();
            let library = read(&renamed[..]).unwrap();
            let [leaf, top] = &library.cells[..] else {
                panic!("two cells expected");
            };
            assert_eq!((&leaf.name[..], &top.name[..]), (name, "TOP"));
            assert_eq!(leaf.shapes[&(1, 20)], [[0, 0, 10, 10]]);
            assert_eq!(top.refs.len(), 2);
            assert_eq!(rename_cell(renamed, name, "LEAF").unwrap(), self::library());
        }
        assert_eq!(rename_cell(library(), "TOP", "TOP").unwrap(), library());
        let error = |cell, name| rename_cell(library(), cell, name).unwrap_err().to_string();
        assert!(error("TOP", "LEAF").contains("already has another cell 'LEAF'"));
        assert!(error("OTHER", "NEW").contains("no cell 'OTHER'"));
    }

    #[test]
    fn removes_dates() {
        let mut gds = library();
        // Of the first cell, after its header.
        let start = gds.windows(4).position(|w| w == [0, 28, 5, 0]).unwrap() + 4;
        gds[start..start + 24].fill(7);
        assert_eq!(edit_macro_gds(gds.clone(), &NOTHING).unwrap(), gds);
        let edit = MacroGdsEdit {
            keep_dates: false,
            ..NOTHING
        };
        assert_eq!(edit_macro_gds(gds, &edit).unwrap(), library());
    }

    #[test]
    fn empty_cells_are_removed_with_their_references() {
        let mut writer = Writer::new();
        writer.cell("nfet$4", |_| {});
        writer.cell("LEAF", |w| w.rect(1, [0, 0, 10, 10]));
        // Only has something empty.
        writer.cell("vias", |w| w.sref("nfet$4", [0, 0], false, 0));
        writer.cell("TOP", |w| {
            w.sref("vias", [5, 5], false, 90);
            w.rect(2, [0, 0, 100, 30]);
            w.aref("nfet$4", [4, 2], [[0, 0], [400, 0], [0, 100]]);
            w.sref("LEAF", [100, 200], true, 90);
            w.sref("nfet$4", [0, 0], false, 0);
        });
        let left = remove_empty_cells(writer.finish().to_vec(), "TOP").unwrap();
        assert_eq!(left.removed, ["nfet$4", "vias"]);
        assert!(left.missing.is_empty());
        let mut writer = Writer::new();
        writer.cell("LEAF", |w| w.rect(1, [0, 0, 10, 10]));
        writer.cell("TOP", |w| {
            w.rect(2, [0, 0, 100, 30]);
            w.sref("LEAF", [100, 200], true, 90);
        });
        assert_eq!(left.gds, writer.finish());

        // Nothing to do, and a cell that is not there.
        let gds = library();
        let left = remove_empty_cells(gds.clone(), "TOP").unwrap();
        assert_eq!((left.gds, left.removed), (gds, vec![]));
        let mut writer = Writer::new();
        writer.cell("TOP", |w| w.sref("OTHER", [0, 0], false, 0));
        let gds = writer.finish().to_vec();
        let left = remove_empty_cells(gds.clone(), "TOP").unwrap();
        assert_eq!((left.gds, left.missing), (gds, vec!["OTHER".to_string()]));
        // The macro itself stays.
        let mut writer = Writer::new();
        writer.cell("TOP", |_| {});
        let gds = writer.finish().to_vec();
        assert_eq!(remove_empty_cells(gds.clone(), "TOP").unwrap().gds, gds);
    }

    #[test]
    fn refuses_what_it_cannot_edit() {
        let error = |gds: Vec<u8>, cell: &str, move_um| {
            let edit = MacroGdsEdit {
                cell,
                move_um,
                ..NOTHING
            };
            edit_macro_gds(gds, &edit).unwrap_err().to_string()
        };
        assert!(error(library(), "OTHER", [0.0; 2]).contains("no cell 'OTHER'"));
        assert!(error(library(), "TOP", [3e6, 0.0]).contains("cannot be moved that far"));
        assert!(error(b"PK\x03\x04".to_vec(), "TOP", [0.0; 2]).contains("not a GDSII"));
        let mut damaged = library();
        damaged.truncate(damaged.len() - 80);
        assert!(error(damaged, "TOP", [0.0; 2]).contains("ends too early"));
    }
}
