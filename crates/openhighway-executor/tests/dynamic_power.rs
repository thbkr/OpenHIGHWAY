//! Power analyses with a backend whose only tool is a shell script that writes what OpenROAD would.

use async_trait::async_trait;
use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::{
    ExecContext, ExecutableBackend, NodeOutcome, PowerDesign, RtlOptions, RunManager,
};
use openhighway_workspace::{dynamic_power_fingerprint, sources_fingerprint};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const POWER: &str = ".openhighway-work/p/power";
const RTL: &str = "module blk (input clk, input [3:0] d, output q); endmodule\n";
const VCD: &str = "$timescale 1ps $end\n$scope module tb $end\n$var wire 1 ! clk $end\n\
    $scope module u_blk $end\n$var wire 1 ! clk $end\n$var wire 4 # d [3:0] $end\n\
    $var wire 1 $ q $end\n$upscope $end\n$upscope $end\n$enddefinitions $end\n\
    #0\n0!\n#500000\n1!\n";
const SAIF: &str = "(SAIFILE (DURATION 5) (INSTANCE tb (INSTANCE \"blk\" u1 (NET (q (T0 5))))))";

/// `$1` is the generated Tcl script, and `mode` tells what goes wrong.
const TOOL: &str = r#"
dir=.openhighway-work/p/power
mode=$(cat mode 2>/dev/null)
cp "$1" script.tcl
table() {
  echo 'Group                    Internal    Switching      Leakage        Total'
  echo '                            Power        Power        Power        Power (Watts)'
  echo "Total                $1 $2 $3 $4 100.0%"
}
table 1e-3 2e-3 0 3e-3 > "$dir/static.rpt"
case $mode in
  hang) touch started; exec sleep 60 ;;
  wait) touch started; while [ ! -f go_on ]; do sleep 0.01; done ;;
  lost) echo "cannot read file $PWD/$(dirname $dir)/results/6_final.spef."; exit 2 ;;
  cells) echo 'cannot read file /pdk/cells.lib.'; exit 2 ;;
  crash) echo '[ERROR STA-0169] cells.lib line 2, syntax error'; echo 'Error: 169'; exit 1 ;;
  unread) printf 'unread\tbad.vcd line 3\ndone\n' > "$dir/facts.txt"; exit ;;
  cut) printf 'nets\t1\t2\n' > "$dir/facts.txt"; exit ;;
esac
table 2e-3 3e-3 0 5e-3 > "$dir/dynamic.rpt"
if [ "$mode" = old ]; then
  printf 'unsupported\nno_window\ndone\n' > "$dir/facts.txt"; exit
fi
if [ "$mode" = scope ]; then
  printf 'vcd   0\nunannotated 9\n' > "$dir/annotation.rpt"
  printf 'nets\t0\t4\ndone\n' > "$dir/facts.txt"; exit
fi
printf 'vcd   6\nunannotated 9\n' > "$dir/annotation.rpt"
echo '[WARNING STA-1452] clock clk vcd period 10.000 differs from SDC clock period 2.000'
echo '[WARNING STA-1452] clock clk vcd period 10.000 differs from SDC clock period 2.000'
nets='3 4'
case $mode in [0-9]*) nets=$mode ;; esac
printf 'die\t0.0\t0.0\t20.0\t20.0\t2.0\nno_timing\tram\nnets\t%s\t%s\n' $nets > "$dir/facts.txt"
if grep -q 'variable solve 1' "$1"; then
  for net in VDD VSS; do
    drop=2.0e-02; [ $net = VSS ] && drop=3.0e-02
    echo "Net              : $net"; echo "Corner           : default"
    if [ $net = VDD ]; then echo "Supply voltage   : 1.00e+00 V"; else echo "Supply voltage   : 0.00e+00 V"; fi
    echo "Average IR drop  : 1.00e-02 V"; echo "Worstcase IR drop: $drop V"
  done
  echo '[ERROR PSM-0069] Check connectivity failed on VDDIO.'
  head='Instance,Terminal,Layer,X location,Y location,Voltage'
  printf '%s\nu1,VDD,met1,1.0,1.0,0.98\nu2,VDD,met1,19.0,19.0,0.99\n' "$head" > "$dir/voltages-1.csv"
  printf '%s\nu1,VSS,met1,1.0,1.0,0.03\n' "$head" > "$dir/voltages-2.csv"
  printf 'solved\tVDD\tPOWER\t%s/voltages-1.csv\n' "$dir" >> "$dir/facts.txt"
  printf 'solved\tVSS\tGROUND\t%s/voltages-2.csv\n' "$dir" >> "$dir/facts.txt"
  printf 'unsolved\tVDDIO\tPSM-0069\n' >> "$dir/facts.txt"
