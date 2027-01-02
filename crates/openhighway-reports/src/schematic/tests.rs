use chrono::Utc;
use openhighway_core::{CoreError, DesignReport, RunMetrics};
use openhighway_workspace::{append_run, save_report_snapshot};
use serde_json::json;

use super::*;
use crate::design_report;
use crate::tests::Fixture;

const ORFS_TIMING: &str = include_str!("../fixtures/orfs_timing.rpt");
const SLOW_SETUP: &str = include_str!("../fixtures/librelane_max_ss_max.rpt");
const SLOW_HOLD: &str = include_str!("../fixtures/librelane_max_ss_min.rpt");
const TIMING: &str = include_str!("../fixtures/timing.rpt");
const DEF: &str = include_str!("../fixtures/top.def");
const CELLS: &str = "MACRO inv\n  SIZE 2 BY 1 ;\nEND inv\nMACRO sram\n  SIZE 8 BY 16 ;\nEND sram\n";
const ORFS: &str = "reports/sky130hd/top/base/6_openhighway_timing.rpt";

fn draw(
    fixture: &Fixture,
    run_id: Option<&str>,
    max_paths: Option<usize>,
) -> PathSchematicsResponse {
    let request = PathSchematicsRequest {
        project_id: "p".into(),
        run_id: run_id.map(String::from),
        max_paths,
    };
    path_schematics(&fixture.0, &LayoutStore::new(fixture.0.clone()), &request).unwrap()
}

fn ids(response: &PathSchematicsResponse) -> Vec<&str> {
    response.paths.iter().map(|p| p.path_id.as_str()).collect()
}

fn run(fixture: &Fixture, id: &str) -> RunRecord {
    let report = design_report(&fixture.0, "p").unwrap();
    let report = Some(report).filter(|report| !report.critical_paths.is_empty());
    let snapshot = report.map(|r| save_report_snapshot(&fixture.0, "p", id, &r).unwrap());
    RunRecord {
        run_id: id.into(),
        label: id.into(),
        project_id: "p".into(),
        backend_id: "orfs".into(),
        pdk: "sky130hd".into(),
        started_at: Utc::now(),
        finished_at: None,
        duration_secs: None,
        succeeded: true,
        metrics: RunMetrics::default(),
        config_snapshot: None,
        sources_fingerprint: None,
        target_node_id: None,
        layout_snapshot_path: None,
        report_snapshot_path: snapshot,
        sim_view: None,
        floorplan_snapshot: None,
    }
}

fn add_run(fixture: &Fixture, id: &str) {
    append_run(&fixture.0, &run(fixture, id)).unwrap();
}

