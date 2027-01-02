use super::*;
use std::time::Duration;

const FINISH_RPT: &str = include_str!("../../openhighway-backend-orfs/src/fixtures/6_finish.rpt");
const ORFS_TIMING: &str = include_str!("fixtures/orfs_timing.rpt");
const ORFS_POWER: &str = include_str!("fixtures/orfs_power.rpt");
const ORFS_STAT: &str = include_str!("fixtures/orfs_synth_stat.txt");
const LIBRELANE_STAT: &str = include_str!("fixtures/librelane_stat.rpt");
const LIBRELANE_POWER: &str = include_str!("fixtures/librelane_power.rpt");
const TYPICAL_SETUP: &str = include_str!("fixtures/librelane_nom_tt_max.rpt");
const TYPICAL_HOLD: &str = include_str!("fixtures/librelane_nom_tt_min.rpt");
const SLOW_SETUP: &str = include_str!("fixtures/librelane_max_ss_max.rpt");
const SLOW_HOLD: &str = include_str!("fixtures/librelane_max_ss_min.rpt");

/// A workspace that is deleted at the end of the test.
pub(crate) struct Fixture(pub(crate) PathBuf);

impl Fixture {
    pub(crate) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oh-reports-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Writes a file of the project `p`, `age` seconds ago.
    pub(crate) fn file(&self, path: &str, content: &str, age: u64) {
        let path = self.0.join(".openhighway-work/p").join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        let time = SystemTime::now() - Duration::from_secs(age);
        file.set_modified(time).unwrap();
    }

    fn report(&self) -> DesignReport {
        design_report(&self.0, "p").unwrap()
    }

