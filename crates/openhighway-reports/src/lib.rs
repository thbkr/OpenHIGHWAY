//! Reads the timing, power and synthesis reports that a flow left in the run directory of a
//! project, for every front end:
//!
//! - [`design_report`]: finds the latest reports of ORFS or LibreLane, and sums them up.
//! - [`run_report`]: the same for an earlier run, as it was kept with the history.
//! - [`netlist_summary`]: tells what the netlist after synthesis consists of.
//! - [`analog_op_report`]: the operating point of every transistor of an analog circuit.
//! - [`key_reports`]: the files that are worth keeping of a run.
//! - [`path_schematics`]: every cell of the critical paths, with its place in the layout and in the sources.
//! - [`module_schematic`]: the cells of a module after synthesis, and how they are connected.
//! - [`layout_overlays`] and [`inspect_layout_point`]: what the reports say about places of a layout.
//! - [`pick_layout_3d`]: what is at a pixel of the three-dimensional view.
//! - [`ir_drop_summaries`] and [`ir_drop_heatmap`]: what OpenROAD says about the voltage drop in supply nets.
//! - [`sdc_audit`]: what the timing constraints of a project miss.
//! - [`drc`]: parsers for violations of design rules.
//! - [`ngspice`]: parsers for the output of ngspice.
//! - [`sta`]: parsers for the output of OpenSTA.
//! - [`yosys`]: a parser for the output of the Yosys command `stat`.

mod corners;
mod devices;
pub mod drc;
mod gates;
mod ir_drop;
mod layout;
mod librelane;
mod module_schematic;
mod netlist;
pub mod ngspice;
mod orfs;
mod pdk_cells;
mod probe;
mod run_diff;
mod schematic;
mod setup;
pub mod sta;
mod units;
pub mod yosys;

use openhighway_core::{DesignReport, Result, TimingPath};
use openhighway_workspace::{load_report_snapshot, work_dir};
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

pub use devices::{
    DEVICE_PARAMETERS, DEVICE_TABLE, DeviceTable, analog_op_report, parse_device_table,
};
pub use gates::gate_symbol;
pub use ir_drop::ir_drop_summaries;
pub use layout::{inspect_layout_point, ir_drop_heatmap, layout_overlays, pick_layout_3d};
pub use module_schematic::module_schematic;
pub use netlist::netlist_summary;
pub use openhighway_rtl::platform_time_unit_ns;
pub use orfs::{
    SETUP_CHECKS as ORFS_SETUP_CHECKS, TIMING_REPORT as ORFS_TIMING_REPORT,
    VOLTAGES as ORFS_VOLTAGES, layout_reports as orfs_layout_reports,
    stage_reports as orfs_stage_reports,
};
pub use pdk_cells::is_manufacturable;
pub use run_diff::diff_runs;
pub use schematic::path_schematics;
pub use setup::{sdc_audit, setup_checks};
pub use units::time_unit_ns;

pub const MAX_SETUP_PATHS: usize = 10;
pub const MAX_HOLD_PATHS: usize = 5;

/// Timing, power and area of the latest results of a project. Empty if there are none yet.
pub fn design_report(workspace_root: &Path, project_id: &str) -> Result<DesignReport> {
    let latest = latest(&workspace_root.join(work_dir(project_id)))?;
    let report = latest.map(|f| f.report).unwrap_or_default();
    Ok(DesignReport {
        project_id: project_id.into(),
        ..report
    })
}

/// The design report that was kept of a run. If there is none, or if no run is given, this is the latest one
/// of the project.
pub fn run_report(
    workspace_root: &Path,
    project_id: &str,
    run_id: Option<&str>,
) -> Result<DesignReport> {
    let run_id = run_id.map(str::trim).filter(|id| !id.is_empty());
    let kept = run_id.map(|id| load_report_snapshot(workspace_root, project_id, id));
    match kept.transpose()?.flatten() {
        Some(report) => Ok(report),
        None => design_report(workspace_root, project_id),
    }
}

/// Timing, power and area after some stages of a backend, which are those that a run has reached. Others may
/// have reports of earlier runs. None if there are no reports, or if the backend has none of this kind.
pub fn stages_report(
    workspace_root: &Path,
    project_id: &str,
    backend_id: &str,
    nodes: &[String],
) -> Result<Option<DesignReport>> {
    let work = workspace_root.join(work_dir(project_id));
    let is_wanted = |stage: &str| nodes.iter().any(|node| node == stage);
    let found = match backend_id {
        "orfs" => orfs::find(&work, &is_wanted, PathLimits::default())?,
        "librelane" => librelane::find(&work, &is_wanted, PathLimits::default())?,
        _ => None,
    };
    let report = found.map(|found| found.report);
    Ok(report
        .filter(|report| report.stage.is_some())
        .map(|report| DesignReport {
            project_id: project_id.into(),
            ..report
        }))
}

