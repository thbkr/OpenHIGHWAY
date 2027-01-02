//! Lint and LVS with stand-ins for the tools.
#![cfg(unix)]

use chrono::Utc;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_core::*;
use openhighway_executor::RunManager;
use openhighway_workspace::{append_run, load_lvs_result, load_runs, sources_fingerprint};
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
        let root = self.0.display();
        self.write(&path, &format!("#!/bin/sh\nroot='{root}'\n{script}"));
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
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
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
             pwd > \"$root/scratch\"\necho 'Processing dut'\necho 'Extracting dut into dut.ext:'\n\
             printf '.subckt dut a b\\n+ PWR GND\\nX0 a cell_inv\\n.ends\\n' > layout.spice\n",
        );
        self.write_tool(
            "netgen",
            "if [ -f \"$root/block\" ]; then touch \"$root/blocked\"; sleep 60; fi\n\
             cp netlist.v libraries \"$root\"\ncp \"$root/report\" report\n",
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
    assert_eq!(report, "outputs/p/dut_lvs.rpt");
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
    assert_eq!(result.run_id.as_deref(), Some("run-2"));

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
async fn an_lvs_remembers_its_run_and_its_sources() {
    let workspace = Workspace::new();
    let mut request = workspace.lvs(REPORT);
    workspace.write("rtl/dut.sv", "module dut(input a); endmodule\n");
    let manager = workspace.manager();
    let latest = || load_lvs_result(&workspace.0, "p").unwrap().unwrap();
    let sources = |request: &RunLvsRequest| {
        let fingerprint = sources_fingerprint(&workspace.0, &request.project);
        Some(fingerprint.unwrap())
    };

    // The results may have been made by hand, or the history is gone.
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert_eq!((&result.run_id, &latest().run_id), (&None, &None));
    assert_eq!(latest().sources_fingerprint, sources(&request));

    for run_id in ["run-1", "run-2"] {
        append_run(&workspace.0, &record(run_id)).unwrap();
    }
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert_eq!(result.run_id.as_deref(), Some("run-2"));
    assert_eq!(result.sources_fingerprint, sources(&request));
    assert_eq!(serde_json::json!(latest()), serde_json::json!(result));

    // It stays that of its run and of its sources, whatever comes next.
    append_run(&workspace.0, &record("run-3")).unwrap();
    workspace.write("rtl/dut.sv", "module dut(input a, b); endmodule\n");
    assert_eq!(latest().run_id.as_deref(), Some("run-2"));
    assert_ne!(latest().sources_fingerprint, sources(&request));

    // Files that someone chose may be of any run, even if they are the ones of the latest.
    let before = serde_json::json!(latest());
    request.gds_path = Some(format!("{RESULTS}/6_final.gds"));
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(result.run_id.is_none());
    assert_eq!(result.sources_fingerprint, sources(&request));
    assert_eq!(serde_json::json!(latest()), before);
}

#[tokio::test]
async fn lvs_of_other_files_leaves_that_of_the_latest_run_alone() {
    const OFFICIAL: &str = "outputs/p/dut_lvs.rpt";
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = RunManager::new(workspace.0.clone(), [Arc::new(OrfsBackend::new()) as _]);
    append_run(&workspace.0, &record("run-1")).unwrap();
    workspace.write("other.v", "module dut;\n cell_inv u ();\nendmodule\n");
    workspace.write("other.gds", "layout");
    let state = || {
        let runs = load_runs(&workspace.0, "p").unwrap();
        let digital = runs[0].metrics.digital.as_ref();
        (
            serde_json::json!(load_lvs_result(&workspace.0, "p").unwrap()),
            digital.and_then(|digital| digital.lvs_errors),
        )
    };
    // Paths and contents of the reports about LVS in the tapeout package.
    let packed = async || {
        let package = TapeoutExportRequest {
            project: request.project.clone(),
            output_path: Some("out/dut.zip".into()),
            include_netlists: false,
            include_reports: true,
            include_sources: false,
        };
        manager.export_tapeout_package(package).await.unwrap();
        let file = std::fs::File::open(workspace.0.join("out/dut.zip")).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut reports = Vec::new();
        for index in 0..archive.len() {
            let file = archive.by_index(index).unwrap();
            let name = file.name().unwrap().to_string();
            if name.contains("lvs") {
                reports.push((name, std::io::read_to_string(file).unwrap()));
            }
        }
        reports
    };

    // Before there is any other, it is not taken for that of the run.
    let mut other = request.clone();
    other.netlist_path = Some("other.v".into());
    assert!(manager.run_lvs(other.clone()).await.unwrap().passed);
    assert_eq!(state(), (serde_json::Value::Null, None));
    assert!(!workspace.0.join(OFFICIAL).exists());
    assert_eq!(packed().await, []);

    let official = manager.run_lvs(request.clone()).await.unwrap();
    assert!(official.passed);
    assert_eq!(official.report_path.as_deref(), Some(OFFICIAL));
    let before = state();
    assert_eq!(before, (serde_json::json!(official), Some(0)));
    let report = ("reports/lvs/dut_lvs.rpt".to_string(), REPORT.to_string());
    assert_eq!(packed().await, [report.clone()]);

    workspace.write("report", FAILED_REPORT);
    let mut with_layout = request.clone();
    with_layout.gds_path = Some("other.gds".into());
    for other in [other, with_layout] {
        let result = manager.run_lvs(other).await.unwrap();
        // The caller gets all of it.
        assert!(!result.passed && result.run_id.is_none());
        assert!(result.error_count > 0 && !result.mismatches.is_empty());
        assert!(!result.detail.is_empty());
        let path = result.report_path.unwrap();
        assert_eq!(path, "outputs/p/dut_custom_lvs.rpt");
        assert_eq!(workspace.read(&path), FAILED_REPORT);

        assert_eq!(state(), before);
        assert_eq!(workspace.read(OFFICIAL), REPORT);
        assert_eq!(packed().await, [report.clone()]);
    }

    // That of the run itself still counts.
    let failed = manager.run_lvs(request.clone()).await.unwrap();
    assert_eq!(
        state(),
        (serde_json::json!(failed), Some(failed.error_count))
    );
    assert_eq!(workspace.read(OFFICIAL), FAILED_REPORT);
    assert_eq!(packed().await[0].1, FAILED_REPORT);
}

#[tokio::test]
async fn the_latest_lvs_is_kept_until_the_project_is_cleaned() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    let latest = || load_lvs_result(&workspace.0, "p").unwrap();
    assert!(latest().is_none());
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(result.passed && result.report_path.is_some());
    assert_eq!(
        serde_json::json!(latest().unwrap()),
        serde_json::json!(result)
    );
    workspace.write("report", FAILED_REPORT);
    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(!result.passed && !result.mismatches.is_empty());
    assert_eq!(
        serde_json::json!(latest().unwrap()),
        serde_json::json!(result)
    );
    // One that could not compare anything says nothing about the layout.
    let mut failing = request;
    failing.gds_path = Some("none.gds".into());
    manager.run_lvs(failing).await.unwrap_err();
    assert_eq!(latest().unwrap().error_count, result.error_count);
    manager.clean_project("p".into(), true).await.unwrap();
    assert!(latest().is_none());
}

