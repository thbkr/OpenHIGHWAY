use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use super::*;
use crate::SynthesisInputs;

mod hazards;

const TOP: &str = "module top (
  input logic clk_a, clk_b, rst_n, enable,
  input logic [7:0] data_in,
  output logic [7:0] data_out,
  output logic done
);
  logic [7:0] a;
  always_ff @(posedge clk_a or negedge rst_n) if (!rst_n) a <= '0; else if (enable) a <= data_in;
  always_ff @(posedge clk_b) begin data_out <= a; done <= enable; end
endmodule
";
/// Leaves nothing open.
const COMPLETE: &str = "create_clock -name a -period 10 [get_ports clk_a]
create_clock -name b -period 7.5 [get_ports clk_b]
set_clock_groups -asynchronous -group [get_clocks a] -group [get_clocks b]
set_input_delay 2 -clock a [all_inputs -no_clocks]
set_output_delay 2 -clock b [all_outputs]
";

/// Results of `puts`, and variables, are of interest here.
#[derive(Default)]
struct Shell {
    shown: Vec<String>,
    skipped: Vec<(u32, String)>,
}

impl tcl::Commands for Shell {
    fn call(&mut self, line: u32, name: &str, arguments: &[String]) -> Option<String> {
        (name == "show").then(|| {
            self.shown.push(format!("{line}: {}", arguments.join("|")));
            String::new()
        })
    }

    fn read(&mut self, path: &str) -> Option<String> {
        (path == "more.tcl").then(|| "show included\nreturn\nshow never".into())
    }

    fn skipped(&mut self, line: u32, name: &str, _script: &str) {
        self.skipped.push((line, name.into()));
    }
}

fn run(script: &str) -> Shell {
    let mut shell = Shell::default();
    Interpreter::new(&mut shell).run(script, 1);
    shell
}

