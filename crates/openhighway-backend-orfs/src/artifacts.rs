//! What the stages of ORFS leave besides layouts.

use openhighway_core::{
    ArtifactKind::{self, DrcReport, Log, MetricsJson, Netlist, Oasis, Sdc, Spef, TimingReport},
    ProjectManifest,
};
use openhighway_executor::ArtifactPattern;
use openhighway_reports::ORFS_TIMING_REPORT;

use crate::exec::{reports_path, results_path};

pub(crate) fn patterns(project: &ProjectManifest) -> Vec<ArtifactPattern> {
    // The name of the netlist depends on the version of ORFS.
    const RESULTS: [(&str, ArtifactKind, &str); 7] = [
        ("synth", Netlist, "1_synth.v"),
        ("synth", Netlist, "1_2_yosys.v"),
        ("synth", Sdc, "1_synth.sdc"),
        ("finish", Oasis, "6_final.oas"),
        ("finish", Netlist, "6_final.v"),
        ("finish", Spef, "6_final*.spef"),
        ("finish", Sdc, "6_final.sdc"),
    ];
    const REPORTS: [(&str, ArtifactKind, &str); 9] = [
        ("synth", Log, "synth_stat.txt"),
        ("floorplan", TimingReport, "2_floorplan_final.rpt"),
        ("place", TimingReport, "3_detailed_place.rpt"),
        ("cts", TimingReport, "4_cts_final.rpt"),
        ("route", TimingReport, "5_global_route.rpt"),
        ("route", DrcReport, "5_route_drc.rpt"),
        ("finish", TimingReport, "6_finish.rpt"),
        ("finish", TimingReport, ORFS_TIMING_REPORT),
        ("finish", MetricsJson, "metadata.json"),
    ];
    let (results, reports) = (results_path(project), reports_path(project));
    let in_directory = |dir: String, files: &[(&str, ArtifactKind, &str)]| {
        let files = files.iter();
        let patterns = files.map(|(node, kind, name)| {
            ArtifactPattern::new(node, kind.clone(), format!("{dir}/{name}"))
        });
        patterns.collect::<Vec<_>>()
    };
    let mut patterns = in_directory(results, &RESULTS);
    patterns.extend(in_directory(reports, &REPORTS));
    patterns
}