    /// The stage of what is kept of a run that has reached `nodes`.
    fn stage(&self, backend: &str, nodes: &[&str]) -> Option<String> {
        let nodes: Vec<String> = nodes.iter().map(|node| node.to_string()).collect();
        let report = stages_report(&self.0, "p", backend, &nodes).unwrap()?;
        assert_eq!((&*report.project_id, &*report.backend_id), ("p", backend));
        report.stage
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn extracts_critical_paths_from_sta_report() {
    let paths = sta::timing_paths(FINISH_RPT);
    let setup = paths.iter().find(|p| p.path_type == "max").unwrap();
    assert_eq!(setup.startpoint, "dpath.b_reg.out[0]$_DFFE_PP_");
    assert_eq!(setup.endpoint, "dpath.a_reg.out[7]$_DFFE_PP_");
    assert_eq!(setup.group, "core_clock");
    assert_eq!(setup.arrival, 3.25);
    // The clock tree in front of the launching flip-flop is not part of the data path.
    assert_eq!(setup.instances[0], setup.startpoint);
    assert_eq!(setup.instances[1], "_429_");
    assert_eq!(setup.instances.last(), Some(&setup.endpoint));
    let hold = paths.iter().find(|p| p.path_type == "min").unwrap();
    assert_eq!((hold.startpoint.as_str(), hold.slack), ("resp_rdy", 0.49));
    assert_eq!(hold.instances[0], "input35");
}

#[test]
fn counts_logic_between_the_endpoints() {
    let paths = sta::timing_paths(ORFS_TIMING);
    assert_eq!(paths.len(), 5);
    let input = &paths[0];
    // From an input port through its buffer.
    assert_eq!(
        (input.startpoint.as_str(), input.logic_levels()),
        ("rst_n", 1)
    );
    let register = &paths[1];
    assert_eq!(register.startpoint, "u_fifo/rp[0]$_DFFE_PN0P_");
    assert_eq!(register.logic_levels(), 15);
    assert_eq!((register.required, register.slack), (4.23, -0.95));
    assert!(sta::timing_paths("No paths found.\n").is_empty());
}

#[test]
fn reads_power_in_any_unit() {
    let power = sta::power(ORFS_POWER).unwrap();
    assert_eq!(power.internal_mw, Some(2.14));
    assert_eq!(power.switching_mw, Some(1.11));
    assert_eq!(power.leakage_mw, Some(2.93e-6));
    assert_eq!(power.total_mw, Some(3.26));
    let power = sta::power(LIBRELANE_POWER).unwrap();
    assert_eq!(power.total_mw, Some(11.62956));

    let micro = sta::power(&ORFS_POWER.replace("(Watts)", "(uW)")).unwrap();
    assert_eq!(micro.total_mw, Some(3.26e-6));
    // Better no numbers than wrong ones.
    assert!(sta::power(&ORFS_POWER.replace("(Watts)", "(horses)")).is_none());
    assert!(sta::power("Total 1 2 3 4 100.0%\n").is_none());
}

#[test]
fn sums_up_the_area_of_modules() {
    let modules = yosys::hierarchy_area(ORFS_STAT);
    let summary: Vec<_> = modules
        .iter()
        .map(|m| {
            let name = m.module_name.as_str();
            (
                name,
                m.instance_count,
                m.sequential_count,
                m.area_um2,
                m.area_pct,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("demo_top", 393, Some(88), Some(5749.264), Some(100.0)),
            ("sync_fifo", 153, Some(72), Some(3036.6624), Some(52.82)),
            ("accum", 239, Some(16), Some(2708.848), Some(47.12)),
        ]
    );

    let flat = yosys::hierarchy_area(LIBRELANE_STAT);
    assert_eq!(flat.len(), 1);
    assert_eq!(flat[0].module_name, "demo_top");
    assert_eq!(
        (flat[0].instance_count, flat[0].area_pct),
        (643, Some(100.0))
    );
    assert!(yosys::hierarchy_area("").is_empty());

    // Only has what is directly in each module.
    let kept = yosys::hierarchy_area(include_str!("fixtures/librelane_stat_keep.rpt"));
    let summary: Vec<_> = kept
        .iter()
        .map(|m| (m.module_name.as_str(), m.instance_count, m.area_pct))
        .collect();
    assert_eq!(
        summary,
        [
            ("demo_top", 403, Some(100.0)),
            ("accum", 330, Some(64.05)),
            ("sync_fifo", 72, Some(35.86)),
        ]
    );
    assert_eq!(kept[0].sequential_count, Some(54));
}

#[test]
fn reads_statistics_of_older_yosys_versions() {
    let report = r"
=== $paramod\fifo\DEPTH=s32'00000000000000000000000000000100 ===

   Number of wires:                 10
   Number of cells:                 30
     DFFHQNx1_ASAP7_75t_R           12
     INVx1_ASAP7_75t_R              18

   Chip area for module '$paramod\fifo\DEPTH=s32'00000000000000000000000000000100': 20.500000

=== $paramod$0123abcd\fifo ===

   Number of cells:                 60
     sky130_fd_sc_hd__dlclkp_1       1
     sky130_fd_sc_hd__dlygate4sd3_1  2
     sky130_fd_sc_hd__dlxtp_1        3
     $_DFF_P_                        4
     sg13g2_sdfbbp_1                 5
     gf180mcu_fd_sc_mcu7t5v0__latq_1 6

   Chip area for module '$paramod$0123abcd\fifo': 41.000000

=== top ===

   Number of cells:                  3
     $paramod\fifo\DEPTH=s32'00000000000000000000000000000100 1
     $paramod$0123abcd\fifo          1
     sky130_fd_sc_hd__inv_1          1

   Chip area for module '\top': 0.500000

=== design hierarchy ===

   top                               1
     $paramod\fifo\DEPTH=s32'00000000000000000000000000000100 1
     $paramod$0123abcd\fifo          1

   Number of cells:                 91

   Chip area for top module '\top': 62.000000
";
    let modules = yosys::hierarchy_area(report);
    let summary: Vec<_> = modules
        .iter()
        .map(|m| {
            (
                m.module_name.as_str(),
                m.instance_count,
                m.sequential_count,
                m.area_pct,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("top", 91, Some(30), Some(100.0)),
            ("fifo (0123abcd)", 60, Some(18), Some(66.13)),
            (
                "fifo (DEPTH=s32'00000000000000000000000000000100)",
                30,
                Some(12),
                Some(33.06)
            ),
        ]
    );
}

#[test]
fn there_is_an_empty_report_before_the_first_run() {
    let report = Fixture::new("empty").report();
    assert_eq!(report.project_id, "p");
    assert!(report.power.is_none() && report.stage.is_none());
    assert!(report.critical_paths.is_empty() && report.hierarchy_area.is_empty());
}

#[test]
fn combines_the_reports_of_orfs() {
    let ws = Fixture::new("orfs");
    let dir = "reports/sky130hd/demo_top/base";
    ws.file(&format!("{dir}/synth_stat.txt"), ORFS_STAT, 90);
    let report = ws.report();
    assert_eq!(
        (report.backend_id.as_str(), report.stage.as_deref()),
        ("orfs", Some("synth"))
    );
    assert_eq!(report.hierarchy_area.len(), 3);
    assert!(report.critical_paths.is_empty());

    ws.file(&format!("{dir}/4_cts_final.rpt"), FINISH_RPT, 80);
    let report = ws.report();
    assert_eq!(report.stage.as_deref(), Some("cts"));
    assert_eq!(
        report.critical_paths[0].startpoint,
        "dpath.b_reg.out[0]$_DFFE_PP_"
    );

    ws.file(&format!("{dir}/6_finish.rpt"), ORFS_POWER, 70);
    ws.file(&format!("{dir}/{ORFS_TIMING_REPORT}"), ORFS_TIMING, 60);
    let report = ws.report();
    assert_eq!(report.stage.as_deref(), Some("finish"));
    assert_eq!(report.power.unwrap().total_mw, Some(3.26));
    let paths: Vec<_> = report
        .critical_paths
        .iter()
        .map(|p| (p.rank, p.path_type.as_str(), p.slack_ns))
        .collect();
    // Each kind by its slack, whatever the order in the report.
    assert_eq!(
        paths,
        [
            (1, "setup", -0.95),
            (2, "setup", -0.92),
            (3, "setup", 3.01),
            (1, "hold", 0.5),
            (2, "hold", 0.5)
        ]
    );
    let worst = &report.critical_paths[0];
    assert_eq!(worst.clock_group.as_deref(), Some("core_clock"));
    assert_eq!(
        (worst.arrival_ns, worst.required_ns),
        (Some(5.18), Some(4.23))
    );
    assert_eq!(worst.logic_levels, Some(15));

    // A run of a part of the flow leaves the later reports as they were.
    let stage = |nodes: &[&str]| ws.stage("orfs", nodes);
    let all = ["synth", "floorplan", "place", "cts", "route", "finish"];
    assert_eq!(stage(&all).as_deref(), Some("finish"));
    assert_eq!(stage(&all[..4]).as_deref(), Some("cts"));
    assert_eq!(stage(&all[..1]).as_deref(), Some("synth"));
    assert_eq!(stage(&["floorplan"]), None);
    // Nor are they of another backend.
    assert_eq!(ws.stage("librelane", &all), None);
    assert_eq!(ws.stage("spice", &all), None);

    // The flow was started again, and has reached the placement.
    ws.file(&format!("{dir}/3_detailed_place.rpt"), FINISH_RPT, 10);
    let report = ws.report();
    assert_eq!(report.stage.as_deref(), Some("place"));
}

#[test]
fn limits_the_number_of_paths() {
    let path = |kind: &str, i: usize| {
        format!(
            "Startpoint: a{i} (x)\nEndpoint: b{i} (x)\nPath Group: clk\nPath Type: {kind}\n\n\
             1.00 data arrival time\n0.5 data required time\n-0.{i:02} slack (VIOLATED)\n\n"
        )
    };
    let report: String = (10..40).map(|i| path("max", i) + &path("min", i)).collect();
    let ws = Fixture::new("limits");
    ws.file("reports/asap7/top/base/6_finish.rpt", &report, 1);
    let paths = ws.report().critical_paths;
    assert_eq!(paths.len(), MAX_SETUP_PATHS + MAX_HOLD_PATHS);
    assert_eq!((paths[9].rank, paths[10].rank), (10, 1));
    // Picoseconds, unless ORFS says otherwise.
    assert_eq!(
        (paths[0].startpoint.as_str(), paths[0].slack_ns),
        ("a39", -0.00039)
    );
    let metadata = r#"{"run__flow__platform__time_units": "1ns"}"#;
    ws.file("reports/asap7/top/base/metadata.json", metadata, 1);
    assert_eq!(ws.report().critical_paths[0].slack_ns, -0.39);
}

#[test]
fn combines_the_corners_of_librelane() {
    let ws = Fixture::new("librelane");
    let run = "runs/openhighway";
    ws.file(
        &format!("{run}/06-yosys-synthesis/reports/stat.rpt"),
        LIBRELANE_STAT,
        90,
    );
    let early = format!("{run}/12-openroad-staprepnr/nom_tt_025C_1v80");
    ws.file(&format!("{early}/max.rpt"), TYPICAL_SETUP, 80);
    let report = ws.report();
    assert_eq!(report.backend_id, "librelane");
    assert_eq!(report.stage.as_deref(), Some("synth"));
    assert_eq!(report.critical_paths.len(), 2);

    // Steps between the stages have no corners.
    ws.file(&format!("{run}/35-openroad-cts/top.def"), "", 75);
    ws.file(
        &format!("{run}/36-openroad-stamidpnr-1/max.rpt"),
        TYPICAL_SETUP,
        74,
    );
    assert_eq!(ws.report().stage.as_deref(), Some("cts"));
    let stage = |nodes: &[&str]| ws.stage("librelane", nodes);
    assert_eq!(stage(&["synth"]).as_deref(), Some("synth"));
    assert_eq!(stage(&["synth", "cts"]).as_deref(), Some("cts"));
    assert_eq!(stage(&["place"]), None);

    let last = format!("{run}/55-openroad-stapostpnr");
    ws.file(
        &format!("{last}/nom_tt_025C_1v80/max.rpt"),
        TYPICAL_SETUP,
        70,
    );
    ws.file(
        &format!("{last}/nom_tt_025C_1v80/min.rpt"),
        TYPICAL_HOLD,
        70,
    );
    ws.file(
        &format!("{last}/nom_tt_025C_1v80/power.rpt"),
        LIBRELANE_POWER,
        70,
    );
    ws.file(&format!("{last}/max_ss_100C_1v60/max.rpt"), SLOW_SETUP, 70);
    ws.file(&format!("{last}/max_ss_100C_1v60/min.rpt"), SLOW_HOLD, 70);
    let other_power = LIBRELANE_POWER.replace("1.162956e-02", "9.9e-02");
    ws.file(
        &format!("{last}/max_ss_100C_1v60/power.rpt"),
        &other_power,
        70,
    );
    ws.file(
        &format!("{run}/resolved.json"),
        r#"{"DEFAULT_CORNER": "nom_tt_025C_1v80"}"#,
        95,
    );
    let report = ws.report();
    assert_eq!(report.stage.as_deref(), Some("signoff"));
    assert_eq!(report.power.unwrap().total_mw, Some(11.62956));
    let worst = &report.critical_paths[0];
    assert_eq!(
        (worst.startpoint.as_str(), worst.slack_ns),
        ("_1180_", -2.590738)
    );
    assert_eq!(worst.logic_levels, Some(28));
    let hold = report.critical_paths.iter().find(|p| p.path_type == "hold");
    assert_eq!(hold.unwrap().slack_ns, 0.350141);

    // The project was moved to ORFS.
    ws.file(
        "reports/sky130hd/demo_top/base/synth_stat.txt",
        ORFS_STAT,
        5,
    );
    assert_eq!(ws.report().backend_id, "orfs");
}

const NETLIST: &str = r#"/* Generated by Yosys 0.68 */

module helper(clk, x);
  input clk;
  output x;
endmodule

(* top =  1  *)
(* src = "rtl/demo_top.v:3.1-20.10" *)
module demo_top(clk, \data[0] , data,
  pad, result);
  wire _0_;
  (* src = "rtl/demo_top.v:4.9-4.12" *)
  input clk;
  wire clk;
  output [15:0] result;
  wire [15:0] result;
  input \data[0] ;
  input [3:0] data;
  inout pad;
  sky130_fd_sc_hd__inv_1 _1_ (.A(clk), .Y(_0_));
endmodule
"#;

#[test]
fn summarizes_the_netlist_of_orfs() {
    let ws = Fixture::new("netlist-orfs");
    let empty = netlist_summary(&ws.0, "p").unwrap();
    assert_eq!(empty.project_id, "p");
    assert_eq!((empty.total_instances, empty.stage), (0, None));

    let dir = "sky130hd/demo_top/base";
    ws.file(&format!("reports/{dir}/synth_stat.txt"), ORFS_STAT, 90);
    ws.file(&format!("results/{dir}/1_2_yosys.v"), NETLIST, 90);
    let summary = netlist_summary(&ws.0, "p").unwrap();
    assert_eq!(summary.stage.as_deref(), Some("synth"));
    assert_eq!(summary.top_module, "demo_top");
    assert_eq!(
        (
            summary.total_instances,
            summary.sequential_count,
            summary.combinational_count
        ),
        (393, 88, 305)
    );
    assert_eq!(summary.cell_area_um2, Some(5749.264));
    let cells = summary.cell_types.iter();
    let cells: Vec<_> = cells
        .map(|c| {
            (
                c.cell_name.as_str(),
                c.category.as_str(),
                c.count,
                c.area_um2,
            )
        })
        .collect();
    // The fixture leaves out most kinds of cells.
    assert_eq!(
        cells,
        [
            ("sky130_fd_sc_hd__edfxtp_1", "sequential", 64, Some(1920.0)),
            ("sky130_fd_sc_hd__dfrtp_1", "sequential", 24, Some(600.576)),
            ("sky130_fd_sc_hd__inv_1", "buffer", 20, Some(75.072)),
            (
                "sky130_fd_sc_hd__xnor2_1",
                "combinational",
                10,
                Some(87.584)
            ),
        ]
    );
    assert_eq!(summary.modules.len(), 3);
    let ports = summary.ports.iter();
    let ports: Vec<_> = ports
        .map(|p| (p.name.as_str(), p.direction.as_str(), p.width))
        .collect();
    assert_eq!(
        ports,
        [
            ("clk", "input", 1),
            ("data[0]", "input", 1),
            ("data", "input", 4),
            ("pad", "inout", 1),
            ("result", "output", 16),
        ]
    );
}

#[test]
fn prefers_what_the_libraries_say_about_cells() {
    let ws = Fixture::new("netlist-sequential");
    let dir = "reports/sky130hd/demo_top/base";
    ws.file(&format!("{dir}/synth_stat.txt"), ORFS_STAT, 90);
    let sequential = || {
        let summary = netlist_summary(&ws.0, "p").unwrap();
        assert_eq!(
            summary.sequential_count + summary.combinational_count,
            summary.total_instances
        );
        summary.sequential_count
    };
    assert_eq!(sequential(), 88);
    let metadata = format!("{dir}/metadata.json");
    let class = r#""finish__design__instance__count__class__sequential_cell": 90"#;
    ws.file(&metadata, &format!("{{{class}}}"), 80);
    assert_eq!(sequential(), 90);
    let exact = format!(r#"{{{class}, "design__instance__count__seq": 91}}"#);
    ws.file(&metadata, &exact, 80);
    assert_eq!(sequential(), 91);
    // Of a netlist before this one.
    ws.file(&metadata, &exact, 100);
    assert_eq!(sequential(), 88);

    // A company library with names that say nothing.
    let stat = "=== top ===\n   Number of cells:   6\n     ACME_Q17   4\n     ACME_Z3   2\n";
    ws.file("reports/acme5/top/base/synth_stat.txt", stat, 50);
    assert_eq!(sequential(), 0);
    let descriptor = |categories: &str| {
        let text = format!("id: acme5\nlayers: []\ncell_categories:\n  {categories}\n");
        let path = ws.0.join("schemas/pdk/acme5.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    descriptor("sequential: [acme_q*]\n  buffer: ['ACME_Z?']");
    assert_eq!(sequential(), 4);
    let summary = netlist_summary(&ws.0, "p").unwrap();
    let cells = summary.cell_types.iter();
    let cells: Vec<_> = cells.map(|c| (&*c.cell_name, &*c.category)).collect();
    assert_eq!(cells, [("ACME_Q17", "sequential"), ("ACME_Z3", "buffer")]);
    descriptor("flipflops: [acme_q*]");
    let error = netlist_summary(&ws.0, "p").unwrap_err().to_string();
    assert!(error.contains("schemas/pdk/acme5.yaml"), "{error}");
}

#[test]
fn summarizes_the_netlist_of_librelane() {
    let ws = Fixture::new("netlist-librelane");
    let step = "runs/openhighway/06-yosys-synthesis";
    let report = include_str!("fixtures/librelane_stat_keep.rpt");
    ws.file(&format!("{step}/reports/stat.rpt"), report, 50);
    // Left by the other backend before.
    ws.file("reports/x/old/base/synth_stat.txt", ORFS_STAT, 90);
    // Without a netlist, the sources tell the ports.
    ws.file("config.json", r#"{"VERILOG_FILES": ["demo.v"]}"#, 60);
    let source = "module demo_top #(parameter W = 4) (input clk, output [W-1:0] q); endmodule";
    std::fs::write(ws.0.join("demo.v"), source).unwrap();
    let summary = netlist_summary(&ws.0, "p").unwrap();
    assert_eq!(summary.top_module, "demo_top");
    assert_eq!(
        (summary.total_instances, summary.sequential_count),
        (403, 54)
    );
    assert_eq!(summary.cell_area_um2, Some(4141.472));
    let state = r#"{"metrics": {"timing__setup__ws": -Infinity, "timing__hold__ws": NaN,
        "design__instance__count__class:sequential_cell": 53}}"#;
    ws.file(
        "runs/openhighway/13-openroad-floorplan/state_out.json",
        state,
        40,
    );
    let counted = netlist_summary(&ws.0, "p").unwrap();
    assert_eq!(counted.sequential_count, 53);
    let total: u64 = summary.cell_types.iter().map(|c| c.count).sum();
    assert_eq!(total, 403);
    // In both modules.
    let of = |name: &str| {
        summary
            .cell_types
            .iter()
            .find(|c| c.cell_name.ends_with(name))
    };
    let inverters = of("__inv_1").unwrap();
    assert_eq!(inverters.count, 16);
    assert!((inverters.area_um2.unwrap() - 60.058).abs() < 1e-9);
    let ports: Vec<_> = summary.ports.iter().map(|p| (&*p.name, p.width)).collect();
    assert_eq!(ports, [("clk", 1), ("q", 4)]);
}

#[test]
fn reads_statistics_as_json() {
    let flat = r#"{"modules": {
        "\\leaf": {"num_cells": 2, "area": 5.0, "num_submodules": 0,
            "num_cells_by_type": {"sky130_fd_sc_hd__dfxtp_1": 1, "sky130_fd_sc_hd__inv_1": 1}},
        "\\top": {"num_cells": 1, "area": 2.0, "num_submodules": 2,
            "num_cells_by_type": {"sky130_fd_sc_hd__and2_1": 1, "leaf": 2}}}}"#;
    let hierarchical = r#"{"modules": {
        "\\top": {"num_cells": {"count": "5", "area": "12.0", "local_count": "1", "local_area": "2.0"},
            "area": {"count": "0", "area": "12.0", "local_count": "0", "local_area": "2.0"},
            "num_submodules": {"count": "2", "local_count": "2"},
            "num_cells_by_type": {
                "sky130_fd_sc_hd__and2_1": {"count": "1", "local_count": "1", "local_area": "2.0"},
                "sky130_fd_sc_hd__inv_1": {"count": "2", "local_count": "0", "local_area": "0.0"}},
            "num_submodules_by_type": {"leaf": {"count": "2", "local_count": "2"}}},
        "\\leaf": {"num_cells": {"count": "2", "local_count": "2"},
            "area": {"area": "5.0", "local_area": "5.0"},
            "num_submodules": {"count": "0", "local_count": "0"},
            "num_cells_by_type": {
                "sky130_fd_sc_hd__dfxtp_1": {"count": "1", "local_count": "1", "local_area": "4.0"},
                "sky130_fd_sc_hd__inv_1": {"count": "1", "local_count": "1", "local_area": "1.0"}}}}}"#;
    for report in [flat, hierarchical] {
        let design = yosys::parse_json(&serde_json::from_str(report).unwrap());
        let design = design.design(None).unwrap();
        assert_eq!(design.top_module, "top");
        assert_eq!((design.count, design.sequential_count), (5, Some(2)));
        assert_eq!(design.area_um2, Some(12.0));
        let cells: Vec<_> = design.cells.iter().map(|c| c.count).collect();
        assert_eq!(cells, [2, 2, 1]);
    }
    assert!(
        yosys::parse_json(&serde_json::json!([]))
            .design(None)
            .is_none()
    );
}

#[test]
fn cells_have_categories() {
    for (category, cells) in [
        (
            "sequential",
            &[
                "sky130_fd_sc_hd__sedfxtp_1",
                "sky130_fd_sc_hd__dlxtp_1",
                "DFF_X1",
                "$_SDFF_PP0_",
                "sg13g2_dfrbp_1",
            ][..],
        ),
        (
            "buffer",
            &[
                "sky130_fd_sc_hd__clkbuf_4",
                "sky130_fd_sc_hd__clkdlybuf4s15_1",
                "sky130_fd_sc_hd__dlygate4sd3_1",
                "gf180mcu_fd_sc_mcu7t5v0__inv_1",
                "BUFx2_ASAP7_75t_R",
                "$_NOT_",
            ],
        ),
        (
            "macro",
            &[
                "sky130_sram_1kbyte_1rw1r_32x256_8",
                "fakeram45_64x32",
                "gf180mcu_fd_ip_sram__sram512x8m8wm1",
                "RM_IHPSG13_1P_256x48",
            ],
        ),
        (
            "other",
            &[
                "sky130_fd_sc_hd__conb_1",
                "LOGIC0_X1",
                "TAPCELL_X1",
                "$scopeinfo",
            ],
        ),
        (
            "combinational",
            &[
                "sky130_fd_sc_hd__nand2_1",
                "sky130_fd_sc_hd__dlclkp_1",
                "$_AND_",
                "sg13g2_mux2_1",
            ],
        ),
    ] {
        for cell in cells {
            assert_eq!(yosys::category(cell), category, "{cell}");
        }
    }
}

mod devices {
    use super::*;
    use openhighway_core::{
        AnalogDeviceType as Type, AnalogOpReportRequest, CoreError, DeviceOpEntry,
        OperatingRegion as Region,
    };

    /// Filtered output of ngspice 47 for an amplifier with models of three PDKs.
    const SKY130: &str = include_str!("fixtures/devices_op_sky130A.txt");
    const GF180: &str = include_str!("fixtures/devices_op_gf180mcuD.txt");
    const SG13G2: &str = include_str!("fixtures/devices_op_ihp-sg13g2.txt");

    fn device<'a>(table: &'a DeviceTable, instance: &str) -> &'a DeviceOpEntry {
        let mut devices = table.devices.iter();
        let found = devices.find(|d| d.instance.contains(instance));
        found.unwrap_or_else(|| panic!("no {instance} in {:#?}", table.devices))
    }

