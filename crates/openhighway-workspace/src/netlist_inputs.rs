//! Which sources the netlist of the last synthesis was made of.
//!
//! The time of a netlist only tells whether a source that the project still has was changed since. It says nothing
//! about one that was removed from the project, or added to it.

use openhighway_core::{ProjectManifest, Result, RunRecord};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::SystemTime;

use crate::latest::{load, save};
use crate::{cdc_fingerprint, load_runs, sources_fingerprint};

/// Goes with the results of the flow when the project is cleaned.
const NETLIST_INPUTS: &str = "audits/netlist.json";

/// A netlist that a flow has made, as it is on the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadeNetlist {
    /// Relative to the run directory of the project.
    pub path: String,
    pub modified: SystemTime,
}

#[derive(Serialize, Deserialize)]
struct NetlistInputs {
    netlist: MadeNetlist,
    /// The [`cdc_fingerprint`] from before the synthesis.
    inputs: String,
}

/// Remembers what the netlist of the last synthesis was made of. `inputs` is the [`cdc_fingerprint`] from before the
/// synthesis.
pub fn save_netlist_inputs(
    workspace_root: &Path,
    project_id: &str,
    netlist: MadeNetlist,
    inputs: String,
) -> Result<()> {
    let made = NetlistInputs { netlist, inputs };
    save(workspace_root, project_id, NETLIST_INPUTS, &made)
}

/// Whether a netlist was made of the RTL that the project has now. None if nobody has written down what it was made of.
pub fn is_netlist_current(
    workspace_root: &Path,
    project: &ProjectManifest,
    netlist: &MadeNetlist,
) -> Result<Option<bool>> {
    let saved: Option<NetlistInputs> = load(workspace_root, &project.id, NETLIST_INPUTS)?;
    if let Some(saved) = saved.filter(|saved| saved.netlist == *netlist) {
        let now = cdc_fingerprint(workspace_root, project)?;
        return Ok(Some(now == Some(saved.inputs)));
    }
    // Versions before 0.9.12 only have the history of the runs. A damaged one is as good as none.
    let runs = load_runs(workspace_root, &project.id).unwrap_or_default();
    let run = runs.iter().rev().find(|run| {
        let finished = run.finished_at.map(SystemTime::from);
        SystemTime::from(run.started_at) <= netlist.modified
            && finished.is_some_and(|time| netlist.modified <= time)
    });
    match run {
        Some(run) => has_same_rtl(workspace_root, project, run),
        None => Ok(None),
    }
}