#[test]
fn draws_every_cell_between_two_flip_flops() {
    let fixture = Fixture::new("schematic-orfs");
    fixture.file(ORFS, ORFS_TIMING, 0);
    let response = draw(&fixture, None, None);
    assert_eq!(response.stage.as_deref(), Some("finish"));
    assert_eq!(response.warnings, [""; 0]);
    assert_eq!(
        ids(&response),
        ["setup-1", "setup-2", "setup-3", "hold-1", "hold-2"]
    );
    // The same as in the design report.
    let report = design_report(&fixture.0, "p").unwrap();
    for (path, timing) in response.paths.iter().zip(&report.critical_paths) {
        assert_eq!(
            (path.rank, &path.path_type),
            (timing.rank, &timing.path_type)
        );
        assert_eq!(
            (&path.startpoint, &path.endpoint),
            (&timing.startpoint, &timing.endpoint)
        );
        assert_eq!(path.slack_ns, timing.slack_ns);
    }

    let path = &response.paths[0];
    assert_eq!(path.report_line, Some(41));
    assert_eq!(path.logic_levels, 15);
    let first = &path.nodes[0];
    // The clock tree before it is left out.
    assert_eq!(first.instance_name, "u_fifo/rp[0]$_DFFE_PN0P_");
    assert_eq!(first.symbol, GateSymbolKind::Dff);
    assert_eq!(
        (first.input_pin.as_deref(), first.output_pin.as_deref()),
        (Some("CLK"), Some("Q"))
    );
    assert_eq!(
        (first.cell_delay_ns, first.net_delay_ns, first.arrival_ns),
        (0.46, 0.0, 0.79)
    );
    assert_eq!(
        (first.fanout, first.cap_pf, first.slew_ns),
        (Some(5), Some(0.03), Some(0.17))
    );
    assert_eq!(first.transition.as_deref(), Some("rise"));
    let adder = path
        .nodes
        .iter()
        .find(|n| n.instance_name == "u_accum/_471_")
        .unwrap();
    assert_eq!(adder.symbol, GateSymbolKind::Adder);
    assert_eq!(
        (adder.input_pin.as_deref(), adder.output_pin.as_deref()),
        (Some("B"), Some("SUM"))
    );
    assert_eq!(adder.transition.as_deref(), Some("rise"));
    let last = path.nodes.last().unwrap();
    assert_eq!(
        (last.input_pin.as_deref(), last.output_pin.as_deref()),
        (Some("D"), None)
    );
    assert_eq!(
        (last.cell_delay_ns, last.arrival_ns, last.fanout),
        (0.0, 5.18, None)
    );

    assert_eq!(path.edges.len(), path.nodes.len() - 1);
    let edge = &path.edges[0];
    assert_eq!(
        (edge.from_index, edge.to_index, edge.net_name.as_str()),
        (0, 1, "u_fifo/rp[0]")
    );
    assert_eq!(
        (edge.fanout, edge.cap_pf, edge.slew_ns),
        (Some(5), Some(0.03), Some(0.17))
    );
    // Delays add up to the time from the clock pin of the first flip-flop to the last one, which
    // the report rounds.
    assert!(
        (path.data_path_delay_ns - (5.18 - 0.34)).abs() < 0.05,
        "{}",
        path.data_path_delay_ns
    );
    let shares: f64 = path.nodes.iter().map(|node| node.delay_share_pct).sum();
    assert!((shares - 100.0).abs() < 0.2, "{shares}");
    // None has a fifth of the delay, so only the slowest one counts.
    let slow: Vec<_> = path
        .nodes
        .iter()
        .filter(|node| node.is_bottleneck)
        .collect();
    assert_eq!((slow.len(), slow[0].cell_delay_ns), (1, 0.54));
}

#[test]
fn ports_are_the_ends_of_a_path() {
    let fixture = Fixture::new("schematic-ports");
    fixture.file(ORFS, ORFS_TIMING, 0);
    let response = draw(&fixture, None, None);
    let path = response
        .paths
        .iter()
        .find(|path| path.startpoint == "rst_n")
        .unwrap();
    let port = &path.nodes[0];
    assert_eq!(
        (port.instance_name.as_str(), port.cell_type.as_str()),
        ("rst_n", "in")
    );
    assert_eq!(
        (port.symbol, &port.input_pin, &port.output_pin),
        (GateSymbolKind::PortIn, &None, &None)
    );
    assert_eq!((port.arrival_ns, port.cell_delay_ns), (0.8, 0.0));
    assert_eq!(path.edges[0].net_name, "rst_n");
    assert_eq!(path.nodes.len(), 3);
    // Not with what the constraints allow outside of the chip.
    assert_eq!(path.data_path_delay_ns, 0.55);
    assert!(path.nodes[1].is_bottleneck && !path.nodes[2].is_bottleneck);

    let output = "Startpoint: r (rising edge-triggered flip-flop clocked by c)
Endpoint: y (output port clocked by c)
Path Group: c
Path Type: max

  Delay    Time   Description
---------------------------------------------------------
   0.00    0.00   clock c (rise edge)
   0.00    0.00 ^ r/CK (DFF_X1)
   0.09    0.09 v r/Q (DFF_X1)
   0.02    0.11 ^ b/ZN (INV_X1)
   0.03    0.14 ^ y (out)
           0.14   data arrival time

           1.00   data required time
---------------------------------------------------------
           0.86   slack (MET)
";
    // Without the inputs of the cells and the names of the nets.
    fixture.file(ORFS, output, 0);
    let path = draw(&fixture, None, None).paths.remove(0);
    let symbols: Vec<_> = path.nodes.iter().map(|node| node.symbol).collect();
    assert_eq!(
        symbols,
        [
            GateSymbolKind::Dff,
            GateSymbolKind::Inv,
            GateSymbolKind::PortOut
        ]
    );
    assert_eq!(
        (&path.nodes[1].input_pin, path.nodes[1].cell_delay_ns),
        (&None, 0.02)
    );
    assert_eq!(
        (path.nodes[2].net_delay_ns, path.nodes[2].arrival_ns),
        (0.03, 0.14)
    );
    let nets: Vec<_> = path
        .edges
        .iter()
        .map(|edge| edge.net_name.as_str())
        .collect();
    assert_eq!(nets, ["r/Q", "b/ZN"]);
}