    fn near(value: Option<f64>, expected: f64) {
        let value = value.unwrap();
        let tolerance = 1e-3 * expected.abs();
        assert!(
            (value - expected).abs() <= tolerance,
            "{value} != {expected}"
        );
    }

    #[test]
    fn transistors_of_all_pdks_are_understood() {
        let table = parse_device_table(SKY130);
        assert_eq!(
            (table.supply_v, table.temperature_c),
            (Some(1.8), Some(25.0))
        );
        near(table.total_power_mw, 0.05);
        assert_eq!(table.devices.len(), 6);
        assert_eq!(
            table.devices[0].instance,
            "m.x1.xm1.msky130_fd_pr__nfet_01v8"
        );
        let m4 = device(&table, "xm4");
        assert_eq!(m4.model, "sky130_fd_pr__pfet_01v8");
        assert_eq!(
            (m4.device_type, m4.region),
            (Type::Pmos, Region::Saturation)
        );
        near(m4.id_ua, 9.00285);
        near(m4.vov_v, 1.0588 - 0.985373);
        near(m4.headroom_v, 0.90216 - 0.12028);
        near(m4.gm_us, 121.399);
        near(m4.gm_id, 121.399 / 9.00285);
        near(m4.ro_kohm, 1e3 / 0.941561);
        near(m4.cgg_ff, 24.1113);

        let table = parse_device_table(GF180);
        assert_eq!(table.devices.len(), 6);
        let m6 = device(&table, "xm6");
        assert_eq!(
            (m6.model.as_str(), m6.device_type),
            ("nfet_03v3", Type::Nmos)
        );
        assert_eq!(device(&table, "xm3").device_type, Type::Pmos);
        near(m6.vth_v, 0.713113);

        // Resistors are compiled models like the transistors, but are none.
        let table = parse_device_table(SG13G2);
        assert_eq!(table.devices.len(), 7);
        let m3 = device(&table, "xm3");
        assert_eq!(
            (m3.device_type, m3.region),
            (Type::Pmos, Region::Saturation)
        );
        near(m3.vdsat_v, 0.147764);
        let q1 = device(&table, "xq1");
        assert_eq!(
            (q1.model.as_str(), q1.device_type),
            ("npn13g2_nx_vbic", Type::Npn)
        );
        assert_eq!(q1.region, Region::ForwardActive);
        near(q1.id_ua, 688.996);
        near(q1.vgs_v, 0.839085);
        near(q1.vds_v, 1.039896);
        // Its output conductance is negative.
        assert_eq!((q1.ro_kohm, q1.headroom_v), (None, None));
        assert_eq!(table.non_saturated(), 0);
    }

