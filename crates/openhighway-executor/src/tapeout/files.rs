//! Which files of a flow go into a package, and where.

use openhighway_core::ProjectManifest;
use openhighway_workspace::{LIBRELANE_RUN, matching_files};
use std::collections::BTreeMap;
use std::path::Path;

use super::archive::Category::{self, Gds, Lef, Netlist, Parasitics, Report};

/// A file of a flow, its category, and its path in the package. `*` stands for any part of a name,
/// `{run}` for the directory of the results, `{name}` and `{dir}` for the last parts of the path.
type Wanted = (&'static str, Category, &'static str);

const ORFS: &[Wanted] = &[
    ("results/{run}/6_final.gds", Gds, "gds/{top}.gds"),
    ("results/{run}/6_final.oas", Gds, "gds/{top}.oas"),
    ("results/{run}/{top}.lef", Lef, "lef/{top}.lef"),
    ("results/{run}/6_final.v", Netlist, "netlists/{top}.v"),
    ("results/{run}/6_final.cdl", Netlist, "netlists/{top}.cdl"),
    (
        "results/{run}/6_final.sdf",
        Parasitics,
        "netlists/{top}.sdf",
    ),
    (
        "results/{run}/6_final.spef",
        Parasitics,
        "netlists/{top}.spef",
    ),
    (
        "reports/{run}/5_route_drc.rpt",
        Report,
        "reports/drc/{name}",
    ),
    ("reports/{run}/6_drc*", Report, "reports/drc/{name}"),
    (
        "reports/{run}/*_antennas.log",
        Report,
        "reports/antenna/{name}",
    ),
    ("reports/{run}/6_finish.rpt", Report, "reports/sta/{name}"),
    (
        "reports/{run}/6_openhighway_timing.rpt",
        Report,
        "reports/sta/{name}",
    ),
    (
        "reports/{run}/6_openhighway_check_setup.rpt",
        Report,
        "reports/sta/{name}",
    ),
    ("logs/{run}/6_report.log", Report, "reports/ir_drop/{name}"),
    ("reports/{run}/synth_stat.txt", Report, "reports/{name}"),
    ("reports/{run}/metadata.json", Report, "reports/{name}"),
];

const LIBRELANE: &[Wanted] = &[
    ("{run}/final/gds/{top}.gds", Gds, "gds/{name}"),
    ("{run}/final/oas/{top}.oas", Gds, "gds/{name}"),
    ("{run}/final/lef/{top}.lef", Lef, "lef/{name}"),
    ("{run}/final/nl/*.v", Netlist, "netlists/{name}"),
    ("{run}/final/pnl/*.v", Netlist, "netlists/{name}"),
    ("{run}/final/spice/*.spice", Netlist, "netlists/{name}"),
    ("{run}/final/sdf/*/*.sdf", Parasitics, "netlists/{name}"),
    ("{run}/final/spef/*/*.spef", Parasitics, "netlists/{name}"),
    (
        "{run}/*-openroad-detailedrouting*/*.drc",
        Report,
        "reports/drc/{name}",
    ),
    (
        "{run}/*-magic-drc*/reports/drc*.rpt",
        Report,
        "reports/drc/{name}",
    ),
    (
        "{run}/*-klayout-drc*/reports/drc*",
        Report,
        "reports/drc/{name}",
    ),
    (
        "{run}/*-netgen-lvs*/reports/lvs*",
        Report,
        "reports/lvs/{name}",
    ),
    (
        "{run}/*-openroad-checkantennas*/reports/*.rpt",
        Report,
        "reports/antenna/{name}",
    ),
    (
        "{run}/*-openroad-stapostpnr*/summary.rpt",
        Report,
        "reports/sta/{name}",
    ),
    (
        "{run}/*-openroad-stapostpnr*/*/checks.rpt",
        Report,
        "reports/sta/{dir}/{name}",
    ),
    (
        "{run}/*-openroad-stapostpnr*/*/max.rpt",
        Report,
        "reports/sta/{dir}/{name}",
    ),
    (
        "{run}/*-openroad-stapostpnr*/*/min.rpt",
        Report,
        "reports/sta/{dir}/{name}",
    ),
    (
        "{run}/*-openroad-stapostpnr*/*/power.rpt",
        Report,
        "reports/sta/{dir}/{name}",
    ),
    (
        "{run}/*-openroad-irdropreport*/irdrop.rpt",
        Report,
        "reports/ir_drop/{name}",
    ),
    (
        "{run}/*-misc-reportmanufacturability*/*.rpt",
        Report,
        "reports/{name}",
    ),
    ("{run}/final/metrics.json", Report, "reports/{name}"),
];

