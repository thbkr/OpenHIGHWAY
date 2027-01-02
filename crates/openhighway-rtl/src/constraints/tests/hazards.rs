//! Constraints that hide paths.

use openhighway_core::{DiagnosticSeverity, SdcAuditResponse};
use openhighway_workspace::Workspace;
use serde_json::json;

use super::{COMPLETE, Dir, codes};
use crate::sdc::generate_starter_sdc;

const TOO_BROAD: &str = "overbroad_false_path";
const DISABLED: &str = "disabled_timing_arc";
const EXCLUSIVE: &str = "self_exclusive_clock_group";
const OVERWRITTEN: &str = "clock_overwritten";
const MULTICYCLE: &str = "unbalanced_multicycle";
const CASE: &str = "case_analysis_present";
const DELAY: &str = "suspicious_delay_value";

/// What is found if this is added to constraints that leave nothing open.
fn added(dir: &Dir, lines: &str) -> SdcAuditResponse {
    dir.sdc(&format!("{COMPLETE}{lines}\n"))
}

/// Each of these constraints has to give this issue alone, as an error or as a warning.
#[track_caller]
fn all_give(dir: &Dir, code: &str, severity: DiagnosticSeverity, cases: &[(&str, &str)]) {
    for (lines, detail) in cases {
        let response = added(dir, lines);
        assert_eq!(codes(&response), [code], "{lines}: {response:?}");
        let issue = &response.issues[0];
        assert_eq!(issue.severity, severity, "{lines}");
        assert_eq!(response.passed, severity != DiagnosticSeverity::Error);
        assert!(issue.detail.contains(detail), "{lines}: {}", issue.detail);
        let is_shown = |c: char| !('\u{E000}'..='\u{F8FF}').contains(&c);
        assert!(issue.detail.chars().all(is_shown), "{}", issue.detail);
    }
}

#[track_caller]
fn none_gives(dir: &Dir, cases: &[&str]) {
    for lines in cases {
        let response = added(dir, lines);
        assert!(response.passed, "{lines}: {response:?}");
        assert!(response.issues.is_empty(), "{lines}: {:?}", response.issues);
    }
}

#[test]
fn false_paths_may_not_be_too_broad() {
    let dir = Dir::new("false-paths");
    all_give(
        &dir,
        TOO_BROAD,
        DiagnosticSeverity::Error,
        &[
            // (a) Nothing is named.
            ("set_false_path", "line 6. That stands for all paths"),
            ("set_false_path -hold", "without -from"),
            // (b) Everything of a kind is, and nothing narrow.
            (
                "set_false_path -from [all_clocks]",
                "-from all clocks in line 6",
            ),
            ("set_false_path -to [all_clocks]", "-to all clocks"),
            (
                "set_false_path -from [all_clocks] -to [all_clocks]",
                "-from all clocks -to all clocks",
            ),
            (
                "set_false_path -from [all_clocks] -to [get_clocks a]",
                "-from all clocks",
            ),
            ("set_false_path -from [get_clocks *]", "-from all clocks"),
            ("set_false_path -from *", "-from *"),
            ("set_false_path -to *", "-to *"),
            ("set_false_path -through *", "-through *"),
            ("set_false_path -from * -to *", "-from * -to *"),
            (
                "set_false_path -from [all_registers]",
                "-from all registers",
            ),
            (
                "set_false_path -rise_to [all_registers -data_pins]",
                "-to all registers",
            ),
            (
                "set_false_path -from [all_registers] -to [get_clocks a]",
                "-from all registers",
            ),
            (
                "set_false_path -from [all_inputs] -to [all_registers]",
                "-to all registers",
            ),
            ("set_false_path -to [get_pins */D]", "-to all registers"),
            (
                "set_false_path -from [get_cells *] -to [get_pins */*]",
                "-from all registers",
            ),
            // (c) A clock to itself, also as one of several.
            (
                "set_false_path -from [get_clocks a] -to [get_clocks a]",
                "itself: a in line 6",
            ),
            (
                "set_false_path -from [get_clocks {a b}] -to [get_clocks b]",
                "itself: b in line 6",
            ),
            ("set_false_path -from a -to a", "itself: a in line 6"),
            (
                "set_false_path -from [all_registers -clock a] -to [get_clocks a]",
                "itself: a",
            ),
            // (d) A clock without any other end.
            (
                "set_false_path -from [get_clocks a]",
                "one end: -from a in line 6",
            ),
            (
                "set_false_path -to [get_clocks b] -setup",
                "one end: -to b in line 6",
            ),
            (
                "set_false_path -fall_from [get_clocks b]",
                "one end: -from b",
            ),
            // (e) All ports.
            (
                "set_false_path -from [all_inputs]",
                "all ports: all inputs in line 6",
            ),
            ("set_false_path -from [all_inputs -no_clocks]", "all inputs"),
            ("set_false_path -to [all_outputs]", "all outputs"),
            (
                "set_false_path -from [all_inputs] -to [all_outputs]",
                "all inputs to all outputs",
            ),
            (
                "set_false_path -from [get_ports *] -to [get_ports *]",
                "all inputs to all outputs",
            ),
            (
                "set_false_path -from [all_inputs] -to [get_clocks {a b}]",
                "all inputs",
            ),
            // However they are written.
            (
                "set_false_path -from [list [all_inputs]]",
                "all inputs in line 6",
            ),
            (
                "set ins [all_inputs]\nset at [lsearch $ins clk_a]\nset_false_path -from [lreplace $ins $at $at]",
                "all inputs in line 8",
            ),
            (
                "set_false_path -from [remove_from_collection [all_inputs] [get_ports clk_*]]",
                "all inputs",
            ),
            (
                "proc ignore {what} { set_false_path -from $what }\nignore [all_clocks]",
                "all clocks in line 6",
            ),
        ],
    );
    // Several of them are one issue, which names the clock if there is only one.
    let response = added(
        &dir,
        "set_false_path -from [get_clocks a]\nset_false_path -to [get_clocks a]",
    );
    assert_eq!(codes(&response), [TOO_BROAD]);
    assert_eq!(response.issues[0].port_or_pin.as_deref(), Some("a"));
    let detail = &response.issues[0].detail;
    assert!(detail.contains("-from a in line 6, -to a in line 7"));
}

