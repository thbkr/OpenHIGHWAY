//! Parsers for what an ORFS run leaves behind: `metadata.json`, the OpenSTA `6_finish.rpt`,
//! the TritonRoute `5_route_drc.rpt`, and component placements from `6_final.def`.

use openhighway_backend_common::{
    CLOCK_PROBLEMS, Clocks, INSTANCE_COUNTS_KEY, InstanceCounts, NO_PATH, OVERLAY_MARKERS_KEY,
};
use openhighway_core::{DigitalMetrics, OverlayKind, OverlayMarker, Result, RunMetrics};
use openhighway_reports::{drc, sta, time_unit_ns, yosys};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

use crate::config::{CONSTRAINT_SDC, clock_port};

/// Metrics of the run itself, written by `make metadata-generate`.
pub(crate) const METADATA: &str = "metadata.json";
/// The same format as the golden reference files that older ORFS releases kept per design.
const METADATA_GOLDEN: &str = "metadata-base-ok.json";
pub(crate) const FINISH_RPT: &str = "6_finish.rpt";
pub(crate) const ROUTE_DRC_RPT: &str = "5_route_drc.rpt";
/// Written by Yosys. Unlike the metadata, it names the cells.
pub(crate) const SYNTH_STAT: &str = "synth_stat.txt";
/// Has the number of tap cells. The step has another number in older versions.
pub(crate) const TAPCELL_LOGS: &[&str] =
    &["2_3_floorplan_tapcell.log", "2_4_floorplan_tapcell.log"];
/// `6_final.def`, or only the component lines of interest from it.
pub(crate) const FINAL_DEF: &str = "6_final.def";

pub(crate) const FINAL_GDS: &str = "6_final.gds";
pub(crate) const FINAL_OASIS: &str = "6_final.oas";

/// Key in `RunMetrics.extra`: how many pins exceed the limits for the time of an edge and for the load.
const LIMIT_VIOLATIONS_KEY: &str = "limit_violations";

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
    let counts = metadata.as_ref();
    let counts = counts.and_then(|m| instance_counts(m, last_node, reports));
    digital.instance_count = counts.as_ref().map(|c| c.logic).or(digital.instance_count);
    if let Some(stat) = reports.get(SYNTH_STAT)
        && let Some(design) = yosys::parse(stat).design(None)
    {
        digital.synth_area_um2 = digital.synth_area_um2.or(design.area_um2);
        digital.instance_count.get_or_insert(design.count);
        digital.sequential_count = digital.sequential_count.or(design.sequential_count);
    }

    let mut markers = Vec::new();
    if let Some(report) = reports.get(ROUTE_DRC_RPT) {
        let violations = drc::route(report);
        digital.drc_violations.get_or_insert(violations.total);
        markers.extend(violations.markers());
    }
    if let Some(report) = reports.get(FINISH_RPT) {
        let placements = reports
            .get(FINAL_DEF)
            .map(|def| component_origins_um(def))
            .unwrap_or_default();
        markers.extend(timing_markers(
            &sta::timing_paths(report),
            &placements,
            time_unit_ns,
        ));
    }

    let mut extra = BTreeMap::new();
    if let Some(counts) = counts {
        extra.insert(INSTANCE_COUNTS_KEY.into(), counts.to_json());
    }
    if reports.contains_key(ROUTE_DRC_RPT) || reports.contains_key(FINISH_RPT) {
        extra.insert(OVERLAY_MARKERS_KEY.into(), json!(markers));
    }
    let mut metrics = RunMetrics {
        digital: Some(digital),
        analog_corners: vec![],
        extra,
    };
    let latest = |suffix| latest(metadata.as_ref()?, last_node, suffix);
    let clocks = Clocks {
        port: reports.get(CONSTRAINT_SDC).and_then(|sdc| clock_port(sdc)),
        problems: reports.get(CLOCK_PROBLEMS).map_or("", String::as_str),
        has_no_paths: latest("timing__setup__ws").is_some_and(|slack| slack >= NO_PATH),
        has_no_clocks: metadata
            .as_ref()
            .is_some_and(|m| m["constraints__clocks__count"] == json!(0)),
    };
    clocks.check(&mut metrics);
    let count = |suffix| latest(suffix).map(|n| n as u64);
    let slew = count("timing__drv__max_slew");
    let capacitance = count("timing__drv__max_cap");
    if slew.or(capacitance).is_some() {
        let counts = json!({ "max_slew_violations": slew, "max_cap_violations": capacitance });
        metrics.extra.insert(LIMIT_VIOLATIONS_KEY.into(), counts);
    }
    Ok(metrics)
}

/// A value of the most recent stage that reports it.
fn latest(metadata: &Value, last_node: &str, suffix: &str) -> Option<f64> {
    let mut stages = stages_until(last_node).iter().rev();
    stages.find_map(|(_, stage)| metadata.get(format!("{stage}__{suffix}"))?.as_f64())
}

