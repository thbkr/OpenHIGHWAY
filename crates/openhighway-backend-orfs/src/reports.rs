//! Parsers for what an ORFS run leaves behind: `metadata.json`, the OpenSTA `6_finish.rpt`,
//! the TritonRoute `5_route_drc.rpt`, and component placements from `6_final.def`.

use openhighway_core::{DigitalMetrics, OverlayKind, OverlayMarker, Result, RunMetrics};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

use crate::config::sdc_time_unit_ns;

/// Metrics of the run itself, written by `make metadata-generate`.
pub(crate) const METADATA: &str = "metadata.json";
/// The same format as the golden reference files that older ORFS releases kept per design.
const METADATA_GOLDEN: &str = "metadata-base-ok.json";
pub(crate) const FINISH_RPT: &str = "6_finish.rpt";
pub(crate) const ROUTE_DRC_RPT: &str = "5_route_drc.rpt";
/// `6_final.def`, or only the component lines of interest from it.
pub(crate) const FINAL_DEF: &str = "6_final.def";

/// `RunMetrics::extra` key holding the `OverlayMarker` list.
pub const OVERLAY_MARKERS_KEY: &str = "overlay_markers";
/// `RunMetrics::extra` key holding the `document_id` of the final layout.
pub const LAYOUT_DOCUMENT_KEY: &str = "layout_document";
pub(crate) const FINAL_GDS: &str = "6_final.gds";
/// Broken routing can produce a million violations. `drc_violations` still has the full count.
const MAX_DRC_MARKERS: usize = 2000;

/// Metric prefixes in flow order, with the graph node that produces them.
const METRIC_STAGES: &[(&str, &str)] = &[
    ("synth", "synth"),
    ("floorplan", "floorplan"),
    ("place", "globalplace"),
    ("place", "placeopt"),
    ("place", "detailedplace"),
    ("cts", "cts"),
    ("route", "globalroute"),
    ("route", "detailedroute"),
    ("finish", "finish"),
];

/// Builds metrics from raw report texts, keyed by file name.
///
/// Only stages up to `last_node` count: after a partial run, the logs of later stages may still
/// be around from an earlier run of a different design state.
pub(crate) fn run_metrics(
    reports: &BTreeMap<String, String>,
    last_node: &str,
) -> Result<RunMetrics> {
    let metadata: Option<Value> = reports
        .get(METADATA)
        .or_else(|| reports.get(METADATA_GOLDEN))
        .map(|text| serde_json::from_str(text))
        .transpose()?;
    let time_unit_ns = metadata.as_ref().map_or(1.0, time_unit_ns);

    let mut digital = metadata
        .as_ref()
        .map(|m| digital_metrics(m, last_node, time_unit_ns))
        .unwrap_or_default();

    let mut markers = Vec::new();
    if let Some(report) = reports.get(ROUTE_DRC_RPT) {
        let (drc_markers, total) = drc_markers(report);
        digital.drc_violations.get_or_insert(total);
        markers.extend(drc_markers);
    }
    if let Some(report) = reports.get(FINISH_RPT) {
        let placements = reports
            .get(FINAL_DEF)
            .map(|def| component_origins_um(def))
            .unwrap_or_default();
        markers.extend(timing_markers(
            &timing_paths(report),
            &placements,
            time_unit_ns,
        ));
    }

    let mut extra = BTreeMap::new();
    if reports.contains_key(ROUTE_DRC_RPT) || reports.contains_key(FINISH_RPT) {
        extra.insert(OVERLAY_MARKERS_KEY.into(), json!(markers));
    }
    Ok(RunMetrics {
        digital: Some(digital),
        analog_corners: vec![],
        extra,
    })
}

