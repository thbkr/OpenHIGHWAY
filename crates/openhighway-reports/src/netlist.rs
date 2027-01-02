//! Sums up the netlist that synthesis leaves, before there is any layout.

use openhighway_core::{CellTypeCount, NetlistPortInfo, NetlistSummary, Result};
use openhighway_rtl::module_ports;
use openhighway_workspace::{Workspace, parse_python_json, work_dir};
use serde_json::Value;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::orfs::{self, SYNTH_STAT};
use crate::pdk_cells::CellCategories;
use crate::yosys::{self, Statistics};
use crate::{directories, librelane, modified, name, read};

/// Netlists of ORFS, whose names depend on its version.
pub(crate) const ORFS_NETLISTS: [&str; 3] = ["1_synth.v", "1_2_yosys.v", "1_1_yosys.v"];

/// What synthesis left.
struct Synthesis {
    modified: SystemTime,
    /// Report in the form of text, or of JSON.
    report: PathBuf,
    netlist: Option<PathBuf>,
    /// What the backend calls the design.
    design: Option<String>,
    pdk: Option<String>,
    /// Flip-flops and latches according to the libraries, if the tools counted them.
    sequential_count: Option<u64>,
}

/// Cells, modules and ports after synthesis. Empty if there are no results yet.
pub fn netlist_summary(workspace_root: &Path, project_id: &str) -> Result<NetlistSummary> {
    let work = workspace_root.join(work_dir(project_id));
    // A project may have been moved from one backend to the other. The latest results count.
    let found = [find_orfs(&work)?, find_librelane(&work)?];
    let latest = found.into_iter().flatten().max_by_key(|f| f.modified);
    let mut summary = NetlistSummary {
        project_id: project_id.into(),
        ..NetlistSummary::default()
    };
    let Some(synthesis) = latest else {
        return Ok(summary);
    };
    let statistics = read_statistics(&synthesis.report);
    let Some(design) = statistics.design(synthesis.design.as_deref()) else {
        return Ok(summary);
    };
    let ports = |netlist| read_ports(netlist, &design.top_module);
    summary.ports = synthesis.netlist.as_deref().map(ports).unwrap_or_default();
    if summary.ports.is_empty() {
        summary.ports = ports_of_sources(workspace_root, &work, &design.top_module);
    }
    let declared = match &synthesis.pdk {
        Some(pdk) => CellCategories::load(workspace_root, pdk)?,
        None => CellCategories::default(),
    };
    let category = |cell: &str| declared.of(cell).unwrap_or_else(|| yosys::category(cell));
    // By the libraries, or else by the names of the cells.
    let by_library = synthesis.sequential_count.filter(|n| *n <= design.count);
    let by_name = || {
        let cells = design.cells.iter();
        let sequential = cells.filter(|cell| category(&cell.name) == "sequential");
        let count = sequential.map(|cell| cell.count).sum();
        design.sequential_count.map(|_| count)
    };
    summary.stage = Some("synth".into());
    summary.total_instances = design.count;
    summary.sequential_count = by_library.or_else(by_name).unwrap_or(0);
    summary.combinational_count = design.count.saturating_sub(summary.sequential_count);
    summary.cell_area_um2 = design.area_um2;
    let cells = design.cells.into_iter().map(|cell| CellTypeCount {
        category: category(&cell.name).into(),
        cell_name: cell.name,
        count: cell.count,
        area_um2: cell.area_um2,
    });
    summary.cell_types = cells.collect();
    summary.modules = statistics.hierarchy_area();
    summary.top_module = design.top_module;
    Ok(summary)
}

fn read_statistics(report: &Path) -> Statistics {
    let text = read(report).unwrap_or_default();
    match serde_json::from_str::<Value>(&text) {
        Ok(json) => yosys::parse_json(&json),
        Err(_) => yosys::parse(&text),
    }
}

