//! Reports of LibreLane: `runs/openhighway/55-openroad-stapostpnr/<corner>/max.rpt`

use openhighway_core::{DesignReport, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::{Found, critical_paths, directories, modified, name, read, sta, yosys};

/// Liberty files of all PDKs that LibreLane supports use nanoseconds.
const TIME_UNIT_NS: f64 = 1.0;

/// Stage of a flow by a part of the name of its steps, the latest first.
const STAGES: [(&str, &str); 7] = [
    ("stapostpnr", "signoff"),
    ("detailedrouting", "route"),
    ("globalrouting", "route"),
    ("openroad-cts", "cts"),
    ("placement", "place"),
    ("openroad-floorplan", "floorplan"),
    ("yosys-synthesis", "synth"),
];

/// A numbered directory, such as `12-openroad-staprepnr`.
struct Step {
    number: u32,
    name: String,
    dir: PathBuf,
}

pub(crate) fn find(work: &Path) -> Result<Option<Found>> {
    let mut steps = Vec::new();
    let run = work.join("runs/openhighway");
    for dir in directories(&run)? {
        if let Some((number, step)) = name(&dir).split_once('-')
            && let Ok(number) = number.parse()
        {
            let name = step.to_string();
            steps.push(Step { number, name, dir });
        }
    }
    steps.sort_by_key(|step| step.number);

    let mut report = DesignReport {
        backend_id: "librelane".into(),
        ..DesignReport::default()
    };
    let mut times = Vec::new();
    // Steps may be repeated. The last one that has a report counts.
    let stat = steps.iter().rev().find_map(|step| {
        let path = step.dir.join("reports/stat.rpt");
        let is_synthesis = step.name.starts_with("yosys-synthesis");
        Some((
            step,
            modified(&path).filter(|_| is_synthesis)?,
            read(&path)?,
        ))
    });
    if let Some((step, time, text)) = stat {
        report.hierarchy_area = yosys::hierarchy_area(&text);
        report.stage = stage_of(&steps, step);
        times.push(time);
    }
    for step in steps.iter().rev() {
        if !step.name.starts_with("openroad-sta") {
            continue;
        }
        let corners = corners(&step.dir)?;
        let Some(time) = corners
            .iter()
            .filter_map(|c| modified(&c.join("max.rpt")))
            .max()
        else {
            continue;
        };
        times.push(time);
        report.stage = stage_of(&steps, step);
        let mut paths = Vec::new();
        for corner in &corners {
            for file in ["max.rpt", "min.rpt"] {
                let text = read(&corner.join(file)).unwrap_or_default();
                let found = sta::timing_paths(&text).into_iter();
                paths.extend(found.map(|path| (path, TIME_UNIT_NS)));
            }
        }
        report.critical_paths = critical_paths(paths);
        report.power = power(&run, &corners);
        break;
    }
    Ok(times
        .into_iter()
        .max()
        .map(|modified| Found { modified, report }))
}

/// Directories with the results of a timing step: one for each corner, or just its own.
fn corners(step: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = directories(step)?;
    dirs.push(step.into());
    dirs.retain(|dir| modified(&dir.join("max.rpt")).is_some());
    Ok(dirs)
}

/// Power at the default corner. Unlike timing, the worst one would be misleading.
fn power(run: &Path, corners: &[PathBuf]) -> Option<openhighway_core::PowerBreakdown> {
    let config = read(&run.join("resolved.json"));
    let config = config.and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let default = config
        .as_ref()
        .and_then(|c| c.get("DEFAULT_CORNER")?.as_str());
    let is_default = |corner: &&PathBuf| Some(name(corner).as_str()) == default;
    let is_typical = |corner: &&PathBuf| name(corner).starts_with("nom_tt");
    let corner = corners.iter().find(is_default);
    let corner = corner.or_else(|| corners.iter().find(is_typical));
    let corner = corner.or(corners.first())?;
    sta::power(&read(&corner.join("power.rpt"))?)
}

/// The stage that was reached with a step.
fn stage_of(steps: &[Step], step: &Step) -> Option<String> {
    let done = steps.iter().filter(|s| s.number <= step.number);
    let stages = done.filter_map(|s| {
        let position = STAGES.iter().position(|(part, _)| s.name.contains(part))?;
        // The placement of I/O pins and of macros takes place before that of the cells.
        let is_early = s.name.contains("ioplacement") || s.name.contains("macroplacement");
        (!is_early).then_some(position)
    });
    stages.min().map(|position| STAGES[position].1.into())
}