/// The transistors of memories are not compared, only what is connected to their pins.
#[tokio::test]
async fn lvs_takes_macros_as_black_boxes() {
    let workspace = Workspace::new();
    let mut request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    let extract = "printf '.subckt dut a\\nX0 a cell_inv\\n.ends\\n' > layout.spice\n";
    workspace.write_tool("magic", &format!("cp macros.lef \"$root\"\n{extract}"));
    workspace.write_tool(
        "netgen",
        "cp netlist.v libraries macros.spice \"$root\"\ncp \"$root/report\" report\n",
    );
    workspace.write(
        "top.v",
        "module dut (a);\n cell_inv u1 (.A(a),\n    .VDD(PWR),\n    .VSS(GND));\n\
         ram u2 (.\\VSS! (GND),\n    .\\VDD! (PWR),\n    .A({n1,\n    n0}));\n rom u3 (.D(a));\nendmodule\n",
    );
    request.netlist_path = Some("top.v".into());
    let pin = |name: &str| format!("  PIN {name}\n    DIRECTION INOUT ;\n  END {name}\n");
    let lef = |name: &str, pins: &[&str]| {
        let pins: String = pins.iter().map(|name| pin(name)).collect();
        format!("MACRO {name}\n  CLASS BLOCK ;\n{pins}END {name}\n")
    };
    let ram = lef("ram", &["A[0]", "A[10]", "A[1]", "VSS!", "VDD!"]);
    let unused = lef("cell_inv2", &["A"]);
    workspace.write(
        "ip/ram.lef",
        &format!("VERSION 5.7 ;\n{unused}{ram}END LIBRARY\n"),
    );
    request.project.macros = vec![MacroReference {
        name: "ram".into(),
        lef_path: "ip/ram.lef".into(),
        gds_path: "ip/ram.gds".into(),
        lib_path: None,
        origin_um: None,
        orientation: None,
        power: None,
        kind: None,
    }];
    // The PDK knows the transistors of this one, which nobody has registered.
    let pdk = "tools/share/pdk/sky130A/libs.ref/sky130_sram_macros";
    workspace.write(
        &format!("{pdk}/spice/rom.spice"),
        ".subckt rom D\nX0 D D D D nfet\n.ends\n.subckt ram A\n.ends\n",
    );
    let rom = lef("rom", &["D"]);
    let other = lef("ram", &["B"]);
    workspace.write(&format!("{pdk}/lef/rom.lef"), &format!("{other}{rom}"));

    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!(workspace.read("macros.lef"), format!("{ram}{rom}"));
    // The bits of a bus are in the order of the netlist.
    assert_eq!(
        workspace.read("macros.spice"),
        "* Macros\n.subckt ram\n+ A[10]\n+ A[1]\n+ A[0]\n+ VDD\n+ VSS\n.ends\n.subckt rom\n+ D\n.ends\n"
    );
    let netlist = workspace.read("netlist.v");
    assert!(
        netlist.contains("ram u2 (.VSS (GND),\n    .VDD (PWR),"),
        "{netlist}"
    );
    let libraries = workspace.read("libraries");
    assert_eq!(libraries.lines().count(), 1, "{libraries}");

    // Only the cells are left if there are no macros.
    workspace.write(
        "top.v",
        "module dut (a);\n cell_inv u1 (.A(a));\nendmodule\n",
    );
    assert!(manager.run_lvs(request).await.unwrap().passed);
    assert_eq!(workspace.read("macros.lef"), "");
    assert_eq!(workspace.read("macros.spice"), "* Macros\n");
}

