//! Hold timing, and the limits for edges and loads.

use super::*;

fn workspace(name: &str) -> (std::path::PathBuf, Workspace) {
    let id = format!("oh-limits-{name}-{}", std::process::id());
    let dir = std::env::temp_dir().join(id);
    std::fs::create_dir_all(dir.join("sdc")).unwrap();
    let workspace = Workspace::open(&dir).unwrap();
    (dir, workspace)
}

fn ids(diagnostics: &[FlowDiagnostic]) -> Vec<&str> {
    let ids = diagnostics.iter().map(|d| d.rule_id.as_str());
    ids.collect()
}

fn hold(backend: &str, slack: f64) -> AnalyzeDiagnosticsRequest {
    let digital = DigitalMetrics {
        wns_ns: Some(1.0),
        hold_wns_ns: Some(slack),
        ..Default::default()
    };
    with_metrics(backend, digital)
}

/// With the number of pins that have slow edges and large loads.
fn beyond(backend: &str, slew: u64, capacitance: u64) -> AnalyzeDiagnosticsRequest {
    let key = match backend {
        "orfs" => "limit_violations",
        _ => "signoff",
    };
    let counts = json!({ "max_slew_violations": slew, "max_cap_violations": capacitance });
    let mut request = with_metrics(backend, DigitalMetrics::default());
    let extra = &mut request.metrics.as_mut().unwrap().extra;
    extra.insert(key.into(), counts);
    request
}

#[test]
fn hold_violations_raise_the_margin() {
    let mut request = hold("orfs", -0.015);
    let found = only(&request);
    assert_eq!(found.rule_id, "timing.hold_violation");
    assert_eq!(found.severity, DiagnosticSeverity::Warning);
    assert_eq!(found.evidence.as_deref(), Some("hold_wns_ns = -0.015"));
    assert!(found.summary.contains("0.015 ns too early"));
    assert!(found.summary.contains("(HOLD_SLACK_MARGIN)"));
    let margin = json!(0.023);
    assert_eq!(settings(&found), [("hold_slack_margin", &margin, "cts")]);

    // It adds to a margin that was not enough.
    let mut config = |key: &str, value: Value| {
        request.project.config = BTreeMap::from([(key.to_string(), value)]);
        only(&request)
    };
    let found = config("hold_slack_margin", json!("0.05"));
    assert_eq!(*settings(&found)[0].1, json!(0.073));
    // The variable has the last word, so the setting would do nothing.
    let found = config("extra_mk_vars", json!({ "HOLD_SLACK_MARGIN": "0.05" }));
    assert!(settings(&found).is_empty());

    let mut request = hold("librelane", -0.015);
    let own = json!({ "RUN_LINTER": false });
    request.project.config.insert("extra_json".into(), own);
    let found = only(&request);
    assert!(found.summary.contains("(PL_RESIZER_HOLD_SLACK_MARGIN)"));
    let all = json!({ "RUN_LINTER": false, "PL_RESIZER_HOLD_SLACK_MARGIN": 0.123 });
    assert_eq!(settings(&found), [("extra_json", &all, "cts")]);

    for slack in [0.0, 0.2] {
        assert!(analyze(&hold("orfs", slack)).diagnostics.is_empty());
    }
}