/// The stages up to a node of the graph.
fn stages_until(last_node: &str) -> &'static [(&'static str, &'static str)] {
    let end = METRIC_STAGES
        .iter()
        .rposition(|(node, _)| *node == last_node)
        .map_or(METRIC_STAGES.len(), |i| i + 1);
    &METRIC_STAGES[..end]
}

/// Those of the latest stage that tells them.
fn instance_counts(
    metadata: &Value,
    last_node: &str,
    reports: &BTreeMap<String, String>,
) -> Option<InstanceCounts> {
    let mut stages = stages_until(last_node).iter().rev();
    let (node, mut counts) = stages.find_map(|(node, stage)| {
        let counts = InstanceCounts::read(metadata, &format!("{stage}__"))?;
        Some((*node, counts))
    })?;
    // Only the last stage tells the classes. Before it, the tap cells are the only physical ones. The
    // floorplan is measured before they are inserted.
    if !["synth", "floorplan"].contains(&node) && counts.physical.is_empty() {
        let log = TAPCELL_LOGS.iter().find_map(|name| reports.get(*name));
        let taps = log.map_or(0, |log| tap_cells(log));
        if taps > 0 && taps < counts.logic {
            counts.logic -= taps;
            counts.physical.insert("tap_cell".into(), taps);
        }
    }
    Some(counts)
}

/// `[INFO TAP-0004] Inserted 34 endcaps.` and `[INFO TAP-0005] Inserted 16 tapcells.`
fn tap_cells(log: &str) -> u64 {
    let lines = log.lines().filter(|line| line.contains("TAP-000"));
    let inserted = lines.filter_map(|line| line.split_once("Inserted ")?.1.split(' ').next());
    inserted.filter_map(|n| n.parse::<u64>().ok()).sum()
}

fn digital_metrics(metadata: &Value, last_node: &str, time_unit_ns: f64) -> DigitalMetrics {
    let stages = stages_until(last_node);
    let latest = |suffix: &str| latest(metadata, last_node, suffix);
    // Synthesis reports zero areas, because there is no floorplan yet.
    let area = |suffix| latest(suffix).filter(|a| *a > 0.0);
    let slack = |suffix| {
        latest(suffix)
            .filter(|s| s.abs() < NO_PATH)
            .map(|s| s * time_unit_ns)
    };
    let count = |suffix| latest(suffix).map(|n| n as u64);
    // Only the cells themselves. Later stages add buffers and fill cells.
    let synth_area = |suffix: &str| {
        let area = metadata.get(format!("synth__design__instance__area{suffix}"));
        area.and_then(Value::as_f64).filter(|a| *a > 0.0)
    };

    DigitalMetrics {
        die_area_um2: area("design__die__area"),
        core_area_um2: area("design__core__area"),
        synth_area_um2: synth_area("__stdcell")
            .or_else(|| synth_area(""))
            // Of versions that do not tell the stage.
            .or_else(|| {
                let area = metadata.get("design__instance__area");
                area.and_then(Value::as_f64).filter(|a| *a > 0.0)
            }),
        utilization_pct: latest("design__instance__utilization")
            .map(|u| if u <= 1.0 { u * 100.0 } else { u }),
        instance_count: count("design__instance__count__stdcell"),
        sequential_count: count("design__instance__count__seq")
            .or_else(|| count("design__instance__count__class__sequential_cell")),
        total_wirelength_um: latest("route__wirelength"),
        wns_ns: slack("timing__setup__ws"),
        tns_ns: slack("timing__setup__tns"),
        hold_wns_ns: slack("timing__hold__ws"),
        fmax_mhz: fmax_hz(metadata, stages).map(|hz| hz / 1e6),
        total_power_mw: latest("power__total").map(|w| w * 1e3),
        drc_violations: count("route__drc_errors"),
        lvs_errors: None,
        antenna_violations: count("antenna__violating__nets"),
    }
}

/// The clock frequency that the design can run at, as the latest stage tells it. With several clocks,
/// ORFS reports the fastest one as that of the design, but the slowest one is what limits it.
fn fmax_hz(metadata: &Value, stages: &[(&str, &str)]) -> Option<f64> {
    let is_valid = |hz: &f64| hz.is_finite() && *hz > 0.0;
    stages.iter().rev().find_map(|(_, stage)| {
        let all = format!("{stage}__timing__fmax");
        // The name of the clock follows after `__`, or `:` in some versions.
        let of_clock = format!("{all}__clock");
        let metrics = metadata.as_object()?.iter();
        let clocks = metrics.filter(|(name, _)| name.starts_with(&of_clock));
        let slowest = clocks
            .filter_map(|(_, hz)| hz.as_f64().filter(is_valid))
            .min_by(f64::total_cmp);
        slowest.or_else(|| metadata.get(all)?.as_f64())
    })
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
    paths: &[sta::Path],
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
