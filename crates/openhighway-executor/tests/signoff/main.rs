//! Tapeout packages, reports for the review before them, and LEC with a stand-in for Yosys, or with
//! the real one where it is installed.
#![cfg(unix)]

use chrono::Utc;
use openhighway_backend_librelane::LibreLaneBackend;
use openhighway_backend_orfs::OrfsBackend;
use openhighway_core::*;
use openhighway_executor::{ExecutableBackend, RunManager};
use openhighway_workspace::{append_run, lec_fingerprint};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

mod chip;
mod hierarchy;
mod registers;
mod trr;
mod yosys;

use yosys::has_real_yosys;

const RESULTS: &str = ".openhighway-work/p/results/sky130hd/dut/base";
const REPORTS: &str = ".openhighway-work/p/reports/sky130hd/dut/base";

const DUT: &str = "module dut (input clk, input a, input b, output reg q, output y);
  always @(posedge clk) q <= a & b;
  assign y = ~q;
endmodule
";
const NETLIST: &str = "module dut (input clk, input a, input b, output q, output y);
  wire n;
  nand2 u1 (.A(a), .B(b), .Y(n));
  wire d;
  inv u2 (.A(n), .Y(d));
  dff u3 (.CK(clk), .D(d), .Q(q));
  inv u4 (.A(q), .Y(y));
