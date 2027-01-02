//! Tells which cells a layout has.

use openhighway_core::Result;
use std::collections::BTreeMap;
use std::io::Read;

use crate::gds::{Records, record};
use crate::oasis;

/// What a layout has of a cell.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CellUse {
    /// Whether another cell has an instance of it.
    pub is_placed: bool,
    /// Whether it has shapes or instances. A tool that did not find the layout of a macro leaves its cell
    /// empty.
    pub has_content: bool,
}

/// The given cells that a GDSII or OASIS file has, by name. Reads all of it. Of GDSII, nothing else is kept.
pub fn find_cells(mut input: impl Read, names: &[&str]) -> Result<BTreeMap<String, CellUse>> {
    // KLayout adds a number if a name is there already: `amp$1`.
    let wanted = |found: &str| {
        let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        let original = match found.rsplit_once('$') {
            Some((name, number)) if is_number(number) => name,
            _ => found,
        };
        let name = names.iter().find(|name| [found, original].contains(name));
        name.map(|name| name.to_string())
    };
    let mut found: BTreeMap<String, CellUse> = BTreeMap::new();
    let mut start = Vec::new();
    input.by_ref().take(16).read_to_end(&mut start)?;
    let is_oasis = oasis::is_oasis(&start);
    let input = std::io::Cursor::new(start).chain(input);
    if is_oasis {
        let cells = oasis::read(input)?.cells;
        for cell in &cells {
            if let Some(name) = wanted(&cell.name) {
                let has_shapes = cell.shapes.values().any(|shapes| !shapes.is_empty());
                let found = found.entry(name).or_default();
                found.has_content |= has_shapes || !cell.refs.is_empty();
            }
            for placed in &cell.refs {
                if let Some(name) = wanted(&cells[placed.cell as usize].name) {
                    found.entry(name).or_default().is_placed = true;
                }
            }
        }
        return Ok(found);
    }
    let mut records = Records::open(input)?;
    let mut current = None;
    loop {
        match records.next()? {
            record::ENDLIB => return Ok(found),
            record::STRNAME => {
                current = wanted(&records.string());
                if let Some(name) = &current {
                    found.entry(name.clone()).or_default();
                }
            }
            record::ENDSTR => current = None,
            record::BOUNDARY | record::PATH | record::BOX | record::SREF | record::AREF => {
                if let Some(cell) = current.as_ref().and_then(|name| found.get_mut(name)) {
                    cell.has_content = true;
                }
            }
            record::SNAME => {
                if let Some(name) = wanted(&records.string()) {
                    found.entry(name).or_default().is_placed = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gds::tests::Writer;

    #[test]
    fn finds_placed_and_empty_cells() {
        let mut gds = Writer::new();
        gds.cell("amp", |g| {
            g.rect(1, [0, 0, 10, 10]);
        });
        gds.cell("ram", |_| {});
        gds.cell("unused", |g| {
            g.rect(1, [0, 0, 10, 10]);
        });
        gds.cell("bias$2", |g| {
            g.rect(1, [0, 0, 10, 10]);
        });
        gds.cell("top", |g| {
            g.sref("amp", [0, 0], false, 0);
            g.sref("ram", [50, 0], false, 0);
            g.sref("bias$2", [90, 0], false, 0);
        });
        let bytes = gds.finish();
        let found = find_cells(bytes, &["amp", "ram", "unused", "bias", "missing"]).unwrap();
        let cell = |is_placed, has_content| CellUse {
            is_placed,
            has_content,
        };
        let expected = [
            ("amp", cell(true, true)),
            ("bias", cell(true, true)),
            ("ram", cell(true, false)),
            ("unused", cell(false, true)),
        ];
        let expected = expected.map(|(name, cell)| (name.to_string(), cell));
        let expected = BTreeMap::from(expected);
        assert_eq!(found, expected);

        let mut oasis = crate::oasis::tests::Writer::new();
        for name in ["amp", "unused", "bias$2"] {
            oasis.cell(name).rect(1, [0, 0, 10, 10]);
        }
        oasis.cell("ram").cell("top");
        for name in ["amp", "ram", "bias$2"] {
            oasis.place(name, [0, 0], (0, false));
        }
        let names = ["amp", "ram", "unused", "bias", "missing"];
        assert_eq!(find_cells(oasis.finish(), &names).unwrap(), expected);

        // Without the end of the library and what follows after it.
        assert!(find_cells(&bytes[..bytes.len() - 70], &["amp"]).is_err());
        assert!(find_cells(&b"layout"[..], &["amp"]).is_err());
    }
}
