//! Tests of what is kept of each run: its layout, and the fingerprint of its inputs.

use openhighway_core::{
    AnalogPexResult, AnalogVerifyResult, CoreError, DesignReport, LvsResult, MacroReference,
    MixedSignalCosimResult, ProjectManifest,
};
use serde_json::json;
use std::path::PathBuf;

use crate::tests::{Fixture, record};
use crate::*;

const LAYOUT: &str = ".openhighway-work/p/results/6_final.gds";

fn counter(fixture: &Fixture) -> ProjectManifest {
    let store = fixture.store(ProjectScope::Workspace);
    let created = store.create_from_template("counter_sky130_orfs", "", "");
    created.unwrap().project
}

fn read(fixture: &Fixture, path: &str) -> String {
    std::fs::read_to_string(fixture.root.join(path)).unwrap()
}

/// Whether both are the same file on the disk, not only equal ones.
#[cfg(unix)]
fn is_same_file(fixture: &Fixture, a: &str, b: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let inode = |path: &str| fixture.root.join(path).metadata().unwrap().ino();
    inode(a) == inode(b)
}

fn save_copy(fixture: &Fixture, run_id: &str) {
    let files = [(PathBuf::from(LAYOUT), "6_final.gds".to_string())];
    save_outputs(&fixture.root, run_id, &files).unwrap();
}

#[test]
fn runs_keep_their_own_layout() {
    let fixture = Fixture::new();
    let save = |run_id| save_layout_snapshot(&fixture.root, "p", run_id, LAYOUT).unwrap();
    fixture.put(LAYOUT, "first");
    fixture.put(&format!("{LAYOUT}.markers.json"), "[1]");
    save_copy(&fixture, "run-1");
    let first = save("run-1");
    assert_eq!(first, ".openhighway-work/p/runs/run-1/6_final.gds");
    assert_eq!(read(&fixture, &format!("{first}.markers.json")), "[1]");
    #[cfg(unix)]
    {
        // It takes no space, but is not tied to the file that the next run writes to.
        assert!(is_same_file(&fixture, &first, "outputs/run-1/6_final.gds"));
        assert!(!is_same_file(&fixture, &first, LAYOUT));
    }

    // Written in place, as `cp` in the makefile of ORFS does.
    fixture.put(LAYOUT, "second");
    save_copy(&fixture, "run-2");
    let second = save("run-2");
    assert_eq!(read(&fixture, &first), "first");
    assert_eq!(read(&fixture, &second), "second");

    // The copies in the outputs belong to the user, who may delete them.
    std::fs::remove_dir_all(fixture.root.join("outputs")).unwrap();
    assert_eq!(read(&fixture, &first), "first");
}

#[test]
fn layouts_are_copied_if_they_cannot_be_linked() {
    let fixture = Fixture::new();
    fixture.put(LAYOUT, "layout");
    // There is no copy, or it is another file.
    for (run_id, copy) in [("run-1", None), ("run-2", Some("incomplete"))] {
        if let Some(copy) = copy {
            fixture.put(&format!("outputs/{run_id}/6_final.gds"), copy);
        }
        let saved = save_layout_snapshot(&fixture.root, "p", run_id, LAYOUT).unwrap();
        fixture.put(LAYOUT, "layout");
        assert_eq!(read(&fixture, &saved), "layout");
        #[cfg(unix)]
        assert!(!is_same_file(&fixture, &saved, LAYOUT));
    }

    let missing = save_layout_snapshot(&fixture.root, "p", "run-3", "missing.gds");
    assert!(missing.is_err());
    let work = fixture.root.join(".openhighway-work/p/runs");
    assert!(!work.join("run-3").exists());
    for run_id in ["", "..", "../../x", "a/b"] {
        assert!(save_layout_snapshot(&fixture.root, "p", run_id, LAYOUT).is_err());
    }
}

#[test]
fn sizes_of_cells_stay_with_a_def() {
    let fixture = Fixture::new();
    let layout = ".openhighway-work/p/results/3_place.def";
    fixture.put(layout, "DESIGN top ;");
    fixture.put(&format!("{layout}.cells"), "MACRO inv");
    let saved = save_layout_snapshot(&fixture.root, "p", "run-1", layout).unwrap();
    assert_eq!(read(&fixture, &saved), "DESIGN top ;");
    assert_eq!(read(&fixture, &format!("{saved}.cells")), "MACRO inv");
}