endmodule
";
const CELLS: &str = r#"library (cells) {
  cell (inv) {
    pin (A) { direction : input; }
    pin (Y) { direction : output; function : "!A"; }
  }
  cell (nand2) {
    pin (A) { direction : input; }
    pin (B) { direction : input; }
    pin (Y) { direction : output; function : "!(A*B)"; }
  }
  cell (dff) {
    ff (IQ, IQN) { clocked_on : "CK"; next_state : "D"; }
    pin (CK) { direction : input; clock : true; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
  }
}
"#;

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
        let name = format!("openhighway-signoff-{}-{count}", std::process::id());
        let workspace = Self(std::env::temp_dir().join(name));
        workspace.write("rtl/dut.v", DUT);
        workspace
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn write_tool(&self, name: &str, script: &str) {
        let path = format!("tools/bin/{name}");
        self.write(&path, &format!("#!/bin/sh\n{script}"));
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(self.0.join(path), executable).unwrap();
    }

    fn manager(&self) -> RunManager {
        let backends: [Arc<dyn ExecutableBackend>; 2] = [
            Arc::new(OrfsBackend::new()),
            Arc::new(LibreLaneBackend::new()),
        ];
        RunManager::new(self.0.clone(), backends)
    }

    fn project(&self) -> ProjectManifest {
        ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130hd".into(),
            backend_id: "orfs".into(),
            top_module: "dut".into(),
            source_files: vec!["rtl/dut.v".into()],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local {
                tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
            },
            config: BTreeMap::from([
                ("clock_port".into(), "clk".into()),
                ("clock_period_ns".into(), 10.0.into()),
            ]),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    /// What ORFS leaves of a run that ended well, and a request to pack it.
    fn finished(&self) -> TapeoutExportRequest {
        for (path, content) in [
            ("5_route.odb", "database"),
            ("6_final.gds", "layout"),
            ("6_final.v", NETLIST),
            ("6_final.spef", "parasitics"),
        ] {
            self.write(&format!("{RESULTS}/{path}"), content);
        }
        self.set_age(&format!("{RESULTS}/5_route.odb"), 60);
        self.write(&format!("{REPORTS}/5_route_drc.rpt"), "");
        self.write(
            &format!("{REPORTS}/6_finish.rpt"),
            "worst slack max 0.25\nworst slack min 0.05\n",
        );
        self.write(".openhighway-work/p/lvs/dut_lvs.rpt", "match");
        append_run(&self.0, &record("run-1")).unwrap();
        TapeoutExportRequest {
            project: self.project(),
            output_path: Some("out/dut.zip".into()),
            include_netlists: true,
            include_reports: true,
            include_sources: false,
        }
    }

    fn set_age(&self, path: &str, seconds: u64) {
        let file = File::options().write(true).open(self.0.join(path)).unwrap();
        let time = SystemTime::now() - Duration::from_secs(seconds);
        file.set_modified(time).unwrap();
    }

    /// Everything in a package, after a check of its checksums.
    fn unpack(&self, package: &TapeoutExportResponse) -> BTreeMap<String, String> {
        let bytes = std::fs::read(self.0.join(&package.zip_path)).unwrap();
        assert_eq!(package.size_bytes, bytes.len() as u64);
        assert_eq!(package.archive_sha256, sha256(&bytes));
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut files = BTreeMap::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let mut text = String::new();
            file.read_to_string(&mut text).unwrap();
            files.insert(file.name().unwrap().to_string(), text);
        }
        assert_eq!(files.len(), package.files.len());
        for entry in &package.files {
            let content = files[&entry.archive_path].as_bytes();
            assert_eq!(entry.size_bytes, content.len() as u64);
            assert_eq!(entry.sha256, sha256(content));
        }
        let sums = files["SHA256SUMS.txt"].lines();
        let sums: BTreeMap<&str, &str> = sums
            .map(|line| line.split_once("  ").unwrap())
            .map(|(sum, path)| (path, sum))
            .collect();
        assert_eq!(sums.len(), files.len() - 1);
        for (path, sum) in sums {
            assert_eq!(sum, sha256(files[path].as_bytes()));
        }
        files
    }

    /// A netlist, cells and a request to compare it. Yosys must be added.
    fn synthesized(&self) -> LecRequest {
        self.write(&format!("{RESULTS}/1_2_yosys.v"), NETLIST);
        self.write(
            "tools/share/pdk/sky130A/libs.ref/cells/lib/cells.lib",
            CELLS,
        );
        let mut project = self.project();
        // Rather than that of the computer.
        let pdks = self.0.join("tools/share/pdk");
        let pdks = pdks.to_str().unwrap().into();
        project.config.insert("pdk_root".into(), pdks);
        LecRequest {
            project,
            target_stage: LecTargetStage::PostSynth,
            netlist_path: None,
            hierarchical_blackbox: None,
            use_svf_guidance: None,
        }
    }
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn record(run_id: &str) -> RunRecord {
    let record = serde_json::json!({
        "run_id": run_id, "label": run_id, "project_id": "p", "backend_id": "orfs",
        "started_at": Utc::now(), "finished_at": null, "succeeded": true,
        "metrics": {
            "digital": DigitalMetrics {
                drc_violations: Some(0),
                lvs_errors: Some(0),
                antenna_violations: Some(0),
                ..DigitalMetrics::default()
            },
            "analog_corners": [],
            "extra": {
                "layout_document": format!("{RESULTS}/6_final.gds"),
                "overlay_markers": [{"id": "timing-1"}],
            },
        },
        "pdk": "sky130hd", "duration_secs": null,
    });
    serde_json::from_value(record).unwrap()
}

fn status<'a>(package: &'a TapeoutExportResponse, name: &str) -> &'a str {
    let mut items = package.checklist.iter();
    &items.find(|item| item.name == name).unwrap().status
}