fn find_orfs(work: &Path) -> Result<Option<Synthesis>> {
    let mut latest: Option<Synthesis> = None;
    for platform in directories(&work.join("reports"))? {
        for design in directories(&platform)? {
            for variant in directories(&design)? {
                let report = variant.join(SYNTH_STAT);
                let Some(modified) = modified(&report) else {
                    continue;
                };
                if latest.as_ref().is_some_and(|l| l.modified >= modified) {
                    continue;
                }
                let results = ["results", &name(&platform), &name(&design), &name(&variant)];
                let results = work.join(results.iter().collect::<PathBuf>());
                let netlists = ORFS_NETLISTS.iter().map(|name| results.join(name));
                latest = Some(Synthesis {
                    modified,
                    report,
                    netlist: netlists.into_iter().find(|n| crate::modified(n).is_some()),
                    design: Some(name(&design)),
                    pdk: Some(name(&platform)),
                    sequential_count: sequential_count(&variant, modified),
                });
            }
        }
    }
    Ok(latest)
}

/// The number of flip-flops and latches in `metadata.json`, which OpenROAD tells by the libraries.
/// `since` is when synthesis ended: an older file belongs to an earlier netlist.
fn sequential_count(reports: &Path, since: SystemTime) -> Option<u64> {
    let path = reports.join(orfs::METADATA);
    modified(&path).filter(|modified| *modified >= since)?;
    let metadata: Value = serde_json::from_str(&read(&path)?).ok()?;
    // The names depend on the version. Layout adds buffers, but no flip-flops, so that any stage is
    // good if synthesis does not tell.
    let stages = ["synth__", "", "floorplan__", "finish__"];
    let names = ["count__seq", "count__class__sequential_cell"];
    let mut keys = names.iter().flat_map(|name| {
        let key = move |stage: &&str| format!("{stage}design__instance__{name}");
        stages.iter().map(key)
    });
    keys.find_map(|key| metadata.get(key)?.as_u64())
}

/// The same of LibreLane, where the first step with a layout counts them.
fn sequential_count_of_steps(steps: &[librelane::Step], since: SystemTime) -> Option<u64> {
    let states = steps.iter().map(|step| step.dir.join("state_out.json"));
    let mut states = states.filter(|path| modified(path) >= Some(since));
    states.find_map(|path| {
        let state = parse_python_json(&read(&path)?).ok()?;
        let count = state
            .get("metrics")?
            .get("design__instance__count__class:sequential_cell");
        count?.as_u64()
    })
}

fn find_librelane(work: &Path) -> Result<Option<Synthesis>> {
    let steps = librelane::steps(&work.join(librelane::RUN_DIR))?;
    // Steps may be repeated. The last one that has a report counts.
    let synthesis = steps
        .iter()
        .rev()
        .filter(|step| step.name.starts_with("yosys-synthesis"));
    Ok(synthesis.into_iter().find_map(|step| {
        let reports = ["stat.rpt", "stat.json"].map(|name| step.dir.join("reports").join(name));
        let (report, modified) = reports
            .into_iter()
            .find_map(|report| modified(&report).map(|modified| (report, modified)))?;
        let files = std::fs::read_dir(&step.dir).ok()?.flatten();
        let mut netlists = files.filter(|f| f.file_name().to_string_lossy().ends_with(".nl.v"));
        let netlist = netlists.next().map(|file| file.path());
        let design = netlist.as_deref().map(name);
        let resolved = read(&work.join(librelane::RUN_DIR).join("resolved.json"));
        let resolved = resolved.and_then(|text| parse_python_json(&text).ok());
        let pdk = resolved.and_then(|config| Some(config.get("PDK")?.as_str()?.to_string()));
        Some(Synthesis {
            modified,
            report,
            netlist,
            design: design.and_then(|name| Some(name.strip_suffix(".nl.v")?.into())),
            pdk,
            sequential_count: sequential_count_of_steps(&steps, modified),
        })
    }))
}

