//! What the nodes of a corner sweep leave.

use openhighway_backend_common::work_dir;
use openhighway_core::{
    ArtifactKind::{Log, MetricsJson, SpiceNetlist, SpiceRaw},
    ProjectManifest,
};
use openhighway_executor::ArtifactPattern;

use crate::config::{DECK, Sweep, TESTBENCH, node_id};
use crate::exec::{LOG, SUMMARY_JSON};
use crate::netlist::EXPORTED;
use crate::post_layout::EXTRACTED;
use crate::{NETLIST_NODE, SUMMARIZE_NODE};

pub(crate) fn patterns(project: &ProjectManifest, sweep: &Sweep) -> Vec<ArtifactPattern> {
    let dir = work_dir(project);
    // Others are left from before the project was changed.
    let sources = &project.source_files;
    let is_drawn = sources.iter().any(|path| path.ends_with(".sch"));
    let netlists = [
        is_drawn.then_some(EXPORTED),
        sweep.extracted.is_some().then_some(EXTRACTED),
        Some(TESTBENCH),
    ];
    let mut patterns: Vec<ArtifactPattern> = netlists
        .into_iter()
        .flatten()
        .map(|name| ArtifactPattern::new(NETLIST_NODE, SpiceNetlist, format!("{dir}/{name}")))
        .collect();
    for corner in &sweep.corners {
        let node = node_id(corner);
        let files = [(SpiceNetlist, DECK), (SpiceRaw, "*.raw"), (Log, LOG)];
        let own = files.map(|(kind, name)| {
            let path = format!("{dir}/{node}/{name}");
            ArtifactPattern::new(&node, kind, path)
        });
        patterns.extend(own);
    }
    let summary = format!("{dir}/{SUMMARY_JSON}");
    patterns.push(ArtifactPattern::new(SUMMARIZE_NODE, MetricsJson, summary));
    patterns
}