/// Whether the RTL is as it was when a run started. None if the record of the run is too old to tell.
fn has_same_rtl(
    workspace_root: &Path,
    project: &ProjectManifest,
    run: &RunRecord,
) -> Result<Option<bool>> {
    let (Some(before), Some(config)) = (&run.sources_fingerprint, &run.config_snapshot) else {
        return Ok(None);
    };
    // The fingerprint of a run is also about the layout, whose settings make no difference here. With those of the run,
    // it only differs if something else does.
    let floorplan = run.floorplan_snapshot.clone();
    let then = ProjectManifest {
        backend_id: run.backend_id.clone(),
        pdk: run.pdk.clone(),
        config: config.clone(),
        floorplan: floorplan.or_else(|| project.floorplan.clone()),
        ..project.clone()
    };
    let is_same = sources_fingerprint(workspace_root, &then)? == *before
        && cdc_fingerprint(workspace_root, &then)? == cdc_fingerprint(workspace_root, project)?;
    Ok(Some(is_same))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::append_run;
    use crate::tests::Fixture;
    use chrono::{DateTime, Utc};
    use serde_json::{Value, json};
    use std::time::Duration;

    fn project(sources: &[&str], config: Value) -> ProjectManifest {
        serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
            "top_module": "top", "source_files": sources, "target": { "kind": "local" },
            "config": config, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn fixture() -> Fixture {
        let fixture = Fixture::new();
        fixture.put(
            "top.v",
            "module top (input clk); dma u_dma (clk); endmodule",
        );
        fixture.put("dma.v", "module dma (input clk); endmodule");
        fixture
    }

    fn netlist(seconds: u64) -> MadeNetlist {
        MadeNetlist {
            path: "results/sky130hd/top/base/1_openhighway_rtl.json".into(),
            modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds),
        }
    }

    #[test]
    fn a_netlist_is_current_with_the_same_sources() {
        let fixture = fixture();
        let root = &fixture.root;
        let made = project(&["top.v", "dma.v"], json!({}));
        let is_current = |project: &ProjectManifest, seconds: u64| {
            is_netlist_current(root, project, &netlist(seconds)).unwrap()
        };
        assert_eq!(is_current(&made, 0), None);

        let inputs = cdc_fingerprint(root, &made).unwrap().unwrap();
        save_netlist_inputs(root, "p", netlist(0), inputs).unwrap();
        assert_eq!(is_current(&made, 0), Some(true));
        assert_eq!(is_current(&made, 1), None, "is another netlist");
        for sources in [&["top.v"][..], &["top.v", "dma.v", "more.v"], &["dma.v"]] {
            assert_eq!(is_current(&project(sources, json!({})), 0), Some(false));
        }
        fixture.put("dma.v", "module dma (input clk, d); endmodule");
        assert_eq!(is_current(&made, 0), Some(false));
        std::fs::remove_file(root.join("dma.v")).unwrap();
        assert_eq!(is_current(&made, 0), Some(false));
    }

    #[test]
    fn earlier_versions_have_left_the_history() {
        let fixture = fixture();
        let root = &fixture.root;
        let made = project(&["top.v", "dma.v"], json!({ "core_utilization": 30 }));
        let time = |seconds: u64| DateTime::<Utc>::from(netlist(seconds).modified);
        let record = |sources_fingerprint: Option<String>, started: u64| RunRecord {
            run_id: format!("run-{started}"),
            label: "p".into(),
            project_id: "p".into(),
            backend_id: "orfs".into(),
            pdk: "sky130hd".into(),
            started_at: time(started),
            finished_at: Some(time(started + 10)),
            duration_secs: Some(10.0),
            succeeded: true,
            metrics: Default::default(),
            config_snapshot: Some(made.config.clone()),
            sources_fingerprint,
            target_node_id: None,
            layout_snapshot_path: None,
            report_snapshot_path: None,
            sim_view: None,
            floorplan_snapshot: None,
        };
        // Old records do not tell their sources.
        append_run(root, &record(None, 0)).unwrap();
        let fingerprint = sources_fingerprint(root, &made).unwrap();
        append_run(root, &record(Some(fingerprint), 100)).unwrap();
        let is_current = |project: &ProjectManifest, seconds: u64| {
            is_netlist_current(root, project, &netlist(seconds)).unwrap()
        };
        assert_eq!(is_current(&made, 5), None);
        assert_eq!(is_current(&made, 50), None, "is of no run");
        assert_eq!(is_current(&made, 105), Some(true));
        // The settings of the layout make no difference to the RTL.
        let denser = project(&["top.v", "dma.v"], json!({ "core_utilization": 60 }));
        assert_eq!(is_current(&denser, 105), Some(true));
        let removed = project(&["top.v"], json!({ "core_utilization": 30 }));
        assert_eq!(is_current(&removed, 105), Some(false));
        let defines = json!({ "VERILOG_DEFINES": "-D FAST" });
        let other = json!({ "core_utilization": 30, "extra_mk_vars": defines });
        assert_eq!(
            is_current(&project(&["top.v", "dma.v"], other), 105),
            Some(false)
        );
        fixture.put("dma.v", "module dma (input clk, d); endmodule");
        assert_eq!(is_current(&made, 105), Some(false));
    }
}
