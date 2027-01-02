//! Reports of ORFS: `reports/<platform>/<design>/<variant>/6_finish.rpt`

use openhighway_core::{DesignReport, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::corners::Corner;
use crate::ir_drop::IrDrop;
use crate::units::capacitance_unit_pf;
use crate::{CriticalPath, Found, PathLimits, ReportedPath, Units, critical_paths, directories};
use crate::{modified, name, platform_time_unit_ns, read, sta, time_unit_ns, timing, yosys};

/// Written by our ORFS backend after the last stage. The reports of ORFS itself have only the worst
/// path of each kind.
pub const TIMING_REPORT: &str = "6_openhighway_timing.rpt";
const FINISH_REPORT: &str = "6_finish.rpt";
/// Violations that the detailed router left.
pub(crate) const ROUTE_DRC: &str = "5_route_drc.rpt";
/// Written by `check_antennas` after the routing.
pub(crate) const ROUTE_ANTENNAS: &str = "drt_antennas.log";
/// What OpenSTA finds missing in the constraints. Written by our ORFS backend like [`TIMING_REPORT`].
pub const SETUP_CHECKS: &str = "6_openhighway_check_setup.rpt";
/// Start of the names of files with the voltages on a supply net: `6_openhighway_voltage_VDD.csv`.
/// Also written by our ORFS backend.
pub const VOLTAGES: &str = "6_openhighway_voltage_";
/// Metrics of all stages, collected after the last one.
pub(crate) const METADATA: &str = "metadata.json";
pub(crate) const SYNTH_STAT: &str = "synth_stat.txt";

/// Reports by stage, in the order of the flow. The most accurate one of a stage comes first.
const STAGES: [(&str, &[&str]); 6] = [
    ("synth", &[SYNTH_STAT]),
    ("floorplan", &["2_floorplan_final.rpt"]),
    (
        "place",
        &[
            "3_detailed_place.rpt",
            "3_resizer.rpt",
            "3_global_place.rpt",
        ],
    ),
    ("cts", &["4_cts_final.rpt"]),
    ("route", &["5_global_route.rpt"]),
    ("finish", &[TIMING_REPORT, FINISH_REPORT]),
];

/// Names of metrics start with the step that has measured them. The latest step of a stage comes first.
const METRIC_PREFIXES: [(&str, &[&str]); 5] = [
    ("floorplan", &["floorplan__"]),
    ("place", &["detailedplace__", "placeopt__", "globalplace__"]),
    ("cts", &["cts__"]),
    ("route", &["detailedroute__", "globalroute__"]),
    ("finish", &["finish__"]),
];
/// ORFS uses one corner, which the reports call `default`.
const CORNER: &str = "typical";

/// Names of the reports of a stage that [`crate::design_report`] understands.
pub fn stage_reports(stage: &str) -> &'static [&'static str] {
    let stage = STAGES.iter().find(|(name, _)| *name == stage);
    stage.map_or(&[], |(_, reports)| reports)
}

/// Names of the other reports of a stage: those for [`crate::layout_overlays`] and
/// [`crate::sdc_audit`]. The voltages come in addition, see [`VOLTAGES`].
pub fn layout_reports(stage: &str) -> &'static [&'static str] {
    match stage {
        "route" => &[ROUTE_DRC, ROUTE_ANTENNAS],
        "finish" => &[SETUP_CHECKS],
        _ => &[],
    }
}

/// Files with voltages by the name of the net.
pub(crate) fn voltage_maps(reports: &Path) -> Result<Vec<(String, String)>> {
    let files = crate::layout::files(reports)?;
    let maps = files.iter().filter_map(|file| {
        let file = name(file);
        let net = file.strip_prefix(VOLTAGES)?.strip_suffix(".csv")?;
        Some((net.to_string(), file.clone()))
    });
    Ok(maps.collect())
}

/// Directory with the latest reports, their age, and the platform.
pub(crate) fn latest(work: &Path) -> Result<Option<(SystemTime, PathBuf, String)>> {
    let mut latest: Option<(SystemTime, PathBuf, String)> = None;
    for platform in directories(&work.join("reports"))? {
        for design in directories(&platform)? {
            for variant in directories(&design)? {
                let files = STAGES.iter().flat_map(|(_, reports)| *reports);
                let time = files.filter_map(|file| modified(&variant.join(file))).max();
                // Others are left from before the design or its PDK was changed.
                if let Some(time) = time
                    && latest.as_ref().is_none_or(|(known, ..)| *known < time)
                {
                    latest = Some((time, variant, name(&platform)));
                }
            }
        }
    }
    Ok(latest)
}

/// The latest reports of the stages that `is_wanted` accepts.
pub(crate) fn find(
    work: &Path,
    is_wanted: &dyn Fn(&str) -> bool,
    limits: PathLimits,
) -> Result<Option<Found>> {
    Ok(latest(work)?.map(|(modified, dir, platform)| {
        let (report, paths) = read_report(&dir, &platform, is_wanted, limits);
        Found {
            modified,
            report,
            paths,
        }
    }))
}

/// Reports of some stages that are worth keeping.
pub(crate) fn key_reports(work: &Path, nodes: &[String]) -> Result<Vec<PathBuf>> {
    let Some((_, dir, _)) = latest(work)? else {
        return Ok(vec![]);
    };
    let mut names = vec![METADATA];
    for (stage, files) in STAGES {
        if nodes.iter().any(|node| node == stage) {
            names.extend(files);
        }
        if stage == "route" && nodes.iter().any(|node| node == stage) {
            names.push(ROUTE_DRC);
        }
    }
    Ok(names.into_iter().map(|name| dir.join(name)).collect())
}