#[test]
fn narrow_false_paths_are_fine() {
    let dir = Dir::new("narrow");
    none_gives(
        &dir,
        &[
            "set_false_path -from [get_ports rst_n]",
            "set_false_path -from [get_clocks a] -to [get_clocks b]",
            "set_false_path -from a -to b",
            "set_false_path -from [get_pins u_sync/src_reg/Q] -to [get_pins u_sync/ff1/D]",
            "set_false_path -from [get_ports enable] -to [get_ports done]",
            "set_false_path -from [get_ports enable]",
            "set_false_path -to [get_pins u_sync/*/D]",
            "set_false_path -to [get_cells *_sync_reg]",
            "set_false_path -to [get_pins -hierarchical * -filter {name == meta_reg/D}]",
            "set_false_path -through [get_pins u_mux/S]",
            // The other end or what lies between them is narrow.
            "set_false_path -from [all_clocks] -to [get_ports done]",
            "set_false_path -from [get_ports enable] -to [all_registers]",
            "set_false_path -from [get_ports enable] -to [all_outputs]",
            "set_false_path -from [all_inputs] -to [get_pins u_sync/ff1/D]",
            "set_false_path -from [get_clocks a] -to [get_pins u_sync/ff1/D]",
            "set_false_path -from [get_clocks a] -through [get_pins u_mux/S]",
            "set_false_path -from [all_clocks] -through [get_pins u_mux/S]",
            // One of the clocks is still checked.
            "set_false_path -from [all_inputs] -to [get_clocks a]",
            // Two clocks each, and never the same ones.
            "foreach x [all_clocks] { foreach y [all_clocks] {\n if {$x ne $y} { set_false_path -from $x -to $y } } }",
            "set_false_path -from [all_registers -clock a] -to [all_registers -clock b]",
            "set_false_path -from [all_clocks] -to [get_ports {done data_out}]",
        ],
    );
    // Some inputs are still checked.
    let but_one = "set_false_path -from [remove_from_collection [all_inputs] [get_ports enable]]";
    none_gives(&dir, &[but_one]);

    // With the only ports that there are, and a clock with the same name as its port.
    dir.write(
        "rtl/top.sv",
        "module top (input logic clk, rst_n, cfg_mode, output logic cfg_ack);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) cfg_ack <= '0; else cfg_ack <= cfg_mode;
endmodule\n",
    );
    let clock = "create_clock -name clk -period 10 [get_ports clk]
set_input_delay 1 -clock clk [get_ports cfg_mode]\nset_output_delay 1 -clock clk [all_outputs]\n";
    for line in [
        "set_false_path -from [get_ports rst_n]",
        "set_false_path -from [get_ports cfg_mode] -to [get_ports cfg_ack]",
        "set_false_path -from [get_ports cfg_mode]",
        "set_false_path -from [get_ports clk] -to [get_ports cfg_ack]",
        "set_false_path -from [get_ports clk]",
        "set_false_path -from [get_ports {clk rst_n}]",
    ] {
        let response = dir.sdc(&format!("{clock}{line}"));
        assert!(
            response.passed && response.issues.is_empty(),
            "{line}: {response:?}"
        );
    }
    for line in [
        "set_false_path -from clk",
        "set_false_path -from [all_inputs]",
        "set_false_path -from [all_inputs] -to [get_clocks clk]",
        "set_false_path -from [get_clocks clk] -to [all_outputs]",
        "set_false_path -from [all_clocks] -to [all_outputs]",
    ] {
        let response = dir.sdc(&format!("{clock}{line}"));
        assert_eq!(codes(&response), [TOO_BROAD], "{line}");
    }
    // There is no data to hide.
    dir.write(
        "rtl/top.sv",
        "module top (input logic clk, rst_n, output logic q);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= '0; else q <= !q;\nendmodule\n",
    );
    let rest =
        "create_clock -name clk -period 10 [get_ports clk]\nset_output_delay 1 [all_outputs]\n";
    let response = dir.sdc(&format!("{rest}set_false_path -from [all_inputs]"));
    assert!(response.issues.is_empty(), "{response:?}");
}

