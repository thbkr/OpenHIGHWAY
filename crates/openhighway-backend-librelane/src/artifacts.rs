//! What the stages of LibreLane leave besides layouts.

use openhighway_core::{
    ArtifactKind::{
        DrcReport, Lef, Log, LvsReport, MetricsJson, Netlist, Sdc, Spef, SpiceNetlist, TimingReport,
    },
    ProjectManifest,
};
use openhighway_executor::ArtifactPattern;

use crate::exec::run_path;

/// The directories of the steps have numbers in the order of the flow. If one is repeated, it has another
/// number at its end.
pub(crate) fn patterns(project: &ProjectManifest) -> Vec<ArtifactPattern> {
    let (run, top) = (run_path(project), project.top_module.trim());
    let step = |name: &str, file: &str| format!("{run}/*-{name}*/{file}");
    let result = |file: &str| format!("{run}/final/{file}");
    let patterns = [
        (
            "synth",
            Netlist,
            step("yosys-synthesis", &format!("{top}.nl.v")),
        ),
        ("synth", Log, step("yosys-synthesis", "reports/stat.rpt")),
        (
            "synth",
            TimingReport,
            step("openroad-staprepnr", "summary.rpt"),
        ),
        (
            "route",
            DrcReport,
            step("openroad-detailedrouting", &format!("{top}.drc")),
        ),
        ("signoff", Netlist, result(&format!("nl/{top}.nl.v"))),
        ("signoff", Netlist, result(&format!("pnl/{top}.pnl.v"))),
        ("signoff", Spef, result(&format!("spef/*/{top}.*.spef"))),
        ("signoff", Sdc, result(&format!("sdc/{top}.sdc"))),
        ("signoff", Lef, result(&format!("lef/{top}.lef"))),
        (
            "signoff",
            SpiceNetlist,
            result(&format!("spice/{top}.spice")),
        ),
        (
            "signoff",
            TimingReport,
            step("openroad-stapostpnr", "summary.rpt"),
        ),
        // The names depend on the version.
        (
            "signoff",
            DrcReport,
            step("magic-drc", "reports/drc*.magic.rpt"),
        ),
        (
            "signoff",
            DrcReport,
            step("klayout-drc", "reports/drc*.klayout.lyrdb"),
        ),
        (
            "signoff",
            DrcReport,
            step("klayout-drc", "reports/drc*.klayout.xml"),
        ),
        (
            "signoff",
            LvsReport,
            step("netgen-lvs", "reports/lvs.netgen.rpt"),
        ),
        ("signoff", MetricsJson, result("metrics.json")),
    ];
    let patterns = patterns.into_iter();
    patterns
        .map(|(node, kind, path)| ArtifactPattern::new(node, kind, path))
        .collect()
}