#[tokio::test]
async fn packs_the_results_with_their_checksums() {
    let workspace = Workspace::new();
    let request = workspace.finished();
    let manager = workspace.manager();
    let package = manager
        .export_tapeout_package(request.clone())
        .await
        .unwrap();
    assert_eq!(package.zip_path, "out/dut.zip");
    let files = workspace.unpack(&package);
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [
            "SHA256SUMS.txt",
            "gds/dut.gds",
            "netlists/dut.spef",
            "netlists/dut.v",
            "reports/design_report.json",
            "reports/drc/5_route_drc.rpt",
            "reports/lvs/dut_lvs.rpt",
            "reports/run_metrics.json",
            "reports/sta/6_finish.rpt",
            "tapeout_manifest.json",
        ]
    );
    assert_eq!(files["gds/dut.gds"], "layout");
    assert_eq!(files["netlists/dut.v"], NETLIST);
    assert!(!files["reports/run_metrics.json"].contains("overlay_markers"));
    let categories: Vec<&str> = package.files.iter().map(|f| f.category.as_str()).collect();
    let expected = [
        "gds",
        "parasitics",
        "netlist",
        "report",
        "report",
        "report",
        "report",
        "report",
        "manifest",
        "manifest",
    ];
    assert_eq!(categories, expected);

    // Nobody has compared the netlist to the RTL.
    assert!(!package.ready_for_tapeout);
    let statuses: Vec<&str> = package
        .checklist
        .iter()
        .map(|i| i.status.as_str())
        .collect();
    let expected = [
        "pass", "pass", "pass", "pass", "pass", "missing", "missing", "pass", "pass",
    ];
    assert_eq!(statuses, expected);
    assert!(
        package.warnings[0].contains("IR Drop (PSM <= 5%), Formal LEC"),
        "{:?}",
        package.warnings
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&files["tapeout_manifest.json"]).unwrap();
    assert_eq!(manifest["project"]["top_module"], "dut");
    assert_eq!(manifest["run"]["run_id"], "run-1");
    assert_eq!(manifest["ready_for_tapeout"], false);
    assert_eq!(manifest["checklist"].as_array().unwrap().len(), 9);
    assert_eq!(manifest["files"].as_array().unwrap().len(), files.len() - 2);

    // The old package is replaced, and nothing else is left.
    let without = TapeoutExportRequest {
        include_netlists: false,
        include_reports: false,
        ..request
    };
    let package = manager.export_tapeout_package(without).await.unwrap();
    assert_eq!(
        workspace.unpack(&package).into_keys().collect::<Vec<_>>(),
        ["SHA256SUMS.txt", "gds/dut.gds", "tapeout_manifest.json"]
    );
    assert_eq!(
        std::fs::read_dir(workspace.0.join("out")).unwrap().count(),
        1
    );
}

#[tokio::test]
async fn sources_are_those_of_the_project() {
    let workspace = Workspace::new();
    let mut request = workspace.finished();
    workspace.write("inc/defs.vh", "`define FAST");
    workspace.write("inc/notes.txt", "");
    workspace.write("top.sdc", "create_clock");
    workspace.write("macros/ram.lef", "MACRO ram");
    request.include_sources = true;
    let project = &mut request.project;
    project.source_files.push("inc/defs.vh".into());
    project.source_files.push("rtl/missing.v".into());
    project
        .config
        .insert("custom_sdc_file".into(), "top.sdc".into());
    for name in ["ram", "rom"] {
        project.macros.push(MacroReference {
            name: name.into(),
            lef_path: format!("macros/{name}.lef"),
            gds_path: String::new(),
            lib_path: None,
            origin_um: None,
            orientation: None,
            power: None,
            kind: None,
        });
    }
    workspace.write(".openhighway-work/p/config.mk", "export PLATFORM = other");
    let manager = workspace.manager();
    let package = manager.export_tapeout_package(request).await.unwrap();
    let files = workspace.unpack(&package);
    let sources: Vec<&str> = files
        .keys()
        .filter_map(|p| p.strip_prefix("sources/"))
        .collect();
    let expected = [
        "config/config.mk",
        "dut.ohw",
        "inc/defs.vh",
        "rtl/dut.v",
        "top.sdc",
    ];
    assert_eq!(sources, expected);
    assert!(files.contains_key("lef/ram.lef"));
    // Where somebody has installed the tools is of no concern to others.
    assert!(
        !files["sources/dut.ohw"].contains("tools"),
        "{}",
        files["sources/dut.ohw"]
    );
    let project: ProjectFileEnvelope = serde_json::from_str(&files["sources/dut.ohw"]).unwrap();
    assert_eq!(project.project.top_module, "dut");
    let warnings = package.warnings.join("\n");
    for expected in ["rtl/missing.v", "macros/rom.lef"] {
        assert!(warnings.contains(expected), "{expected}: {warnings}");
    }
    // They are newer than the run that made the layout.
    assert_eq!(status(&package, "Final GDSII"), "warn");
    let detail = &package.checklist[0].detail;
    assert!(detail.contains("Sources were changed") && detail.contains("top.sdc"));
}

