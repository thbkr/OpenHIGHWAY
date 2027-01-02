//! Finds the files that a flow left about its layout.

use openhighway_core::{Result, StageCheckpoint};
use openhighway_workspace::{stage_checkpoints, work_dir};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::DrcTool;
use crate::{librelane, modified, name, orfs};

#[derive(Debug, Default)]
pub(super) struct Artifacts {
    /// Path of the layout in the workspace.
    pub(super) def: Option<String>,
    pub(super) drc: Vec<(DrcTool, PathBuf)>,
    /// Report of `check_antennas`.
    pub(super) antennas: Option<PathBuf>,
    /// Voltages on supply nets by the name of the net.
    pub(super) voltages: Vec<(String, PathBuf)>,
}

impl Artifacts {
    /// Those of the backend that left the latest reports, or of the analog tools.
    pub(super) fn find(
        workspace_root: &Path,
        project_id: &str,
        backend: Option<&str>,
    ) -> Result<Self> {
        let work = workspace_root.join(work_dir(project_id));
        let mut artifacts = Self {
            def: latest_def(workspace_root, project_id)?,
            ..Self::default()
        };
        match backend {
            Some("orfs") => artifacts.add_orfs(&work)?,
            Some("librelane") => artifacts.add_librelane(&work)?,
            _ => {}
        }
        let analog = work.join("analog-verify/drc.rpt");
        if modified(&analog).is_some() {
            artifacts.drc.push((DrcTool::Magic, analog));
        }
        Ok(artifacts)
    }

    fn add_orfs(&mut self, work: &Path) -> Result<()> {
        let Some((_, reports, _)) = orfs::latest(work)? else {
            return Ok(());
        };
        // `reports/<platform>/<design>/<variant>`, next to `results/<platform>/<design>/<variant>`.
        let inside = reports.strip_prefix(work.join("reports"));
        let results = inside.map(|inside| work.join("results").join(inside));
        let time = |file: &str| modified(&results.as_ref().ok()?.join(file));
        // Reports that are older than the input of a stage are left from an earlier run.
        let current = |file: &str, input: Option<SystemTime>| {
            let path = reports.join(file);
            let time = modified(&path)?;
            input.is_none_or(|input| input <= time).then_some(path)
        };
        let clocked = time("4_cts.odb");
        let violations = current(orfs::ROUTE_DRC, clocked);
        self.drc
            .extend(violations.map(|path| (DrcTool::Router, path)));
        self.antennas = current(orfs::ROUTE_ANTENNAS, clocked);
        let routed = time("5_route.odb");
        for (net, file) in orfs::voltage_maps(&reports)? {
            self.voltages
                .extend(current(&file, routed).map(|path| (net, path)));
        }
        Ok(())
    }

    fn add_librelane(&mut self, work: &Path) -> Result<()> {
        let steps = librelane::steps(&work.join(librelane::RUN_DIR))?;
        // Steps may be repeated. The last one counts.
        let last = |part: &str| steps.iter().rev().find(|step| step.name.contains(part));
        if let Some(routing) = last("openroad-detailedrouting") {
            let files = files(&routing.dir)?;
            let report = files
                .into_iter()
                .find(|f| f.extension().is_some_and(|e| e == "drc"));
            self.drc.extend(report.map(|path| (DrcTool::Router, path)));
        }
        for (tool, step, names) in [
            (DrcTool::Magic, "magic-drc", librelane::MAGIC_DRC),
            (DrcTool::KLayout, "klayout-drc", librelane::KLAYOUT_DRC),
        ] {
            let Some(step) = last(step) else { continue };
            let paths = names.map(|n| [step.dir.join("reports").join(n), step.dir.join(n)]);
            let mut paths = paths.into_iter().flatten();
            let report = paths.find(|path| modified(path).is_some());
            self.drc.extend(report.map(|path| (tool, path)));
        }
        // There is one before the routing, whose violations have been fixed since.
        if let Some(step) = last("openroad-checkantennas") {
            let paths = ["reports/antenna.rpt", "antenna.rpt"].map(|name| step.dir.join(name));
            self.antennas = paths.into_iter().find(|path| modified(path).is_some());
        }
        if let Some(step) = last("openroad-irdrop") {
            for file in files(&step.dir)? {
                let net = name(&file);
                let net = net
                    .strip_prefix("net-")
                    .and_then(|n| n.strip_suffix(".csv"));
                if let Some(net) = net {
                    self.voltages.push((net.into(), file.clone()));
                }
            }
        }
        Ok(())
    }
}

/// Files in a directory with content, by name.
pub(crate) fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(vec![]);
    };
    let paths = entries.flatten().map(|entry| entry.path());
    let mut files: Vec<PathBuf> = paths.filter(|path| modified(path).is_some()).collect();
    files.sort();
    Ok(files)
}

/// The layout of the last stage that was reached, as a path in the workspace.
pub(super) fn latest_def(workspace_root: &Path, project_id: &str) -> Result<Option<String>> {
    let stages = stage_checkpoints(workspace_root, project_id)?;
    Ok(latest_stage(workspace_root, stages).and_then(|stage| stage.def_path))
}

fn latest_stage(root: &Path, stages: Vec<StageCheckpoint>) -> Option<StageCheckpoint> {
    // Layouts older than that of an earlier stage are left from a previous run.
    let mut latest: Option<(SystemTime, StageCheckpoint)> = None;
    for stage in stages {
        let time = stage
            .def_path
            .as_ref()
            .and_then(|def| modified(&root.join(def)));
        if let Some(time) = time
            && latest.as_ref().is_none_or(|(known, _)| *known <= time)
        {
            latest = Some((time, stage));
        }
    }
    latest.map(|(_, stage)| stage)
}