#[test]
fn words_are_read_like_in_tcl() {
    let shell = run(r#"# A comment \
show not a command
set name clk; set list {a {b c} "d e"}
show $name ${name}_i "$name \[x\]" {$name [x]} data\[3\] data[3] bus[*] [list a {b c}] ;# end
show a \
  b
show {*}$list $unknown
"#);
    assert_eq!(
        shell.shown[0],
        "4: clk|clk_i|clk [x]|$name [x]|data[3]|data[3]|bus[*]|a {b c}"
    );
    assert_eq!(shell.shown[1], "5: a|b");
    assert_eq!(shell.shown[2], format!("7: a|b c|d e|{}", tcl::UNKNOWN));
}

#[test]
fn calculations_and_lists_work() {
    let shell = run(r#"set p 10.0
show [expr $p * 0.2] [expr {($p + 2) / 4 - 1}] [expr {7 / 2}] [expr {1 ? "x" : "y"}] [expr {-2 ** 2}]
show [expr {$p > 5 && "a" ne "b"}] [expr {"x" in {x y}}] [expr {round(2.6)}] [expr {$q + 1}]
set l [list a b c d]; lappend l e
show [llength $l] [lindex $l end-1] [lrange $l 1 2] [lsearch $l c] [lsearch $l z] [lreplace $l 0 1]
show [lreplace $l -1 -1] [join $l ,] [split a/b /] [string match d* data] [info exists p] [info exists q]
"#);
    let unknown = tcl::UNKNOWN;
    assert_eq!(shell.shown[0], "2: 2|2|3|x|4");
    assert_eq!(shell.shown[1], format!("3: 1|1|3|{unknown}"));
    assert_eq!(shell.shown[2], "5: 5|d|b c|2|-1|c d e");
    assert_eq!(shell.shown[3], "6: a b c d e|a,b,c,d,e|a b|1|1|0");
}

#[test]
fn loops_conditions_and_procedures_work() {
    let shell = run(
        r#"foreach {a b} {1 2 3 4} { show $a$b; if {$a == 3} { break } }
foreach a {1 2} b {x y} {
  if {$a == 1} { continue } elseif {$b eq "y"} { show $a $b } else { show no }
}
for {set i 0} {$i < 3} {incr i} { show $i }
proc twice {x {y 5}} { set z [expr {$x * 2}]; return "$z $y"; show never }
show [twice 4] [info exists z]
source more.tcl
show after
exit
show never
"#,
    );
    let expected = [
        "1: 12",
        "1: 34",
        "3: 2|y",
        "5: 0",
        "5: 1",
        "5: 2",
        "7: 8 5|0",
        "1: included",
        "9: after",
    ];
    assert_eq!(shell.shown, expected);
    assert!(shell.skipped.is_empty());

    let unknown = run("if {$::env(X)} { show a } else { show b }\nsource $dir/x.sdc\nshow c");
    assert_eq!(unknown.shown, ["3: c"]);
    assert_eq!(unknown.skipped, [(1, "if".into()), (2, "source".into())]);
}

#[test]
fn broken_scripts_end() {
    for script in [
        "set x {a b",
        "show \"a",
        "show [show [",
        "show $",
        "}",
        "]",
        "\\",
        "expr (((",
        "while {1} {}",
        "proc f {} { f }; f",
        "foreach x",
        "if",
        "if 1",
        "expr {1 +}",
        "for {} 1 {} {}",
        "proc f x { f [f $x] }\nf 1",
    ] {
        run(script);
    }
    run(&"[".repeat(10_000));
    run(&format!("expr {}", "(".repeat(10_000)));
    run(&format!("set x {}", "{".repeat(10_000)));
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("openhighway-sdc-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("rtl")).unwrap();
        fs::write(dir.join("rtl/top.sv"), TOP).unwrap();
        Self(dir)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn project(&self, backend: &str, config: Value) -> ProjectManifest {
        let pdk = if config["pdk"] == "asap7" {
            "asap7"
        } else {
            "sky130hd"
        };
        serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": pdk, "backend_id": backend,
            "top_module": "top", "source_files": ["rtl/top.sv"], "target": { "kind": "local" },
            "config": config, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn check(
        &self,
        backend: &str,
        config: Value,
        checks: Option<&SetupChecks>,
    ) -> Result<SdcAuditResponse> {
        let project = self.project(backend, config);
        audit_constraints(&Workspace::open(&self.0).unwrap(), &project, checks)
    }

    fn sdc(&self, text: &str) -> SdcAuditResponse {
        self.write("top.sdc", text);
        self.check("orfs", json!({ "custom_sdc_file": "top.sdc" }), None)
            .unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn codes(response: &SdcAuditResponse) -> Vec<&str> {
    response
        .issues
        .iter()
        .map(|issue| issue.code.as_str())
        .collect()
}

/// Name, period and sources.
fn clocks(response: &SdcAuditResponse) -> Vec<(&str, Option<f64>, String)> {
    let clocks = response.defined_clocks.iter();
    clocks
        .map(|c| (c.name.as_str(), c.period_ns, c.ports.join(" ")))
        .collect()
}

#[test]
fn complete_constraints_pass() {
    let dir = Dir::new("complete");
    let response = dir.sdc(COMPLETE);
    assert!(
        response.passed && response.issues.is_empty(),
        "{response:?}"
    );
    assert_eq!(response.sdc_path.as_deref(), Some("top.sdc"));
    let expected = [
        ("a", Some(10.0), "clk_a".to_string()),
        ("b", Some(7.5), "clk_b".to_string()),
    ];
    assert_eq!(clocks(&response), expected);
    assert_eq!(
        response.summary,
        "2 clocks defined, all inputs and outputs constrained"
    );
    // The end of lines on Windows makes no difference, and neither does a continued line.
    let windows = COMPLETE
        .replace(" -group", " \\\n  -group")
        .replace('\n', "\r\n");
    assert!(dir.sdc(&windows).issues.is_empty());
}

#[test]
fn ports_that_are_not_known_are_not_called_constrained() {
    let dir = Dir::new("unknown-ports");
    // The top module is in none of the sources, or has another name there.
    dir.write(
        "rtl/top.sv",
        "module other (input logic clk_a); endmodule\n",
    );
    let response = dir.sdc("create_clock -name a -period 10 [get_ports clk_a]");
    assert_eq!(codes(&response), ["unknown_ports"]);
    assert_eq!(
        response.summary,
        "1 clock defined, inputs and outputs not checked, because the ports of 'top' are not known"
    );
    // The same if something else is wrong.
    let response = dir.sdc("set_input_delay 1 [all_inputs]");
    assert!(!response.passed, "{response:?}");
    assert_eq!(
        response.summary,
        "0 clocks defined, inputs and outputs not checked, because the ports of 'top' are not known, 1 error, 0 warnings"
    );
}

#[test]
fn ports_without_delay_are_errors() {
    let dir = Dir::new("ports");
    let text = COMPLETE
        .replace("[all_inputs -no_clocks]", "[get_ports {data_in[*]}]")
        .replace("[all_outputs]", "[get_ports {data_out[7:1] done}]");
    let response = dir.sdc(&text);
    // Neither the clocks nor the reset, and `data_out` because of one of its bits.
    assert_eq!(response.unconstrained_inputs, ["enable"]);
    assert_eq!(response.unconstrained_outputs, ["data_out"]);
    assert_eq!(
        codes(&response),
        ["missing_input_delay", "missing_output_delay"]
    );
    assert_eq!(response.issues[0].port_or_pin.as_deref(), Some("enable"));
    assert_eq!(response.issues[0].severity, DiagnosticSeverity::Error);
    assert!(!response.passed);

    let rest = "\nset_false_path -from [get_ports enable]\nforeach i {0} { set_max_delay 3 -to [get_ports data_out[$i]] }\n";
    let response = dir.sdc(&(text + rest));
    assert!(
        response.passed && response.issues.is_empty(),
        "{response:?}"
    );
}

#[test]
fn clocks_have_to_be_defined() {
    let dir = Dir::new("clocks");
    let response = dir.sdc("# create_clock -period 10 [get_ports clk_a]\n");
    assert_eq!(response.issues[0].code, "no_clocks_defined");
    assert!(response.issues[0].detail.contains("clk_a, clk_b"));
    assert!(!response.passed && response.defined_clocks.is_empty());

    let one = "create_clock -period 10 clk_a\nset_input_delay 1 -clock clk_a [all_inputs]\nset_output_delay 1 [all_outputs]\n";
    let response = dir.sdc(one);
    assert_eq!(codes(&response), ["undefined_clock"]);
    assert_eq!(response.issues[0].port_or_pin.as_deref(), Some("clk_b"));
    assert_eq!(clocks(&response), [("clk_a", Some(10.0), "clk_a".into())]);
    let constant = one.to_string() + "set_case_analysis 0 [get_ports clk_b]\n";
    let response = dir.sdc(&constant);
    assert_eq!(codes(&response), ["case_analysis_present"]);
    assert!(response.passed && response.issues[0].detail.contains("clk_b is a clock"));
}

#[test]
fn the_relationship_of_clocks_has_to_be_given() {
    let dir = Dir::new("groups");
    let groups = "set_clock_groups -asynchronous -group [get_clocks a] -group [get_clocks b]";
    let related = |line: &str| dir.sdc(&COMPLETE.replace(groups, line));
    for line in [
        "",
        "# set_clock_groups -asynchronous \\\n#  -group a -group b",
        "set_false_path -from [get_ports enable] -to [get_ports done]",
        // This clock only stands for something outside.
        "create_clock -name outside -period 10",
    ] {
        let response = related(line);
        assert!(response.missing_clock_groups, "{line}");
        assert_eq!(codes(&response), ["missing_clock_groups"]);
        assert!(response.passed, "only a warning");
    }
    // This does not tell it either, and hides the paths within a clock.
    let response = related("set_false_path -from [get_clocks a] -to [get_clocks a]");
    let expected = ["missing_clock_groups", "overbroad_false_path"];
    assert_eq!(codes(&response), expected);
    for line in [
        "set_false_path -from [get_clocks a] -to [get_clocks b]",
        "set_false_path -from [get_clocks {a b}] -to [get_clocks {a b}]",
        "set_false_path -from [get_clocks a]",
        "set_max_delay 5 -from [get_clocks a] -to [get_clocks b]",
        "set_clock_groups -logically_exclusive -group a -group b",
    ] {
        assert!(!related(line).missing_clock_groups, "{line}");
    }

    // A divided clock belongs to the one that it is made from.
    let divided = COMPLETE.replace(
        "create_clock -name b -period 7.5",
        "create_generated_clock -name b -divide_by 4 -source [get_ports clk_a]",
    );
    let response = dir.sdc(&divided.replace(groups, ""));
    assert!(!response.missing_clock_groups);
    assert_eq!(response.defined_clocks[1].period_ns, Some(40.0));
}

#[test]
fn comments_only_begin_in_front_of_commands() {
    let dir = Dir::new("comments");
    let groups = "set_clock_groups -asynchronous -group [get_clocks a] -group [get_clocks b]";
    let audit = |changed: &str| dir.sdc(&COMPLETE.replace(groups, changed));
    let error = |response: &SdcAuditResponse, code: &str| {
        let issue = response.issues.iter().find(|issue| issue.code == code);
        let issue = issue.unwrap_or_else(|| panic!("{:?}", response.issues));
        assert!(issue.detail.contains("Line 3"), "{issue:?}");
        issue.severity == DiagnosticSeverity::Error
    };
    for own_line in [
        format!("{groups} ;# independent"),
        format!("# {groups} # x\n{groups}"),
        "set_clock_groups -async -group a -group {b}".to_string(),
    ] {
        let response = audit(&own_line);
        assert_eq!(codes(&response), Vec::<&str>::new(), "{own_line}");
        assert!(response.passed && !response.missing_clock_groups);
    }
    // The groups are gone.
    for cut in [
        "set_clock_groups -asynchronous # -group [get_clocks a] -group [get_clocks b]",
        "set_clock_groups -asynchronous #-group [get_clocks a] -group [get_clocks b]",
        "set_clock_groups -asynchronous # both \\\n  -group [get_clocks a] -group [get_clocks b]",
    ] {
        let response = audit(cut);
        assert_eq!(
            codes(&response),
            ["missing_clock_groups", "misplaced_comment"],
            "{cut}"
        );
        assert!(error(&response, "misplaced_comment"));
        assert!(!response.passed && response.missing_clock_groups);
    }
    let response = audit("set_clock_groups -asynchronous # both\n  -group a -group b");
    assert!(error(&response, "misplaced_comment"));
    assert!(codes(&response).contains(&"broken_command"));
    // OpenSTA takes the groups, and warns.
    let response = audit(&format!("{groups} # independent"));
    assert_eq!(codes(&response), ["misplaced_comment"]);
    assert!(!error(&response, "misplaced_comment") && response.passed);
    // It does not take a delay.
    let delay = "set_input_delay 2 -clock a [all_inputs -no_clocks]";
    let response = dir.sdc(&COMPLETE.replace(delay, &format!("{delay} # outside")));
    assert_eq!(codes(&response), ["misplaced_comment"]);
    assert!(!response.passed);

    let response = audit("set_clock_groups -asynchronous");
    assert!(!error(&response, "incomplete_clock_groups") && response.missing_clock_groups);
    let response = audit("set_clock_groups -group a -group b");
    assert!(error(&response, "incomplete_clock_groups") && response.missing_clock_groups);
    // Other uses of the character.
    let response = audit(&format!(
        "{groups} -comment \"# 1\" ; puts # ; set c {{#}} ; set l [split a#b #]"
    ));
    assert_eq!(codes(&response), Vec::<&str>::new());
}

#[test]
fn the_flow_has_a_default_clock() {
    let dir = Dir::new("default-clock");
    dir.write(
        "rtl/top.sv",
        "module top (input clk, d, output reg q); always @(posedge clk) q <= d; endmodule\n",
    );
    for (backend, key, name) in [
        ("orfs", "clock_period_ns", "core_clock"),
        ("librelane", "CLOCK_PERIOD", "clk"),
    ] {
        let period = |config: Value| {
            let response = dir.check(backend, config, None).unwrap();
            assert_eq!(codes(&response), ["default_constraints"], "{response:?}");
            assert_eq!(response.defined_clocks[0].name, name);
            response.defined_clocks[0].period_ns
        };
        assert_eq!(period(json!({})), Some(10.0));
        assert_eq!(period(json!({key: null})), Some(10.0));
        assert_eq!(period(json!({key: 4.5})), Some(4.5));
        assert_eq!(period(json!({key: "2.5"})), Some(2.5));
    }
}

#[test]
fn constraints_for_nothing_are_told() {
    let dir = Dir::new("unknown");
    let text = COMPLETE.to_string()
        + "set_input_delay 1 -clock c [get_ports enable]\nset_output_delay 1 -clock a [get_ports dout]\nset_load 1 [get_ports -quiet nothing]\n";
    let response = dir.sdc(&text);
    assert_eq!(codes(&response), ["unknown_object"]);
    let detail = &response.issues[0].detail;
    assert!(detail.contains("clock c in line 6"), "{detail}");
    assert!(detail.contains("port dout in line 7") && !detail.contains("nothing"));
}

#[test]
fn settings_of_the_project_are_known() {
    let dir = Dir::new("settings");
    let text = "set clk $::env(CLOCK_PORT)
create_clock -name $clk -period $::env(CLOCK_PERIOD) [get_ports $clk]
create_clock -name b -period [expr $::env(CLOCK_PERIOD) * 2] [get_ports clk_b]
set index [lsearch [all_inputs] [get_ports $clk]]
set rest [lreplace [all_inputs] $index $index \"\"]
set_input_delay [expr $::env(CLOCK_PERIOD) * $::env(IO_DELAY_CONSTRAINT) / 100] -clock $clk $rest
source common/outputs.sdc
set_clock_groups -asynchronous -group $clk -group b
";
    dir.write("sdc/top.sdc", text);
    let outputs = "set_output_delay 1 -clock b [all_outputs]";
    dir.write("sdc/common/outputs.sdc", outputs);
    let config = json!({ "CLOCK_PORT": "clk_a", "CLOCK_PERIOD": 4.0,
        "extra_json": { "PNR_SDC_FILE": "dir::sdc/top.sdc" } });
    let response = dir.check("librelane", config.clone(), None).unwrap();
    assert!(response.issues.is_empty(), "{response:?}");
    assert_eq!(response.sdc_path.as_deref(), Some("sdc/top.sdc"));
    assert_eq!(response.defined_clocks[1].period_ns, Some(8.0));

    // Without the included file, nothing is certain.
    fs::remove_file(dir.0.join("sdc/common/outputs.sdc")).unwrap();
    let response = dir.check("librelane", config.clone(), None).unwrap();
    assert_eq!(codes(&response), ["missing_output_delay", "not_understood"]);
    assert!(response.passed);
    // OpenSTA knows it.
    let mut checks = SetupChecks {
        outputs_without_delay: Some(vec!["data_out[3]".into()]),
        ..SetupChecks::default()
    };
    let known = dir
        .check("librelane", config.clone(), Some(&checks))
        .unwrap();
    assert_eq!(known.unconstrained_outputs, ["data_out"]);
    assert!(!known.passed);
    checks.outputs_without_delay = Some(vec![]);
    let known = dir.check("librelane", config, Some(&checks)).unwrap();
    assert_eq!(codes(&known), ["not_understood"]);
}

#[test]
fn projects_without_own_constraints_are_checked_as_well() {
    let dir = Dir::new("default");
    let config = json!({ "clock_port": "clk_a", "clock_period_ns": "5" });
    let response = dir.check("orfs", config.clone(), None).unwrap();
    assert_eq!(response.sdc_path, None);
    assert_eq!(codes(&response), ["undefined_clock", "default_constraints"]);
    assert_eq!(
        clocks(&response),
        [("core_clock", Some(5.0), "clk_a".into())]
    );
    let generated = ".openhighway-work/p/constraint.sdc";
    dir.write(generated, COMPLETE);
    let response = dir.check("orfs", config, None).unwrap();
    assert_eq!(response.sdc_path.as_deref(), Some(generated));
    assert!(response.issues.is_empty());

    let response = dir.check(
        "librelane",
        json!({ "CLOCK_PORT": "clk_b", "CLOCK_PERIOD": 8 }),
        None,
    );
    let response = response.unwrap();
    assert_eq!(clocks(&response), [("clk_b", Some(8.0), "clk_b".into())]);

    let missing = dir.check("orfs", json!({ "custom_sdc_file": "none.sdc" }), None);
    assert!(matches!(missing, Err(CoreError::NotFound(_))));
    let outside = dir.check("orfs", json!({ "custom_sdc_file": "../none.sdc" }), None);
    assert!(outside.is_err());
    let analog = dir.check("spice", json!({}), None);
    assert!(matches!(analog, Err(CoreError::Config(_))));
}

#[test]
fn times_depend_on_the_platform() {
    let dir = Dir::new("units");
    dir.write("top.sdc", "create_clock -period 500 [get_ports clk_a]\n");
    let config = json!({ "custom_sdc_file": "top.sdc", "pdk": "asap7" });
    let response = dir.check("orfs", config, None).unwrap();
    assert_eq!(response.defined_clocks[0].period_ns, Some(0.5));
}

#[test]
fn results_of_the_tool_are_added() {
    let dir = Dir::new("tool");
    dir.write("top.sdc", COMPLETE);
    let config = json!({ "custom_sdc_file": "top.sdc" });
    let checks = SetupChecks {
        unconstrained_endpoints: 12,
        unclocked_pins: 3,
        combinational_loops: 1,
        ..SetupChecks::default()
    };
    let response = dir.check("orfs", config, Some(&checks)).unwrap();
    assert_eq!(response.unconstrained_endpoints, 12);
    let expected = [
        "unclocked_registers",
        "unconstrained_endpoints",
        "combinational_loops",
    ];
    assert_eq!(codes(&response), expected);
    assert!(!response.passed);
}

/// What the audit offers as a fix has to be one.
#[test]
fn generated_constraints_pass() {
    let dir = Dir::new("starter");
    dir.write("top.sdc", "create_clock -name clk_a -period 10 [get_ports clk_a]\ncreate_clock -name clk_b -period 8 [get_ports clk_b]\n");
    let config = json!({ "custom_sdc_file": "top.sdc", "clock_period_ns": 10 });
    let before = dir.check("orfs", config, None).unwrap();
    assert!(before.missing_clock_groups);

    let project = dir.project("orfs", json!({ "clock_period_ns": 10 }));
    let request = serde_json::from_value(json!({ "project": project })).unwrap();
    let workspace = Workspace::open(&dir.0).unwrap();
    let written = crate::generate_starter_sdc(&workspace, &request).unwrap();
    assert_eq!(written.clock_ports, ["clk_a", "clk_b"]);
    let after = dir.sdc(&written.content);
    assert!(
        !after.missing_clock_groups,
        "{after:?}\n{}",
        written.content
    );
    assert_eq!(after.defined_clocks.len(), 2);
    assert!(!codes(&after).contains(&"missing_clock_groups"));
}

#[test]
fn delays_have_to_fit_the_direction_of_the_port() {
    let dir = Dir::new("direction");
    let extra = "set_output_delay 2 -clock a [get_ports enable]
set_input_delay 2 -clock b [get_ports {data_out[3] done}]
";
    let response = dir.sdc(&(COMPLETE.to_string() + extra));
    assert_eq!(
        codes(&response),
        ["delay_direction_mismatch", "delay_direction_mismatch"]
    );
    assert!(!response.passed);
    let [outputs, inputs] = [&response.issues[0], &response.issues[1]];
    assert_eq!(outputs.port_or_pin, None);
    assert!(
        outputs
            .detail
            .starts_with("set_input_delay is used for data_out[3] in line 7, done in line 7, but they are outputs."),
        "{outputs:?}"
    );
    assert_eq!(inputs.port_or_pin.as_deref(), Some("enable"));
    assert!(
        inputs
            .detail
            .starts_with("set_output_delay is used for enable in line 6, but it is an input.")
            && inputs.detail.ends_with("Use set_input_delay instead."),
        "{inputs:?}"
    );
    // It is no constraint for the port either.
    let only = COMPLETE.replace("set_input_delay 2 -clock a [all_inputs -no_clocks]", "");
    let response = dir.sdc(&(only + "set_output_delay 2 [all_inputs -no_clocks]\n"));
    assert_eq!(response.unconstrained_inputs, ["enable", "data_in"]);
}

/// A chip whose padring has the ports of `TOP`, apart from `done`.
fn chip(dir: &Dir, config: Value) -> ProjectManifest {
    let mut project = dir.project("orfs", config);
    let mut pads = Vec::new();
    let mut pad = |role: &str, signal: &str| {
        let name = format!("p{}", pads.len());
        pads.push(json!({
            "instance_name": name, "edge": "north", "order": pads.len(), "role": role, "signal_name": signal
        }));
    };
    for signal in ["clk_a", "clk_b", "rst_n", "enable"] {
        pad("digital_in", signal);
    }
    for bit in 0..8 {
        pad("digital_in", &format!("data_in[{bit}]"));
        pad("digital_out", &format!("data_out[{bit}]"));
    }
    let floorplan = json!({ "padring": {
        "enabled": true, "die_width_um": 3000.0, "die_height_um": 3000.0, "pad_ring_margin_um": 400.0, "pads": pads
    } });
    project.floorplan = Some(serde_json::from_value(floorplan).unwrap());
    project
}

#[test]
fn constraints_of_a_chip_are_for_its_pads() {
    let dir = Dir::new("chip");
    let audit = |project: &ProjectManifest| {
        audit_constraints(&Workspace::open(&dir.0).unwrap(), project, None).unwrap()
    };
    let at_pads = COMPLETE
        .replace("get_ports clk_a", "get_ports clk_a_PAD")
        .replace("get_ports clk_b", "get_ports clk_b_PAD");
    dir.write("chip.sdc", &at_pads);
    let mut project = chip(&dir, json!({ "custom_sdc_file": "chip.sdc" }));
    let response = audit(&project);
    assert!(
        response.passed && response.issues.is_empty(),
        "{response:?}"
    );
    assert_eq!(response.defined_clocks[0].ports, ["clk_a_PAD"]);

    // The ports of the design are inside of the chip.
    dir.write("chip.sdc", COMPLETE);
    let response = audit(&project);
    assert_eq!(
        codes(&response),
        ["undefined_clock", "unknown_object"],
        "{response:?}"
    );
    assert!(
        response.issues[0].detail.contains("clk_a_PAD, clk_b_PAD"),
        "{response:?}"
    );

    // Pads tell the direction, though the Verilog of the chip has only `inout` ports.
    let wrong = "set_output_delay 1 -clock a [get_ports enable_PAD]\nset_input_delay 1 -clock b [get_ports data_out_PAD[2]]\n";
    dir.write("chip.sdc", &(at_pads.clone() + wrong));
    let response = audit(&project);
    assert_eq!(
        codes(&response),
        ["delay_direction_mismatch", "delay_direction_mismatch"]
    );
    let rest = at_pads.replace("[all_inputs -no_clocks]", "[get_ports data_in_PAD]");
    dir.write("chip.sdc", &rest);
    assert_eq!(audit(&project).unconstrained_inputs, ["enable_PAD"]);

    // What the flow writes itself has the pads as well.
    project.config = serde_json::from_value(json!({ "clock_port": "clk_a" })).unwrap();
    let response = audit(&project);
    assert_eq!(response.defined_clocks[0].ports, ["clk_a_PAD"]);
    assert_eq!(codes(&response), ["undefined_clock", "default_constraints"]);
    assert!(response.issues[0].detail.contains("use clk_b_PAD as"));
    // That of an earlier run without the padring says nothing about the next one.
    let generated = format!("{}/constraint.sdc", work_dir("p"));
    let earlier = "current_design top\ncreate_clock -period 10 [get_ports {clk_a}]\n";
    dir.write(&generated, earlier);
    assert_eq!(audit(&project).sdc_path, None);
    dir.write(
        &generated,
        &earlier
            .replace("top", "top_chip")
            .replace("clk_a", "clk_a_PAD"),
    );
    let response = audit(&project);
    assert_eq!(response.sdc_path, Some(generated));
    assert_eq!(response.defined_clocks[0].ports, ["clk_a_PAD"]);

    // A padring that is off changes nothing.
    let plan = project
        .floorplan
        .as_mut()
        .unwrap()
        .padring
        .as_mut()
        .unwrap();
    plan.enabled = false;
    let response = audit(&project);
    assert_eq!(response.defined_clocks[0].ports, ["clk_a"]);
}

#[test]
fn pads_need_no_constraint_in_the_other_direction() {
    let dir = Dir::new("pads");
    let at_pads = COMPLETE
        .replace("get_ports clk_a", "get_ports clk_a_PAD")
        .replace("get_ports clk_b", "get_ports clk_b_PAD");
    dir.write("chip.sdc", &at_pads);
    let mut project = chip(&dir, json!({ "custom_sdc_file": "chip.sdc" }));
    let workspace = Workspace::open(&dir.0).unwrap();
    let names = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let inputs = names(&[
        "clk_a_PAD",
        "clk_b_PAD",
        "data_in_PAD[0]",
        "enable_PAD",
        "rst_n_PAD",
    ]);
    let checks = |more: &[&str]| SetupChecks {
        inputs_without_delay: names(&["data_out_PAD[0]", "data_out_PAD[1]"]),
        outputs_without_delay: Some(inputs.clone()),
        unconstrained_endpoints: (inputs.len() + more.len()) as u64,
        endpoint_names: [inputs.clone(), names(more)].concat(),
        ..Default::default()
    };
    let response = audit_constraints(&workspace, &project, Some(&checks(&[]))).unwrap();
    assert!(
        response.passed && response.issues.is_empty(),
        "{response:?}"
    );
    assert_eq!(response.unconstrained_endpoints, 0);
    // Those of registers and outputs are real.
    let more = ["data_out_PAD[3]", "u_core/q_reg/D"];
    let response = audit_constraints(&workspace, &project, Some(&checks(&more))).unwrap();
    assert_eq!(response.unconstrained_endpoints, 2);
    assert_eq!(codes(&response), ["unconstrained_endpoints"]);

    // The start of a constraint file has the directions as well.
    let request = openhighway_core::GenerateSdcRequest {
        project: project.clone(),
        output_path: Some("start.sdc".into()),
        clock_ports: vec![],
        default_period_ns: None,
    };
    let written = crate::generate_starter_sdc(&workspace, &request).unwrap();
    let text = written.content.split_whitespace().collect::<Vec<_>>();
    let text = text.join(" ");
    let outputs = (0..8).map(|bit| format!("data_out_PAD[{bit}]"));
    let outputs = outputs.collect::<Vec<_>>().join(" ");
    assert!(
        text.contains(&format!("[get_ports {{{outputs}}}]")),
        "{text}"
    );
    let inputs = "[get_ports {rst_n_PAD enable_PAD data_in_PAD[0] ";
    assert!(text.contains(inputs), "{text}");
    assert!(!text.contains("set_output_delay 2 -clock clk_a_PAD [all_outputs]"));
    let key = "custom_sdc_file".to_string();
    project.config.insert(key, json!("start.sdc"));
    let response = audit_constraints(&workspace, &project, None).unwrap();
    assert!(
        response.passed && response.issues.is_empty(),
        "{response:?}"
    );
}

/// Without them, the audit would only miss the module that is in there, which is no error.
#[test]
fn missing_sources_are_errors() {
    let dir = Dir::new("gone");
    dir.write("top.sdc", COMPLETE);
    let config = json!({ "custom_sdc_file": "top.sdc" });
    let mut project = dir.project("orfs", config);
    let workspace = Workspace::open(&dir.0).unwrap();
    let audit = |project: &ProjectManifest| audit_constraints(&workspace, project, None);
    assert!(audit(&project).unwrap().passed);

    // Lists of sources matter as much as the sources themselves.
    for missing in ["rtl/gone.v", "rtl/gone.svh", "rtl/gone.f"] {
        project.source_files = vec!["rtl/top.sv".into(), missing.into()];
        let error = audit(&project).unwrap_err().to_string();
        let expected =
            format!("Source file is missing: '{missing}' does not exist in the workspace.");
        assert!(error.contains(&expected), "{error}");
    }
}

#[test]
fn filelists_are_no_sources() {
    let dir = Dir::new("filelist");
    dir.write("top.sdc", COMPLETE);
    let mut project = dir.project("orfs", json!({ "custom_sdc_file": "top.sdc" }));
    let workspace = Workspace::open(&dir.0).unwrap();
    let refused = |project: &ProjectManifest| match audit_constraints(&workspace, project, None) {
        Err(CoreError::Config(text)) => text,
        other => panic!("{other:?}"),
    };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    dir.write("rtl/design.f", "top.sv\n");
    project.source_files.push("rtl/design.f".into());
    assert_eq!(refused(&project), list);
    dir.write("rtl/design.f", "top.sv\nunused.sv\n");
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/unused.sv', which does not exist in the workspace.";
    assert_eq!(refused(&project), format!("{list} {missing}"));
    project.source_files.remove(0);
    assert_eq!(refused(&project), format!("{list} {missing}"));
}

/// No port and no register is without constraints then, which is not the same as a complete set of constraints.
#[test]
fn projects_without_code_are_refused() {
    let dir = Dir::new("empty");
    dir.write("top.sdc", COMPLETE);
    dir.write("amp.spice", ".subckt amp in out\n.ends\n");
    dir.write("rtl/defs.vh", "`define WIDTH 8\n");
    dir.write("rtl/types.svh", "typedef logic [7:0] byte_t;\n");
    let workspace = Workspace::open(&dir.0).unwrap();
    for (backend, key) in [("orfs", "custom_sdc_file"), ("librelane", "PNR_SDC_FILE")] {
        for config in [json!({}), json!({ key: "top.sdc" })] {
            let mut project = dir.project(backend, config);
            // Headers are only parts of other files.
            let headers = ["rtl/defs.vh", "rtl/types.svh"];
            for sources in [&[][..], &["amp.spice"], &headers[..1], &headers] {
                project.source_files = sources.iter().map(|path| path.to_string()).collect();
                let answer = audit_constraints(&workspace, &project, None);
                let Err(CoreError::Config(text)) = answer else {
                    panic!("{answer:?}")
                };
                assert_eq!(text, "the project has no Verilog sources to check");
            }
        }
    }
}

#[test]
fn designs_with_missing_modules_do_not_pass() {
    let dir = Dir::new("incomplete");
    let sdc = "create_clock -period 5 [get_ports clk]\nset_input_delay 1 [get_ports d]\nset_output_delay 1 [get_ports q]\n";
    dir.write("top.sdc", sdc);
    let top = |instances: &str| {
        let ports = "input logic clk, d, output logic q";
        let code = format!(
            "module top ({ports});\nalways_ff @(posedge clk) q <= d;\n{instances}\nendmodule\n"
        );
        dir.write("rtl/top.sv", &code);
    };
    let mut project = dir.project("orfs", json!({ "custom_sdc_file": "top.sdc" }));
    let workspace = Workspace::open(&dir.0).unwrap();
    let audit = |project: &ProjectManifest| audit_constraints(&workspace, project, None).unwrap();

    top("");
    let complete = audit(&project);
    assert!(
        complete.passed && complete.issues.is_empty(),
        "{complete:?}"
    );

    let cell = "sky130_fd_sc_hd__buf_1";
    let instances = "dma u_dma (.clk(clk));\nuart u_uart (.clk(clk));\nram u_ram (.clk(clk));";
    top(&format!("{instances}\n{cell} u_buf (.A(d), .X());"));
    let ram = json!({ "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds" });
    project.macros = vec![serde_json::from_value(ram).unwrap()];
    let incomplete = audit(&project);
    assert!(!incomplete.passed);
    let [issue] = &incomplete.issues[..] else {
        panic!("{incomplete:?}")
    };
    assert_eq!(issue.severity, DiagnosticSeverity::Error);
    assert_eq!(issue.code, "missing_modules");
    // Neither the macro of the project nor the cell of the PDK.
    let names = "These modules are not in the sources: dma, uart. ";
    assert!(issue.detail.starts_with(names), "{}", issue.detail);
    let summary = "1 clock defined, 0 inputs and 0 outputs without delay, 1 error, 0 warnings, modules not in the sources: dma, uart";
    assert_eq!(incomplete.summary, summary);

    // Only macros that the project has are known.
    project.macros.clear();
    assert!(audit(&project).summary.ends_with(": dma, ram, uart"));
    dir.write("rtl/more.sv", "module dma (input clk); endmodule\nmodule uart (input clk); endmodule\nmodule ram (input clk); endmodule\n");
    project.source_files.push("rtl/more.sv".into());
    assert!(audit(&project).passed);

    // Synthesis stops at missing modules. Where it did not, the settings of the flow have more of them.
    project.source_files.pop();
    let past = SystemTime::now() - Duration::from_secs(3600);
    let source = fs::File::options()
        .write(true)
        .open(dir.0.join("rtl/top.sv"))
        .unwrap();
    source.set_modified(past).unwrap();
    let inputs = SynthesisInputs::of(&workspace, &project);
    let netlist = r#"{"modules": {"top": {"ports": {}, "cells": {}, "netnames": {}}}}"#;
    dir.write(
        ".openhighway-work/p/results/sky130hd/top/base/1_openhighway_rtl.json",
        netlist,
    );
    inputs.save(&workspace, &project.id).unwrap();
    assert!(audit(&project).passed);
    // The netlist says nothing about another set of sources.
    project.source_files.push("rtl/more.sv".into());
    project.source_files.remove(0);
    dir.write(
        "rtl/more.sv",
        "module top (input clk, d, output q); dma u_dma (.clk(clk)); endmodule",
    );
    assert!(audit(&project).summary.ends_with(": dma"));
}

#[test]
fn limits_of_the_project_are_found() {
    let dir = Dir::new("limits");
    let workspace = Workspace::open(&dir.0).unwrap();
    let limits = |backend: &str, config: Value| {
        let limits = OwnLimits::of(&workspace, &dir.project(backend, config));
        let of = |limits: Vec<OwnLimit>| {
            let limits = limits.into_iter();
            let texts = limits.map(|l| format!("{}:{:?} {:?}", l.path, l.line, l.value));
            texts.collect::<Vec<_>>().join(", ")
        };
        (of(limits.transitions), of(limits.capacitances))
    };
    dir.write(
        "top.sdc",
        "create_clock -period 10 [get_ports clk_a]
# set_max_transition 9 [current_design]
set fast 0.04
set_max_transition $fast [current_design]
if {$fast > 1} { set_max_transition 2 [current_design] }
set_max_capacitance -max [expr {$fast * 5}] [all_inputs]
set_max_transition [slowest_edge] [current_design]
",
    );
    let config = json!({ "custom_sdc_file": "top.sdc" });
    let (transitions, capacitances) = limits("orfs", config);
    assert_eq!(
        transitions,
        "top.sdc:Some(4) Some(0.04), top.sdc:Some(7) None"
    );
    assert_eq!(capacitances, "top.sdc:Some(6) Some(0.2)");

    // LibreLane has another file for the last checks.
    dir.write("pnr.sdc", "source limits.tcl\nset_max_transition 0.5");
    dir.write(
        "limits.tcl",
        "set_max_transition $::env(MAX_TRANSITION_CONSTRAINT)",
    );
    let config = json!({
        "PNR_SDC_FILE": "dir::pnr.sdc",
        "extra_json": { "SIGNOFF_SDC_FILE": "top.sdc", "MAX_TRANSITION_CONSTRAINT": 0.75 },
    });
    let (transitions, _) = limits("librelane", config);
    assert_eq!(
        transitions,
        "pnr.sdc:None Some(0.75), pnr.sdc:None Some(0.5), top.sdc:Some(4) Some(0.04), top.sdc:Some(7) None"
    );

    for (backend, config) in [
        ("orfs", json!({})),
        ("orfs", json!({ "custom_sdc_file": "missing.sdc" })),
        ("spice", json!({ "custom_sdc_file": "top.sdc" })),
    ] {
        assert_eq!(limits(backend, config), Default::default());
    }
}