    fn mosfet(name: &str, model: &str, [id, vgs, vds, vth, vdsat]: [f64; 5]) -> String {
        format!(
            "{name}:\n    model              = {model}\n    id                 = {id:e}\n    \
             vgs                = {vgs}\n    vds                = {vds}\n    \
             vth                = {vth}\n    vdsat              = {vdsat}\n"
        )
    }

    #[test]
    fn regions_follow_from_voltages_and_currents() {
        let region = |values: [f64; 5]| {
            let table = parse_device_table(&mosfet("m1", "nch.3", values));
            assert_eq!(table.devices[0].model, "nch");
            table.devices[0].region
        };
        assert_eq!(region([1e-5, 0.8, 0.5, 0.6, 0.2]), Region::Saturation);
        assert_eq!(region([1e-5, 0.8, 0.2, 0.6, 0.2]), Region::Saturation);
        assert_eq!(region([1e-5, 0.8, 0.1, 0.6, 0.2]), Region::Linear);
        assert_eq!(region([1e-7, 0.55, 0.5, 0.6, 0.1]), Region::Subthreshold);
        assert_eq!(region([1e-10, 0.3, 0.5, 0.6, 0.1]), Region::Subthreshold);
        assert_eq!(region([9e-11, 0.3, 0.5, 0.6, 0.1]), Region::Cutoff);
        assert_eq!(region([9e-13, 0.8, 0.0, 0.6, 0.2]), Region::Cutoff);
        // Reverse operation, as in a transmission gate: what is called the drain is the source.
        assert_eq!(region([2e-4, 0.5, -0.2, 0.6, 0.1]), Region::Saturation);
        // Extracted netlists do so with a diode, whose gate seems to be at the source then.
        let table = parse_device_table(&mosfet("m1", "nch.3", [-1e-5, 0.0, -0.8, 0.6, 0.2]));
        let diode = &table.devices[0];
        assert_eq!(diode.region, Region::Saturation);
        near(diode.id_ua, 10.0);
        near(diode.vgs_v, 0.8);
        near(diode.vds_v, 0.8);
        near(diode.vov_v, 0.2);
        near(diode.headroom_v, 0.6);
        // This one is really off, and that one on, whatever the names of the terminals are.
        assert_eq!(region([-1e-13, -0.8, -0.8, 0.6, 0.2]), Region::Cutoff);
        assert_eq!(region([-1e-5, 0.9, -0.05, 0.6, 0.2]), Region::Linear);
        let incomplete = parse_device_table("m1:\n    id = 1e-6\n    vds = 1\n");
        assert_eq!(incomplete.devices[0].region, Region::Unknown);

        let bipolar = |ic: f64, vbe: f64, vbc: f64| {
            let text = format!(
                "q1:\n    model = my_pnp\n    ic = {ic}\n    vbe = {vbe}\n    vbc = {vbc}\n"
            );
            let device = parse_device_table(&text).devices.remove(0);
            assert_eq!(device.device_type, Type::Pnp);
            (device.region, device.id_ua.unwrap().signum())
        };
        assert_eq!(bipolar(-1e-6, 0.6, -1.2), (Region::ForwardActive, 1.0));
        assert_eq!(bipolar(-1e-6, 0.7, 0.6), (Region::Saturation, 1.0));
        assert_eq!(bipolar(1e-6, -0.5, 0.6), (Region::Reverse, -1.0));
        assert_eq!(bipolar(-1e-15, 0.0, -1.0).0, Region::Cutoff);
    }

