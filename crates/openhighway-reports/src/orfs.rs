//! Reports of ORFS: `reports/<platform>/<design>/<variant>/6_finish.rpt`

use openhighway_core::{DesignReport, Result};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::{Found, critical_paths, directories, modified, name, platform_time_unit_ns, read};
use crate::{sta, time_unit_ns, yosys};

/// Written by our ORFS backend after the last stage. The reports of ORFS itself have only the worst
/// path of each kind.
pub const TIMING_REPORT: &str = "6_openhighway_timing.rpt";
const FINISH_REPORT: &str = "6_finish.rpt";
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

/// Names of the reports of a stage that [`crate::design_report`] understands.
pub fn stage_reports(stage: &str) -> &'static [&'static str] {
    let stage = STAGES.iter().find(|(name, _)| *name == stage);
    stage.map_or(&[], |(_, reports)| reports)
}

/// Directory with the latest reports, their age, and the platform.
fn latest(work: &Path) -> Result<Option<(SystemTime, PathBuf, String)>> {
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

pub(crate) fn find(work: &Path) -> Result<Option<Found>> {
    Ok(latest(work)?.map(|(modified, dir, platform)| Found {
        modified,
        report: read_report(&dir, &platform),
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
            names.push("5_route_drc.rpt");
        }
    }
    Ok(names.into_iter().map(|name| dir.join(name)).collect())
}

fn read_report(dir: &Path, platform: &str) -> DesignReport {
    let mut report = DesignReport {
        backend_id: "orfs".into(),
        ..DesignReport::default()
    };
    // Reports older than those of an earlier stage are left from a previous run.
    let mut newest = SystemTime::UNIX_EPOCH;
    let mut current = None;
    for (stage, files) in STAGES {
        let time = files.iter().filter_map(|f| modified(&dir.join(f))).max();
        if let Some(time) = time.filter(|time| *time >= newest) {
            newest = time;
            current = Some((stage, files));
        }
    }
    let Some((stage, files)) = current else {
        return report;
    };
    report.stage = Some(stage.into());

    let metadata = read(&dir.join(METADATA));
    let metadata = metadata.and_then(|text| serde_json::from_str(&text).ok());
    let unit = metadata.map_or_else(|| platform_time_unit_ns(platform), |m| time_unit_ns(&m));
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
            paths = sta::timing_paths(&text);
        }
        report.power = report.power.or_else(|| sta::power(&text));
    }
    let paths = paths.into_iter().map(|path| (path, unit)).collect();
    report.critical_paths = critical_paths(paths);
    if let Some(text) = read(&dir.join(SYNTH_STAT)) {
        report.hierarchy_area = yosys::hierarchy_area(&text);
    }
    report
}
