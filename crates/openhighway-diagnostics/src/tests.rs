use super::*;
use chrono::Utc;
use openhighway_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

fn request(backend: &str, logs: &[&str]) -> AnalyzeDiagnosticsRequest {
    AnalyzeDiagnosticsRequest {
        project: ProjectManifest {
            id: "p".into(),
            name: "Demo".into(),
            domain: DesignDomain::Digital,
            pdk: "sky130A".into(),
            backend_id: backend.into(),
            top_module: "top".into(),
            source_files: vec![
                "rtl/top.v".into(),
                "rtl/alu.sv".into(),
                "tb/ota.spice".into(),
            ],
            sim_files: vec![],
            sim_profiles: vec![],
            target: ExecutionTargetConfig::Local { tool_root: None },
            config: BTreeMap::new(),
            backend_configs: Default::default(),
            macros: vec![],
            floorplan: None,
            analog_setup: None,
            cosim_setup: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        },
        logs: logs.iter().map(|text| line(text)).collect(),
        metrics: None,
        failed_node_id: Some("failed".into()),
    }
}

fn line(text: &str) -> LogLine {
    LogLine {
        seq: 1,
        timestamp: Utc::now(),
        node_id: Some("node".into()),
        severity: LogSeverity::Stdout,
        text: text.into(),
    }
}

fn with_metrics(backend: &str, digital: DigitalMetrics) -> AnalyzeDiagnosticsRequest {
    AnalyzeDiagnosticsRequest {
        metrics: Some(RunMetrics {
            digital: Some(digital),
            ..Default::default()
        }),
        failed_node_id: None,
        ..request(backend, &[])
    }
}

/// The only diagnostic.
fn only(request: &AnalyzeDiagnosticsRequest) -> FlowDiagnostic {
    let mut found = analyze(request).diagnostics;
    assert_eq!(found.len(), 1, "{found:#?}");
    found.remove(0)
}

fn settings(diagnostic: &FlowDiagnostic) -> Vec<(&str, &Value, &str)> {
    let fixes = diagnostic.quick_fixes.iter();
    let settings = fixes.filter_map(|fix| match &fix.action {
        QuickFixAction::SetConfig {
            key,
            value,
            rerun_from_node,
        } => Some((key.as_str(), value, rerun_from_node.as_deref().unwrap())),
        _ => None,
    });
    settings.collect()
}

fn commands(diagnostic: &FlowDiagnostic) -> Vec<&str> {
    let fixes = diagnostic.quick_fixes.iter();
    let commands = fixes.filter_map(|fix| match &fix.action {
        QuickFixAction::RunCommandHint { command } => Some(command.as_str()),
        _ => None,
    });
    commands.collect()
}

fn image(diagnostic: &FlowDiagnostic) -> Option<&str> {
    let mut fixes = diagnostic.quick_fixes.iter();
    fixes.find_map(|fix| match &fix.action {
        QuickFixAction::SwitchTarget {
            target: ExecutionTargetConfig::Docker { image, .. },
        } => Some(image.as_str()),
        _ => None,
    })
}

#[test]
fn congestion_asks_for_more_space() {
    let logs = [
        "[INFO GRT-0096] Final congestion report:",
        "[ERROR GRT-0116] Global routing finished with congestion. Check the congestion regions in the DRC Viewer.",
    ];
    let mut request = request("orfs", &logs);
    let found = only(&request);
    assert_eq!(found.rule_id, "routing.congestion");
    assert_eq!(found.id, "routing.congestion-1");
    assert_eq!(found.severity, DiagnosticSeverity::Error);
    assert_eq!(found.node_id.as_deref(), Some("node"));
    assert_eq!(found.evidence.as_deref(), Some(logs[1]));
    assert_eq!(
        settings(&found),
        [
            ("core_utilization", &json!(32), "floorplan"),
            ("place_density", &json!(0.51), "floorplan"),
        ]
    );

    request.project.backend_id = "librelane".into();
    let config = &mut request.project.config;
    config.insert("FP_CORE_UTIL".into(), json!("70"));
    config.insert("PL_TARGET_DENSITY_PCT".into(), json!(80));
    let found = only(&request);
    assert_eq!(
        settings(&found),
        [
            ("FP_CORE_UTIL", &json!(56), "floorplan"),
            ("PL_TARGET_DENSITY_PCT", &json!(68.0), "floorplan"),
        ]
    );
    // The utilization has no effect on a chip of a given size.
    let config = &mut request.project.config;
    config.insert("DIE_AREA".into(), json!("0 0 100 100"));
    assert_eq!(
        settings(&only(&request)),
        [("PL_TARGET_DENSITY_PCT", &json!(68.0), "floorplan")]
    );
    // It cannot get any lower.
    request.project.config = BTreeMap::from([("FP_CORE_UTIL".into(), json!(1))]);
    assert!(only(&request).quick_fixes.is_empty());
}

#[test]
fn cells_that_do_not_fit_are_not_spread() {
    for text in [
        "[ERROR GPL-0301] Utilization 104.180 % exceeds 100%.",
        "[ERROR PDN-0185] Insufficient width (24.38 um) to add straps on layer met4 in grid \"grid\"",
    ] {
        let found = only(&request("orfs", &[text]));
        assert_eq!(found.title, "Core area is too small");
        let settings = settings(&found);
        assert_eq!(settings, [("core_utilization", &json!(32), "floorplan")]);
    }
}

#[test]
fn setup_violations_relax_the_clock() {
    let violated = DigitalMetrics {
        wns_ns: Some(-0.35),
        ..Default::default()
    };
    let mut request = with_metrics("orfs", violated);
    request.project.config = BTreeMap::from([("clock_period_ns".into(), json!("2"))]);
    let found = only(&request);
    assert_eq!(found.rule_id, "timing.setup_violation");
    assert_eq!(found.severity, DiagnosticSeverity::Warning);
    assert_eq!(found.evidence.as_deref(), Some("wns_ns = -0.350"));
    let period = json!(2.4);
    assert_eq!(settings(&found), [("clock_period_ns", &period, "synth")]);

    // The setting has no effect if the user brings the constraints.
    let mut custom = request.clone();
    let sdc = ("custom_sdc_file".to_string(), json!("rtl/top.sdc"));
    custom.project.config.extend([sdc]);
    let found = only(&custom);
    assert!(settings(&found).is_empty());
    assert_eq!(found.quick_fixes[0].label, "Open top.sdc");

    // Metrics decide if there are any.
    request.logs = vec![line("setup violation count 3"), line("wns max -0.8")];
    request.metrics.as_mut().unwrap().digital = Some(DigitalMetrics {
        wns_ns: Some(0.1),
        ..Default::default()
    });
    assert!(analyze(&request).diagnostics.is_empty());
    request.metrics = None;
    let found = only(&request);
    assert_eq!(found.evidence.as_deref(), Some("wns max -0.8"));
    let period = json!(2.86);
    assert_eq!(settings(&found), [("clock_period_ns", &period, "synth")]);

    request.project.backend_id = "librelane".into();
    request.logs = vec![line(
        "[12:00:00] WARNING  [Checker.SetupViolations] Setup violations found in the following corners:",
    )];
    let period = json!(12.0);
    let found = only(&request);
    assert_eq!(settings(&found), [("CLOCK_PERIOD", &period, "synth")]);
}

