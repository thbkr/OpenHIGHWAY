//! Lint and LVS with stand-ins for the tools.
#![cfg(unix)]

use chrono::Utc;
use openhighway_core::*;
use openhighway_executor::RunManager;
use openhighway_workspace::{append_run, load_runs};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const RESULTS: &str = ".openhighway-work/p/results/sky130hd/dut/base";
const REPORT: &str = include_str!("../src/fixtures/lvs_good.rpt");
const FAILED_REPORT: &str = include_str!("../src/fixtures/lvs_missing.rpt");

struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Workspace {
    fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-verify-{}-{count}", std::process::id());
        Self(std::env::temp_dir().join(name))
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        self.write(&path, &format!("#!/bin/sh\n{script}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    fn manager(&self) -> RunManager {
        RunManager::new(self.0.clone(), [])
    }

    fn project(&self) -> ProjectManifest {
        ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130hd".into(),
            backend_id: "orfs".into(),
            top_module: "dut".into(),
            source_files: ["rtl/dut.sv", "inc/defs.svh", "rtl/p_pkg.sv", "dut.sdc"]
                .map(String::from)
                .to_vec(),
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local {
                tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
            },
            config: BTreeMap::new(),
            macros: vec![],
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// Results of a flow, and tools and a PDK to compare them with. Magic and Netgen check that
    /// they get what they need, and the report is the given one.
    fn lvs(&self, report: &str) -> RunLvsRequest {
        self.write(&format!("{RESULTS}/6_final.gds"), "layout");
        self.write(&format!("{RESULTS}/6_final.odb"), "database");
        self.write("report", report);
        self.write_tool(
            "openroad",
            "grep -q 'write_verilog -include_pwr_gnd' \"$4\" || exit 1\n\
             printf 'module dut (a);\\n cell_inv u1 (.A(a),\\n .VDD(PWR),\\n .VSS(GND));\\n cell_fill f (.VDD(PWR), .VSS(GND));\\nendmodule\\n' > \"$LVS_POWER\"\n",
        );
        self.write_tool(
            "magic",
            "[ \"$(cat \"$LVS_GDS\")\" = layout ] || exit 1\n\
             printf '.subckt dut a b\\n+ PWR GND\\nX0 a cell_inv\\n.ends\\n' > layout.spice\n",
        );
        self.write_tool(
            "netgen",
            "if [ -f ../../../../block ]; then touch ../../../../blocked; sleep 60; fi\n\
             cp netlist.v libraries ../../../..\ncp ../../../../report \"$LVS_REPORT\"\n",
        );
        let pdk = "tools/share/pdk/sky130A";
        self.write(&format!("{pdk}/libs.tech/magic/sky130A.magicrc"), "");
        self.write(
            &format!("{pdk}/libs.ref/cells/spice/cells.spice"),
            ".SUBCKT cell_inv A VDD VNW VPW VSS\n.ends\n.subckt cell_fill VDD VSS\n.ends\n",
        );
        self.write(
            &format!("{pdk}/libs.ref/other/spice/other.spice"),
            ".subckt other A\n",
        );
        RunLvsRequest {
            project: self.project(),
            gds_path: None,
            netlist_path: None,
        }
    }
}

fn record(run_id: &str) -> RunRecord {
    let record = serde_json::json!({
        "run_id": run_id, "label": run_id, "project_id": "p", "backend_id": "orfs",
        "started_at": "2026-01-01T00:00:00Z", "finished_at": null, "succeeded": true,
        "metrics": {"digital": null, "analog_corners": [], "extra": {}}, "pdk": "sky130hd", "duration_secs": null,
    });
    serde_json::from_value(record).unwrap()
}

#[tokio::test]
async fn lvs_compares_the_latest_results() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    for run_id in ["run-1", "run-2"] {
        append_run(&workspace.0, &record(run_id)).unwrap();
    }
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(result.supported && result.passed, "{result:?}");
    assert_eq!(result.pdk_mapped.as_deref(), Some("sky130A"));
    let report = result.report_path.unwrap();
    assert_eq!(report, "outputs/lvs/dut_lvs.rpt");
    assert_eq!(workspace.read(&report), REPORT);
    // Wells are connected where a cell has pins for them.
    let netlist = workspace.read("netlist.v");
    assert!(
        netlist.contains("cell_inv u1 (.VNW(PWR), .VPW(GND), .A(a),")
            && netlist.contains("cell_fill f (.VDD(PWR), .VSS(GND));\nendmodule"),
        "{netlist}"
    );
    let libraries = workspace.read("libraries");
    assert_eq!(libraries.lines().count(), 1, "{libraries}");
    assert!(libraries.trim().ends_with("cells/spice/cells.spice"));
    let saved = |i: usize| {
        let runs = load_runs(&workspace.0, "p").unwrap();
        runs[i].metrics.digital.as_ref().and_then(|d| d.lvs_errors)
    };
    assert_eq!((saved(0), saved(1)), (None, Some(0)));

    workspace.write("report", FAILED_REPORT);
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(!result.passed && result.error_count > 0);
    assert_eq!(saved(1), Some(result.error_count));

    // Another netlist says nothing about the run.
    workspace.write("report", REPORT);
    let mut other = request.clone();
    other.netlist_path = Some(format!("{RESULTS}/6_final.v"));
    let e = manager.run_lvs(other.clone()).await.unwrap_err();
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    workspace.write(
        &format!("{RESULTS}/6_final.v"),
        "module dut;\n cell_inv u ();\nendmodule\n",
    );
    assert!(manager.run_lvs(other).await.unwrap().passed);
    assert_ne!(saved(1), Some(0));
}

#[tokio::test]
async fn lvs_tells_what_is_missing() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    for pdk in ["nangate45", "asap7"] {
        let mut request = request.clone();
        request.project.pdk = pdk.into();
        let result = manager.run_lvs(request).await.unwrap();
        assert!(!result.supported && !result.passed && result.pdk_mapped.is_none());
        assert_eq!(result.error_count, 0);
    }
    let error = async |request: &RunLvsRequest| manager.run_lvs(request.clone()).await.unwrap_err();
    for path in ["../a.gds", "a.txt", "/etc/a.gds"] {
        let mut request = request.clone();
        request.gds_path = Some(path.into());
        let e = error(&request).await;
        assert!(matches!(e, CoreError::Config(_)), "{path}: {e:?}");
    }

    let library = "tools/share/pdk/sky130A/libs.ref/cells/spice/cells.spice";
    workspace.write(library, "");
    let e = error(&request).await.to_string();
    assert!(e.contains("such as cell_inv"), "{e}");
    workspace.write_tool("magic", "echo 'Error while reading cell' >&2\n");
    workspace.write(library, ".subckt cell_inv A\n");
    let e = error(&request).await.to_string();
    assert!(
        e.contains("found no cells") && e.contains("Error while reading cell"),
        "{e}"
    );
    std::fs::remove_file(workspace.0.join(format!("{RESULTS}/6_final.gds"))).unwrap();
    let e = error(&request).await;
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
}