#[tokio::test]
async fn lvs_knows_the_bond_pads_of_the_platform() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    workspace.write_tool(
        "openroad",
        "printf 'module dut (a);\\n cell_inv u1 (.A(a));\\n bondpad_60x60 b1 (.pad(a));\\n logo l1 ();\\nendmodule\\n' > \"$LVS_POWER\"\n",
    );
    workspace.write_tool(
        "netgen",
        "cp macros.lef black_boxes setup.tcl \"$root\"\ncp \"$root/report\" report\n",
    );
    // The PDK does not have this cell, but the platform of ORFS does.
    let pad = "MACRO bondpad_60x60\n  PIN pad\n  END pad\nEND bondpad_60x60\n";
    let logo = "MACRO logo\n  CLASS COVER ;\nEND logo\n";
    let lef = "tools/flow/platforms/sky130hd/lef";
    workspace.write(
        &format!("{lef}/bondpad_60x60.lef"),
        &format!("VERSION 5.8 ;\n{pad}END LIBRARY\n"),
    );
    workspace.write(
        &format!("{lef}/logo_bondpads.lef"),
        &format!("{logo}END LIBRARY"),
    );
    workspace.write(
        &format!("{lef}/cells.lef"),
        "MACRO cell_inv\nEND cell_inv\n",
    );

    let result = manager.run_lvs(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert!(result.detail.contains("bondpad_60x60"), "{result:?}");
    let macros = workspace.read("macros.lef");
    assert!(macros.contains(pad) && macros.contains(logo), "{macros}");
    assert!(!macros.contains("cell_inv"), "{macros}");
    // Netgen would not notice that one is missing otherwise.
    assert_eq!(workspace.read("black_boxes"), "bondpad_60x60\n");
    assert!(workspace.read("setup.tcl").contains("blackbox"));

    // A platform without any leaves nothing of the last time.
    std::fs::remove_dir_all(workspace.0.join(lef)).unwrap();
    let result = manager.run_lvs(request).await.unwrap();
    assert!(!result.detail.contains("bondpad"), "{result:?}");
    assert_eq!(workspace.read("black_boxes"), "");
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

/// Whatever a container of another user has left there, only the report has to be written.
#[tokio::test]
async fn lvs_does_not_need_its_old_directory() {
    const DIR: &str = ".openhighway-work/p/lvs";
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = workspace.manager();
    let check = async || {
        let result = manager.run_lvs(request.clone()).await.unwrap();
        assert!(result.passed, "{result:?}");
        assert_eq!(result.report_path.as_deref(), Some("outputs/p/dut_lvs.rpt"));
        assert_eq!(workspace.read("outputs/p/dut_lvs.rpt"), REPORT);
        std::fs::remove_dir_all(workspace.0.join("outputs")).unwrap();
        // The layout is extracted somewhere else, and nothing of that is left.
        let scratch = PathBuf::from(workspace.read("scratch").trim());
        assert!(!scratch.starts_with(&workspace.0) && !scratch.exists());
        let name = scratch.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with("openhighway-lvs."), "{name}");
    };

    // `root` can write to it regardless.
    workspace.write(&format!("{DIR}/extract/dut.ext"), "old");
    workspace.write(&format!("{DIR}/dut_lvs.rpt"), "old");
    let set_mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(workspace.0.join(DIR), mode).unwrap();
    };
    set_mode(0o555);
    check().await;
    set_mode(0o755);
    // Nobody can create this one.
    std::fs::remove_dir_all(workspace.0.join(DIR)).unwrap();
    workspace.write(DIR, "");
    check().await;
}