/// The ports of a module in a netlist, in the order of its header. Netlists may be large, so this
/// reads no more than necessary.
fn read_ports(netlist: &Path, module: &str) -> Vec<NetlistPortInfo> {
    let Ok(file) = File::open(netlist) else {
        return vec![];
    };
    let mut header: Option<String> = None;
    let mut names: Vec<String> = Vec::new();
    let mut ports: Vec<NetlistPortInfo> = Vec::new();
    for line in BufReader::new(file).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        let mut line = line.trim();
        // `(* src = "rtl/top.v:1" *)`
        while let Some((_, rest)) = line.strip_prefix("(*").and_then(|l| l.split_once("*)")) {
            line = rest.trim_start();
        }
        if let Some(text) = &mut header {
            text.push(' ');
            text.push_str(line);
        } else if names.is_empty() {
            let Some(rest) = line.strip_prefix("module ") else {
                continue;
            };
            let name = rest.trim_start().split(['(', ' ', ';']).next();
            if name.map(|name| name.trim_start_matches('\\')) != Some(module) {
                continue;
            }
            header = Some(rest.into());
        }
        if let Some(text) = &header {
            // Ends with the line that has the semicolon.
            if let Some(end) = text.rfind(';') {
                let list = text[..end].split_once('(').map_or("", |(_, list)| list);
                let list = list.trim_end().trim_end_matches(')');
                let parts = list.split(',').map(port_name);
                names = parts.filter(|name| !name.is_empty()).collect();
                if names.is_empty() {
                    break;
                }
                header = None;
            }
            continue;
        }
        if line.starts_with("endmodule") {
            break;
        }
        for direction in ["input", "output", "inout"] {
            let Some(rest) = line.strip_prefix(direction).filter(|r| r.starts_with(' ')) else {
                continue;
            };
            let rest = rest.trim();
            let rest = rest.strip_suffix(';').unwrap_or(rest);
            let (range, list) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
                Some((range, list)) => (Some(range), list),
                None => (None, rest),
            };
            for name in list.split(',').map(port_name) {
                if names.contains(&name) && !ports.iter().any(|p| p.name == name) {
                    ports.push(NetlistPortInfo {
                        name,
                        direction: direction.into(),
                        width: range.and_then(width).unwrap_or(1),
                    });
                }
            }
        }
        if ports.len() == names.len() {
            break;
        }
    }
    ports.sort_by_key(|port| names.iter().position(|name| *name == port.name));
    ports
}

/// Names with special characters have a backslash in front.
fn port_name(text: &str) -> String {
    text.trim().trim_start_matches('\\').into()
}

/// Number of bits of `7:0`.
fn width(range: &str) -> Option<u32> {
    let (left, right) = range.split_once(':')?;
    let (left, right): (i64, i64) = (left.trim().parse().ok()?, right.trim().parse().ok()?);
    u32::try_from(left.abs_diff(right).checked_add(1)?).ok()
}

/// The ports of the top module in the sources that the backend was given last.
fn ports_of_sources(workspace_root: &Path, work: &Path, module: &str) -> Vec<NetlistPortInfo> {
    let Ok(workspace) = Workspace::open(workspace_root) else {
        return vec![];
    };
    let sources = sources_of_config(work).into_iter();
    // Others are not in the workspace.
    let files = sources.filter_map(|path| Some((workspace.read_lossy(&path).ok()?, path)));
    let files: Vec<(String, String)> = files.map(|(text, path)| (path, text)).collect();
    module_ports(&files, module)
}

/// The sources that the backend was given last.
pub(crate) fn sources_of_config(work: &Path) -> Vec<String> {
    values_of_config(work, "VERILOG_FILES")
}

/// What the backend calls the top module.
pub(crate) fn design_of_config(work: &Path) -> Option<String> {
    values_of_config(work, "DESIGN_NAME").into_iter().next()
}

fn values_of_config(work: &Path, key: &str) -> Vec<String> {
    let makefile = work.join("config.mk");
    let json = work.join("config.json");
    if modified(&makefile) > modified(&json) {
        let text = read(&makefile).unwrap_or_default().replace("\\\n", " ");
        let list = text.lines().find_map(|line| {
            let line = line.trim_start();
            let line = line.strip_prefix("export ").unwrap_or(line);
            let (name, list) = line.split_once('=')?;
            (name.trim() == key).then_some(list)
        });
        let values = list.unwrap_or_default().split_whitespace();
        return values.map(String::from).collect();
    }
    let config = read(&json).and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let values = match config.as_ref().and_then(|config| config.get(key)) {
        Some(Value::Array(values)) => values.as_slice(),
        Some(value) => std::slice::from_ref(value),
        None => &[],
    };
    let values = values.iter().filter_map(Value::as_str);
    values.map(String::from).collect()
}
