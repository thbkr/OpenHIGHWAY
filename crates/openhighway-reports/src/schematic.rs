//! Draws the critical paths cell by cell: what OpenSTA says about the delay of each one, where it is in the
//! layout, and which line of the sources it comes from.

use openhighway_core::{
    GateSymbolKind, PathSchematicsRequest, PathSchematicsResponse, Result, RunRecord,
    SchematicNetEdge, SchematicStageNode, TimingPath, TimingPathSchematic,
};
use openhighway_viz_core::LayoutStore;
use openhighway_workspace::{OUTPUTS_DIR, load_report_snapshot, load_runs, work_dir};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::layout::{files, latest_def, middle};
use crate::probe::Probe;
use crate::run_diff::find_run;
use crate::sta::{PathStage, data_path};
use crate::{CriticalPath, MAX_HOLD_PATHS, MAX_SETUP_PATHS, PathLimits, gate_symbol, latest_with};
use crate::{orfs, read, round, shown};

const DEFAULT_PATHS: usize = 12;
const MAX_PATHS: usize = 30;
/// A stage with at least this share of the delay is a bottleneck.
const BOTTLENECK_PCT: f64 = 20.0;

/// The cells of the critical paths of a project, from its latest results or from those of an earlier run.
/// Paths have the same order and ranks as in [`crate::design_report`]. Without results, this is empty and has
/// a warning. Fails with [`CoreError::NotFound`] if there is no such run. Blocking: the layout of a large design
/// takes several seconds.
pub fn path_schematics(
    workspace_root: &Path,
    layouts: &LayoutStore,
    request: &PathSchematicsRequest,
) -> Result<PathSchematicsResponse> {
    let project_id = &request.project_id;
    let run_id = request.run_id.as_deref().map(str::trim);
    let run_id = run_id.filter(|id| !id.is_empty());
    let max_paths = request.max_paths.unwrap_or(DEFAULT_PATHS);
    let max_paths = max_paths.clamp(1, MAX_PATHS);
    // At least those of a summary, which they are compared to.
    let limits = PathLimits {
        setup: max_paths.max(MAX_SETUP_PATHS),
        hold: max_paths.max(MAX_HOLD_PATHS),
    };
    let results = match run_id {
        Some(id) => Results::of_run(workspace_root, project_id, id, limits)?,
        None => Results::latest(workspace_root, project_id, limits)?,
    };
    let mut warnings = results.warnings;
    let work = workspace_root.join(work_dir(project_id));
    let probe = Probe::new(
        workspace_root,
        &work,
        results.layout,
        layouts,
        &mut warnings,
    );
    let mut reports = Reports::default();
    let chosen = choose(results.paths, max_paths).into_iter();
    let paths: Vec<_> = chosen
        .map(|path| match path {
            KnownPath::Reported(path) => {
                let stages = reports.stages(&path);
                let file = shown(workspace_root, &path.file);
                let schematic = TimingPathSchematic {
                    report_file: Some(file),
                    report_line: Some(path.line),
                    ..summary(&path.timing, &probe)
                };
                with_stages(schematic, &stages, &path, &probe)
            }
            KnownPath::Summary(timing) => summary(&timing, &probe),
        })
        .collect();
    let is_empty =
        |path: &&TimingPathSchematic| path.nodes.is_empty() && path.report_file.is_some();
    let without_cells = paths.iter().filter(is_empty).count();
    if without_cells > 0 {
        warnings.push(format!(
            "The reports do not list the cells of {without_cells} paths"
        ));
    }
    Ok(PathSchematicsResponse {
        project_id: project_id.clone(),
        run_id: run_id.map(String::from),
        stage: results.stage,
        layout_document: probe.layout,
        paths,
        warnings,
    })
}

enum KnownPath {
    Reported(CriticalPath),
    /// All that was kept of it.
    Summary(TimingPath),
}

impl KnownPath {
    fn timing(&self) -> &TimingPath {
        match self {
            Self::Reported(path) => &path.timing,
            Self::Summary(timing) => timing,
        }
    }
}