#[test]
fn clean_logs_are_left_alone() {
    let logs = [
        "setup violation count 0",
        "No setup violations found",
        "worst slack max 1.25",
        "worst slack min -0.10",
        "wns 0.00",
        "[INFO DRT-0199]   Number of violations = 0.",
        "%Warning-WIDTHTRUNC: rtl/top.v:3:5: Operator ASSIGN expects 4 bits",
        "rtl/top.v:3: warning: implicit definition of wire 'a'. No error.",
        "Parsing Verilog input from `rtl/top.v' to AST representation.",
        "0 Magic DRC errors found.",
        "PDK found at /pdks",
        "overflow: 0.91",
        "Warning: singular matrix:  check node x",
    ];
    let mut request = request("orfs", &logs);
    request.failed_node_id = None;
    let found = analyze(&request).diagnostics;
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn rtl_errors_open_the_file() {
    // As printed by Yosys, Verilator and Icarus Verilog.
    for (text, path, line) in [
        (
            "rtl/top.v:3: ERROR: syntax error, unexpected ';'",
            "rtl/top.v",
            3,
        ),
        (
            "%Error: rtl/alu.sv:12:14: syntax error, unexpected ';', expecting IDENTIFIER-for-type",
            "rtl/alu.sv",
            12,
        ),
        (
            "%Error-PINNOTFOUND: ./rtl/top.v:7:21: Pin not found: 'nope'",
            "rtl/top.v",
            7,
        ),
        (
            "/workspace/rtl/top.v:4: error: Unknown module type: missing",
            "rtl/top.v",
            4,
        ),
        (
            "ERROR: syntax error in `inc/other.vh:9:' somewhere",
            "inc/other.vh",
            9,
        ),
    ] {
        let found = only(&request("orfs", &[text, text]));
        assert_eq!(found.rule_id, "rtl.syntax_or_port_error", "{text}");
        assert_eq!(found.file_path.as_deref(), Some(path), "{text}");
        assert_eq!(found.line_number, Some(line), "{text}");
        let fix = json!(found.quick_fixes[0].action);
        assert_eq!(
            fix,
            json!({ "kind": "open_file", "path": path, "line": line })
        );
    }
    // Not in the workspace.
    let elsewhere = "/usr/share/yosys/cells.v:3: ERROR: syntax error";
    assert!(only(&request("orfs", &[elsewhere])).quick_fixes.is_empty());
    let many: Vec<String> = (1..20)
        .map(|i| format!("rtl/top.v:{i}: syntax error"))
        .collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    assert_eq!(analyze(&request("orfs", &many)).diagnostics.len(), 5);
}

#[test]
fn missing_modules_and_ports_are_explained() {
    for (text, title) in [
        ("ERROR: Module `top' not found!", "Module is missing"),
        (
            "ERROR: Module `\\missing' referenced in module `\\top' in cell `\\m' is not part of the design.",
            "Module is missing",
        ),
        (
            "[WARNING STA-0366] port 'clk' not found.",
            "Port is missing",
        ),
    ] {
        let found = only(&request("orfs", &[text]));
        assert_eq!(found.title, title);
        assert!(found.summary.contains("'top'"), "{}", found.summary);
        // The missing module has no file, but the one that uses it does.
        let file = (!text.contains("`top' not")).then_some("rtl/top.v");
        assert_eq!(found.file_path.as_deref(), file);
        assert_eq!(found.quick_fixes.len(), usize::from(file.is_some()));
        assert_eq!(found.line_number, None);
    }
}

#[test]
fn a_missing_module_opens_the_file_that_uses_it() {
    let text = "ERROR: Module `\\fakeram7_256x32' referenced in module `\\dmem' in cell `\\dmem0' is not part of the design.";
    let mut request = request("orfs", &[text]);
    request.project.source_files = ["rtl/adder.v", "rtl/memories.v", "rtl/top.v"]
        .map(String::from)
        .to_vec();
    // Without the files, only their names can tell, and no other file is opened.
    let found = only(&request);
    assert!(found.summary.contains("'fakeram7_256x32'") && found.summary.contains("macro library"));
    assert!(found.file_path.is_none() && found.quick_fixes.is_empty());

    let dir = std::env::temp_dir().join(format!("openhighway-diagnostics-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rtl")).unwrap();
    for (file, text) in [
        (
            "adder",
            "// dmem is somewhere else\nmodule adder; endmodule",
        ),
        (
            "memories",
            "module imem; endmodule\nmodule dmem; fakeram7_256x32 dmem0 (); endmodule",
        ),
        ("top", "module top; dmem u_dmem (); endmodule"),
    ] {
        std::fs::write(dir.join(format!("rtl/{file}.v")), text).unwrap();
    }
    let workspace = Workspace::open(&dir).unwrap();
    let mut found = analyze_in(Some(&workspace), &request).diagnostics;
    let found = found.remove(0);
    assert_eq!(found.file_path.as_deref(), Some("rtl/memories.v"));
    let fix = json!(found.quick_fixes[0].action);
    assert_eq!(fix["path"], "rtl/memories.v");
    std::fs::remove_dir_all(dir).unwrap();

    request.project.source_files[1] = "rtl/dmem.v".into();
    assert_eq!(only(&request).file_path.as_deref(), Some("rtl/dmem.v"));

    // Verilator tells the position, and has its own way to write some names.
    let text =
        "%Error-MODMISSING: rtl/top.v:3:3: Cannot find file containing module: 'my_ip___05Fota'";
    request.logs = vec![line(text)];
    let found = only(&request);
    assert_eq!(found.title, "Module is missing");
    assert_eq!(
        (found.file_path.as_deref(), found.line_number),
        (Some("rtl/top.v"), Some(3))
    );
    assert!(
        found
            .summary
            .contains("No source file has the module 'my_ip__ota'")
    );
    request.project.macros = vec![memory("my_ip__ota")];
    assert!(
        only(&request)
            .summary
            .contains("do not know the macro 'my_ip__ota'")
    );
}

fn memory(name: &str) -> MacroReference {
    serde_json::from_value(json!({
        "name": name, "lef_path": "ip/m.lef", "gds_path": "ip/m.gds", "lib_path": "ip/m.lib",
    }))
    .unwrap()
}

/// With a turned memory in the floorplan.
fn with_macro(backend: &str, logs: &[&str]) -> AnalyzeDiagnosticsRequest {
    let mut request = request(backend, logs);
    request.project.macros = vec![memory("ram")];
    let plan = json!({ "macro_placements": [{
        "instance_name": "u_ram", "macro_name": "ram", "x_um": 0, "y_um": 0, "orientation": "E",
    }]});
    request.project.floorplan = Some(serde_json::from_value(plan).unwrap());
    request
}

#[test]
fn macros_without_power_are_not_congestion() {
    let congested = "[WARNING GRT-0119] Global routing finished with overflow.";
    for (text, rule_id) in [
        (
            "[ERROR PSM-0069] Check connectivity failed on VDD.",
            "power.not_connected",
        ),
        (
            "[ERROR] The power grid does not reach the macros u_ram. Turn them",
            "power.not_connected",
        ),
        (
            "[ERROR PDN-0233] Failed to generate full power grid.",
            "power.grid_failed",
        ),
    ] {
        let summary = only(&with_macro("librelane", &[congested, text])).summary;
        assert!(summary.contains("PDN_HPITCH"));
        let mut request = with_macro("orfs", &[congested, text]);
        let found = only(&request);
        assert!(!found.summary.contains("PDN_HPITCH"));
        assert_eq!(
            (found.rule_id.as_str(), found.evidence.as_deref()),
            (rule_id, Some(text))
        );
        assert!(found.summary.contains("Turn the macro by 90 degrees"));
        assert!(found.quick_fixes.is_empty());
        // Only of these it is known that they have to stay upright.
        let placement = &mut request.project.floorplan.as_mut().unwrap().macro_placements[0];
        placement.macro_name = "sky130_sram_1kbyte_1rw1r_32x256_8".into();
        let summary = only(&request).summary;
        assert!(summary.contains("'u_ram' (E)") && summary.contains("N, S, FN or FS"));
        request.project.floorplan = None;
        assert!(only(&request).summary.contains("2 um"));
        request.project.macros.clear();
        assert!(only(&request).summary.contains("core may be too small"));
    }
}

#[test]
fn problems_of_macros_are_explained() {
    for (backend, text, rule_id) in [
        (
            "orfs",
            "[ERROR MPL-0020] Couldn't find a macro named u_ram0.",
            "macro.unknown_instance",
        ),
        (
            "librelane",
            "No macro instance u_ram0 found.",
            "macro.unknown_instance",
        ),
        (
            "librelane",
            "[ERROR PDN-0235] Design has unplaced macros.",
            "macro.unplaced",
        ),
        (
            "orfs",
            "[ERROR MPL-0048] Macro placement failed: infeasible.",
            "macro.no_space",
        ),
    ] {
        let found = only(&with_macro(backend, &[text]));
        assert_eq!(found.rule_id, rule_id);
        assert_eq!(found.severity, DiagnosticSeverity::Error);
    }
    let text = "[ERROR RSZ-0090] Max transition time from SDC is 0.040ns. Best achievable transition time is 0.043ns";
    let found = only(&with_macro("librelane", &[text]));
    assert_eq!(found.rule_id, "timing.unreachable_transition");
    assert!(commands(&found)[0].ends_with("'ip/m.lib' > 'ip/m_relaxed.lib'"));

    let text =
        "[ERROR RSZ-0074] Failed to build tree from global routes for pin 'vout' and net 'vout'.";
    let mut request = with_macro("orfs", &[text]);
    let own = json!("{\"SKIP_GATE_CLONING\": 1}");
    request.project.config.insert("extra_mk_vars".into(), own);
    let found = only(&request);
    assert_eq!(found.rule_id, "macro.analog_net_repair");
    let [(key, value, node)] = settings(&found)[..] else {
        panic!("{found:?}");
    };
    assert_eq!((key, node), ("extra_mk_vars", "route"));
    // Still text, with what was there.
    let value: Value = serde_json::from_str(value.as_str().unwrap()).unwrap();
    assert_eq!(
        value,
        json!({ "SKIP_GATE_CLONING": 1, "SKIP_INCREMENTAL_REPAIR": "1" })
    );

    let text = "RuntimeError: The layout has multiple top cells in Layout.top_cell";
    let mut request = with_macro("librelane", &[text]);
    let found = only(&request);
    assert_eq!(found.rule_id, "librelane.multiple_top_cells");
    let klayout = json!({ "PRIMARY_GDSII_STREAMOUT_TOOL": "klayout" });
    assert_eq!(settings(&found), [("extra_json", &klayout, "signoff")]);
    request.project.config.insert("extra_json".into(), klayout);
    assert!(only(&request).quick_fixes.is_empty());
}

#[test]
fn drc_and_lvs_point_to_the_layout() {
    let mut request = with_metrics(
        "librelane",
        DigitalMetrics {
            drc_violations: Some(3),
            lvs_errors: Some(1),
            ..Default::default()
        },
    );
    let found = only(&request);
    assert_eq!(found.rule_id, "drc.violations_present");
    assert_eq!(found.severity, DiagnosticSeverity::Warning);
    assert!(found.summary.contains("3 DRC violations and 1 LVS error."));
    let evidence = "drc_violations = 3, lvs_errors = 1";
    assert_eq!(found.evidence.as_deref(), Some(evidence));
    let settings = settings(&found);
    assert_eq!(settings, [("FP_CORE_UTIL", &json!(40), "floorplan")]);

    request.metrics = None;
    request.logs = vec![line("3 LVS errors found.")];
    let found = only(&request);
    assert_eq!(found.title, "Layout does not match the netlist");
    assert_eq!(found.evidence.as_deref(), Some("3 LVS errors found."));
    assert!(found.quick_fixes.is_empty());
}

#[test]
fn spice_problems() {
    let text = "doAnalyses: TRAN:  Timestep too small; time = 1.2e-09, timestep = 1e-21: trouble with node \"out\"";
    let found = only(&request("spice", &[text]));
    assert_eq!(found.rule_id, "spice.convergence_or_model");
    assert_eq!(found.file_path.as_deref(), Some("tb/ota.spice"));
    assert!(commands(&found)[0].starts_with(".options "));

    let text = "could not find a valid modelname";
    let found = only(&request("spice", &[text]));
    assert_eq!(found.title, "SPICE model is missing");
    assert!(commands(&found)[0].contains("ciel enable --pdk-family sky130 "));
    let open = json!(found.quick_fixes[0].action);
    assert_eq!(open["path"], "tb/ota.spice");
}

/// A run of the SPICE backend with what ngspice 47 prints.
fn simulated(log: &str) -> AnalyzeDiagnosticsRequest {
    let lines: Vec<&str> = log.lines().collect();
    request("spice", &lines)
}

#[test]
fn mistakes_in_netlists_are_explained() {
    // What follows most errors.
    const ABORTED: &str = "Simulation interrupted due to error!\n\
        Error: incomplete or empty netlist\n\
        or no \".plot\", \".print\", or \".fourier\" lines in batch mode;\n\
        no simulations run!";
    for (log, rule, title, summary) in [
        (
            "Error: unknown subckt: x1 a 0 OTA w=1\n    in line no. 3 from file tb.spice",
            "spice.missing_subcircuit",
            "Subcircuit is not defined",
            "defines the subcircuit 'ota'",
        ),
        (
            "Error: unknown subckt: xm1 d g s b sky130_fd_pr__nfet_01v8 l=0.5",
            "spice.unknown_model",
            "The device 'sky130_fd_pr__nfet_01v8' has no model",
            "installed version of the PDK",
        ),
        (
            "Too few parameters for subcircuit type \"ota\" (instance: xx1)",
            "spice.subcircuit_ports",
            "Subcircuit has other ports",
            "the subcircuit 'ota'",
        ),
        (
            "Error: Mismatch of .subckt ... .ends statements!\n    in file tb.spice",
            "spice.unbalanced_subcircuit",
            "`.subckt` and `.ends` do not match",
            "needs both",
        ),
        (
            "Error on line 4 or its substitute:\n  .foo bar\n unimplemented dot command '.foo'",
            "spice.syntax_error",
            "Netlist has a syntax error",
            "does not understand",
        ),
        (
            "Error in netlist line no. 4, new internal line no. 3:\nUndefined parameter [vbias]\n\
             Error in netlist line no. 4, new internal line no. 3:\nCannot compute substitute",
            "spice.syntax_error",
            "Parameter is not defined",
            "`.param vbias=...`",
        ),
        (
            "ERROR, library file a.lib, section definition qq not found",
            "spice.convergence_or_model",
            "SPICE model is missing",
            "library file",
        ),
        (
            "Error on line 3 or its substitute:\n  m1 d d 0 0 nch w=1u\ncould not find a valid modelname",
            "spice.convergence_or_model",
            "SPICE model is missing",
            "find a model",
        ),
        (
            "ERROR, library file ../pdk-models/sky130.lib.spice not found",
            "spice.convergence_or_model",
            "SPICE model is missing",
            "library file",
        ),
        (
            "no analysis is enabled \u{2014} enable OP, AC, Tran, DC, or Noise in Analog Setup",
            "spice.no_analysis",
            "No analysis is enabled",
            "No analysis is enabled \u{2014} enable OP, AC, Tran, DC, or Noise in Analog Setup",
        ),
        (
            "nothing to simulate: the netlists have neither an analysis (such as `.ac`) nor a subcircuit 'x'",
            "spice.nothing_to_simulate",
            "Testbench is missing",
            "neither a testbench",
        ),
        (
            "the circuit to simulate is not clear, because no netlist has a subcircuit 'sar'.",
            "spice.nothing_to_simulate",
            "The circuit to simulate is not clear",
            "analog top cell",
        ),
        (
            "Error: there aren't any circuits loaded.",
            "spice.nothing_to_simulate",
            "Netlist has no circuit",
            "no circuit",
        ),
    ] {
        let found = only(&simulated(&format!("{log}\n{ABORTED}")));
        assert_eq!(
            (found.rule_id.as_str(), found.title.as_str()),
            (rule, title)
        );
        assert!(found.summary.contains(summary), "{}", found.summary);
        assert_eq!(found.severity, DiagnosticSeverity::Error, "{log}");
        assert_eq!(found.file_path.as_deref(), Some("tb/ota.spice"), "{log}");
    }

    // The reason is in the lines after the one that says where it is.
    let log =
        "Error on line 4 or its substitute:\n.tran\nTSTEP is invalid, must be greater than zero.";
    let found = only(&simulated(log));
    assert_eq!(
        found.evidence.as_deref(),
        Some(
            "Error on line 4 or its substitute: .tran TSTEP is invalid, must be greater than zero."
        )
    );

    // A device that was left out does not stop the simulation.
    let mut request =
        simulated("Warning: 'r1 d 0' is not a valid resistor instance line, ignored!");
    request.failed_node_id = None;
    let found = only(&request);
    assert_eq!(found.title, "Device was ignored");
    assert_eq!(found.severity, DiagnosticSeverity::Warning);
}

#[test]
fn missing_files_of_netlists_are_named() {
    for (log, file) in [
        (
            "Error: Could not find include file bias.spice\n    While reading a.spice\n\nERROR: fatal error in ngspice, exit(1)",
            "bias.spice",
        ),
        (
            "Error: Could not find library file lib/my models.lib\nERROR, library file lib/my models.lib not found",
            "lib/my models.lib",
        ),
    ] {
        let found = only(&simulated(log));
        assert_eq!(found.rule_id, "spice.missing_include");
        assert_eq!(found.title, format!("Included file '{file}' is missing"));
        let text = json!(found).to_string();
        assert!(!text.contains("PDK") && !text.contains("ciel"), "{text}");
    }
    let mut request = simulated("Error: Could not find include file bias.spice");
    request
        .project
        .source_files
        .push("blocks/bias.spice".into());
    let found = only(&request);
    assert!(
        found
            .summary
            .contains("The project has 'blocks/bias.spice'")
    );
}

#[test]
fn names_that_are_almost_those_of_devices_are_recognized() {
    let diagnose = |pdk: &str, load_models: serde_json::Value, log: &str| {
        let mut request = simulated(log);
        request.project.pdk = pdk.into();
        request
            .project
            .config
            .insert("load_pdk_models".into(), load_models);
        only(&request)
    };
    let subcircuit = |name: &str| format!("Error: unknown subckt: xm1 d g 0 0 {name} w=1 l=0.15");
    let model = |name: &str| {
        format!(
            "warning, can't find model '{name}' from line\n    m1 d g 0 0 {name} w=1u\n\
             Error on line 3 or its substitute:\n  m1 d g 0 0 {name} w=1u\ncould not find a valid modelname"
        )
    };
    for (pdk, name, meant) in [
        ("sky130A", "nfet_01v9", "nfet_01v8"),
        ("sky130A", "pfet_01v8_lwt", "pfet_01v8_lvt"),
        (
            "sky130A",
            "sky130_fd_pr__nfet_01v9",
            "sky130_fd_pr__nfet_01v8",
        ),
        (
            "sky130A",
            "sky130_fd_pr_pfet_01v8",
            "sky130_fd_pr__pfet_01v8",
        ),
        ("sky130A", "nfet_01v8", "sky130_fd_pr__nfet_01v8"),
        ("gf180mcuD", "nfet_3v3", "nfet_03v3"),
        ("ihp-sg13g2", "sg13_lv_nmoss", "sg13_lv_nmos"),
        ("ihp-sg13g2", "rppb", "rppd"),
    ] {
        for log in [subcircuit(name), model(name)] {
            let found = diagnose(pdk, json!(true), &log);
            let expected = format!("Unknown SPICE model '{name}' \u{2014} did you mean '{meant}'?");
            assert_eq!(found.rule_id, "spice.unknown_model");
            assert_eq!(found.title, expected, "{log}");
            assert!(found.summary.starts_with(&expected), "{}", found.summary);
            assert!(!json!(found).to_string().contains("Load PDK Models"));
            assert!(commands(&found).is_empty(), "{found:?}");
        }
    }
    // Only if it is off.
    for name in ["nfet_01v9", "sky130_fd_pr__nfet_01v8"] {
        for off in [json!(false), json!("false")] {
            let found = diagnose("sky130A", off, &subcircuit(name));
            assert!(found.summary.contains("'Load PDK Models' is off"));
            let fixes = found.quick_fixes.iter().map(|fix| json!(fix.action));
            let mut fixes = fixes.filter(|action| action["key"] == "load_pdk_models");
            assert_eq!(fixes.next().unwrap()["value"], true);
        }
    }
    let found = diagnose("sky130A", json!(false), &model("nch"));
    assert_eq!(found.title, "SPICE model is missing");
    assert!(found.summary.contains("model 'nch'") && found.summary.contains("which is off"));

    let found = diagnose("sky130A", json!(true), &subcircuit("nfet_03v3"));
    assert_eq!(found.title, "'nfet_03v3' is not a device of 'sky130A'");
    // Devices of the circuit itself.
    for name in ["ota", "bias", "nmos", "comparator"] {
        let found = diagnose("sky130A", json!(true), &subcircuit(name));
        assert_eq!(found.rule_id, "spice.missing_subcircuit", "{name}");
    }
}

#[test]
fn names_that_are_almost_those_of_the_netlists_are_recognized() {
    let dir = std::env::temp_dir().join(format!("openhighway-similar-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tb")).unwrap();
    let netlist = "* tb\n.subckt comparator a b\n.ends\nXdut a 0 comparater\n.op\n";
    std::fs::write(dir.join("tb/ota.spice"), netlist).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let request = simulated("Error: unknown subckt: xdut a 0 comparater");
    let found = analyze_in(Some(&workspace), &request).diagnostics.remove(0);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        found.title,
        "Unknown SPICE model 'comparater' \u{2014} did you mean 'comparator'?"
    );
    assert_eq!(found.line_number, Some(4));
}