#[test]
fn hold_violations_count_after_the_clock_tree() {
    // The clock is an ideal one until then.
    let mut request = hold("orfs", -0.1);
    for (failed, is_shown) in [
        ("floorplan", false),
        ("place", false),
        ("cts", false),
        ("route", true),
        ("finish", true),
    ] {
        request.failed_node_id = Some(failed.into());
        let found = analyze(&request).diagnostics;
        assert_eq!(!found.is_empty(), is_shown, "{failed}");
    }
    request.failed_node_id = None;

    let (dir, workspace) = workspace("partial");
    request.project.id = "p".into();
    for (i, (target, is_shown)) in [
        (Some("place"), false),
        (Some("cts"), true),
        (Some("route"), true),
        (None, true),
    ]
    .into_iter()
    .enumerate()
    {
        let slack = -0.1 - i as f64;
        let run = serde_json::from_value(json!({
            "run_id": format!("run-{i}"), "label": "", "project_id": "p", "backend_id": "orfs",
            "pdk": "sky130hd", "started_at": "2026-01-01T00:00:00Z", "finished_at": null,
            "succeeded": true, "duration_secs": null, "target_node_id": target,
            "metrics": { "digital": { "hold_wns_ns": slack }, "analog_corners": [], "extra": {} },
            "config_snapshot": { "hold_slack_margin": 0.2 },
        }));
        openhighway_workspace::append_run(&dir, &run.unwrap()).unwrap();
        request.metrics.as_mut().unwrap().digital = Some(DigitalMetrics {
            hold_wns_ns: Some(slack),
            ..Default::default()
        });
        let found = analyze_in(Some(&workspace), &request).diagnostics;
        assert_eq!(!found.is_empty(), is_shown, "{target:?}");
        if is_shown {
            // On top of the margin of that run, and not of the project, which may have a new one.
            let margin = ((0.2 - slack * 1.5) * 1e3_f64).ceil() / 1e3;
            assert_eq!(*settings(&found[0])[0].1, json!(margin));
        }
    }
    // Once is enough.
    let margin = json!(5.0);
    let config = &mut request.project.config;
    config.insert("hold_slack_margin".into(), margin);
    let found = analyze_in(Some(&workspace), &request).diagnostics;
    assert!(settings(&found[0]).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn slow_edges_and_large_loads_are_told() {
    let found = analyze(&beyond("orfs", 152, 0)).diagnostics;
    assert_eq!(ids(&found), ["timing.max_slew_violation"]);
    assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
    let evidence = "max_slew_violations = 152";
    assert_eq!(found[0].evidence.as_deref(), Some(evidence));
    assert!(found[0].summary.starts_with("152 pins have slower edges"));
    let margin = json!({ "SLEW_MARGIN": 20 });
    assert_eq!(settings(&found[0]), [("extra_mk_vars", &margin, "place")]);

    let mut request = beyond("librelane", 3, 1);
    let found = analyze(&request).diagnostics;
    let both = [
        "timing.max_slew_violation",
        "timing.max_capacitance_violation",
    ];
    assert_eq!(ids(&found), both);
    assert!(found[1].summary.starts_with("1 pin has a larger load"));
    let margin = json!({ "DESIGN_REPAIR_MAX_CAP_PCT": 30 });
    assert_eq!(settings(&found[1]), [("extra_json", &margin, "place")]);
    // There is an end to that.
    let most = json!({ "DESIGN_REPAIR_MAX_CAP_PCT": 50 });
    request.project.config.insert("extra_json".into(), most);
    let found = analyze(&request).diagnostics;
    assert!(settings(&found[1]).is_empty());

    assert!(analyze(&beyond("orfs", 0, 0)).diagnostics.is_empty());
    // Placement is what repairs them.
    request.failed_node_id = Some("place".into());
    assert!(analyze(&request).diagnostics.is_empty());
}

#[test]
fn analog_pads_have_no_slow_edges() {
    let mut request = beyond("orfs", 1, 0);
    let pad =
        json!({ "instance_name": "p_bias", "edge": "north", "order": 0, "role": "analog_io" });
    let floorplan = json!({ "padring": {
        "enabled": true, "die_width_um": 1000.0, "die_height_um": 1000.0, "pad_ring_margin_um": 300.0,
        "pads": [pad],
    }});
    request.project.floorplan = Some(serde_json::from_value(floorplan).unwrap());
    assert_eq!(only(&request).rule_id, "timing.max_slew_violation");
    request.project.pdk = "ihp-sg13g2".into();
    assert!(analyze(&request).diagnostics.is_empty());
    let counts = json!({ "max_slew_violations": 3 });
    let extra = &mut request.metrics.as_mut().unwrap().extra;
    extra.insert("limit_violations".into(), counts);
    assert!(only(&request).summary.starts_with("2 pins have"));
}

#[test]
fn logs_tell_violations_without_metrics() {
    let logs = [
        // Of placement, before the repair.
        "max slew violation count 152",
        "hold violation count 0",
        "[INFO RSZ-0046] Found 12 endpoints with hold violations.",
        "max slew violation count 0",
        "max cap violation count 2",
        "hold violation count 4",
    ];
    let mut request = request("orfs", &logs);
    request.failed_node_id = None;
    let found = analyze(&request).diagnostics;
    let expected = ["timing.hold_violation", "timing.max_capacitance_violation"];
    assert_eq!(ids(&found), expected);
    assert_eq!(found[0].evidence.as_deref(), Some(logs[5]));
    assert_eq!(found[1].evidence.as_deref(), Some(logs[4]));
    assert!(found[1].summary.starts_with("Some pins have"));
    // Metrics are more reliable.
    let mut known = beyond("orfs", 0, 0);
    known.logs = request.logs;
    let digital = known.metrics.as_mut().unwrap().digital.as_mut().unwrap();
    digital.hold_wns_ns = Some(0.1);
    assert!(analyze(&known).diagnostics.is_empty());

    // LibreLane fails because of them.
    let mut request = hold("librelane", -0.02);
    request.failed_node_id = Some("signoff".into());
    request.logs = vec![line("Hold violations found in the following corners:")];
    assert_eq!(only(&request).severity, DiagnosticSeverity::Error);
    request.logs = vec![line("No hold violations found")];
    assert_eq!(only(&request).severity, DiagnosticSeverity::Warning);
}

#[test]
fn limits_of_the_project_are_not_those_of_the_pdk() {
    let (dir, workspace) = workspace("own");
    let sdc = "create_clock -period 10 [get_ports clk]\nset_max_transition 0.04 [current_design]\n";
    std::fs::write(dir.join("sdc/top.sdc"), sdc).unwrap();
    let place = |found: &FlowDiagnostic| (found.file_path.clone(), found.line_number);
    let in_sdc = (Some("sdc/top.sdc".to_string()), Some(2));

    // The flow stops.
    let text = "[ERROR RSZ-0090] Max transition time from SDC is 0.040ns. Best achievable transition time is 0.043ns";
    let mut request = request("orfs", &[text]);
    let own = json!("sdc/top.sdc");
    request.project.config.insert("custom_sdc_file".into(), own);
    let explain = |request: &AnalyzeDiagnosticsRequest| {
        let mut found = analyze_in(Some(&workspace), request).diagnostics;
        assert_eq!(ids(&found), ["timing.unreachable_transition"]);
        found.remove(0)
    };
    let found = explain(&request);
    assert_eq!(place(&found), in_sdc);
    assert!(found.title.starts_with("Constraints ask"), "{found:?}");
    let expected =
        "`set_max_transition` with 0.04 ns in sdc/top.sdc, line 2, and not one of the PDK";
    assert!(found.summary.contains(expected), "{}", found.summary);
    assert!(commands(&found).is_empty());
    assert_eq!(found.quick_fixes[0].label, "Open top.sdc:2");
    // A memory does not change that, unless the number is another one.
    request.project.macros = vec![memory("ram")];
    assert_eq!(place(&explain(&request)), in_sdc);
    request.logs = vec![line(&text.replace("0.040ns", "0.020ns"))];
    let found = explain(&request);
    assert!(found.title.starts_with("Liberty file asks"));
    assert_eq!(commands(&found).len(), 1);
    // Picoseconds.
    request.project.pdk = "asap7".into();
    request.logs = vec![line(&text.replace("0.040ns", "0.040ps"))];
    assert_eq!(place(&explain(&request)), in_sdc);
    // Nothing of the project has a limit.
    request.project.macros.clear();
    request.project.config.clear();
    let found = explain(&request);
    assert!(found.summary.contains("look for `set_max_transition`"));

    // The setting of LibreLane for the same thing.
    let mut request = super::request("librelane", &[text]);
    let own = json!({ "MAX_TRANSITION_CONSTRAINT": 0.04 });
    request.project.config.insert("extra_json".into(), own);
    let found = explain(&request);
    let expected = "`MAX_TRANSITION_CONSTRAINT` with 0.04 ns in the additional settings";
    assert!(found.summary.contains(expected), "{}", found.summary);

    // The flow gets to its end, but not all pins meet the limit.
    let mut request = beyond("orfs", 152, 3);
    let own = json!("sdc/top.sdc");
    request.project.config.insert("custom_sdc_file".into(), own);
    let found = analyze_in(Some(&workspace), &request).diagnostics;
    assert_eq!(place(&found[0]), in_sdc);
    assert_eq!(found[0].quick_fixes[0].label, "Open top.sdc:2");
    assert!(found[0].summary.contains("a limit of its own"));
    // It has none for loads.
    assert_eq!(place(&found[1]), (None, None));
    assert!(!found[1].summary.contains("a limit of its own"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// An ECO replaces the constraints of the project, so a limit in there is not one of the project's own file.
#[test]
fn limits_of_an_eco_are_told() {
    let (dir, workspace) = workspace("eco");
    let write = |path: &str, limit: &str| {
        let text = format!("create_clock -period 10 [get_ports clk]\n{limit}\n");
        std::fs::write(dir.join(path), text).unwrap();
    };
    write("sdc/top.sdc", "set_max_transition 0.04 [current_design]");
    write("sdc/eco.sdc", "\nset_max_transition 0.02 [current_design]");
    write("sdc/loads.sdc", "set_max_capacitance 0.01 [current_design]");
    let place = |request: &AnalyzeDiagnosticsRequest| {
        let found = analyze_in(Some(&workspace), request).diagnostics;
        let of = |d: &FlowDiagnostic| Some((d.file_path.clone()?, d.line_number?));
        let is_told = found[0].summary.contains("(the constraints of the ECO)");
        let place = of(&found[0]).map(|(path, line)| format!("{path}:{line}"));
        (place.unwrap_or_default(), is_told)
    };
    for backend in ["orfs", "librelane"] {
        let (key, id) = match backend {
            "orfs" => ("custom_sdc_file", "p-orfs"),
            _ => ("PNR_SDC_FILE", "p-librelane"),
        };
        let run = |sdc: Option<&str>, from: Option<&str>, slack: f64| {
            let mut request = beyond(backend, 152, 0);
            request.project.id = id.into();
            let config = &mut request.project.config;
            config.insert(key.into(), json!("sdc/top.sdc"));
            let metrics = request.metrics.as_mut().unwrap();
            metrics.digital.as_mut().unwrap().wns_ns = Some(slack);
            if let Some(from) = from {
                let resume = json!({ "from_node_id": from, "eco_sdc_path": sdc });
                metrics.extra.insert("flow_resume".into(), resume);
            }
            let run = json!({
                "run_id": format!("run-{slack}"), "label": "", "project_id": id, "backend_id": backend,
                "pdk": "sky130hd", "started_at": "2026-01-01T00:00:00Z", "finished_at": null,
                "succeeded": true, "duration_secs": null, "metrics": metrics,
            });
            openhighway_workspace::append_run(&dir, &serde_json::from_value(run).unwrap()).unwrap();
            request
        };
        let own = ("sdc/top.sdc:2".to_string(), false);
        let eco = ("sdc/eco.sdc:3".to_string(), true);
        let before = run(None, None, 1.0);
        assert_eq!(place(&before), own);
        let changed = run(Some("sdc/eco.sdc"), Some("cts"), 2.0);
        assert_eq!(place(&changed), eco);
        // The results that later stages start from have these constraints as well, unlike those before the ECO.
        assert_eq!(place(&run(None, Some("route"), 3.0)), eco);
        assert_eq!(place(&run(None, Some("cts"), 4.0)), own);
        assert_eq!(place(&run(None, Some("place"), 5.0)), own);
        // Without a limit in the new ones, it is that of the cells.
        let loads = run(Some("sdc/loads.sdc"), Some("route"), 6.0);
        assert_eq!(place(&loads), (String::new(), false));
        assert_eq!(place(&run(None, None, 7.0)), own);
        // Looking at an earlier run again.
        assert_eq!(place(&changed), eco);
        assert_eq!(place(&before), own);

        // While it runs, only the log tells.
        let text = "[ERROR RSZ-0090] Max transition time from SDC is 0.020ns. Best achievable transition time is 0.043ns";
        let start = match backend {
            "orfs" => "ECO: changing the result of 'place' with the constraints of sdc/eco.sdc",
            _ => "ECO: going on with the constraints of sdc/eco.sdc",
        };
        let mut failed = super::request(backend, &[start, text]);
        failed.project = before.project.clone();
        failed.metrics = None;
        assert_eq!(place(&failed), eco);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// From a flow with 0.03 ns in sky130hd.
#[test]
fn a_core_is_not_too_small_if_a_limit_fills_it_with_buffers() {
    let (dir, workspace) = workspace("filled");
    let sdc = "create_clock -period 10 [get_ports clk]\nset_max_transition 0.03 [current_design]\n";
    std::fs::write(dir.join("sdc/top.sdc"), sdc).unwrap();
    let budget = "[WARNING RSZ-0170] Cannot repair slew on net _029_ driven by _146_/Y: driver resistance x repeater pin capacitance (2.71e-11) already meets or exceeds the slew budget (1.97e-11). ";
    let overfull = "[ERROR DPL-0038] Utilization greater than 100%, impossible to legalize";
    let mut request = request("orfs", &[budget, overfull]);
    let found = |request: &_| analyze_in(Some(&workspace), request).diagnostics;
    // The limit may be that of a Liberty file, which the message does not tell.
    let without = found(&request);
    assert!(!ids(&without).contains(&"timing.unreachable_transition"));

    let own = json!("sdc/top.sdc");
    request.project.config.insert("custom_sdc_file".into(), own);
    let first = &found(&request)[0];
    assert_eq!(first.rule_id, "timing.unreachable_transition");
    assert_eq!(first.file_path.as_deref(), Some("sdc/top.sdc"));
    assert_eq!(first.line_number, Some(2));
    let expected = "`set_max_transition` with 0.03 ns in sdc/top.sdc, line 2";
    assert!(first.summary.contains(expected), "{}", first.summary);
    // The cells fit, so the limit has stopped nothing.
    request.logs.pop();
    assert!(!ids(&found(&request)).contains(&"timing.unreachable_transition"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_repair_that_gave_up_needs_no_larger_margin() {
    let mut request = hold("orfs", -3.089);
    request.logs = vec![
        line("[WARNING RSZ-0066] Unable to repair all hold violations."),
        line("[ERROR RSZ-0060] Max buffer count reached."),
    ];
    // It is part of this stage.
    request.failed_node_id = Some("cts".into());
    let found = analyze(&request).diagnostics;
    assert_eq!(found[0].rule_id, "timing.hold_violation");
    assert_eq!(found[0].severity, DiagnosticSeverity::Error);
    assert!(found[0].summary.contains("set_clock_uncertainty -hold"));
    assert!(found[0].quick_fixes.is_empty());
    let evidence = found[0].evidence.as_deref().unwrap();
    assert!(evidence.contains("RSZ-0066"), "{evidence}");
}
