//! Reports of LibreLane: `runs/openhighway/55-openroad-stapostpnr/<corner>/max.rpt`

use openhighway_core::{DesignReport, Result};
use openhighway_workspace::parse_python_json;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::corners::{Corner, corner_in_report};
use crate::ir_drop::IrDrop;
use crate::{Found, PathLimits, ReportedPath, Units, critical_paths, directories, modified, name};
use crate::{read, sta, timing, yosys};

/// Liberty files of all PDKs that LibreLane supports use nanoseconds and picofarads.
const UNITS: Units = Units {
    time_ns: 1.0,
    capacitance_pf: 1.0,
};

/// Every run of a project replaces the one before.
pub(crate) const RUN_DIR: &str = "runs/openhighway";

/// Names of the reports of a step. They depend on the version of LibreLane.
pub(crate) const MAGIC_DRC: [&str; 2] = ["drc.magic.rpt", "drc_violations.magic.rpt"];
pub(crate) const KLAYOUT_DRC: [&str; 2] = ["drc.klayout.lyrdb", "drc_violations.klayout.xml"];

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
pub(crate) struct Step {
    number: u32,
    pub(crate) name: String,
    pub(crate) dir: PathBuf,
}

/// Steps of the last run in their order.
pub(crate) fn steps(run: &Path) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    for dir in directories(run)? {
        if let Some((number, step)) = name(&dir).split_once('-')
            && let Ok(number) = number.parse()
        {
            let name = step.to_string();
            steps.push(Step { number, name, dir });
        }
    }
    steps.sort_by_key(|step| step.number);
    Ok(steps)
}

/// The latest reports of the stages that `is_wanted` accepts.
pub(crate) fn find(
    work: &Path,
    is_wanted: &dyn Fn(&str) -> bool,
    limits: PathLimits,
) -> Result<Option<Found>> {
    let run = work.join(RUN_DIR);
    let mut steps = steps(&run)?;
    let stages: Vec<Option<String>> = steps.iter().map(|step| stage_of(&steps, step)).collect();
    let mut stages = stages.into_iter();
    // Those before the first stage prepare it.
    steps.retain(|_| {
        let stage = stages.next().flatten();
        stage.is_none_or(|stage| is_wanted(&stage))
    });
    let mut report = DesignReport {
        backend_id: "librelane".into(),
        ..DesignReport::default()
    };
    let mut times = Vec::new();
    let mut critical = Vec::new();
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
        let config = json(&run.join("resolved.json")).unwrap_or_default();
        let metrics = json(&step.dir.join("state_out.json"));
        let metrics = metrics.and_then(|mut state| state.get_mut("metrics").map(Value::take));
        let metrics = metrics.unwrap_or_default();
        let mut paths = Vec::new();
        for dir in &corners {
            let [setup, hold] = ["max.rpt", "min.rpt"].map(|file| {
                let text = read(&dir.join(file)).unwrap_or_default();
                (corner_in_report(&text), sta::timing_paths(&text))
            });
            let corner = if *dir == step.dir {
                let default = || config.get("DEFAULT_CORNER")?.as_str().map(String::from);
                setup.0.or_else(default).unwrap_or_else(|| "default".into())
            } else {
                name(dir)
            };
            report
                .sta_corners
                .extend(summary(dir, &corner, &metrics, [&setup.1, &hold.1]));
            for (file, found) in [("max.rpt", setup.1), ("min.rpt", hold.1)] {
                let file = Rc::from(dir.join(file));
                paths.extend(found.into_iter().map(|path| ReportedPath {
                    path,
                    units: UNITS,
                    corner: Some(corner.clone()),
                    file: Rc::clone(&file),
                }));
            }
        }
        // In the order of the configuration, which starts with the typical ones.
        let order = config.get("STA_CORNERS").and_then(Value::as_array);
        let order: Vec<&str> = order
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let position = |name: &str| order.iter().position(|corner| *corner == name);
        report.sta_corners.sort_by_cached_key(|corner| {
            let position = position(&corner.corner_name);
            (position.unwrap_or(order.len()), corner.corner_name.clone())
        });
        critical = critical_paths(paths, limits);
        report.critical_paths = timing(&critical);
        report.power = power(&config, &corners);
        break;
    }
    if let Some(drop) = ir_drop(&run, &steps) {
        report.ir_drop = drop.summaries(|corner| corner.into());
    }
    Ok(times.into_iter().max().map(|modified| Found {
        modified,
        report,
        paths: critical,
    }))
}

