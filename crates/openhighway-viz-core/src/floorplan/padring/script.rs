//! The script for OpenROAD that places the ring.

use openhighway_core::PinEdge;
use std::fmt::Write;

use super::cells::{Kind, Library, Pin};
use super::ring::{EDGES, Ring, edge_name, um};

fn row(edge: PinEdge) -> String {
    format!("IO_{}", edge_name(edge).to_uppercase())
}

/// Pins of the I/O cells and the nets of their rails.
fn global_connections(ring: &Ring) -> String {
    let mut text = String::new();
    for (rail, net) in ring.library.rails.iter().zip(&ring.nets) {
        let kind = if rail.is_ground { "ground" } else { "power" };
        let pads = ring.library.cells.iter().filter(|cell| {
            matches!(cell.kind, Kind::Supply(own) if std::ptr::eq(&ring.library.rails[own], rail))
        });
        let pads = pads.flat_map(|cell| cell.pins).map(|(pin, _)| *pin);
        for pin in rail.pins.iter().copied().chain(pads) {
            let _ = writeln!(
                text,
                "add_global_connection -net {net} -pin_pattern {{^{pin}$}} -{kind}"
            );
        }
    }
    text
}

fn sites(library: &Library) -> String {
    if library.has_sites {
        return String::new();
    }
    let sites = [&library.site, &library.corner_site].map(|site| {
        let [width, height] = site.size;
        format!("  {} {width} {height}\n", site.name)
    });
    format!(
        r#"
# The LEF files may have no sites for the I/O cells.
foreach {{name width height}} {{
{}}} {{
  set is_known 0
  foreach lib [[ord::get_db] getLibs] {{
    if {{ [$lib findSite $name] != "NULL" }} {{ set is_known 1 }}
  }}
  if {{ !$is_known }} {{ make_fake_io_site -name $name -width $width -height $height }}
}}
"#,
        sites.concat()
    )
}

/// The pin of a cell that the wire is bonded to.
fn bonded_pin(
    library: &Library,
    kind: Kind,
    pins: &'static [(&'static str, Pin)],
) -> Option<&'static str> {
    let own = pins.iter().find(|(_, pin)| *pin == Pin::Pad);
    match (own, kind) {
        (Some((name, _)), _) => Some(name),
        (None, Kind::Supply(rail)) => library.rails[rail].pins.first().copied(),
        _ => None,
    }
}

/// `has_errors` puts a warning into the script.
pub(super) fn script(ring: &Ring, module: &str, pdk: &str, has_errors: bool) -> String {
    let library = ring.library;
    let [width, height] = ring.die;
    let mut text = format!(
        "# {} The I/O padring of '{module}' with {} for {pdk}.\n\
         # Changes are lost when it is generated again.\n\
         #\n\
         # Source it in OpenROAD after `initialize_floorplan -die_area {{0 0 {width} {height}}} ...`, with the LEF\n\
         # files of the I/O cells loaded. In OpenROAD-flow-scripts, set FOOTPRINT_TCL to this file.\n",
        super::GENERATED,
        library.name,
    );
    if has_errors {
        text += "#\n# THE PLAN HAS ERRORS. This script does not work until they are solved.\n";
    }
    let _ = write!(
        text,
        "\nset padring_die [[ord::get_db_block] getDieArea]\n\
         if {{ [$padring_die dx] != [ord::microns_to_dbu {width}] || [$padring_die dy] != [ord::microns_to_dbu {height}] }} {{\n\
         \x20 error \"The padring is made for a die of {width} x {height} um. Initialize the floorplan with this size.\"\n\
         }}\n"
    );
    text += "\n# Rails\n";
    text += &global_connections(ring);
    text += &sites(library);
    let _ = write!(
        text,
        "\nmake_io_sites \\\n  -horizontal_site {site} \\\n  -vertical_site {site} \\\n  -corner_site {corner} \\\n  -offset {offset} \\\n  -rotation_horizontal {rotation} \\\n  -rotation_vertical {rotation} \\\n  -rotation_corner {rotation}\n",
        site = library.site.name,
        corner = library.corner_site.name,
        offset = library.offset,
        rotation = library.rotation,
    );
    for edge in EDGES {
        let pads = ring.pads.iter().filter(|pad| pad.plan.edge == edge);
        let pads = pads.filter_map(|pad| {
            let name = pad.plan.instance_name.as_str();
            Some((pad.start, pad.cell?.name, name))
        });
        let bridges = ring.bridges.iter().filter(|placed| placed.edge == edge);
        let bridges = bridges.map(|p| (p.start, p.bridge.cell, p.bridge.instance));
        let mut cells: Vec<(i64, &str, &str)> = pads.chain(bridges).collect();
        cells.sort_by_key(|(start, _, _)| *start);
        if cells.is_empty() {
            continue;
        }
        let _ = write!(text, "\n# {} edge\n", edge_name(edge));
        for (start, cell, name) in cells {
            let _ = writeln!(
                text,
                "place_pad -row {} -location {} -master {cell} {name}",
                row(edge),
                um(start)
            );
        }
    }
    let _ = write!(text, "\nplace_corners {}\n", ring.corner);
    for edge in EDGES {
        let fillers = library.fillers.join(" ");
        let _ = writeln!(text, "place_io_fill -row {} {fillers}", row(edge));
    }
    text += "\n# Connects the rails of neighbors\nglobal_connect\nconnect_by_abutment\n";

    let bonded = ring.pads.iter().filter_map(|pad| {
        let cell = pad.cell?.model;
        let pin = bonded_pin(library, cell.kind, cell.pins)?;
        Some((pad, pin))
    });
    let (outside, inside): (Vec<_>, Vec<_>) =
        bonded.partition(|(pad, _)| library.bondpad.is_some() && pad.plan.bondpad);
    if let Some(bondpad) = &library.bondpad
        && !outside.is_empty()
    {
        let [x, y] = bondpad.offset;
        let names: Vec<&str> = outside
            .iter()
            .map(|(pad, _)| pad.plan.instance_name.as_str())
            .collect();
        let _ = write!(
            text,
            "\n# The bond pads are cells of their own, which are not in all versions of the PDK.\n\
             if {{ [[ord::get_db] findMaster {cell}] == \"NULL\" }} {{\n\
             \x20 puts \"Warning: there are no bond pads, because no LEF file has the cell {cell}.\"\n\
             }} else {{\n\
             \x20 foreach pad {{{names}}} {{\n\
             \x20   place_bondpad -bond {cell} -offset {{{x} {y}}} $pad\n\
             \x20 }}\n\
             }}\n",
            cell = bondpad.cell,
            names = names.join(" "),
        );
    }
    if !inside.is_empty() {
        text += "\n# Ports of the chip\n";
        for (pad, pin) in inside {
            let _ = writeln!(text, "place_io_terminals {}/{pin}", pad.plan.instance_name);
        }
    }
    text += "\nremove_io_rows\n";
    text
}