#[tokio::test]
async fn one_lvs_per_project_that_stops_with_the_caller() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    workspace.write("block", "");
    let manager = Arc::new(workspace.manager());
    let first = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), request.clone());
        async move { manager.run_lvs(request).await }
    });
    while !workspace.0.join("blocked").exists() {
        assert!(!first.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let second = manager.run_lvs(request).await;
    assert!(matches!(second, Err(CoreError::Conflict(_))));
    let cleaned = manager.clean_project("p".into(), true).await;
    assert!(matches!(cleaned, Err(CoreError::Conflict(_))));
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert!(manager.clean_project("p".into(), true).await.is_ok());
}

#[tokio::test]
async fn lint_checks_the_sources_of_the_project() {
    let workspace = Workspace::new();
    workspace.write(
        "rtl/dut.sv",
        "module dut import p_pkg::*; (input a);\n  sub u();\nendmodule\n",
    );
    workspace.write("rtl/p_pkg.sv", "package p_pkg; endpackage\n");
    workspace.write("inc/defs.svh", "");
    workspace.write("rtl/sub.sv", "module sub; endmodule\n");
    workspace.write_tool(
        "verilator",
        "if [ \"$1\" = --version ]; then echo 'Verilator 5.020 2024-01-01'; exit; fi\n\
         printf '%s\\n' \"$@\" > verilator.args\n\
         echo '%Warning-UNUSEDSIGNAL: rtl/dut.sv:1:44: Signal is not used' >&2\n\
         echo '%Warning-LATCH: rtl/dut.sv:2: Latch inferred' >&2\n\
         if [ -f broken ]; then echo '%Error: rtl/dut.sv:2:3: syntax error' >&2; exit 1; fi\n\
         if [ -f crash ]; then echo 'Segmentation fault' >&2; exit 139; fi\n",
    );
    let manager = workspace.manager();
    let request = RtlLintRequest {
        project: workspace.project(),
        files: vec![],
    };
    let result = manager.lint_rtl(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!(result.tool_used, "verilator");
    assert_eq!((result.error_count, result.warning_count), (0, 2));
    assert_eq!(result.issues[0].code, "LATCH");
    assert_eq!(result.issues[0].snippet.as_deref(), Some("sub u();"));
    assert!(result.raw_output.contains("Latch inferred"));
    let args = workspace.read("verilator.args");
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "--lint-only",
            "-Wall",
            "-Wno-DECLFILENAME",
            "-Wno-fatal",
            "--timing",
            "-Irtl",
            "-Iinc",
            "--top-module",
            "dut",
            "rtl/p_pkg.sv",
            "rtl/dut.sv"
        ]
    );

    // One file without the top module.
    let some = RtlLintRequest {
        files: vec!["rtl/sub.sv".into()],
        ..request.clone()
    };
    manager.lint_rtl(some).await.unwrap();
    let args = workspace.read("verilator.args");
    assert!(
        args.ends_with("-Irtl\nrtl/sub.sv\n") && !args.contains("--top-module"),
        "{args}"
    );

    workspace.write("crash", "");
    let result = manager.lint_rtl(request.clone()).await.unwrap();
    assert!(!result.passed);
    assert_eq!(result.issues[0].code, "TOOL");
    workspace.write("broken", "");
    let result = manager.lint_rtl(request.clone()).await.unwrap();
    assert!(!result.passed);
    assert_eq!(
        (result.error_count, result.issues[0].code.as_str()),
        (1, "SYNTAX")
    );

    let refused = async |files: &[&str]| {
        let files = files.iter().map(|f| f.to_string()).collect();
        let request = RtlLintRequest {
            files,
            ..request.clone()
        };
        manager.lint_rtl(request).await.unwrap_err()
    };
    assert!(matches!(refused(&["a.sdc"]).await, CoreError::Config(_)));
    assert!(matches!(refused(&["../a.sv"]).await, CoreError::Config(_)));
    assert!(matches!(refused(&["$(id).sv"]).await, CoreError::Config(_)));
    assert!(matches!(
        refused(&["none.sv"]).await,
        CoreError::NotFound(_)
    ));
}