#[tokio::test]
async fn lvs_shows_its_progress_and_can_be_cancelled() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    let manager = Arc::new(workspace.manager());
    assert!(!manager.cancel_lvs("p").await.cancelled);

    let mut events = manager.subscribe();
    manager.run_lvs(request.clone()).await.unwrap();
    let mut lines: Vec<LogLine> = Vec::new();
    while !lines.last().is_some_and(|l| l.text.starts_with("LVS ")) {
        match events.next().await.unwrap() {
            AppEvent::LogBatch { run_id, lines: new } => {
                assert_eq!(run_id, "lvs-p");
                lines.extend(new);
            }
            event => panic!("{event:?}"),
        }
    }
    assert!(lines.iter().all(|l| l.node_id.as_deref() == Some("lvs")));
    assert!(lines.iter().map(|l| l.seq).eq(1..=lines.len() as u64));
    let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(
        texts[..4],
        [
            "Exporting power-pin netlist from 6_final.odb...",
            "Extracting layout with Magic (sky130A)...",
            "Extracting dut into dut.ext:",
            "Comparing layout vs schematic with Netgen...",
        ]
    );
    assert!(texts[4].starts_with("LVS passed after "), "{texts:?}");

    workspace.write("block", "");
    let pending = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), request.clone());
        async move { manager.run_lvs(request).await }
    });
    while !workspace.0.join("blocked").exists() {
        assert!(!pending.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let start = std::time::Instant::now();
    assert!(!manager.cancel_lvs("other").await.cancelled);
    assert!(manager.cancel_lvs("p").await.cancelled);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(!PathBuf::from(workspace.read("scratch").trim()).exists());
    // The next one can start before the first one has returned.
    std::fs::remove_file(workspace.0.join("block")).unwrap();
    assert!(manager.run_lvs(request).await.unwrap().passed);
    let result = pending.await.unwrap();
    assert!(matches!(result, Err(CoreError::Cancelled)), "{result:?}");
    assert!(!manager.cancel_lvs("p").await.cancelled);
}

#[tokio::test]
async fn shutdown_waits_for_lvs() {
    let workspace = Workspace::new();
    let request = workspace.lvs(REPORT);
    workspace.write("block", "");
    let manager = Arc::new(workspace.manager());
    let pending = tokio::spawn({
        let manager = Arc::clone(&manager);
        async move { manager.run_lvs(request).await }
    });
    while !workspace.0.join("blocked").exists() {
        assert!(!pending.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    manager.shutdown().await;
    assert!(!PathBuf::from(workspace.read("scratch").trim()).exists());
    assert!(matches!(pending.await.unwrap(), Err(CoreError::Cancelled)));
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
    // It was killed, so it could not do this itself.
    let _ = std::fs::remove_dir_all(workspace.read("scratch").trim());
    assert!(manager.clean_project("p".into(), true).await.is_ok());
}

#[tokio::test]
async fn lint_knows_the_macros_of_the_project() {
    let workspace = Workspace::new();
    let rtl = "module dut (input a);\n  sram u_ram (.clk(a));\n  rom u_rom ();\nendmodule\n";
    workspace.write("rtl/dut.sv", rtl);
    let lef = "MACRO sram\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n PIN clk\n DIRECTION INPUT ;\n END clk\n\
        PIN VDD\n DIRECTION INOUT ;\n USE POWER ;\n END VDD\nEND sram\n";
    workspace.write("ip/sram.lef", lef);
    // Like Verilator, but only for these two modules.
    workspace.write_tool(
        "verilator",
        "if [ \"$1\" = --version ]; then echo 'Verilator 5.020 2024-01-01'; exit; fi\n\
         for file; do case $file in *.v|*.sv) cat \"$file\" ;; esac; done > all.v\n\
         for name in sram rom; do\n\
         grep -q \"^module $name\" all.v || { failed=1; echo \"%Error-MODMISSING: rtl/dut.sv:2:3: Cannot find file containing module: '$name'\" >&2; }\n\
         done\nexit ${failed:-0}\n",
    );
    let mut project = workspace.project();
    project.source_files = vec!["rtl/dut.sv".into()];
    let ram = r#"{"name": "sram", "lef_path": "ip/sram.lef", "gds_path": "ip/sram.gds"}"#;
    let request = |project: &ProjectManifest| RtlLintRequest {
        project: project.clone(),
        files: vec![],
    };
    let missing = |result: &RtlLintResponse| -> Vec<String> {
        let issues = result.issues.iter();
        issues.map(|issue| issue.message.clone()).collect()
    };
    let manager = workspace.manager();
    let result = manager.lint_rtl(request(&project)).await.unwrap();
    assert_eq!(result.error_count, 2, "{result:?}");
    project.macros = vec![serde_json::from_str(ram).unwrap()];
    // A module that is not registered is still missing.
    let result = manager.lint_rtl(request(&project)).await.unwrap();
    assert!(!result.passed);
    assert_eq!(missing(&result).len(), 1, "{result:?}");
    assert!(missing(&result)[0].contains("'rom'"));

    workspace.write("rtl/dut.sv", &rtl.replace("  rom u_rom ();\n", ""));
    let sources = "module rom; endmodule\n";
    workspace.write("rtl/rom.sv", sources);
    project.source_files.push("rtl/rom.sv".into());
    let result = manager.lint_rtl(request(&project)).await.unwrap();
    assert!(result.passed && result.issues.is_empty(), "{result:?}");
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

#[tokio::test]
async fn lint_refuses_filelists() {
    let workspace = Workspace::new();
    workspace.write("rtl/dut.sv", "module dut; endmodule\n");
    workspace.write("rtl/sub.sv", "module sub; endmodule\n");
    workspace.write_tool(
        "verilator",
        "if [ \"$1\" = --version ]; then echo 'Verilator 5.020 2024-01-01'; exit; fi\ntouch started\n",
    );
    let manager = workspace.manager();
    let lint = async |sources: &[&str], files: &[&str]| {
        let owned = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect();
        let mut project = workspace.project();
        project.source_files = owned(sources);
        let files = owned(files);
        manager.lint_rtl(RtlLintRequest { project, files }).await
    };
    let refused = async |sources: &[&str], files: &[&str]| match lint(sources, files).await {
        Err(CoreError::Config(message)) => message,
        other => panic!("{other:?}"),
    };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/gone.sv', which does not exist in the workspace.";
    for (content, expected) in [
        ("dut.sv\nsub.sv\n", list.to_string()),
        ("dut.sv\ngone.sv\n", format!("{list} {missing}")),
    ] {
        workspace.write("rtl/design.f", content);
        for sources in [&["rtl/dut.sv", "rtl/design.f"][..], &["rtl/design.f"]] {
            assert_eq!(refused(sources, &[]).await, expected);
            // Also if these files are chosen instead of those of the project.
            assert_eq!(refused(&["rtl/dut.sv"], sources).await, expected);
        }
    }
    let gone = refused(&["rtl/dut.sv", "rtl/gone.f"], &[]).await;
    let missing = "Source file is missing: 'rtl/gone.f' does not exist in the workspace.";
    assert!(gone.ends_with(missing), "{gone}");
    assert!(!workspace.0.join("started").exists());

    // The files of the list, and a file that does not need the list.
    let expanded = lint(&["rtl/dut.sv", "rtl/sub.sv"], &[]).await.unwrap();
    assert!(expanded.passed, "{expanded:?}");
    let chosen = lint(&["rtl/dut.sv", "rtl/design.f"], &["rtl/dut.sv"]).await;
    assert!(chosen.unwrap().passed);
}