#[test]
fn a_missing_subcircuit_opens_the_line_that_uses_it() {
    let dir = std::env::temp_dir().join(format!("openhighway-subckt-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("tb")).unwrap();
    let netlist = "* OTA\n.include \"ota.inc\"\nV1 a 0 1\nXdut a 0 OTA\n.op\n";
    std::fs::write(dir.join("tb/ota.spice"), netlist).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let request = simulated("Error: unknown subckt: xdut a 0 ota");
    let found = analyze_in(Some(&workspace), &request).diagnostics.remove(0);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(found.line_number, Some(4));
    let open = json!(found.quick_fixes[0].action);
    assert_eq!(
        (&open["path"], &open["line"]),
        (&json!("tb/ota.spice"), &json!(4))
    );
}

#[test]
fn failed_specifications_are_explained() {
    let corner = |name: &str, failed: &[&str]| AnalogCornerMetrics {
        corner_name: name.into(),
        failed_specs: failed.iter().map(|text| text.to_string()).collect(),
        ..Default::default()
    };
    let mut request = request("spice", &[]);
    request.failed_node_id = None;
    let specs = json!("gian_db >= 60, tphl <= 1e-9; dc_gain_db>=60");
    request.project.config.insert("specs".into(), specs);
    let typo = "gian_db: not measured (did you mean dc_gain_db?)";
    request.metrics = Some(RunMetrics {
        analog_corners: vec![
            corner("tt_25c", &[typo]),
            corner(
                "ss_125c",
                &[typo, "tphl: not measured", "dc_gain_db: 52.1 < 60"],
            ),
            corner("ff_m40c", &[typo, "dc_gain_db: 48 < 60"]),
        ],
        ..Default::default()
    });
    let found = analyze(&request).diagnostics;
    let rules: Vec<&str> = found.iter().map(|d| d.rule_id.as_str()).collect();
    assert_eq!(
        rules,
        [
            "spice.unmeasured_spec",
            "spice.unmeasured_spec",
            "spice.spec_not_met"
        ]
    );
    assert!(found[0].summary.contains("tt_25c, ss_125c, ff_m40c"));
    let corrected = json!("dc_gain_db >= 60, tphl <= 1e-9; dc_gain_db>=60");
    assert_eq!(settings(&found[0]), [("specs", &corrected, "summarize")]);
    assert_eq!(found[1].title, "'tphl' has no value");
    let summary = &found[2].summary;
    assert!(
        summary.contains("ss_125c (52.1 < 60), ff_m40c (48 < 60)"),
        "{summary}"
    );

    // They are a consequence of what stopped the simulation, except for names that nothing has.
    let log = "doAnalyses: TRAN:  Timestep too small; time = 1.2e-09";
    request.logs = vec![line(log)];
    request.failed_node_id = Some("sim_ss_125c".into());
    let found = analyze(&request).diagnostics;
    let titles: Vec<&str> = found.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(
        titles,
        ["Simulation does not converge", "Nothing measures 'gian_db'"]
    );

    request.metrics = None;
    request.failed_node_id = None;
    request.logs = vec![line("Failed measurements: tphl, tplh")];
    assert_eq!(only(&request).title, "Measurements failed");
}

#[test]
fn missing_tools_lead_to_docker() {
    let iic = "hpretl/iic-osic-tools:latest";
    let orfs = "openroad/orfs:latest";
    for (backend, text, wanted) in [
        ("orfs", "failed to spawn 'sh': program not found", orfs),
        (
            "librelane",
            "[ERROR] LibreLane not found. Install it, or set 'LibreLane Location'",
            iic,
        ),
        ("orfs", "/bin/sh: 1: yosys: not found", orfs),
        (
            "orfs",
            "Icarus Verilog and Verilator were not found on the execution target.",
            iic,
        ),
        ("spice", "[ERROR] PDK sky130A not found.", iic),
    ] {
        let found = only(&request(backend, &[text]));
        assert_eq!(found.rule_id, "env.missing_tool_or_shell", "{text}");
        assert_eq!(image(&found), Some(wanted), "{text}");
        assert_eq!(commands(&found)[0], format!("docker pull {wanted}"));
    }
}

#[test]
fn failed_ssh_connections_are_explained() {
    let server = |host: &str, port| ExecutionTargetConfig::SshRemote {
        host: host.into(),
        port,
        user: "eda".into(),
        remote_workdir: "~/work".into(),
        apptainer_image: None,
        slurm_partition: None,
    };
    let explain = |text: &str| {
        let mut request = request("orfs", &[text]);
        request.project.target = server("lab.example.org", 2222);
        only(&request)
    };
    let login = "ssh -p 2222 eda@lab.example.org";
    // What OpenSSH prints, as it gets into the log.
    for (text, title, command) in [
        (
            "ssh: Could not resolve hostname lab.example.org: Name or service not known",
            "The server name is unknown",
            login,
        ),
        (
            "ssh: connect to host lab.example.org port 2222: Connection refused",
            "The server refused the connection",
            login,
        ),
        (
            "ssh: connect to host lab.example.org port 2222: Connection timed out",
            "The server did not answer",
            login,
        ),
        (
            "Connection timed out during banner exchange",
            "The server did not answer",
            login,
        ),
        (
            "No ED25519 host key is known for [lab.example.org]:2222 and you have requested strict checking.\nHost key verification failed.",
            "The host key of the server is not accepted yet",
            login,
        ),
        (
            "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nHost key verification failed.",
            "The host key of the server has changed",
            "ssh-keygen -R \"[lab.example.org]:2222\"",
        ),
        (
            "connection to the server was lost: client_loop: send disconnect: Broken pipe",
            "The connection to the server was lost",
            login,
        ),
    ] {
        let text = format!("runtime execution error: login on 'lab.example.org' failed: {text}");
        let found = explain(&text);
        assert_eq!(found.rule_id, "env.ssh_connection", "{text}");
        assert_eq!(found.title, title, "{text}");
        assert_eq!(commands(&found), [command], "{text}");
        assert!(found.summary.contains("lab.example.org"), "{found:?}");
    }
    let denied = "eda@lab.example.org: Permission denied (publickey,password).";
    let found = explain(denied);
    assert_eq!(found.title, "The server denied the login");
    assert!(found.summary.contains("the user 'eda'"), "{found:?}");
    assert_eq!(commands(&found).len(), 1);

    // Files and tools have problems of the same name.
    for text in [
        "cp: cannot create regular file 'a': Permission denied",
        "failed to open a.log: Permission denied (os error 13)",
        "curl: (7) Failed to connect to localhost port 80: Connection refused",
    ] {
        let mut request = request("orfs", &[text]);
        request.project.target = server("lab", 22);
        let found = analyze(&request).diagnostics;
        assert!(found.is_empty(), "{text}: {found:?}");
    }
    let local = analyze(&request("orfs", &[denied])).diagnostics;
    assert!(local.is_empty(), "{local:?}");
    // Nothing that a terminal would run.
    let problem = explain_ssh(&server("$(reboot)", 22), denied).unwrap();
    assert_eq!(problem.command, None);
}

#[test]
fn docker_problems() {
    let docker = |image: &str| ExecutionTargetConfig::Docker {
        image: image.into(),
        mounts: vec!["/pdks:/pdks".into()],
    };
    let mut request = request(
        "librelane",
        &["Docker image 'me/tools' is not available (x); run `docker pull me/tools`"],
    );
    request.project.target = docker("me/tools");
    let found = only(&request);
    assert_eq!(commands(&found), ["docker pull me/tools"]);
    assert_eq!(image(&found), Some("hpretl/iic-osic-tools:latest"));
    let switched = json!(found.quick_fixes[1].action);
    assert_eq!(switched["target"]["mounts"], json!(["/pdks:/pdks"]));

    // The right one is used already.
    request.project.target = docker("hpretl/iic-osic-tools:2026.10");
    assert_eq!(image(&only(&request)), None);

    request.logs = vec![line(
        "Cannot connect to the Docker daemon at unix:///var/run/docker.sock.",
    )];
    let found = only(&request);
    assert_eq!(found.title, "Docker is not available");
    assert_eq!(commands(&found), ["docker info"]);
}

#[test]
fn causes_come_before_consequences() {
    let mut request = request(
        "orfs",
        &[
            "[ERROR GRT-0116] Global routing finished with congestion.",
            "rtl/top.v:3: ERROR: syntax error",
            "yosys: command not found",
        ],
    );
    request.metrics = Some(RunMetrics {
        digital: Some(DigitalMetrics {
            wns_ns: Some(-1.0),
            drc_violations: Some(1),
            ..Default::default()
        }),
        ..Default::default()
    });
    let found = analyze(&request);
    let ids: Vec<&str> = found.diagnostics.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "env.missing_tool_or_shell-1",
            "rtl.syntax_or_port_error-2",
            "routing.congestion-3",
            "timing.setup_violation-4",
            "drc.violations_present-5",
        ]
    );
    assert_eq!(json!(analyze(&request)), json!(found));
}