/// Where tools print their versions, and what is in front of them. OpenROAD does not do that in
/// LibreLane.
const ORFS_VERSIONS: &[(&str, &str)] = &[
    ("logs/{run}/1_2_yosys.log", "Yosys"),
    ("logs/{run}/6_report.log", "OpenROAD"),
];
const LIBRELANE_VERSIONS: &[(&str, &str)] = &[
    ("{run}/*-yosys-synthesis*/*.log", "Yosys"),
    ("{run}/*-magic-streamout*/*.log", "Magic"),
    ("{run}/*-netgen-lvs*/*.log", "Netgen"),
];
/// Has the version of LibreLane. Every run writes it before its first step.
pub(super) const RESOLVED: &str = "{run}/resolved.json";

/// Results of earlier stages. If one is newer, the flow has started again, but has not come to its end.
const ORFS_EARLIER: &[&str] = &[
    "results/{run}/1_synth.odb",
    "results/{run}/2_floorplan.odb",
    "results/{run}/3_place.odb",
    "results/{run}/4_cts.odb",
    "results/{run}/5_route.odb",
];

/// A file that goes into the package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Chosen {
    pub(super) category: Category,
    /// Relative to the workspace.
    pub(super) source: String,
}

/// Where a flow keeps the results of a project.
#[derive(Debug, Clone)]
pub(crate) struct Flow {
    is_orfs: bool,
    work: String,
    top: String,
    /// Directory of the results. Has a `*` until the layout is known.
    run: String,
}

impl Flow {
    /// None if the backend makes no layouts.
    pub(super) fn of(project: &ProjectManifest, work: String) -> Option<Self> {
        let top = project.top_module.trim().to_string();
        let (is_orfs, run) = match project.backend_id.as_str() {
            // Results for another PDK stay when the project is changed.
            "orfs" => (true, format!("{}/{top}/*", project.pdk.trim())),
            "librelane" => (false, LIBRELANE_RUN.into()),
            _ => return None,
        };
        Some(Self {
            is_orfs,
            work,
            top,
            run,
        })
    }

    /// Path of a pattern in the workspace.
    pub(super) fn path(&self, pattern: &str) -> String {
        let pattern = pattern.replace("{run}", &self.run);
        format!("{}/{}", self.work, pattern.replace("{top}", &self.top))
    }

    /// Directory with everything about the project.
    pub(super) fn work(&self) -> &str {
        &self.work
    }