#[tokio::test]
async fn other_settings_need_another_layout() {
    let workspace = Workspace::new();
    let request = workspace.finished();
    let manager = workspace.manager();
    let config = OrfsBackend::new()
        .generate_config(&request.project)
        .unwrap();
    let write = |name: &str, content: &str| {
        workspace.write(&format!(".openhighway-work/p/{name}"), content);
    };
    for (name, content) in &config.files {
        write(name, content);
    }
    let package = manager.export_tapeout_package(request.clone()).await;
    assert_eq!(status(&package.unwrap(), "Final GDSII"), "pass");
    write("config.mk", "export PLATFORM = other");
    let package = manager.export_tapeout_package(request).await.unwrap();
    assert_eq!(status(&package, "Final GDSII"), "warn");
    let detail = &package.checklist[0].detail;
    assert!(detail.contains("settings of the project are not"));
    assert!(!package.ready_for_tapeout);
}

#[tokio::test]
async fn a_layout_must_exist_and_be_current() {
    let workspace = Workspace::new();
    let request = workspace.finished();
    let manager = workspace.manager();
    let gds = format!("{RESULTS}/6_final.gds");

    workspace.set_age(&gds, 120);
    let package = manager
        .export_tapeout_package(request.clone())
        .await
        .unwrap();
    assert_eq!(status(&package, "Final GDSII"), "fail");
    assert!(!package.ready_for_tapeout);
    let detail = &package.checklist[0].detail;
    assert!(detail.contains("5_route.odb"), "{detail}");

    // Results for another PDK are not those of the project.
    let mut other = request.clone();
    other.project.pdk = "nangate45".into();
    let missing = async |request| {
        let e = manager.export_tapeout_package(request).await.unwrap_err();
        assert!(matches!(e, CoreError::Config(_)), "{e:?}");
        assert!(e.to_string().contains("no final GDSII"), "{e}");
    };
    missing(other).await;
    // An interrupted tool leaves an empty file.
    workspace.write(&gds, "");
    missing(request.clone()).await;
    std::fs::remove_file(workspace.0.join(&gds)).unwrap();
    missing(request).await;
}

#[tokio::test]
async fn packages_stay_in_the_workspace() {
    let workspace = Workspace::new();
    let mut request = workspace.finished();
    let manager = workspace.manager();
    for path in [
        "../dut.zip",
        "/tmp/dut.zip",
        "out/dut.tar",
        "out/.zip",
        "out",
    ] {
        request.output_path = Some(path.into());
        let e = manager.export_tapeout_package(request.clone()).await;
        assert!(matches!(e, Err(CoreError::Config(_))), "{path}: {e:?}");
    }
    for path in [None, Some(" ".to_string())] {
        request.output_path = path;
        let package = manager
            .export_tapeout_package(request.clone())
            .await
            .unwrap();
        let name = package
            .zip_path
            .strip_prefix("outputs/dut_tapeout_")
            .unwrap();
        let time = name.strip_suffix(".zip").unwrap();
        assert!(chrono::NaiveDateTime::parse_from_str(time, "%Y%m%d_%H%M%S").is_ok());
        workspace.unpack(&package);
    }
}

#[tokio::test]
async fn errors_of_the_latest_run_count() {
    let workspace = Workspace::new();
    let request = workspace.finished();
    let manager = workspace.manager();
    let mut run = record("run-2");
    run.metrics.digital.as_mut().unwrap().lvs_errors = Some(3);
    append_run(&workspace.0, &run).unwrap();
    // One that has not come to a layout says nothing about this one.
    let mut run = record("run-3");
    run.metrics.extra.clear();
    append_run(&workspace.0, &run).unwrap();
    let package = manager.export_tapeout_package(request).await.unwrap();
    assert_eq!(status(&package, "LVS Clean"), "fail");
    assert_eq!(status(&package, "DRC Clean"), "pass");
    assert!(!package.ready_for_tapeout);
}