#[test]
fn long_logs_are_read_from_the_end() {
    let filler =
        "[INFO GRT-0101] Running extra iterations to remove überflow in rtl/top.v ".repeat(20);
    let mut request = request("orfs", &["rtl/top.v:3: ERROR: syntax error"]);
    request.logs.extend((0..100_000).map(|_| line(&filler)));
    assert!(analyze(&request).diagnostics.is_empty());
    request.logs.push(line("rtl/top.v:4: ERROR: syntax error"));
    let start = Instant::now();
    assert_eq!(only(&request).line_number, Some(4));
    let elapsed = start.elapsed();
    println!("{} lines took {elapsed:?}", request.logs.len());
    // The limit of 5 ms is for optimized builds.
    let limit = if cfg!(debug_assertions) { 500 } else { 5 };
    assert!(elapsed.as_millis() < limit, "{elapsed:?}");
}
/// A run of LibreLane that succeeded.
fn finished(warnings: &[(&str, usize)]) -> AnalyzeDiagnosticsRequest {
    let lines = warnings
        .iter()
        .flat_map(|(text, count)| std::iter::repeat_n(*text, *count));
    let lines = lines.map(|text| LogLine {
        severity: LogSeverity::Warning,
        ..line(text)
    });
    AnalyzeDiagnosticsRequest {
        logs: lines.collect(),
        failed_node_id: None,
        ..request("librelane", &[])
    }
}