#[test]
fn draws_the_worst_corner_of_librelane() {
    let fixture = Fixture::new("schematic-librelane");
    let step = "runs/openhighway/55-openroad-stapostpnr/max_ss_100C_1v60";
    fixture.file(&format!("{step}/max.rpt"), SLOW_SETUP, 0);
    fixture.file(&format!("{step}/min.rpt"), SLOW_HOLD, 0);
    let response = draw(&fixture, None, Some(1));
    assert_eq!(ids(&response), ["setup-1"]);
    let path = &response.paths[0];
    assert_eq!(path.corner.as_deref(), Some("max_ss_100C_1v60"));
    assert_eq!(path.nodes[0].instance_name, "_1180_");
    assert_eq!(path.nodes[0].cell_delay_ns, 0.788859);
    assert_eq!(path.nodes[1].net_delay_ns, 0.000762);
    assert_eq!(path.nodes[2].symbol, GateSymbolKind::Mux);
    assert_eq!(path.edges[0].net_name, "u_fifo.rp[0]");
    assert!(
        path.report_file
            .as_ref()
            .unwrap()
            .ends_with("max_ss_100C_1v60/max.rpt")
    );
}

#[test]
fn both_kinds_of_paths_have_their_share() {
    let path = |path_type: &str, rank| {
        KnownPath::Summary(TimingPath {
            rank,
            path_type: path_type.into(),
            startpoint: "a".into(),
            endpoint: "b".into(),
            clock_group: None,
            corner: None,
            slack_ns: 0.0,
            arrival_ns: None,
            required_ns: None,
            logic_levels: None,
        })
    };
    let count = |setup: u32, hold: u32, max_paths: usize| {
        let setup = (1..=setup).map(|rank| path("setup", rank));
        let paths = setup.chain((1..=hold).map(|rank| path("hold", rank)));
        let chosen = choose(paths.collect(), max_paths);
        let setup = chosen.iter().filter(|p| p.timing().path_type == "setup");
        (setup.count(), chosen.len())
    };
    assert_eq!(count(10, 5, 12), (8, 12));
    assert_eq!(count(10, 5, 15), (10, 15));
    assert_eq!(count(10, 5, 1), (1, 1));
    assert_eq!(count(0, 5, 1), (0, 1));
    assert_eq!(count(10, 1, 12), (10, 11));
    assert_eq!(count(20, 1, 12), (11, 12));
    assert_eq!(count(2, 30, 12), (2, 12));
    assert_eq!(count(0, 0, 12), (0, 0));
}

#[test]
fn the_number_of_paths_has_limits() {
    let fixture = Fixture::new("schematic-limits");
    let header = "Path Type: max\n 0.10 0.10 ^ r/Q (DFF_X1)\n 0.10 data arrival time\n";
    let paths =
        (0..40).map(|i| format!("Startpoint: r\nEndpoint: e{i}\n{header} 0.{i:02} slack (MET)\n"));
    fixture.file(ORFS, &paths.collect::<String>(), 0);
    assert_eq!(draw(&fixture, None, None).paths.len(), 12);
    assert_eq!(draw(&fixture, None, Some(0)).paths.len(), 1);
    let all = draw(&fixture, None, Some(1000));
    assert_eq!(all.paths.len(), 30);
    assert_eq!(all.paths[29].path_id, "setup-30");
}

