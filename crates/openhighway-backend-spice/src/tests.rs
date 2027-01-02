use super::*;
use crate::config::Limit;
use crate::netlist::{Contents, NO_ANALYSIS, adapt_export, has_supply, testbench, uses_supply};
use crate::results::{Outputs, corner_metrics, missing_output, parse_log};
use crate::setup::Setup;
use chrono::Utc;
use openhighway_core::{CoreError, ExecutionTargetConfig};
use openhighway_reports::DeviceTable;
use openhighway_workspace::{ANALOG_SETTINGS, SHARED_SETTINGS};

mod analog;
#[cfg(unix)]
mod pdk_links;
#[cfg(unix)]
mod post_layout;
mod trust;

/// Log of ngspice 47 for the generated testbench with an amplifier in ihp-sg13g2.
const LOG: &str = include_str!("fixtures/ngspice.log");

const AMPLIFIER: &str = "* demo\n.subckt opamp_top inp inn out\n\
    E1 mid 0 inp inn 1000\nR1 mid out 1k\nC1 out 0 1n\n.ends\n";

fn sample_project() -> ProjectManifest {
    ProjectManifest {
        id: "amp-1".into(),
        name: "OpAmp".into(),
        domain: DesignDomain::Analog,
        pdk: "sky130A".into(),
        backend_id: "spice".into(),
        top_module: "opamp_top".into(),
        source_files: vec!["spice/opamp_top.spice".into()],
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Local { tool_root: None },
        // The UI sends form values as text.
        config: BTreeMap::from([
            ("vdd_v".into(), json!("1.8")),
            ("corners".into(), json!("tt_25c,ss_125c,ff_m40c")),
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

fn with(settings: &[(&str, serde_json::Value)]) -> ProjectManifest {
    let mut project = sample_project();
    let settings = settings.iter().cloned();
    project
        .config
        .extend(settings.map(|(k, v)| (k.to_string(), v)));
    project
}

fn decks(project: &ProjectManifest) -> BTreeMap<String, String> {
    SpiceBackend::new().generate_config(project).unwrap().files
}

fn scan(netlist: &str) -> Contents {
    let mut contents = Contents::default();
    contents.scan(netlist);
    contents
}

#[test]
fn generates_parallel_pvt_corner_waves() {
    let project = with(&[("max_parallel", json!("2"))]);
    let backend = SpiceBackend::new();
    let graph = backend.build_flow_graph(&project).unwrap();
    let waves = graph.execution_waves().unwrap();
    assert_eq!(waves.len(), 3);
    assert_eq!(waves[0], ["netlist"]);
    assert_eq!(waves[1].len(), 3);
    assert_eq!(waves[2], ["summarize"]);
    // One corner can be simulated on its own.
    assert_eq!(
        graph.subgraph_to("sim_ss_125c").unwrap(),
        ["netlist", "sim_ss_125c"]
    );
    use openhighway_executor::ExecutableBackend;
    assert_eq!(backend.max_parallel_nodes(&project), Some(2));
}

#[test]
fn corner_names_define_the_operating_condition() {
    let parse = |name| {
        let c = Corner::parse(name, 1.8, 10.0).unwrap();
        (c.process, c.voltage_v, c.temperature_c)
    };
    assert_eq!(parse("tt_25c"), ("tt".into(), 1.8, 25.0));
    assert_eq!(parse("ss_125c"), ("ss".into(), 1.62, 125.0));
    assert_eq!(parse("ff_m40c"), ("ff".into(), 1.98, -40.0));
    assert_eq!(parse("SF_0C"), ("sf".into(), 1.8, 0.0));
    assert_eq!(parse("ss_85c_1v7"), ("ss".into(), 1.7, 85.0));
    for name in [
        "tt",
        "xx_25c",
        "tt_25",
        "tt_infc",
        "tt_1e3c",
        "tt_25c_",
        "tt_25c_1v8_x",
    ] {
        assert!(Corner::parse(name, 1.8, 10.0).is_err(), "accepted: {name}");
    }
}

#[test]
fn the_usual_supply_depends_on_the_pdk() {
    let supplies = |pdk: &str, settings: &[(&str, serde_json::Value)]| {
        let mut project = with(settings);
        project.pdk = pdk.into();
        if !settings.iter().any(|(key, _)| *key == "vdd_v") {
            project.config.remove("vdd_v");
        }
        let sweep = Sweep::of(&project, &SpiceBackend::new().config_schema()).unwrap();
        let supplies = sweep.corners.iter().map(|corner| corner.voltage_v);
        supplies.collect::<Vec<_>>()
    };
    // In the order tt, ss, ff.
    assert_eq!(supplies("gf180mcuD", &[]), [3.3, 3.0, 3.6]);
    assert_eq!(supplies("gf180mcuC", &[]), [3.3, 3.0, 3.6]);
    assert_eq!(supplies("sky130A", &[]), [1.8, 1.62, 1.98]);
    assert_eq!(supplies("ihp-sg13g2", &[]), [1.2, 1.08, 1.32]);
    assert_eq!(
        supplies("gf180mcuD", &[("vdd_v", json!(""))]),
        [3.3, 3.0, 3.6]
    );
    assert_eq!(
        supplies("gf180mcuD", &[("vdd_v", json!(3.3))]),
        [3.3, 3.0, 3.6]
    );
    // What the project tells comes first.
    let settings = [("vdd_v", json!(5)), ("supply_tolerance_pct", json!("4"))];
    assert_eq!(supplies("gf180mcuD", &settings), [5.0, 4.8, 5.2]);
    let high = [("vdd_v", json!(3.3))];
    assert_eq!(supplies("ihp-sg13g2", &high), [3.3, 2.97, 3.63]);
    assert_eq!(supplies("gf180mcuD", &settings[..1]), [5.0, 4.5, 5.5]);
    assert_eq!(supplies("gf180mcuD", &settings[1..]), [3.3, 3.168, 3.432]);
}

#[test]
fn netlists_tell_where_their_supply_comes_from() {
    for netlist in [
        "Vdd vdd 0 {VDD}",
        "Vdd vdd 0 dc 'VDD'",
        "Vsup vdd 0 dc=vdd",
        "Vdd vdd 0 pwl(0 0 1u {VDD*0.9})",
        "V1 vdd 0\n+ VDD",
        ".param half = VDD / 2\nVcm cm 0 {half}",
        ".param half='vdd/2'",
        "X1 a b regulator vin=vdd",
        "X1 a b regulator vin=2*vdd",
        "B1 out 0 V={v(in) > VDD/2 ? VDD : 0}",
        ".if (vdd == 3)\n.param x={vdd}\n.endif",
    ] {
        assert!(uses_supply(netlist), "{netlist}");
    }
    for netlist in [
        "Vdd VDD 0 1.8",
        ".param VDD=1.8\nVsup avdd 0 1.8",
        ".param vdd = 1.8",
        "* the supply is {VDD}\nVsup avdd 0 1.8",
        ".subckt amp in out vdd vss w=1u\nM1 out in vdd vdd pmos w='w'\n.ends",
        "X1 in out VDD 0 amp vdd=1.8",
        "B1 out 0 V={v(vdd)/2 + v(out,vdd)}",
        "Vsup avdd 0 {AVDD}",
        "Vsup avdd 0 {vdd_core}",
        ".include \"vdd.spice\"",
        ".meas tran delay trig v(out) val='VDD/2' rise=1",
        ".control\nlet x = {vdd}\n.endc",
    ] {
        assert!(!uses_supply(netlist), "{netlist}");
    }
    for netlist in [
        "Vdd vdd 0 1.8",
        "vsup a 0 dc=3.3 ac 1",
        "V1 a 0 pwl(0 0 1u 1)",
    ] {
        assert!(has_supply(netlist), "{netlist}");
    }
    for netlist in [
        "Vin in 0 dc 0 ac 1",
        "Vin in 0 ac 1",
        "Vsense a b 0v",
        "Vin in 0 sin(0 1 1k)",
        "R1 a 0 1k",
    ] {
        assert!(!has_supply(netlist), "{netlist}");
    }
}

#[test]
fn decks_differ_in_models_supply_and_temperature() {
    let files = decks(&sample_project());
    assert_eq!(files.len(), 3);
    let deck = &files["sim_ss_125c/deck.spice"];
    assert!(deck.contains(".lib \"../pdk-models/sky130.lib.spice\" ss\n"));
    assert!(deck.contains(".param VDD=1.62\n"));
    assert!(deck.contains(".temp 125\n"));
    // Settings of the netlist must not win over those of the corner.
    assert!(deck.find("testbench.spice") < deck.find(".param VDD"));
    assert!(files["sim_ff_m40c/deck.spice"].contains(".temp -40\n"));

    let mut project = with(&[("corners", json!("sf_25c"))]);
    project.pdk = "gf180mcuD".into();
    let deck = &decks(&project)["sim_sf_25c/deck.spice"];
    assert!(deck.contains("sm141064.ngspice\" sf\n"));
    assert!(deck.contains("sm141064.ngspice\" res_typical\n"));

    project.pdk = "ihp-sg13g2".into();
    let deck = &decks(&project)["sim_sf_25c/deck.spice"];
    assert!(deck.contains("cornerMOSlv.lib\" mos_sf\n"));
    assert!(deck.contains("cornerCAP.lib\" cap_typ\n"));

    let deck = &decks(&with(&[("load_pdk_models", json!("false"))]))["sim_tt_25c/deck.spice"];
    assert!(!deck.contains(".lib"));
}

#[test]
fn rejects_invalid_or_unsafe_settings() {
    type Edit = fn(&mut ProjectManifest);
    let cases: &[(&str, Edit)] = &[
        ("no sources", |p| p.source_files.clear()),
        ("second line", |p| {
            p.source_files = vec!["a.spice\n.control".into()]
        }),
        ("top cell", |p| p.top_module = "a b".into()),
        ("top cell like an option", |p| p.top_module = "-n".into()),
        ("second card in the top cell", |p| {
            p.top_module = "ota\n.control".into()
        }),
        ("command in the top cell", |p| {
            p.top_module = "ota;id".into()
        }),
        ("quoted top cell", |p| p.top_module = "ota\"".into()),
        ("pdk traversal", |p| p.pdk = "../x".into()),
        ("unknown models", |p| p.pdk = "asap7".into()),
        ("corner", |p| {
            p.config.insert("corners".into(), json!("tt_25c,../x"));
        }),
        ("corner twice", |p| {
            p.config.insert("corners".into(), json!("tt_25c, TT_25C"));
        }),
        ("no corner", |p| {
            p.config.insert("corners".into(), json!(","));
        }),
        ("limit without a number", |p| {
            p.config.insert("specs".into(), json!("dc_gain_db >= high"));
        }),
        ("limit without a comparison", |p| {
            p.config.insert("specs".into(), json!("dc_gain_db"));
        }),
        ("output node", |p| {
            p.config.insert("output_node".into(), json!("out) quit"));
        }),
        ("no parallelism", |p| {
            p.config.insert("max_parallel".into(), json!(0));
        }),
    ];
    for (name, edit) in cases {
        let mut project = sample_project();
        edit(&mut project);
        let result = SpiceBackend::new().generate_config(&project);
        assert!(
            matches!(result, Err(CoreError::Config(_))),
            "accepted: {name}"
        );
    }
}

#[test]
fn other_operators_of_specifications_are_explained() {
    let only = |operator: &str| {
        format!("only the operators '>=' and '<=' are supported, not '{operator}'")
    };
    let example = "as in 'dc_gain_db >= 60' or 'power_mw <= 1.5'";
    for (spec, problem) in [
        (
            "dc_gain_db > 60",
            format!("{}; write 'dc_gain_db >= 60'", only(">")),
        ),
        (
            "power_mw<1.5",
            format!("{}; write 'power_mw <= 1.5'", only("<")),
        ),
        (
            "dc_gain_db => 60",
            format!("{}; write 'dc_gain_db >= 60'", only("=>")),
        ),
        (
            "dc_gain_db ≥ 60",
            format!("{}; write 'dc_gain_db >= 60'", only("≥")),
        ),
        ("dc_gain_db = 60", format!("{}, {example}", only("="))),
        ("dc_gain_db > high", format!("{}, {example}", only(">"))),
        (
            "dc_gain_db >= high",
            "expected e.g. 'dc_gain_db >= 60' or 'power_mw <= 1.5'".into(),
        ),
        (
            "dc_gain_db",
            "expected e.g. 'dc_gain_db >= 60' or 'power_mw <= 1.5'".into(),
        ),
    ] {
        let mut project = sample_project();
        project.config.insert("specs".into(), json!(spec));
        let error = SpiceBackend::new().generate_config(&project).unwrap_err();
        let expected = format!("invalid specification '{spec}': {problem}");
        assert!(error.to_string().contains(&expected), "{error}");
    }
}

#[test]
fn cells_may_have_a_hyphen_in_their_name() {
    let mut project = sample_project();
    project.top_module.clear();
    assert!(decks(&project)["sim_tt_25c/deck.spice"].starts_with("* circuit, corner"));
    project.top_module = "ota-5t".into();
    assert!(decks(&project)["sim_tt_25c/deck.spice"].starts_with("* ota-5t, corner tt_25c\n"));
    let netlist = ".subckt ota-5t vdd out inn inp vss\n.ends\n";
    let files = ["ota-5t.spice".to_string()];
    let (text, _) = testbench(&files, &scan(netlist), "ota-5t", 1.0, &Setup::default()).unwrap();
    assert!(text.contains("Xtb_dut tb_vdd tb_out tb_inn tb_inp 0 ota-5t\n"));
}

#[test]
fn finds_analyses_and_subcircuits_in_netlists() {
    let contents = scan(
        "* .tran in a comment\n.SUBCKT Amp INP inn\n+ out PARAMS: w=1\n.ends\n\
         .ac dec 10 1 1g ; sweep\n.lib \"/pdk/sky130.lib.spice\" tt\n",
    );
    assert!(!contents.has_control);
    assert_eq!(contents.analyses, ["ac dec 10 1 1g"]);
    assert_eq!(contents.subcircuits["amp"], ["inp", "inn", "out"]);
    assert_eq!(contents.libraries, ["/pdk/sky130.lib.spice"]);

    let contents = scan(".control\nop\n.ac is not a card here\n.endc\n");
    assert!(contents.has_control && contents.analyses.is_empty());
}

#[test]
fn bare_amplifiers_get_an_open_loop_testbench() {
    let files = ["../../spice/amp.spice".to_string()];
    let build = |netlist: &str| testbench(&files, &scan(netlist), "amp", 2.0, &Setup::default());
    let (text, warning) = build(".subckt amp vdd out inn inp vss\n.ends\n").unwrap();
    assert!(text.contains(".include \"../../spice/amp.spice\"\n"));
    assert!(text.contains("Xtb_dut tb_vdd tb_out tb_inn tb_inp 0 amp\n"));
    assert!(text.contains("Ctb_load tb_out 0 2p\n"));
    assert!(text.contains("print power_mw\n"));
    assert_eq!(warning, None);
    // Without a supply pin there is no supply current to measure.
    let (text, _) = build(".subckt amp inp inn out\n.ends\n").unwrap();
    assert!(!text.contains("power_mw") && !text.contains("tb_vdd"));

    let error = |netlist: &str| build(netlist).unwrap_err().to_string();
    assert!(error(".subckt amp inp inn out bias\n.ends\n").contains("port 'bias'"));
    assert!(error(".subckt amp inp out vdd\n.ends\n").contains("like 'inn'"));
    assert!(error(".subckt other a b\n.ends\n").contains("nothing to simulate"));
    // These are complete, with or without a subcircuit that a testbench could be made for.
    for circuit in ["", ".subckt amp inp inn out\n.ends\n"] {
        let error = error(&format!("{circuit}V1 a 0 1\nR1 a 0 1k\n"));
        assert_eq!(error, format!("configuration error: {NO_ANALYSIS}"));
    }
}

/// Fingerprints tell the settings of circuits from those of digital flows.
#[test]
fn all_settings_count_for_the_fingerprints_of_circuits() {
    let schema = SpiceBackend::new().config_schema();
    let schema = json!(schema).to_string();
    let known = ANALOG_SETTINGS.iter().chain(&SHARED_SETTINGS);
    let known: Vec<String> = known.map(|key| format!("\"key\":\"{key}\"")).collect();
    for key in &known {
        assert!(schema.contains(key), "{key}");
    }
    assert_eq!(schema.matches("\"key\":").count(), known.len(), "{schema}");
}

#[test]
fn testbenches_of_the_user_are_kept() {
    let files = ["tb.spice".to_string()];
    let none = Setup::default();
    let build = |netlist: &str| testbench(&files, &scan(netlist), "tb", 1.0, &none).unwrap();
    // Its own `.control` section does everything.
    let (text, _) = build(".control\nrun\n.endc\n");
    assert!(!text.contains(".control"));
    // Otherwise each analysis runs on its own, because only one of a `run` can be measured.
    let (text, warning) = build(".tran 1n 1u\n.ac dec 10 1 1g\n.tran 1n 2u\n");
    for line in [
        "\ntran 1n 1u\n",
        "write tran.raw\n",
        "write ac.raw\n",
        "write tran_2.raw\n",
    ] {
        assert!(text.contains(line), "{line} is not in {text}");
    }
    assert_eq!(warning, None);
    let (text, warning) = build(".tran 1n {stop}\n.op\n");
    assert!(text.contains("\nrun\n"));
    assert!(warning.is_some());
}

#[test]
fn adapts_xschem_netlists_to_corners() {
    let is_model = |file: &str| config::is_model_file("sky130A", file);
    let cell = "**.subckt amp inp out\nR1 inp out 1k\n**.ends\n\
                .lib /pdk/libs.tech/combined/sky130.lib.spice tt\n.include other.spice\n.end\n";
    let adapted = adapt_export(cell, is_model, false);
    assert!(adapted.starts_with(".subckt amp inp out\nR1 inp out 1k\n.ends\n* replaced"));
    assert!(adapted.contains("\n.include other.spice\n"));
    assert!(scan(&adapted).libraries.is_empty());
    // The top level of a testbench has to stay at the top level.
    let bench = format!("{cell}.op\n");
    assert!(adapt_export(&bench, is_model, false).starts_with("**.subckt amp"));
    // The models stay if nothing replaces them.
    assert_eq!(
        scan(&adapt_export(cell, |_| false, false)).libraries.len(),
        1
    );
}

/// The names of variables are those of the settings of Xschem that come with the PDKs.
#[test]
fn exported_netlists_do_not_need_the_variables_of_xschem() {
    let export = "**.subckt tb_inv\nx1 in out inv\n\
                  .lib $::SKYWATER_MODELS/sky130.lib.spice.tt.red tt\n\
                  .param mc_mm_switch=0\n.param mc_pr_switch=0\n.param width=2\n\
                  .include $::SKYWATER_STDCELLS/sky130_fd_sc_hd.spice\n\
                  .tran 1n 1u\n**.ends\n";
    let is_model = |file: &str| config::is_model_file("sky130A", file);
    let adapted = adapt_export(export, is_model, false);
    assert!(scan(&adapted).libraries.is_empty(), "{adapted}");
    let lines: Vec<&str> = adapted.lines().collect();
    // They would switch the variation of a Monte Carlo analysis off.
    assert!(!lines.iter().any(|line| line.starts_with(".param mc_")));
    assert!(lines.contains(&".param width=2"));
    let cells = "pdk/libs.ref/sky130_fd_sc_hd/spice/sky130_fd_sc_hd.spice";
    assert!(lines.contains(&&format!(".include \"{cells}\"")[..]));

    // If the netlist brings its own models, it means the full library. There is no reduced one.
    let adapted = adapt_export(export, |_| false, false);
    let library = ".lib \"pdk-models/sky130.lib.spice\" tt";
    assert!(adapted.contains(&format!("{library}\n.param mc_mm_switch=0\n")));
    // Nobody knows what other variables mean.
    let other = ".include $::MY_MODELS/a.spice\n";
    assert_eq!(adapt_export(other, is_model, false), other);
}

#[test]
fn tells_others_the_models_of_a_corner() {
    let models = config::device_models("gf180mcuD", " ss_125c_2v97 ", "pdk").unwrap();
    assert_eq!(models.files, ["design.ngspice", "sm141064.ngspice"]);
    assert_eq!((models.temperature_c, models.supply_v), (125.0, Some(2.97)));
    let mos = ".lib \"pdk/libs.tech/ngspice/sm141064.ngspice\" ss";
    assert!(models.cards.iter().any(|card| card == mos), "{models:?}");
    // The supply is somebody else's if the corner has none.
    let models = config::device_models("sky130A", "tt_25c", "pdk").unwrap();
    assert_eq!((models.cards.len(), models.supply_v), (1, None));
    // Unknown PDKs have none.
    let models = config::device_models("asap7", "tt_25c", "pdk").unwrap();
    assert!(models.cards.is_empty() && models.files.is_empty());
    assert!(config::device_models("sky130A", "warm", "pdk").is_err());
}

fn evaluate(
    log: &str,
    ac_raw: Option<&str>,
    limits: &[(&str, bool, f64)],
) -> openhighway_core::AnalogCornerMetrics {
    let limits: Vec<Limit> = limits
        .iter()
        .map(|&(name, is_minimum, value)| Limit {
            name: name.into(),
            is_minimum,
            value,
        })
        .collect();
    let corner = Corner::parse("ss_125c", 1.8, 10.0).unwrap();
    let outputs = Outputs {
        ac_raw,
        devices: None,
    };
    corner_metrics(&corner, &parse_log(log), &outputs, "out", &limits)
}

#[test]
fn parses_the_log_of_a_real_simulation() {
    let deck = ".param VDD=9\n.param VDD=1.2\n";
    let files = [
        ("work/sim_tt_25c/ngspice.log", LOG),
        ("work/sim_tt_25c/deck.spice", deck),
    ];
    let files = files.map(|(k, v)| (k.to_string(), v.to_string()));
    let metrics = SpiceBackend::new().parse_metrics(&files.into()).unwrap();
    let [corner] = &metrics.analog_corners[..] else {
        panic!("{metrics:?}");
    };
    assert_eq!(corner.corner_name, "tt_25c");
    assert_eq!((corner.voltage_v, corner.temperature_c), (1.2, 25.0));
    assert_eq!(corner.dc_gain_db, Some(24.3931));
    assert_eq!(corner.ugbw_hz, Some(2.27942e7));
    assert_eq!(corner.phase_margin_deg, Some(90.34676));
    assert_eq!(corner.power_mw, Some(0.03913723));
    // Neither internal values nor messages like `TEMP = 25` are measurements.
    assert!(corner.custom_specs.is_empty(), "{corner:?}");
    assert!(corner.passed);
    assert_eq!(metrics.extra[SUMMARY_KEY]["passed"], true);
}

#[test]
fn units_and_names_of_measurements_are_normalized() {
    let m = evaluate("power = 2.0e-3\nPM = 61\nslew = 2.5 at= 1e-6\n", None, &[]);
    assert_eq!((m.power_mw, m.phase_margin_deg), (Some(2.0), Some(61.0)));
    assert_eq!(m.custom_specs, BTreeMap::from([("slew".into(), 2.5)]));
}

#[test]
fn corners_pass_if_every_limit_is_met() {
    let log = "dc_gain_db = 60\npower = 2.0e-3\nslew = 2.5\n";
    let passed = |limits: &[(&str, bool, f64)]| evaluate(log, None, limits).passed;
    assert!(passed(&[]));
    assert!(passed(&[("dc_gain_db", true, 60.0), ("slew", false, 3.0)]));
    assert!(!passed(&[("dc_gain_db", true, 60.1)]));
    // In the unit that belongs to the name.
    assert!(passed(&[
        ("power_mw", false, 2.1),
        ("power", false, 2.1e-3)
    ]));
    assert!(!passed(&[("not_measured", true, 0.0)]));

    let failed = "meas ac ugbw_hz when vdb(out)=0 fall=1 failed!\n";
    let log = format!("{log}{failed}");
    assert!(!evaluate(&log, None, &[]).passed);
    assert_eq!(parse_log(&log).failed, ["ugbw_hz"]);
    // Measured by a later command after all.
    assert!(
        parse_log(&format!("{failed}ugbw_hz = 1e6\n"))
            .failed
            .is_empty()
    );
}

/// Waveform of an amplifier with a single pole, a gain of 1000, and an AC source of 1 V.
fn single_pole(sign: f64, pole_hz: f64) -> String {
    let mut raw = String::from(
        "Title: x\nPlotname: Operating Point\nVariables:\n\t0\tv(out)\tvoltage\nValues:\n 0\t9\n\
         Plotname: AC Analysis\nFlags: complex\nVariables:\n\t0\tfrequency\tfrequency grid=3\n\
         \t1\tv(in)\tvoltage\n\t2\tv(out)\tvoltage\nValues:\n",
    );
    for i in 0..=140 {
        let f = 10f64.powf(f64::from(i) / 20.0);
        let x = f / pole_hz;
        let gain = sign * 1e3 / (1.0 + x * x);
        raw += &format!(" {i}\t{f:e},0.0\n\t1.0,0.0\n\t{gain:e},{:e}\n\n", -gain * x);
    }
    raw
}

#[test]
fn missing_ac_metrics_are_taken_from_the_waveform() {
    for sign in [1.0, -1.0] {
        let raw = single_pole(sign, 1e3);
        let m = evaluate("", Some(&raw), &[]);
        assert!((m.dc_gain_db.unwrap() - 60.0).abs() < 1e-3);
        assert!((m.ugbw_hz.unwrap() / 1e6 - 1.0).abs() < 1e-3);
        assert!((m.phase_margin_deg.unwrap() - 90.057).abs() < 0.01);
        // The pole is below the first point of the sweep.
        let m = evaluate("", Some(&single_pole(sign, 0.5)), &[]);
        assert!((m.phase_margin_deg.unwrap() - 90.057).abs() < 0.01);
    }
    // Measurements win, and failed ones are not made up for.
    let log = "gain_db = 50\nmeas ac pm find vp(out) when vdb(out)=0 failed!\n";
    let m = evaluate(log, Some(&single_pole(1.0, 1e3)), &[]);
    assert_eq!((m.dc_gain_db, m.phase_margin_deg), (Some(50.0), None));
}

#[test]
fn missing_outputs_are_noticed() {
    let raw = single_pole(1.0, 1e3);
    assert_eq!(missing_output(&raw, "out"), None);
    let text = missing_output(&raw, "vout").unwrap();
    assert!(text.contains("no node 'vout'") && text.ends_with(": in, out"));
    let raw = raw.replace("AC Analysis", "Transient Analysis");
    assert_eq!(missing_output(&raw, "vout"), None);
}

#[test]
fn noise_and_bias_become_metrics() {
    // The noise at the output counts, in µV.
    let m = evaluate("inoise_total = 3e-6\nonoise_total = 1.5e-4\n", None, &[]);
    assert!((m.integrated_noise_uvrms.unwrap() - 150.0).abs() < 1e-9);
    assert_eq!(m.custom_specs.len(), 2);
    let m = evaluate(
        "noise_uvrms = 12\nonoise_total = 1.5e-4\ngm_db = 9\n",
        None,
        &[],
    );
    assert_eq!(m.integrated_noise_uvrms, Some(12.0));
    assert_eq!(m.gain_margin_db, Some(9.0));

    let devices = DeviceTable {
        total_power_mw: Some(0.25),
        ..DeviceTable::default()
    };
    let corner = Corner::parse("tt_25c", 1.8, 10.0).unwrap();
    let outputs = Outputs {
        ac_raw: None,
        devices: Some(&devices),
    };
    let metrics = |log| corner_metrics(&corner, &parse_log(log), &outputs, "out", &[]);
    assert_eq!(metrics("tb_setup = 1\n").power_mw, Some(0.25));
    assert_eq!(metrics("tb_setup = 1\npower_mw = 1\n").power_mw, Some(1.0));
    // Netlists that run on their own did not have this value before.
    let own = metrics("dc_gain_db = 1\n");
    assert_eq!((own.power_mw, own.non_sat_mosfets), (None, Some(0)));
}

/// Full runs through `RunManager` and `LocalRuntime` against a stand-in for ngspice.
#[cfg(unix)]
mod flow {
    use super::*;
    use openhighway_core::{
        AcSweepType, AnalogAnalysisSpec, AnalogSetupConfig, AnalogSimView, AppEvent, DesignDomain,
        DiagnosticSeverity, LogLine, PreflightIssue, PreflightRequest, RunRecord,
    };
    use openhighway_executor::{EventStream, RunManager};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    pub(super) struct Workspace(PathBuf);

    impl Workspace {
        pub(super) fn new(name: &str, netlist: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("openhighway-spice-{}-{name}", std::process::id()));
            std::fs::create_dir_all(dir.join("spice")).unwrap();
            std::fs::write(dir.join("spice/opamp_top.spice"), netlist).unwrap();
            // Enough to be recognized as an installed PDK.
            std::fs::create_dir_all(dir.join("pdks/sky130A/libs.tech")).unwrap();
            Self(dir)
        }

        pub(super) fn root(&self) -> &Path {
            &self.0
        }

        /// The run directory of the project.
        pub(super) fn path(&self) -> PathBuf {
            self.0.join(".openhighway-work/amp-1")
        }

        pub(super) fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.path().join(path)).unwrap()
        }

        /// Writes a file to the run directory of the project.
        pub(super) fn write(&self, path: &str, text: &str) {
            let path = self.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        pub(super) fn manager(&self) -> RunManager {
            RunManager::new(self.0.clone(), [Arc::new(SpiceBackend::new()) as _])
        }

        pub(super) fn project(&self, settings: &[(&str, serde_json::Value)]) -> ProjectManifest {
            let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures");
            let mut project = with(settings);
            project
                .config
                .insert("pdk_root".into(), json!(self.0.join("pdks")));
            project.target = ExecutionTargetConfig::Local {
                tool_root: Some(tools.display().to_string()),
            };
            project
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(super) struct Finished {
        pub(super) record: RunRecord,
        statuses: BTreeMap<String, NodeStatus>,
        logs: Vec<LogLine>,
        /// Number of corners in each update of the metrics.
        updates: Vec<usize>,
        artifacts: Vec<String>,
    }

    /// `synth netlist counter.nl.v`, from the last description of a run.
    fn artifacts(graph: &FlowGraph) -> Vec<String> {
        let nodes = graph.nodes.iter();
        let artifacts = nodes.flat_map(|node| {
            let own = node.produced_artifacts.iter();
            own.map(|artifact| {
                let kind = json!(artifact.kind);
                let (_, name) = artifact.relative_path.rsplit_once('/').unwrap();
                format!("{} {} {name}", node.id, kind.as_str().unwrap())
            })
        });
        artifacts.collect()
    }

    impl Finished {
        pub(super) fn has_log(&self, text: &str) -> bool {
            self.logs.iter().any(|l| l.text.contains(text))
        }
    }

    pub(super) async fn next(events: &mut EventStream) -> AppEvent {
        let event = tokio::time::timeout(Duration::from_secs(30), events.next()).await;
        event.expect("run timed out").unwrap()
    }

    async fn finish(events: &mut EventStream) -> Finished {
        let (mut statuses, mut logs, mut updates) = (BTreeMap::new(), vec![], vec![]);
        let mut left = vec![];
        loop {
            match next(events).await {
                AppEvent::RunStarted { graph, .. } => left = artifacts(&graph),
                AppEvent::NodeStatusChanged {
                    node_id, status, ..
                } => {
                    statuses.insert(node_id, status);
                }
                AppEvent::LogBatch { lines, .. } => logs.extend(lines),
                AppEvent::RunMetricsUpdated { metrics, .. } => {
                    updates.push(metrics.analog_corners.len());
                }
                AppEvent::RunFinished { record } => {
                    return Finished {
                        record,
                        statuses,
                        logs,
                        updates,
                        artifacts: left,
                    };
                }
                _ => {}
            }
        }
    }

    pub(super) async fn run(ws: &Workspace, project: ProjectManifest) -> Finished {
        let manager = ws.manager();
        let mut events = manager.subscribe();
        manager.start_run(project, None).unwrap();
        finish(&mut events).await
    }

    #[tokio::test]
    async fn corners_of_an_earlier_run_are_gone() {
        let ws = Workspace::new("corners", &format!("{AMPLIFIER}* together\n"));
        let first = run(&ws, ws.project(&[])).await;
        assert!(first.record.succeeded, "{:#?}", first.logs);
        ws.write("mc/sim_tt_25c/deck.spice", "");
        let inode = |path: &str| {
            let metadata = ws.path().join(path).metadata().unwrap();
            std::os::unix::fs::MetadataExt::ino(&metadata)
        };
        let old = std::fs::File::open(ws.path().join("testbench.spice")).unwrap();
        let before = inode("testbench.spice");

        // The second one stops before it has a summary.
        ws.write("../../spice/opamp_top.spice", "* no circuit\n");
        let settings = [("corners", json!("ss_125c, sf_27c"))];
        let second = run(&ws, ws.project(&settings)).await;
        assert!(!second.record.succeeded);
        let entries = std::fs::read_dir(ws.path()).unwrap();
        let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.filter(|n| n.starts_with(['s', 'm'])).collect();
        names.sort();
        assert_eq!(names, ["mc", "sim_sf_27c", "sim_ss_125c"]);
        assert!(!ws.path().join("sim_ss_125c/ngspice.log").exists());

        // Nobody who still reads the old testbench gets a mixture of both.
        ws.write(
            "../../spice/opamp_top.spice",
            &format!("{AMPLIFIER}* another one\n"),
        );
        let third = run(&ws, ws.project(&[])).await;
        assert!(third.record.succeeded, "{:#?}", third.logs);
        assert_ne!(inode("testbench.spice"), before);
        drop(old);
    }

    #[tokio::test]
    async fn corners_run_side_by_side_and_stream_metrics() {
        let ws = Workspace::new("sweep", &format!("{AMPLIFIER}* together\n"));
        let done = run(&ws, ws.project(&[("specs", json!("dc_gain_db >= 55"))])).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.updates, [1, 2, 3, 3]);
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        let warned = NodeStatus::SucceededWithWarnings;
        assert_eq!(done.statuses["sim_ss_125c"], warned);
        assert_eq!(done.statuses["summarize"], warned);

        // In the configured order, whichever finished first.
        let corners = done.record.metrics.analog_corners.iter().map(|c| {
            assert_eq!(c.custom_specs["supply"], c.voltage_v);
            (c.corner_name.as_str(), c.dc_gain_db, c.passed)
        });
        assert_eq!(
            corners.collect::<Vec<_>>(),
            [
                ("tt_25c", Some(60.0), true),
                ("ss_125c", Some(52.5), false),
                ("ff_m40c", Some(60.0), true)
            ]
        );
        let reason = "dc_gain_db: 52.5 < 55";
        assert_eq!(done.record.metrics.analog_corners[1].failed_specs, [reason]);
        assert!(done.has_log(&format!(
            "Corner ss_125c misses its specifications: {reason}"
        )));
        assert_eq!(done.record.sim_view, Some(AnalogSimView::Schematic));
        let summary = &done.record.metrics.extra[SUMMARY_KEY];
        assert_eq!(summary["failed_corners"], json!(["ss_125c"]));
        assert_eq!(summary["ranges"]["dc_gain_db"]["min_corner"], "ss_125c");
        assert!(ws.0.join(".openhighway-work/amp-1/summary.json").is_file());
        let left = [
            "netlist spice_netlist testbench.spice",
            "sim_tt_25c spice_netlist deck.spice",
            "sim_tt_25c log ngspice.log",
            "sim_ss_125c spice_netlist deck.spice",
            "sim_ss_125c log ngspice.log",
            "sim_ff_m40c spice_netlist deck.spice",
            "sim_ff_m40c log ngspice.log",
            "summarize metrics_json summary.json",
        ];
        assert_eq!(done.artifacts, left);
    }

    /// A testbench with a supply of its own.
    pub(super) const FIXED_SUPPLY: &str = "Vsup vdd 0 1.8\nRload vdd 0 1k\n.op\n";

    #[tokio::test]
    async fn corners_warn_about_a_supply_that_stays_the_same() {
        let warning = "The corners have different supplies (1.62 V, 1.8 V, 1.98 V), but the netlist does not use the parameter VDD, so that the circuit has the same supply of 1.8 V in all of them.";
        let ws = Workspace::new("supply", FIXED_SUPPLY);
        let done = run(&ws, ws.project(&[])).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let low = "Fixed 1.8V supply ignored corner VDD (1.62V)";
        let high = "Fixed 1.8V supply ignored corner VDD (1.98V)";
        for (node, text) in [
            ("netlist", warning),
            ("sim_ss_125c", low),
            ("sim_ff_m40c", high),
            ("summarize", "3 of 3 corners passed, 2 with another supply"),
        ] {
            let warned = NodeStatus::SucceededWithWarnings;
            assert_eq!(done.statuses[node], warned, "{node}");
            let logs = done.logs.iter();
            let mut logs = logs.filter(|l| l.node_id.as_deref() == Some(node));
            assert!(logs.any(|l| l.text.starts_with(text)), "{node}");
        }
        // This corner has the supply that it should have.
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        let corners = done.record.metrics.analog_corners.iter();
        let warnings: Vec<_> = corners.map(|c| (c.passed, c.warnings.concat())).collect();
        let expected = ["", low, high].map(|text| (true, text.to_string()));
        assert_eq!(warnings, expected);
        let extra = &done.record.metrics.extra[SUPPLY_WARNING_KEY];
        assert!(extra.as_str().unwrap().starts_with(warning));

        // The same supply in all corners is what the project asks for.
        let project = ws.project(&[("supply_tolerance_pct", json!(0))]);
        let done = run(&ws, project).await;
        assert_eq!(done.statuses["sim_ss_125c"], NodeStatus::Succeeded);
        assert!(!done.record.metrics.extra.contains_key(SUPPLY_WARNING_KEY));

        // The file with the supply is not among the sources.
        let varied = FIXED_SUPPLY.replace("1.8", "{VDD}");
        std::fs::write(ws.0.join("spice/supply.inc"), varied).unwrap();
        std::fs::write(
            ws.0.join("spice/opamp_top.spice"),
            "Vref ref 0 1.2\n.include supply.inc\n.op\n",
        )
        .unwrap();
        let done = run(&ws, ws.project(&[])).await;
        assert!(!done.has_log("supplies"), "{:#?}", done.logs);
        let mut corners = done.record.metrics.analog_corners.iter();
        assert!(corners.all(|corner| corner.warnings.is_empty()));
    }

    #[tokio::test]
    async fn waveforms_are_enough_of_a_result() {
        let ws = Workspace::new(
            "waveforms",
            &format!("{AMPLIFIER}* waveforms with 12 points\n"),
        );
        let done = run(&ws, ws.project(&[])).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        assert!(done.has_log("the waveforms are the only result"));
        let corners = &done.record.metrics.analog_corners;
        assert_eq!(corners.len(), 3);
        assert!(
            corners
                .iter()
                .all(|c| c.passed && c.custom_specs.is_empty())
        );

        // A specification that nothing measures is not met.
        let done = run(&ws, ws.project(&[("specs", json!("dc_gain_db >= 55"))])).await;
        assert!(done.record.succeeded);
        assert!(!done.record.metrics.analog_corners[0].passed);
        let warned = NodeStatus::SucceededWithWarnings;
        assert_eq!(done.statuses["sim_tt_25c"], warned);
    }

    #[tokio::test]
    async fn complete_testbenches_need_no_top_cell() {
        // Not a single subcircuit, and waveforms as ngspice writes them unless it is told otherwise.
        let netlist = "* RC low-pass, with binary waveforms\nV1 in 0 DC 0 AC 1\nR1 in out 1k\n\
                       C1 out 0 1n\n.control\nac dec 10 1 1G\nmeas ac dc_gain_db find vdb(out) at=1\n\
                       write ac.raw\n.endc\n.end\n";
        let ws = Workspace::new("no-top", netlist);
        for domain in [
            DesignDomain::Analog,
            DesignDomain::MixedSignal,
            DesignDomain::Digital,
        ] {
            let mut project = ws.project(&[("specs", json!("dc_gain_db >= 50"))]);
            project.domain = domain;
            project.top_module.clear();
            let workspace = openhighway_workspace::Workspace::open(ws.root()).unwrap();
            let request = PreflightRequest {
                project: project.clone(),
            };
            let checked = ws.manager().preflight(workspace, request).await.unwrap();
            let is_about_top = |issue: &PreflightIssue| issue.detail.contains("top");
            assert!(!checked.issues.iter().any(is_about_top), "{checked:?}");
            let is_error = |issue: &&PreflightIssue| issue.severity == DiagnosticSeverity::Error;
            // The stand-in has no version.
            let errors = checked.issues.iter().filter(is_error);
            assert!(
                errors.clone().all(|e| e.title.contains("ngspice")),
                "{checked:?}"
            );

            let done = run(&ws, project).await;
            assert!(done.record.succeeded, "{:#?}", done.logs);
            let corners = &done.record.metrics.analog_corners;
            assert_eq!(corners.len(), 3);
            assert!(corners.iter().all(|c| c.passed && c.dc_gain_db.is_some()));
        }
    }

    /// Issues with the netlists before a run, by code.
    async fn mistakes(ws: &Workspace, project: &ProjectManifest) -> Vec<PreflightIssue> {
        let workspace = openhighway_workspace::Workspace::open(ws.root()).unwrap();
        let request = PreflightRequest {
            project: project.clone(),
        };
        let mut checked = ws.manager().preflight(workspace, request).await.unwrap();
        let known = ["missing_include", "no_analysis", "invalid_config"];
        checked.issues.retain(|i| known.contains(&i.code.as_str()));
        checked.issues
    }

    #[tokio::test]
    async fn circuits_need_an_analysis() {
        const CIRCUIT: &str = "* RC\nV1 in 0 DC 0 AC 1\nR1 in out 1k\nC1 out 0 1n\n";
        let ws = Workspace::new("no-analysis", CIRCUIT);
        let mut project = ws.project(&[]);
        let found = mistakes(&ws, &project).await;
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].code, "no_analysis");
        assert_eq!(found[0].severity, DiagnosticSeverity::Error);
        assert!(found[0].detail.starts_with(NO_ANALYSIS));
        let done = run(&ws, project.clone()).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.statuses["netlist"], NodeStatus::Failed);
        assert!(done.has_log(NO_ANALYSIS), "{:#?}", done.logs);
        let request = openhighway_core::AnalyzeDiagnosticsRequest {
            project: project.clone(),
            logs: done.logs,
            metrics: None,
            failed_node_id: Some("netlist".into()),
        };
        let explained = openhighway_diagnostics::analyze(&request).diagnostics;
        assert_eq!(explained.len(), 1, "{explained:?}");
        assert_eq!(explained[0].rule_id, "spice.no_analysis");

        // Any analysis will do: in the setup, ...
        let setup = json!({ "analyses": [{ "kind": "op" }] });
        project.analog_setup = Some(serde_json::from_value(setup).unwrap());
        assert!(mistakes(&ws, &project).await.is_empty());
        // ... or in a file that the netlist includes.
        project.analog_setup = None;
        let path = ws.0.join("spice/opamp_top.spice");
        std::fs::write(path, format!("{CIRCUIT}.include analyses.inc\n")).unwrap();
        std::fs::write(ws.0.join("spice/analyses.inc"), ".op\n").unwrap();
        assert!(mistakes(&ws, &project).await.is_empty());
        let done = run(&ws, project).await;
        assert_eq!(done.statuses["netlist"], NodeStatus::Succeeded);
        assert!(ws.read("testbench.spice").contains("\nop\n"));
    }

    #[tokio::test]
    async fn schematics_need_an_analysis() {
        let ws = Workspace::new("no-analysis-drawn", "");
        let mut project = ws.project(&[]);
        project.source_files = vec!["spice/tb.sch".into()];
        let sources = "C {devices/vsource.sym} 0 0 0 0 {name=V1 value=1}\n";
        let write = |text: &str| std::fs::write(ws.0.join("spice/tb.sch"), text).unwrap();
        write(sources);
        let found = mistakes(&ws, &project).await;
        assert_eq!(found.len(), 1, "{found:?}");
        // Symbols may have one.
        assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
        let code = "C {devices/code_shown.sym} 0 0 0 0 {name=S1 value=\".tran 1n 1u\"}\n";
        write(&format!("{sources}{code}"));
        assert!(mistakes(&ws, &project).await.is_empty());
        // A cell without sources.
        write("C {devices/res.sym} 0 0 0 0 {name=R1 value=1k}\n");
        assert!(mistakes(&ws, &project).await.is_empty());
    }

    #[tokio::test]
    async fn missing_includes_are_found_before_a_run() {
        let ws = Workspace::new(
            "includes",
            "* Testbench\nV1 a 0 1\n.include \"bias.spice\"\n.INC 'models/r.spice'\n\
             .lib my.lib tt\n.lib cornerMOSlv.lib mos_tt\n\
             .include $PDK_ROOT/a.spice\n.include /foss/pdks/b.spice\n\
             .lib ../pdk/libs.tech/ngspice/c.lib tt\n.op\n",
        );
        let mut project = ws.project(&[]);
        let found = mistakes(&ws, &project).await;
        let details: Vec<&str> = found.iter().map(|issue| issue.detail.as_str()).collect();
        assert_eq!(found.len(), 3, "{details:#?}");
        assert!(found.iter().all(|issue| issue.code == "missing_include"));
        assert!(
            found
                .iter()
                .all(|i| i.severity == DiagnosticSeverity::Error)
        );
        assert_eq!(found[0].title, "Included file 'bias.spice' is missing");
        assert_eq!(
            details[0],
            "'spice/opamp_top.spice' loads 'bias.spice' in line 3, but the workspace has no file 'spice/bias.spice'. Add the file, or correct its path in the netlist."
        );
        assert!(details[1].contains("no file 'spice/models/r.spice'"));
        assert!(details[2].contains("no file 'spice/my.lib'"));

        // Files that are there may load others.
        std::fs::create_dir_all(ws.0.join("spice/models")).unwrap();
        for (file, text) in [
            ("bias.spice", "* bias\n.include deep.spice\n"),
            ("models/r.spice", ""),
            ("my.lib", ".lib tt\n.endl tt\n"),
        ] {
            std::fs::write(ws.0.join("spice").join(file), text).unwrap();
        }
        project.source_files.push("other/deep.spice".into());
        let found = mistakes(&ws, &project).await;
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].detail.starts_with("'spice/bias.spice' loads"));
        assert!(
            found[0]
                .detail
                .contains("The project has 'other/deep.spice'")
        );
    }

    #[tokio::test]
    async fn rtl_of_mixed_signal_projects_is_left_alone() {
        let ws = Workspace::new("mixed", AMPLIFIER);
        let mut project = ws.project(&[]);
        let digital = ["rtl/ctl.v", "rtl/ctl.sv", "rtl/ctl.vh"].map(String::from);
        project.source_files.extend(digital);
        let done = run(&ws, project).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert!(!ws.read("testbench.spice").contains("rtl/"));
    }

    #[tokio::test]
    async fn the_faster_models_of_sky130_are_preferred() {
        let ws = Workspace::new("combined", AMPLIFIER);
        let pdk = ws.root().join("pdks/sky130A/libs.tech");
        let models = || std::fs::read_link(ws.path().join("pdk-models")).unwrap();
        run(&ws, ws.project(&[])).await;
        assert!(models().ends_with("sky130A/libs.tech/ngspice"));
        std::fs::create_dir_all(pdk.join("combined")).unwrap();
        std::fs::write(pdk.join("combined/sky130.lib.spice"), "").unwrap();
        let done = run(&ws, ws.project(&[])).await;
        assert!(models().ends_with("sky130A/libs.tech/combined"));
        assert!(done.has_log("with the models of libs.tech/combined"));
    }

    #[tokio::test]
    async fn results_before_a_failure_are_kept() {
        let ws = Workspace::new(
            "partial",
            &format!("{AMPLIFIER}* devices\n* diverge ss_125c\n"),
        );
        let done = run(&ws, ws.project(&[])).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.statuses["sim_ss_125c"], NodeStatus::Failed);
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        assert_eq!(done.statuses["summarize"], NodeStatus::Skipped);
        assert!(done.has_log(
            "the simulation failed: run simulation(s) aborted (TRAN:  Timestep too small;"
        ));
        assert!(done.has_log("The results of the analyses before that are kept."));
        let corners = &done.record.metrics.analog_corners;
        assert_eq!(corners.len(), 3);
        let failed = corners.iter().find(|c| c.corner_name == "ss_125c").unwrap();
        assert_eq!(
            (failed.dc_gain_db, failed.non_sat_mosfets, failed.passed),
            (Some(52.5), Some(1), false)
        );
        let reason = &failed.failed_specs[0];
        assert!(reason.contains("Timestep too small"), "{reason}");
    }

    #[tokio::test]
    async fn an_output_that_does_not_exist_is_a_warning() {
        let ws = Workspace::new("output", &format!("{AMPLIFIER}* ac analysis\n"));
        // The testbench measures the gain, so nobody needs the usual output.
        let done = run(&ws, ws.project(&[])).await;
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        for (node, status) in [
            ("OUT", NodeStatus::SucceededWithWarnings),
            ("vout", NodeStatus::Succeeded),
        ] {
            let mut project = ws.project(&[]);
            project.analog_setup = Some(AnalogSetupConfig {
                analyses: vec![AnalogAnalysisSpec::Ac {
                    sweep_type: AcSweepType::Dec,
                    points: 10,
                    start_hz: 1.0,
                    stop_hz: 1e9,
                    output_node: Some(node.into()),
                }],
                ..AnalogSetupConfig::default()
            });
            let done = run(&ws, project).await;
            assert!(done.record.succeeded, "{:#?}", done.logs);
            assert_eq!(done.statuses["sim_tt_25c"], status, "{node}");
            assert_eq!(
                done.has_log("The AC analysis has no node 'out'"),
                node == "OUT"
            );
        }
    }

    #[tokio::test]
    async fn aborted_simulations_fail_despite_their_exit_code() {
        let ws = Workspace::new("abort", &format!("{AMPLIFIER}* abort ff_m40c\n"));
        let done = run(&ws, ws.project(&[])).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.statuses["sim_ff_m40c"], NodeStatus::Failed);
        assert_eq!(done.statuses["sim_tt_25c"], NodeStatus::Succeeded);
        assert_eq!(done.statuses["summarize"], NodeStatus::Skipped);
        assert!(done.has_log("the simulation failed: run simulation(s) aborted"));
        // The other corners are still of use.
        assert_eq!(done.record.metrics.analog_corners.len(), 2);
    }

    #[tokio::test]
    async fn cancelling_stops_all_corners() {
        let ws = Workspace::new("cancel", &format!("{AMPLIFIER}* hang\n"));
        let manager = ws.manager();
        let mut events = manager.subscribe();
        // The third corner is still waiting for a free place.
        let project = ws.project(&[("max_parallel", json!("2"))]);
        let run_id = manager.start_run(project, None).unwrap();
        let mut waiting = 0;
        while waiting < 2 {
            if let AppEvent::LogBatch { lines, .. } = next(&mut events).await {
                waiting += lines.iter().filter(|l| l.text == "waiting").count();
            }
        }
        assert!(manager.cancel_run(&run_id));
        let done = finish(&mut events).await;
        assert!(!done.record.succeeded);
        for id in ["sim_tt_25c", "sim_ss_125c", "sim_ff_m40c", "summarize"] {
            assert_eq!(done.statuses[id], NodeStatus::Cancelled, "{id}");
        }
    }

    #[tokio::test]
    async fn problems_are_explained() {
        let fixed = format!("{AMPLIFIER}.lib \"/pdk/sky130.lib.spice\" tt\n");
        let silent = format!("{AMPLIFIER}* silent\n");
        let empty = format!("{AMPLIFIER}* waveforms with 0 points\n");
        let cases = [
            ("fixed", &fixed[..], None, "models of a fixed corner"),
            ("silent", &silent, None, "measured nothing"),
            ("empty", &empty, None, "wrote no waveforms"),
            (
                "ngspice",
                AMPLIFIER,
                Some("ngspice_home"),
                "ngspice not found in '/does/not/exist'",
            ),
            (
                "pdk",
                AMPLIFIER,
                Some("pdk_root"),
                "PDK sky130A not found in '/does/not/exist'",
            ),
        ];
        for (name, netlist, wrong_path, message) in cases {
            let ws = Workspace::new(name, netlist);
            let mut project = ws.project(&[]);
            if let Some(key) = wrong_path {
                project.config.insert(key.into(), json!("/does/not/exist"));
            }
            let done = run(&ws, project).await;
            assert!(!done.record.succeeded, "{name}");
            assert!(done.has_log(message), "{name}: {:#?}", done.logs);
        }
    }

    #[tokio::test]
    #[ignore = "requires ngspice"]
    async fn real_ngspice_simulates_the_generated_testbench() {
        let ws = Workspace::new("real", AMPLIFIER);
        let mut project = ws.project(&[("load_pdk_models", json!(false))]);
        project.target = ExecutionTargetConfig::Local { tool_root: None };
        let done = run(&ws, project).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        for corner in &done.record.metrics.analog_corners {
            assert!((corner.dc_gain_db.unwrap() - 60.0).abs() < 0.01);
            assert!((corner.phase_margin_deg.unwrap() - 90.0).abs() < 1.0);
        }
        let waveforms = "sim_ss_125c spice_raw ac.raw".to_string();
        assert!(done.artifacts.contains(&waveforms), "{:?}", done.artifacts);
    }
}

#[test]
fn defaults_of_the_schema_are_known_to_the_fingerprints() {
    let schema = SpiceBackend::new().config_schema();
    for field in schema.sections.iter().flat_map(|section| &section.fields) {
        let known = openhighway_workspace::default_setting("spice", &field.key);
        assert_eq!(known, field.default_value, "{}", field.key);
    }
}