    #[test]
    fn simple_models_of_the_user_are_understood() {
        // Level 1 models have a parameter of another name, with the sign of the type.
        let text = "model drv pmos\nm.x1.m2:\n    model              = x1:drv\n    \
             id                 = 4e-06\n    vgs                = 0.9\n    \
             vds                = 0.8\n    von                = -0.5\n    \
             vdsat              = -0.4\nd1:\n    model              = dd\n    \
             vd                 = 0.6\n    id                 = 0.0001\n";
        let table = parse_device_table(text);
        let (m2, d1) = (device(&table, "m2"), device(&table, "d1"));
        assert_eq!(
            (m2.device_type, m2.region),
            (Type::Pmos, Region::Saturation)
        );
        near(m2.vth_v, 0.5);
        near(m2.vov_v, 0.4);
        near(m2.headroom_v, 0.4);
        assert_eq!(d1.device_type, Type::Diode);
        near(d1.vds_v, 0.6);
        assert_eq!(table.total_power_mw, None);
        let empty = parse_device_table("");
        assert!(empty.devices.is_empty() && empty.supply_v.is_none());
    }

    #[test]
    fn supplies_deliver_the_power() {
        let source =
            |name: &str, watts: f64| format!("{name}:\n    p                  = {watts}\n");
        let power = |sources: &[(&str, f64)]| {
            let sources = sources.iter().map(|(name, watts)| source(name, *watts));
            parse_device_table(&sources.collect::<String>()).total_power_mw
        };
        // An amplifier whose bias current comes from an ideal source at the supply: the supply also
        // delivers what goes through that one.
        let amplifier = [("vdd", -71.46e-6), ("ib", 32.1e-6), ("vin", 0.0)];
        near(power(&amplifier), 0.07146);
        // One that drives current into the circuit, and a source that absorbs some.
        near(power(&[("vdd", -1e-3), ("ib", -2e-3)]), 1.0);
        near(
            power(&[("v.x1.vdd", -1e-3), ("vio", -2e-3), ("vref", 5e-4)]),
            3.0,
        );
        assert_eq!(power(&[("vdd", 0.0)]), Some(0.0));
        assert_eq!(power(&[("vdd", 1e-3)]), Some(0.0));
        assert_eq!(power(&[("ib", -1e-3)]), None);
    }

