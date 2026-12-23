//! GDSII numbers for the layer names of a DEF, so that a layer has the same number and color in the
//! layouts of all stages.

/// Drawn like the boundary layer of SKY130.
pub(crate) const DIE: (u16, u16) = (235, 4);

/// Layer for what has no counterpart in GDSII. Not used by any PDK.
const VIRTUAL: u16 = 10_000;
/// Area with rows for standard cells.
pub(crate) const CORE: (u16, u16) = (VIRTUAL, 0);
/// Fill, tap and decoupling cells.
pub(crate) const FILLERS: (u16, u16) = (VIRTUAL, 1);
pub(crate) const CELLS: (u16, u16) = (VIRTUAL, 2);
pub(crate) const MACROS: (u16, u16) = (VIRTUAL, 3);
/// Terminals of the design, on any layer.
pub(crate) const PINS: (u16, u16) = (VIRTUAL, 4);

/// First number for names of unknown technologies.
const UNKNOWN: u16 = 1000;

type Table = &'static [(&'static str, (u16, u16))];

const SKY130: Table = &[
    ("li1", (67, 20)),
    ("mcon", (67, 44)),
    ("met1", (68, 20)),
    ("via", (68, 44)),
    ("met2", (69, 20)),
    ("via2", (69, 44)),
    ("met3", (70, 20)),
    ("via3", (70, 44)),
    ("met4", (71, 20)),
    ("via4", (71, 44)),
    ("met5", (72, 20)),
];

const IHP_SG13G2: Table = &[
    ("Metal1", (8, 0)),
    ("Via1", (19, 0)),
    ("Metal2", (10, 0)),
    ("Via2", (29, 0)),
    ("Metal3", (30, 0)),
    ("Via3", (49, 0)),
    ("Metal4", (50, 0)),
    ("Via4", (66, 0)),
    ("Metal5", (67, 0)),
    ("TopVia1", (125, 0)),
    ("TopMetal1", (126, 0)),
    ("TopVia2", (133, 0)),
    ("TopMetal2", (134, 0)),
];

const GF180MCU: Table = &[
    ("Metal1", (34, 0)),
    ("Via1", (35, 0)),
    ("Metal2", (36, 0)),
    ("Via2", (38, 0)),
    ("Metal3", (42, 0)),
    ("Via3", (40, 0)),
    ("Metal4", (46, 0)),
    ("Via4", (41, 0)),
    ("Metal5", (81, 0)),
];

const ASAP7: Table = &[
    ("M1", (19, 0)),
    ("V1", (21, 0)),
    ("M2", (20, 0)),
    ("V2", (25, 0)),
    ("M3", (30, 0)),
    ("V3", (35, 0)),
    ("M4", (40, 0)),
    ("V4", (45, 0)),
    ("M5", (50, 0)),
    ("V5", (55, 0)),
    ("M6", (60, 0)),
    ("V6", (65, 0)),
    ("M7", (70, 0)),
    ("V7", (75, 0)),
    ("M8", (80, 0)),
    ("V8", (85, 0)),
    ("M9", (90, 0)),
];

/// Numbers for all layer names of a file. Never the same for two of them.
pub(super) fn gds_numbers(names: &[String]) -> Vec<(u16, u16)> {
    let has = |name: &str| names.iter().any(|n| n == name);
    let table = if has("met1") {
        SKY130
    } else if has("TopMetal1") {
        IHP_SG13G2
    } else if has("Metal1") {
        GF180MCU
    } else if has("M1") {
        ASAP7
    } else {
        &[]
    };
    let number = |(i, name): (usize, &String)| {
        let known = table.iter().find(|(n, _)| n == name).map(|(_, l)| *l);
        let known = known.or_else(|| nangate45(name));
        // In the order of the file, which usually is that of the stack.
        known.unwrap_or((UNKNOWN + i.min(8000) as u16, 0))
    };
    names.iter().enumerate().map(number).collect()
}

/// `metal1` is 11, `via1` 12, `metal2` 13, and so on.
fn nangate45(name: &str) -> Option<(u16, u16)> {
    let (first, index) = match name.strip_prefix("metal") {
        Some(index) => (9, index),
        None => (10, name.strip_prefix("via")?),
    };
    let index: u16 = index.parse().ok().filter(|i| (1..=10).contains(i))?;
    Some((first + 2 * index, 0))
}