#[tokio::test]
async fn lec_needs_a_netlist_and_yosys() {
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    let manager = workspace.manager();
    let error = async |request: &LecRequest| {
        let e = manager.run_formal_lec(request.clone()).await.unwrap_err();
        (matches!(e, CoreError::Config(_)), e.to_string())
    };
    let mut other = request.clone();
    other.target_stage = LecTargetStage::PostPnr;
    let (is_config, text) = error(&other).await;
    assert!(is_config && text.contains("Finish or Signoff"), "{text}");
    for path in [
        "../dut.v",
        "/etc/dut.v",
        "rtl/dut.sdc",
        "rtl/other.v",
        "a b.v",
    ] {
        other.netlist_path = Some(path.into());
        let (is_config, text) = error(&other).await;
        assert!(is_config, "{path}: {text}");
    }
    let mut other = request.clone();
    other.project.top_module = "1dut".into();
    assert!(error(&other).await.0);
    std::fs::remove_file(workspace.0.join(format!("{RESULTS}/1_2_yosys.v"))).unwrap();
    let (is_config, text) = error(&request).await;
    assert!(is_config && text.contains("Run Synthesis first"), "{text}");

    workspace.synthesized();
    for (yosys, message) in [
        (
            "echo 'ERROR: rtl/dut.v:2: syntax error' >&2; exit 1\n",
            "syntax error",
        ),
        ("exit 1\n", "Yosys ended without an error message"),
        (
            "echo; echo Aborted; exit 134\n",
            "The last line is: Aborted",
        ),
    ] {
        workspace.write_tool("yosys", yosys);
        let (is_config, text) = error(&request).await;
        assert!(!is_config && text.contains(message), "{text}");
    }

    // Another one can be chosen, so that is a problem of the request.
    let netlist = format!("{RESULTS}/1_2_yosys.v");
    let yosys = "case $* in */netlist.ys) echo 'ERROR: syntax error' >&2; exit 1 ;; esac\n";
    workspace.write_tool("yosys", yosys);
    let (is_config, text) = error(&request).await;
    assert!(!is_config && text.contains("syntax error"), "{text}");
    let mut other = request.clone();
    other.netlist_path = Some(netlist);
    let (is_config, text) = error(&other).await;
    assert!(is_config && text.contains("syntax error"), "{text}");
}

#[tokio::test]
async fn lec_refuses_filelists() {
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    workspace.write_tool("yosys", "touch started\n");
    let manager = workspace.manager();
    let refused = async |change: &dyn Fn(&mut LecRequest)| {
        let mut request = request.clone();
        change(&mut request);
        match manager.run_formal_lec(request).await {
            Err(CoreError::Config(message)) => message,
            other => panic!("{other:?}"),
        }
    };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/gone.v', which does not exist in the workspace.";
    for (content, expected) in [
        ("dut.v\n", list.to_string()),
        ("dut.v\ngone.v\n", format!("{list} {missing}")),
    ] {
        workspace.write("rtl/design.f", content);
        for backend in ["orfs", "librelane"] {
            for sources in [&["rtl/dut.v", "rtl/design.f"][..], &["rtl/design.f"]] {
                let message = refused(&|r| {
                    r.project.backend_id = backend.into();
                    r.project.source_files = sources.iter().map(|path| path.to_string()).collect();
                })
                .await;
                assert_eq!(message, expected, "{backend} {sources:?}");
            }
        }
        // Settings can replace what the synthesis reads.
        let message = refused(&|r| {
            let files = serde_json::json!({ "VERILOG_FILES": "rtl/design.f" });
            r.project.config.insert("extra_mk_vars".into(), files);
        })
        .await;
        assert_eq!(message, expected);
    }
    // The RTL is what is wrong, whether there is a netlist or not.
    let no_netlist = refused(&|r| {
        r.project.source_files.push("rtl/gone.f".into());
        r.target_stage = LecTargetStage::PostPnr;
    })
    .await;
    let missing = "Source file is missing: 'rtl/gone.f' does not exist in the workspace.";
    assert!(no_netlist.ends_with(missing), "{no_netlist}");
    assert!(!workspace.0.join("started").exists());
}