#[test]
fn cells_lead_to_the_layout_and_to_the_sources() {
    let fixture = Fixture::new("schematic-probe");
    let results = "results/sky130hd/top/base";
    fixture.file(&format!("{results}/6_final.def"), DEF, 0);
    fixture.file(&format!("{results}/6_final.def.cells"), CELLS, 0);
    fixture.file(ORFS, TIMING, 0);
    fixture.file(
        "config.mk",
        "export DESIGN_NAME = top\nexport VERILOG_FILES = \\\n    rtl/top.v\n",
        0,
    );
    std::fs::create_dir_all(fixture.0.join("rtl")).unwrap();
    let code =
        "module top (input a);\n  wire n2;\n  inv u1 (.Y(n1));\n  sram ram (.D(n2));\nendmodule\n";
    std::fs::write(fixture.0.join("rtl/top.v"), code).unwrap();
    let response = draw(&fixture, None, None);
    let def = format!(".openhighway-work/p/{results}/6_final.def");
    assert_eq!(response.layout_document.as_ref(), Some(&def));
    let path = &response.paths[0];
    assert_eq!(path.layout_document.as_ref(), Some(&def));
    let [u1, u2, ram] = path.nodes.as_slice() else {
        panic!("{:?}", path.nodes)
    };
    assert_eq!(u1.layout_bounds_um, Some([0.0, 0.0, 2.0, 1.0]));
    assert_eq!(u2.layout_bounds_um, Some([30.0, 1.0, 32.0, 2.0]));
    // From the middle of one cell to that of the other.
    assert_eq!(path.edges[0].manhattan_um, Some(31.0));
    // The name of the cell does not tell, but the layout does.
    assert_eq!(
        (ram.cell_type.as_str(), ram.symbol),
        ("sram", GateSymbolKind::Macro)
    );
    let line = |node: &SchematicStageNode| node.rtl_file.clone().zip(node.rtl_line);
    let at = |line: u32| Some(("rtl/top.v".to_string(), line));
    assert_eq!(line(u1), at(3));
    // A gate without a name of its own drives a net that has one.
    assert_eq!(line(u2), at(2));
    assert_eq!(line(ram), at(4));
    let port = &response.paths.last().unwrap().nodes[0];
    assert_eq!((line(port), port.layout_bounds_um.is_some()), (at(1), true));

    // A layout that cannot be read is no reason to fail.
    fixture.file(&format!("{results}/6_final.def"), "broken", 0);
    let response = draw(&fixture, None, None);
    assert_eq!(response.paths[0].nodes.len(), 3);
    assert_eq!(response.paths[0].nodes[0].layout_bounds_um, None);
    assert!(
        response.warnings[0].contains("cannot be read"),
        "{:?}",
        response.warnings
    );
}

#[test]
fn units_of_the_platform_count() {
    let fixture = Fixture::new("schematic-units");
    let report = ORFS.replace("sky130hd", "asap7");
    fixture.file(&report, TIMING, 0);
    let node = draw(&fixture, None, None).paths.remove(0).nodes.remove(1);
    // Picoseconds and femtofarads.
    assert_eq!((node.cell_delay_ns, node.arrival_ns), (0.00085, 0.00125));
    assert_eq!((node.cap_pf, node.slew_ns), (Some(0.00001), Some(0.00005)));
    let units = json!({
        "run__flow__platform__time_units": "1ns",
        "run__flow__platform__capacitance_units": "1pF",
    });
    fixture.file(
        &report.replace("6_openhighway_timing.rpt", "metadata.json"),
        &units.to_string(),
        0,
    );
    let node = draw(&fixture, None, None).paths.remove(0).nodes.remove(1);
    assert_eq!((node.cell_delay_ns, node.cap_pf), (0.85, Some(0.01)));
}

