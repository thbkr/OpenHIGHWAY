//! Runs the program as a user or a script does.

use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// A project directory with a project file.
struct Project(PathBuf);

impl Project {
    fn new(name: &str, target: serde_json::Value) -> Self {
        let name = format!("openhighway-cli-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("rtl")).unwrap();
        let project = Self(dir);
        project.write("rtl/top.v", "module top (input clk); endmodule\n");
        let manifest = json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
            "top_module": "top", "source_files": ["rtl/top.v", "rtl/alu.v"], "target": target,
            "config": { "clock_port": "clk" }, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        project.write("p.ohw", &manifest.to_string());
        project
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.0.join(path), text).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_openhighway"));
        command
            .args(args)
            .current_dir(&self.0)
            .env_remove("OPENHIGHWAY_WORKSPACE");
        command
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn errors(output: &Output) -> String {
    text(&output.stderr)
}

#[test]
fn runs_without_their_sources_are_not_started() {
    let project = Project::new("sources", json!({ "kind": "local" }));
    let output = project.command(&["run", "p.ohw"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    // Nothing was started.
    assert_eq!(text(&output.stdout), "");
    assert!(!project.0.join(".openhighway-work").exists());
    let errors = errors(&output);
    assert!(
        errors.starts_with("error: the run was not started"),
        "{errors}"
    );
    let missing = "  Source file is missing: 'rtl/alu.v' does not exist in the workspace.\n";
    assert!(errors.contains(missing), "{errors}");
    assert!(!errors.contains("rtl/top.v"), "{errors}");
    assert!(errors.contains("--workspace"), "{errors}");
}

#[test]
fn runs_without_their_constraints_are_not_started() {
    let project = Project::new("constraints", json!({ "kind": "local" }));
    project.write("rtl/alu.v", "module alu; endmodule\n");
    let manifest = std::fs::read_to_string(project.0.join("p.ohw")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    manifest["config"]["custom_sdc_file"] = json!("top.sdc");
    project.write("p.ohw", &manifest.to_string());
    let output = project.command(&["run", "p.ohw"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert!(!project.0.join(".openhighway-work").exists());
    let missing =
        "Constraint file is missing: 'top.sdc' (custom_sdc_file) does not exist in the workspace.";
    let errors = errors(&output);
    let start = "error: the run was not started, because it cannot use its constraints:\n";
    assert!(
        errors.starts_with(&format!("{start}  {missing}\n")),
        "{errors}"
    );
    // The complete check says the same.
    let output = project.command(&["check", "p.ohw"]).output().unwrap();
    let shown = text(&output.stdout);
    assert!(shown.contains(&format!("error: {missing}\n")), "{shown}");
}

/// Root may read everything, so there is nothing to find then.
#[cfg(unix)]
#[test]
fn files_without_permission_are_told_in_the_same_way() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new("permission", json!({ "kind": "local" }));
    project.write("rtl/alu.v", "module alu; endmodule\n");
    let source = project.0.join("rtl/top.v");
    let closed = std::fs::Permissions::from_mode(0);
    std::fs::set_permissions(&source, closed).unwrap();
    if std::fs::File::open(&source).is_ok() {
        return;
    }
    let problem = "Source file cannot be read: There is no permission to read 'rtl/top.v'.";
    for command in ["check", "run", "cdc", "sdc"] {
        let output = project.command(&[command, "p.ohw"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{command}");
        let shown = text(&output.stdout) + &errors(&output);
        assert!(shown.contains(problem), "{command}: {shown}");
        for misleading in ["is not in the sources", "The sources have no module"] {
            assert!(!shown.contains(misleading), "{command}: {shown}");
        }
    }
}

#[test]
fn crossings_of_incomplete_designs_do_not_pass() {
    let project = Project::new("incomplete", json!({ "kind": "local" }));
    let cdc = || project.command(&["cdc", "p.ohw"]).output().unwrap();
    let output = cdc();
    assert_eq!(output.status.code(), Some(1));
    let missing = "Source file is missing: 'rtl/alu.v' does not exist in the workspace.";
    let errors = errors(&output);
    assert!(errors.contains(missing), "{errors}");

    let top = "module top (input clk); alu u_alu (.clk(clk)); endmodule\n";
    project.write("rtl/top.v", top);
    project.write("rtl/alu.v", "module other; endmodule\n");
    let output = cdc();
    assert_eq!(output.status.code(), Some(1));
    let shown = text(&output.stdout);
    let warning = "These modules are not in the sources, so crossings in them are not found: alu\n";
    assert!(
        shown.contains(warning) && shown.ends_with("\nFailed\n"),
        "{shown}"
    );
    assert!(shown.contains("Incomplete: not all of the design was seen, so it cannot pass\n"));
    assert!(shown.contains("\nAdvisory pre-check of the RTL structure"));

    // The same for registers that are in macros.
    project.write(
        "rtl/alu.v",
        "module alu (input clk); `FF(q, d, '0, clk, rst_n) endmodule\n",
    );
    let output = cdc();
    assert_eq!(output.status.code(), Some(1));
    let shown = text(&output.stdout);
    let warning =
        "These macros are not expanded, so registers and crossings in them are not found: FF\n";
    assert!(shown.contains(warning), "{shown}");

    project.write("rtl/alu.v", "module alu (input clk); endmodule\n");
    let output = cdc();
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).ends_with("\nPassed\n"));
}

#[test]
fn constraints_are_not_checked_without_the_sources() {
    let project = Project::new("no-ports", json!({ "kind": "local" }));
    let sdc = |options: &[&str]| {
        let arguments = [&["sdc", "p.ohw"], options].concat();
        project.command(&arguments).output().unwrap()
    };
    let output = sdc(&[]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    let missing = "Source file is missing: 'rtl/alu.v' does not exist in the workspace.";
    let shown = errors(&output);
    assert!(shown.contains(missing), "{shown}");
    assert!(!shown.contains("have no module"), "{shown}");

    project.write("rtl/alu.v", "module alu (input clk); endmodule\n");
    let output = sdc(&[]);
    assert!(!errors(&output).contains("missing"));
    assert!(!text(&output.stdout).is_empty());
}

/// The arguments of a command. Some need more than a project: a testbench, or a circuit and an end.
fn check_of<'a>(command: &'a str, file: &'a str, options: &[&'a str]) -> Vec<&'a str> {
    let needed: &[&str] = match command {
        "sim" => &["rtl/tb.v"],
        "cosim" => &["rtl/tb.spice", "--stop", "50"],
        "sweep" => &["--axis", "clock_period_ns=5,6"],
        "analog verify" | "analog pex" | "analog package" => &["amp.gds"],
        "digital power" => &["--activity", "w.vcd"],
        "inspect" => &["1", "2"],
        "layout3d" => &["--out", "view.png"],
        "diff" => &["run-1", "run-2"],
        _ => &[],
    };
    let command: Vec<&str> = command.split(' ').collect();
    [&command[..], &[file], needed, options].concat()
}

/// All commands with `--json`. The first argument of each one is a file.
const JSON_COMMANDS: [&str; 28] = [
    "run",
    "sweep",
    "sim",
    "lint",
    "lvs",
    "lec",
    "regress",
    "tapeout",
    "trr",
    "cdc",
    "sdc",
    "overlays",
    "cosim",
    "padring",
    "autotune",
    "slurm",
    "check",
    "analog verify",
    "analog pex",
    "analog package",
    "digital package",
    "digital power",
    "inspect",
    "layout3d",
    "via-pillars",
    "waves",
    "path-schematic",
    "diff",
];

/// What a command prints, which has to be JSON as a whole, and nothing else.
fn json_of(output: &Output) -> serde_json::Value {
    assert_eq!(errors(output), "");
    serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", text(&output.stdout)))
}

#[test]
fn audits_that_are_not_possible_answer_in_json() {
    let project = Project::new("json-errors", json!({ "kind": "local" }));
    let run = |command: &str, file: &str| {
        let arguments = check_of(command, file, &["--json"]);
        project.command(&arguments).output().unwrap()
    };
    let error = |command: &str, file: &str| {
        let output = run(command, file);
        assert_eq!(output.status.code(), Some(1), "{command}");
        let answer = json_of(&output);
        assert_eq!(answer.as_object().unwrap().len(), 1, "{answer}");
        // Whoever reads the events of a run takes every line for one.
        assert_eq!(text(&output.stdout).lines().count(), 1, "{command}");
        answer["error"].as_str().unwrap().to_string()
    };
    for command in ["cdc", "sdc"] {
        let missing = error(command, "p.ohw");
        let expected = "Source file is missing: 'rtl/alu.v' does not exist in the workspace.";
        assert!(missing.ends_with(expected), "{command}: {missing}");
    }
    assert!(error("lint", "p.ohw").contains("rtl/alu.v"));
    assert!(error("sim", "p.ohw").contains("rtl/tb.v"));
    assert!(error("cosim", "p.ohw").contains("rtl/alu.v"));
    assert!(error("run", "p.ohw").starts_with("the run was not started"));
    project.write("broken.ohw", "{");
    for command in JSON_COMMANDS {
        // Quotes in a text, and a project that cannot be read.
        assert!(!error(command, "gone \"1\".ohw").is_empty());
        assert!(!error(command, "broken.ohw").is_empty());
    }

    project.write("rtl/alu.v", "module alu (input clk); endmodule\n");
    let audit = run("cdc", "p.ohw");
    assert_eq!(audit.status.code(), Some(0));
    assert_eq!(json_of(&audit)["passed"], true);
    assert!(json_of(&run("sdc", "p.ohw"))["summary"].is_string());
}

#[test]
fn signoff_without_results_answers_in_json() {
    let project = Project::new("no-results", json!({ "kind": "local" }));
    project.write("rtl/alu.v", "module alu (input clk); endmodule\n");
    for (command, expected) in [
        ("lec", "there is no synthesized netlist of 'top' yet"),
        (
            "tapeout",
            "there is no final GDSII or OASIS layout of 'top' yet",
        ),
        ("lvs", "final layout (6_final.gds) of 'top'"),
        ("regress", "project 'p' has no testbenches"),
        ("padring", "the project has no padring"),
        ("digital package", "there is no finished layout"),
    ] {
        let arguments = check_of(command, "p.ohw", &["--json"]);
        let output = project.command(&arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{command}");
        let answer = json_of(&output);
        let error = answer["error"].as_str().unwrap();
        assert!(error.contains(expected), "{command}: {error}");
        // Without the option, people read the same.
        let output = project.command(&check_of(command, "p.ohw", &[])).output();
        let output = output.unwrap();
        assert_eq!(output.status.code(), Some(1), "{command}");
        assert_eq!(text(&output.stdout), "", "{command}");
        assert_eq!(errors(&output), format!("error: {error}\n"), "{command}");
    }
}

/// Writes two runs with their history and the report of the last one.
fn with_runs(name: &str) -> Project {
    let project = Project::new(name, json!({ "kind": "local" }));
    let run = |id: &str, hour: u32, wns: f64, period: f64| {
        json!({
            "run_id": id, "label": format!("Run {id}"), "project_id": "p", "backend_id": "orfs",
            "pdk": "sky130hd", "started_at": format!("2026-01-01T0{hour}:00:00Z"),
            "finished_at": null, "duration_secs": null, "succeeded": true,
            "metrics": {
                "digital": {
                    "die_area_um2": 1000.0, "core_area_um2": null, "utilization_pct": null,
                    "instance_count": null, "total_wirelength_um": null, "wns_ns": wns,
                    "tns_ns": null, "hold_wns_ns": null, "fmax_mhz": null, "total_power_mw": null,
                    "drc_violations": null, "lvs_errors": null, "antenna_violations": null,
                },
                "analog_corners": [], "extra": {},
            },
            "config_snapshot": { "clock_period_ns": period }, "sources_fingerprint": id,
            "floorplan_snapshot": { "macro_placements": [], "io_pin_groups": [] },
        })
    };
    let runs = json!([run("run-1", 1, -0.1, 5.0), run("run-2", 2, -0.3, 4.0)]);
    let reports = ".openhighway-work/p/reports/sky130hd/top/base";
    std::fs::create_dir_all(project.0.join(reports)).unwrap();
    project.write(".openhighway-work/p/runs.json", &runs.to_string());
    let timing = include_str!("../../../crates/openhighway-reports/src/fixtures/orfs_timing.rpt");
    project.write(&format!("{reports}/6_openhighway_timing.rpt"), timing);
    project
}

#[test]
fn critical_paths_are_shown_cell_by_cell() {
    let project = with_runs("path-schematic");
    let run = |options: &[&str]| {
        let arguments = [&["path-schematic", "p.ohw"], options].concat();
        project.command(&arguments).output().unwrap()
    };
    let output = run(&["--json"]);
    assert_eq!(output.status.code(), Some(0));
    let answer = json_of(&output);
    let paths = answer["paths"].as_array().unwrap();
    let ids: Vec<_> = paths
        .iter()
        .map(|path| path["path_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["setup-1", "setup-2", "setup-3", "hold-1", "hold-2"]);
    assert_eq!(paths[0]["nodes"][0]["symbol"], "dff");
    let output = run(&["--json", "--max-paths", "1", "--run-id", "run-2"]);
    let answer = json_of(&output);
    assert_eq!(
        (&answer["run_id"], answer["paths"].as_array().unwrap().len()),
        (&json!("run-2"), 1)
    );

    let output = run(&[]);
    let shown = text(&output.stdout);
    assert!(shown.starts_with("setup-1: slack "), "{shown}");
    assert!(shown.contains("Arrival  Share  Name"), "{shown}");

    let output = run(&["--json", "--run-id", "run-3"]);
    assert_eq!(output.status.code(), Some(1));
    let error = "not found: run 'run-3'. The last runs are run-2 (Run run-2), run-1 (Run run-1)";
    assert_eq!(json_of(&output), json!({ "error": error }));
    let output = run(&["--run-id", "run-3"]);
    assert_eq!(
        (output.status.code(), errors(&output)),
        (Some(1), format!("error: {error}\n"))
    );
}

#[test]
fn two_runs_are_compared() {
    let project = with_runs("diff");
    let run = |arguments: &[&str]| {
        let arguments = [&["diff", "p.ohw"], arguments].concat();
        project.command(&arguments).output().unwrap()
    };
    let output = run(&["run-1", "run-2", "--json"]);
    assert_eq!(output.status.code(), Some(0));
    let answer = json_of(&output);
    assert_eq!(
        (&answer["base_run_id"], &answer["compare_label"]),
        (&json!("run-1"), &json!("Run run-2"))
    );
    assert_eq!(answer["digital_metrics"][0]["key"], "wns_ns");
    assert_eq!(answer["digital_metrics"][0]["delta"], -0.2);
    assert_eq!(answer["digital_metrics"][0]["verdict"], "regressed");
    let period = json!({
        "section": "config", "key": "clock_period_ns", "base_value": "5", "compare_value": "4",
    });
    assert_eq!(answer["config_diffs"], json!([period]));
    assert!(
        answer["warnings"][0]
            .as_str()
            .unwrap()
            .contains("the base run"),
        "{answer}"
    );

    let output = run(&["run-1", "run-2"]);
    assert_eq!(
        (output.status.code(), errors(&output)),
        (Some(0), String::new())
    );
    let shown = text(&output.stdout);
    for expected in [
        "Run run-1 (run-1)",
        "Setup WNS",
        "regressed",
        "clock_period_ns: 5 -> 4",
        "Note: ",
    ] {
        assert!(shown.contains(expected), "{expected}: {shown}");
    }

    let output = run(&["run-1", "nope", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let error = "not found: run 'nope'. The last runs are run-2 (Run run-2), run-1 (Run run-1)";
    assert_eq!(json_of(&output), json!({ "error": error }));
}

#[test]
fn checks_answer_in_json() {
    let project = Project::new("check-json", json!({ "kind": "local" }));
    let output = project.command(&["check", "p.ohw", "--json"]).output();
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(1));
    let answer = json_of(&output);
    assert_eq!(answer["ready"], false);
    let issues = answer["issues"].as_array().unwrap();
    let missing = issues.iter().find(|i| i["code"] == "missing_source");
    let missing = missing.unwrap_or_else(|| panic!("{answer}"));
    assert_eq!(missing["severity"], "error");
    let detail = "'rtl/alu.v' does not exist in the workspace.";
    assert_eq!(missing["detail"], detail);
}

#[test]
fn filelists_fail_all_checks() {
    let project = Project::new("filelist", json!({ "kind": "local" }));
    let manifest = std::fs::read_to_string(project.0.join("p.ohw")).unwrap();
    project.write("p.ohw", &manifest.replace("rtl/alu.v", "rtl/design.f"));
    project.write("rtl/tb.v", "module tb; top u_top (); endmodule\n");
    let missing = "Source file is missing: 'rtl/design.f' does not exist in the workspace.";
    // Checks and everything that would read the list as code.
    let all = [
        "check", "run", "cdc", "sdc", "lint", "sim", "cosim", "lec", "sweep", "autotune",
    ];
    for command in all {
        let arguments = check_of(command, "p.ohw", &[]);
        let output = project.command(&arguments).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{command}");
        let shown = text(&output.stdout) + &errors(&output);
        assert!(shown.contains(missing), "{command}: {shown}");
    }

    // One that exists is no RTL either, whatever it lists.
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead";
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/unused.v', which does not exist in the workspace.";
    for (content, has_missing) in [("top.v\n", false), ("top.v\nunused.v\n", true)] {
        project.write("rtl/design.f", content);
        for command in all {
            let arguments = check_of(command, "p.ohw", &[]);
            let output = project.command(&arguments).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{command}");
            let shown = text(&output.stdout) + &errors(&output);
            assert!(shown.contains(list), "{command}: {shown}");
            assert_eq!(shown.contains(missing), has_missing, "{command}: {shown}");
            assert!(!shown.contains("Ready to run"), "{command}: {shown}");
            let is_run = shown.starts_with("error: the run was not started");
            assert_eq!(is_run, command == "run", "{command}: {shown}");
        }
        let mut answers = Vec::new();
        // The other two have more to say.
        let same = all.into_iter().filter(|c| !["check", "run"].contains(c));
        for command in same {
            let arguments = check_of(command, "p.ohw", &["--json"]);
            let output = project.command(&arguments).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{command}");
            let answer = json_of(&output);
            let error = answer["error"].as_str().unwrap();
            assert!(error.contains(list), "{command}: {error}");
            assert_eq!(error.contains(missing), has_missing, "{command}: {error}");
            answers.push(answer);
        }
        assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
        // The same if the list is given to the linter or to a simulation instead.
        project.write("no-list.ohw", &manifest.replace(", \"rtl/alu.v\"", ""));
        let lint = vec!["lint", "no-list.ohw", "rtl/design.f", "--json"];
        let options = ["--source", "rtl/design.f", "--json"];
        let sim = check_of("sim", "no-list.ohw", &options);
        let cosim = check_of("cosim", "no-list.ohw", &options);
        for arguments in [lint, sim, cosim] {
            let output = project.command(&arguments).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{arguments:?}");
            assert_eq!(json_of(&output), answers[0], "{arguments:?}");
        }
    }
}

/// With stand-ins for Icarus Verilog.
#[cfg(unix)]
#[test]
fn simulations_answer_in_json() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::new("sim-json", json!({ "kind": "local" }));
    let manifest = std::fs::read_to_string(project.0.join("p.ohw")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    manifest["source_files"] = json!(["rtl/top.v"]);
    manifest["target"]["tool_root"] = json!(project.0.join("tools"));
    project.write("p.ohw", &manifest.to_string());
    project.write("rtl/tb.v", "module tb; top u_top (); endmodule\n");
    std::fs::create_dir_all(project.0.join("tools/bin")).unwrap();
    let write_tool = |name: &str, script: &str| {
        let path = format!("tools/bin/{name}");
        project.write(&path, script);
        let permissions = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(project.0.join(path), permissions).unwrap();
    };
    write_tool(
        "iverilog",
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do case $1 in -M | -o) : > \"$2\" ;; esac; shift; done\n",
    );
    let options = ["--simulator", "iverilog", "--json"];
    let arguments = check_of("sim", "p.ohw", &options);
    let simulate = || project.command(&arguments).output().unwrap();

    write_tool("vvp", "#!/bin/sh\necho '\"q\" is 3'\necho careful >&2\n");
    let output = simulate();
    let result = json_of(&output);
    assert_eq!(output.status.code(), Some(0), "{result}");
    assert_eq!(result["succeeded"], true);
    assert_eq!(result["simulator_used"], "iverilog");
    assert_eq!(result["stdout"], "\"q\" is 3\n");
    assert_eq!(result["stderr"], "careful\n");
    assert_eq!(result["error"], json!(null));

    // The simulation was possible, so there is a result, and why it has failed is a part of it.
    write_tool("vvp", "#!/bin/sh\necho 'ERROR: q is 4'\n");
    let output = simulate();
    let result = json_of(&output);
    assert_eq!(output.status.code(), Some(1), "{result}");
    assert_eq!(result["succeeded"], false);
    assert_eq!(result["stdout"], "ERROR: q is 4\n");
    assert!(result["error"].as_str().unwrap().contains("q is 4"));
}

#[test]
fn audits_need_verilog_sources() {
    let project = Project::new("no-sources", json!({ "kind": "local" }));
    let manifest = std::fs::read_to_string(project.0.join("p.ohw")).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    project.write("rtl/defs.vh", "`define WIDTH 8\n");
    let expected = "configuration error: the project has no Verilog sources to check";
    // Headers are only parts of other files.
    for sources in [json!([]), json!(["rtl/defs.vh"])] {
        manifest["source_files"] = sources;
        project.write("p.ohw", &manifest.to_string());
        for command in ["cdc", "sdc"] {
            let output = project.command(&[command, "p.ohw"]).output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{command}");
            assert_eq!(text(&output.stdout), "", "{command}");
            assert_eq!(errors(&output), format!("error: {expected}\n"), "{command}");
            let output = project.command(&[command, "p.ohw", "--json"]).output();
            let output = output.unwrap();
            assert_eq!(output.status.code(), Some(1), "{command}");
            assert_eq!(json_of(&output), json!({ "error": expected }), "{command}");
        }
        let output = project.command(&["check", "p.ohw"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
    }
}

#[test]
fn constraints_of_incomplete_designs_do_not_pass() {
    let project = Project::new("incomplete-sdc", json!({ "kind": "local" }));
    let top = "module top (input clk); alu u_alu (.clk(clk)); endmodule\n";
    project.write("rtl/top.v", top);
    project.write("rtl/alu.v", "module other; endmodule\n");
    let sdc = |options: &[&str]| {
        let arguments = [&["sdc", "p.ohw"], options].concat();
        project.command(&arguments).output().unwrap()
    };
    let output = sdc(&[]);
    assert_eq!(output.status.code(), Some(1));
    let shown = text(&output.stdout);
    let issue = "error: Modules are not in the sources [missing_modules]\n  These modules are not in the sources: alu.";
    assert!(shown.contains(issue), "{shown}");
    assert!(
        shown.ends_with(", modules not in the sources: alu\n"),
        "{shown}"
    );
    assert!(shown.contains("must be verified in OpenSTA.\n"), "{shown}");
    let output = sdc(&["--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(json_of(&output)["passed"], false);

    project.write("rtl/alu.v", "module alu (input clk); endmodule\n");
    assert_eq!(sdc(&[]).status.code(), Some(0));
}

#[test]
fn help_names_all_layouts() {
    let project = Project::new("help", json!({ "kind": "local" }));
    for command in ["inspect", "layout3d"] {
        let output = project.command(&[command, "--help"]).output().unwrap();
        let help = text(&output.stdout);
        for name in [".gds,", ".gds.gz", ".oas,", ".oas.gz", ".def"] {
            assert!(help.contains(name), "{name}: {help}");
        }
    }
}

/// Two vias on top of each other at one place, and a single one at another.
const STACKED: &str = "VERSION 5.8 ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 9000 9000 ) ;\n\
    VIAS 2 ;\n- low + VIARULE M1M2 + CUTSIZE 150 150 + LAYERS met1 via met2 + CUTSPACING 170 170 \
    + ENCLOSURE 85 85 85 85 + ROWCOL 1 2 ;\n- high + VIARULE M2M3 + CUTSIZE 200 200 + LAYERS met2 via2 met3 \
    + CUTSPACING 200 200 + ENCLOSURE 65 65 65 65 ;\nEND VIAS\n\
    SPECIALNETS 1 ;\n- VPWR ( * VPB ) + USE POWER\n + ROUTED met1 480 + SHAPE STRIPE ( 1000 3000 ) ( 8000 * )\n\
    NEW met1 0 + SHAPE STRIPE ( 3000 3000 ) low\n NEW met2 0 + SHAPE STRIPE ( 3000 3000 ) high\n\
    NEW met1 0 + SHAPE STRIPE ( 6000 3000 ) low ;\nEND SPECIALNETS\nEND DESIGN\n";

#[test]
fn layouts_are_drawn_in_three_dimensions() {
    let project = Project::new("layout3d", json!({ "kind": "local" }));
    project.write("top.def", STACKED);
    let run = |args: &[&str]| project.command(args).output().unwrap();
    let picture = |name: &str| std::fs::read(project.0.join(name)).unwrap();

    let output = run(&["layout3d", "top.def", "--out", "new/top.png", "--force-cpu"]);
    assert!(output.status.success(), "{}", errors(&output));
    let shown = text(&output.stdout);
    assert!(
        shown.starts_with("new/top.png: 1600 x 1000 pixels, "),
        "{shown}"
    );
    assert!(shown.ends_with("drawn by rayon-cpu\n"), "{shown}");
    let plain = picture("new/top.png");
    assert!(plain.starts_with(b"\x89PNG\r\n"));

    let small = [
        "--out",
        "small.png",
        "--width",
        "80",
        "--height",
        "60",
        "--json",
        "--force-cpu",
    ];
    let draw = |options: &[&str]| {
        let args = [&["layout3d", "top.def"], options, &small].concat();
        let output = run(&args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{options:?}: {}",
            text(&output.stdout)
        );
        let picture = picture("small.png");
        let answer = json_of(&output);
        assert_eq!(answer["output_path"], "small.png");
        assert_eq!(
            (&answer["width_px"], &answer["height_px"]),
            (&json!(80), &json!(60))
        );
        assert_eq!(answer["backend_name"], "rayon-cpu");
        assert_eq!(answer["bytes_written"], picture.len());
        (answer["rendered_primitives"].as_u64().unwrap(), picture)
    };
    let (all, plain) = draw(&[]);
    // Each option changes the picture.
    for options in [
        &["--roi", "2,2,4,4"][..],
        &["--yaw=-120", "--pitch", "60"],
        &["--distance", "50"],
        &["--target=-1,2,0", "--fov", "60"],
        &["--ortho"],
        &["--z-scale", "2"],
        &["--explode", "1.5"],
        &["--xray"],
        &["--no-substrate"],
        &[
            "--clip-x", "0.5,1", "--clip-y", "0,0.9", "--clip-z", "0,0.5",
        ],
    ] {
        assert!(draw(options).1 != plain, "{options:?}");
    }
    let (some, _) = draw(&["--layers", "MET1,69/44", "--no-substrate"]);
    assert!(some > 0 && some < all, "{some} of {all}");

    let error = |args: &[&str]| {
        let output = run(&[args, &["--json"]].concat());
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let answer = json_of(&output);
        assert_eq!(text(&output.stdout).lines().count(), 1);
        answer["error"].as_str().unwrap().to_string()
    };
    let missing = error(&["layout3d", "gone.gds", "--out", "gone.png"]);
    assert!(missing.contains("gone.gds"), "{missing}");
    assert!(!project.0.join("gone.png").exists());
    let to = ["layout3d", "top.def", "--force-cpu", "--out"];
    for (options, expected) in [
        (&["a.png", "--layers", "met1,met9"][..], "no layer 'met9'"),
        (&["a.png", "--roi", "4,4,2,2"], "region"),
        (&["a.png", "--width", "0"], "0x1000"),
        (&["a.png", "--z-scale", "nan"], "Z scale"),
        (&["rtl"], "is a directory"),
    ] {
        let found = error(&[&to[..], options].concat());
        assert!(found.contains(expected), "{options:?}: {found}");
    }
    assert!(!project.0.join("a.png").exists());
    // Without `--json`, it is an error for people.
    let output = run(&["layout3d", "gone.gds", "--out", "gone.png"]);
    assert_eq!(
        (output.status.code(), text(&output.stdout)),
        (Some(1), String::new())
    );
    assert!(
        errors(&output).starts_with("error: "),
        "{}",
        errors(&output)
    );
}

#[test]
fn stacked_vias_are_listed() {
    let project = Project::new("via-pillars", json!({ "kind": "local" }));
    project.write("top.def", STACKED);
    let run = |args: &[&str]| {
        let args = [&["via-pillars"], args].concat();
        project.command(&args).output().unwrap()
    };
    let output = run(&["top.def"]);
    assert!(output.status.success(), "{}", errors(&output));
    let shown = text(&output.stdout);
    let expected = "vp-1    (3.000, 3.000) via x2, via2 x1, from met1 to met3, single cut\n\
        1 via pillars among 5 vias and contacts, 1 with a single cut somewhere, up to 2 levels\n";
    assert_eq!(shown, expected);

    let found = json_of(&run(&["top.def", "--json"]));
    assert_eq!(found["document_id"], "top.def");
    assert_eq!(found["pillars"][0]["via_layers"], json!(["via", "via2"]));
    assert_eq!(found["pillars"][0]["single_cut_risk"], true);
    let found = json_of(&run(&[
        "top.def",
        "--json",
        "--min-depth",
        "3",
        "--max",
        "1",
    ]));
    assert_eq!(found["total_pillars_found"], 0);
    let found = json_of(&run(&["top.def", "--json", "--roi", "5,0,9,9"]));
    assert_eq!(found["total_via_shapes_scanned"], 2);

    for args in [
        &["gone.gds", "--json"][..],
        &["top.def", "--roi=3,3,3,3", "--json"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(json_of(&output)["error"].is_string());
    }
}

#[test]
fn constraints_of_unknown_ports_are_not_called_complete() {
    let project = Project::new("ports", json!({ "kind": "local" }));
    project.write("rtl/top.v", "module other (input clk); endmodule\n");
    project.write("rtl/alu.v", "");
    let output = project.command(&["sdc", "p.ohw"]).output().unwrap();
    let shown = text(&output.stdout);
    assert!(!shown.contains("constrained"), "{shown}");
    assert!(shown.contains("Ports are not known"), "{shown}");
    assert!(
        shown.contains("the ports of 'top' are not known"),
        "{shown}"
    );
}

/// With a client of Docker that only knows how to list and to remove containers.
#[cfg(unix)]
mod docker {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const CLIENT: &str = r#"#!/bin/sh
echo "$*" >>"${0%/*}/calls"
case $1 in
  ps) cat "${0%/*}/containers" ;;
  rm) echo "$4" ;;
  *) echo "Cannot connect to the Docker daemon at unix:///x.sock. Is the docker daemon running?" >&2; exit 1 ;;
esac
"#;

    fn with_docker(name: &str, image: &str) -> Project {
        let target = json!({ "kind": "docker", "image": image, "mounts": [] });
        let project = Project::new(name, target);
        project.write("rtl/alu.v", "module alu; endmodule\n");
        project.write("docker", CLIENT);
        project.write("containers", "");
        let permissions = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(project.0.join("docker"), permissions).unwrap();
        project
    }

    fn command(project: &Project, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{path}", project.0.display());
        let mut command = project.command(args);
        command.env("PATH", path);
        command
    }

    fn output(project: &Project, args: &[&str]) -> Output {
        command(project, args).output().unwrap()
    }

    #[test]
    fn containers_of_killed_commands_are_removed() {
        let project = with_docker("orphans", "auto");
        let mut child = Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        // Another window, which is this test.
        let alive = std::process::id();
        project.write(
            "containers",
            &format!(
                "openhighway-{dead}-1a-0\t\nopenhighway-{alive}-1a-0\t\nopenhighway-{dead}-1a-1\tanother computer\n"
            ),
        );
        let output = output(&project, &["lint", "p.ohw"]);
        let calls = std::fs::read_to_string(project.0.join("calls")).unwrap();
        let removals: Vec<&str> = calls.lines().filter(|l| l.starts_with("rm ")).collect();
        assert_eq!(removals, [format!("rm -f -v openhighway-{dead}-1a-0")]);
        let errors = errors(&output);
        assert!(errors.contains("that were killed: 1\n"), "{errors}");
        // Before the command itself needs Docker.
        assert!(calls.starts_with("ps "), "{calls}");
    }

    /// Keeps containers as files, and takes a while to remove one, as Docker does.
    const WARM_CLIENT: &str = r#"#!/bin/sh
dir=${0%/*}
echo "$*" | head -n 1 >>"$dir/calls"
case $1 in
  version) echo 29.0 ;;
  image) echo '{"Id": "sha256:1", "Config": {}}' ;;
  ps) cat "$dir"/container-* 2>/dev/null ;;
  run)
    for word in "$@"; do
      case $before in --name) name=$word ;; esac
      case $word in openhighway.host=*) host=${word#*=} ;; esac
      before=$word
    done
    printf '%s\t%s\n' "$name" "$host" >"$dir/container-$name" ;;
  container) echo running ;;
  rm) shift 3; sleep 0.5; for name in "$@"; do rm "$dir/container-$name" && echo "$name"; done; exit 0 ;;
esac
"#;

    #[test]
    fn commands_that_end_normally_leave_no_containers_behind() {
        let project = with_docker("warm", "hpretl/iic-osic-tools:latest");
        project.write("docker", WARM_CLIENT);
        let containers = || {
            let files = std::fs::read_dir(&project.0).unwrap();
            let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
            names.filter(|name| name.starts_with("container-")).count()
        };
        // One right after the other.
        for _ in 0..3 {
            let errors = errors(&output(&project, &["lint", "p.ohw"]));
            assert!(!errors.contains("Removed containers"), "{errors}");
            assert_eq!(containers(), 0);
        }
        // Some end while others start.
        let commands: Vec<_> = (0..8)
            .map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let mut command = command(&project, &["lint", "p.ohw"]);
                let command = command.stdout(Stdio::null()).stderr(Stdio::piped());
                command.spawn().unwrap()
            })
            .collect();
        for command in commands {
            let errors = errors(&command.wait_with_output().unwrap());
            assert!(!errors.contains("Removed containers"), "{errors}");
        }
        assert_eq!(containers(), 0);
        // Each has removed its own one, and nobody else has tried to.
        let calls = std::fs::read_to_string(project.0.join("calls")).unwrap();
        let count = |start: &str| calls.lines().filter(|l| l.starts_with(start)).count();
        assert_eq!((count("run -d "), count("rm ")), (11, 11), "{calls}");
    }

    #[test]
    fn commands_without_containers_do_not_ask_docker() {
        let project = with_docker("no-containers", "auto");
        output(&project, &["cdc", "p.ohw"]);
        output(&project, &["plan", "p.ohw"]);
        assert!(!project.0.join("calls").exists());
    }

    #[test]
    fn advice_about_docker_is_given_once() {
        let project = with_docker("once", "auto");
        let output = output(&project, &["run", "p.ohw"]);
        assert_eq!(output.status.code(), Some(1));
        let shown = text(&output.stdout) + &errors(&output);
        for advice in ["Docker is not installed or not running", "Command: "] {
            assert_eq!(shown.matches(advice).count(), 1, "{advice}: {shown}");
        }
        assert!(!shown.contains("Start Docker"), "{shown}");
        // The reason is among the errors, whatever happens to the log.
        let errors = errors(&output);
        assert!(errors.contains("could not start: "), "{errors}");
        assert!(errors.contains("Is the docker daemon running?"), "{errors}");
    }

    #[test]
    fn checks_tell_how_to_start_docker() {
        let project = with_docker("check", "auto");
        let output = output(&project, &["check", "p.ohw"]);
        assert_eq!(output.status.code(), Some(1));
        let shown = text(&output.stdout);
        let mut lines = shown.lines();
        let problem = lines.find(|line| line.starts_with("error: Docker Engine is not ready"));
        assert!(problem.is_some(), "{shown}");
        let command = lines.next().and_then(|line| line.strip_prefix("Command: "));
        assert!(
            command.is_some_and(|command| !command.is_empty()),
            "{shown}"
        );
    }

    #[test]
    fn advice_about_docker_has_lines_of_its_own() {
        let project = with_docker("advice", "hpretl/iic-osic-tools:latest");
        project.write("top.v", "module top (input clk); endmodule\n");
        project.write("top.gds", "");
        for args in [
            &["lint", "p.ohw"][..],
            &["lec", "p.ohw", "--netlist", "top.v"],
            &["lvs", "p.ohw", "--netlist", "top.v", "--gds", "top.gds"],
        ] {
            let output = output(&project, args);
            assert_eq!(output.status.code(), Some(1));
            let errors = errors(&output);
            let lines: Vec<&str> = errors.lines().collect();
            let [problem, advice, command] = lines[..] else {
                panic!("{args:?}: {errors}");
            };
            assert!(
                problem.ends_with("Is the docker daemon running?"),
                "{errors}"
            );
            assert!(
                advice.starts_with("Docker is not installed or not running. "),
                "{errors}"
            );
            assert!(command.starts_with("Command: "), "{errors}");
        }
    }
}