#[test]
fn starters_have_no_errors() {
    let dir = Dir::new("starter-hazards");
    let several = "module top (input logic clk_a, clk_b, rst_n, d, output logic q);
  logic a, half;
  always_ff @(posedge clk_a or negedge rst_n) if (!rst_n) a <= '0; else a <= d;
  always_ff @(posedge clk_a) half <= !half;
  always_ff @(posedge clk_b) q <= a;
endmodule\n";
    let one = "module top (input logic clk, rst_n, d, output logic q);
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) q <= '0; else q <= d;
endmodule\n";
    for source in [super::TOP, several, one] {
        dir.write("rtl/top.sv", source);
        let project = dir.project("orfs", json!({}));
        let request = serde_json::from_value(json!({ "project": project })).unwrap();
        let workspace = Workspace::open(&dir.0).unwrap();
        let starter = generate_starter_sdc(&workspace, &request).unwrap();
        let response = dir.sdc(&starter.content);
        assert!(response.passed, "{response:?}\n{}", starter.content);
        let hazards = [
            TOO_BROAD,
            DISABLED,
            EXCLUSIVE,
            OVERWRITTEN,
            MULTICYCLE,
            CASE,
            DELAY,
        ];
        let codes = codes(&response);
        assert!(
            !codes.iter().any(|code| hazards.contains(code)),
            "{codes:?}"
        );
    }
}

#[test]
fn disabled_arcs_are_errors() {
    let dir = Dir::new("arcs");
    all_give(
        &dir,
        DISABLED,
        DiagnosticSeverity::Error,
        &[
            (
                "set_disable_timing [get_cells u_mux]",
                "set_disable_timing: u_mux in line 6.",
            ),
            (
                "set_disable_timing -from A -to Y [get_cells u_mux]",
                "u_mux -from A -to Y in line 6",
            ),
            (
                "set_disable_timing $pins",
                "something that the flow names in line 6",
            ),
            (
                "set_disable_timing u1\nset_disable_timing {u2 u3}",
                "u1 in line 6, u2 u3 in line 7",
            ),
        ],
    );
    let response = added(&dir, "set_disable_timing [get_cells u_mux]");
    assert_eq!(response.issues[0].port_or_pin.as_deref(), Some("u_mux"));
}