#[test]
fn cleaning_keeps_layouts_with_the_history() {
    let fixture = Fixture::new();
    let clean = |keep| clean_work_dir(&fixture.root, "p", keep).unwrap();
    fixture.put(LAYOUT, "layout");
    let saved = save_layout_snapshot(&fixture.root, "p", "run-1", LAYOUT).unwrap();
    let librelane = ".openhighway-work/p/runs/openhighway/final/gds/top.gds";
    fixture.put(librelane, "12345");

    assert_eq!(clean(true).removed_bytes, 6 + 5);
    assert_eq!(read(&fixture, &saved), "layout");
    let runs = fixture.root.join(".openhighway-work/p/runs");
    assert!(!runs.join("openhighway").exists());

    assert_eq!(clean(false).removed_bytes, 6);
    assert!(!runs.exists());

    // Nothing is left of the directory without any layouts.
    fixture.put(librelane, "12345");
    clean(true);
    assert!(!runs.exists());
}

fn report(stage: &str) -> DesignReport {
    DesignReport {
        project_id: "p".into(),
        stage: Some(stage.into()),
        ..DesignReport::default()
    }
}

#[test]
fn runs_keep_their_own_report() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let load = |project: &str, run_id: &str| load_report_snapshot(root, project, run_id);
    assert!(load("p", "run-1").unwrap().is_none());
    let path = save_report_snapshot(root, "p", "run-1", &report("synth")).unwrap();
    assert_eq!(path, ".openhighway-work/p/runs/run-1/report.json");
    save_report_snapshot(root, "p", "run-2", &report("finish")).unwrap();
    let stage = |run_id: &str| load("p", run_id).unwrap().unwrap().stage.unwrap();
    assert_eq!(
        (stage("run-1"), stage("run-2")),
        ("synth".into(), "finish".into())
    );
    // Those of other projects are none of its own.
    assert!(load("p2", "run-1").unwrap().is_none());
    for run_id in ["", "..", "../run-1", "a/b"] {
        assert!(save_report_snapshot(root, "p", run_id, &report("synth")).is_err());
        assert!(
            matches!(load("p", run_id), Err(CoreError::Config(_))),
            "{run_id}"
        );
    }
    fixture.put(&path, "{");
    assert!(load("p", "run-1").unwrap_err().to_string().contains(&path));

    // They stay with the history, and go with it.
    fixture.put(".openhighway-work/p/runs/openhighway/x", "x");
    clean_work_dir(root, "p", true).unwrap();
    assert_eq!(stage("run-2"), "finish");
    clean_work_dir(root, "p", false).unwrap();
    assert!(load("p", "run-2").unwrap().is_none());
}

#[test]
fn the_latest_checks_are_kept_until_the_history_goes() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    assert!(load_analog_verify(root, "p").unwrap().is_none());
    assert!(load_cosim_result(root, "p").unwrap().is_none());
    let dir = ".openhighway-work/p";
    let report = format!("{dir}/analog-verify/drc.rpt");
    fixture.put(&report, "x");
    let raw = format!("{dir}/cosim/cosim.raw");
    fixture.put(&raw, "x");
    let mut verified: AnalogVerifyResult = serde_json::from_value(json!({
        "supported": true, "pdk_mapped": "sky130A", "cell_name": "amp", "layout_path": "amp.gds",
        "drc": {
            "passed": false, "violation_count": 1, "rules": [], "report_path": report,
            "duration_ms": 1, "detail": "",
        },
        "lvs": null, "passed": false, "duration_ms": 1, "detail": "1 violation",
    }))
    .unwrap();
    save_analog_verify(root, "p", &verified).unwrap();
    let simulated: MixedSignalCosimResult = serde_json::from_value(json!({
        "succeeded": true, "engine": "ngspice_d_cosim", "duration_ms": 1, "waveform_path": raw,
        "bridge_spice_path": null, "error": null, "warnings": ["The port 'q' drives nothing"],
    }))
    .unwrap();
    save_cosim_result(root, "p", &simulated).unwrap();
    let verify = |id: &str| json!(load_analog_verify(root, id).unwrap());
    let cosim = |id: &str| json!(load_cosim_result(root, id).unwrap());
    assert_eq!(verify("p"), json!(verified));
    assert_eq!(cosim("p"), json!(simulated));
    assert_eq!((verify("p2"), cosim("p2")), (json!(null), json!(null)));
    // Only the latest one stays.
    verified.detail = "again".into();
    save_analog_verify(root, "p", &verified).unwrap();
    assert_eq!(verify("p")["detail"], "again");

    // The files that they are about may be gone.
    clean_work_dir(root, "p", true).unwrap();
    assert_eq!(verify("p")["drc"]["violation_count"], 1);
    assert_eq!(verify("p")["drc"]["report_path"], json!(null));
    assert_eq!(cosim("p")["succeeded"], true);
    assert_eq!(cosim("p")["waveform_path"], json!(null));
    fixture.put(&format!("{dir}/cosim_result.json"), "{");
    assert_eq!(cosim("p"), json!(null));
    clean_work_dir(root, "p", false).unwrap();
    assert_eq!(verify("p"), json!(null));
    assert!(!root.join(dir).exists());
}

