//! Macros and I/O pins that were placed in the floorplan editor, in the form that LibreLane reads.

use openhighway_backend_common::{
    EdgePins, edge_pins, macro_references, other_pins, placed_macros,
};
use openhighway_core::{CoreError, PinEdge, ProjectManifest, Result};
use serde_json::{Map, Value, json};

pub(crate) const PIN_ORDER_CFG: &str = "pin_order.cfg";

/// `PDN_HORIZONTAL_HALO` and `PDN_VERTICAL_HALO` of LibreLane.
const DEFAULT_PDN_HALO_UM: f64 = 10.0;

/// Name of the file with the empty module for a macro.
pub(crate) fn stub_file(name: &str) -> String {
    format!("{name}.bb.v")
}

/// Name of the copy of a Liberty file that [`without_short_transitions`] has changed.
pub(crate) fn library_copy(name: &str) -> String {
    format!("{name}.relaxed.lib")
}

/// No cell of sky130 can drive a pin as fast as this, in ns.
const SHORTEST_TRANSITION_NS: f64 = 0.05;

/// The memories of sky130 limit the transitions at their inputs to the end of their tables, 0.04 ns. No
/// cell is that fast, so OpenROAD stops (`RSZ-0090`). Without the limits of the pins, the default of the
/// library and that of LibreLane count. None if there is no such limit.
pub(crate) fn without_short_transitions(library: &str) -> Option<String> {
    let unit = library.split_once("time_unit")?.1.split(';').next()?;
    if !unit.contains("\"1ns\"") {
        return None;
    }
    let is_short = |line: &str| {
        let limit = line.trim().strip_prefix("max_transition");
        let limit = limit.and_then(|rest| rest.trim_start().strip_prefix(':'));
        let limit = limit.and_then(|rest| rest.trim().strip_suffix(';'));
        let limit = limit.and_then(|value| value.trim().parse::<f64>().ok());
        limit.is_some_and(|limit| limit < SHORTEST_TRANSITION_NS)
    };
    let kept: Vec<&str> = library.lines().filter(|line| !is_short(line)).collect();
    (kept.len() < library.lines().count()).then(|| kept.join("\n") + "\n")
}

/// Adds the settings for macros and pins. Returns the content of [`PIN_ORDER_CFG`] if there are any pins.
pub(crate) fn add(
    project: &ProjectManifest,
    config: &mut Map<String, Value>,
) -> Result<Option<String>> {
    let placed = placed_macros(project)?;
    let mut macros = Map::new();
    for reference in macro_references(project)? {
        let name = &reference.name;
        if reference.gds_path.is_empty() {
            return Err(CoreError::Config(format!(
                "the macro '{name}' has no GDS file, which LibreLane needs"
            )));
        }
        let instances = placed
            .iter()
            .filter(|placed| placed.reference.name == *name);
        let instances: Map<String, Value> = instances
            .map(|placed| {
                let place = json!({
                    "location": placed.location,
                    "orientation": placed.orientation.def_name(),
                });
                (placed.instance.to_string(), place)
            })
            .collect();
        let mut files = json!({
            "gds": [reference.gds_path],
            "lef": [reference.lef_path],
            // Written before the flow starts, unless the sources have a module for it.
            "vh": [format!("dir::{}", stub_file(name))],
            "instances": instances,
        });
        if let Some(library) = reference.lib_path.as_ref().filter(|path| !path.is_empty()) {
            // For all corners.
            files["lib"] = json!({ "*": [library] });
        }
        macros.insert(name.clone(), files);
    }
    if !macros.is_empty() {
        config.insert("MACROS".into(), Value::Object(macros));
    }

    // LibreLane has one halo for all macros, the same on opposite sides.
    let halos = placed.iter().filter_map(|placed| placed.halo);
    let halo = halos
        .map(|[left, bottom, right, top]| [left.max(right), bottom.max(top)])
        .reduce(|a, b| [a[0].max(b[0]), a[1].max(b[1])]);
    if let Some([horizontal, vertical]) = halo {
        // The name in OpenLane, and those in LibreLane.
        config.insert(
            "PL_MACRO_HALO".into(),
            json!(format!("{horizontal} {vertical}")),
        );
        config.insert("FP_MACRO_HORIZONTAL_HALO".into(), json!(horizontal));
        config.insert("FP_MACRO_VERTICAL_HALO".into(), json!(vertical));
        // The power grid keeps a distance of its own, and fails if it reaches over rows of cells (PDN-0008).
        for (name, halo) in [
            ("PDN_HORIZONTAL_HALO", horizontal),
            ("PDN_VERTICAL_HALO", vertical),
        ] {
            if halo < DEFAULT_PDN_HALO_UM {
                config.insert(name.into(), json!(halo));
            }
        }
    }

    let mut edges = edge_pins(project)?;
    if edges.is_empty() {
        return Ok(None);
    }
    // Without the prefix, it would be a file in the project root.
    let path = format!("dir::{PIN_ORDER_CFG}");
    config.insert("FP_PIN_ORDER_CFG".into(), json!(path));
    // The step for the pins of LibreLane 3.1 crashes if there are ports without an edge.
    let others = other_pins(&edges);
    let all = [PinEdge::South, PinEdge::North, PinEdge::West, PinEdge::East];
    let is_free = |edge: &&PinEdge| !edges.iter().any(|e| e.edge == **edge);
    match all.iter().find(is_free) {
        Some(edge) => edges.push(EdgePins {
            edge: *edge,
            patterns: vec![others],
            spacing: None,
        }),
        None => edges[0].patterns.push(others),
    }
    // There may be none of them.
    config.insert("ERRORS_ON_UNMATCHED_IO".into(), json!("none"));
    Ok(Some(pin_order(&edges, track_pitches(&project.pdk))))
}