fn digital_metrics(metadata: &Value, last_node: &str, time_unit_ns: f64) -> DigitalMetrics {
    let end = METRIC_STAGES
        .iter()
        .rposition(|(node, _)| *node == last_node)
        .map_or(METRIC_STAGES.len(), |i| i + 1);
    let stages = &METRIC_STAGES[..end];
    // The most recent stage that reports a value wins.
    let latest = |suffix: &str| {
        stages.iter().rev().find_map(|(_, stage)| {
            metadata
                .get(format!("{stage}__{suffix}"))
                .and_then(Value::as_f64)
        })
    };
    // Synthesis reports zero areas, because there is no floorplan yet.
    let area = |suffix| latest(suffix).filter(|a| *a > 0.0);
    // OpenSTA reports about 1e30 (or more) if there is no constrained path.
    let slack = |suffix| {
        latest(suffix)
            .filter(|s| s.abs() < 1e29)
            .map(|s| s * time_unit_ns)
    };
    let count = |suffix| latest(suffix).map(|n| n as u64);

    DigitalMetrics {
        die_area_um2: area("design__die__area"),
        core_area_um2: area("design__core__area"),
        utilization_pct: latest("design__instance__utilization")
            .map(|u| if u <= 1.0 { u * 100.0 } else { u }),
        instance_count: count("design__instance__count"),
        total_wirelength_um: latest("route__wirelength"),
        wns_ns: slack("timing__setup__ws"),
        tns_ns: slack("timing__setup__tns"),
        hold_wns_ns: slack("timing__hold__ws"),
        fmax_mhz: latest("timing__fmax").map(|hz| hz / 1e6),
        total_power_mw: latest("power__total").map(|w| w * 1e3),
        drc_violations: count("route__drc_errors"),
        lvs_errors: None,
        antenna_violations: count("antenna__violating__nets"),
    }
}

/// Time unit of slack values: recorded by recent ORFS versions, otherwise implied by the PDK.
fn time_unit_ns(metadata: &Value) -> f64 {
    let text = |key: &str| metadata.get(key).and_then(Value::as_str);
    if let Some(unit) = text("run__flow__platform__time_units") {
        let digits = unit.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        let scale = match &unit[digits.len()..] {
            "ps" => Some(1e-3),
            "ns" => Some(1.0),
            "us" => Some(1e3),
            _ => None,
        };
        let factor = if digits.is_empty() {
            Some(1.0)
        } else {
            digits.trim().parse::<f64>().ok()
        };
        if let (Some(scale), Some(factor)) = (scale, factor) {
            return scale * factor;
        }
    }
    sdc_time_unit_ns(text("run__flow__platform").unwrap_or_default())
}

/// Parses TritonRoute violations. Returns capped markers and the total violation count.
fn drc_markers(report: &str) -> (Vec<OverlayMarker>, u64) {
    let mut markers = Vec::new();
    let mut total = 0u64;
    let (mut rule, mut sources) = ("", "");
    for line in report.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("violation type:") {
            (rule, sources) = (value.trim(), "");
        } else if let Some(value) = line.strip_prefix("srcs:") {
            sources = value.trim();
        } else if let Some(value) = line.strip_prefix("bbox =") {
            total += 1;
            if markers.len() == MAX_DRC_MARKERS {
                continue;
            }
            let (coords, layer) = value.split_once(" on Layer ").unwrap_or((value, "?"));
            if let [x1, y1, x2, y2] = numbers(coords)[..] {
                markers.push(OverlayMarker {
                    id: format!("drc-{total}"),
                    kind: OverlayKind::DrcViolation,
                    label: format!("{rule} ({})", layer.trim()),
                    bounds_um: [x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)],
                    details: Some(sources.replace('\\', "")).filter(|s| !s.is_empty()),
                });
            }
        }
    }
    (markers, total)
}

fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| !(c.is_ascii_digit() || "+-.eE".contains(c)))
        .filter_map(|t| t.parse().ok())
        .collect()
}

/// One path of an OpenSTA `report_checks` listing, in the time unit of the report.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TimingPath {
    pub(crate) startpoint: String,
    pub(crate) endpoint: String,
    pub(crate) group: String,
    /// `max` (setup) or `min` (hold).
    pub(crate) path_type: String,
    pub(crate) arrival: f64,
    pub(crate) slack: f64,
    /// Data path cells in signal order, without the launching clock tree.
    pub(crate) instances: Vec<String>,
}