/// What is known about the paths of a run.
#[derive(Default)]
struct Results {
    stage: Option<String>,
    paths: Vec<KnownPath>,
    /// As a path in the workspace.
    layout: Option<String>,
    warnings: Vec<String>,
}

impl Results {
    fn latest(root: &Path, project_id: &str, limits: PathLimits) -> Result<Self> {
        let found = latest_with(&root.join(work_dir(project_id)), limits)?;
        let (stage, paths) = match found {
            Some(found) => (found.report.stage, found.paths),
            None => (None, vec![]),
        };
        let mut warnings = Vec::new();
        if paths.is_empty() {
            warnings.push(match &stage {
                Some(stage) => format!(
                    "The reports of stage {stage} have no timing paths. Run the flow further, or check the constraints"
                ),
                None => "There are no timing reports yet. Run the flow first".into(),
            });
        }
        Ok(Self {
            stage,
            paths: paths.into_iter().map(KnownPath::Reported).collect(),
            layout: latest_def(root, project_id)?,
            warnings,
        })
    }

    fn of_run(root: &Path, project_id: &str, run_id: &str, limits: PathLimits) -> Result<Self> {
        let runs = load_runs(root, project_id)?;
        let run = find_run(&runs, run_id)?;
        let summary = load_report_snapshot(root, project_id, run_id)?;
        // The results of the last run are still in place, and so may be those of an earlier one if all later
        // runs have failed.
        let found = latest_with(&root.join(work_dir(project_id)), limits)?;
        let is_last = runs.last().is_some_and(|last| last.run_id == run_id);
        let is_own = |modified: SystemTime, paths: &[CriticalPath]| match &summary {
            Some(summary) => is_same(&summary.critical_paths, paths),
            None => is_last && modified >= SystemTime::from(run.started_at),
        };
        if let Some(found) = found.filter(|found| is_own(found.modified, &found.paths))
            && !found.paths.is_empty()
        {
            let layout = latest_def(root, project_id)?;
            return Ok(Self {
                stage: found.report.stage,
                paths: found.paths.into_iter().map(KnownPath::Reported).collect(),
                layout: layout.or_else(|| run.layout_snapshot_path.clone()),
                warnings: vec![],
            });
        }

        let outputs = root.join(OUTPUTS_DIR).join(run_id);
        let layout = kept_layout(root, &outputs, run)?;
        let mut kept = match run.backend_id == "orfs" {
            true => Some(orfs::kept_paths(&outputs, &run.pdk, limits)),
            false => None,
        };
        // A report may have been left from an earlier run when it was copied.
        let fits = |paths: &[CriticalPath]| match &summary {
            Some(summary) => is_same(&summary.critical_paths, paths),
            None => true,
        };
        let kept = kept.as_mut().and_then(|k| k.find(|(_, p)| fits(p)));
        if let Some((stage, paths)) = kept {
            return Ok(Self {
                stage: Some(stage.into()),
                paths: paths.into_iter().map(KnownPath::Reported).collect(),
                layout,
                warnings: vec![],
            });
        }

        let (stage, paths) = match summary {
            Some(summary) => (summary.stage, summary.critical_paths),
            None => (None, vec![]),
        };
        let warning = match paths.is_empty() {
            true => format!("No timing paths were kept of run {run_id}"),
            false => format!(
                "Only a summary of the timing reports was kept of run {run_id}, so its paths are shown without their cells"
            ),
        };
        Ok(Self {
            stage,
            paths: paths.into_iter().map(KnownPath::Summary).collect(),
            layout,
            warnings: vec![warning],
        })
    }
}