#[test]
fn the_latest_extraction_and_lvs_go_with_a_clean_build() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let dir = ".openhighway-work/p";
    let netlist = format!("{dir}/pex/amp_pex_rc.spice");
    let report = format!("{dir}/lvs/top_lvs.rpt");
    let extracted: AnalogPexResult = serde_json::from_value(json!({
        "supported": true, "pdk_mapped": "sky130A", "cell_name": "amp",
        "pex_netlist_path": netlist, "mode": "rc", "parasitic_caps": 3, "parasitic_resistors": 2,
        "port_order_matched": true, "schematic_ports": ["in"], "extracted_ports": ["in"],
        "warnings": [], "duration_ms": 1, "sources_fingerprint": "f1",
    }))
    .unwrap();
    let compared: LvsResult = serde_json::from_value(json!({
        "supported": true, "pdk_mapped": "sky130A", "passed": false, "error_count": 1,
        "mismatches": [{ "kind": "net", "summary": "a: 2 != 3" }], "matched_nets": null,
        "matched_devices": null, "report_path": report, "duration_ms": 1, "detail": "1 error",
        "run_id": "run-1", "sources_fingerprint": "f2",
    }))
    .unwrap();
    let pex = |id: &str| json!(load_analog_pex(root, id).unwrap());
    let lvs = |id: &str| json!(load_lvs_result(root, id).unwrap());
    assert_eq!((pex("p"), lvs("p")), (json!(null), json!(null)));
    let save = || {
        fixture.put(&netlist, "x");
        fixture.put(&report, "x");
        save_analog_pex(root, "p", &extracted).unwrap();
        save_lvs_result(root, "p", &compared).unwrap();
    };
    save();
    assert!(root.join(dir).join("analog_pex.json").is_file());
    assert!(root.join(dir).join("lvs_result.json").is_file());
    assert_eq!((pex("p"), lvs("p")), (json!(extracted), json!(compared)));
    assert_eq!((pex("p2"), lvs("p2")), (json!(null), json!(null)));

    // The files that they are about may be gone.
    std::fs::remove_file(root.join(&netlist)).unwrap();
    std::fs::remove_file(root.join(&report)).unwrap();
    assert_eq!(pex("p")["pex_netlist_path"], "");
    assert_eq!(pex("p")["sources_fingerprint"], "f1");
    assert_eq!(lvs("p")["report_path"], json!(null));
    assert_eq!(lvs("p")["mismatches"][0]["kind"], "net");
    assert_eq!(lvs("p")["run_id"], "run-1");
    assert_eq!(lvs("p")["sources_fingerprint"], "f2");

    // Whether the history of the runs is kept makes no difference.
    for keep_history in [true, false] {
        save();
        clean_work_dir(root, "p", keep_history).unwrap();
        assert_eq!((pex("p"), lvs("p")), (json!(null), json!(null)));
    }
}