    #[test]
    fn reports_name_corners_and_problems() {
        let ws = Fixture::new("op");
        let report = |corner: Option<&str>| {
            let request = AnalogOpReportRequest {
                project_id: "p".into(),
                corner: corner.map(String::from),
            };
            analog_op_report(&ws.0, &request)
        };
        assert!(matches!(report(None), Err(CoreError::NotFound(_))));
        let mut weak = String::from("supply_v = 1.62\n");
        weak += &mosfet("m.xm1.m0", "nfet", [1e-5, 0.8, 0.168, 0.6, 0.2]);
        weak += &mosfet("m.xm2.m0", "nfet", [1e-5, 0.8, 0.22, 0.6, 0.2]);
        weak += &mosfet("m.xm3.m0", "pfet", [0.0, 0.0, 0.5, 0.6, 0.1]);
        weak += &mosfet("m.xm4.m0", "pfet", [1e-5, 0.8, 0.26, 0.6, 0.2]);
        for i in 5..15 {
            weak += &mosfet(&format!("m.xm{i}.m0"), "nfet", [1e-8, 0.5, 0.3, 0.6, 0.1]);
        }
        let dummy = mosfet("m.xm15.m0", "pfet", [-1e-24, 0.0, 0.0, 0.6, 0.1]);
        // What the table of the corners shows is what the warnings say: one, one and ten.
        for text in [weak.clone(), weak.clone() + &dummy] {
            assert_eq!(parse_device_table(&text).non_saturated(), 12);
        }
        weak += &dummy;
        ws.file("sim_ss_125c/devices_op.txt", &weak, 0);
        ws.file("sim_ff_m40c/ngspice.log", "", 0);
        // Without the typical corner, the first one is shown.
        assert_eq!(report(None).unwrap().corner, "ss_125c");
        ws.file("sim_tt_25c/devices_op.txt", SKY130, 0);
        let typical = report(None).unwrap();
        assert_eq!(typical.corner, "tt_25c");
        assert_eq!(typical.available_corners, ["ss_125c", "tt_25c"]);
        assert_eq!(typical.supply_v, Some(1.8));
        assert!(typical.warnings.is_empty(), "{:?}", typical.warnings);

        let weak = report(Some("ss_125c")).unwrap();
        assert_eq!(weak.devices[9].instance, "m.xm10.m0");
        assert_eq!(
            weak.warnings[0],
            "1 MOSFET in the linear region, with the headroom to saturation: m.xm1.m0 (-32 mV)."
        );
        assert_eq!(weak.warnings[1], "1 MOSFET switched off: m.xm3.m0.");
        assert!(weak.warnings[2].starts_with("10 MOSFETs below the threshold"));
        assert!(weak.warnings[2].ends_with("m.xm12.m0 (200 mV), and 2 more."));
        assert!(weak.warnings[3].ends_with(": m.xm2.m0 (20 mV)."));
        assert_eq!(
            weak.warnings[4],
            "1 MOSFET with all terminals connected to each other, as dummies have, not counted: m.xm15.m0."
        );
        assert_eq!(weak.warnings.len(), 5);
        let dummy = weak.devices.last().unwrap();
        assert_eq!((dummy.region, dummy.headroom_v), (Region::Unknown, None));
        for corner in ["ff_m40c", "../sim_tt_25c", ""] {
            assert!(matches!(report(Some(corner)), Err(CoreError::NotFound(_))));
        }
    }
}