/// Extracts the constrained worst paths. A path listed in several sections is returned once.
pub(crate) fn timing_paths(report: &str) -> Vec<TimingPath> {
    let mut paths: Vec<TimingPath> = Vec::new();
    let mut current: Option<TimingPath> = None;
    for line in report.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("Startpoint:") {
            current = Some(TimingPath {
                startpoint: first_word(name),
                endpoint: String::new(),
                group: String::new(),
                path_type: String::new(),
                arrival: f64::NAN,
                slack: f64::NAN,
                instances: vec![],
            });
            continue;
        }
        let Some(path) = current.as_mut() else {
            continue;
        };
        if let Some(name) = line.strip_prefix("Endpoint:") {
            path.endpoint = first_word(name);
        } else if let Some(group) = line.strip_prefix("Path Group:") {
            path.group = group.trim().into();
        } else if let Some(kind) = line.strip_prefix("Path Type:") {
            path.path_type = kind.trim().into();
        } else if let Some(time) = line.strip_suffix("data arrival time") {
            // Repeated, negated, in the slack calculation at the end.
            if path.arrival.is_nan() {
                path.arrival = time.trim().parse().unwrap_or(f64::NAN);
            }
        } else if let Some((slack, _)) = line.split_once("slack (") {
            path.slack = slack.trim().parse().unwrap_or(f64::NAN);
            let mut path = current.take().expect("inside a path");
            if let Some(launch) = path.instances.iter().position(|i| *i == path.startpoint) {
                path.instances.drain(..launch);
            }
            let known = paths.iter().any(|p| {
                (&p.startpoint, &p.endpoint, &p.path_type)
                    == (&path.startpoint, &path.endpoint, &path.path_type)
            });
            if path.slack.is_finite() && !known {
                paths.push(path);
            }
        } else if path.arrival.is_nan()
            && let Some(instance) = instance_of_pin_line(line)
            && path.instances.last() != Some(&instance)
        {
            path.instances.push(instance);
        }
    }
    paths
}

fn first_word(text: &str) -> String {
    text.split_whitespace().next().unwrap_or_default().into()
}

/// `... 0.60 ^ u1/_391_/B2 (cell)` -> `u1/_391_`. Net and top-level port lines yield nothing.
fn instance_of_pin_line(line: &str) -> Option<String> {
    let mut words = line.split_whitespace().rev();
    let cell = words.next()?;
    let pin = words.next()?;
    let edge = words.next()?;
    let is_cell = cell.starts_with('(') && !["(net)", "(in)", "(out)", "(inout)"].contains(&cell);
    if !is_cell || !["^", "v"].contains(&edge) {
        return None;
    }
    pin.rsplit_once('/').map(|(instance, _)| instance.into())
}

/// Reads placed component origins from DEF text, keyed by unescaped instance name.
fn component_origins_um(def: &str) -> HashMap<String, (f64, f64)> {
    let mut dbu_per_um = 1000.0;
    let mut origins = HashMap::new();
    for line in def.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            ["UNITS", "DISTANCE", "MICRONS", dbu, ..] => {
                dbu_per_um = dbu.parse().ok().filter(|d| *d > 0.0).unwrap_or(dbu_per_um);
            }
            ["-", name, _cell, ..] => {
                let placed = words
                    .windows(4)
                    .find(|w| ["PLACED", "FIXED", "COVER"].contains(&w[0]) && w[1] == "(");
                if let Some([_, _, x, y]) = placed
                    && let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>())
                {
                    origins.insert(name.replace('\\', ""), (x / dbu_per_um, y / dbu_per_um));
                }
            }
            _ => {}
        }
    }
    origins
}

/// One marker per path, spanning the origins of its cells. Paths without placement are left out.
fn timing_markers(
    paths: &[TimingPath],
    origins: &HashMap<String, (f64, f64)>,
    time_unit_ns: f64,
) -> Vec<OverlayMarker> {
    /// Keeps the marker visible for paths along a single row or through a single cell.
    const MARGIN_UM: f64 = 1.0;
    let mut markers = Vec::new();
    for path in paths {
        let placed: Vec<_> = path
            .instances
            .iter()
            .filter_map(|i| origins.get(i))
            .collect();
        if placed.is_empty() {
            continue;
        }
        let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for (x, y) in placed {
            bounds = [
                bounds[0].min(x - MARGIN_UM),
                bounds[1].min(y - MARGIN_UM),
                bounds[2].max(x + MARGIN_UM),
                bounds[3].max(y + MARGIN_UM),
            ];
        }
        let check = if path.path_type == "min" {
            "Hold"
        } else {
            "Setup"
        };
        markers.push(OverlayMarker {
            id: format!("timing-{}", markers.len() + 1),
            kind: OverlayKind::TimingPath,
            label: format!(
                "{check} slack {:.3} ns: {} → {}",
                path.slack * time_unit_ns,
                path.startpoint,
                path.endpoint
            ),
            bounds_um: bounds,
            details: Some(format!(
                "Path group: {}\nData arrival: {:.3} ns\nCells: {}",
                path.group,
                path.arrival * time_unit_ns,
                path.instances.join(" → ")
            )),
        });
    }
    markers
}