#[test]
fn layouts_go_with_the_runs_that_leave_the_history() {
    let fixture = Fixture::new();
    let project = counter(&fixture);
    fixture.put(LAYOUT, "layout");
    let add = |index: u32| {
        let run_id = format!("run-{index}");
        let layout = save_layout_snapshot(&fixture.root, &project.id, &run_id, LAYOUT);
        let kept = save_report_snapshot(&fixture.root, &project.id, &run_id, &report("route"));
        let mut run = record(&project, &run_id);
        run.report_snapshot_path = Some(kept.unwrap());
        // Some have only one of both.
        run.layout_snapshot_path = (index != 1).then_some(layout.unwrap());
        append_run(&fixture.root, &run).unwrap();
    };
    (0..202).for_each(add);
    let runs = load_runs(&fixture.root, &project.id).unwrap();
    assert_eq!(
        (runs.len(), runs[0].run_id.as_str()),
        (200, "run-2"),
        "the oldest runs are dropped"
    );
    let dir = fixture.root.join(work_dir(&project.id)).join("runs");
    assert!(!dir.join("run-0").exists() && !dir.join("run-1").exists());
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 200);
}

#[test]
fn fingerprints_change_with_the_inputs_of_a_run() {
    let fixture = Fixture::new();
    let mut project = counter(&fixture);
    let source = project.source_files[0].clone();
    fixture.put("constraints/own.sdc", "create_clock clk");
    fixture.put("macros/ram.gds", "ram");
    let sdc = json!("constraints/own.sdc");
    project.config.insert("custom_sdc_file".into(), sdc);
    project.macros.push(MacroReference {
        name: "ram".into(),
        lef_path: "macros/ram.lef".into(),
        gds_path: "macros/ram.gds".into(),
        lib_path: None,
        origin_um: None,
        orientation: None,
        power: None,
        kind: None,
    });
    let of = |project: &ProjectManifest| sources_fingerprint(&fixture.root, project).unwrap();
    let original = of(&project);
    assert_eq!(original.len(), 64);
    assert!(original.bytes().all(|b| b.is_ascii_hexdigit()));

    // None of these makes a difference to the results.
    let mut same = project.clone();
    same.id = "other".into();
    same.name = "Other".into();
    same.updated_at = chrono::Utc::now();
    same.sim_files.push("sim/tb.v".into());
    assert_eq!(of(&same), original);

    type Change = fn(&mut ProjectManifest);
    let changes: [Change; 7] = [
        |p| p.top_module.push('x'),
        |p| p.pdk = "gf180mcuD".into(),
        |p| p.backend_id = "librelane".into(),
        |p| drop(p.config.insert("core_utilization".into(), json!(31))),
        |p| p.macros[0].origin_um = Some((1.0, 2.0)),
        |p| p.source_files.push("sources/rtl/missing.v".into()),
        |p| p.source_files.clear(),
    ];
    let mut seen = vec![original.clone()];
    for change in changes {
        let mut changed = project.clone();
        change(&mut changed);
        seen.push(of(&changed));
    }
    // Neither are the files themselves.
    for file in [source.as_str(), "constraints/own.sdc", "macros/ram.gds"] {
        let content = read(&fixture, file);
        fixture.put(file, &format!("{content} "));
        seen.push(of(&project));
        fixture.put(file, &content);
        assert_eq!(of(&project), original, "{file}");
    }
    std::fs::remove_file(fixture.root.join(&source)).unwrap();
    seen.push(of(&project));
    let count = seen.len();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), count);
}