#[test]
fn earlier_runs_have_their_own_paths() {
    let fixture = Fixture::new("schematic-runs");
    let empty = draw(&fixture, None, None);
    assert!(empty.paths.is_empty());
    assert!(
        empty.warnings[0].contains("no timing reports yet"),
        "{:?}",
        empty.warnings
    );

    fixture.file(ORFS, ORFS_TIMING, 0);
    add_run(&fixture, "run-1");
    // The results are still there.
    let latest = draw(&fixture, Some("run-1"), None);
    assert_eq!(latest.run_id.as_deref(), Some("run-1"));
    assert_eq!(latest.paths, draw(&fixture, None, None).paths);

    // The next run replaces them. All that is left is what was copied.
    fixture.file(ORFS, TIMING, 0);
    add_run(&fixture, "run-2");
    assert_eq!(
        draw(&fixture, Some("run-2"), None).paths[0].startpoint,
        "u1"
    );
    let summary = draw(&fixture, Some("run-1"), None);
    assert_eq!(
        ids(&summary),
        ["setup-1", "setup-2", "setup-3", "hold-1", "hold-2"]
    );
    assert_eq!(summary.paths[0].slack_ns, -0.95);
    assert_eq!(summary.paths[0].logic_levels, 15);
    assert!(
        summary
            .paths
            .iter()
            .all(|p| p.nodes.is_empty() && p.edges.is_empty())
    );
    assert!(
        summary.warnings[0].contains("Only a summary"),
        "{:?}",
        summary.warnings
    );

    let outputs = fixture.0.join("outputs/run-1");
    std::fs::create_dir_all(&outputs).unwrap();
    // Left from an earlier run when it was copied.
    std::fs::write(outputs.join("6_openhighway_timing.rpt"), TIMING).unwrap();
    assert!(
        draw(&fixture, Some("run-1"), None).paths[0]
            .nodes
            .is_empty()
    );
    std::fs::write(outputs.join("6_openhighway_timing.rpt"), ORFS_TIMING).unwrap();
    std::fs::write(outputs.join("6_final.def"), DEF).unwrap();
    std::fs::write(outputs.join("6_final.def.cells"), CELLS).unwrap();
    let kept = draw(&fixture, Some(" run-1 "), None);
    assert_eq!(kept.paths[0].nodes.len(), latest.paths[0].nodes.len());
    assert_eq!(kept.stage.as_deref(), Some("finish"));
    assert_eq!(kept.warnings, [""; 0]);
    assert_eq!(
        kept.layout_document.as_deref(),
        Some("outputs/run-1/6_final.def")
    );
    let report = kept.paths[0].report_file.as_deref();
    assert_eq!(report, Some("outputs/run-1/6_openhighway_timing.rpt"));

    // A run that failed before it had any reports does not get those of the run before.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let failed = RunRecord {
        report_snapshot_path: None,
        succeeded: false,
        ..run(&fixture, "run-3")
    };
    std::fs::remove_dir_all(fixture.0.join(".openhighway-work/p/runs/run-3")).unwrap();
    append_run(&fixture.0, &failed).unwrap();
    let failed = draw(&fixture, Some("run-3"), None);
    assert!(failed.paths.is_empty());
    assert!(
        failed.warnings[0].contains("No timing paths were kept"),
        "{:?}",
        failed.warnings
    );

    let request = PathSchematicsRequest {
        project_id: "p".into(),
        run_id: Some("run-9".into()),
        max_paths: None,
    };
    let layouts = LayoutStore::new(fixture.0.clone());
    let unknown = path_schematics(&fixture.0, &layouts, &request);
    assert!(matches!(unknown, Err(CoreError::NotFound(_))));
}

#[test]
fn a_summary_has_to_be_that_of_the_paths() {
    let fixture = Fixture::new("schematic-same");
    fixture.file(ORFS, ORFS_TIMING, 0);
    let limits = PathLimits {
        setup: 30,
        hold: 30,
    };
    let work = fixture.0.join(".openhighway-work/p");
    let paths = latest_with(&work, limits).unwrap().unwrap().paths;
    let DesignReport {
        mut critical_paths, ..
    } = design_report(&fixture.0, "p").unwrap();
    assert!(is_same(&critical_paths, &paths));
    critical_paths[1].slack_ns += 0.01;
    assert!(!is_same(&critical_paths, &paths));
    assert!(!is_same(&critical_paths[..1], &paths));
    assert!(!is_same(&[], &paths));
}