fi
echo done >> "$dir/facts.txt"
"#;

struct Flow;

#[async_trait]
impl FlowBackend for Flow {
    fn info(&self) -> BackendInfo {
        BackendInfo {
            id: "orfs".into(),
            display_name: String::new(),
            description: String::new(),
            supported_domains: vec![],
            supported_pdks: vec![],
        }
    }

    fn config_schema(&self) -> ConfigSchema {
        ConfigSchema {
            backend_id: "orfs".into(),
            version: "1".into(),
            sections: vec![],
        }
    }

    fn generate_config(&self, _: &ProjectManifest) -> Result<GeneratedConfigBundle> {
        Ok(GeneratedConfigBundle {
            files: BTreeMap::new(),
        })
    }

    fn build_flow_graph(&self, _: &ProjectManifest) -> Result<FlowGraph> {
        Ok(FlowGraph {
            id: "g".into(),
            backend_id: "orfs".into(),
            nodes: vec![],
        })
    }

    fn parse_metrics(&self, _: &BTreeMap<String, String>) -> Result<RunMetrics> {
        Ok(RunMetrics::default())
    }
}

#[async_trait]
impl ExecutableBackend for Flow {
    async fn prepare(&self, _: &ExecContext) -> Result<()> {
        Ok(())
    }

    async fn run_node(&self, _: &ExecContext, _: &FlowNode) -> Result<NodeOutcome> {
        Ok(NodeOutcome::default())
    }

    fn rtl_options(&self, project: &ProjectManifest) -> Result<RtlOptions> {
        Ok(RtlOptions {
            files: project.source_files.clone(),
            ..RtlOptions::default()
        })
    }

    async fn power_design(&self, ctx: &ExecContext, script: &str) -> Result<PowerDesign> {
        let is_routed = ctx.project.config.get("routed") != Some(&json!(false));
        Ok(PowerDesign {
            stage: if is_routed { "finish" } else { "synth" }.into(),
            is_routed,
            load: "read_db blk.odb\n".into(),
            command: ["-c", TOOL, "tool", script].map(String::from).into(),
            warnings: vec!["Estimated wires".into()],
        })
    }
}

struct Lab {
    root: PathBuf,
    manager: Arc<RunManager>,
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Lab {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-power-{}-{count}", std::process::id());
        let root = std::env::temp_dir().join(name);
        let lab = Self {
            manager: Arc::new(RunManager::new(root.clone(), [Arc::new(Flow) as _])),
            root,
        };
        for (file, text) in [("rtl/blk.v", RTL), ("sim/a.vcd", VCD), ("sim/a.saif", SAIF)] {
            lab.write(file, text);
        }
        lab
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.root.join(path)).unwrap()
    }

    async fn run(&self, more: Value) -> Result<DynamicPowerResult> {
        self.manager.run_dynamic_power(request(more)).await
    }

    async fn error(&self, more: Value) -> String {
        self.run(more).await.unwrap_err().to_string()
    }
}