/// The lines, and most of their numbers, are those of an 8-bit counter with sky130A.
const ROUTINE: [(&str, usize); 11] = [
    (
        "[11:54:25] WARNING  [STA-1171] /foss/pdks/sky130A/libs.ref/sky130_fd_io/lib/slices_stubs.lib.gz line 33, default_fanout_load is 0.0.          openroad.py:323",
        343,
    ),
    (
        "[11:54:41] WARNING  [STA-1140] /foss/pdks/sky130A/libs.ref/sky130_fd_io/lib/slices_stubs.lib.gz line 18, library slices_stubs already exists.  openroad.py:323",
        156,
    ),
    (
        "[11:54:25] WARNING  [ORD-2056] The following 2 liberty cell(s) do not have LEF masters and will be marked as dont-use:          openroad.py:323",
        24,
    ),
    (
        "[11:55:40] WARNING  [DRT-0349] LEF58_ENCLOSURE with no CUTCLASS is not supported. Skipping for layer via          openroad.py:323",
        10,
    ),
    (
        "[11:54:33] WARNING  [PDN-1051] No instances found for grid (macro).          openroad.py:323",
        1,
    ),
    (
        "[11:54:21] WARNING  'PNR_SDC_FILE' is not defined. Using generic fallback SDC for OpenROAD PnR steps.          openroad.py:180",
        2,
    ),
    (
        "Warning:  cell sky130_fd_io__top_power_lvc_wpad already existed before reading GDS!",
        21,
    ),
    (
        "Warning: Calma reading is not undoable!  I hope that's OK.",
        13,
    ),
    (
        "WARNING: RLIMIT_NOFILE is above 1024 and Tcl_Version<9 this may cause runtime issues [rlim_cur=20000]",
        11,
    ),
    (
        "[11:54:21] WARNING  The following warnings were generated by the flow:          flow.py:699",
        6,
    ),
    (
        "[11:54:21] WARNING  [OpenROAD.CTS] [STA-1171] /foss/pdks/sky130A/libs.ref/sky130_fd_io/lib/slices_stubs.lib.gz line 33, (and 20 similar warnings)          flow.py:701",
        18,
    ),
];

