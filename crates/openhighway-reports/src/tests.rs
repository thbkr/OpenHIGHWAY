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
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("oh-reports-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Writes a file of the project `p`, `age` seconds ago.
    fn file(&self, path: &str, content: &str, age: u64) {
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
