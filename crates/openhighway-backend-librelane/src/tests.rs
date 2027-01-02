use super::*;
use chrono::Utc;
use openhighway_backend_common::{LAYOUT_DOCUMENT_KEY, OVERLAY_MARKERS_KEY};
use openhighway_core::{CoreError, ExecutionTargetConfig, NodeStatus, OverlayMarker};
use openhighway_executor::ExecutableBackend;
use serde_json::{Value, json};

/// The reports come from LibreLane 3 and the tools in it: a counter for sky130A, the same with
/// extra shapes on met1, and with an inverter missing in the layout.
const METRICS: &str = include_str!("fixtures/metrics.json");
const MAGIC_DRC: &str = include_str!("fixtures/drc.magic.rpt");
const KLAYOUT_DRC: &str = include_str!("fixtures/drc.klayout.lyrdb");
const LVS: &str = include_str!("fixtures/lvs.netgen.rpt");

pub(crate) fn sample_project() -> ProjectManifest {
    ProjectManifest {
        id: "proj-1".into(),
        name: "Counter Demo".into(),
        domain: DesignDomain::Digital,
        pdk: "sky130A".into(),
        backend_id: "librelane".into(),
        top_module: "counter".into(),
        source_files: vec!["src/counter.v".into()],
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Local { tool_root: None },
        // The UI sends form values as text.
        config: BTreeMap::from([
            ("CLOCK_PORT".into(), json!("clk")),
            ("CLOCK_PERIOD".into(), json!("10")),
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

fn generate(edit: impl FnOnce(&mut ProjectManifest)) -> Result<Value> {
    let mut project = sample_project();
    edit(&mut project);
    let bundle = LibreLaneBackend::new().generate_config(&project)?;
    Ok(serde_json::from_str(&bundle.files["config.json"])?)
}

fn parse(reports: &[(&str, &str)]) -> RunMetrics {
    let reports = reports.iter().map(|(k, v)| (k.to_string(), v.to_string()));
    LibreLaneBackend::new()
        .parse_metrics(&reports.collect())
        .unwrap()
}

fn markers(metrics: &RunMetrics) -> Vec<OverlayMarker> {
    serde_json::from_value(metrics.extra[OVERLAY_MARKERS_KEY].clone()).unwrap()
}

#[test]
fn config_has_the_design_and_only_changed_settings() {
    assert_eq!(
        generate(|_| {}).unwrap(),
        json!({
            "DESIGN_NAME": "counter",
            "VERILOG_FILES": ["src/counter.v"],
            "CLOCK_PORT": "clk",
            "CLOCK_PERIOD": 10.0,
        })
    );
    let config = generate(|p| {
        p.config.insert("FP_CORE_UTIL".into(), json!("35"));
        p.config.insert("PL_TARGET_DENSITY_PCT".into(), json!(" "));
    })
    .unwrap();
    assert_eq!(config["FP_CORE_UTIL"], 35.0);
    assert_eq!(config.get("PL_TARGET_DENSITY_PCT"), None);
}

#[test]
fn slang_reads_systemverilog() {
    let config = |sources: &[&str], choice: Value| {
        let edit = |p: &mut ProjectManifest| {
            p.source_files = sources.iter().map(|s| s.to_string()).collect();
            p.config.insert("USE_SLANG".into(), choice);
        };
        generate(edit).unwrap()
    };
    let (sv, v) = (&["rtl/a_pkg.sv", "rtl/top.v"][..], &["rtl/top.v"][..]);
    for (sources, choice, expected) in [
        (sv, json!(null), true),
        (sv, json!("auto"), true),
        (sv, json!("false"), false),
        (sv, json!(false), false),
        (v, json!("auto"), false),
        (v, json!("true"), true),
        (v, json!(true), true),
    ] {
        let config = config(sources, choice.clone());
        let expected = expected.then_some(&Value::Bool(true));
        assert_eq!(config.get("USE_SLANG"), expected, "{sources:?} {choice}");
        assert_eq!(config.get("SLANG_ARGUMENTS"), None);
        assert_eq!(config.get("VERILOG_INCLUDE_DIRS"), None);
    }

    let sources = ["inc/defs.svh", "rtl/top.sv"];
    let config = config(&sources, json!("auto"));
    assert_eq!(config["VERILOG_FILES"], json!(sources));
    assert_eq!(config["VERILOG_INCLUDE_DIRS"], json!(["inc"]));
    assert_eq!(config["SLANG_ARGUMENTS"], json!(["--single-unit"]));
}

#[test]
fn explicit_areas_replace_the_utilization() {
    let config = |die: &str, core: &str| {
        generate(|p| {
            p.config.insert("FP_CORE_UTIL".into(), json!(35));
            p.config.insert("DIE_AREA".into(), json!(die));
            p.config.insert("CORE_AREA".into(), json!(core));
        })
    };
    let relative = config("", "").unwrap();
    assert_eq!(relative["FP_CORE_UTIL"], 35.0);
    assert_eq!(relative.get("FP_SIZING"), None);
    let absolute = config("0 0 800 600.5", "").unwrap();
    assert_eq!(absolute["FP_SIZING"], "absolute");
    assert_eq!(absolute["DIE_AREA"], json!([0.0, 0.0, 800.0, 600.5]));
    assert_eq!(absolute.get("CORE_AREA"), None);
    assert_eq!(absolute.get("FP_CORE_UTIL"), None);
    let both = config("0 0 800 600", "10 20 790 580").unwrap();
    assert_eq!(both["CORE_AREA"], json!([10.0, 20.0, 790.0, 580.0]));
    for (die, core) in [("", "10 10 90 90"), ("0 0 80 80", "10 10 90 90")] {
        let refused = config(die, core);
        assert!(matches!(refused, Err(CoreError::Config(_))), "{refused:?}");
    }
}

/// A memory in a generate block and pins, as the floorplan editor saves them.
fn floorplanned() -> ProjectManifest {
    let mut project = sample_project();
    let ram = json!({
        "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds", "lib_path": "ip/ram.lib",
    });
    project.macros = vec![serde_json::from_value(ram).unwrap()];
    let plan = json!({
        "die_area_um": [0, 0, 400, 300],
        "macro_placements": [
            { "instance_name": "g_bank[1].u_ram", "macro_name": "ram", "x_um": 20, "y_um": 30.5,
              "orientation": "FS", "halo_um": [5, 6, 10, 2] },
        ],
        "io_pin_groups": [
            { "edge": "south", "patterns": ["clk", "rst_n"] },
            { "edge": "west", "patterns": ["data_*"], "spacing_multiplier": 2.0 },
        ],
    });
    project.floorplan = Some(serde_json::from_value(plan).unwrap());
    project
}

#[test]
fn a_floorplan_places_macros_and_pins() {
    let backend = LibreLaneBackend::new();
    let project = floorplanned();
    let files = backend.generate_config(&project).unwrap().files;
    let config: Value = serde_json::from_str(&files["config.json"]).unwrap();
    assert_eq!(
        config["MACROS"],
        json!({ "ram": {
            "gds": ["ip/ram.gds"],
            "lef": ["ip/ram.lef"],
            "vh": ["dir::ram.bb.v"],
            "lib": { "*": ["ip/ram.lib"] },
            "instances": {
                "g_bank[1].u_ram": { "location": [20.0, 30.5], "orientation": "FS" },
            },
        }})
    );
    assert_eq!(config["DIE_AREA"], json!([0.0, 0.0, 400.0, 300.0]));
    assert_eq!(config["FP_SIZING"], "absolute");
    // The larger one of opposite sides.
    // Unknown to LibreLane, which would warn in every step.
    assert_eq!(config.get("PL_MACRO_HALO"), None);
    assert_eq!(config["FP_MACRO_HORIZONTAL_HALO"], 10.0);
    assert_eq!(config["FP_MACRO_VERTICAL_HALO"], 6.0);
    // Not over the rows of cells that begin there.
    assert_eq!(config["PDN_VERTICAL_HALO"], 6.0);
    assert_eq!(config.get("PDN_HORIZONTAL_HALO"), None);
    assert_eq!(config["FP_PIN_ORDER_CFG"], "dir::pin_order.cfg");
    let order = &files["pin_order.cfg"];
    let sections: Vec<&str> = order.split("\n\n").collect();
    // A name stands for all bits of the port.
    assert_eq!(sections[0], "#S\nclk(\\[\\d+\\])?\nrst_n(\\[\\d+\\])?");
    assert_eq!(sections[1], "#W\n@min_distance=1.36\ndata_.*");
    // LibreLane needs a place for the other ports as well.
    assert!(sections[2].starts_with("#N\n(?!"), "{order}");

    let mut project = floorplanned();
    project.macros[0].gds_path = String::new();
    assert!(backend.generate_config(&project).is_err());
}

/// The configuration, and the script for the power grid if there is one.
fn powered(edit: impl FnOnce(&mut ProjectManifest)) -> Result<(Value, Option<String>)> {
    let mut project = floorplanned();
    let power = json!({ "vdd_pin": "vccd1", "gnd_pin": "vssd1" });
    project.macros[0].power = Some(serde_json::from_value(power).unwrap());
    edit(&mut project);
    let mut files = LibreLaneBackend::new().generate_config(&project)?.files;
    let config = serde_json::from_str(&files["config.json"])?;
    Ok((config, files.remove("pdn_macros.tcl")))
}

#[test]
fn macros_are_connected_to_the_power_grid() {
    // Brackets have backslashes in the database of OpenROAD.
    let (config, script) = powered(|_| {}).unwrap();
    assert_eq!(
        config["PDN_MACRO_CONNECTIONS"],
        json!([r"g_bank\\?\[1\\?\][./]u_ram VPWR VGND vccd1 vssd1"])
    );
    // Straps that are too far apart for a small macro come closer before the grid is made.
    assert_eq!(config["PDN_CFG"], "dir::pdn_macros.tcl");
    let script = script.unwrap();
    let end = "\nopenhighway_closer_straps {ram}\nsource $::env(SCRIPTS_DIR)/openroad/common/pdn_cfg.tcl\n";
    assert!(script.ends_with(end), "{script}");
    assert!(!script.contains("openhighway_macro_grid"), "{script}");
    for own in ["PDN_HPITCH", "FP_PDN_HPITCH", "PDN_HOFFSET", "PDN_CFG"] {
        let settings = json!({ own: 50 });
        let (config, script) = powered(|p| {
            p.config.insert("extra_json".into(), settings);
        })
        .unwrap();
        assert_eq!((&config[own], script), (&json!(50), None), "{own}");
    }

    let connections = |edit: fn(&mut ProjectManifest)| {
        let config = powered(edit).unwrap().0;
        let connections = config["PDN_MACRO_CONNECTIONS"].as_array().cloned();
        let connections = connections.unwrap_or_default().into_iter();
        let connections = connections.map(|c| c.as_str().unwrap().to_string());
        connections.collect::<Vec<_>>()
    };
    let none = [""; 0];
    assert_eq!(connections(|p| p.macros[0].power = None), none);
    assert_eq!(
        connections(|p| p.macros[0].power.as_mut().unwrap().connect_pdn = false),
        none
    );
    assert_eq!(
        connections(|p| p.macros[0].power.as_mut().unwrap().gnd_pin.clear()),
        none
    );
    // Not in the floorplan.
    assert_eq!(
        connections(|p| p.floorplan = None),
        [".* VPWR VGND vccd1 vssd1"]
    );
    let two = connections(|p| {
        let placements = &mut p.floorplan.as_mut().unwrap().macro_placements;
        placements[0].instance_name = "u_a".into();
        let mut second = placements[0].clone();
        (second.instance_name, second.x_um) = ("u_b".into(), 200.0);
        placements.push(second);
    });
    let expected = ["u_a VPWR VGND vccd1 vssd1", "u_b VPWR VGND vccd1 vssd1"];
    assert_eq!(two, expected);
}

#[test]
fn supply_nets_depend_on_the_pdk_and_the_settings() {
    let nets = |edit: &dyn Fn(&mut ProjectManifest)| {
        let config = powered(edit).unwrap().0;
        let text = config["PDN_MACRO_CONNECTIONS"][0].as_str().unwrap();
        let words: Vec<&str> = text.split(' ').collect();
        words[1..3].join(" ")
    };
    for (pdk, expected) in [
        ("sky130A", "VPWR VGND"),
        ("sky130B", "VPWR VGND"),
        ("gf180mcuD", "VDD VSS"),
        ("ihp-sg13g2", "VPWR VGND"),
    ] {
        assert_eq!(nets(&|p| p.pdk = pdk.into()), expected, "{pdk}");
    }
    for (settings, expected) in [
        (
            json!({ "VDD_NETS": ["vccd1", "vccd2"], "GND_NETS": ["vssd1", "vssd2"] }),
            "vccd1 vssd1",
        ),
        (
            json!({ "VDD_NETS": "vccd1 vccd2", "GND_PIN": "vssd1" }),
            "vccd1 vssd1",
        ),
        (
            json!({ "VDD_PIN": "VDD", "VDD_NETS": ["core"] }),
            "core VGND",
        ),
        // They would become other words of the entry.
        (json!({ "VDD_NETS": [], "GND_NETS": ["a[0]"] }), "VPWR VGND"),
    ] {
        let edit = |p: &mut ProjectManifest| {
            p.config.insert("extra_json".into(), settings.clone());
        };
        assert_eq!(nets(&edit), expected, "{settings}");
    }
}

#[test]
fn pdks_with_low_macro_pins_get_a_grid_of_their_own() {
    let generate = |pdk: &str, extra: Value| {
        powered(|p| {
            p.pdk = pdk.into();
            let power = p.macros[0].power.as_mut().unwrap();
            (power.vdd_pin, power.gnd_pin) = ("VDD!".into(), "VSS!".into());
            p.config.insert("extra_json".into(), extra);
        })
        .unwrap()
    };
    for (pdk, helpers) in [("gf180mcuD", "{}"), ("ihp-sg13g2", "{Metal5 2.0 15.0}")] {
        let (config, script) = generate(pdk, json!({}));
        assert_eq!(config["PDN_CFG"], "dir::pdn_macros.tcl");
        let connections = config["PDN_MACRO_CONNECTIONS"].as_array().unwrap();
        assert_eq!(connections.len(), 2, "{connections:?}");
        assert!(
            connections[1]
                .as_str()
                .unwrap()
                .ends_with(" VDDARRAY! VSS!")
        );
        let script = script.unwrap();
        let default = "\nsource $::env(SCRIPTS_DIR)/openroad/common/pdn_cfg.tcl\n";
        let grid = format!(
            "\nopenhighway_macro_grid {{ram}} {{VDD! VDDARRAY!}} {{VSS!}} $straps {helpers} [list "
        );
        let positions = [default, &grid].map(|text| script.find(text));
        assert!(positions.is_sorted() && positions[0].is_some(), "{script}");
    }
    // The script of the user stays, and still needs the connections.
    for setting in ["PDN_CFG", "FP_PDN_CFG"] {
        let (config, script) = generate("gf180mcuD", json!({ setting: "scripts/pdn.tcl" }));
        assert_eq!(
            (&config[setting], script),
            (&json!("scripts/pdn.tcl"), None)
        );
        assert!(config["PDN_MACRO_CONNECTIONS"].is_array());
    }
    let own = json!({ "PDN_MACRO_CONNECTIONS": ["u_ram VDD VSS VDD VSS"] });
    let (config, script) = generate("gf180mcuD", own.clone());
    assert_eq!(
        config["PDN_MACRO_CONNECTIONS"],
        own["PDN_MACRO_CONNECTIONS"]
    );
    assert_eq!((config.get("PDN_CFG"), script), (None, None));
}

#[test]
fn rejects_unsafe_power_pins() {
    for pin in ["a b", "[exec id]", "$x", "a\nb", ".*", "expr::1", "dir::x"] {
        let error = powered(|p| p.macros[0].power.as_mut().unwrap().vdd_pin = pin.into());
        assert!(
            matches!(error, Err(CoreError::Config(_))),
            "{pin}: {error:?}"
        );
        let error = powered(|p| p.macros[0].power.as_mut().unwrap().gnd_pin = pin.into());
        assert!(
            matches!(error, Err(CoreError::Config(_))),
            "{pin}: {error:?}"
        );
    }
}

#[test]
fn moving_a_macro_keeps_the_synthesis() {
    let inputs = |edit: fn(&mut ProjectManifest)| {
        let mut project = floorplanned();
        edit(&mut project);
        let files = LibreLaneBackend::new()
            .generate_config(&project)
            .unwrap()
            .files;
        let config: Value = serde_json::from_str(&files["config.json"]).unwrap();
        crate::stages::inputs(&project, &config, &files, &Default::default(), vec![])
    };
    let before = inputs(|_| {});
    // The first stage that has to run again.
    let first = |edit| {
        let after = inputs(edit);
        before.iter().zip(&after).position(|(a, b)| a != b)
    };
    let stage = |id: &str| crate::stages::STAGES.iter().position(|s| s.id == id);
    assert_eq!(first(|_| {}), None);
    assert_eq!(
        first(|p| p.floorplan.as_mut().unwrap().macro_placements[0].x_um = 40.0),
        stage("floorplan")
    );
    assert_eq!(
        first(|p| p.floorplan.as_mut().unwrap().io_pin_groups[0]
            .patterns
            .reverse()),
        stage("place")
    );
    assert_eq!(
        first(|p| p.macros[0].lib_path = Some("ip/fast.lib".into())),
        stage("synth")
    );
    let connect: fn(&mut ProjectManifest) = |p| {
        let power = json!({ "vdd_pin": "VDD", "gnd_pin": "VSS" });
        p.macros[0].power = Some(serde_json::from_value(power).unwrap());
    };
    assert_eq!(first(connect), stage("floorplan"));
}

fn with_settings(settings: Value) -> Result<Value> {
    generate(|p| p.config.extend(settings.as_object().unwrap().clone()))
}

#[test]
fn constraints_are_a_file_with_an_extension() {
    let schema = LibreLaneBackend::new().config_schema();
    let mut fields = schema.sections.iter().flat_map(|section| &section.fields);
    let field = fields.find(|field| field.key == "PNR_SDC_FILE").unwrap();
    let wanted = json!({ "type": "file_path", "extensions": ["sdc"] });
    assert_eq!(json!(field.field_type), wanted);
}

#[test]
fn blocks_for_a_chip_leave_the_highest_straps_to_it() {
    let schema = LibreLaneBackend::new().config_schema();
    let section = schema.sections.iter().find(|s| s.id == "physical");
    let mut fields = section.unwrap().fields.iter();
    let field = fields.find(|field| field.key == "build_as_macro").unwrap();
    assert_eq!(field.label, "Build as Hard Macro");
    assert_eq!(field.default_value, Some(json!(false)));
    assert!(!field.advanced && matches!(field.field_type, ConfigFieldType::Boolean));

    let block = |pdk: &str, more: Value| {
        generate(|p| {
            p.pdk = pdk.into();
            p.config.insert("build_as_macro".into(), json!(true));
            p.config.extend(more.as_object().unwrap().clone());
        })
    };
    for (pdk, layer) in [
        ("sky130A", "met4"),
        ("gf180mcuD", "Metal4"),
        ("ihp-sg13g2", "TopMetal1"),
    ] {
        let config = block(pdk, json!({})).unwrap();
        assert_eq!(config["PDN_MULTILAYER"], false, "{pdk}");
        assert_eq!(config["RT_MAX_LAYER"], layer, "{pdk}");
        assert_eq!(config.get("build_as_macro"), None);
    }

    // The settings of the user win, also under their old names.
    let own = block("sky130A", json!({ "RT_MAX_LAYER": "met3" })).unwrap();
    assert_eq!(own["RT_MAX_LAYER"], "met3");
    let extra = json!({ "extra_json": { "RT_MAX_LAYER": "met5", "FP_PDN_MULTILAYER": true } });
    let own = block("sky130A", extra).unwrap();
    assert_eq!(own["RT_MAX_LAYER"], "met5");
    assert_eq!(own["FP_PDN_MULTILAYER"], true);
    assert_eq!(own.get("PDN_MULTILAYER"), None);

    let off = generate(|p| {
        p.config.insert("build_as_macro".into(), json!(false));
    });
    assert_eq!(off.unwrap(), generate(|_| {}).unwrap());
    let error = block("own_pdk", json!({})).unwrap_err().to_string();
    assert!(error.contains("power grid of 'own_pdk'"), "{error}");
}

#[test]
fn packaging_recommends_to_build_the_block_for_a_chip() {
    let mut project = floorplanned();
    let straps = |project: &ProjectManifest| power::top_straps(project).unwrap();
    assert_eq!(straps(&project).layer, "met5");
    assert!(
        straps(&project)
            .settings
            .contains("\"Build as Hard Macro\" enabled")
    );
    // Something else is the reason then.
    project.config.insert("build_as_macro".into(), json!(true));
    let settings = straps(&project).settings;
    assert!(settings.contains("without") && settings.contains("RT_MAX_LAYER"));
}

#[test]
fn additional_settings_are_easy_to_find() {
    let schema = LibreLaneBackend::new().config_schema();
    let mut fields = schema.sections.iter().flat_map(|section| &section.fields);
    let field = fields.find(|field| field.key == "extra_json").unwrap();
    assert!(!field.advanced);
    let text = &field.description;
    assert!(text.contains("JSON object") && text.contains("KEY = value"));
}

#[test]
fn advanced_settings_have_the_types_that_librelane_expects() {
    let config = with_settings(json!({
        "VERILOG_DEFINES": "SYNTHESIS DEPTH=16",
        "SYNTH_NO_FLAT": true,
        "SYNTH_STRATEGY": "DELAY 2",
        "PNR_SDC_FILE": "constraints/pnr.sdc",
        "FP_ASPECT_RATIO": "1.5",
        "GRT_ADJUSTMENT": 0.25,
        "RT_MIN_LAYER": "met1",
        "RT_MAX_LAYER": "met4",
        "GRT_REPAIR_ANTENNAS": "true",
        "RUN_MAGIC_DRC": "false",
        "RUN_KLAYOUT_DRC": "default",
        "RUN_LVS": "false",
    }));
    let config = config.unwrap();
    let expected = json!({
        "DESIGN_NAME": "counter",
        "VERILOG_FILES": ["src/counter.v"],
        "CLOCK_PORT": "clk",
        "CLOCK_PERIOD": 10.0,
        "VERILOG_DEFINES": ["SYNTHESIS", "DEPTH=16"],
        "SYNTH_NO_FLAT": true,
        "SYNTH_STRATEGY": "DELAY 2",
        "PNR_SDC_FILE": "constraints/pnr.sdc",
        "FP_ASPECT_RATIO": 1.5,
        "GRT_ADJUSTMENT": 0.25,
        "RT_MIN_LAYER": "met1",
        "RT_MAX_LAYER": "met4",
        "GRT_REPAIR_ANTENNAS": true,
        "RUN_MAGIC_DRC": false,
        "RUN_LVS": false,
    });
    assert_eq!(config, expected);
    assert_eq!(
        config::input_files(&config),
        ["src/counter.v", "constraints/pnr.sdc"]
    );

    let unset = json!({
        "VERILOG_DEFINES": "", "SYNTH_NO_FLAT": false, "SYNTH_STRATEGY": "", "PNR_SDC_FILE": " ",
        "FP_ASPECT_RATIO": "", "GRT_ADJUSTMENT": null, "RT_MIN_LAYER": "",
        "GRT_REPAIR_ANTENNAS": "default", "extra_json": {},
    });
    assert_eq!(with_settings(unset).unwrap(), generate(|_| {}).unwrap());

    let fixed = json!({"FP_ASPECT_RATIO": 2, "DIE_AREA": "0 0 90 90"});
    assert_eq!(with_settings(fixed).unwrap().get("FP_ASPECT_RATIO"), None);

    let slang = json!({"SYNTH_NO_FLAT": "true", "USE_SLANG": "true"});
    let arguments = &with_settings(slang).unwrap()["SLANG_ARGUMENTS"];
    assert_eq!(arguments, &json!(["--keep-hierarchy"]));

    // LibreLane 3 would prefer the old name.
    let mode = json!({"SYNTH_HIERARCHY_MODE": "keep"});
    let both = json!({"SYNTH_NO_FLAT": true, "USE_SLANG": "true", "extra_json": mode});
    let both = with_settings(both).unwrap();
    assert_eq!(both.get("SYNTH_NO_FLAT"), None);
    assert_eq!(both["SYNTH_HIERARCHY_MODE"], "keep");
    assert_eq!(both["SLANG_ARGUMENTS"], json!(["--keep-hierarchy"]));
}

#[test]
fn extra_settings_are_merged_into_the_configuration() {
    let config = with_settings(json!({"extra_json": {
        "CLOCK_PERIOD": "12.5",
        "PL_RESIZER_HOLD_SLACK_MARGIN": 0.2,
        "MACROS": {"sram": {"gds": ["dir::sram.gds"]}},
        "RUN_KLAYOUT_XOR": "false",
        "FP_PIN_ORDER_CFG": "pins.cfg",
        "VERILOG_FILES": ["src/counter.v", "src/extra.v"],
        "DESIGN_NAME": "counter",
    }}));
    let config = config.unwrap();
    // Fields of simple forms are text.
    assert_eq!(config["CLOCK_PERIOD"], json!(12.5));
    assert_eq!(config["RUN_KLAYOUT_XOR"], json!(false));
    assert_eq!(config["FP_PIN_ORDER_CFG"], json!("pins.cfg"));
    assert_eq!(config["PL_RESIZER_HOLD_SLACK_MARGIN"], json!(0.2));
    assert_eq!(config["MACROS"]["sram"]["gds"][0], "dir::sram.gds");
    assert_eq!(config["VERILOG_FILES"][1], "src/extra.v");
    // The whole map may be text as well.
    let text = r#"{"PRIMARY_GDSII_STREAMOUT_TOOL": "klayout"}"#;
    let config = with_settings(json!({ "extra_json": text })).unwrap();
    assert_eq!(config["PRIMARY_GDSII_STREAMOUT_TOOL"], "klayout");
}

#[test]
fn rejects_unsafe_advanced_settings() {
    for settings in [
        json!({"VERILOG_DEFINES": "A=$(id)"}),
        json!({"SYNTH_STRATEGY": "AREA 9"}),
        json!({"PNR_SDC_FILE": "../pnr.sdc"}),
        json!({"PNR_SDC_FILE": "pnr.tcl"}),
        json!({"FP_ASPECT_RATIO": 0.1}),
        json!({"GRT_ADJUSTMENT": 1}),
        json!({"RT_MAX_LAYER": "met4; exit"}),
        json!({"RUN_LVS": "maybe"}),
        json!({"extra_json": ["A"]}),
        json!({"extra_json": "{ A"}),
        json!({"extra_json": {"lower": 1}}),
        json!({"extra_json": {"DESIGN_NAME": "other"}}),
        json!({"extra_json": {"DESIGN_NAME": 5}}),
        json!({"extra_json": {"VERILOG_FILES": "src/counter.v"}}),
        json!({"extra_json": {"VERILOG_FILES": []}}),
        json!({"extra_json": {"VERILOG_FILES": [1]}}),
        json!({"extra_json": {"CLOCK_PERIOD": "fast"}}),
        json!({"extra_json": {"A": "x\ny"}}),
    ] {
        let result = with_settings(settings.clone());
        assert!(matches!(result, Err(CoreError::Config(_))), "{settings}");
    }
}

#[test]
fn rejects_invalid_or_unsafe_settings() {
    type Edit = fn(&mut ProjectManifest);
    let cases: &[(&str, Edit)] = &[
        ("no sources", |p| p.source_files.clear()),
        ("glob", |p| p.source_files = vec!["src/*.v".into()]),
        ("expression", |p| p.source_files = vec!["$HOME/a.v".into()]),
        ("option as top module", |p| p.top_module = "--help".into()),
        ("pdk traversal", |p| p.pdk = "../x".into()),
        ("clock port", |p| {
            p.config
                .insert("CLOCK_PORT".into(), json!("expr::$CLOCK_PERIOD * 2"));
        }),
        ("clock period", |p| {
            p.config.insert("CLOCK_PERIOD".into(), json!("fast"));
        }),
        ("utilization", |p| {
            p.config.insert("FP_CORE_UTIL".into(), json!(120));
        }),
        ("area", |p| {
            p.config.insert("DIE_AREA".into(), json!("expr::1 0 9 9"));
        }),
        ("frontend", |p| {
            p.config.insert("USE_SLANG".into(), json!("maybe"));
        }),
        ("library", |p| {
            p.config
                .insert("STD_CELL_LIBRARY".into(), json!("a --skip x"));
        }),
    ];
    for (name, edit) in cases {
        assert!(
            matches!(generate(edit), Err(CoreError::Config(_))),
            "accepted: {name}"
        );
    }
}

#[test]
fn parses_metrics_of_a_real_run() {
    let metrics = parse(&[
        ("metrics.json", METRICS),
        ("config.json", r#"{"CLOCK_PERIOD": 10.0}"#),
    ]);
    let m = metrics.digital.unwrap();
    assert_eq!(m.die_area_um2, Some(1698.5));
    assert_eq!(m.core_area_um2, Some(608.083));
    assert_eq!(m.instance_count, Some(87));
    assert_eq!(m.total_wirelength_um, Some(699.0));
    assert_eq!(m.wns_ns, Some(5.827102965083818));
    assert_eq!(m.tns_ns, Some(0.0));
    assert_eq!(m.hold_wns_ns, Some(0.11296844335292248));
    assert_eq!(m.drc_violations, Some(0));
    assert_eq!(m.lvs_errors, Some(0));
    assert_eq!(m.antenna_violations, Some(0));
    assert!((m.utilization_pct.unwrap() - 81.07).abs() < 1e-9);
    assert!((m.total_power_mw.unwrap() - 0.12465).abs() < 1e-5);
    assert!((m.fmax_mhz.unwrap() - 239.64).abs() < 0.01);
}

#[test]
fn synthesis_tells_the_area_and_the_flip_flops() {
    let stat = include_str!("../../openhighway-reports/src/fixtures/librelane_stat_keep.rpt");
    let numbers = |files: &[(&str, &str)]| {
        let m = parse(files).digital.unwrap();
        (m.synth_area_um2, m.instance_count, m.sequential_count)
    };
    let after = r#"{"design__instance__count": 403, "design__instance__area": 4141.47}"#;
    let known = (Some(4141.472), Some(403), Some(54));
    let files = [("metrics.json", after), ("stat.rpt", stat)];
    assert_eq!(numbers(&files), known);
    assert_eq!(numbers(&files[..1]), (Some(4141.47), Some(403), None));
    // Later, the metrics are those of the layout.
    let files = [("metrics.json", METRICS), ("stat.rpt", stat)];
    assert_eq!(numbers(&files), (Some(4141.472), Some(87), Some(54)));
    assert_eq!(numbers(&files[..1]).0, None);
}

#[test]
fn accepts_infinity_as_python_writes_it() {
    let text = r#"{"timing__setup__ws": Infinity, "timing__hold__ws": -Infinity, "power__total": NaN,
        "note \" Infinity": "NaN", "design__instance__count": 3}"#;
    let m = parse(&[("metrics.json", text)]).digital.unwrap();
    assert_eq!(
        (m.wns_ns, m.hold_wns_ns, m.total_power_mw),
        (None, None, None)
    );
    assert_eq!((m.fmax_mhz, m.instance_count), (None, Some(3)));

    let broken = BTreeMap::from([("metrics.json".to_string(), "{\"a\": ".to_string())]);
    assert!(LibreLaneBackend::new().parse_metrics(&broken).is_err());
}

/// Lines and values are those of an 8-bit counter whose settings have `clkk` as its clock port.
#[test]
fn a_missing_clock_leaves_no_timing() {
    let logs = "runs/openhighway/12-openroad-staprepnr/tt/sta.log:port 'clkk' not found\n\
                runs/openhighway/12-openroad-staprepnr/tt/checks.rpt:There are 8 unclocked register";
    let run = |slack: &str, config: &str, logs: &str| {
        let metrics = json!({
            "design__instance__count": 38, "design__instance__count__seq": 8,
            "timing__setup__ws": "SLACK", "timing__hold__ws": 0.1, "timing__setup__tns": 0,
            "timing__setup_vio__count": 0, "timing__hold_vio__count": 0,
        });
        let metrics = metrics.to_string().replace("\"SLACK\"", slack);
        parse(&[
            ("metrics.json", &metrics),
            ("config.json", config),
            ("openhighway_clocks.txt", logs),
        ])
    };
    let wrong = r#"{"CLOCK_PORT": "clkk", "CLOCK_PERIOD": 10.0}"#;
    let own = r#"{"CLOCK_PORT": "clkk", "CLOCK_PERIOD": 10.0, "PNR_SDC_FILE": "top.sdc"}"#;
    let missing = Some("Configured clock port 'clkk' was not found");
    for (slack, config, logs, expected) in [
        ("1e39", wrong, logs, missing),
        ("Infinity", wrong, logs, missing),
        // Of a path between ports.
        ("5.2", wrong, logs, missing),
        ("5.2", wrong, "", None),
        ("Infinity", own, "", Some("No path has a timing constraint")),
        // Any other port than that of the clock.
        ("5.2", own, "a.log:port 'ready' not found", None),
    ] {
        let metrics = run(slack, config, logs);
        let warning = metrics.extra.get("clock_warning");
        let expected =
            expected.map(|reason| json!(format!("{reason} — timing metrics are unconstrained")));
        assert_eq!(warning, expected.as_ref(), "{slack} {config}");
        let digital = metrics.digital.unwrap();
        let timing = [digital.fmax_mhz, digital.wns_ns, digital.hold_wns_ns];
        assert_eq!(timing.map(|t| t.is_none()), [warning.is_some(); 3]);
        let violations = &metrics.extra["signoff"]["setup_violations"];
        assert_eq!(violations.is_null(), warning.is_some());
    }
}

#[test]
fn turns_magic_and_klayout_violations_into_markers() {
    let metrics = parse(&[
        ("drc.magic.rpt", MAGIC_DRC),
        ("drc.klayout.lyrdb", KLAYOUT_DRC),
    ]);
    let markers = markers(&metrics);
    let labels: Vec<&str> = markers.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "met1.2 (Magic)",
            "met1.2 (Magic)",
            "met1.1 (Magic)",
            "m1.1 (KLayout)",
            "m1.2 (KLayout)"
        ]
    );
    assert_eq!(markers[0].bounds_um, [33.55, 51.92, 33.64, 53.92]);
    assert_eq!(
        markers[0].details.as_deref(),
        Some("Metal1 spacing < 28 (met1.2)")
    );
    // Both tools found the same narrow gap.
    assert_eq!(markers[4].bounds_um, [33.5, 51.92, 33.55, 53.92]);
    assert_eq!(
        markers[4].details.as_deref(),
        Some("m1.2 : min. m1 spacing : 0.14um")
    );
    // The same shapes are not counted twice.
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(3));
    assert_eq!(metrics.extra[SIGNOFF_KEY]["magic_drc"], 3);
    assert_eq!(metrics.extra[SIGNOFF_KEY]["klayout_drc"], 2);
}

#[test]
fn violations_inside_of_other_cells_are_counted_but_not_shown() {
    let report = KLAYOUT_DRC.replacen("<cell>counter</cell>", "<cell>inv</cell>", 1);
    let metrics = parse(&[("drc.klayout.lyrdb", &report)]);
    assert_eq!(markers(&metrics).len(), 1);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(2));
}