#[test]
fn clocks_are_not_exclusive_with_themselves() {
    let dir = Dir::new("exclusive");
    let divided = "create_generated_clock -name half -divide_by 2 -source [get_ports clk_a] [get_pins div/Q]
create_generated_clock -name quarter -divide_by 2 -source [get_pins div/Q] -master_clock half [get_pins div2/Q]\n";
    let asynchronous = |groups: &str| format!("{divided}set_clock_groups -asynchronous {groups}");
    for (groups, detail) in [
        (
            "-group a -group {a b}",
            "several groups of set_clock_groups: a in line 8",
        ),
        (
            "-group [get_clocks *] -group b",
            "several groups of set_clock_groups: b in line 8",
        ),
        ("-group {a quarter} -group {half b}", "half and a in line 8"),
        ("-group a -group half", "made from: half and a in line 8"),
        (
            "-group {a half} -group quarter",
            "quarter and half in line 8",
        ),
        // Not directly.
        ("-group a -group quarter", "quarter and a in line 8"),
        // A single group is apart from all others.
        ("-group {a b}", "half and a in line 8"),
        ("-group half", "half and a in line 8"),
    ] {
        let response = added(&dir, &asynchronous(groups));
        assert_eq!(codes(&response), [EXCLUSIVE], "{groups}: {response:?}");
        assert!(!response.passed);
        let detail_of = &response.issues[0].detail;
        assert!(detail_of.contains(detail), "{detail_of}");
    }
    for relation in ["-logically_exclusive", "-physically_exclusive", "-logic"] {
        let line = format!("{divided}set_clock_groups {relation} -group a -group half");
        assert_eq!(codes(&added(&dir, &line)), [EXCLUSIVE], "{relation}");
    }
    none_gives(
        &dir,
        &[
            &asynchronous("-group {a half quarter} -group b"),
            &asynchronous("-group {a half quarter}"),
            &asynchronous("-group b"),
            &asynchronous("-allow_paths -group a -group half"),
            // Both come from the same clock, but only one of them is there at a time.
            "create_generated_clock -name slow -divide_by 2 -source [get_ports clk_a] [get_pins m/A]
create_generated_clock -name fast -divide_by 1 -source [get_ports clk_a] [get_pins m/B]
set_clock_groups -physically_exclusive -group slow -group fast",
        ],
    );
}

#[test]
fn overwritten_clocks_are_told() {
    let dir = Dir::new("overwritten");
    let response = added(&dir, "create_clock -name fast -period 5 [get_ports clk_a]");
    let issue = response
        .issues
        .iter()
        .find(|issue| issue.code == OVERWRITTEN);
    let issue = issue.expect("the port has another clock");
    assert!(
        issue.detail.contains("a by fast in line 6"),
        "{}",
        issue.detail
    );
    assert_eq!(issue.severity, DiagnosticSeverity::Warning);
    assert_eq!(issue.port_or_pin.as_deref(), Some("a"));
    let warning = DiagnosticSeverity::Warning;
    all_give(
        &dir,
        OVERWRITTEN,
        warning,
        &[
            (
                "create_clock -name a -period 12 [get_ports clk_a]",
                "one: a in line 6",
            ),
            (
                "create_clock -name x -period 9 [get_pins p/Z]\ncreate_generated_clock -name y -source [get_ports clk_a] [get_pins p/Z]\nset_clock_groups -asynchronous -group {a y} -group b",
                "x by y in line 7",
            ),
        ],
    );
    let scan = "create_clock -name scan -period 50 -add [get_ports clk_a]\nset_clock_groups -physically_exclusive -group a -group scan";
    none_gives(&dir, &[scan]);
}

#[test]
fn multicycle_paths_need_their_hold() {
    let dir = Dir::new("multicycle");
    let pins = "-from [get_pins u_a/*/Q] -to [get_pins u_b/*/D]";
    let lines = |lines: &[&str]| -> String {
        let lines = lines
            .iter()
            .map(|line| format!("set_multicycle_path {line} {pins}\n"));
        lines.collect()
    };
    let cases = [
        (lines(&["-setup 2"]), "-to u_b/*/D in line 6 has 2 cycles and no hold"),
        // Setup is the default.
        (lines(&["3"]), "has 3 cycles and no hold"),
        (lines(&["-setup 3", "-hold 1"]), "has 3 cycles and a hold of 1 in line 7"),
        (lines(&["-setup 2", "-hold 0"]), "a hold of 0 in line 7"),
        // Only the last one counts.
        (lines(&["-setup 2", "-hold 1", "-setup 4"]), "line 8 has 4 cycles"),
        // Not for the same paths.
        (
            lines(&["-setup 2"]) + "set_multicycle_path -hold 1 -from [get_pins u_a/*/Q]",
            "no hold",
        ),
        (
            "set_multicycle_path 2 -setup -from [get_clocks a] -to [get_clocks b]
set_multicycle_path 1 -hold -from [get_clocks b] -to [get_clocks a]"
                .into(),
            "-from a -to b in line 6",
        ),
        // Everything of a kind, even with its hold.
        (
            "set_multicycle_path 2 -setup -from [all_clocks]\nset_multicycle_path 1 -hold -from [all_clocks]".into(),
            "kind: all clocks in line 6",
        ),
        (
            "set_multicycle_path 2 -to [all_registers]\nset_multicycle_path 1 -hold -to [all_registers]".into(),
            "kind: all registers in line 6",
        ),
        (
            "set_multicycle_path 2 -from * -to *\nset_multicycle_path 1 -hold -from * -to *".into(),
            "kind: * in line 6",
        ),
        (
            "set_multicycle_path 2\nset_multicycle_path 1 -hold".into(),
            "no -from, -to or -through in line 6",
        ),
    ];
    let cases: Vec<(&str, &str)> = cases.iter().map(|(l, d)| (l.as_str(), *d)).collect();
    all_give(&dir, MULTICYCLE, DiagnosticSeverity::Warning, &cases);
    none_gives(
        &dir,
        &[
            &lines(&["-setup 2", "-hold 1"]),
            &lines(&["-hold 3", "4"]),
            &lines(&["-setup 1"]),
            "set_multicycle_path 2 -setup -from [get_clocks a] -to [get_clocks b]
set_multicycle_path 1 -hold -from [get_clocks a] -to [get_clocks b]",
            "set_multicycle_path 2 -setup -from [all_registers] -to [get_pins u/D]
set_multicycle_path 1 -hold -from [all_registers] -to [get_pins u/D]",
        ],
    );
}