/// What OpenROAD prints for a net.
fn ir_report(net: &str, corner: &str, supply: &str, worst: &str) -> String {
    format!(
        "[INFO PSM-0040] All shapes on net {net} are connected.\n\
         ########## IR report #################\n\
         Net              : {net}\n\
         Corner           : {corner}\n\
         Total power      : 9.16e-04 W\n\
         Supply voltage   : {supply} V\n\
         Worstcase voltage: 1.80e+00 V\n\
         Average voltage  : 1.80e+00 V\n\
         Average IR drop  : 1.80e-04 V\n\
         Worstcase IR drop: {worst} V\n\
         Percentage drop  : 0.03 %\n\
         ######################################\n"
    )
}

#[test]
fn tells_the_timing_at_every_corner_of_librelane() {
    let ws = Fixture::new("librelane-corners");
    let run = "runs/openhighway";
    let config = r#"{"DEFAULT_CORNER": "nom_tt_025C_1v80",
        "STA_CORNERS": ["nom_tt_025C_1v80", "min_ff_n40C_1v95", "max_ss_100C_1v60"]}"#;
    ws.file(&format!("{run}/resolved.json"), config, 95);
    let step = format!("{run}/55-openroad-stapostpnr");
    ws.file(
        &format!("{step}/nom_tt_025C_1v80/max.rpt"),
        TYPICAL_SETUP,
        70,
    );
    ws.file(
        &format!("{step}/nom_tt_025C_1v80/power.rpt"),
        LIBRELANE_POWER,
        70,
    );
    ws.file(&format!("{step}/max_ss_100C_1v60/max.rpt"), SLOW_SETUP, 70);
    ws.file(&format!("{step}/max_ss_100C_1v60/min.rpt"), SLOW_HOLD, 70);
    ws.file(
        &format!("{step}/min_ff_n40C_1v95/max.rpt"),
        "No paths found.",
        70,
    );
    let slack =
        |title: &str, value: &str| format!("\n=====\n{title}\n======\nmin_ff_n40C_1v95: {value}\n");
    for (file, text) in [
        ("ws.max.rpt", slack("Worst Slack (Setup)", "1e+30")),
        ("ws.min.rpt", slack("Worst Slack (Hold)", "-0.0213")),
        (
            "tns.min.rpt",
            slack("Total Negative Slack (Hold)", "-0.125"),
        ),
    ] {
        ws.file(&format!("{step}/min_ff_n40C_1v95/{file}"), &text, 70);
    }
    let state = r#"{"def": "top.def", "metrics": {
        "timing__setup__ws__corner:nom_tt_025C_1v80": 5.6535320247726295,
        "timing__setup__tns__corner:nom_tt_025C_1v80": 0,
        "timing__hold__ws__corner:nom_tt_025C_1v80": 0.3150645944427341,
        "timing__hold__tns__corner:nom_tt_025C_1v80": 0,
        "design__max_slew_violation__count__corner:nom_tt_025C_1v80": 3,
        "design__max_cap_violation__count__corner:nom_tt_025C_1v80": 0,
        "timing__hold_r2r__ws__corner:nom_tt_025C_1v80": Infinity,
        "timing__setup__ws": -7}}"#;
    ws.file(&format!("{step}/state_out.json"), state, 70);

    let report = ws.report();
    let [typical, fast, slow] = &report.sta_corners[..] else {
        panic!("{:?}", report.sta_corners);
    };
    assert_eq!(typical.corner_name, "nom_tt_025C_1v80");
    assert_eq!(typical.setup_wns_ns, Some(5.653532));
    assert_eq!(typical.setup_tns_ns, Some(0.0));
    assert_eq!(typical.hold_wns_ns, Some(0.315065));
    assert_eq!(typical.max_slew_violations, Some(3));
    assert_eq!(typical.max_cap_violations, Some(0));
    assert_eq!(typical.total_power_mw, Some(11.62956));
    assert!(!typical.passed, "slew violations");
    // Without metrics, the reports have the same.
    assert_eq!(fast.corner_name, "min_ff_n40C_1v95");
    assert_eq!(fast.setup_wns_ns, None);
    assert_eq!(fast.hold_wns_ns, Some(-0.0213));
    assert_eq!(fast.hold_tns_ns, Some(-0.125));
    assert!(!fast.passed);
    // And if there is only a list of paths, the worst one counts.
    assert_eq!(slow.corner_name, "max_ss_100C_1v60");
    assert_eq!(slow.setup_wns_ns, Some(-2.590738));
    assert!(slow.hold_wns_ns.unwrap() > 0.0);
    assert_eq!(slow.setup_tns_ns, None);
    assert!(!slow.passed);
    let worst = &report.critical_paths[0];
    assert_eq!(worst.corner.as_deref(), Some("max_ss_100C_1v60"));
    assert!(report.ir_drop.is_empty());
}

#[test]
fn names_the_corner_of_steps_that_have_only_one() {
    let ws = Fixture::new("librelane-one-corner");
    let path = "runs/openhighway/36-openroad-stamidpnr/max.rpt";
    ws.file(path, TYPICAL_SETUP, 5);
    let title = "======================= nom_tt_025C_1v80 Corner =======";
    let named = ws.report().sta_corners;
    let expected = match TYPICAL_SETUP.contains(title) {
        true => "nom_tt_025C_1v80",
        false => "default",
    };
    assert_eq!(named[0].corner_name, expected);
    ws.file(path, &format!("{title}\n{TYPICAL_SETUP}"), 5);
    let report = ws.report();
    assert_eq!(report.sta_corners[0].corner_name, "nom_tt_025C_1v80");
    assert!(report.sta_corners[0].passed);
}