#[test]
fn fingerprints_do_not_depend_on_the_order_of_keys() {
    let fixture = Fixture::new();
    let mut project = counter(&fixture);
    let mut fingerprint = |value: &str| {
        let value = serde_json::from_str(value).unwrap();
        project.config.insert("extra".into(), value);
        sources_fingerprint(&fixture.root, &project).unwrap()
    };
    let one = fingerprint(r#"{"a": 1, "b": {"c": 2, "d": 3}}"#);
    assert_eq!(fingerprint(r#"{"b": {"d": 3, "c": 2}, "a": 1}"#), one);
    assert_ne!(fingerprint(r#"{"b": {"d": 2, "c": 3}, "a": 1}"#), one);
}

#[test]
fn numbers_of_the_ui_are_those_of_project_files() {
    let fixture = Fixture::new();
    let mut project = counter(&fixture);
    let mut fingerprint = |value: serde_json::Value| {
        project.config.insert("clock_period_ns".into(), value);
        sources_fingerprint(&fixture.root, &project).unwrap()
    };
    let ten = fingerprint(json!(10.0));
    assert_eq!(fingerprint(json!(10)), ten);
    for other in [json!(10.5), json!(-10), json!("10"), json!(true)] {
        assert_ne!(fingerprint(other), ten);
    }
}

#[test]
fn fingerprints_cover_included_files_that_are_not_listed() {
    let fixture = Fixture::new();
    let mut project = counter(&fixture);
    fixture.put(
        "rtl/top.sv",
        "`include \"near.svh\"\n  `include \"bus/deep.vh\" `include \"../inc/up.vh\"\ninitial $readmemh(\"rom.hex\", rom);",
    );
    fixture.put("inc/listed.vh", "");
    fixture.put(
        "rtl/near.svh",
        "`include \"next.vh\"\n`include \"near.svh\"",
    );
    fixture.put("rtl/next.vh", "");
    fixture.put("inc/bus/deep.vh", "");
    fixture.put("inc/up.vh", "");
    fixture.put("rom.hex", "00");
    fixture.put(
        "ana/amp.spice",
        "* amp\n.INCLUDE 'my devices.sp'\n.lib ../models.lib tt\n",
    );
    fixture.put("ana/my devices.sp", "");
    fixture.put("models.lib", "");
    fixture.put("rtl/unrelated.vh", "");
    let sources = ["rtl/top.sv", "inc/listed.vh", "ana/amp.spice"];
    project.source_files = sources.map(String::from).into();
    let mut simulated = project.clone();
    simulated.backend_id = "spice".into();
    let of = |project: &ProjectManifest| sources_fingerprint(&fixture.root, project).unwrap();
    let now = || of(&project);
    let before = now();
    for (project, file) in [
        (&project, "rtl/near.svh"),
        (&project, "rtl/next.vh"),
        (&project, "inc/bus/deep.vh"),
        (&project, "inc/up.vh"),
        (&project, "rom.hex"),
        (&simulated, "ana/my devices.sp"),
        (&simulated, "models.lib"),
    ] {
        let (before, content) = (of(project), read(&fixture, file));
        fixture.put(file, &format!("{content}\n"));
        assert_ne!(of(project), before, "{file}");
        fixture.put(file, &content);
        assert_eq!(of(project), before, "{file}");
    }
    fixture.put("rtl/unrelated.vh", "`define X");
    assert_eq!(now(), before);

    // Nothing outside of the workspace is read by its relative path.
    fixture.put("rtl/top.sv", "`include \"../../outside/secret.txt\"");
    let outside = now();
    fixture.put("../outside/secret.txt", "changed");
    assert_eq!(now(), outside);
}

#[cfg(unix)]
#[test]
fn local_tools_read_sources_outside_of_the_workspace() {
    use openhighway_core::ExecutionTargetConfig;
    let fixture = Fixture::new();
    let mut project = counter(&fixture);
    let source = fixture.root.parent().unwrap().join("outside/ip.v");
    fixture.put("../outside/ip.v", "`include \"ip.vh\"");
    fixture.put("../outside/ip.vh", "");
    project.source_files = vec![source.display().to_string()];
    let changes = |target: ExecutionTargetConfig| {
        let mut project = project.clone();
        project.target = target;
        let now = || sources_fingerprint(&fixture.root, &project).unwrap();
        ["../outside/ip.v", "../outside/ip.vh"].map(|file| {
            let (before, content) = (now(), read(&fixture, file));
            fixture.put(file, &format!("{content}\n"));
            let is_changed = now() != before;
            fixture.put(file, &content);
            is_changed
        })
    };
    let local = ExecutionTargetConfig::Local { tool_root: None };
    assert_eq!(changes(local), [true, true]);
    // The path is another file there.
    let docker = ExecutionTargetConfig::Docker {
        image: "image".into(),
        mounts: vec![],
    };
    assert_eq!(changes(docker), [false, false]);
}

#[test]
fn an_lvs_of_an_earlier_version_is_of_no_known_run() {
    let fixture = Fixture::new();
    let saved = json!({
        "supported": true, "pdk_mapped": "sky130A", "passed": true, "error_count": 0,
        "mismatches": [], "matched_nets": 7, "matched_devices": 5, "report_path": null,
        "duration_ms": 1, "detail": "Circuits match uniquely.",
    });
    let path = ".openhighway-work/p/lvs_result.json";
    fixture.put(path, &saved.to_string());
    let loaded = load_lvs_result(&fixture.root, "p").unwrap().unwrap();
    assert!(loaded.passed && loaded.run_id.is_none() && loaded.sources_fingerprint.is_none());
    // It is passed on without the keys, so that the UI can tell as well.
    assert_eq!(json!(loaded), saved);
}