    fn wanted(&self) -> &'static [Wanted] {
        match self.is_orfs {
            true => ORFS,
            false => LIBRELANE,
        }
    }

    /// Where the final layout may be, GDSII before OASIS.
    pub(super) fn layouts(&self) -> Vec<String> {
        let wanted = self.wanted().iter();
        let layouts = wanted.filter(|(_, category, _)| *category == Gds);
        layouts.map(|(pattern, ..)| self.path(pattern)).collect()
    }

    /// The directory of this layout, for everything else.
    pub(super) fn with_layout(mut self, layout: &str) -> Self {
        if self.is_orfs {
            let variant = layout.rsplit('/').nth(1).unwrap_or_default();
            self.run = self.run.replace('*', variant);
        }
        self
    }

    pub(super) fn earlier(&self) -> Vec<String> {
        let patterns = match self.is_orfs {
            true => ORFS_EARLIER,
            false => &[RESOLVED],
        };
        patterns.iter().map(|pattern| self.path(pattern)).collect()
    }

    /// Every file that is looked at, for results that are on a server.
    pub(super) fn patterns(&self) -> Vec<String> {
        let wanted = self.wanted().iter().map(|(pattern, ..)| *pattern);
        let versions = self.versions().iter().map(|(pattern, _)| *pattern);
        let patterns = wanted.chain(versions).chain([RESOLVED]);
        patterns.map(|pattern| self.path(pattern)).collect()
    }

    pub(super) fn versions(&self) -> &'static [(&'static str, &'static str)] {
        match self.is_orfs {
            true => ORFS_VERSIONS,
            false => LIBRELANE_VERSIONS,
        }
    }

    /// The files that exist, by their path in the package.
    pub(super) fn files(&self, root: &Path) -> BTreeMap<String, Chosen> {
        let mut files = BTreeMap::new();
        for (pattern, category, path) in self.wanted() {
            // Steps have numbers. The last one of several with the same name counts.
            for source in self.find(root, pattern) {
                let mut parts = source.rsplit('/');
                let name = parts.next().unwrap_or_default();
                let path = path
                    .replace("{name}", name)
                    .replace("{dir}", parts.next().unwrap_or_default())
                    .replace("{top}", &self.top);
                let category = *category;
                files.insert(path, Chosen { category, source });
            }
        }
        files
    }

    /// Files that match a pattern, sorted. Reports without any errors may be empty.
    pub(super) fn find(&self, root: &Path, pattern: &str) -> Vec<String> {
        matching_files(root, &self.path(pattern))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(backend: &str) -> Option<Flow> {
        let mut project = crate::tests::project(&[]);
        project.backend_id = backend.into();
        project.pdk = "sky130hd".into();
        project.top_module = "top".into();
        Flow::of(&project, "work".into())
    }

    #[test]
    fn the_layout_tells_where_the_rest_is() {
        let flow = flow("orfs").unwrap();
        let layout = "work/results/sky130hd/top/fast/6_final.gds";
        let oasis = layout.replace(".gds", ".oas");
        let both = [layout.to_string(), oasis.clone()];
        assert_eq!(flow.layouts(), both.clone().map(|p| p.replace("fast", "*")));
        assert_eq!(flow.clone().with_layout(&oasis).layouts(), both);
        let flow = flow.with_layout(layout);
        assert_eq!(flow.layouts(), both);
        let expected = "work/results/sky130hd/top/fast/5_route.odb";
        assert_eq!(flow.earlier()[4], expected);
    }

    #[test]
    fn only_digital_flows_make_layouts() {
        assert!(flow("spice").is_none());
        let layouts = flow("librelane").unwrap().layouts();
        let expected = ["gds/top.gds", "oas/top.oas"];
        assert_eq!(
            layouts,
            expected.map(|file| format!("work/runs/openhighway/final/{file}"))
        );
    }

    #[test]
    fn the_last_step_counts() {
        let root = std::env::temp_dir().join(format!("openhighway-files-{}", std::process::id()));
        let run = root.join("work/runs/openhighway");
        for path in [
            "final/gds/top.gds",
            "final/spef/max/top.max.spef",
            "39-openroad-checkantennas/reports/antenna.rpt",
            "46-openroad-checkantennas-1/reports/antenna.rpt",
            "55-openroad-stapostpnr/tt/max.rpt",
            "55-openroad-stapostpnr/ss/max.rpt",
            "55-openroad-stapostpnr/ss/other.rpt",
        ] {
            let path = run.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let files = flow("librelane").unwrap().files(&root);
        let found: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, chosen)| {
                (
                    path.as_str(),
                    &chosen.source["work/runs/openhighway/".len()..],
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("gds/top.gds", "final/gds/top.gds"),
                ("netlists/top.max.spef", "final/spef/max/top.max.spef"),
                (
                    "reports/antenna/antenna.rpt",
                    "46-openroad-checkantennas-1/reports/antenna.rpt"
                ),
                (
                    "reports/sta/ss/max.rpt",
                    "55-openroad-stapostpnr/ss/max.rpt"
                ),
                (
                    "reports/sta/tt/max.rpt",
                    "55-openroad-stapostpnr/tt/max.rpt"
                ),
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
