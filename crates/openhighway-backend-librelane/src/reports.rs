//! Parsers for the results of a LibreLane run: `final/metrics.json`, the DRC reports of OpenROAD,
//! Magic and KLayout, and the LVS report of Netgen.

use openhighway_backend_common::{
    CLOCK_PROBLEMS, CLOCK_WARNING_KEY, Clocks, INSTANCE_COUNTS_KEY, InstanceCounts, NO_PATH,
    OVERLAY_MARKERS_KEY,
};
use openhighway_core::{CoreError, DigitalMetrics, Result, RunMetrics};
use openhighway_reports::{drc, yosys};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::config::CONFIG_JSON;

pub(crate) const METRICS: &str = "metrics.json";
/// File names of LibreLane 3 and, second, LibreLane 2.
const MAGIC_DRC: [&str; 2] = ["drc.magic.rpt", "drc_violations.magic.rpt"];
const KLAYOUT_DRC: [&str; 2] = ["drc.klayout.lyrdb", "drc_violations.klayout.xml"];
const LVS: &str = "lvs.netgen.rpt";
/// Written by Yosys. Unlike the metrics, it names the cells.
const SYNTH_STAT: &str = "stat.rpt";

/// `RunMetrics::extra` key holding the result of each signoff check. `DigitalMetrics` only has
/// room for one number of DRC violations.
pub const SIGNOFF_KEY: &str = "signoff";

const MAX_LVS_MISMATCHES: usize = 20;

/// Names of the reports that [`run_metrics`] understands.
pub(crate) fn report_files(design: &str) -> Vec<String> {
    let fixed = MAGIC_DRC
        .iter()
        .chain(&KLAYOUT_DRC)
        .chain([&LVS, &SYNTH_STAT]);
    let mut names: Vec<String> = fixed.map(|name| name.to_string()).collect();
    names.push(route_drc(design));
    names
}

/// OpenROAD names its report after the design.
fn route_drc(design: &str) -> String {
    format!("{design}.drc")
}

fn find<'a>(reports: &'a BTreeMap<String, String>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| reports.get(*name))
        .map(String::as_str)
}

/// Builds metrics from raw report texts, keyed by file name.
pub(crate) fn run_metrics(reports: &BTreeMap<String, String>) -> Result<RunMetrics> {
    let metrics = match reports.get(METRICS) {
        Some(text) => parse_python_json(text)?,
        None => Value::Null,
    };
    let config: Value = reports
        .get(CONFIG_JSON)
        .map(|text| serde_json::from_str(text))
        .transpose()?
        .unwrap_or_default();
    let count = |key: &str| {
        metrics
            .get(key)
            .and_then(Value::as_f64)
            .map(|n| n.max(0.0) as u64)
    };

    let mut markers = Vec::new();
    let mut route_drc_count = count("route__drc_errors");
    if let Some(report) = reports
        .iter()
        .find_map(|(name, text)| name.ends_with(".drc").then_some(text))
    {
        let violations = drc::route(report);
        route_drc_count.get_or_insert(violations.total);
        markers.extend(violations.markers());
    }
    let mut magic_count = count("magic__drc_error__count");
    if let Some(report) = find(reports, &MAGIC_DRC) {
        let violations = drc::magic(report);
        magic_count.get_or_insert(violations.total);
        markers.extend(violations.markers());
    }
    let mut klayout_count = count("klayout__drc_error__count");
    if let Some(report) = find(reports, &KLAYOUT_DRC) {
        let violations = drc::klayout(report);
        klayout_count.get_or_insert(violations.total);
        markers.extend(violations.markers());
    }
    markers.truncate(drc::MAX_DRC_MARKERS);

    let lvs_result = reports.get(LVS).and_then(|report| lvs_result(report));
    let lvs_errors = count("design__lvs_error__count").or_else(|| {
        // Without a metric, the report still tells whether there are any.
        lvs_result.map(|text| u64::from(!text.contains("match uniquely")))
    });

    let mut digital = digital_metrics(&metrics, config["CLOCK_PERIOD"].as_f64());
    if let Some(stat) = reports.get(SYNTH_STAT)
        && let Some(design) = yosys::parse(stat).design(None)
    {
        // The metrics have the area after the latest stage, with buffers and fill cells.
        digital.synth_area_um2 = design.area_um2.or(digital.synth_area_um2);
        digital.instance_count.get_or_insert(design.count);
        digital.sequential_count = digital.sequential_count.or(design.sequential_count);
    }
    // The tools check overlapping sets of rules, so a sum would count violations repeatedly.
    digital.drc_violations = [route_drc_count, magic_count, klayout_count]
        .into_iter()
        .flatten()
        .max();
    digital.lvs_errors = lvs_errors;

    let signoff = json!({
        "route_drc": route_drc_count,
        "magic_drc": magic_count,
        "klayout_drc": klayout_count,
        "lvs_errors": lvs_errors,
        "lvs_result": lvs_result,
        "setup_violations": count("timing__setup_vio__count"),
        "hold_violations": count("timing__hold_vio__count"),
        "max_slew_violations": count("design__max_slew_violation__count"),
        "max_cap_violations": count("design__max_cap_violation__count"),
    });
    let mut extra = BTreeMap::from([
        (OVERLAY_MARKERS_KEY.into(), json!(markers)),
        (SIGNOFF_KEY.into(), signoff),
    ]);
    if let Some(counts) = InstanceCounts::read(&metrics, "") {
        extra.insert(INSTANCE_COUNTS_KEY.into(), counts.to_json());
    }
    let mut result = RunMetrics {
        digital: Some(digital),
        analog_corners: vec![],
        extra,
    };
    let slack = metrics.get("timing__setup__ws");
    // `null` was `Infinity`.
    let has_no_paths = slack.is_some_and(|slack| slack.as_f64().is_none_or(|s| s >= NO_PATH));
    let problems = reports.get(CLOCK_PROBLEMS).map_or("", String::as_str);
    check_clocks(&config, problems, has_no_paths, &mut result);
    Ok(result)
}

