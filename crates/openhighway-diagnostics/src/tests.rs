use super::*;
use chrono::Utc;
use openhighway_core::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Instant;

mod eco;
mod limits;
mod schematics;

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
    assert!(found.summary.contains("A lower utilization makes"));
    // It cannot get any lower.
    request.project.config = BTreeMap::from([("FP_CORE_UTIL".into(), json!(1))]);
    assert!(only(&request).quick_fixes.is_empty());
}

#[test]
fn chips_of_a_given_size_keep_their_utilization() {
    let congested = "[ERROR GRT-0116] Global routing finished with congestion.";
    let die = json!("0 0 100 100");
    for (backend, density, config, plan) in [
        ("orfs", 0.51, json!({ "die_area": die }), Value::Null),
        (
            "orfs",
            0.51,
            json!({ "extra_mk_vars": { "DIE_AREA": die } }),
            Value::Null,
        ),
        (
            "orfs",
            0.51,
            json!({}),
            json!({ "die_area_um": [0, 0, 100, 100], "macro_placements": [] }),
        ),
        ("librelane", 68.0, json!({ "DIE_AREA": die }), Value::Null),
        (
            "librelane",
            68.0,
            json!({ "DIE_AREA": [0, 0, 100, 100] }),
            Value::Null,
        ),
        (
            "librelane",
            68.0,
            json!({ "extra_json": { "DIE_AREA": [0, 0, 100, 100] } }),
            Value::Null,
        ),
    ] {
        let has_drc = DigitalMetrics {
            drc_violations: Some(3),
            ..Default::default()
        };
        for mut request in [
            request(backend, &[congested]),
            with_metrics(backend, has_drc),
        ] {
            let project = &mut request.project;
            project.config = serde_json::from_value(config.clone()).unwrap();
            project.floorplan = serde_json::from_value(plan.clone()).unwrap();
            if backend == "librelane" {
                let density = json!(80);
                project
                    .config
                    .insert("PL_TARGET_DENSITY_PCT".into(), density);
            }
            let found = only(&request);
            let values: Vec<&Value> = settings(&found).iter().map(|fix| fix.1).collect();
            assert_eq!(values, [&json!(density)], "{config} {plan}");
            assert!(!found.summary.contains("lower utilization"), "{found:?}");
        }
    }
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
fn the_clock_is_relaxed_once_per_run() {
    let id = format!("oh-relax-{}", std::process::id());
    let dir = std::env::temp_dir().join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let of_run = |id: &str, slack: f64, period: f64| {
        let run = serde_json::from_value(json!({
            "run_id": id, "label": id, "project_id": "p", "backend_id": "orfs", "pdk": "sky130hd",
            "started_at": "2026-01-01T00:00:00Z", "finished_at": null, "succeeded": true, "duration_secs": null,
            "metrics": { "digital": { "wns_ns": slack }, "analog_corners": [], "extra": {} },
            "config_snapshot": { "clock_period_ns": period },
        }));
        openhighway_workspace::append_run(&dir, &run.unwrap()).unwrap();
    };
    of_run("run-1", -0.35, 2.0);
    of_run("run-2", -0.1, 2.4);

    let violated = |slack: f64| DigitalMetrics {
        wns_ns: Some(slack),
        ..Default::default()
    };
    let mut request = with_metrics("orfs", violated(-0.35));
    request.project.id = "p".into();
    let mut suggested = |period: f64| {
        request.project.config = BTreeMap::from([("clock_period_ns".into(), json!(period))]);
        let found = analyze_in(Some(&workspace), &request).diagnostics.remove(0);
        assert_eq!(found.rule_id, "timing.setup_violation");
        let settings = settings(&found);
        settings
            .first()
            .map(|(_, period, _)| period.as_f64().unwrap())
    };
    assert_eq!(suggested(2.0), Some(2.4));
    // Again, after it has been applied, and after somebody has made it shorter.
    assert_eq!(suggested(2.4), Some(2.4));
    assert_eq!(suggested(1.0), Some(2.4));
    // Nobody wants a shorter one than what is set.
    assert_eq!(suggested(3.0), None);
    // The slack is that of the other run.
    request.metrics.as_mut().unwrap().digital = Some(violated(-0.1));
    let mut suggested = |period: f64| {
        request.project.config = BTreeMap::from([("clock_period_ns".into(), json!(period))]);
        let found = analyze_in(Some(&workspace), &request).diagnostics.remove(0);
        settings(&found)[0].1.as_f64().unwrap()
    };
    assert_eq!(suggested(2.4), 2.55);
    std::fs::remove_dir_all(dir).unwrap();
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

const SENSOR_LEF: &str = "VERSION 5.8 ;
MACRO sensor
  CLASS BLOCK ;
  SIZE 60 BY 60 ;
  PIN en
    DIRECTION INOUT ;
  END en
  PIN d[0]
    DIRECTION INOUT ;
  END d[0]
  PIN d[1]
    DIRECTION INOUT ;
  END d[1]
  PIN q
    DIRECTION OUTPUT ;
  END q
  PIN vin
    DIRECTION INOUT ;
  END vin
END sensor
END LIBRARY
";

#[test]
fn macro_pins_without_a_direction_are_no_errors_of_the_rtl() {
    let dir = std::env::temp_dir().join(format!("openhighway-pins-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("rtl")).unwrap();
    let write = |path: &str, text: &str| std::fs::write(dir.join(path), text).unwrap();
    write("sensor.lef", SENSOR_LEF);
    let top = |directions: &str| {
        format!(
            "module top (input clk, input [1:0] a, inout vin, output q);
  logic en;
  always_comb en = a[0];
  sensor u_sensor (.en(en),
    .d(a), .q(q), .vin(vin));
  assign clk = 1'b0;
endmodule
{directions}"
        )
    };
    write("rtl/top.v", &top(""));
    let workspace = Workspace::open(&dir).unwrap();
    let explain = |logs: &[&str]| {
        let mut request = request("librelane", logs);
        request.project.source_files = vec!["rtl/top.v".into()];
        request.project.macros = vec![MacroReference {
            name: "sensor".into(),
            lef_path: "sensor.lef".into(),
            ..memory("sensor")
        }];
        request.failed_node_id = Some("synth".into());
        analyze_in(Some(&workspace), &request).diagnostics
    };
    // As LibreLane 3 prints them.
    let messages = [
        "%Error-ASSIGNIN: rtl/top.v:5:8: Assigning to input/const variable: 'a'",
        "%Error-MULTIDRIVEN: rtl/top.v:4:24: Variable also written to in always_comb (IEEE 1800-2023 9.2.2.2): 'en'",
        "%Error-PORTSHORT: rtl/top.v:4:24: Output port is connected to a constant pin, electrical short",
        "%Error-UNSUPPORTED: rtl/top.v:4:24: Unsupported tristate port expression: VARREF '__Vcellinpt__u_sensor__en'",
        "/workspace/rtl/top.v:4: ERROR: 'en' cannot be connected to 'inout' port (only nets are allowed)",
    ];
    for message in messages {
        let found = explain(&[message, "ERROR    1 Lint errors found."]);
        let [found] = &found[..] else {
            panic!("{found:#?}")
        };
        assert_eq!(found.rule_id, "macro.pin_direction");
        assert_eq!(found.severity, DiagnosticSeverity::Error);
        assert_eq!(found.title, "Pins of macro 'sensor' have no direction");
        // The others are analog, or have a direction.
        assert!(found.summary.contains("so they are 'inout': d, en."));
        assert!(found.file_path.is_none());
        assert_eq!(found.evidence.as_deref(), Some(message));
        assert_eq!(opened_panels(found), ["macro_packager -"]);
        assert_eq!(found.quick_fixes.len(), 1);
    }
    // Once for all pins, next to what is really wrong.
    let mistake = "%Error-ASSIGNIN: rtl/top.v:6:10: Assigning to input/const variable: 'clk'";
    let found = explain(&[messages[0], messages[1], mistake]);
    let rules: Vec<&str> = found.iter().map(|found| found.rule_id.as_str()).collect();
    assert_eq!(rules, ["rtl.syntax_or_port_error", "macro.pin_direction"]);
    assert_eq!(
        (&found[0].title[..], found[0].line_number),
        ("Error in the RTL", Some(6))
    );

    // Other errors at an instance, and directions that are known, are left to the rule for the RTL.
    let syntax = "%Error: rtl/top.v:4:3: syntax error, unexpected IDENTIFIER";
    assert_eq!(explain(&[syntax])[0].rule_id, "rtl.syntax_or_port_error");
    let stub = |en: &str| {
        format!("module sensor ({en} en, input [1:0] d, output q, inout vin); endmodule\n")
    };
    write("rtl/top.v", &top(&stub("input")));
    assert_eq!(
        explain(&messages[..1])[0].rule_id,
        "rtl.syntax_or_port_error"
    );
    write("rtl/top.v", &top(&stub("inout")));
    assert!(explain(&messages[..1])[0].summary.contains("'inout': en."));
    std::fs::remove_dir_all(&dir).unwrap();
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
        // Its LEF cannot be read here.
        assert!(found.summary.contains("\"Build as Hard Macro\""));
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

/// A directory with a macro of 40 x 40 um that uses the layer, and what is found with it.
struct Lab(std::path::PathBuf);

impl Lab {
    fn new(name: &str, layer: &str) -> Self {
        let name = format!("openhighway-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(dir.join("ip")).unwrap();
        let lef = format!(
            "MACRO ram\n CLASS BLOCK ;\n SIZE 40 BY 40 ;\n OBS\n  LAYER {layer} ;\n   RECT 0 0 40 40 ;\n END\nEND ram\n"
        );
        std::fs::write(dir.join("ip/m.lef"), lef).unwrap();
        Self(dir)
    }

    fn only(&self, request: &AnalyzeDiagnosticsRequest) -> FlowDiagnostic {
        let workspace = Workspace::open(&self.0).unwrap();
        let mut found = analyze_in(Some(&workspace), request).diagnostics;
        assert_eq!(found.len(), 1, "{found:#?}");
        found.remove(0)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn macros_that_block_the_straps_are_named() {
    let lab = Lab::new("blocking", "met5");
    let below = Lab::new("not-blocking", "met4");
    for (backend, text) in [
        (
            "orfs",
            "[ERROR PDN-0233] Failed to generate full power grid.",
        ),
        (
            "librelane",
            "[ERROR PSM-0069] Check connectivity failed on VPWR.",
        ),
    ] {
        let mut request = with_macro(backend, &[text]);
        let summary = lab.only(&request).summary;
        assert!(
            summary.starts_with("The macro 'ram' has shapes on met5,"),
            "{summary}"
        );
        assert!(summary.contains("enable \"Build as Hard Macro\" in its Flow Config"));
        assert!(summary.contains("package it again"));
        // This would not help.
        for advice in ["Turn the macro", "PDN_HPITCH"] {
            assert!(!summary.contains(advice), "{summary}");
        }
        let other = below.only(&request).summary;
        assert!(other.contains("Turn the macro by 90 degrees"), "{other}");
        assert!(other.contains("\"Build as Hard Macro\""), "{other}");

        request.project.macros.push(MacroReference {
            lef_path: "ip/m.lef".into(),
            ..memory("ram")
        });
        let summary = lab.only(&request).summary;
        assert!(summary.starts_with("The macros 'ram', 'ram' have shapes on met5,"));
        // Nobody can switch that on for a drawn layout, or for a block that is too high for another block.
        for used in &mut request.project.macros {
            used.kind = Some(MacroKind::Analog);
        }
        let summary = lab.only(&request).summary;
        assert!(summary.contains("layout without met5"), "{summary}");
        let config = &mut request.project.config;
        config.insert("build_as_macro".into(), json!(true));
        let summary = below.only(&request).summary;
        assert!(summary.contains("macros that stay below met4"), "{summary}");
    }
}

#[test]
fn cells_in_narrow_strips_explain_violations() {
    let lab = Lab::new("strips", "met4");
    let mut request = with_metrics(
        "orfs",
        DigitalMetrics {
            drc_violations: Some(12),
            lvs_errors: Some(4),
            ..Default::default()
        },
    );
    request.project.macros = vec![memory("ram")];
    let mut at = |x: f64, lvs_only: bool| {
        let plan = json!({ "die_area_um": [0, 0, 200, 200], "core_area_um": [10, 10, 190, 190],
        "macro_placements": [{
            "instance_name": "u_ram", "macro_name": "ram", "x_um": x, "y_um": 80,
            "orientation": "N",
        }]});
        request.project.floorplan = Some(serde_json::from_value(plan).unwrap());
        let digital = request.metrics.as_mut().unwrap().digital.as_mut().unwrap();
        digital.drc_violations = Some(if lvs_only { 0 } else { 12 });
        (lab.only(&request), only(&request))
    };
    let (found, unreadable) = at(16.0, false);
    assert_eq!(found.rule_id, "drc.violations_present");
    let cause = "a strip of less than 20 um beside 'u_ram'";
    assert!(found.summary.contains(cause), "{}", found.summary);
    assert!(found.summary.contains("get no power"), "{}", found.summary);
    let fix = &found.quick_fixes[0];
    assert_eq!(fix.label, "Open Floorplan Editor");
    assert_eq!(opened_panels(&found), ["floorplan -"]);
    // The die has a size, so that there is only the density.
    assert_eq!(
        settings(&found),
        [("place_density", &json!(0.51), "floorplan")]
    );
    // Nothing is known about the size of the macro without its file.
    assert!(opened_panels(&unreadable).is_empty());

    let (found, _) = at(16.0, true);
    assert_eq!(found.title, "Layout does not match the netlist");
    assert!(found.summary.contains(cause), "{}", found.summary);
    assert_eq!(opened_panels(&found), ["floorplan -"]);

    let (found, _) = at(80.0, false);
    assert!(!found.summary.contains("strip"), "{}", found.summary);
    assert!(opened_panels(&found).is_empty());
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

    // The PDK is there, but the run directory got no link to it.
    let failed = "the link to the models of 'sky130A' could not be created (exit code 1)";
    for reason in [
        "sh: 0: cannot open .openhighway-work/.scripts/1-2-3.sh: No such file",
        "ln: failed to create symbolic link 'amp/pdk': File exists",
    ] {
        let text = format!("backend 'spice' error: {failed}: {reason}");
        let found = analyze(&request("spice", &[reason, &text])).diagnostics;
        assert!(found.is_empty(), "{found:?}");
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

    let problem = "Cannot connect to the Docker daemon at unix:///var/run/docker.sock.";
    request.logs = vec![line(&format!(
        "{problem}\nDocker is not installed or not running."
    ))];
    let found = only(&request);
    assert_eq!(found.evidence.as_deref(), Some(problem));
    assert_eq!(found.title, "Docker is not available");
    // The first one depends on what is installed here, as in the Environment Doctor.
    let (hint, command) = openhighway_runtime::start_docker();
    assert_eq!(commands(&found), [command, "docker info"]);
    assert!(found.summary.contains(hint), "{}", found.summary);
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
        "All 605 are routine and not about this design, so no action is needed: ",
        "523 about Liberty files of the PDK",
        "10 about LEF files of the PDK",
        "48 about defaults and steps of the tools",
        "24 in the lists that LibreLane repeats",
    ] {
        assert!(diagnostic.summary.contains(part), "{}", diagnostic.summary);
    }
    assert!(!diagnostic.summary.contains("Check"));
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
    let diagnostics = analyze(&finished(&warnings)).diagnostics;
    // Slow edges also have a rule of their own.
    let [slow_edges, diagnostic] = &diagnostics[..] else {
        panic!("{diagnostics:#?}");
    };
    assert_eq!(slow_edges.rule_id, "timing.max_slew_violation");
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Warning);
    assert_eq!(
        diagnostic.title,
        "29 of 634 warnings are about the design, 605 are routine"
    );
    assert_eq!(
        diagnostic.evidence.as_deref(),
        Some("[STA-0450] virtual clock clkk can not be propagated.")
    );
    let (own, others) = diagnostic.summary.split_once(" The other ").unwrap();
    assert_eq!(
        own,
        "Check the 29 warnings about the design: [STA-0450] virtual clock clkk can not be propagated. (26 times); 12 Max Slew violations found. (2 times); [STA-1171] macros/ram/ram.lib line 9, default_fanout_load is 0.0."
    );
    assert!(others.starts_with("605 are routine and not about this design"));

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
        kind: None,
    }];
    let title = only(&request).title;
    assert_eq!(
        title,
        "1 of 605 warnings is about the design, 604 are routine"
    );
}

/// Whoever reads the title and the summary in one line must not find two numbers for the same thing.
#[test]
fn counts_of_warnings_add_up() {
    let summary = |own: usize, routine: usize| {
        let texts = (0..own).map(|i| format!("[WARNING ABC-{:04}] Net is odd.", i % 8));
        let mut warnings: Vec<(String, usize)> = texts.map(|text| (text, 1)).collect();
        warnings.push((ROUTINE[0].0.into(), routine));
        let warnings: Vec<(&str, usize)> = warnings.iter().map(|(t, n)| (t.as_str(), *n)).collect();
        let found = only(&finished(&warnings));
        format!("{}: {}", found.title, found.summary)
    };
    let text = summary(354, 6);
    let start = "354 of 360 warnings are about the design, 6 are routine: Check the 354 warnings about the design: [WARNING ABC-0000] Net is odd. (45 times); ";
    assert!(text.starts_with(start), "{text}");
    // 45 for each of the first two kinds, and 44 for the others.
    let end = "; and 132 more of 3 other kinds. The other 6 are routine and not about this design, so no action is needed: 6 about Liberty files of the PDK.";
    assert!(text.ends_with(end), "{text}");
    let text = summary(12, 0);
    assert!(text.starts_with("All 12 warnings are about the design: Check the 12"));
    assert!(!text.contains("routine"), "{text}");
    let text = summary(12, 1);
    assert!(text.starts_with("12 of 13 warnings are about the design, 1 is routine: "));
    assert!(text.contains(" The other one is routine"), "{text}");
}

#[test]
fn pads_need_constraints_in_their_own_direction_only() {
    let warnings = |inputs: usize, outputs: usize, endpoints: usize| {
        let texts = [
            format!("Warning: There are {inputs} input ports missing set_input_delay."),
            format!("Warning: There are {outputs} output ports missing set_output_delay."),
            format!("Warning: There are {endpoints} unconstrained endpoints."),
        ];
        let mut all = ROUTINE.to_vec();
        all.extend(texts.iter().map(|text| (text.as_str(), 1)));
        let mut request = finished(&all);
        request.project.backend_id = "orfs".into();
        request
    };
    let pad = |name: &str, role: &str| json!({ "instance_name": format!("p_{name}"), "edge": "north", "order": 0, "role": role, "signal_name": name });
    let padring = json!({ "padring": {
        "enabled": true, "die_width_um": 1000.0, "die_height_um": 1000.0, "pad_ring_margin_um": 300.0,
        "pads": [
            pad("clk", "digital_in"), pad("en", "digital_in"), pad("q", "digital_out"),
            pad("io", "digital_inout"), pad("bias", "analog_io"),
        ],
    }});
    let title = |mut request: AnalyzeDiagnosticsRequest| {
        request.project.floorplan = Some(serde_json::from_value(padring.clone()).unwrap());
        only(&request).title
    };
    let none = "None of the 608 warnings is about the design";
    // Two inputs, one output, and one that is none of them.
    assert_eq!(title(warnings(1, 2, 2)), none);
    assert_eq!(title(warnings(2, 3, 3)), none);
    // The bidirectional one has no delay either.
    assert_eq!(
        title(warnings(3, 4, 4)),
        "3 of 608 warnings are about the design, 605 are routine"
    );
    // The ports of a design without pads all count.
    let found = only(&warnings(1, 2, 2));
    assert_eq!(
        found.title,
        "3 of 608 warnings are about the design, 605 are routine"
    );
}

/// Of a counter in LibreLane and ORFS with GF180, whose source has a time scale.
const GF180: [(&str, usize); 6] = [
    (
        "[16:50:43] WARNING  313 Lint warnings found.          checker.py:122",
        1,
    ),
    (
        "[16:50:47] WARNING  [Checker.LintWarnings] 313 Lint warnings found.          flow.py:701",
        1,
    ),
    (
        "Warning: DEF UNITS does not match reader DBU (DEF UNITS is 2000 and corresponds to a DBU of 0.0005, but reader DBU is set to 0.001) (line=5, cell=, file=6_final.def)",
        1,
    ),
    (
        "Warning: No mapping for purpose 'OUTLINE' - layer is ignored (line=6, cell=, file=6_final.def)",
        1,
    ),
    (
        "[16:52:50] WARNING  [ODB-0186] macro gf180mcu_fd_io__asig_5p0 references unknown site GF_IO_Site          openroad.py:323",
        15,
    ),
    (
        "[WARNING DRT-0349] LEF58_ENCLOSURE with no CUTCLASS is not supported. Skipping for layer Via1",
        4,
    ),
];

/// Messages of Verilator about missing time scales, which are not marked as warnings.
fn time_scales(file: &str, count: usize) -> Vec<LogLine> {
    let lines = (0..count).map(|index| {
        line(&format!(
            "%Warning-TIMESCALEMOD: {file}:{}:8: Timescale missing on this module as other modules have it (IEEE 1800-2023",
            21 * index + 3
        ))
    });
    lines.collect()
}

#[test]
fn units_and_time_scales_of_the_pdk_are_routine() {
    let cells =
        "/workspace/.openhighway-work/p/runs/openhighway/tmp/0ab38f8d401648898261a8b5beb37252.bb.v";
    let mut request = finished(&GF180);
    request.logs.extend(time_scales(cells, 313));
    let diagnostic = only(&request);
    assert_eq!(diagnostic.severity, DiagnosticSeverity::Info);
    assert_eq!(
        diagnostic.title,
        "None of the 23 warnings is about the design"
    );
    for part in [
        "3 about other files of the PDK",
        "19 about LEF files of the PDK",
    ] {
        assert!(diagnostic.summary.contains(part), "{}", diagnostic.summary);
    }

    // Some of them are about the sources.
    let mut warnings = GF180.to_vec();
    warnings[0].0 = "[16:50:43] WARNING  315 Lint warnings found.          checker.py:122";
    let mut request = finished(&warnings);
    request.logs.extend(time_scales(cells, 313));
    request.logs.extend(time_scales("rtl/alu.v", 2));
    let diagnostic = only(&request);
    let title = "1 of 23 warnings is about the design, 22 are routine";
    assert_eq!(diagnostic.title, title);
    let expected = "Check the warning about the design: 2 lint warnings found, without the 313 about cells of the PDK. The other 22 are routine";
    assert!(
        diagnostic.summary.starts_with(expected),
        "{}",
        diagnostic.summary
    );

    // Without the messages themselves, nobody knows.
    for lines in [0, 200] {
        let mut request = finished(&GF180);
        request.logs.extend(time_scales(cells, lines));
        let diagnostic = only(&request);
        assert_eq!(diagnostic.title, title);
        assert_eq!(
            diagnostic.evidence.as_deref(),
            Some("313 Lint warnings found.")
        );
    }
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

/// What ngspice 42 prints if a source does not exist.
fn aborted(message: &str, reason: &str, analysis: &str) -> String {
    format!(
        "Using SPARSE 1.3 as Direct Linear Solver\n{message}\ndoAnalyses: {reason}\n{analysis} simulation(s) aborted\n\
         Doing analysis at TEMP = 27.000000 and TNOM = 27.000000\nngspice-42 done"
    )
}

fn noise_of(source: &str) -> String {
    let message = format!("Warning: Noise input source {source} not in circuit");
    aborted(&message, "not found", "noise")
}

fn sweep_of(source: &str) -> String {
    let message = format!(
        "Fatal error: DC Transfer Function: Voltage source, current source, or resistor named \"{source}\" is not in the circuit"
    );
    aborted(&message, "no such device", "dc")
}

/// A noise analysis and a DC sweep, as the project has them.
fn analyses(noise: &str, sweep: &str, second: Option<&str>) -> AnalogSetupConfig {
    let end = second.map(|_| 1.0);
    let setup = json!({ "analyses": [
        {
            "kind": "noise", "output_node": "out", "input_source": noise, "sweep_type": "dec",
            "points": 10, "start_hz": 1.0, "stop_hz": 1e6,
        },
        {
            "kind": "dc", "source": sweep, "start": 0.0, "stop": 1.8, "step": 0.1,
            "second_source": second, "second_start": end, "second_stop": end, "second_step": end,
        },
    ]});
    serde_json::from_value(setup).unwrap()
}

/// The only diagnostic for a circuit in `tb/ota.spice` or, with another extension, in `tb/ota.<extension>`.
fn explain_source(
    file: &str,
    circuit: &str,
    setup: Option<AnalogSetupConfig>,
    log: &str,
) -> FlowDiagnostic {
    static NUMBER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("openhighway-source-{}-{number}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(dir.join("tb")).unwrap();
    std::fs::write(dir.join(file), circuit).unwrap();
    std::fs::write(dir.join("tb/stimuli.inc"), "Vstep step 0 ac 1\n").unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let mut request = simulated(log);
    request.project.source_files = vec![file.into()];
    request.project.analog_setup = setup;
    let mut found = analyze_in(Some(&workspace), &request).diagnostics;
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(found.len(), 1, "{found:#?}");
    let found = found.remove(0);
    assert_eq!(found.rule_id, "spice.unknown_source");
    assert_eq!(found.severity, DiagnosticSeverity::Error);
    found
}

/// The panels and fields that the fixes show.
fn opened_panels(found: &FlowDiagnostic) -> Vec<String> {
    let panels = found
        .quick_fixes
        .iter()
        .filter_map(|fix| match &fix.action {
            QuickFixAction::OpenPanel { panel, field } => {
                Some(format!("{panel} {}", field.as_deref().unwrap_or("-")))
            }
            _ => None,
        });
    panels.collect()
}

const BARE_AMPLIFIER: &str = "* OTA\n.subckt ota inp inn out vdd vss\n\
    Vsense a out 0\nM1 a inp b vss nmos\n.ends\n";

#[test]
fn analyses_of_a_bare_amplifier_use_the_sources_of_the_generated_testbench() {
    let explain =
        |setup, log: &str| explain_source("tb/ota.spice", BARE_AMPLIFIER, Some(setup), log);
    let found = explain(analyses("Vtb_in", "Vin", None), &noise_of("vtb_in"));
    assert_eq!(found.title, "SPICE source 'vtb_in' not found in circuit");
    assert_eq!(
        found.evidence.as_deref(),
        Some("Warning: Noise input source vtb_in not in circuit")
    );
    assert_eq!(
        found.summary,
        "The noise analysis uses the source 'vtb_in', which the circuit does not have. The testbench that is generated for the amplifier has the sources 'Vin', 'Vsupply'. Set the input source of the noise analysis to 'Vin' in Analog Setup."
    );
    // There is nothing to correct in the netlist.
    assert_eq!(opened_panels(&found), ["analog_setup noise_input_source"]);
    assert_eq!((found.quick_fixes.len(), &found.file_path), (1, &None));

    // The setup may be another one since then.
    let changed = explain(analyses("Vin", "Vin", None), &noise_of("vtb_in"));
    assert_eq!(changed.summary, found.summary);
    // Whatever its name is, a noise analysis needs the only source with an AC value.
    let found = explain(analyses("V1", "Vin", None), &noise_of("v1"));
    assert!(found.summary.contains("noise analysis to 'Vin'"));
    for (name, advice) in [
        ("vtb_supply", "the source of the DC sweep to 'Vsupply' in"),
        ("vtb_in", "the source of the DC sweep to 'Vin' in"),
        ("vinp", "the source of the DC sweep to 'Vin' in"),
        // Both are possible.
        ("vdd", "the source of the DC sweep to one of them in"),
    ] {
        let found = explain(analyses("Vin", name, None), &sweep_of(name));
        let title = format!("SPICE source '{name}' not found in circuit");
        assert_eq!(found.title, title);
        assert!(found.summary.starts_with("The DC sweep uses"));
        assert!(found.summary.contains(advice), "{}", found.summary);
        assert_eq!(opened_panels(&found), ["analog_setup dc_source"]);
    }
    let found = explain(analyses("Vin", "Vin", Some("Vinn")), &sweep_of("vinn"));
    assert_eq!(opened_panels(&found), ["analog_setup dc_source"]);
    let advice = "Set the second source of the DC sweep to 'Vin' in Analog Setup.";
    assert!(found.summary.ends_with(advice), "{}", found.summary);
}

#[test]
fn analyses_of_a_testbench_use_its_own_sources() {
    let testbench = "* tb\n.include stimuli.inc\n.subckt ota a b\nVinside a b 0\n.ends\n\
        Vdd vdd 0 1.8\nVsig in 0 dc 0.9\n+ ac=1\nX1 in out ota\n";
    let explain =
        |testbench: &str, setup, log: &str| explain_source("tb/ota.spice", testbench, setup, log);
    let opened = |found: &FlowDiagnostic| {
        let fixes: Vec<&str> = found.quick_fixes.iter().map(|f| f.label.as_str()).collect();
        fixes.join(", ")
    };

    let own = testbench.replace(".include stimuli.inc\n", "");
    let setup = || Some(analyses("Vin", "Vin", None));
    let found = explain(&own, setup(), &noise_of("vin"));
    assert_eq!(
        found.summary,
        "The noise analysis uses the source 'vin', which the circuit does not have. It has the sources 'Vdd', 'Vsig'. Set the input source of the noise analysis to 'Vsig' in Analog Setup."
    );
    // The second one shows where that is.
    assert_eq!(opened(&found), "Open Analog Setup, Open ota.spice:6");
    let found = explain(&own, setup(), &sweep_of("vin"));
    assert!(found.summary.contains("DC sweep to one of them"));
    // Files that it includes have sources as well.
    let found = explain(testbench, setup(), &noise_of("vin"));
    let expected = "It has the sources 'Vdd', 'Vsig', 'Vstep'. Set the input source of the noise analysis to one of them in";
    assert!(found.summary.contains(expected), "{}", found.summary);
    let found = explain("Vdd vdd 0 1.8\nR1 vdd 0 1k\n", setup(), &noise_of("vin"));
    assert!(found.summary.contains("only has the source 'Vdd'"));
    assert!(found.summary.ends_with(
        "to 'Vdd' in Analog Setup. It also needs an AC value for that, such as `ac 1`."
    ));
    let found = explain("R1 vdd 0 1k\n", setup(), &noise_of("vin"));
    assert!(found.summary.contains("no voltage or current source"));
    assert_eq!(opened(&found), "Open Analog Setup");

    // An analysis in the netlist is corrected there. The setup does not matter then.
    let control = own.clone() + "* vin\n.control\nnoise v(out) Vin dec 10 1 1e6\n.endc\n";
    for setup in [None, setup()] {
        let found = explain(&control, setup, &noise_of("vin"));
        assert!(
            found.summary.ends_with("Use 'Vsig' instead."),
            "{}",
            found.summary
        );
        assert_eq!(opened(&found), "Open ota.spice:11");
        assert!(opened_panels(&found).is_empty());
        assert_eq!(found.file_path.as_deref(), Some("tb/ota.spice"));
        assert_eq!(found.line_number, Some(11));
    }

    // The next line of the log would tell that a model is missing.
    let controlled = own.clone() + "F1 out 0 Vsense 2\n.op\n";
    let message = "Fatal error: f1: unknown controlling source vsense";
    let log = aborted(message, "no such parameter on this device", "run");
    let found = explain(&controlled, None, &log);
    assert!(
        found
            .summary
            .starts_with("The device 'f1' uses the source 'vsense'")
    );
    assert!(
        found
            .summary
            .ends_with("Correct the name, or add the source.")
    );
    assert_eq!(opened(&found), "Open ota.spice:9");
}

#[test]
fn sources_of_schematics_are_found() {
    let sources = "v {xschem version=3.4.4}\nC {devices/vsource.sym} 0 0 0 0 {name=Vdd value=1.8\n\
        savecurrent=false}\nT {name=Vtext vsource} 0 0 0 0 0.2 0.2 {}\n\
        C {vsource.sym} 100 0 0 0 {name=Vsig value=\"dc \\\\{VDD/2\\\\} ac 1\"}\n";
    let setup = || Some(analyses("Vin", "Vin", None));
    let found = explain_source("tb/ota.sch", sources, setup(), &noise_of("vin"));
    let expected =
        "It has the sources 'Vdd', 'Vsig'. Set the input source of the noise analysis to 'Vsig' in";
    assert!(found.summary.contains(expected), "{}", found.summary);
    let open = json!(found.quick_fixes[1].action);
    assert_eq!(
        (&open["path"], &open["line"]),
        (&json!("tb/ota.sch"), &json!(5))
    );

    // Without them, it is an amplifier that gets a testbench.
    let cell = "C {devices/ipin.sym} 0 0 0 0 {name=p1 lab=inp}\nC {nfet.sym} 0 0 0 0 {name=M1}\n";
    let found = explain_source("tb/ota.sch", cell, setup(), &noise_of("vtb_in"));
    assert_eq!(opened_panels(&found), ["analog_setup noise_input_source"]);
    assert!(
        found
            .summary
            .contains("is generated for the amplifier only has the source 'Vin'")
    );
}

#[test]
fn missing_sources_are_recognized_in_any_words() {
    for (text, name) in [
        (
            "Warning: Noise input source vtb_in not in circuit",
            "vtb_in",
        ),
        ("NOISE INPUT SOURCE VTB_IN NOT IN CIRCUIT", "VTB_IN"),
        (
            "Warning: Transfer function source vfoo not in circuit",
            "vfoo",
        ),
        ("Error: can't find source vsig", "vsig"),
        ("Cannot find source 'Vsig'.", "Vsig"),
        ("Error: no such source \"ibias\"", "ibias"),
        ("source vx1.a not in circuit", "vx1.a"),
        ("Error: source 'v1' is not in the circuit", "v1"),
    ] {
        // Without the files of the project.
        let found = only(&simulated(text));
        assert_eq!(found.rule_id, "spice.unknown_source", "{text}");
        let title = format!("SPICE source '{name}' not found in circuit");
        assert_eq!(found.title, title);
        assert!(
            found
                .summary
                .contains("generated for a bare amplifier, that is 'Vin'")
        );
        assert_eq!(found.file_path.as_deref(), Some("tb/ota.spice"));
        // Commands of a netlist may go on after that.
        let mut request = simulated(text);
        request.failed_node_id = None;
        assert_eq!(only(&request).severity, DiagnosticSeverity::Warning);
    }
    for text in [
        "Error: can't find source file rtl/top.v",
        "no such source directory",
        "Error: node out is not in the circuit",
        "Warning: Noise input source vin has no AC value",
    ] {
        let found = analyze(&simulated(text)).diagnostics;
        assert!(found.is_empty(), "{found:#?}");
    }

    // Measurements without a value are a consequence.
    let mut request = simulated(&noise_of("vtb_in"));
    request.metrics = Some(RunMetrics {
        analog_corners: vec![AnalogCornerMetrics {
            corner_name: "tt_25c".into(),
            failed_specs: vec!["onoise_total: not measured".into()],
            ..Default::default()
        }],
        ..Default::default()
    });
    assert_eq!(only(&request).rule_id, "spice.unknown_source");
}

/// 8 bits wide, unless `N` is something else.
const COUNTER: &str = "module counter #(parameter N = 8) (
  input clk, input rst_n, input en, output reg [N-1:0] q
);
  always @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 0; else if (en) q <= q + 1;
endmodule
";

#[test]
fn small_designs_get_a_utilization_with_enough_room_at_once() {
    const NO_STRAPS: &str = "[ERROR PDN-0185] Insufficient width (17.48 um) to add straps on layer met4 in grid \"grid\"";
    const TOO_FULL: &str = "[ERROR GPL-0301] Utilization 104.180 % exceeds 100%.";
    let dir = std::env::temp_dir().join(format!("openhighway-small-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("counter.v"), COUNTER).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    let failed = |pdk: &str, config: Value, text: &str| {
        let mut request = request("orfs", &[text]);
        let project = &mut request.project;
        project.pdk = pdk.into();
        project.top_module = "counter".into();
        project.source_files = vec!["counter.v".into()];
        project.config = serde_json::from_value(config).unwrap();
        request
    };
    let explain = |request: &AnalyzeDiagnosticsRequest| {
        let mut found = analyze_in(Some(&workspace), request).diagnostics;
        assert_eq!(found.len(), 1, "{found:#?}");
        let found = found.remove(0);
        assert_eq!(found.title, "Core area is too small");
        found
    };
    let suggested = |pdk: &str, config: Value| {
        let found = explain(&failed(pdk, config, NO_STRAPS));
        let [(key, value, node)] = settings(&found)[..] else {
            panic!("{found:#?}");
        };
        assert_eq!((key, node), ("core_utilization", "floorplan"));
        value.as_i64().unwrap()
    };

    for (pdk, enough) in [("nangate45", 5), ("gf180", 10), ("sky130hd", 15)] {
        // 40 is the default, and forms send numbers as text.
        for config in [
            json!({}),
            json!({ "core_utilization": 40 }),
            json!({ "core_utilization": "40" }),
        ] {
            assert_eq!(suggested(pdk, config), enough, "{pdk}");
        }
        let found = explain(&failed(pdk, json!({}), NO_STRAPS));
        assert_eq!(found.quick_fixes.len(), 1);
        let label = format!("Lower core utilization to {enough}%");
        assert_eq!(found.quick_fixes[0].label, label);
        let summary = &found.summary;
        let expected = format!("With '{pdk}', {enough}% leaves enough room");
        assert!(
            summary.contains("At a utilization of 40%") && summary.contains(&expected),
            "{summary}"
        );
        // Any other message about a core without enough room has the same reason then.
        let found = explain(&failed(pdk, json!({}), TOO_FULL));
        assert_eq!(settings(&found)[0].1, &json!(enough));
    }

    // Step by step below that, because a design that still fails has another size than it seems to have.
    let at = |utilization: u32| json!({ "core_utilization": utilization });
    for (pdk, failed, next) in [
        ("sky130hd", 20, 15),
        ("sky130hd", 15, 12),
        ("sky130hd", 12, 9),
        ("gf180", 10, 8),
        ("nangate45", 6, 5),
    ] {
        assert_eq!(suggested(pdk, at(failed)), next, "{pdk} at {failed}%");
    }
    let lowest = explain(&failed("nangate45", at(5), NO_STRAPS));
    assert!(lowest.quick_fixes.is_empty());
    // A single register needs more than that.
    let single = json!({ "verilog_top_params": "N=1" });
    let found = explain(&failed("nangate45", single, NO_STRAPS));
    assert_eq!(settings(&found)[0].1, &json!(5));
    assert!(found.summary.contains("needs a die area"));

    // Others only take a step: large designs, and those whose core or power grid has a reason of its own.
    for (pdk, config) in [
        ("sky130hd", json!({ "verilog_top_params": "N=64" })),
        ("nangate45", json!({ "verilog_top_params": "N=512" })),
        ("asap7", json!({})),
        ("sky130hd", json!({ "PDN_TCL": "pdn.tcl" })),
    ] {
        assert_eq!(suggested(pdk, config.clone()), 32, "{pdk} with {config}");
    }
    let mut unknown = failed("sky130hd", json!({}), NO_STRAPS);
    unknown.project.top_module = "missing".into();
    assert_eq!(settings(&explain(&unknown))[0].1, &json!(32));
    // Neither do wires that cross, which need another density as well.
    let crossed = "[ERROR GRT-0116] Global routing finished with congestion.";
    let request = failed("sky130hd", json!({}), crossed);
    let found = analyze_in(Some(&workspace), &request).diagnostics;
    assert_eq!(settings(&found[0])[0].1, &json!(32));
    std::fs::remove_dir_all(&dir).unwrap();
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
    let enough = json!("0 0 170 170");
    for (text, rule_id) in [
        (INFEASIBLE, "macro.no_space"),
        (
            "[ERROR MPL-0040] Failed to find a valid solution for any of the standard cell densities below.",
            "macro.no_space",
        ),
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
                "A die area of 170 x 170 um has room for the macro 'amp' (40 x 40 um) with space";
            assert!(found.summary.contains(expected), "{}", found.summary);
        }
    }

    // A core of its own would stay too small.
    let own = json!({ "die_area": "0 0 100 100", "core_area": "10 10 90 90" });
    let found = explain(&failed("orfs", INFEASIBLE, own));
    let core = json!("8.5 8.5 161.5 161.5");
    assert_eq!(
        settings(&found),
        [
            ("die_area", &enough, "floorplan"),
            ("core_area", &core, "floorplan")
        ]
    );
    // It never suggests what has failed already.
    let found = explain(&failed("orfs", INFEASIBLE, json!({ "die_area": enough })));
    let larger = json!("0 0 210 210");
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