#[test]
fn reads_the_voltage_drop_of_librelane() {
    let ws = Fixture::new("librelane-drop");
    let run = "runs/openhighway";
    ws.file(
        &format!("{run}/12-openroad-staprepnr/max.rpt"),
        TYPICAL_SETUP,
        20,
    );
    let step = format!("{run}/56-openroad-irdropreport");
    let corner = "nom_tt_025C_1v80";
    let report = ir_report("VPWR", corner, "1.80e+00", "5.67e-04")
        + &ir_report("VGND", corner, "0.00e+00", "9.10e-02");
    ws.file(&format!("{step}/irdrop.rpt"), &report, 10);
    let [power, ground] = &ws.report().ir_drop[..] else {
        panic!("{:?}", ws.report().ir_drop);
    };
    assert_eq!(power.net_name, "VPWR");
    assert_eq!(power.corner_name.as_deref(), Some(corner));
    assert_eq!(power.supply_v, Some(1.8));
    assert_eq!(power.worst_drop_mv, 0.567);
    assert_eq!(power.avg_drop_mv, Some(0.18));
    assert_eq!(power.drop_pct, Some(0.0315));
    assert!(power.passed);
    // The drop of the ground is compared to the supply, too.
    assert_eq!(
        (ground.net_name.as_str(), ground.supply_v),
        ("VGND", Some(1.8))
    );
    assert_eq!(ground.worst_drop_mv, 91.0);
    assert!(!ground.passed, "more than 5 %: {ground:?}");

    // The metrics have more digits.
    let metrics = r#"{
        "design_powergrid__voltage__worst__net:VPWR__corner:nom_tt_025C_1v80": 1.79943,
        "design_powergrid__drop__average__net:VPWR__corner:nom_tt_025C_1v80": 0.000179757,
        "design_powergrid__drop__worst__net:VPWR__corner:nom_tt_025C_1v80": 0.000566734,
        "design_powergrid__voltage__worst__net:VGND__corner:nom_tt_025C_1v80": 0.000473811,
        "design_powergrid__drop__worst__net:VGND__corner:nom_tt_025C_1v80": 0.000473811,
        "design_powergrid__drop__worst__net:VGND": 0.000473811,
        "flow__errors__count": 0}"#;
    ws.file(&format!("{step}/or_metrics_out.json"), metrics, 10);
    let precise = ws.report().ir_drop;
    assert_eq!(precise.len(), 2);
    assert_eq!(precise[0].worst_drop_mv, 0.566734);
    assert_eq!(precise[1].worst_drop_mv, 0.473811);
    assert!(precise.iter().all(|net| net.passed));
    // They are enough to know the supply.
    std::fs::remove_file(ws.0.join(format!(".openhighway-work/p/{step}/irdrop.rpt"))).unwrap();
    let without_report = ws.report().ir_drop;
    assert_eq!(without_report[0].supply_v, Some(1.8));
    assert_eq!(without_report[1].supply_v, Some(1.8));
    assert_eq!(without_report[1].drop_pct, Some(0.026323));
}

#[test]
fn tells_the_timing_and_the_voltage_drop_of_orfs() {
    let ws = Fixture::new("orfs-signoff");
    let dir = "reports/asap7/top/base";
    let finish = "worst slack max 2.12\ntns max 0.00\nmax slew violation count 0\n";
    ws.file(&format!("{dir}/6_finish.rpt"), finish, 50);
    ws.file(&format!("{dir}/6_openhighway_timing.rpt"), ORFS_TIMING, 10);
    let metadata = r#"{"run__flow__platform__time_units": "1ps",
        "cts__timing__setup__ws": -99,
        "finish__timing__setup__ws": -12.5, "finish__timing__setup__tns": -40,
        "finish__timing__hold__ws": 1e30, "finish__timing__hold__tns": 0,
        "finish__timing__drv__max_slew": 0, "finish__timing__drv__max_cap": 2,
        "finish__power__total": 0.000897919,
        "finish__design_powergrid__drop__average__net__VDD__corner__default": 0.0171,
        "finish__design_powergrid__drop__worst__net__VDD__corner__default": 0.0385,
        "finish__design_powergrid__voltage__worst__net__VDD__corner__default": 0.7315,
        "finish__design_powergrid__drop__worst__net__VSS__corner__default": 0.0386,
        "finish__design_powergrid__voltage__worst__net__VSS__corner__default": 0.0386}"#;
    ws.file(&format!("{dir}/metadata.json"), metadata, 40);
    let report = ws.report();
    let [corner] = &report.sta_corners[..] else {
        panic!("{:?}", report.sta_corners);
    };
    assert_eq!(corner.corner_name, "typical");
    assert_eq!(corner.setup_wns_ns, Some(-0.0125));
    assert_eq!(corner.setup_tns_ns, Some(-0.04));
    assert_eq!(corner.hold_wns_ns, None);
    assert_eq!(corner.max_cap_violations, Some(2));
    assert!(corner.total_power_mw.is_some());
    assert!(!corner.passed);
    assert_eq!(report.critical_paths[0].corner.as_deref(), Some("typical"));
    let nets: Vec<_> = report.ir_drop.iter().collect();
    assert_eq!(nets.len(), 2);
    assert_eq!(
        (nets[0].supply_v, nets[0].drop_pct),
        (Some(0.77), Some(5.0))
    );
    assert!(nets[0].passed, "5 % is allowed");
    assert_eq!(nets[0].avg_drop_mv, Some(17.1));
    assert!(!nets[1].passed);
    assert_eq!(nets[1].corner_name.as_deref(), Some("typical"));

    // The metrics are left from an earlier run.
    ws.file(&format!("{dir}/6_finish.rpt"), finish, 5);
    let report = ws.report();
    assert_eq!(report.sta_corners[0].setup_wns_ns, Some(0.00212));
    assert!(report.sta_corners[0].passed);
    assert!(report.ir_drop.is_empty());
    // Or the flow has been run again up to an earlier stage.
    let earlier = "worst slack max -3\ntns max -5\n";
    ws.file(&format!("{dir}/4_cts_final.rpt"), earlier, 4);
    ws.file(&format!("{dir}/metadata.json"), metadata, 3);
    std::fs::remove_file(ws.0.join(format!(".openhighway-work/p/{dir}/6_finish.rpt"))).unwrap();
    std::fs::remove_file(ws.0.join(format!(
        ".openhighway-work/p/{dir}/6_openhighway_timing.rpt"
    )))
    .unwrap();
    let report = ws.report();
    assert_eq!(report.stage.as_deref(), Some("cts"));
    assert_eq!(report.sta_corners[0].setup_wns_ns, Some(-0.099));
    assert!(report.ir_drop.is_empty(), "only known in the end");
}