/// Adds a warning if the registers have no clock. `problems` come from the logs and reports of the run.
pub(crate) fn check_clocks(
    config: &Value,
    problems: &str,
    has_no_paths: bool,
    metrics: &mut RunMetrics,
) {
    let clocks = Clocks {
        // With constraints of its own, the project does not use the setting.
        port: match config.get("PNR_SDC_FILE") {
            Some(_) => None,
            None => config["CLOCK_PORT"].as_str(),
        },
        problems,
        has_no_paths,
        has_no_clocks: false,
    };
    clocks.check(metrics);
    if metrics.extra.contains_key(CLOCK_WARNING_KEY)
        && let Some(signoff) = metrics.extra.get_mut(SIGNOFF_KEY)
    {
        // Nobody has looked for them.
        signoff["setup_violations"] = Value::Null;
        signoff["hold_violations"] = Value::Null;
    }
}

/// LibreLane reports the worst value over all corners under the plain name of a metric.
fn digital_metrics(metrics: &Value, clock_period_ns: Option<f64>) -> DigitalMetrics {
    let number = |key: &str| metrics.get(key).and_then(Value::as_f64);
    let count = |key: &str| number(key).map(|n| n.max(0.0) as u64);
    // OpenSTA reports about 1e30 (or more) if there is no constrained path.
    let slack = |key: &str| number(key).filter(|s| s.abs() < NO_PATH);
    let wns_ns = slack("timing__setup__ws");

    DigitalMetrics {
        die_area_um2: number("design__die__area"),
        core_area_um2: number("design__core__area"),
        // Until there is a floorplan, all cells are those of the synthesis.
        synth_area_um2: number("design__instance__area__stdcell")
            .or_else(|| number("design__instance__area"))
            .filter(|area| *area > 0.0 && number("design__die__area").is_none()),
        utilization_pct: number("design__instance__utilization").map(|u| u * 100.0),
        instance_count: InstanceCounts::read(metrics, "").map(|counts| counts.logic),
        sequential_count: count("design__instance__count__seq"),
        total_wirelength_um: number("route__wirelength"),
        wns_ns,
        tns_ns: slack("timing__setup__tns"),
        hold_wns_ns: slack("timing__hold__ws"),
        // Not reported by LibreLane. This is the period at which the worst path just fits.
        fmax_mhz: clock_period_ns
            .zip(wns_ns)
            .map(|(period, slack)| period - slack)
            .filter(|shortest| *shortest > 0.0)
            .map(|shortest| 1e3 / shortest),
        total_power_mw: number("power__total").map(|w| w * 1e3),
        drc_violations: None,
        lvs_errors: None,
        antenna_violations: count("route__antenna_violation__count")
            .or_else(|| count("antenna__violating__nets")),
    }
}

/// Python writes `Infinity` and `NaN`, e.g. for the slack of a design without a clock. These are
/// not valid JSON and become `null` here.
fn parse_python_json(text: &str) -> Result<Value> {
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let mut cleaned = String::with_capacity(text.len());
    let mut rest = text;
    let mut in_string = false;
    while let Some(c) = rest.chars().next() {
        let special = ["-Infinity", "Infinity", "NaN"]
            .into_iter()
            .find(|word| !in_string && rest.starts_with(word));
        let len = match special {
            Some(word) => {
                cleaned.push_str("null");
                word.len()
            }
            None => {
                // An escaped character cannot end the string.
                let escaped = if in_string && c == '\\' {
                    rest[1..].chars().next().map_or(0, char::len_utf8)
                } else {
                    0
                };
                in_string ^= c == '"';
                let len = c.len_utf8() + escaped;
                cleaned.push_str(&rest[..len]);
                len
            }
        };
        rest = &rest[len..];
    }
    serde_json::from_str(&cleaned)
        .map_err(|e| CoreError::Config(format!("{METRICS} is not valid: {e}")))
}

/// The conclusion of Netgen, e.g. `Circuits match uniquely.`
fn lvs_result(report: &str) -> Option<&str> {
    let (_, result) = report.rsplit_once("Final result:")?;
    result.lines().map(str::trim).find(|line| !line.is_empty())
}

/// Nets, devices and pins without a counterpart, for the log.
pub(crate) fn lvs_mismatches(reports: &BTreeMap<String, String>) -> Vec<String> {
    let report = reports.get(LVS).map_or("", String::as_str);
    if lvs_result(report).is_none_or(|text| text.contains("match uniquely")) {
        return vec![];
    }
    report
        .lines()
        .filter(|line| line.contains("(no matching") || line.contains("**Mismatch**"))
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .take(MAX_LVS_MISMATCHES)
        .collect()
}