/// Reports of some stages that are worth keeping.
pub(crate) fn key_reports(work: &Path, nodes: &[String]) -> Result<Vec<PathBuf>> {
    let signoff = MAGIC_DRC.into_iter().chain(KLAYOUT_DRC);
    let signoff: Vec<&str> = signoff.chain(["lvs.netgen.rpt"]).collect();
    let run = work.join(RUN_DIR);
    let steps = steps(&run)?;
    let is_wanted = |step: &Step| {
        let stage = stage_of(&steps, step);
        stage.is_some_and(|stage| nodes.contains(&stage))
    };
    let mut reports = Vec::new();
    // The metrics are those of the last step.
    if steps.last().is_some_and(is_wanted) {
        reports.push(run.join("final/metrics.json"));
    }
    let mut timing = None;
    for step in steps.iter().filter(|step| is_wanted(step)) {
        if step.name.starts_with("yosys-synthesis") {
            reports.push(step.dir.join("reports/stat.rpt"));
        }
        for dir in [step.dir.join("reports"), step.dir.clone()] {
            reports.extend(signoff.iter().map(|name| dir.join(name)));
        }
        let summary = step.dir.join("summary.rpt");
        timing = modified(&summary).map(|_| summary).or(timing);
    }
    reports.extend(timing);
    Ok(reports)
}

/// Directories with the results of a timing step: one for each corner, or just its own.
fn corners(step: &Path) -> Result<Vec<PathBuf>> {
    let mut dirs = directories(step)?;
    dirs.push(step.into());
    dirs.retain(|dir| modified(&dir.join("max.rpt")).is_some());
    Ok(dirs)
}

fn json(path: &Path) -> Option<Value> {
    parse_python_json(&read(path)?).ok()
}

/// Timing and power of a corner: from the metrics of the step, or else from its reports.
fn summary(
    dir: &Path,
    name: &str,
    metrics: &Value,
    [setup, hold]: [&[sta::Path]; 2],
) -> Option<openhighway_core::StaCornerSummary> {
    let metric = |what: &str| metrics.get(format!("{what}__corner:{name}"))?.as_f64();
    // `nom_tt_025C_1v80: 5.65`, below a title.
    let reported = |file: &str| {
        let text = read(&dir.join(file))?;
        let mut lines = text.lines().rev();
        lines.find_map(|line| line.rsplit_once(':')?.1.trim().parse::<f64>().ok())
    };
    let worst = |paths: &[sta::Path]| paths.iter().map(|path| path.slack).reduce(f64::min);
    let corner = Corner {
        setup_wns: metric("timing__setup__ws")
            .or_else(|| reported("ws.max.rpt"))
            .or_else(|| worst(setup)),
        setup_tns: metric("timing__setup__tns").or_else(|| reported("tns.max.rpt")),
        hold_wns: metric("timing__hold__ws")
            .or_else(|| reported("ws.min.rpt"))
            .or_else(|| worst(hold)),
        hold_tns: metric("timing__hold__tns").or_else(|| reported("tns.min.rpt")),
        max_slew_violations: metric("design__max_slew_violation__count"),
        max_cap_violations: metric("design__max_cap_violation__count"),
        total_power_mw: read(&dir.join("power.rpt")).and_then(|text| sta::power(&text)?.total_mw),
    };
    corner.summary(name, UNITS.time_ns)
}

/// Voltage drop of the last step that has analyzed it.
fn ir_drop(run: &Path, steps: &[Step]) -> Option<IrDrop> {
    let mut steps = steps.iter().rev();
    let step = steps.find(|step| step.name.starts_with("openroad-irdrop"))?;
    let mut drop = IrDrop::default();
    let files = [
        step.dir.join("or_metrics_out.json"),
        run.join("final/metrics.json"),
    ];
    for file in files {
        if drop.is_empty()
            && let Some(metrics) = json(&file)
        {
            drop.add_metrics(&metrics, "");
        }
    }
    drop.add_report(&read(&step.dir.join("irdrop.rpt")).unwrap_or_default());
    Some(drop)
}

/// Power at the default corner. Unlike timing, the worst one would be misleading.
fn power(config: &Value, corners: &[PathBuf]) -> Option<openhighway_core::PowerBreakdown> {
    let default = config.get("DEFAULT_CORNER").and_then(Value::as_str);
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