/// Whether these are the paths of a summary, which has no more than [`crate::design_report`].
fn is_same(summary: &[TimingPath], paths: &[CriticalPath]) -> bool {
    let limit = |kind: &str| match kind {
        "setup" => MAX_SETUP_PATHS,
        _ => MAX_HOLD_PATHS,
    };
    let paths = paths.iter().map(|path| &path.timing);
    let paths: Vec<&TimingPath> = paths
        .filter(|path| path.rank as usize <= limit(&path.path_type))
        .collect();
    summary.len() == paths.len()
        && summary.iter().zip(paths).all(|(a, b)| {
            (&a.path_type, &a.startpoint, &a.endpoint) == (&b.path_type, &b.startpoint, &b.endpoint)
                // Numbers may change a little in a file.
                && (a.slack_ns - b.slack_ns).abs() < 1e-9
        })
}

/// The layout that was kept of a run. A DEF is better, because it has the names of the cells.
fn kept_layout(root: &Path, outputs: &Path, run: &RunRecord) -> Result<Option<String>> {
    let is_def = |file: &PathBuf| file.extension().is_some_and(|e| e == "def");
    // They are named after the number of their stage.
    let def = files(outputs)?.into_iter().rfind(is_def);
    Ok(def
        .map(|def| shown(root, &def))
        .or_else(|| run.layout_snapshot_path.clone()))
}

/// The most critical paths of both kinds. A third of them are for hold, unless one kind has fewer.
fn choose(paths: Vec<KnownPath>, max_paths: usize) -> Vec<KnownPath> {
    let (mut setup, mut hold): (Vec<_>, Vec<_>) = paths
        .into_iter()
        .partition(|path| path.timing().path_type == "setup");
    let share = (max_paths / 3).max(max_paths.saturating_sub(setup.len()));
    hold.truncate(share);
    setup.truncate(max_paths - hold.len());
    setup.extend(hold);
    setup
}

/// Texts of reports, which several paths share.
#[derive(Default)]
struct Reports(HashMap<Rc<Path>, String>);

impl Reports {
    fn stages(&mut self, path: &CriticalPath) -> Vec<PathStage> {
        let text = self.0.entry(Rc::clone(&path.file));
        let text = text.or_insert_with(|| read(&path.file).unwrap_or_default());
        data_path(text, path.line)
    }
}

/// A path without its cells.
fn summary(timing: &TimingPath, probe: &Probe) -> TimingPathSchematic {
    TimingPathSchematic {
        path_id: format!("{}-{}", timing.path_type, timing.rank),
        rank: timing.rank,
        path_type: timing.path_type.clone(),
        startpoint: timing.startpoint.clone(),
        endpoint: timing.endpoint.clone(),
        clock_group: timing.clock_group.clone(),
        corner: timing.corner.clone(),
        slack_ns: timing.slack_ns,
        arrival_ns: timing.arrival_ns,
        required_ns: timing.required_ns,
        data_path_delay_ns: 0.0,
        logic_levels: timing.logic_levels.unwrap_or(0),
        report_file: None,
        report_line: None,
        layout_document: probe.layout.clone(),
        nodes: vec![],
        edges: vec![],
    }
}