/// The critical paths in copies of the reports of a run, which are all in one directory. There is one list for each
/// report that has paths: those of the last stage come first, and of them the most detailed ones.
pub(crate) fn kept_paths(
    dir: &Path,
    platform: &str,
    limits: PathLimits,
) -> impl Iterator<Item = (&'static str, Vec<CriticalPath>)> {
    let units = units(metadata(dir).as_ref(), platform);
    let stages = STAGES.iter().rev();
    let files = stages.flat_map(|(stage, files)| files.iter().map(move |file| (*stage, *file)));
    files.filter_map(move |(stage, file)| {
        let path = dir.join(file);
        let paths = reported_paths(&read(&path)?, path, units);
        let paths = critical_paths(paths, limits);
        (!paths.is_empty()).then_some((stage, paths))
    })
}

fn metadata(dir: &Path) -> Option<Value> {
    serde_json::from_str(&read(&dir.join(METADATA))?).ok()
}

fn units(metadata: Option<&Value>, platform: &str) -> Units {
    Units {
        time_ns: match metadata {
            Some(metadata) => time_unit_ns(metadata),
            None => platform_time_unit_ns(platform),
        },
        capacitance_pf: capacitance_unit_pf(metadata.unwrap_or(&Value::Null), platform),
    }
}

fn reported_paths(report: &str, path: PathBuf, units: Units) -> Vec<ReportedPath> {
    let file = Rc::from(path);
    let found = sta::timing_paths(report).into_iter();
    let found = found.map(|path| ReportedPath {
        path,
        units,
        corner: Some(CORNER.into()),
        file: Rc::clone(&file),
    });
    found.collect()
}

fn read_report(
    dir: &Path,
    platform: &str,
    is_wanted: &dyn Fn(&str) -> bool,
    limits: PathLimits,
) -> (DesignReport, Vec<CriticalPath>) {
    let mut report = DesignReport {
        backend_id: "orfs".into(),
        ..DesignReport::default()
    };
    // Reports older than those of an earlier stage are left from a previous run.
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut current = None;
    for (stage, files) in STAGES.into_iter().filter(|(stage, _)| is_wanted(stage)) {
        let time = files.iter().filter_map(|f| modified(&dir.join(f))).max();
        if let Some(time) = time.filter(|time| *time >= newest) {
            newest = time;
            current = Some((stage, files));
        }
    }
    let Some((stage, files)) = current else {
        return (report, vec![]);
    };
    report.stage = Some(stage.into());

    let metadata = metadata(dir);
    let units = units(metadata.as_ref(), platform);
    // Those of an earlier run do not count.
    let reports = files.iter().filter(|file| **file != TIMING_REPORT);
    let written = reports.filter_map(|file| modified(&dir.join(file))).max();
    let is_current = modified(&dir.join(METADATA)) >= written;
    let metadata = metadata.filter(|_| is_current).unwrap_or_default();
    let mut drop = IrDrop::default();
    if stage == "finish" {
        drop.add_metrics(&metadata, "finish__");
    }
    let mut corner = corner_of_metrics(&metadata, stage);
    let mut paths = Vec::new();
    for file in files.iter().filter(|file| **file != SYNTH_STAT) {
        // The report with more paths is of no use if it was made for an earlier result.
        let path = dir.join(file);
        if *file == TIMING_REPORT && modified(&path) < modified(&dir.join(FINISH_REPORT)) {
            continue;
        }
        let Some(text) = read(&path) else { continue };
        // Not of several reports: they round the same path differently.
        if paths.is_empty() {
            paths = reported_paths(&text, path, units);
        }
        report.power = report.power.or_else(|| sta::power(&text));
        if *file != TIMING_REPORT {
            corner.fill(&text);
        }
        drop.add_report(&text);
    }
    let power = report.power.as_ref().and_then(|power| power.total_mw);
    corner.total_power_mw = power.or(corner.total_power_mw);
    report
        .sta_corners
        .extend(corner.summary(CORNER, units.time_ns));
    report.ir_drop = drop.summaries(|corner| match corner {
        "default" => CORNER.into(),
        corner => corner.into(),
    });
    let paths = critical_paths(paths, limits);
    report.critical_paths = timing(&paths);
    if let Some(text) = read(&dir.join(SYNTH_STAT)) {
        report.hierarchy_area = yosys::hierarchy_area(&text);
    }
    (report, paths)
}

/// Timing after a stage, in the time unit of the platform.
fn corner_of_metrics(metadata: &Value, stage: &str) -> Corner {
    let prefixes = METRIC_PREFIXES.iter().find(|(name, _)| *name == stage);
    let prefixes = prefixes.map_or(&[][..], |(_, prefixes)| prefixes);
    let metric = |name: &str| {
        let mut values = prefixes
            .iter()
            .map(|prefix| metadata.get(format!("{prefix}{name}")));
        values.find_map(|value| value?.as_f64())
    };
    Corner {
        setup_wns: metric("timing__setup__ws"),
        setup_tns: metric("timing__setup__tns"),
        hold_wns: metric("timing__hold__ws"),
        hold_tns: metric("timing__hold__tns"),
        max_slew_violations: metric("timing__drv__max_slew"),
        max_cap_violations: metric("timing__drv__max_cap"),
        total_power_mw: metric("power__total").map(|watts| watts * 1e3),
    }
}