#[test]
fn fixed_values_are_told() {
    let dir = Dir::new("case");
    all_give(
        &dir,
        CASE,
        DiagnosticSeverity::Warning,
        &[
            (
                "set_case_analysis 0 [get_ports enable]",
                "enable is 0 in line 6.",
            ),
            (
                "set_case_analysis rising [get_pins u_mux/S]",
                "u_mux/S is rising in line 6",
            ),
            (
                "set_case_analysis $mode [get_ports enable]",
                "enable is a value of the flow",
            ),
            (
                "set_case_analysis 1 [get_ports clk_b]",
                "Attention: clk_b is a clock",
            ),
        ],
    );
    let response = added(&dir, "set_case_analysis 1 [get_ports enable]");
    assert_eq!(response.issues[0].port_or_pin.as_deref(), Some("enable"));
    assert!(!response.issues[0].detail.contains("Attention"));
}

#[test]
fn delays_have_to_make_sense() {
    let dir = Dir::new("delays");
    all_give(
        &dir,
        DELAY,
        DiagnosticSeverity::Warning,
        &[
            (
                "set_input_delay 10.5 -clock a [get_ports enable]",
                "set_input_delay of 10.5 ns for enable in line 6, where the period of a is 10 ns",
            ),
            (
                "set_output_delay -max 8 -clock [get_clocks b] [all_outputs]",
                "set_output_delay of 8 ns for data_out done in line 6, where the period of b is 7.5 ns",
            ),
            (
                "set_output_delay -min -20 -clock b [all_outputs] -add_delay",
                "of -20 ns",
            ),
            (
                "set_cmd_units -time ps\nset_input_delay 20000 -clock a [get_ports enable]",
                "of 20 ns",
            ),
            (
                "set_max_delay 0 -from [get_clocks a] -to [get_clocks b]",
                "any time: 0 in line 6",
            ),
            (
                "set_max_delay -1.5 -to [get_ports done]",
                "any time: -1.5 in line 6",
            ),
        ],
    );
    none_gives(
        &dir,
        &[
            "set_input_delay 10 -clock a [get_ports enable]",
            "set_input_delay 9 -clock a [get_ports enable]",
            "set_output_delay -min -2 -clock b [all_outputs]",
            // Of which clock nobody knows.
            "set_input_delay 100 [get_ports enable]",
            "set_max_delay 0.5 -from [get_clocks a] -to [get_clocks b]",
            "set_min_delay 0 -to [get_ports done]",
        ],
    );
}

#[test]
fn audits_tell_what_they_are_worth() {
    let dir = Dir::new("worth");
    for text in [COMPLETE, "", "set_false_path"] {
        let note = dir.sdc(text).coverage_note.unwrap_or_default();
        assert!(note.starts_with("Advisory static"), "{note}");
        assert!(note.contains("must be verified in OpenSTA"), "{note}");
    }
}

#[test]
fn hazards_that_depend_on_the_flow_are_told() {
    let dir = Dir::new("unknown-hazards");
    for line in [
        "if {$::env(SCAN)} { set_case_analysis 1 [get_ports enable] }",
        "if {$fast} { set_disable_timing u_mux }",
        "set_multicycle_path $cycles -from [get_clocks a] -to [get_clocks b]",
        "set_false_path -from $somewhere",
    ] {
        let response = added(&dir, line);
        assert_eq!(codes(&response), ["not_understood"], "{line}");
        assert!(response.issues[0].detail.contains("line 6"));
    }
    // What is missing comes first, and remarks come last.
    let response = dir.sdc("set_disable_timing u1\nset_false_path -from $somewhere\n");
    let codes = codes(&response);
    assert_eq!(codes[0], "no_clocks_defined");
    assert_eq!(codes[codes.len() - 2..], [DISABLED, "not_understood"]);
}