#[test]
fn own_constraints_have_a_period_of_their_own() {
    let fmax = |config: &str, sdc: &str| {
        let slack = r#"{ "timing__setup__ws": 1.0 }"#;
        let metrics = parse(&[
            ("metrics.json", slack),
            ("config.json", config),
            ("final.sdc", sdc),
        ]);
        metrics.digital.unwrap().fmax_mhz
    };
    let own = r#"{ "CLOCK_PERIOD": 11, "PNR_SDC_FILE": "own.sdc" }"#;
    let clock = "# Clock\ncreate_clock -name clk -period 5.0000 [get_ports {clk}]\n";
    assert_eq!(fmax(own, clock), Some(250.0));
    assert_eq!(fmax(r#"{ "CLOCK_PERIOD": 11 }"#, clock), Some(100.0));
    let same = format!("{clock}{}", clock.replace("clk", "clk2"));
    assert_eq!(fmax(own, &same), Some(250.0));
    // Nobody knows which of them has the worst path.
    let other = format!("{clock}{}", clock.replace("5.0", "8.0"));
    assert_eq!(fmax(own, &other), None);
    assert_eq!(fmax(own, "# No clock\n"), None);
}

#[test]
fn reports_lvs_mismatches() {
    let metrics = parse(&[("lvs.netgen.rpt", LVS)]);
    assert_eq!(metrics.digital.unwrap().lvs_errors, Some(1));
    assert_eq!(
        metrics.extra[SIGNOFF_KEY]["lvs_result"],
        "Netlists do not match."
    );
    let raw = |text: &str| BTreeMap::from([("lvs.netgen.rpt".to_string(), text.to_string())]);
    let lines = reports::lvs_mismatches(&raw(LVS));
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[3],
        "(no matching instance) |Instance: _47_/sky130_fd_pr__nfet_01v8:0"
    );

    let clean = "Final result: Circuits match uniquely.\n.\n";
    assert!(reports::lvs_mismatches(&raw(clean)).is_empty());
    let metrics = parse(&[("lvs.netgen.rpt", clean)]);
    assert_eq!(metrics.digital.unwrap().lvs_errors, Some(0));
}

#[test]
fn the_flow_has_six_stages() {
    let graph = LibreLaneBackend::new()
        .build_flow_graph(&sample_project())
        .unwrap();
    let nodes: Vec<_> = graph
        .nodes
        .iter()
        .map(|n| (&*n.id, &*n.label, &*n.group, n.depends_on.join(",")))
        .collect();
    let node = |id, label, group, after: &str| (id, label, group, after.to_string());
    assert_eq!(
        nodes,
        [
            node("synth", "Synthesis", "Frontend", ""),
            node("floorplan", "Floorplan", "Physical", "synth"),
            node("place", "Placement", "Physical", "floorplan"),
            node("cts", "Clock Tree Synthesis", "Physical", "place"),
            node("route", "Routing", "Physical", "cts"),
            node("signoff", "Signoff (DRC / LVS / GDSII)", "Signoff", "route"),
        ]
    );
}

/// Full runs through `RunManager` and `LocalRuntime` against a stand-in for LibreLane.
#[cfg(unix)]
mod flow {
    use super::*;
    use openhighway_core::{AppEvent, FlowResumeOptions, LogLine, LogSeverity, RunRecord};
    use openhighway_executor::{EventStream, RunManager};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new(name: &str, source: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "openhighway-librelane-{}-{name}",
                std::process::id()
            ));
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/counter.v"), source).unwrap();
            Self(dir)
        }

        fn manager(&self) -> RunManager {
            RunManager::new(self.0.clone(), [Arc::new(LibreLaneBackend::new()) as _])
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Finished {
        record: RunRecord,
        /// Last status of each stage.
        stages: BTreeMap<String, NodeStatus>,
        logs: Vec<LogLine>,
        /// Number of updates.
        metrics: usize,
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
        fn status(&self, stage: &str) -> NodeStatus {
            self.stages[stage]
        }

        /// Stages that LibreLane was started for.
        fn executed(&self) -> Vec<&str> {
            let logs = self
                .logs
                .iter()
                .filter(|l| l.text.starts_with("$ librelane"));
            let nodes = logs.map(|l| l.node_id.as_deref().unwrap_or("eco"));
            nodes.collect()
        }

        fn has_log(&self, text: &str) -> bool {
            self.logs.iter().any(|l| l.text.contains(text))
        }
    }

    async fn next(events: &mut EventStream) -> AppEvent {
        let event = tokio::time::timeout(Duration::from_secs(30), events.next()).await;
        event.expect("run timed out").unwrap()
    }

    async fn finish(events: &mut EventStream) -> Finished {
        let (mut stages, mut logs, mut metrics) = (BTreeMap::new(), vec![], 0);
        let mut left = vec![];
        loop {
            match next(events).await {
                AppEvent::RunStarted { graph, .. } => left = artifacts(&graph),
                AppEvent::NodeStatusChanged {
                    node_id, status, ..
                } => {
                    stages.insert(node_id, status);
                }
                AppEvent::RunMetricsUpdated { .. } => metrics += 1,
                AppEvent::LogBatch { lines, .. } => logs.extend(lines),
                AppEvent::RunFinished { record } => {
                    return Finished {
                        record,
                        stages,
                        logs,
                        metrics,
                        artifacts: left,
                    };
                }
                _ => {}
            }
        }
    }

    async fn run(ws: &Workspace, project: ProjectManifest) -> Finished {
        run_to(ws, project, None).await
    }

    async fn run_to(ws: &Workspace, project: ProjectManifest, stage: Option<&str>) -> Finished {
        let options = FlowResumeOptions::default();
        run_from(ws, project, stage, options).await.unwrap()
    }

    async fn run_from(
        ws: &Workspace,
        project: ProjectManifest,
        stage: Option<&str>,
        options: FlowResumeOptions,
    ) -> Result<Finished> {
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let target = stage.map(String::from);
        manager.resume_run(project, target, options)?;
        Ok(finish(&mut events).await)
    }

    const ALL: [&str; 6] = ["synth", "floorplan", "place", "cts", "route", "signoff"];

    fn project() -> ProjectManifest {
        let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures");
        ProjectManifest {
            target: ExecutionTargetConfig::Local {
                tool_root: Some(tools.display().to_string()),
            },
            ..sample_project()
        }
    }

    #[tokio::test]
    async fn clean_design_yields_metrics_and_a_layout() {
        let ws = Workspace::new("clean", "module counter; endmodule");
        let mut project = project();
        project
            .config
            .insert("STD_CELL_LIBRARY".into(), json!("sky130_fd_sc_hs"));
        let done = run(&ws, project.clone()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.stages.len(), 6);
        assert!(done.stages.values().all(|s| *s == NodeStatus::Succeeded));
        assert_eq!(done.executed(), ALL);
        assert_eq!(done.metrics, 6);
        let left = [
            "floorplan def counter.def",
            "floorplan odb counter.odb",
            "place def counter.def",
            "place odb counter.odb",
            "cts def counter.def",
            "cts odb counter.odb",
            "route def counter.def",
            "route odb counter.odb",
            "route drc_report counter.drc",
            "signoff gdsii counter.gds",
            "signoff def counter.def",
            "signoff metrics_json metrics.json",
        ];
        assert_eq!(done.artifacts, left);
        assert!(done.has_log(
            "--pdk sky130A --scl sky130_fd_sc_hs --run-tag openhighway --to OpenROAD.STAPrePNR "
        ));
        assert!(done.has_log("columns=200"));
        let metrics = &done.record.metrics;
        assert_eq!(metrics.digital.as_ref().unwrap().instance_count, Some(87));
        let layout = metrics.extra[LAYOUT_DOCUMENT_KEY].as_str().unwrap();
        assert!(ws.0.join(layout).is_file());
        assert!(ws.0.join(format!("{layout}.markers.json")).is_file());

        // Nothing has changed, so nothing has to be done again.
        let again = run(&ws, project).await;
        assert!(again.record.succeeded);
        assert!(again.executed().is_empty());
        assert!(again.has_log("Routing is up to date"));
        assert_eq!(json!(again.record.metrics), json!(done.record.metrics));
    }

    #[tokio::test]
    async fn only_what_changed_is_repeated() {
        let ws = Workspace::new(
            "changes",
            "`include \"width.vh\"\nmodule counter; endmodule",
        );
        std::fs::write(ws.0.join("src/width.vh"), "`define WIDTH 8").unwrap();
        let mut project = project();
        let first = run_to(&ws, project.clone(), Some("place")).await;
        assert!(first.record.succeeded, "{:#?}", first.logs);
        assert_eq!(first.executed(), ALL[..3]);
        let metrics = first.record.metrics.digital.as_ref().unwrap();
        assert_eq!(metrics.die_area_um2, Some(1698.5));
        assert_eq!(run(&ws, project.clone()).await.executed(), ALL[3..]);

        let mut set = |key: &str, value: Value| {
            project.config.insert(key.into(), value);
            project.clone()
        };
        let denser = set("PL_TARGET_DENSITY_PCT", json!(60));
        assert_eq!(run(&ws, denser).await.executed(), ALL[2..]);
        let smaller = set("FP_CORE_UTIL", json!(30));
        let done = run_to(&ws, smaller, Some("floorplan")).await;
        assert_eq!(done.executed(), ["floorplan"]);
        // Written differently, but the same.
        let same = set("FP_CORE_UTIL", json!("30.0"));
        assert_eq!(run(&ws, same.clone()).await.executed(), ALL[2..]);
        // The size does not matter for the synthesis.
        let given = set("DIE_AREA", json!("0 0 90 90"));
        assert_eq!(run(&ws, given.clone()).await.executed(), ALL[1..]);
        let given = set("CORE_AREA", json!("9 9 81 81"));
        assert_eq!(run(&ws, given).await.executed(), ALL[1..]);
        let faster = set("CLOCK_PERIOD", json!(5));
        assert_eq!(run(&ws, faster.clone()).await.executed(), ALL);
        std::fs::write(ws.0.join("src/width.vh"), "`define WIDTH 9").unwrap();
        assert_eq!(run(&ws, faster.clone()).await.executed(), ALL);

        // Results that were deleted are made again.
        let run_dir = ws.0.join(".openhighway-work/proj-1/runs/openhighway");
        std::fs::remove_dir_all(run_dir.join("38-openroad-stamidpnr-2")).unwrap();
        assert_eq!(run(&ws, faster.clone()).await.executed(), ALL[3..]);
        std::fs::remove_dir_all(run_dir).unwrap();
        assert_eq!(run(&ws, faster).await.executed(), ALL);
    }

    fn from(stage: &str) -> FlowResumeOptions {
        FlowResumeOptions {
            from_node_id: Some(stage.into()),
            ..Default::default()
        }
    }

    fn eco(stage: &str, commands: &str) -> FlowResumeOptions {
        FlowResumeOptions {
            eco_tcl: Some(commands.into()),
            ..from(stage)
        }
    }

    impl Workspace {
        /// What has led to the result of a step.
        fn state(&self, step: &str) -> Vec<String> {
            let run_dir = ".openhighway-work/proj-1/runs/openhighway";
            let path = self.0.join(run_dir).join(step).join("state_out.json");
            let text = std::fs::read_to_string(path).unwrap();
            text.lines().map(String::from).collect()
        }
    }

    #[tokio::test]
    async fn runs_start_in_the_middle() {
        let ws = Workspace::new("resume", "module counter; endmodule");
        assert!(run(&ws, project()).await.record.succeeded);
        std::fs::write(ws.0.join("src/counter.v"), "module counter(); endmodule").unwrap();
        let mut changed = project();
        changed
            .config
            .insert("PL_TARGET_DENSITY_PCT".into(), json!(60));
        let done = run_from(&ws, changed.clone(), None, from("finish"))
            .await
            .unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.executed(), ["signoff"]);
        assert!(done.has_log("have changed since the results of 'route' were made"));
        assert!(done.has_log("--from OpenROAD.FillInsertion --with-initial-state .openhighway-work/proj-1/runs/openhighway/51-checker-wirelength/state_out.json"));
        let done = run_from(&ws, changed.clone(), Some("cts"), from("cts"))
            .await
            .unwrap();
        assert_eq!(done.executed(), ["cts"]);

        // The stages before are still those of the old settings and sources.
        assert_eq!(
            run_to(&ws, changed, Some("place")).await.executed(),
            ALL[..3]
        );
    }

    #[tokio::test]
    async fn an_eco_changes_the_result_it_starts_from() {
        let ws = Workspace::new("eco", "module counter; endmodule");
        assert!(run(&ws, project()).await.record.succeeded);
        let last = "38-openroad-stamidpnr-2";
        let original = ws.state(last);

        let done = run_from(&ws, project(), Some("cts"), eco("cts", "size a\n"));
        let done = done.await.unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.executed(), ["eco", "cts"]);
        assert!(done.has_log("--run-tag eco-cts --from OpenHighway.ECO --to OpenHighway.ECO"));
        let changed = |commands: &str| {
            let mut state = original.clone();
            let index = state.iter().position(|step| step == "35-openroad-cts");
            state.insert(index.unwrap(), commands.into());
            state
        };
        assert_eq!(ws.state(last), changed("size a"));

        // It fails before anything is given up.
        let done = run_from(&ws, project(), Some("cts"), eco("cts", "fail\n"));
        let done = done.await.unwrap();
        assert!(!done.record.succeeded);
        assert!(done.has_log("the ECO failed with exit code 2, so 'cts' did not start"));
        assert_eq!(ws.state(last), changed("size a"));

        // The next one does not add to it.
        let done = run_from(&ws, project(), Some("cts"), eco("cts", "size b\n"));
        assert!(done.await.unwrap().record.succeeded);
        assert_eq!(ws.state(last), changed("size b"));

        // Whatever comes later is made of it, until the project is run from the beginning.
        let done = run_from(&ws, project(), None, from("route")).await.unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert!(ws.state("70-netgen-lvs").contains(&"size b".to_string()));
        assert_eq!(run(&ws, project()).await.executed(), ALL[3..]);
        assert_eq!(ws.state(last), original);
    }

    #[tokio::test]
    async fn constraints_of_an_eco_stay_with_the_results() {
        let ws = Workspace::new("eco-sdc", "module counter; endmodule");
        let first = run(&ws, project()).await;
        let fmax = |done: &Finished| {
            let metrics = done.record.metrics.digital.clone().unwrap();
            assert!(done.record.succeeded, "{:#?}", done.logs);
            1e3 / metrics.fmax_mhz.unwrap() + metrics.wns_ns.unwrap()
        };
        assert!((fmax(&first) - 10.0).abs() < 1e-9);
        let clock = "create_clock -name clk -period 8.0000 [get_ports {clk}]\n";
        std::fs::write(ws.0.join("src/eco.sdc"), clock).unwrap();
        let options = FlowResumeOptions {
            eco_sdc_path: Some("src/eco.sdc".into()),
            ..from("route")
        };
        let done = run_from(&ws, project(), None, options).await.unwrap();
        assert_eq!(done.executed(), ALL[4..]);
        assert!((fmax(&done) - 8.0).abs() < 1e-9);

        // The layout was made for them, so its signoff has them as well.
        std::fs::remove_file(ws.0.join("src/eco.sdc")).unwrap();
        let done = run_from(&ws, project(), None, from("signoff"))
            .await
            .unwrap();
        assert_eq!(done.executed(), ["signoff"]);
        assert!((fmax(&done) - 8.0).abs() < 1e-9);

        let done = run(&ws, project()).await;
        assert_eq!(done.executed(), ALL[4..]);
        assert!((fmax(&done) - 10.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn a_run_cannot_start_without_results() {
        let ws = Workspace::new("resume-missing", "module counter; endmodule");
        let problem = async |project: ProjectManifest, stage: &str| {
            let refused = run_from(&ws, project, None, from(stage)).await;
            match refused.err() {
                Some(CoreError::Config(text)) => text,
                other => panic!("expected a Config error, got {other:?}"),
            }
        };
        let missing = "there is no result of 'place' of counter for sky130A";
        assert!(problem(project(), "cts").await.contains(missing));
        let done = run_to(&ws, project(), Some("place")).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let route = problem(project(), "route").await;
        assert!(route.contains("no result of 'cts'"), "{route}");

        let mut other = project();
        other
            .config
            .insert("STD_CELL_LIBRARY".into(), json!("sky130_fd_sc_hs"));
        assert!(
            problem(other, "cts")
                .await
                .contains("was made for sky130A. ")
        );
        let mut other = project();
        other.pdk = "gf180mcuD".into();
        assert!(
            problem(other, "cts")
                .await
                .contains("was made for sky130A. ")
        );
        let mut other = project();
        other.top_module = "top".into();
        assert!(problem(other, "cts").await.contains("no result of 'place'"));

        let run_dir = ws.0.join(".openhighway-work/proj-1/runs/openhighway");
        std::fs::remove_dir_all(run_dir.join("34-openroad-detailedplacement")).unwrap();
        assert!(problem(project(), "cts").await.contains(missing));
    }

    #[tokio::test]
    async fn a_failed_stage_is_repeated() {
        let ws = Workspace::new("unroutable", "module counter; endmodule // unroutable");
        let done = run(&ws, project()).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.status("cts"), NodeStatus::Succeeded);
        assert_eq!(done.status("route"), NodeStatus::Failed);
        assert_eq!(done.status("signoff"), NodeStatus::Skipped);
        assert!(done.has_log("a step of the LibreLane flow failed (Routing)"));
        // What is known up to there is kept.
        let metrics = done.record.metrics.digital.unwrap();
        assert_eq!(metrics.instance_count, Some(70));

        let again = run(&ws, project()).await;
        assert_eq!(again.executed(), ["route"]);
        assert!(!again.record.succeeded);
    }

    #[tokio::test]
    async fn stages_leave_layouts_for_the_viewer() {
        let ws = Workspace::new("stages", "module counter; endmodule");
        let done = run(&ws, project()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let run_dir = ".openhighway-work/proj-1/runs/openhighway";
        let checkpoints = openhighway_workspace::stage_checkpoints(&ws.0, "proj-1").unwrap();
        let layouts: Vec<_> = checkpoints
            .iter()
            .map(|c| (&*c.node_id, c.def_path.as_deref().unwrap()))
            .map(|(id, def)| (id, def.strip_prefix(run_dir).unwrap()))
            .collect();
        assert_eq!(
            layouts,
            [
                ("floorplan", "/21-openroad-generatepdn/counter.def"),
                ("place", "/34-openroad-detailedplacement/counter.def"),
                ("cts", "/35-openroad-cts/counter.def"),
                ("route", "/44-openroad-detailedrouting/counter.def"),
                ("signoff", "/final/def/counter.def"),
            ]
        );
        assert_eq!(checkpoints[4].label, "Signoff (DRC / LVS / GDSII)");
        let gds = format!("{run_dir}/final/gds/counter.gds");
        assert_eq!(checkpoints[4].gds_path, Some(gds));
        assert!(checkpoints[..4].iter().all(|c| c.odb_path.is_some()));
        for (_, def) in layouts {
            let sizes = ws.0.join(format!("{run_dir}{def}.cells"));
            // The minimum needed to draw cells and wires.
            let sizes = std::fs::read_to_string(sizes).unwrap();
            let words: Vec<_> = sizes.split_whitespace().collect();
            assert_eq!(
                words.join(" "),
                "MACRO inv CLASS CORE ; SIZE 1.38 BY 2.72 ; END inv \
                 LAYER met1 WIDTH 0.14 ; END met1"
            );
        }
    }

    #[tokio::test]
    async fn macros_get_empty_modules_and_outlines() {
        let ws = Workspace::new("macros", "module counter; ram u_ram (.A(1'b0)); endmodule");
        std::fs::create_dir_all(ws.0.join("ip")).unwrap();
        let lef = "MACRO ram\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n PIN A\n DIRECTION INPUT ;\n PORT\n\
            LAYER met1 ;\n RECT 4 0 4.4 0.4 ;\n LAYER via ;\n RECT 0 0 1 1 ;\n LAYER met2 ;\n\
            RECT 0 0 1 1 ;\n END\n END A\n PIN VDD\n USE POWER ;\n PORT\n LAYER met4 ;\n\
            RECT 3 3 6 3.5 ;\n RECT 0 4 9 5 ;\n END\n END VDD\n OBS\n LAYER met3 ;\n\
            RECT 1 1 8 8 ;\n END\nEND ram\n";
        std::fs::write(ws.0.join("ip/ram.lef"), lef).unwrap();
        std::fs::write(ws.0.join("ip/ram.gds"), "").unwrap();
        let library = |limit: &str| {
            format!("time_unit : \"1ns\";\npin (A) {{\n  max_transition : {limit};\n}}\n")
        };
        std::fs::write(ws.0.join("ip/ram.lib"), library("0.04")).unwrap();
        let mut project = project();
        project.macros = floorplanned().macros;
        let work = ws.0.join(".openhighway-work/proj-1");
        let config = || -> Value {
            let text = std::fs::read_to_string(work.join("config.json")).unwrap();
            serde_json::from_str(&text).unwrap()
        };

        let done = run(&ws, project.clone()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(config()["MACROS"]["ram"]["vh"], json!(["dir::ram.bb.v"]));
        let stub = std::fs::read_to_string(work.join("ram.bb.v")).unwrap();
        assert!(
            stub.contains("module ram") && stub.contains("input"),
            "{stub}"
        );
        let outline = work.join("runs/openhighway/outlines/ram.mag");
        let outline = std::fs::read_to_string(outline);
        let outline = outline.unwrap_or_else(|e| panic!("{e}: {:#?}", done.logs));
        // Without vias, blockages, and supplies inside. The metal of the small pin goes on in the macro.
        assert_eq!(
            outline,
            "string LEFview TRUE\nmet1 4 0 4.4 2\nmet2 0 0 1 1\nmet4 0 4 9 5\n"
        );
        assert!(done.has_log(
            "-c MAGIC_DRC_MAGLEFS=.openhighway-work/proj-1/runs/openhighway/outlines/ram.mag"
        ));
        assert!(done.has_log("checks the macros from outside only: ram"));
        // No cell could drive the pin fast enough.
        let copy = json!({ "*": ["dir::ram.relaxed.lib"] });
        assert_eq!(config()["MACROS"]["ram"]["lib"], copy);
        let copy = std::fs::read_to_string(work.join("ram.relaxed.lib")).unwrap();
        assert_eq!(copy, "time_unit : \"1ns\";\npin (A) {\n}\n");
        assert!(done.has_log("RSZ-0090"));

        // The timing depends on the file itself, too.
        std::fs::write(ws.0.join("ip/ram.lib"), library("1.5")).unwrap();
        let done = run(&ws, project.clone()).await;
        assert_eq!(done.executed(), ALL);
        let own = json!({ "*": ["ip/ram.lib"] });
        assert_eq!(config()["MACROS"]["ram"]["lib"], own);

        // The user decides, and the sources have the module.
        let own = json!({ "MAGIC_DRC_USE_GDS": false });
        project.config.insert("extra_json".into(), own);
        let module = "module counter; ram u_ram (.A(1'b0)); endmodule\n\
            (* blackbox *) module ram (input A); endmodule";
        std::fs::write(ws.0.join("src/counter.v"), module).unwrap();
        let done = run(&ws, project).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.executed(), ALL);
        assert_eq!(config()["MACROS"]["ram"].get("vh"), None);
        assert!(!done.has_log("MAGIC_DRC_MAGLEFS"));
    }

    #[tokio::test]
    async fn violations_are_a_result_with_warnings() {
        let ws = Workspace::new("violations", "module counter; endmodule // violations");
        let done = run(&ws, project()).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(done.status("synth"), NodeStatus::Succeeded);
        assert_eq!(done.status("signoff"), NodeStatus::SucceededWithWarnings);
        let metrics = &done.record.metrics;
        let digital = metrics.digital.as_ref().unwrap();
        assert_eq!(digital.drc_violations, Some(3));
        assert_eq!(digital.lvs_errors, Some(4));
        assert_eq!(markers(metrics).len(), 5);
        assert!(metrics.extra.contains_key(LAYOUT_DOCUMENT_KEY));
        assert!(done.has_log("LVS: (no matching instance)"));
        assert!(done.logs.iter().any(|l| {
            l.severity == LogSeverity::Error && l.text.ends_with("Magic DRC errors found.")
        }));
    }

    #[tokio::test]
    async fn failures_do_not_show_results_of_an_earlier_run() {
        let ws = Workspace::new("broken", "module counter; endmodule");
        assert!(run(&ws, project()).await.record.succeeded);
        for (source, message) in [
            ("// broken", "a step of the LibreLane flow failed"),
            ("// crash", "LibreLane failed with exit code 1"),
        ] {
            std::fs::write(ws.0.join("src/counter.v"), source).unwrap();
            let done = run(&ws, project()).await;
            assert!(!done.record.succeeded);
            assert_eq!(done.status("synth"), NodeStatus::Failed);
            assert!(done.has_log(message), "{:#?}", done.logs);
            assert!(done.record.metrics.digital.is_none());
        }
    }

    #[tokio::test]
    async fn cancelling_stops_librelane() {
        let ws = Workspace::new("cancel", "// hang");
        let manager = ws.manager();
        let mut events = manager.subscribe();
        let run_id = manager.start_run(project(), None).unwrap();
        loop {
            if let AppEvent::LogBatch { lines, .. } = next(&mut events).await
                && lines.iter().any(|l| l.text == "waiting")
            {
                break;
            }
        }
        assert!(manager.cancel_run(&run_id));
        let done = finish(&mut events).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.status("synth"), NodeStatus::Cancelled);
    }

    #[tokio::test]
    async fn missing_librelane_is_explained() {
        let ws = Workspace::new("missing", "module counter; endmodule");
        let mut project = project();
        project
            .config
            .insert("librelane_home".into(), json!("/does/not/exist"));
        let done = run(&ws, project).await;
        assert!(!done.record.succeeded);
        assert!(done.has_log("LibreLane not found in '/does/not/exist'"));
    }
}

/// LEC and simulations must read the RTL as the synthesis does.
#[test]
fn tells_how_the_synthesis_reads_the_sources() {
    let options = |pdk: &str, settings: Value| {
        let mut project = sample_project();
        project.pdk = pdk.into();
        project.source_files = vec!["src/counter.v".into(), "inc/width.vh".into()];
        project.config.extend(settings.as_object().unwrap().clone());
        LibreLaneBackend::new().rtl_options(&project).unwrap()
    };
    let words = |text: &str| -> Vec<String> { text.split_whitespace().map(Into::into).collect() };

    let rtl = options("sky130A", json!({}));
    assert_eq!(rtl.files, words("src/counter.v inc/width.vh"));
    assert_eq!(rtl.include_dirs, words("inc"));
    assert_eq!(rtl.defines, words("PDK_sky130A __librelane__ __pnr__"));
    assert_eq!((rtl.parameters, rtl.slang), (vec![], None));
    assert!(!rtl.drops_initial_values);

    let rtl = options(
        "ihp-sg13g2",
        json!({
            "STD_CELL_LIBRARY": "sg13g2_stdcell", "VERILOG_DEFINES": "FAST W=8", "USE_SLANG": true,
            "extra_json": {
                "SYNTH_PARAMETERS": ["WIDTH=8", "NAME=a=b"], "SLANG_ARGUMENTS": "-Wnone --top x",
            },
        }),
    );
    let defines = "FAST W=8 PDK_ihp_sg13g2 SCL_sg13g2_stdcell __librelane__ __pnr__";
    assert_eq!(rtl.defines, words(defines));
    let parameters = [("WIDTH", "8"), ("NAME", "a=b")];
    assert_eq!(
        rtl.parameters,
        parameters.map(|(n, v)| (n.into(), v.into()))
    );
    assert_eq!(rtl.slang, Some(words("-Wnone --top x")));
}

#[test]
fn defaults_of_the_schema_are_known_to_the_fingerprints() {
    let schema = LibreLaneBackend::new().config_schema();
    for field in schema.sections.iter().flat_map(|section| &section.fields) {
        let known = openhighway_workspace::default_setting("librelane", &field.key);
        assert_eq!(known, field.default_value, "{}", field.key);
    }
}