#[test]
fn routine_warnings_are_summarized() {
    let diagnostic = only(&finished(&ROUTINE));
    assert_eq!(diagnostic.rule_id, "flow.warning_summary");
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Info);
    assert_eq!(
        diagnostic.title,
        "None of the 605 warnings is about the design"
    );
    for part in [
        "605 of 605 warnings are routine: ",
        "523 about Liberty files of the PDK",
        "10 about LEF files of the PDK",
        "48 about defaults and steps of the tools",
        "24 in the lists that LibreLane repeats",
        "need no action.",
    ] {
        assert!(diagnostic.summary.contains(part), "{}", diagnostic.summary);
    }
    assert!(!diagnostic.summary.contains("Check the others"));
}

#[test]
fn warnings_about_the_design_stand_out() {
    let mut warnings = ROUTINE.to_vec();
    warnings.extend([
        (
            "[11:54:21] WARNING  [STA-0450] virtual clock clkk can not be propagated.          openroad.py:323",
            26,
        ),
        (
            "[11:58:02] WARNING  12 Max Slew violations found.          checker.py:122",
            1,
        ),
        (
            "[11:58:03] WARNING  7 Max Slew violations found.          checker.py:122",
            1,
        ),
        // Of the project, not of the PDK.
        (
            "[11:54:25] WARNING  [STA-1171] macros/ram/ram.lib line 9, default_fanout_load is 0.0.          openroad.py:323",
            1,
        ),
    ]);
    let diagnostic = only(&finished(&warnings));
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Warning);
    assert_eq!(diagnostic.title, "29 of 634 warnings are about the design");
    assert_eq!(
        diagnostic.evidence.as_deref(),
        Some("[STA-0450] virtual clock clkk can not be propagated.")
    );
    let (_, others) = diagnostic.summary.split_once("Check the others: ").unwrap();
    assert_eq!(
        others,
        "[STA-0450] virtual clock clkk can not be propagated. (26 times); 12 Max Slew violations found. (2 times); [STA-1171] macros/ram/ram.lib line 9, default_fanout_load is 0.0."
    );

    // The grid of the macros should have found this one.
    let mut request = finished(&ROUTINE);
    request.project.macros = vec![MacroReference {
        name: "ram".into(),
        lef_path: "ram.lef".into(),
        gds_path: "ram.gds".into(),
        lib_path: None,
        origin_um: None,
        orientation: None,
        power: None,
    }];
    let title = only(&request).title;
    assert_eq!(title, "1 of 605 warnings is about the design");
}