/// Usual distance of vertical and horizontal routing tracks in µm, on the layers that pins are on.
fn track_pitches(pdk: &str) -> [f64; 2] {
    match pdk {
        "sky130A" | "sky130B" => [0.46, 0.68],
        "ihp-sg13g2" => [0.48, 0.42],
        _ => [0.56, 0.56],
    }
}

fn pin_order(edges: &[EdgePins], [vertical, horizontal]: [f64; 2]) -> String {
    // No comments, because `#` begins the name of an edge.
    let sections = edges.iter().map(|edge| {
        let (name, pitch) = match edge.edge {
            PinEdge::North => ("N", vertical),
            PinEdge::South => ("S", vertical),
            PinEdge::East => ("E", horizontal),
            PinEdge::West => ("W", horizontal),
        };
        let mut section = format!("#{name}\n");
        if let Some(spacing) = edge.spacing {
            let distance = (spacing * pitch * 1e3).round() / 1e3;
            section += &format!("@min_distance={distance}\n");
        }
        for pattern in &edge.patterns {
            section += &format!("{pattern}\n");
        }
        section
    });
    sections.collect::<Vec<_>>().join("\n")
}

/// Name and LEF files of the macros in a configuration, separated by `|`. For scripts.
pub(crate) fn macro_lefs(config: &Value) -> Vec<String> {
    let macros = config["MACROS"].as_object().into_iter().flatten();
    let lefs = macros.map(|(name, files)| {
        let lefs = match &files["lef"] {
            Value::Array(lefs) => lefs.iter().filter_map(Value::as_str).collect(),
            lef => Vec::from_iter(lef.as_str()),
        };
        std::iter::once(name.as_str()).chain(lefs)
    });
    lefs.map(|words| words.collect::<Vec<_>>().join("|"))
        .collect()
}

/// Files of the macros in a configuration, which may also come from the additional settings.
pub(crate) fn macro_files(config: &Value) -> Vec<&str> {
    let macros = config["MACROS"].as_object().into_iter().flatten();
    let views = macros.flat_map(|(_, files)| {
        let libraries = files["lib"].as_object().into_iter().flatten();
        let libraries = libraries.map(|(_, files)| files);
        [&files["gds"], &files["lef"]].into_iter().chain(libraries)
    });
    // One file or a list.
    let files = views.flat_map(|files| match files {
        Value::Array(files) => files.iter().collect(),
        file => vec![file],
    });
    files.filter_map(Value::as_str).collect()
}