/// A project may have been moved from one backend to the other. The latest results count.
fn latest(work: &Path) -> Result<Option<Found>> {
    latest_with(work, PathLimits::default())
}

fn latest_with(work: &Path, limits: PathLimits) -> Result<Option<Found>> {
    let found = [
        orfs::find(work, &|_| true, limits)?,
        librelane::find(work, &|_| true, limits)?,
    ];
    Ok(found.into_iter().flatten().max_by_key(|f| f.modified))
}

/// Metrics and reports of the given stages that people want to keep, if the backend has any. Some
/// may not exist.
pub fn key_reports(work: &Path, backend_id: &str, nodes: &[String]) -> Result<Vec<PathBuf>> {
    match backend_id {
        "orfs" => orfs::key_reports(work, nodes),
        "librelane" => librelane::key_reports(work, nodes),
        _ => Ok(vec![]),
    }
}

/// What a backend left.
struct Found {
    modified: SystemTime,
    report: DesignReport,
    /// More about the critical paths of the report, in the same order.
    paths: Vec<CriticalPath>,
}

/// How many critical paths of each kind are wanted.
#[derive(Debug, Clone, Copy)]
struct PathLimits {
    setup: usize,
    hold: usize,
}

impl Default for PathLimits {
    /// Those of [`design_report`].
    fn default() -> Self {
        Self {
            setup: MAX_SETUP_PATHS,
            hold: MAX_HOLD_PATHS,
        }
    }
}

/// Units of a report.
#[derive(Debug, Clone, Copy)]
struct Units {
    time_ns: f64,
    capacitance_pf: f64,
}

/// A path that a flow reported.
struct ReportedPath {
    path: sta::Path,
    units: Units,
    corner: Option<String>,
    /// The report.
    file: Rc<Path>,
}

struct CriticalPath {
    timing: TimingPath,
    /// Cells in signal order.
    cells: Vec<String>,
    /// The report, and where the path starts in it.
    file: Rc<Path>,
    line: u32,
    units: Units,
}

/// The most critical paths, setup first. Each kind is ranked on its own, the worst slack first.
fn critical_paths(mut paths: Vec<ReportedPath>, limits: PathLimits) -> Vec<CriticalPath> {
    let slack = |reported: &ReportedPath| reported.path.slack * reported.units.time_ns;
    paths.sort_by(|a, b| slack(a).partial_cmp(&slack(b)).unwrap_or(Ordering::Equal));
    let mut critical = Vec::new();
    for (kind, name, limit) in [("max", "setup", limits.setup), ("min", "hold", limits.hold)] {
        // The same path may be listed for several corners. The worst one counts.
        let mut seen = HashSet::new();
        let own = paths.iter().filter(|ReportedPath { path, .. }| {
            path.path_type == kind && seen.insert((&path.startpoint, &path.endpoint))
        });
        for (rank, reported) in (1..).zip(own.take(limit)) {
            let ReportedPath { path, units, .. } = reported;
            let unit = units.time_ns;
            let ns = |time: f64| Some(round(time * unit)).filter(|t| t.is_finite());
            let timing = TimingPath {
                rank,
                path_type: name.into(),
                startpoint: path.startpoint.clone(),
                endpoint: path.endpoint.clone(),
                clock_group: Some(path.group.clone()).filter(|g| !g.is_empty()),
                corner: reported.corner.clone(),
                slack_ns: round(path.slack * unit),
                arrival_ns: ns(path.arrival),
                required_ns: ns(path.required),
                logic_levels: Some(path.logic_levels()),
            };
            critical.push(CriticalPath {
                timing,
                cells: path.instances.clone(),
                file: Rc::clone(&reported.file),
                line: path.line,
                units: *units,
            });
        }
    }
    critical
}

fn timing(paths: &[CriticalPath]) -> Vec<TimingPath> {
    paths.iter().map(|path| path.timing.clone()).collect()
}

/// Removes the noise that changing the unit adds to a number, such as 0.30000000000000004.
fn round(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// Reports are ASCII, except for names that come from a design.
fn read(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn modified(path: &Path) -> Option<SystemTime> {
    let metadata = path.metadata().ok()?;
    // Interrupted tools leave empty files.
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    metadata.modified().ok()
}

/// Directories inside a directory, by name. Empty if there is no such directory.
fn directories(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(vec![]);
        }
        Err(e) => return Err(e.into()),
    };
    // Entries may disappear while a flow is running.
    let is_dir = |path: &PathBuf| path.metadata().as_ref().is_ok_and(Metadata::is_dir);
    let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(is_dir).collect();
    found.sort();
    Ok(found)
}

/// A file as in all responses: relative to the workspace, with `/`.
fn shown(root: &Path, file: &Path) -> String {
    let inside = file.strip_prefix(root).unwrap_or(file);
    let parts = inside.iter().map(|part| part.to_string_lossy());
    parts.collect::<Vec<_>>().join("/")
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default();
    name.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests;