#[tokio::test]
async fn one_lec_per_project_that_can_be_cancelled() {
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    let root = workspace.0.display();
    workspace.write_tool(
        "yosys",
        &format!("echo $$ > '{root}/yosys.pid'\nexec sleep 60\n"),
    );
    let manager = Arc::new(workspace.manager());
    assert!(!manager.cancel_formal_lec("p").await.cancelled);
    let mut events = manager.subscribe();
    let pending = tokio::spawn({
        let (manager, request) = (Arc::clone(&manager), request.clone());
        async move { manager.run_formal_lec(request).await }
    });
    let pid = workspace.0.join("yosys.pid");
    while !std::fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n')) {
        assert!(!pending.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let AppEvent::LogBatch { run_id, lines } = events.next().await.unwrap() else {
        panic!("no log");
    };
    assert_eq!(run_id, "lec-p");
    assert_eq!(lines[0].node_id.as_deref(), Some("lec"));

    let second = manager.run_formal_lec(request).await;
    assert!(matches!(second, Err(CoreError::Conflict(_))), "{second:?}");
    let cleaned = manager.clean_project("p".into(), true).await;
    assert!(matches!(cleaned, Err(CoreError::Conflict(_))));
    let start = std::time::Instant::now();
    assert!(manager.cancel_formal_lec("p").await.cancelled);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert!(matches!(pending.await.unwrap(), Err(CoreError::Cancelled)));
    let pid = std::fs::read_to_string(pid).unwrap();
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", pid.trim()])
        .output();
    let state = String::from_utf8(state.unwrap().stdout).unwrap();
    // It has ended as well if nobody has asked for its exit code yet.
    assert!(state.is_empty() || state.starts_with('Z'), "{state}");
    assert!(manager.clean_project("p".into(), true).await.is_ok());
}

#[tokio::test]
async fn real_yosys_tells_right_from_wrong() {
    if !has_real_yosys() {
        return;
    }
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    let mut export = workspace.finished();
    export.project = request.project.clone();
    let manager = workspace.manager();
    let is_current = |result: &LecResult| {
        let now = lec_fingerprint(&workspace.0, &request.project, request.target_stage);
        let now = now.unwrap();
        assert!(now.is_some());
        result.sources_fingerprint == now
    };
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!((result.checked_points, result.unproven_points), (2, 0));
    assert!(is_current(&result));
    let kept = workspace
        .0
        .join(".openhighway-work/p/lec/lec_post_synth.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
    let kept = kept["result"]["sources_fingerprint"].as_str();
    assert_eq!(kept, result.sources_fingerprint.as_deref());
    let report = ".openhighway-work/p/lec/lec_post_synth.rpt";
    assert_eq!(result.report_path.as_deref(), Some(report));
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert_eq!(
        status(&package, "Formal LEC"),
        "pass",
        "{:?}",
        package.checklist
    );
    assert!(package.ready_for_tapeout, "{:?}", package.checklist);
    let files = workspace.unpack(&package);
    assert!(files.contains_key("reports/lec/lec_post_synth.rpt"));

    // Someone changes the RTL while it is compared. The new one was not.
    let yosys = Command::new("sh").args(["-c", "command -v yosys"]).output();
    let yosys = String::from_utf8(yosys.unwrap().stdout).unwrap();
    workspace.write_tool(
        "yosys",
        &format!(
            "{} \"$@\"; code=$?; echo '// new' >> '{}/rtl/dut.v'; exit $code\n",
            yosys.trim(),
            workspace.0.display()
        ),
    );
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(result.passed && !is_current(&result), "{result:?}");
    let package = manager.export_tapeout_package(export.clone()).await;
    assert_eq!(status(&package.unwrap(), "Formal LEC"), "warn");
    std::fs::remove_file(workspace.0.join("tools/bin/yosys")).unwrap();
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(result.passed && is_current(&result));

    // It is not known whether the new netlist is right.
    let netlist = format!("{RESULTS}/1_2_yosys.v");
    let wrong = NETLIST.replace("inv u4 (.A(q)", "inv u4 (.A(d)");
    workspace.write(&netlist, &wrong);
    assert!(!is_current(&result));
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert_eq!(status(&package, "Formal LEC"), "warn");
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(!result.passed);
    assert_eq!(result.mismatches.len(), 1, "{result:?}");
    assert_eq!(result.mismatches[0].signal, "y");
    let package = manager
        .export_tapeout_package(export.clone())
        .await
        .unwrap();
    assert_eq!(status(&package, "Formal LEC"), "fail");
    assert!(!package.ready_for_tapeout);

    // One that someone has chosen says nothing about what the flow has made, whatever comes out.
    workspace.write("other/right.v", NETLIST);
    workspace.write("other/wrong.v", &wrong);
    for (made, chosen, outcome) in [(NETLIST, "wrong.v", "pass"), (&wrong, "right.v", "fail")] {
        workspace.write(&netlist, made);
        let result = manager.run_formal_lec(request.clone()).await.unwrap();
        assert_eq!(result.passed, outcome == "pass");
        assert!(is_current(&result));
        let mut other = request.clone();
        other.netlist_path = Some(format!("other/{chosen}"));
        let result = manager.run_formal_lec(other).await.unwrap();
        assert_eq!(result.passed, chosen == "right.v");
        assert!(!is_current(&result));
        assert_eq!(
            result.report_path.as_deref(),
            Some(".openhighway-work/p/lec/lec_custom.rpt")
        );
        let package = manager.export_tapeout_package(export.clone()).await;
        let package = package.unwrap();
        assert_eq!(status(&package, "Formal LEC"), outcome);
        let files = workspace.unpack(&package);
        assert!(!files.contains_key("reports/lec/lec_custom.rpt"));
    }

    // Ports that only one of the designs has.
    let compare = async |old: &str, new: &str| {
        assert!(NETLIST.contains(old));
        workspace.write(&netlist, &NETLIST.replace(old, new));
        manager.run_formal_lec(request.clone()).await.unwrap()
    };
    for (port, old, new) in [
        ("y", ", output y);", "); wire y;"),
        (
            "b",
            "input b, output q, output y);",
            "output q, output y); wire b;",
        ),
    ] {
        let result = compare(old, new).await;
        assert!(!result.passed);
        let missing = result.mismatches.iter().find(|m| m.signal == port);
        let reason = missing.map(|m| m.reason.as_str());
        let expected = Some("The netlist has no such port.");
        assert_eq!(reason, expected, "{result:?}");
    }
    let result = compare("input clk,", "input clk, input scan, output other,").await;
    assert!(result.passed, "{result:?}");
    assert!(result.detail.contains("scan"), "{result:?}");
}

/// A memory whose outputs are not all used, and a register that a reset sets to 1, which the cells cannot do.
const MEMORY: &str = "module dut (input clk, input rst_n, input [1:0] a, output reg q, output y);
  wire [1:0] d; reg idle;
  ram u_ram (.clk(clk), .a(a), .m(), .d(d), .e());
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin idle <= 1'b1; q <= 1'b0; end else begin idle <= d[0]; q <= idle; end
  assign y = d[1];
endmodule
";
const MEMORY_NETLIST: &str = "module dut (clk, rst_n, a, q, y);
  input clk, rst_n; input [1:0] a; output q, y;
  wire _0_, _1_, _2_, _3_; wire [1:0] d;
  ram u_ram (.clk(clk), .a(a), .m(2'b01), .d(d));
  inv _4_ (.A(d[0]), .Y(_0_));
  dffr _5_ (.CK(clk), .RN(rst_n), .D(_0_), .Q(_1_));
  inv _6_ (.A(_1_), .Y(_2_));
  dffr _7_ (.CK(clk), .RN(rst_n), .D(_2_), .Q(q));
  inv _8_ (.A(d[1]), .Y(_3_));
  inv _9_ (.A(_3_), .Y(y));
endmodule
";
const MEMORY_CELLS: &str = r#"library (memory) {
  type (word) { base_type : array; data_type : bit; bit_width : 2; bit_from : 1; bit_to : 0; downto : true; }
  cell (ram) {
    pin (clk) { direction : input; clock : true; }
    bus (a) { bus_type : word; direction : input; }
    bus (m) { bus_type : word; direction : input; }
    bus (d) { bus_type : word; direction : output; }
    bus (e) { bus_type : word; direction : output; }
  }
  cell (dffr) {
    ff (IQ, IQN) { clocked_on : "CK"; next_state : "D"; clear : "!RN"; }
    pin (CK) { direction : input; clock : true; }
    pin (RN) { direction : input; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
  }
}
"#;

#[tokio::test]
async fn real_yosys_compares_what_macros_and_nameless_registers_get() {
    if !has_real_yosys() {
        return;
    }
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    workspace.write("rtl/dut.v", MEMORY);
    workspace.write(
        "tools/share/pdk/sky130A/libs.ref/memory/lib/memory.lib",
        MEMORY_CELLS,
    );
    let manager = workspace.manager();
    let compare = async |old: &str, new: &str| {
        assert!(MEMORY_NETLIST.contains(old), "{old}");
        let netlist = MEMORY_NETLIST.replace(old, new);
        workspace.write(&format!("{RESULTS}/1_2_yosys.v"), &netlist);
        manager.run_formal_lec(request.clone()).await.unwrap()
    };
    let result = compare("", "").await;
    assert!(result.passed, "{result:?}");
    // idle, q, y, and three inputs of the memory. The RTL leaves the other one open.
    assert_eq!((result.checked_points, result.unproven_points), (6, 0));
    // An EQY that is installed next to Yosys, as in the OSS CAD Suite, may be mentioned after that.
    let detail = result.detail.split(" This version of EQY ").next();
    assert!(
        detail.is_some_and(|detail| detail.ends_with("compared: ram.")),
        "{result:?}"
    );

    const OTHER_VALUE: &str =
        "The netlist gives another value than the RTL for some values of the inputs and registers.";
    const NO_PIN: &str = "The netlist does not have this macro, or not this input of it.";
    for (old, new, reason, signals) in [
        (
            ".a(a)",
            ".a({a[0], a[1]})",
            OTHER_VALUE,
            &["u_ram.a[0]", "u_ram.a[1]"][..],
        ),
        (".a(a), ", "", OTHER_VALUE, &["u_ram.a[0]", "u_ram.a[1]"]),
        (
            "ram u_ram",
            "ram other",
            NO_PIN,
            &["u_ram.a[0]", "u_ram.a[1]", "u_ram.clk"],
        ),
        ("(.A(d[0])", "(.A(d[1])", OTHER_VALUE, &["idle"]),
        (".D(_2_)", ".D(_1_)", OTHER_VALUE, &["q"]),
    ] {
        let result = compare(old, new).await;
        assert!(!result.passed && result.checked_points == 6, "{result:?}");
        let found = result.mismatches.iter().filter(|m| m.reason == reason);
        let mut found: Vec<&str> = found.map(|m| m.signal.as_str()).collect();
        found.sort_unstable();
        assert_eq!(found, signals, "{new}: {result:?}");
    }

    // Liberty files have no parameters, so that the memory gets a module that is made from its LEF.
    let library = "tools/share/pdk/sky130A/libs.ref/memory/lib/memory.lib";
    workspace.write(
        "rtl/dut.v",
        &MEMORY.replace("ram u_ram", "ram #(.VERBOSE(0)) u_ram"),
    );
    workspace.write(&format!("{RESULTS}/1_2_yosys.v"), MEMORY_NETLIST);
    let pin = |(name, direction): (&str, &str)| {
        format!(" PIN {name}\n  DIRECTION {direction} ;\n END {name}\n")
    };
    let pins = ["a", "m", "d", "e"].iter().flat_map(|name| {
        let direction = if ["a", "m"].contains(name) {
            "INPUT"
        } else {
            "OUTPUT"
        };
        [0, 1].map(|bit| pin((&format!("{name}[{bit}]"), direction)))
    });
    let pins: String = pins.chain([pin(("clk", "INPUT"))]).collect();
    let lef = format!("MACRO ram\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n{pins}END ram\n");
    workspace.write("ip/ram.lef", &lef);
    for library in [json!(library), json!(null)] {
        let mut request = request.clone();
        let ram =
            json!({ "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "", "lib_path": library });
        request.project.macros = vec![serde_json::from_value(ram).unwrap()];
        let result = manager.run_formal_lec(request).await.unwrap();
        assert!(result.passed && result.checked_points == 6, "{result:?}");
    }
}