#[test]
fn warnings_are_only_summarized_if_that_helps() {
    let is_empty = |request: &AnalyzeDiagnosticsRequest| analyze(request).diagnostics.is_empty();
    let few = finished(&[(ROUTINE[0].0, 9)]);
    assert!(is_empty(&few));
    // What stopped the run is more important.
    let mut failed = finished(&ROUTINE);
    failed.failed_node_id = Some("route".into());
    let rules = analyze(&failed).diagnostics;
    assert!(rules.iter().all(|d| d.rule_id != "flow.warning_summary"));
    let mut spice = finished(&ROUTINE);
    spice.project.backend_id = "spice".into();
    let rules = analyze(&spice).diagnostics;
    assert!(rules.iter().all(|d| d.rule_id != "flow.warning_summary"));
}

#[test]
fn runs_without_a_clock_did_not_check_the_timing() {
    let warning = "Configured clock port 'clkk' was not found — timing metrics are unconstrained";
    let mut request = with_metrics("orfs", DigitalMetrics::default());
    let metrics = request.metrics.as_mut().unwrap();
    metrics.extra.insert("clock_warning".into(), json!(warning));
    let diagnostic = only(&request);
    assert_eq!(diagnostic.rule_id, "timing.unconstrained");
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Warning);
    assert!(diagnostic.summary.starts_with(warning));
}

