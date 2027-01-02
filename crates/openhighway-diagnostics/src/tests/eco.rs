//! With logs of real runs, some without the lines that do not matter.

use super::*;

/// What both backends print before the commands.
const BEFORE: &str =
    "ECO: changing the result of 'cts'\nestimate_parasitics\nRunning the ECO commands\n";
const AFTER_ORFS: &str = r#"
make: *** [<builtin>: openhighway-eco] Error 1
backend 'orfs' error: the ECO failed with exit code 2, so 'route' did not start"#;

/// A run that has not started any stage.
fn stopped(backend: &str, log: &str) -> AnalyzeDiagnosticsRequest {
    let text = format!("{BEFORE}{log}");
    let lines: Vec<&str> = text.lines().collect();
    let mut request = request(backend, &lines);
    request.failed_node_id = None;
    for line in &mut request.logs {
        line.node_id = None;
    }
    request
}

fn panels(diagnostic: &FlowDiagnostic) -> Vec<(&str, Option<&str>)> {
    let fixes = diagnostic.quick_fixes.iter();
    let panels = fixes.filter_map(|fix| match &fix.action {
        QuickFixAction::OpenPanel { panel, field } => Some((panel.as_str(), field.as_deref())),
        _ => None,
    });
    panels.collect()
}

/// The only diagnostic, which says how to go on.
fn script_error(backend: &str, log: &str) -> FlowDiagnostic {
    let found = only(&stopped(backend, log));
    assert_eq!(found.rule_id, "eco.script");
    assert_eq!(found.title, "ECO Tcl script error");
    assert_eq!(found.severity, DiagnosticSeverity::Error);
    assert_eq!(panels(&found), [("config", None)]);
    assert!(found.summary.contains("resume from the same stage"));
    found
}

#[test]
fn unknown_commands_of_an_eco_are_named() {
    let log = r#"invalid command name "foo_bar"
    while executing
"::unknown {*}$args"
    (procedure "sta_unknown" line 27)
    invoked from within
"sta_unknown foo_bar _9060fb3c30130000_p_Instance"
    invoked from within
"foo_bar $cell"
    (file ".openhighway-work/mac_eco/resume/eco/eco.tcl" line 2)
    invoked from within
"source .openhighway-work/mac_eco/resume/eco/eco.tcl"
    ("uplevel" body line 1)
    invoked from within
"uplevel #0 [list source $file]"
[ERROR] The ECO commands failed: invalid command name "foo_bar""#;
    let found = script_error("orfs", &format!("{log}{AFTER_ORFS}"));
    let start = "The ECO stopped at line 2, `foo_bar $cell`: invalid command name \"foo_bar\". Neither Tcl nor OpenROAD has such a command.";
    assert!(found.summary.starts_with(start), "{}", found.summary);
    assert_eq!(found.line_number, Some(2));
    let evidence = "[ERROR] The ECO commands failed: invalid command name \"foo_bar\"";
    assert_eq!(found.evidence.as_deref(), Some(evidence));

    let null = log.replace("foo_bar", "NULL");
    let found = script_error("orfs", &format!("{null}{AFTER_ORFS}"));
    assert!(found.summary.contains("looked up before is wrong"));
}

#[test]
fn unknown_cells_of_an_eco_are_named() {
    // In a loop, whose body starts in the second line of the script.
    let trace = r#"STA-0125
    while executing
"utl::error STA $id $msg"
    (procedure "sta_error" line 2)
    invoked from within
"get_instance_error "instance" $instance"
    (procedure "replace_cell" line 4)
    invoked from within
"replace_cell _9999_ sky130_fd_sc_hd__nand2_4"
    ("foreach" body line 3)
    invoked from within
"foreach c {1 2} {
  puts $c
  replace_cell _9999_ sky130_fd_sc_hd__nand2_4
}"
    (file "SCRIPT" line 2)
    invoked from within
"source SCRIPT"
    ("uplevel" body line 1)
    invoked from within