fn with_stages(
    path: TimingPathSchematic,
    stages: &[PathStage],
    reported: &CriticalPath,
    probe: &Probe,
) -> TimingPathSchematic {
    let units = reported.units;
    let ns = |time: f64| round(time * units.time_ns);
    let pf = |capacitance: f64| round(capacitance * units.capacitance_pf);
    let mut nodes: Vec<SchematicStageNode> = Vec::new();
    for (index, stage) in (0..).zip(stages) {
        let last = stage.last();
        let (input, output) = (stage.input.as_ref(), stage.output.as_ref());
        let name = last.instance.as_ref().unwrap_or(&last.pin);
        let net = output.and_then(|pin| pin.net.as_deref());
        let source = probe.rtl(name, net);
        let is_port = last.instance.is_none();
        let pin_name = |pin: &crate::sta::PathPin| (!is_port).then(|| pin.pin.clone());
        nodes.push(SchematicStageNode {
            index,
            instance_name: name.clone(),
            cell_type: last.cell.clone(),
            symbol: match last.cell.as_str() {
                "in" if is_port => GateSymbolKind::PortIn,
                "out" if is_port => GateSymbolKind::PortOut,
                // Of a port for both directions, the path only uses one.
                _ if is_port && index == 0 => GateSymbolKind::PortIn,
                _ if is_port => GateSymbolKind::PortOut,
                cell => match gate_symbol(cell) {
                    GateSymbolKind::Combo if probe.is_macro(name) => GateSymbolKind::Macro,
                    symbol => symbol,
                },
            },
            input_pin: input.and_then(pin_name),
            output_pin: output.and_then(pin_name),
            transition: Some(if last.is_rising { "rise" } else { "fall" }.into()),
            cell_delay_ns: output.map_or(0.0, |pin| ns(pin.delay)),
            // The wire to the first cell is part of the clock tree.
            net_delay_ns: input.filter(|_| index > 0).map_or(0.0, |pin| ns(pin.delay)),
            arrival_ns: ns(last.time),
            slew_ns: last.slew.map(ns),
            cap_pf: last.cap.map(pf),
            fanout: last.fanout,
            delay_share_pct: 0.0,
            is_bottleneck: false,
            layout_bounds_um: probe.bounds_um(name),
            rtl_file: source.as_ref().map(|source| source.file.clone()),
            rtl_line: source.map(|source| source.line),
        });
    }
    let data_path_delay_ns = add_shares(&mut nodes);
    let edges = nodes
        .windows(2)
        .zip(stages.windows(2))
        .map(|(nodes, stages)| edge(nodes, stages, ns));
    TimingPathSchematic {
        data_path_delay_ns,
        edges: edges.collect(),
        nodes,
        ..path
    }
}

/// The wire between two cells.
fn edge(
    nodes: &[SchematicStageNode],
    stages: &[PathStage],
    ns: impl Fn(f64) -> f64,
) -> SchematicNetEdge {
    let (from, to) = (&nodes[0], &nodes[1]);
    let driver = stages[0].last();
    let pin = || match &driver.instance {
        Some(instance) => format!("{instance}/{}", driver.pin),
        None => driver.pin.clone(),
    };
    let places = from.layout_bounds_um.zip(to.layout_bounds_um);
    let receiver = stages[1].input.as_ref();
    SchematicNetEdge {
        from_index: from.index,
        to_index: to.index,
        net_name: driver.net.clone().unwrap_or_else(pin),
        net_delay_ns: to.net_delay_ns,
        fanout: from.fanout,
        cap_pf: from.cap_pf,
        // At the end of the wire, if the report tells.
        slew_ns: receiver.and_then(|pin| pin.slew).map(ns).or(from.slew_ns),
        manhattan_um: places.map(|(from, to)| {
            let (from, to) = (middle(&from), middle(&to));
            round((from[0] - to[0]).abs() + (from[1] - to[1]).abs())
        }),
    }
}

/// Tells how much each cell adds to the delay of a path, and which ones add the most. Gives the whole delay.
fn add_shares(nodes: &mut [SchematicStageNode]) -> f64 {
    let own = |node: &SchematicStageNode| node.cell_delay_ns + node.net_delay_ns;
    let mut total = round(nodes.iter().map(own).sum());
    if total <= 0.0
        && let [first, .., last] = nodes
    {
        total = round(last.arrival_ns - first.arrival_ns).max(0.0);
    }
    if total <= 0.0 {
        return 0.0;
    }
    for node in nodes.iter_mut() {
        let share = (own(node) / total * 100.0).clamp(0.0, 100.0);
        node.delay_share_pct = (share * 100.0).round() / 100.0;
        node.is_bottleneck = share >= BOTTLENECK_PCT;
    }
    if nodes.len() >= 2 && !nodes.iter().any(|node| node.is_bottleneck) {
        let most = nodes.iter_mut().max_by(|a, b| own(a).total_cmp(&own(b)));
        most.expect("not empty").is_bottleneck = true;
    }
    total
}

#[cfg(test)]
mod tests;