/// Logs and areas are those of ORFS with sky130hd.
#[test]
fn a_floorplan_that_is_too_small_for_a_macro_gets_a_die_area() {
    let dir = std::env::temp_dir().join(format!("openhighway-die-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rtl")).unwrap();
    let rtl = "module top (input clk, output reg q); wire a; amp u_amp (.vin(q), .out(a));\n\
               always @(posedge clk) q <= a; endmodule\n";
    let lef = "MACRO amp\n CLASS BLOCK ;\n SIZE 40 BY 40 ;\nEND amp\n";
    std::fs::write(dir.join("rtl/top.v"), rtl).unwrap();
    std::fs::write(dir.join("amp.lef"), lef).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let failed = |backend: &str, text: &str, config: Value| {
        let mut request = request(backend, &[text]);
        let project = &mut request.project;
        project.source_files = vec!["rtl/top.v".into()];
        project.macros = vec![MacroReference {
            lef_path: "amp.lef".into(),
            ..memory("amp")
        }];
        project.config = serde_json::from_value(config).unwrap();
        request.metrics = Some(RunMetrics {
            digital: Some(DigitalMetrics {
                synth_area_um2: Some(365.4),
                ..Default::default()
            }),
            ..Default::default()
        });
        request
    };
    let explain = |request: &AnalyzeDiagnosticsRequest| {
        let mut found = analyze_in(Some(&workspace), request).diagnostics;
        assert_eq!(found.len(), 1, "{found:#?}");
        found.remove(0)
    };
    const INFEASIBLE: &str = "[ERROR MPL-0048] The macro placement problem is infeasible.";
    const NO_STRAPS: &str = "[ERROR PDN-0185] Insufficient width (24.38 um) to add straps on layer met4 in grid \"grid\"";
    let enough = json!("0 0 150 150");
    for (text, rule_id) in [
        (INFEASIBLE, "macro.no_space"),
        (
            "[ERROR MPL-0004] Unable to fit cluster u_amp within outline. Macro height: 40.00",
            "macro.no_space",
        ),
        (
            "Found macro that does not fit in the core.",
            "macro.no_space",
        ),
        (NO_STRAPS, "routing.congestion"),
        (
            "[ERROR GPL-0301] Utilization 112.4 % exceeds 100%.",
            "routing.congestion",
        ),
    ] {
        for (backend, key) in [("orfs", "die_area"), ("librelane", "DIE_AREA")] {
            let found = explain(&failed(backend, text, json!({})));
            assert_eq!(found.rule_id, rule_id);
            assert_eq!(settings(&found), [(key, &enough, "floorplan")], "{text}");
            let expected =
                "A die area of 150 x 150 um has room for the macro 'amp' (40 x 40 um) with space";
            assert!(found.summary.contains(expected), "{}", found.summary);
        }
    }

    // A core of its own would stay too small.
    let own = json!({ "die_area": "0 0 100 100", "core_area": "10 10 90 90" });
    let found = explain(&failed("orfs", INFEASIBLE, own));
    let core = json!("7.5 7.5 142.5 142.5");
    assert_eq!(
        settings(&found),
        [
            ("die_area", &enough, "floorplan"),
            ("core_area", &core, "floorplan")
        ]
    );
    // It never suggests what has failed already.
    let found = explain(&failed("orfs", INFEASIBLE, json!({ "die_area": enough })));
    let larger = json!("0 0 190 190");
    assert_eq!(settings(&found), [("die_area", &larger, "floorplan")]);

    // Straps that the project has put further apart than a small macro is long.
    let unpowered = "[ERROR PDN-0233] Failed to generate full power grid.";
    let config =
        json!({ "DIE_AREA": enough, "extra_json": { "PDN_VPITCH": 50, "PDN_HPITCH": 90 } });
    let mut request = failed("librelane", unpowered, config);
    let found = explain(&request);
    let closer = json!({ "PDN_VPITCH": 50, "PDN_HPITCH": 31 });
    assert_eq!(settings(&found), [("extra_json", &closer, "floorplan")]);
    request.project.config.insert("extra_json".into(), closer);
    assert!(explain(&request).quick_fixes.is_empty());
    for backend in ["librelane", "orfs"] {
        let found = explain(&failed(backend, unpowered, json!({})));
        assert!(found.quick_fixes.is_empty());
    }

    // Without the size of the macro, or without macros, there is only the utilization.
    let request = failed("orfs", NO_STRAPS, json!({}));
    assert_eq!(settings(&only(&request))[0].0, "core_utilization");
    let mut request = request;
    request.project.macros.clear();
    assert_eq!(settings(&explain(&request))[0].0, "core_utilization");
    // Wires that cross need more space, but the macro has enough.
    let congested = "[ERROR GRT-0116] Global routing finished with congestion.";
    let found = explain(&failed("orfs", congested, json!({})));
    assert_eq!(settings(&found)[0].0, "core_utilization");
    std::fs::remove_dir_all(&dir).unwrap();
}