"uplevel #0 [list source $file]""#;
    let start = "The ECO stopped at line 4, `replace_cell _9999_ sky130_fd_sc_hd__nand2_4`: instance '_9999_' not found. Names change whenever";

    let orfs = format!(
        "[ERROR STA-0125] instance '_9999_' not found.\n{}\n[ERROR] The ECO commands failed: STA-0125{AFTER_ORFS}",
        trace.replace("SCRIPT", ".openhighway-work/mac/resume/eco/eco.tcl")
    );
    let found = script_error("orfs", &orfs);
    assert!(found.summary.starts_with(start), "{}", found.summary);
    assert_eq!(found.line_number, Some(4));
    let evidence = "[ERROR STA-0125] instance '_9999_' not found.";
    assert_eq!(found.evidence.as_deref(), Some(evidence));

    // LibreLane adds the time, and many warnings about the PDK.
    let warnings = "[13:55:17] WARNING  [OpenHighway.ECO] [STA-1171] /foss/pdks/sky130A/libs.ref/a.lib line 42, default_fanout_load is 0.0.\n".repeat(20);
    let librelane = format!(
        "[13:55:17] ERROR    [STA-0125] instance '_9999_' not found.          openroad.py:321\n{}\n[13:55:17] ERROR    The ECO commands failed: STA-0125          openroad.py:321\n{warnings}backend 'librelane' error: the ECO failed with exit code 2, so 'route' did not start",
        trace.replace(
            "SCRIPT",
            "/workspace/.openhighway-work/mac/eco/commands.tcl"
        )
    );
    let found = script_error("librelane", &librelane);
    assert!(found.summary.starts_with(start), "{}", found.summary);
    let evidence = "[STA-0125] instance '_9999_' not found.";
    assert_eq!(found.evidence.as_deref(), Some(evidence));

    let buffer = "[ERROR STA-0119] liberty cell 'sky130_fd_sc_hd__nope_1' not found.\nSTA-0119\n[ERROR] The ECO commands failed: STA-0119";
    let found = script_error("orfs", buffer);
    let start = "The ECO stopped: liberty cell 'sky130_fd_sc_hd__nope_1' not found. The libraries of 'sky130A' have no such cell.";
    assert!(found.summary.starts_with(start), "{}", found.summary);
}

#[test]
fn scripts_that_tcl_cannot_read_are_explained() {
    let braces = r#"missing close-brace
    while executing
"foreach c [get_cells *] {"
    (file ".openhighway-work/mac/resume/eco/eco.tcl" line 1)
    invoked from within
"source .openhighway-work/mac/resume/eco/eco.tcl"
[ERROR] The ECO commands failed: missing close-brace"#;
    let found = script_error("orfs", braces);
    let start = "The ECO stopped at line 1, `foreach c [get_cells *] {`: missing close-brace. Braces, brackets and quotation marks have to come in pairs.";
    assert!(found.summary.starts_with(start), "{}", found.summary);

    let option = "[ERROR STA-0562] repair_timing -nonsense is not a known keyword or flag.\nSTA-0562\n[ERROR] The ECO commands failed: STA-0562";
    let found = script_error("orfs", option);
    let start = "The ECO stopped: repair_timing -nonsense is not a known keyword or flag. No stage";
    assert!(found.summary.starts_with(start), "{}", found.summary);

    // As OpenROAD reports the errors of a script by itself.
    let mut request = request(
        "orfs",
        &["Error: eco.tcl, 5 can't find master sky130_fd_sc_hd__nope_1"],
    );
    let found = only(&request);
    assert_eq!(
        (found.title.as_str(), found.line_number),
        ("ECO Tcl script error", Some(5))
    );
    let start = "The ECO stopped at line 5: can't find master sky130_fd_sc_hd__nope_1. The libraries of 'sky130A' have no such cell.";
    assert!(found.summary.starts_with(start), "{}", found.summary);
    // Not that of the flow.
    request.logs = vec![line("Error: global_route.tcl, 5 can't find master a")];
    assert!(analyze(&request).diagnostics.is_empty());
}

#[test]
fn scripts_that_crash_openroad_are_explained() {
    let orfs = "Stack trace:\n 0# 0x5559597d030f in handler()\n 2# 0x555959da82e8 in _wrap_dbInst_swapMaster()\nmake: *** [<builtin>: openhighway-eco] Segmentation fault";
    let librelane = "Signal 11 received\nStack trace:\n 2# odb::dbInst::swapMaster(odb::dbMaster*) in /foss/tools/openroad-librelane/bin/openroad";
    for (backend, log) in [("orfs", orfs), ("librelane", librelane)] {
        let found = script_error(backend, log);
        assert!(found.summary.contains("return NULL"), "{}", found.summary);
    }
    // The connection to a server is another problem.
    let mut request = stopped("orfs", "the connection to the server was lost");
    request.project.target = ExecutionTargetConfig::SshRemote {
        host: "lab".into(),
        port: 22,
        user: "me".into(),
        remote_workdir: "/tmp".into(),
        apptainer_image: None,
        slurm_partition: None,
    };
    assert_eq!(only(&request).rule_id, "env.ssh_connection");
}