fn request(more: Value) -> DynamicPowerRequest {
    let mut request = json!({
        "project": {
            "id": "p", "name": "Demo", "domain": "digital", "pdk": "sky130hd",
            "backend_id": "orfs", "top_module": "blk", "source_files": ["rtl/blk.v"],
            "target": {"kind": "local"}, "config": {}, "macros": [],
            "created_at": Utc::now(), "updated_at": Utc::now(),
        },
        "activity_path": "sim/a.vcd",
    });
    let mut more = more.as_object().unwrap().clone();
    if let Some(config) = more.remove("config") {
        request["project"]["config"] = config;
    }
    request.as_object_mut().unwrap().extend(more);
    serde_json::from_value(request).unwrap()
}

#[tokio::test]
async fn power_and_ir_drop_are_analyzed_and_kept() {
    let lab = Lab::new();
    assert!(
        lab.manager
            .dynamic_power("p".into())
            .await
            .unwrap()
            .is_none()
    );
    let result = lab
        .run(json!({ "run_dynamic_ir_drop": true, "time_window_ns": [100.0, 900.0] }))
        .await
        .unwrap();
    assert_eq!(result.engine, "opensta+pdnsim");
    assert_eq!(result.format, ActivityFormat::Vcd);
    assert_eq!(result.scope.as_deref(), Some("tb/u_blk"));
    assert_eq!(result.stage.as_deref(), Some("finish"));
    assert_eq!(result.dynamic_power.total_mw, Some(5.0));
    assert_eq!(result.static_power.as_ref().unwrap().total_mw, Some(3.0));
    assert_eq!(
        (result.annotated_nets, result.total_nets),
        (Some(3), Some(4))
    );
    assert_eq!(result.toggle_coverage_pct, Some(75.0));
    let drops = result.dynamic_ir_drop.iter();
    let drops: Vec<_> = drops.map(|n| (&*n.net_name, n.worst_drop_mv)).collect();
    assert_eq!(drops, [("VDD", 20.0), ("VSS", 30.0)]);
    // That of the power net, although the ground net has a worse drop.
    let map = result.heatmap.as_ref().unwrap();
    assert_eq!(map.kind, HeatmapKind::DynamicIrDrop);
    assert_eq!(map.label, "Dynamic IR Drop (VDD)");
    assert_eq!(
        (map.unit.as_str(), map.bounds_um),
        ("mV", [0.0, 0.0, 20.0, 20.0])
    );
    assert!((map.max_value - 20.0).abs() < 1e-3, "{map:?}");
    let request = request(json!({}));
    let fingerprint = dynamic_power_fingerprint(&lab.root, &request.project).unwrap();
    assert!(fingerprint.is_some());
    assert_eq!(result.sources_fingerprint, fingerprint);
    // As the end of the file is before that of the window.
    assert_eq!(result.time_window_ns, Some([100.0, 500.0]));
    let expected = [
        "Estimated wires",
        "Macro 'ram' has no timing model",
        "The period of clock 'clk' is 10.000 in the activity file, but 2.000",
        "of 'VDDIO': Check connectivity failed on VDDIO.",
    ];
    assert_eq!(
        result.warnings.len(),
        expected.len(),
        "{:?}",
        result.warnings
    );
    for (warning, expected) in result.warnings.iter().zip(expected) {
        assert!(warning.contains(expected), "{warning}");
    }

    let report_path = format!("{POWER}/dynamic_power.rpt");
    assert_eq!(result.report_path.as_ref(), Some(&report_path));
    let report = lab.read(&report_path);
    for expected in [
        "Time window:   100 ns to 500 ns",
        "5e-3",
        "Net              : VDD",
    ] {
        assert!(report.contains(expected), "{report}");
    }
    assert!(!lab.root.join(POWER).join("voltages-1.csv").exists());
    // The end of the window is that of the file, which ends at 500 ns.
    let script = lab.read("script.tcl");
    for expected in [
        "variable scope tb/u_blk\n",
        "variable window {100000 500000}\n",
        "}\nread_db blk.odb\n# Goes after",
    ] {
        assert!(script.contains(expected), "{expected}: {script}");
    }
    let kept = lab
        .manager
        .dynamic_power("p".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&kept).unwrap(),
        serde_json::to_value(&result).unwrap()
    );
    let kept: Value =
        serde_json::from_str(&lab.read(&format!("{POWER}/dynamic_power.json"))).unwrap();
    assert_eq!(kept["heatmap"]["kind"], "dynamic_ir_drop");

    // One that fails does not replace it, and it goes with the other results.
    lab.write("mode", "crash");
    lab.error(json!({})).await;
    assert!(
        lab.manager
            .dynamic_power("p".into())
            .await
            .unwrap()
            .is_some()
    );
    lab.manager.clean_project("p".into(), true).await.unwrap();
    assert!(
        lab.manager
            .dynamic_power("p".into())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn the_power_is_there_without_an_ir_drop() {
    let lab = Lab::new();
    let result = lab
        .run(json!({ "config": { "routed": false }, "run_dynamic_ir_drop": true }))
        .await
        .unwrap();
    assert_eq!(result.engine, "opensta");
    assert_eq!(result.stage.as_deref(), Some("synth"));
    assert_eq!(result.dynamic_power.total_mw, Some(5.0));
    assert!(result.dynamic_ir_drop.is_empty() && result.heatmap.is_none());
    let skipped = |w: &String| w.contains("IR drop was skipped, because it needs the power grid");
    assert!(result.warnings.iter().any(skipped), "{:?}", result.warnings);
    assert!(lab.read("script.tcl").contains("variable solve 0\n"));

    // Nobody asked for it.
    let result = lab.run(json!({})).await.unwrap();
    assert_eq!(result.time_window_ns, None);
    let report = lab.read(&format!("{POWER}/dynamic_power.rpt"));
    assert!(report.contains("Time window:   full trace"), "{report}");
    assert_eq!(result.engine, "opensta");
    assert!(!result.warnings.iter().any(|w| w.contains("IR drop")));
}

#[tokio::test]
async fn saif_files_and_given_scopes_are_used() {
    let lab = Lab::new();
    let result = lab
        .run(json!({
            "activity_path": "./sim/a.saif", "time_window_ns": [0.0, 1.0],
            "run_dynamic_ir_drop": true, "supply_net": "VSS",
        }))
        .await
        .unwrap();
    assert_eq!(result.format, ActivityFormat::Saif);
    assert_eq!(result.activity_path, "sim/a.saif");
    assert_eq!(result.scope.as_deref(), Some("tb/u1"));
    assert_eq!(result.time_window_ns, None);
    let script = lab.read("script.tcl");
    assert!(script.contains("variable format saif\n"), "{script}");
    assert!(script.contains("variable window {}\n"), "{script}");
    assert!(script.contains("variable supply VSS\n"), "{script}");
    let ignored = |w: &String| w.contains("The time window was ignored");
    assert!(result.warnings.iter().any(ignored), "{:?}", result.warnings);

    // The name of the file does not matter if the format is given.
    lab.write("sim/dump", VCD);
    let more = json!({ "activity_path": "sim/dump", "format": "vcd", "scope": " tb.u_blk " });
    let result = lab.run(more).await.unwrap();
    assert_eq!(result.scope.as_deref(), Some("tb/u_blk"));
    lab.write("mode", "scope");
    let result = lab.run(json!({ "scope": "tb/$x [exit]" })).await.unwrap();
    assert_eq!(result.toggle_coverage_pct, Some(0.0));
    let script = lab.read("script.tcl");
    assert!(
        script.contains("variable scope tb/\\$x\\ \\[exit\\]\n"),
        "{script}"
    );
    let hint = result.warnings.last().unwrap();
    assert!(
        hint.contains("Nothing in scope 'tb/$x [exit]'") && hint.contains(": tb, tb/u_blk"),
        "{hint}"
    );
}

#[tokio::test]
async fn old_versions_of_opensta_are_explained() {
    let lab = Lab::new();
    lab.write("mode", "old");
    let more = json!({ "activity_path": "sim/a.saif" });
    let result = lab.run(more).await.unwrap();
    assert_eq!(result.toggle_coverage_pct, None);
    for expected in ["cannot read SAIF files", "cannot read a part of a VCD file"] {
        let is_there = |w: &String| w.contains(expected);
        assert!(
            result.warnings.iter().any(is_there),
            "{:?}",
            result.warnings
        );
    }
    let more = json!({ "time_window_ns": [100.0, 200.0] });
    let result = lab.run(more).await.unwrap();
    assert_eq!(result.time_window_ns, None);
}

#[tokio::test]
async fn very_low_activity_is_pointed_out() {
    let lab = Lab::new();
    for (nets, coverage, expected) in [
        ("2 65", 3.08, Some("2 of 65 nets, 3.1%")),
        // Such as the clock and the reset of another design.
        ("2 25", 8.0, Some("2 of 25 nets, 8.0%")),
        ("1 485", 0.21, Some("1 of 485 nets, 0.21%")),
        ("499 10000", 4.99, Some("499 of 10000 nets, 5.0%")),
        // Simulations of the RTL
        ("39 719", 5.42, None),
        ("3 25", 12.0, None),
        ("2 19", 10.53, None),
        ("500 10000", 5.0, None),
    ] {
        lab.write("mode", nets);
        let result = lab.run(json!({})).await.unwrap();
        assert_eq!(result.toggle_coverage_pct, Some(coverage));
        let is_low = |w: &&String| w.starts_with("Very low activity coverage");
        let warning = result.warnings.iter().find(is_low);
        assert_eq!(
            warning.is_some(),
            expected.is_some(),
            "{:?}",
            result.warnings
        );
        for expected in expected.into_iter().chain([
            "verify that the VCD/SAIF file and DUT scope match this design",
            "mostly vectorless estimates",
            "Scope 'tb/u_blk' was used, and the file has: tb, tb/u_blk",
        ]) {
            let is_there = |text: &String| text.contains(expected);
            assert!(warning.is_none_or(is_there), "{warning:?}");
        }
    }
}

#[tokio::test]
async fn an_eco_makes_the_result_outdated() {
    let lab = Lab::new();
    let project = request(json!({})).project;
    let results = ".openhighway-work/p/results/sky130hd/blk/base";
    for file in ["6_final.odb", "6_final.v", "6_final.spef"] {
        lab.write(&format!("{results}/{file}"), "before");
    }
    let sources = || sources_fingerprint(&lab.root, &project).unwrap();
    let now = || dynamic_power_fingerprint(&lab.root, &project).unwrap();
    let before = sources();
    for file in ["6_final.odb", "6_final.v", "6_final.spef"] {
        lab.run(json!({})).await.unwrap();
        // Also after a restart
        let kept = lab.manager.dynamic_power("p".into()).await.unwrap();
        let kept = kept.unwrap().sources_fingerprint;
        assert_eq!(kept, now());
        lab.write(&format!("{results}/{file}"), "after");
        assert_ne!(kept, now(), "{file}");
    }
    assert_eq!(sources(), before);
}

#[tokio::test]
async fn another_simulation_makes_the_result_outdated() {
    let lab = Lab::new();
    let project = request(json!({})).project;
    let now = || dynamic_power_fingerprint(&lab.root, &project).unwrap();
    for path in ["sim/a.vcd", "./sim/a.vcd"] {
        lab.write("sim/a.vcd", VCD);
        let result = lab.run(json!({ "activity_path": path })).await.unwrap();
        assert_eq!(result.activity_path, "sim/a.vcd");
        assert!(result.sources_fingerprint.is_some());
        assert_eq!(result.sources_fingerprint, now(), "{path}");
        // A testbench that does something else, but writes the same file.
        lab.write("sim/a.vcd", &VCD.replace("#500000", "#700000"));
        let kept = lab.manager.dynamic_power("p".into()).await.unwrap();
        assert_ne!(kept.unwrap().sources_fingerprint, now(), "{path}");
        lab.write("sim/a.vcd", VCD);
        assert_eq!(result.sources_fingerprint, now(), "{path}");
    }
}

#[tokio::test]
async fn a_simulation_during_the_analysis_makes_it_outdated() {
    let lab = Lab::new();
    lab.write("mode", "wait");
    let project = request(json!({})).project;
    let (result, ()) = tokio::join!(lab.run(json!({})), async {
        while !lab.root.join("started").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        lab.write("sim/a.vcd", &VCD.replace("#500000", "#700000"));
        lab.write("go_on", "");
    });
    let now = dynamic_power_fingerprint(&lab.root, &project).unwrap();
    assert!(now.is_some());
    assert_ne!(result.unwrap().sources_fingerprint, now);
}

#[tokio::test]
async fn failures_tell_what_is_wrong() {
    let lab = Lab::new();
    for (mode, expected) in [
        (
            "crash",
            "exit code 1: [ERROR STA-0169] cells.lib line 2, syntax error",
        ),
        ("unread", "could not be read: bad.vcd line 3"),
        ("cut", "was interrupted"),
        (
            "lost",
            "The final parasitics (6_final.spef) are missing or cannot be read, because the previous run or ECO did not complete. Run the flow again up to its last stage",
        ),
        ("cells", "cannot read file /pdk/cells.lib."),
    ] {
        lab.write("mode", mode);
        let error = lab.error(json!({})).await;
        assert!(error.contains(expected), "{mode}: {error}");
        let is_bare = error.ends_with(|c: char| c.is_ascii_digit());
        assert!(mode == "unread" || !is_bare, "{mode}: {error}");
    }
    lab.write("sim/text.vcd", "not a dump\n");
    lab.write("sim/a.fst", "");
    std::fs::create_dir(lab.root.join("sim/dir.vcd")).unwrap();
    for (more, expected) in [
        (json!({ "activity_path": " " }), "required"),
        (json!({ "activity_path": "sim/b.vcd" }), "not found"),
        (json!({ "activity_path": "../b.vcd" }), "workspace"),
        (
            json!({ "activity_path": "/etc/passwd", "format": "vcd" }),
            "workspace",
        ),
        (json!({ "activity_path": "sim/a.fst" }), ".vcd or .saif"),
        (json!({ "activity_path": "sim/dir.vcd" }), "not a file"),
        (json!({ "activity_path": "sim/text.vcd" }), "not a VCD file"),
        (json!({ "time_window_ns": [5.0, 5.0] }), "time window"),
        (json!({ "time_window_ns": [-1.0, 5.0] }), "time window"),
        (
            json!({ "time_window_ns": [600.0, 700.0] }),
            "ends at 500 ns",
        ),
    ] {
        let error = lab.run(more.clone()).await.unwrap_err();
        let is_known = matches!(error, CoreError::Config(_) | CoreError::NotFound(_));
        assert!(is_known, "{more}: {error:?}");
        let error = error.to_string();
        assert!(error.contains(expected), "{more}: {error}");
    }
}

#[tokio::test]
async fn an_analysis_can_be_cancelled() {
    let lab = Lab::new();
    assert!(!lab.manager.cancel_dynamic_power().await.cancelled);
    lab.write("mode", "hang");
    let manager = Arc::clone(&lab.manager);
    let pending = tokio::spawn(async move { manager.run_dynamic_power(request(json!({}))).await });
    let started = lab.root.join("started");
    let wait = async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .unwrap();
    let error = lab.run(json!({})).await.unwrap_err();
    assert!(matches!(error, CoreError::Conflict(_)), "{error:?}");
    let error = lab.manager.clean_project("p".into(), true).await;
    assert!(error.unwrap_err().to_string().contains("power analysis"));

    assert!(lab.manager.cancel_dynamic_power().await.cancelled);
    let error = pending.await.unwrap().unwrap_err();
    assert!(matches!(error, CoreError::Cancelled), "{error:?}");
    assert!(
        lab.manager
            .dynamic_power("p".into())
            .await
            .unwrap()
            .is_none()
    );
    lab.write("mode", "");
    lab.run(json!({})).await.unwrap();
}