#[test]
fn cells_without_a_legal_place_are_the_fault_of_the_eco() {
    let full = "Moving the cells to legal places again\n[INFO DPL-0009] Utilization: 472.4%\n[ERROR DPL-0038] Utilization greater than 100%, impossible to legalize\n[ERROR] There is no legal place for the cells after the ECO: DPL-0038";
    let found = only(&stopped("orfs", &format!("{full}{AFTER_ORFS}")));
    assert_eq!(found.rule_id, "eco.placement");
    let start = "There is no legal place for the cells after the ECO: Utilization greater than 100%, impossible to legalize. Use smaller cells";
    assert!(found.summary.starts_with(start), "{}", found.summary);
    // A lower utilization would start without the ECO.
    assert!(settings(&found).is_empty());

    let overlap = "[ERROR DPL-0033] detailed placement checks failed during check placement.\n[ERROR] The ECO leaves cells that overlap or that are off the grid, and nothing moves cells after routing. Start from 'route' instead";
    let found = only(&stopped("orfs", &format!("{overlap}{AFTER_ORFS}")));
    assert_eq!(found.rule_id, "eco.placement");
    let start = "The ECO leaves cells that overlap or that are off the grid, and nothing moves cells after routing. Start from 'route' instead.";
    assert!(found.summary.starts_with(start), "{}", found.summary);
}

#[test]
fn commands_of_an_eco_that_do_nothing_are_warnings() {
    let log = "[WARNING STA-0119] liberty cell 'sky130_fd_sc_hd__nope_1' not found.\nworst slack max 5.59\nStarting from the result of 'place'. The stages up to it are not repeated";
    let mut request = stopped("orfs", log);
    let found = only(&request);
    assert_eq!(found.rule_id, "eco.script");
    assert_eq!(found.severity, DiagnosticSeverity::Warning);
    let start = "A command of the ECO did nothing: liberty cell 'sky130_fd_sc_hd__nope_1' not found. The libraries of";
    assert!(found.summary.starts_with(start), "{}", found.summary);
    // The stages of the flow have warnings of their own.
    request.logs.swap(3, 5);
    assert!(request.logs[5].text.contains("nope_1"));
    assert!(analyze(&request).diagnostics.is_empty());
}

#[test]
fn a_failed_equivalence_check_blames_the_eco() {
    let failure = [
        "Writing failure checkpoint ./.openhighway-work/mac/results/sky130hd/mac/base/6_report-failed.odb",
        "Global output failed lec test",
        "    while executing",
        "\"error \"$label failed lec test\"\"",
        "    (procedure \"run_lec_test\" line 13)",
        "make: *** [/OpenROAD-flow-scripts/flow/Makefile:718: .openhighway-work/mac/logs/sky130hd/mac/base/6_report.log] Error 2",
        "backend 'orfs' error: `make finish` failed with exit code 2",
    ];
    let without = only(&request("orfs", &failure));
    assert_eq!(without.rule_id, "eco.equivalence");
    assert_eq!(without.title, "Finish equivalence check failed");
    assert_eq!(without.severity, DiagnosticSeverity::Error);
    assert_eq!(without.evidence.as_deref(), Some(failure[1]));
    assert_eq!(panels(&without), [("config", None)]);

    let eco = [
        "Running the ECO commands",
        "Starting from the result of 'place'. The stages up to it are not repeated",
        "Repair timing output passed lec test",
    ];
    let with = only(&request("orfs", &[&eco[..], &failure].concat()));
    assert_eq!(with.title, "ECO broke logical equivalence");
    assert!(with.summary.contains("the ECO has changed the logic"));
    assert_eq!(panels(&with), [("config", Some("extra_mk_vars"))]);

    // Both sides of this check have the changes of the ECO.
    let repair = [&eco[..2], &["Repair timing output failed lec test"]].concat();
    let found = only(&request("orfs", &repair));
    assert_eq!(found.title, "Equivalence check failed after timing repair");

    for text in [
        "Global output failed sec test",
        "Repair timing output failed equivalence test",
        "ERROR: Equivalence check failed",
        "ERROR: Equivalence successfully proven: 0",
        "ERROR: Found 3 unproven $equiv cells in 'equiv_status -assert'.",
        "* Failed to prove equivalence of partition mac.acc",
    ] {
        let found = only(&request("orfs", &[text]));
        assert_eq!(found.rule_id, "eco.equivalence", "{text}");
    }
    let passed = [
        "Global output passed lec test",
        "Found 0 unproven $equiv cells in module",
    ];
    assert!(analyze(&request("orfs", &passed)).diagnostics.is_empty());
}
