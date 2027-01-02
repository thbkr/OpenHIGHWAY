use super::*;
use chrono::Utc;
use openhighway_backend_common::{
    INSTANCE_COUNTS_KEY, LAYOUT_DOCUMENT_KEY, OVERLAY_MARKERS_KEY, work_dir,
};
use openhighway_core::{
    CoreError, DigitalMetrics, ExecutionTargetConfig, OverlayKind, OverlayMarker,
};
use openhighway_executor::ExecutableBackend;
use openhighway_workspace::chip_wrapper;
use serde_json::Value;

const METADATA: &str = include_str!("fixtures/metadata.json");
const FINISH_RPT: &str = include_str!("fixtures/6_finish.rpt");
const ROUTE_DRC_RPT: &str = include_str!("fixtures/5_route_drc.rpt");
const FINAL_DEF: &str = include_str!("fixtures/6_final.def");

pub(crate) fn sample_project() -> ProjectManifest {
    let mut config = BTreeMap::new();
    config.insert("clock_port".into(), json!("clk"));
    config.insert("clock_period_ns".into(), json!(8.0));
    config.insert("core_utilization".into(), json!(45));
    ProjectManifest {
        id: "proj-1".into(),
        name: "Counter Demo".into(),
        domain: DesignDomain::Digital,
        pdk: "sky130hd".into(),
        backend_id: "orfs".into(),
        top_module: "counter".into(),
        source_files: vec!["src/counter.v".into()],
        sim_files: vec![],
        sim_profiles: vec![],
        target: ExecutionTargetConfig::Local { tool_root: None },
        config,
        backend_configs: Default::default(),
        macros: vec![],
        floorplan: None,
        analog_setup: None,
        cosim_setup: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

fn generate(edit: impl FnOnce(&mut ProjectManifest)) -> Result<BTreeMap<String, String>> {
    let mut project = sample_project();
    edit(&mut project);
    OrfsBackend::new()
        .generate_config(&project)
        .map(|b| b.files)
}

fn reports(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn markers(metrics: &RunMetrics) -> Vec<OverlayMarker> {
    serde_json::from_value(metrics.extra[OVERLAY_MARKERS_KEY].clone()).unwrap()
}

#[test]
fn generates_config_mk_and_sdc_without_tcl() {
    let files = generate(|_| {}).unwrap();
    let mk = &files["config.mk"];
    assert!(mk.contains("export DESIGN_NAME = counter"));
    assert!(mk.contains("export PLATFORM    = sky130hd"));
    assert!(mk.contains("export CORE_UTILIZATION = 45\n"));
    assert!(mk.contains("export PLACE_DENSITY    = 0.60"));
    assert!(mk.contains("export ABC_AREA         = 0"));
    assert!(files["constraint.sdc"].contains("set clk_period 8.000"));
}

#[test]
fn accepts_form_strings_and_defaults() {
    let files = generate(|p| {
        p.config.insert("clock_period_ns".into(), json!(" 2.5 "));
        p.config.insert("core_utilization".into(), json!(""));
        p.config.insert("abc_area".into(), json!("area"));
    })
    .unwrap();
    assert!(files["constraint.sdc"].contains("set clk_period 2.500"));
    assert!(files["config.mk"].contains("CORE_UTILIZATION = 40\n"));
    assert!(files["config.mk"].contains("ABC_AREA         = 1"));
}

#[test]
fn slang_reads_systemverilog() {
    let mk = |sources: &[&str], frontend: Option<&str>| {
        let files = generate(|p| {
            p.source_files = sources.iter().map(|s| s.to_string()).collect();
            if let Some(frontend) = frontend {
                p.config.insert("hdl_frontend".into(), json!(frontend));
            }
        });
        files.unwrap().remove("config.mk").unwrap()
    };
    const SLANG: &str = "\nexport SYNTH_HDL_FRONTEND = slang\n";
    let mixed = ["rtl/a_pkg.sv", "rtl/top.v"];
    for (sources, frontend, expected) in [
        (&mixed[..], None, true),
        (&mixed, Some("auto"), true),
        (&mixed, Some(" "), true),
        (&mixed, Some("default"), false),
        (&["rtl/top.v"], None, false),
        (&["rtl/top.v"], Some("slang"), true),
        (&["rtl/TOP.SV"], None, true),
        (&["rtl/defs.svh", "rtl/top.v"], None, true),
        (&["rtl.sv/top.v"], None, false),
    ] {
        let mk = mk(sources, frontend);
        assert_eq!(mk.contains(SLANG), expected, "{sources:?} {frontend:?}");
        assert_eq!(mk.contains("SYNTH_HDL_FRONTEND"), expected);
    }

    // The order is that of the project.
    let with_headers = mk(&["inc/b.svh", "c.vh", "inc/a.svh", "rtl/top.sv"], None);
    assert!(with_headers.contains("\\\n    inc/b.svh \\\n    c.vh \\\n    inc/a.svh \\\n"));
    assert!(with_headers.contains("\nexport VERILOG_INCLUDE_DIRS = inc .\n"));
    assert!(with_headers.contains("\nexport SYNTH_SLANG_ARGS = --single-unit\n"));
    let without_headers = mk(&mixed, None);
    assert!(!without_headers.contains("INCLUDE_DIRS") && !without_headers.contains("SLANG_ARGS"));
    let verilog = mk(&["inc/defs.vh", "rtl/top.v"], None);
    assert!(verilog.contains("INCLUDE_DIRS = inc\n") && !verilog.contains("SLANG"));
}

#[test]
fn explicit_areas_replace_the_utilization() {
    let areas = |pdk: &str, die: &str, core: &str| {
        let files = generate(|p| {
            p.pdk = pdk.into();
            p.config.insert("die_area".into(), json!(die));
            p.config.insert("core_area".into(), json!(core));
        })?;
        let mk = &files["config.mk"];
        assert_eq!(mk.contains("CORE_UTILIZATION"), !mk.contains("DIE_AREA"));
        let value = |name: &str| {
            let line = mk
                .lines()
                .find(|l| l.starts_with(&format!("export {name} ")));
            line.map(|l| l.split_once("= ").unwrap().1.to_string())
        };
        Ok::<_, CoreError>((value("DIE_AREA"), value("CORE_AREA")))
    };
    let some = |die: &str, core: &str| (Some(die.to_string()), Some(core.to_string()));
    assert_eq!(areas("sky130hd", "", " ").unwrap(), (None, None));
    assert_eq!(
        areas("sky130hd", " 0 0  800.5 1e3 ", "20 20.25 700 900").unwrap(),
        some("0 0 800.5 1000", "20 20.25 700 900")
    );
    // The margin that is chosen depends on the size, and on the power ring.
    for (pdk, die, core) in [
        ("sky130hd", "0 0 800 600", "10 10 790 590"),
        ("sky130hd", "5 5 105 205", "10 10 100 200"),
        ("asap7", "0 0 16.2 16.2", "0.81 0.81 15.39 15.39"),
        ("ihp-sg13g2", "0 0 100 100", "17.5 17.5 82.5 82.5"),
    ] {
        assert_eq!(areas(pdk, die, "").unwrap(), some(die, core));
    }
    // The floorplan of this PDK cannot have less space for the ring.
    for (core, expected) in [
        ("8.5 8.5 161.5 161.5", "17.5 17.5 152.5 152.5"),
        ("20 8.5 150 160", "20 17.5 150 152.5"),
        ("17 17 153 153", "17 17 153 153"),
    ] {
        let made = areas("ihp-sg13g2", "0 0 170 170", core).unwrap();
        assert_eq!(made, some("0 0 170 170", expected));
        let other = areas("sky130hd", "0 0 170 170", core).unwrap();
        assert_eq!(other, some("0 0 170 170", core));
    }
    for (pdk, die, core) in [
        ("sky130hd", "", "10 10 90 90"),
        ("sky130hd", "0 0 100 100", "10 10 101 90"),
        ("ihp-sg13g2", "0 0 35 100", ""),
    ] {
        let refused = areas(pdk, die, core);
        assert!(matches!(refused, Err(CoreError::Config(_))), "{refused:?}");
    }
}

/// Settings as sent by the form.
/// Two memories and pins, as the floorplan editor saves them.
fn with_floorplan(edit: impl FnOnce(&mut Value)) -> Result<BTreeMap<String, String>> {
    let mut plan = json!({
        "die_area_um": [0, 0, 400, 300],
        "core_area_um": [10, 10, 390, 290],
        "macro_placements": [
            { "instance_name": "u_ram0", "macro_name": "ram", "x_um": 20, "y_um": 30.5,
              "orientation": "N", "halo_um": [5, 5, 10, 5] },
            { "instance_name": "g_bank[1].u_ram", "macro_name": "ram", "x_um": 200, "y_um": 30,
              "orientation": "FN" },
        ],
        "io_pin_groups": [
            { "edge": "north", "patterns": ["clk", "rst_n"] },
            { "edge": "west", "patterns": ["data_*"], "spacing_multiplier": 2.0 },
        ],
    });
    edit(&mut plan);
    let plan = serde_json::from_value(plan).unwrap();
    let ram = json!({
        "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds", "lib_path": "ip/ram.lib",
    });
    generate(|p| {
        p.macros = vec![serde_json::from_value(ram).unwrap()];
        p.floorplan = Some(plan);
    })
}

#[test]
fn a_floorplan_places_macros_and_pins() {
    let files = with_floorplan(|_| {}).unwrap();
    let mk = &files["config.mk"];
    for line in [
        "export ADDITIONAL_LEFS = ip/ram.lef",
        "export ADDITIONAL_GDS = ip/ram.gds",
        "export ADDITIONAL_LIBS = ip/ram.lib",
        "export DIE_AREA  = 0 0 400 300",
        "export CORE_AREA = 10 10 390 290",
        "export MACRO_PLACEMENT_TCL := $(dir $(lastword $(MAKEFILE_LIST)))macro_placement.tcl",
        "export IO_CONSTRAINTS := $(dir $(lastword $(MAKEFILE_LIST)))io_constraints.tcl",
        "export PLACE_PINS_ARGS = -min_distance_in_tracks -min_distance 4",
    ] {
        let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(mk.lines().any(|l| words(l) == words(line)), "{line}: {mk}");
    }
    assert!(!mk.contains("CORE_UTILIZATION"), "{mk}");
    // Buffers would cut the analog signals of macros.
    let line = "export POST_PDN_TCL := $(dir $(lastword $(MAKEFILE_LIST)))macro_nets.tcl";
    assert!(mk.lines().any(|l| l == line), "{mk}");
    assert!(files["macro_nets.tcl"].contains("$net setDoNotTouch 1"));
    let macros = &files["macro_placement.tcl"];
    // Brackets would run a command if they were not in braces.
    for line in [
        "place_macro -macro_name u_ram0 -location {20 30.5} -orientation R0",
        "openhighway_halo u_ram0 {5 5 10 5}",
        "place_macro -macro_name [openhighway_macro {g_bank[1].u_ram}] -location {200 30} -orientation MY",
    ] {
        assert!(macros.lines().any(|l| l == line), "{line}: {macros}");
    }
    let pins = &files["io_constraints.tcl"];
    // A name stands for all bits of the port.
    assert!(
        pins.contains("openhighway_pins top {\n  {clk(\\[\\d+\\])?}\n  {rst_n(\\[\\d+\\])?}\n}\n"),
        "{pins}"
    );
    assert!(
        pins.contains("openhighway_pins left {\n  {data_.*}\n}\n"),
        "{pins}"
    );
}

/// A chip with two pads for signals.
fn with_padring(edit: impl FnOnce(&mut ProjectManifest)) -> Result<BTreeMap<String, String>> {
    let mut project = sample_project();
    project.pdk = "ihp-sg13g2".into();
    project
        .config
        .insert("verilog_top_params".into(), json!("W=6"));
    let pad = |name: &str, edge: &str, role: &str, signal: Option<&str>| json!({ "instance_name": name, "edge": edge, "order": 0, "role": role, "signal_name": signal });
    let plan = json!({
        "macro_placements": [{ "instance_name": "g_bank[0].u_ram", "macro_name": "ram",
            "x_um": 500, "y_um": 500, "orientation": "N" }],
        "io_pin_groups": [{ "edge": "north", "patterns": ["clk"] }],
        "padring": {
            "enabled": true, "die_width_um": 1500, "die_height_um": 1400, "pad_ring_margin_um": 350,
            "pads": [
                pad("p_vdd", "west", "vdd_core", None), pad("p_vss", "west", "vss_core", None),
                pad("p_vddio", "west", "vdd_io", None), pad("p_vssio", "west", "vss_io", None),
                pad("p_clk", "north", "digital_in", Some("clk")),
                pad("p_q", "east", "digital_out", Some("q")),
            ],
        },
    });
    project.floorplan = Some(serde_json::from_value(plan).unwrap());
    let ram = json!({ "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds" });
    project.macros = vec![serde_json::from_value(ram).unwrap()];
    edit(&mut project);
    let rtl = "module counter #(parameter W = 2) (input clk, output q); endmodule\n";
    let sources = [("src/counter.v".to_string(), rtl.to_string())];
    let schema = OrfsBackend::new().config_schema();
    crate::config::generate(&project, &schema, Some(&sources)).map(|bundle| bundle.files)
}

#[test]
fn a_padring_makes_the_design_a_chip() {
    let files = with_padring(|_| {}).unwrap();
    let mk = &files["config.mk"];
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for line in [
        "export DESIGN_NAME = counter_chip",
        "export DESIGN_NICKNAME = counter",
        "export FOOTPRINT_TCL := $(dir $(lastword $(MAKEFILE_LIST)))padring.tcl",
        "export DIE_AREA = 0 0 1500 1400",
        "export CORE_AREA = 350 350 1150 1050",
    ] {
        assert!(mk.lines().any(|l| words(l) == line), "{line}: {mk}");
    }
    assert!(mk.contains("/counter_chip.v"), "{mk}");
    // The wrapper sets the parameters, and the ring has the pins.
    assert!(!mk.contains("VERILOG_TOP_PARAMS") && !files.contains_key("io_constraints.tcl"));
    let wrapper = words(&files["counter_chip.v"]);
    assert!(wrapper.contains("counter #(.W(6)) u_core ("), "{wrapper}");
    assert!(files["padring.tcl"].contains("p_clk"));
    // Verilog has only `inout` pads, but nothing goes out through that of the clock.
    let sdc = words(&files["constraint.sdc"]);
    assert!(sdc.contains("set clk_port [get_ports {clk_PAD}]"));
    let outputs =
        "set_output_delay [expr { $clk_period * 0.2 }] -clock $clk_name [get_ports {q_PAD}]";
    assert!(sdc.ends_with(outputs), "{sdc}");
    assert!(!sdc.contains("set_input_delay") && !sdc.contains("[all_"));
    let macros = &files["macro_placement.tcl"];
    assert!(macros.contains("{u_core/g_bank[0].u_ram}"), "{macros}");

    // Later steps read the same top module.
    let mut project = sample_project();
    let disabled = with_padring(|p| {
        project = p.clone();
        let plan = p.floorplan.as_mut().unwrap().padring.as_mut().unwrap();
        plan.enabled = false;
    });
    let options = OrfsBackend::new().rtl_options(&project).unwrap();
    assert_eq!(options.top_module.as_deref(), Some("counter_chip"));
    // The fingerprint of LEC has the same file.
    let wrapper = chip_wrapper(&project).unwrap();
    assert_eq!(options.files.last(), Some(&wrapper));
    assert!(mk.contains(&wrapper) && wrapper.ends_with("/counter_chip.v"));
    assert!(options.parameters.is_empty());
    let disabled = disabled.unwrap();
    assert!(!disabled.contains_key("padring.tcl"));
    assert!(!disabled["config.mk"].contains("counter_chip"));
    project
        .floorplan
        .as_mut()
        .unwrap()
        .padring
        .as_mut()
        .unwrap()
        .enabled = false;
    assert_eq!(chip_wrapper(&project), None);
    let options = OrfsBackend::new().rtl_options(&project).unwrap();
    assert_eq!(
        (options.top_module, options.files),
        (None, project.source_files)
    );
}

#[test]
fn padrings_that_cannot_work_are_explained() {
    let error = |edit: fn(&mut ProjectManifest)| {
        let error = with_padring(edit).unwrap_err();
        assert!(matches!(error, CoreError::Config(_)), "{error}");
        error.to_string()
    };
    let narrow = error(|p| {
        let plan = p.floorplan.as_mut().unwrap().padring.as_mut().unwrap();
        plan.pad_ring_margin_um = 260.0;
    });
    assert!(narrow.contains("needs a margin of at least"), "{narrow}");
    let clock = error(|p| {
        p.config.insert("clock_port".into(), json!("clk_i"));
    });
    assert!(clock.contains("no pad of the padring has the clock port 'clk_i'"));
}

#[test]
fn circuits_of_mixed_signal_projects_are_no_rtl() {
    let circuits = ["ana/amp.spice", "ana/amp.sch", "ana/amp.sym"].map(String::from);
    let files = generate(|p| p.source_files.extend(circuits)).unwrap();
    assert_eq!(files, generate(|_| {}).unwrap());
}

#[test]
fn an_empty_floorplan_changes_nothing() {
    let files = generate(|p| p.floorplan = Some(Default::default())).unwrap();
    assert_eq!(files, generate(|_| {}).unwrap());
}

#[test]
fn blocks_for_a_chip_leave_the_highest_straps_to_it() {
    let schema = OrfsBackend::new().config_schema();
    let section = schema.sections.iter().find(|s| s.id == "floorplan");
    let mut fields = section.unwrap().fields.iter();
    let field = fields.find(|field| field.key == "build_as_macro").unwrap();
    assert_eq!(field.label, "Build as Hard Macro");
    assert_eq!(field.default_value, Some(json!(false)));
    assert!(!field.advanced && matches!(field.field_type, ConfigFieldType::Boolean));

    let block = |pdk: &str, more: serde_json::Value| {
        generate(|p| {
            p.pdk = pdk.into();
            p.config.insert("build_as_macro".into(), json!(true));
            p.config.extend(more.as_object().unwrap().clone());
        })
    };
    for (pdk, limit, grid) in [
        (
            "sky130hd",
            "\nexport MAX_ROUTING_LAYER = met4\n",
            "met5 met4",
        ),
        // These platforms set it as well, without a look at whether it is set.
        (
            "sky130hs",
            "\noverride export MAX_ROUTING_LAYER = met4\n",
            "met5 met4",
        ),
        (
            "nangate45",
            "\noverride export MAX_ROUTING_LAYER = metal6\n",
            "metal7 {metal4 metal6}",
        ),
        (
            "gf180",
            "\nexport MAX_ROUTING_LAYER = Metal4\n",
            "Metal5 Metal4",
        ),
        (
            "ihp-sg13g2",
            "\nexport MAX_ROUTING_LAYER = TopMetal1\n",
            "TopMetal2 TopMetal1",
        ),
        ("asap7", "\nexport MAX_ROUTING_LAYER = M5\n", "M6 M5"),
    ] {
        let files = block(pdk, json!({})).unwrap();
        let mk = &files["config.mk"];
        assert!(mk.contains(limit), "{pdk}: {mk}");
        let line = "\nexport PDN_TCL := $(dir $(lastword $(MAKEFILE_LIST)))pdn_macro_block.tcl\n";
        assert!(mk.contains(line), "{pdk}: {mk}");
        let script = &files["pdn_macro_block.tcl"];
        let call = format!("\nopenhighway_block_grid [openhighway_platform_grid] {grid}\n");
        let more = script.split_once(&call).unwrap().1;
        // The wires of the block would be in the way to pins that are two layers below.
        let is_far = pdk == "nangate45";
        assert_eq!(more.contains("{metal4 metal5 metal5 metal6}"), is_far);
        assert_eq!(!more.is_empty(), is_far, "{pdk}: {more}");
    }

    // The settings of the user win.
    let mk = |more| block("sky130hd", more).unwrap()["config.mk"].clone();
    let own = mk(json!({ "max_routing_layer": "met3" }));
    assert!(own.contains("MAX_ROUTING_LAYER = met3\n") && !own.contains("met4"));
    let own = mk(json!({ "extra_mk_vars": { "MAX_ROUTING_LAYER": "met5" } }));
    assert!(own.contains("MAX_ROUTING_LAYER = met5\n") && !own.contains("met4"));
    for own in [
        json!({ "PDN_TCL": "own.tcl" }),
        json!({ "extra_mk_vars": { "PDN_TCL": "own.tcl" } }),
    ] {
        let files = block("sky130hd", own).unwrap();
        assert!(!files.contains_key("pdn_macro_block.tcl"));
        let mk = &files["config.mk"];
        assert_eq!(mk.matches("PDN_TCL").count(), 1, "{mk}");
        assert!(mk.contains("MAX_ROUTING_LAYER = met4\n"), "{mk}");
    }
    let off = block("sky130hd", json!({ "build_as_macro": "false" })).unwrap();
    assert_eq!(off, generate(|_| {}).unwrap());

    // The ring of the platform is on the highest layer, so that there is no need for its space.
    let area = json!({ "die_area": "0 0 200 200", "core_area": "5 5 195 195" });
    let mk = &block("ihp-sg13g2", area).unwrap()["config.mk"];
    assert!(mk.contains("CORE_AREA        = 5 5 195 195\n"), "{mk}");

    let error = block("own_platform", json!({})).unwrap_err().to_string();
    assert!(error.contains("power grid of 'own_platform'"), "{error}");
    let error = with_padring(|p| {
        p.config.insert("build_as_macro".into(), json!(true));
    });
    let error = error.unwrap_err().to_string();
    assert!(error.contains("padring"), "{error}");
}

#[test]
fn blocks_with_macros_leave_the_highest_straps_to_the_chip() {
    for (pdk, grid, straps) in [
        ("sky130hd", "met5 met4", "{met4} {}"),
        ("gf180", "Metal5 Metal4", "{Metal4} {}"),
        (
            "ihp-sg13g2",
            "TopMetal2 TopMetal1",
            "{TopMetal1} {Metal5 2.0 15.0}",
        ),
        (
            "nangate45",
            "metal7 {metal4 metal6}",
            "{metal4 metal5 metal6} {}",
        ),
        ("asap7", "M6 M5", "{M5} {}"),
    ] {
        let files = with_power(|p| {
            p.pdk = pdk.into();
            p.config.insert("build_as_macro".into(), json!(true));
        });
        let files = files.unwrap();
        assert!(!files.contains_key("pdn_macro_block.tcl"));
        assert_eq!(files["config.mk"].matches("export PDN_TCL :=").count(), 1);
        let script = &files["pdn_macros.tcl"];
        let grid = format!("\nopenhighway_block_grid [openhighway_platform_grid] {grid}\n");
        assert!(script.contains(&grid), "{pdk}: {script}");
        assert!(!script.contains("\nsource [openhighway_platform_grid]"));
        let own = format!("\nopenhighway_macro_grid {{ram}} {{vccd1}} {{vssd1}} {straps} ");
        assert!(script.contains(&own), "{pdk}: {script}");
        assert!(script.contains("\nset hint { This block leaves the straps on "));
    }
}

#[test]
fn packaging_recommends_to_build_the_block_for_a_chip() {
    let mut project = sample_project();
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
    assert!(settings.contains("without") && settings.contains("PDN_TCL"));
    project.pdk = "own_platform".into();
    assert!(power::top_straps(&project).is_none());
}

/// Platforms that set the layers themselves only listen to an `override`.
#[test]
fn layers_for_wires_get_through_to_all_platforms() {
    for (pdk, directive) in [("sky130hd", "export"), ("nangate45", "override export")] {
        for settings in [
            json!({ "min_routing_layer": "m2", "max_routing_layer": "m5" }),
            json!({ "extra_mk_vars": { "MIN_ROUTING_LAYER": "m2", "MAX_ROUTING_LAYER": "m5" } }),
        ] {
            let mk = config_mk(pdk, settings).unwrap();
            for line in ["MIN_ROUTING_LAYER = m2", "MAX_ROUTING_LAYER = m5"] {
                assert!(mk.contains(&format!("\n{directive} {line}\n")), "{mk}");
            }
        }
    }
}

#[test]
fn additional_variables_are_easy_to_find() {
    let schema = OrfsBackend::new().config_schema();
    let mut fields = schema.sections.iter().flat_map(|section| &section.fields);
    let field = fields.find(|field| field.key == "extra_mk_vars").unwrap();
    assert!(!field.advanced);
    let text = &field.description;
    assert!(text.contains("JSON object") && text.contains("KEY = value"));
}

/// A project with one macro that is not in the floorplan.
fn with_power(edit: impl FnOnce(&mut ProjectManifest)) -> Result<BTreeMap<String, String>> {
    let ram = json!({
        "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds", "lib_path": "ip/ram.lib",
        "power": { "vdd_pin": "vccd1", "gnd_pin": "vssd1" },
    });
    generate(|p| {
        p.macros = vec![serde_json::from_value(ram).unwrap()];
        edit(p);
    })
}

#[test]
fn macros_are_connected_to_the_power_grid() {
    let files = with_power(|_| {}).unwrap();
    let line = "\nexport PDN_TCL := $(dir $(lastword $(MAKEFILE_LIST)))pdn_macros.tcl\n";
    assert!(files["config.mk"].contains(line), "{}", files["config.mk"]);
    let script = &files["pdn_macros.tcl"];
    let position = |text: &str| {
        let position = script.find(text);
        position.unwrap_or_else(|| panic!("{text}: {script}"))
    };
    // The platform needs the connections, and its grid is the base of those of the macros.
    let steps = [
        "\nset power_net [openhighway_net POWER {VPWR VDD}]\n",
        "\nset ground_net [openhighway_net GROUND {VGND VSS}]\n",
        "\nforeach instance [openhighway_instances {ram}] {\n",
        "add_global_connection -net $power_net -inst_pattern $pattern -pin_pattern {^vccd1$} -power\n",
        "add_global_connection -net $ground_net -inst_pattern $pattern -pin_pattern {^vssd1$} -ground\n",
        "\nglobal_connect\n",
        "\nsource [openhighway_platform_grid]\n",
        "\nopenhighway_macro_grid {ram} {vccd1} {vssd1} {met4 met5} {} {2.0 2.0 2.0 2.0}\n",
    ];
    let positions = steps.map(position);
    assert!(positions.is_sorted(), "{positions:?}: {script}");

    // The memories of IHP have two pins for the same net, and the platform its own name for libraries.
    let files = with_power(|p| {
        p.pdk = "ihp-sg13g2".into();
        let power = p.macros[0].power.as_mut().unwrap();
        (power.vdd_pin, power.gnd_pin) = ("VDD!".into(), " VSS! ".into());
    });
    let files = files.unwrap();
    let script = &files["pdn_macros.tcl"];
    for text in [
        "-pin_pattern {^VDD!$} -power",
        "-pin_pattern {^VDDARRAY!$} -power",
        "-pin_pattern {^VSS!$} -ground",
        "\nopenhighway_macro_grid {ram} {VDD! VDDARRAY!} {VSS!} {TopMetal1 TopMetal2} {Metal5 2.0 15.0} ",
    ] {
        assert!(script.contains(text), "{text}: {script}");
    }
    let mk = &files["config.mk"];
    assert!(
        mk.contains("\nexport ADDITIONAL_TYP_LIBS = ip/ram.lib\n"),
        "{mk}"
    );

    // Layers of other platforms are not known.
    let files = with_power(|p| p.pdk = "own_platform".into()).unwrap();
    let script = &files["pdn_macros.tcl"];
    assert!(script.contains("\nsource [openhighway_platform_grid]\n"));
    assert!(!script.contains("openhighway_macro_grid"), "{script}");
}

#[test]
fn a_power_grid_is_only_generated_if_it_is_needed() {
    let is_generated = |edit: &dyn Fn(&mut ProjectManifest)| {
        let files = with_power(edit).unwrap();
        let is_generated = files.contains_key("pdn_macros.tcl");
        let mk = &files["config.mk"];
        assert_eq!(mk.contains("pdn_macros.tcl"), is_generated, "{mk}");
        is_generated
    };
    let power = |vdd_pin: &str, connect_pdn: bool| {
        let power = json!({ "vdd_pin": vdd_pin, "gnd_pin": "VSS", "connect_pdn": connect_pdn });
        serde_json::from_value(power).unwrap()
    };
    assert!(is_generated(&|_| {}));
    assert!(is_generated(
        &|p| p.macros[0].power = Some(power("VDD", true))
    ));
    assert!(!is_generated(&|p| p.macros[0].power = None));
    assert!(!is_generated(
        &|p| p.macros[0].power = Some(power("VDD", false))
    ));
    assert!(!is_generated(
        &|p| p.macros[0].power = Some(power(" ", true))
    ));
    let own = json!({ "PDN_TCL": "scripts/pdn.tcl" });
    let files = with_power(|p| {
        p.config.insert("extra_mk_vars".into(), own);
    });
    let files = files.unwrap();
    assert!(!files.contains_key("pdn_macros.tcl"));
    assert!(files["config.mk"].contains("PDN_TCL = scripts/pdn.tcl\n"));
    let files = with_power(|p| {
        p.config.insert("PDN_TCL".into(), json!("scripts/pdn.tcl"));
    });
    let files = files.unwrap();
    assert!(!files.contains_key("pdn_macros.tcl"));
    assert!(files["config.mk"].contains("export PDN_TCL = scripts/pdn.tcl\n"));
}

#[test]
fn rejects_unsafe_power_pins() {
    for pin in [
        "VDD} ; exec rm {b",
        "[exec id]",
        "$(shell id)",
        "VDD\nVSS",
        "VDD VSS",
        ".*",
        "-power",
    ] {
        for is_power in [true, false] {
            let error = with_power(|p| {
                let power = p.macros[0].power.as_mut().unwrap();
                let name = if is_power {
                    &mut power.vdd_pin
                } else {
                    &mut power.gnd_pin
                };
                *name = pin.into();
            });
            assert!(
                matches!(error, Err(CoreError::Config(_))),
                "{pin}: {error:?}"
            );
        }
    }
}

#[test]
fn rejects_unsafe_floorplans() {
    for (path, value) in [
        (
            "/macro_placements/0/instance_name",
            json!("a} ; exec rm {b"),
        ),
        ("/macro_placements/0/instance_name", json!("$(shell id)")),
        ("/macro_placements/0/macro_name", json!("other")),
        ("/macro_placements/0/orientation", json!("R45")),
        ("/macro_placements/0/halo_um", json!([-1, 0, 0, 0])),
        ("/io_pin_groups/0/patterns/0", json!("a} ; exec rm {b")),
        ("/io_pin_groups/0/patterns/0", json!("(")),
        ("/die_area_um", json!([0, 0, 0, 0])),
    ] {
        let edit = |plan: &mut Value| *plan.pointer_mut(path).unwrap() = value.clone();
        let error = with_floorplan(edit);
        assert!(
            matches!(error, Err(CoreError::Config(_))),
            "{path} {value}: {error:?}"
        );
    }
    for path in ["/etc/a b.lef", "../ram.lef", "ip/$(shell id).lef"] {
        let error = generate(|p| {
            let ram = json!({ "name": "ram", "lef_path": path, "gds_path": "" });
            p.macros = vec![serde_json::from_value(ram).unwrap()];
        });
        assert!(
            matches!(error, Err(CoreError::Config(_))),
            "{path}: {error:?}"
        );
    }
}

fn config_mk(pdk: &str, settings: Value) -> Result<String> {
    let files = generate(|p| {
        p.pdk = pdk.into();
        p.config.extend(settings.as_object().unwrap().clone());
    })?;
    Ok(files["config.mk"].clone())
}

#[test]
fn advanced_settings_become_makefile_variables() {
    let default = config_mk("sky130hd", json!({})).unwrap();
    let advanced = json!({
        "verilog_top_params": " WIDTH=32  INIT=8'hFF ",
        "verilog_defines": "SYNTHESIS -DDEPTH=16",
        "synth_hierarchical": "true",
        "core_aspect_ratio": 1.5,
        "core_margin": "2.5",
        "min_routing_layer": "met1",
        "max_routing_layer": "met4",
        "routing_layer_adjustment": 0.3,
        "tns_end_percent": "50",
        "setup_slack_margin": 0.15,
        "hold_slack_margin": 0.05,
    });
    let mk = config_mk("sky130hd", advanced.clone()).unwrap();
    for line in [
        "VERILOG_TOP_PARAMS = WIDTH 32 INIT 8'hFF",
        "VERILOG_DEFINES = -DSYNTHESIS -DDEPTH=16",
        "SYNTH_HIERARCHICAL = 1",
        "CORE_ASPECT_RATIO = 1.5",
        "CORE_MARGIN = 2.5",
        "MIN_ROUTING_LAYER = met1",
        "MAX_ROUTING_LAYER = met4",
        "ROUTING_LAYER_ADJUSTMENT = 0.3",
        "TNS_END_PERCENT = 50",
        "SETUP_SLACK_MARGIN = 0.15",
        "HOLD_SLACK_MARGIN = 0.05",
    ] {
        assert!(mk.contains(&format!("\nexport {line}\n")), "{line}\n{mk}");
        // Unset settings are left to ORFS.
        let name = line.split(' ').next().unwrap();
        assert!(!default.contains(name), "{name}\n{default}");
    }

    let mk = config_mk("asap7", advanced.clone()).unwrap();
    assert!(mk.contains("SETUP_SLACK_MARGIN = 150\n") && mk.contains("HOLD_SLACK_MARGIN = 50\n"));

    // Both only matter for an area that ORFS calculates.
    let mut fixed = advanced;
    fixed["die_area"] = json!("0 0 800 800");
    fixed["core_area"] = json!("20 20 780 780");
    let mk = config_mk("sky130hd", fixed).unwrap();
    assert!(!mk.contains("CORE_ASPECT_RATIO") && !mk.contains("CORE_MARGIN"));
}

#[test]
fn a_custom_sdc_file_replaces_the_generated_one() {
    let files = generate(|p| {
        p.config
            .insert("custom_sdc_file".into(), json!("constraints/top.sdc"));
    });
    let files = files.unwrap();
    assert!(files["config.mk"].contains("\nexport SDC_FILE = constraints/top.sdc\n"));
    assert_eq!(files["config.mk"].matches("SDC_FILE").count(), 1);
    assert_eq!(files.keys().collect::<Vec<_>>(), ["config.mk"]);

    let mut project = sample_project();
    project
        .config
        .insert("custom_sdc_file".into(), json!("constraints/top.sdc"));
    let inputs = config::input_files(&project, &OrfsBackend::new().config_schema());
    assert_eq!(inputs.unwrap(), ["src/counter.v", "constraints/top.sdc"]);

    let empty = generate(|p| {
        p.config.insert("custom_sdc_file".into(), json!(" "));
    });
    assert!(empty.unwrap().contains_key("constraint.sdc"));
}

#[test]
fn scripts_of_the_user_are_files_with_an_extension() {
    let schema = OrfsBackend::new().config_schema();
    let fields = || schema.sections.iter().flat_map(|section| &section.fields);
    for (key, extension) in [
        ("custom_sdc_file", "sdc"),
        ("PDN_TCL", "tcl"),
        ("FOOTPRINT_TCL", "tcl"),
    ] {
        let field = fields().find(|field| field.key == key).unwrap();
        let wanted = json!({ "type": "file_path", "extensions": [extension] });
        assert_eq!(json!(field.field_type), wanted, "{key}");
    }

    let mut project = sample_project();
    let config = json!({ "PDN_TCL": "tcl/pdn.tcl", "FOOTPRINT_TCL": "tcl/pads.tcl" });
    project.config.extend(config.as_object().unwrap().clone());
    let mk = &config::generate(&project, &schema, None).unwrap().files["config.mk"];
    assert!(mk.contains("\nexport PDN_TCL = tcl/pdn.tcl\nexport FOOTPRINT_TCL = tcl/pads.tcl\n"));
    assert_eq!(
        config::input_files(&project, &schema).unwrap(),
        ["src/counter.v", "tcl/pdn.tcl", "tcl/pads.tcl"]
    );
}

#[test]
fn extra_variables_come_last() {
    let extra = json!({
        "extra_mk_vars": {
            "PLACE_DENSITY": "0.7",
            "GPL_TIMING_DRIVEN": true,
            "CTS_CLUSTER_SIZE": 30,
            "FASTROUTE_TCL": "tcl/fastroute.tcl",
            "SKIP_LAST_GASP": "",
        }
    });
    let mk = config_mk("sky130hd", extra).unwrap();
    let (_, extra) = mk.split_once("# Additional variables").unwrap();
    let lines: Vec<_> = extra.lines().skip(1).collect();
    assert_eq!(
        lines,
        [
            "export CTS_CLUSTER_SIZE = 30",
            "export FASTROUTE_TCL = tcl/fastroute.tcl",
            "export GPL_TIMING_DRIVEN = 1",
            "export PLACE_DENSITY = 0.7",
            "export SKIP_LAST_GASP =",
        ]
    );
    for unset in [json!(null), json!({})] {
        let mk = config_mk("sky130hd", json!({ "extra_mk_vars": unset })).unwrap();
        assert!(!mk.contains("Additional"));
    }
}

#[test]
fn rejects_unsafe_advanced_settings() {
    let refused = [
        json!({"verilog_top_params": "WIDTH"}),
        json!({"verilog_top_params": "WIDTH=$(shell id)"}),
        json!({"verilog_top_params": "W;id=1"}),
        json!({"verilog_defines": "A=`id`"}),
        json!({"verilog_defines": "A=\"x"}),
        json!({"verilog_defines": "1A"}),
        json!({"custom_sdc_file": "../secret.sdc"}),
        json!({"custom_sdc_file": "/etc/top.sdc"}),
        json!({"custom_sdc_file": "top.tcl"}),
        json!({"custom_sdc_file": "a b.sdc"}),
        json!({"PDN_TCL": "../pdn.tcl"}),
        json!({"PDN_TCL": "pdn.sdc"}),
        json!({"FOOTPRINT_TCL": "/etc/pads.tcl"}),
        json!({"FOOTPRINT_TCL": "$(X).tcl"}),
        json!({"core_aspect_ratio": 6}),
        json!({"core_margin": -1}),
        json!({"min_routing_layer": "met1 met2"}),
        json!({"max_routing_layer": "$(X)"}),
        json!({"routing_layer_adjustment": 0.96}),
        json!({"tns_end_percent": 101}),
        json!({"tns_end_percent": 1.5}),
        json!({"setup_slack_margin": 51}),
        json!({"extra_mk_vars": "A = 1"}),
        json!({"extra_mk_vars": {"lower": "1"}}),
        json!({"extra_mk_vars": {"A B": "1"}}),
        json!({"extra_mk_vars": {"A": "$(shell id)"}}),
        json!({"extra_mk_vars": {"A": "`id`"}}),
        json!({"extra_mk_vars": {"A": "1\nall: ; id"}}),
        json!({"extra_mk_vars": {"A": "1; id"}}),
        json!({"extra_mk_vars": {"A": "1 # comment"}}),
        json!({"extra_mk_vars": {"A": ["1"]}}),
        json!({"extra_mk_vars": {"DESIGN_NAME": "other"}}),
        json!({"extra_mk_vars": {"SHELL": "/bin/id"}}),
        json!({"extra_mk_vars": {"OPENROAD_EXE": "/bin/id"}}),
        json!({"extra_mk_vars": {"RUN_CMD": "id"}}),
    ];
    for settings in refused {
        let result = config_mk("sky130hd", settings.clone());
        assert!(matches!(result, Err(CoreError::Config(_))), "{settings}");
    }
}

#[test]
fn asap7_constraints_are_in_picoseconds() {
    let files = generate(|p| {
        p.pdk = "asap7".into();
        p.config.insert("clock_period_ns".into(), json!(0.31));
    })
    .unwrap();
    assert!(files["constraint.sdc"].contains("set clk_period 310.000"));
}

#[test]
fn rejects_invalid_or_unsafe_settings() {
    type Edit = fn(&mut ProjectManifest);
    let cases: &[(&str, Edit)] = &[
        ("make function", |p| {
            p.source_files = vec!["$(shell id)".into()]
        }),
        ("second makefile line", |p| {
            p.source_files = vec!["a.v\nall:;id".into()]
        }),
        ("no sources", |p| p.source_files.clear()),
        ("top module", |p| p.top_module = "a b".into()),
        ("pdk traversal", |p| p.pdk = "../x".into()),
        ("tcl command", |p| {
            p.config
                .insert("clock_port".into(), json!("clk} [exec id] {"));
        }),
        ("not a number", |p| {
            p.config.insert("clock_period_ns".into(), json!("fast"));
        }),
        ("out of range", |p| {
            p.config.insert("clock_period_ns".into(), json!(0));
        }),
        ("make function in an area", |p| {
            p.config
                .insert("die_area".into(), json!("0 0 $(shell id) 9"));
        }),
        ("unknown frontend", |p| {
            p.config.insert("hdl_frontend".into(), json!("verific"));
        }),
        ("unknown option", |p| {
            p.config.insert("abc_area".into(), json!("both"));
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
fn work_dir_is_a_single_safe_path_component() {
    let dir = |id: &str| {
        let mut project = sample_project();
        project.id = id.into();
        work_dir(&project)
    };
    assert_eq!(dir("proj-1"), ".openhighway-work/proj-1");
    for id in ["../../etc", "a b", "프로젝트", ""] {
        let slug = dir(id);
        let slug = slug.strip_prefix(".openhighway-work/").unwrap();
        assert!(!slug.contains(['/', '.', ' ']), "{slug}");
    }
    assert_ne!(dir("a b"), dir("a_b"));
    assert_ne!(dir("a b"), dir("a/b"));
}

#[test]
fn builds_valid_six_stage_dag() {
    let backend = OrfsBackend::new();
    let graph = backend.build_flow_graph(&sample_project()).unwrap();
    let waves = graph.execution_waves().unwrap();
    assert_eq!(waves.len(), 6);
    assert_eq!(
        graph.subgraph_to("place").unwrap(),
        vec!["synth", "floorplan", "place"]
    );
}

/// The fixtures come from a real `gcd`/sky130hd run of the `openroad/orfs` image.
#[test]
fn parses_metadata_of_a_real_run() {
    for name in ["metadata.json", "metadata-base-ok.json"] {
        let metrics = OrfsBackend::new()
            .parse_metrics(&reports(&[(name, METADATA)]))
            .unwrap();
        let m = metrics.digital.unwrap();
        assert_eq!(m.die_area_um2, Some(7075.33));
        assert_eq!(m.instance_count, Some(955));
        assert_eq!(m.wns_ns, Some(-2.1134));
        assert_eq!(m.tns_ns, Some(-81.6926));
        assert_eq!(m.hold_wns_ns, Some(0.490129));
        assert_eq!(m.fmax_mhz, Some(311.197));
        assert_eq!(m.total_wirelength_um, Some(7806.0));
        assert_eq!(m.drc_violations, Some(0));
        assert_eq!(m.antenna_violations, Some(0));
        assert!((m.total_power_mw.unwrap() - 4.48105).abs() < 1e-9);
        assert!((m.utilization_pct.unwrap() - 69.0629).abs() < 1e-9);
    }
}

/// Names and values are those of a design with two clocks on sky130hd.
#[test]
fn the_slowest_clock_limits_the_design() {
    let fmax = |metadata: serde_json::Value, node: &str| {
        let raw = reports(&[("metadata.json", &metadata.to_string())]);
        let metrics = reports::run_metrics(&raw, node).unwrap().digital;
        metrics.unwrap().fmax_mhz
    };
    let metadata = json!({
        "cts__timing__fmax": 1145740000.0,
        "cts__timing__fmax__clock__fast": 1145740000.0,
        "cts__timing__fmax__clock__slow": 228170000.0,
        "finish__timing__fmax": 1144360000.0,
        "finish__timing__fmax__clock__fast": 1144360000.0,
        "finish__timing__fmax__clock__slow": 228925000.0,
        // Without a path, there is no frequency.
        "finish__timing__fmax__clock__idle": 0.0,
        "finish__timing__fmax__clock__other": "N/A",
    });
    assert_eq!(fmax(metadata.clone(), "finish"), Some(228.925));
    assert_eq!(fmax(metadata, "cts"), Some(228.17));
    let metadata = json!({
        "finish__timing__fmax": 3.447e8,
        "finish__timing__fmax__clock:clk_a": 3.447e8,
        "finish__timing__fmax__clock:clk_b": 1.342e8,
    });
    assert_eq!(fmax(metadata, "finish"), Some(134.2));
    // Earlier versions of ORFS do not tell the clocks.
    let metadata = json!({ "finish__timing__fmax": 3.0e8 });
    assert_eq!(fmax(metadata, "finish"), Some(300.0));
}

/// Values and lines are those of an 8-bit counter whose settings have `clkk` as its clock port.
#[test]
fn a_missing_clock_leaves_no_timing() {
    const WARNING: &str =
        "Configured clock port 'clkk' was not found — timing metrics are unconstrained";
    let metadata = |slack: f64| {
        json!({
            "constraints__clocks__count": 1,
            "synth__design__instance__count__stdcell": 23,
            "floorplan__design__instance__count__stdcell": 23,
            "floorplan__design__instance__count__class__sequential_cell": 8,
            "floorplan__timing__setup__ws": slack,
            "floorplan__timing__setup__tns": 0,
            "floorplan__timing__fmax": 419795000.0,
            "finish__design__die__area": 3387.7,
            "finish__timing__setup__ws": slack,
            "finish__timing__setup__tns": 0,
            "finish__timing__fmax": 372950000.0,
        })
        .to_string()
    };
    let mut project = sample_project();
    let sdc = |project: &ProjectManifest| {
        let mut files = OrfsBackend::new().generate_config(project).unwrap().files;
        files.remove("constraint.sdc").unwrap_or_default()
    };
    let good = sdc(&project);
    project.config.insert("clock_port".into(), json!("clkk"));
    let wrong = sdc(&project);
    let logs = "logs/1_synth.log:port 'clkk' not found\n\
                logs/2_1_floorplan.log:There are 8 unclocked register";
    let run = |metadata: &str, sdc: &str, problems: &str, node: &str| {
        let raw = reports(&[
            ("metadata.json", metadata),
            ("constraint.sdc", sdc),
            ("openhighway_clocks.txt", problems),
        ]);
        let metrics = reports::run_metrics(&raw, node).unwrap();
        let warning = metrics.extra.get("clock_warning");
        let warning = warning.map(|text| text.as_str().unwrap().to_string());
        (metrics.digital.unwrap(), warning)
    };
    // Paths between ports can still meet the constraints of the virtual clock.
    for slack in [1e39, 5.2] {
        for node in ["synth", "floorplan", "finish"] {
            let (digital, warning) = run(&metadata(slack), &wrong, logs, node);
            assert_eq!(warning.as_deref(), Some(WARNING), "{node}");
            assert_eq!((digital.fmax_mhz, digital.wns_ns), (None, None));
            assert_eq!((digital.tns_ns, digital.hold_wns_ns), (None, None));
        }
    }
    let (digital, _) = run(&metadata(1e39), &wrong, logs, "finish");
    assert_eq!(digital.die_area_um2, Some(3387.7));

    let (digital, warning) = run(&metadata(5.2), &good, "", "finish");
    assert_eq!(
        (digital.fmax_mhz, digital.wns_ns),
        (Some(372.95), Some(5.2))
    );
    assert_eq!(warning, None);
    // Constraints of the user that do not define any clock.
    let none = metadata(1e39).replace("count\":1", "count\":0");
    let (digital, warning) = run(&none, "", "", "finish");
    let expected = "No clock is defined — timing metrics are unconstrained";
    assert_eq!(
        (digital.fmax_mhz, warning.as_deref()),
        (None, Some(expected))
    );
}

#[test]
fn partial_runs_ignore_leftovers_of_later_stages() {
    let raw = reports(&[("metadata.json", METADATA)]);
    let at = |node| reports::run_metrics(&raw, node).unwrap().digital.unwrap();
    let synth = at("synth");
    assert_eq!(synth.instance_count, Some(267));
    assert_eq!((synth.wns_ns, synth.die_area_um2), (None, None));
    let place = at("place");
    assert_eq!(place.wns_ns, Some(-2.11979));
    assert_eq!(place.drc_violations, None);
    assert_eq!(at("route").wns_ns, Some(-2.13815));
}

#[test]
fn fill_and_tap_cells_are_no_instances_of_the_design() {
    let metadata = json!({
        "synth__design__instance__count": 60, "floorplan__design__instance__count": 60,
        "detailedplace__design__instance__count": 94, "cts__design__instance__count": 98,
        "finish__design__instance__count": 256, "finish__design__instance__count__stdcell": 98,
        "finish__design__instance__count__class__fill_cell": 158,
        "finish__design__instance__count__class__tap_cell": 16,
        "finish__design__instance__count__class__sequential_cell": 22,
    });
    let log =
        "OpenROAD\n[INFO TAP-0004] Inserted 2 endcaps.\n[INFO TAP-0005] Inserted 14 tapcells.\n";
    let metadata = metadata.to_string();
    let raw = reports(&[
        ("metadata.json", &metadata),
        ("2_3_floorplan_tapcell.log", log),
    ]);
    let counts = |node| {
        let metrics = reports::run_metrics(&raw, node).unwrap();
        let details = &metrics.extra[INSTANCE_COUNTS_KEY];
        let logic = metrics.digital.unwrap().instance_count;
        assert_eq!(details["logic"].as_u64(), logic);
        (logic.unwrap(), details["physical"].clone())
    };
    assert_eq!(counts("synth"), (60, json!({})));
    assert_eq!(counts("floorplan"), (60, json!({})));
    assert_eq!(counts("place"), (78, json!({ "tap_cell": 16 })));
    assert_eq!(counts("route"), (82, json!({ "tap_cell": 16 })));
    let last = json!({ "fill_cell": 158, "tap_cell": 16 });
    assert_eq!(counts("finish"), (82, last));
}

#[test]
fn synthesis_tells_the_area_and_the_flip_flops() {
    let stat = include_str!("../../openhighway-reports/src/fixtures/orfs_synth_stat.txt");
    let metrics = |metadata: &str, node| {
        let raw = reports(&[("metadata.json", metadata), ("synth_stat.txt", stat)]);
        reports::run_metrics(&raw, node).unwrap().digital.unwrap()
    };
    let numbers = |m: DigitalMetrics| (m.synth_area_um2, m.instance_count, m.sequential_count);
    // This version of ORFS did not tell the area.
    let known = (Some(5749.264), Some(267), Some(88));
    assert_eq!(numbers(metrics(METADATA, "synth")), known);
    // The area is still that of the synthesis at the end.
    assert_eq!(numbers(metrics(METADATA, "finish")).0, known.0);
    // Other versions of ORFS have fewer or other metrics.
    assert_eq!(
        numbers(metrics("{}", "synth")),
        (Some(5749.264), Some(393), Some(88))
    );
    let other = r#"{"synth__design__instance__area": 7.5, "synth__design__instance__count__stdcell": 3,
        "synth__design__instance__count__seq": 2}"#;
    assert_eq!(
        numbers(metrics(other, "synth")),
        (Some(7.5), Some(3), Some(2))
    );
}

#[test]
fn converts_time_units_and_drops_unconstrained_slack() {
    let wns = |metadata: Value| {
        OrfsBackend::new()
            .parse_metrics(&reports(&[("metadata.json", &metadata.to_string())]))
            .unwrap()
            .digital
            .unwrap()
            .wns_ns
    };
    let ps = json!({"run__flow__platform__time_units": "1ps", "finish__timing__setup__ws": -50.0});
    assert!((wns(ps).unwrap() + 0.05).abs() < 1e-12);
    let asap7 = json!({"run__flow__platform": "asap7", "finish__timing__setup__ws": -50.0});
    assert!((wns(asap7).unwrap() + 0.05).abs() < 1e-12);
    assert_eq!(wns(json!({"finish__timing__setup__ws": 1e30})), None);
    assert_eq!(wns(json!({"finish__timing__setup__ws": "ERR"})), None);
}

#[test]
fn turns_route_violations_into_markers() {
    let metrics = OrfsBackend::new()
        .parse_metrics(&reports(&[("5_route_drc.rpt", ROUTE_DRC_RPT)]))
        .unwrap();
    let markers = markers(&metrics);
    assert_eq!(markers.len(), 7);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(7));
    assert_eq!(markers[0].kind, OverlayKind::DrcViolation);
    assert_eq!(markers[0].label, "Short (met1)");
    assert_eq!(markers[0].bounds_um, [5.68, 36.82, 5.82, 36.96]);
    assert_eq!(markers[0].details.as_deref(), Some("net:_138_ net:net41"));
    assert_eq!(markers[6].label, "Cut Short (via3)");
}

#[test]
fn caps_markers_but_counts_all_violations() {
    let one = "violation type: Short\n\tsrcs: net:a\n\tbbox = (1, 1) - (2, 2) on Layer met1\n";
    let metrics = OrfsBackend::new()
        .parse_metrics(&reports(&[("5_route_drc.rpt", &one.repeat(5000))]))
        .unwrap();
    assert_eq!(markers(&metrics).len(), 2000);
    assert_eq!(metrics.digital.unwrap().drc_violations, Some(5000));
}

#[test]
fn places_timing_markers_using_the_def() {
    let raw = reports(&[
        ("metadata.json", METADATA),
        ("6_finish.rpt", FINISH_RPT),
        ("6_final.def", FINAL_DEF),
    ]);
    let markers = markers(&OrfsBackend::new().parse_metrics(&raw).unwrap());
    let setup = markers
        .iter()
        .find(|m| m.label.starts_with("Setup"))
        .unwrap();
    assert_eq!(setup.kind, OverlayKind::TimingPath);
    assert!(
        setup.label.contains("dpath.b_reg.out[0]$_DFFE_PP_ → "),
        "{}",
        setup.label
    );
    let [x1, y1, x2, y2] = setup.bounds_um;
    // Inside the 84.115 um die, and spanning more than one cell.
    assert!(
        x1 > 0.0 && y1 > 0.0 && x2 < 84.115 && y2 < 84.115,
        "{:?}",
        setup.bounds_um
    );
    assert!(x2 - x1 > 10.0 && y2 - y1 > 10.0, "{:?}", setup.bounds_um);
}

/// Full runs through `RunManager` and `LocalRuntime` against a stand-in ORFS makefile.
#[cfg(unix)]
mod flow {
    use super::*;
    use openhighway_core::{
        AppEvent, DesignReport, FlowResumeOptions, LogLine, NodeStatus, RunRecord,
    };
    use openhighway_executor::{ExecutableBackend, RunManager};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    struct Workspace(PathBuf);

    impl Workspace {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("openhighway-orfs-{}-{name}", std::process::id()));
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("src/counter.v"), "module counter; endmodule").unwrap();
            Self(dir)
        }

        /// Which stages ran, with their utilization, and when results were discarded.
        fn history(&self) -> Vec<String> {
            let path = self.0.join(".openhighway-work/proj-1/history");
            let text = std::fs::read_to_string(path).unwrap_or_default();
            text.lines().map(String::from).collect()
        }
    }

    impl Drop for Workspace {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Finished {
        record: RunRecord,
        statuses: BTreeMap<String, NodeStatus>,
        logs: Vec<LogLine>,
        metric_updates: usize,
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

    async fn run(ws: &Workspace, project: ProjectManifest, target: Option<&str>) -> Finished {
        let options = FlowResumeOptions::default();
        run_from(ws, project, target, options).await.unwrap()
    }

    async fn run_from(
        ws: &Workspace,
        project: ProjectManifest,
        target: Option<&str>,
        options: FlowResumeOptions,
    ) -> Result<Finished> {
        let backend: Arc<dyn ExecutableBackend> = Arc::new(OrfsBackend::new());
        let manager = RunManager::new(ws.0.clone(), [backend]);
        let mut events = manager.subscribe();
        manager.resume_run(project, target.map(String::from), options)?;
        let (mut statuses, mut logs, mut metric_updates) = (BTreeMap::new(), vec![], 0);
        let mut left = vec![];
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), events.next())
                .await
                .expect("run timed out")
                .unwrap();
            match event {
                AppEvent::RunStarted { graph, .. } => left = artifacts(&graph),
                AppEvent::NodeStatusChanged {
                    node_id, status, ..
                } => {
                    statuses.insert(node_id, status);
                }
                AppEvent::LogBatch { lines, .. } => logs.extend(lines),
                AppEvent::RunMetricsUpdated { .. } => metric_updates += 1,
                AppEvent::RunFinished { record } => {
                    return Ok(Finished {
                        record,
                        statuses,
                        logs,
                        metric_updates,
                        artifacts: left,
                    });
                }
                _ => {}
            }
        }
    }

    fn project() -> ProjectManifest {
        let orfs = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures/fake-orfs");
        ProjectManifest {
            // The ORFS checkout itself; the `flow` directory inside is found automatically.
            target: ExecutionTargetConfig::Local {
                tool_root: Some(orfs.display().to_string()),
            },
            ..sample_project()
        }
    }

    #[tokio::test]
    async fn full_flow_reports_metrics_and_markers() {
        let ws = Workspace::new("full");
        let done = run(&ws, project(), None).await;
        let log = || done.logs.iter().map(|l| &l.text).collect::<Vec<_>>();
        assert!(done.record.succeeded, "{:#?}", log());
        assert_eq!(done.statuses["synth"], NodeStatus::Succeeded);
        // The sample report has negative slack.
        assert_eq!(done.statuses["finish"], NodeStatus::SucceededWithWarnings);
        assert_eq!(done.metric_updates, 6);
        let left = [
            "synth odb 1_synth.odb",
            "synth sdc 1_synth.sdc",
            "floorplan def 2_floorplan.def",
            "floorplan odb 2_floorplan.odb",
            "place def 3_place.def",
            "place odb 3_place.odb",
            "cts def 4_cts.def",
            "cts odb 4_cts.odb",
            "route drc_report 5_route_drc.rpt",
            "finish gdsii 6_final.gds",
            "finish def 6_final.def",
            "finish odb 6_final.odb",
            "finish timing_report 6_finish.rpt",
            "finish timing_report 6_openhighway_timing.rpt",
            "finish metrics_json metadata.json",
        ];
        assert_eq!(done.artifacts, left);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text == "ran synth util=45" && l.node_id.as_deref() == Some("synth"))
        );

        // The equivalence check reads that log.
        let work = work_dir(&project());
        let flags = std::fs::read_to_string(ws.0.join(&work).join("yosys_flags")).unwrap();
        let logs = format!("./{work}/logs/sky130hd/counter/base");
        assert_eq!(flags.trim(), format!("-v 3 -l {logs}/1_2_yosys.txt"));

        let metrics = &done.record.metrics;
        assert_eq!(metrics.digital.as_ref().unwrap().wns_ns, Some(-2.1134));
        let kinds: Vec<_> = markers(metrics).iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&OverlayKind::DrcViolation));
        assert!(kinds.contains(&OverlayKind::TimingPath));

        // The viewer opens the layout by this path and expects the markers next to it.
        let layout = metrics.extra[LAYOUT_DOCUMENT_KEY].as_str().unwrap();
        assert!(ws.0.join(layout).is_file());
        let saved = std::fs::read(ws.0.join(format!("{layout}.markers.json"))).unwrap();
        let saved: Vec<OverlayMarker> = serde_json::from_slice(&saved).unwrap();
        assert_eq!(saved.len(), kinds.len());
    }

    #[tokio::test]
    async fn the_design_report_covers_what_ran() {
        let ws = Workspace::new("report");
        let report = || openhighway_reports::design_report(&ws.0, "proj-1").unwrap();
        assert!(report().critical_paths.is_empty());
        let done = run(&ws, project(), None).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let reports = ws.0.join(format!(
            ".openhighway-work/proj-1/reports/sky130hd/{}/base",
            project().top_module
        ));
        assert!(
            reports
                .join(openhighway_reports::ORFS_TIMING_REPORT)
                .is_file()
        );
        let report = report();
        assert_eq!(report.backend_id, "orfs");
        assert_eq!(report.stage.as_deref(), Some("finish"));
        assert_eq!(report.critical_paths[0].path_type, "setup");
    }

    #[tokio::test]
    async fn stages_leave_layouts_for_the_viewer() {
        let ws = Workspace::new("stages");
        let done = run(&ws, project(), None).await;
        assert!(done.record.succeeded, "{:#?}", done.logs);
        let results = ws.0.join(format!(
            ".openhighway-work/proj-1/results/{}/{}/base",
            done.record.pdk,
            project().top_module
        ));
        let read = |file: &str| std::fs::read_to_string(results.join(file)).unwrap();
        assert_eq!(read("2_floorplan.def"), "floorplan database\n");
        assert_eq!(read("3_place.def"), "place database\n");
        assert_eq!(read("4_cts.def"), "cts database\n");
        assert_eq!(read("4_cts.def.cells"), "MACRO cell\n");
        // Written by the flow itself, which must not find it changed.
        assert_eq!(read("6_final.def"), FINAL_DEF);
        assert_eq!(read("6_final.def.cells"), "MACRO cell\n");
        // This one has no database, which is not a problem of the stage.
        assert!(!results.join("5_route.def").exists());
        assert_eq!(done.statuses["cts"], NodeStatus::Succeeded);
    }

    #[tokio::test]
    async fn results_are_copied_to_the_outputs_of_the_run() {
        let ws = Workspace::new("outputs");
        let outputs = |record: &RunRecord| -> Vec<String> {
            let dir = ws.0.join("outputs").join(&record.run_id);
            let files = std::fs::read_dir(dir).unwrap();
            let names = files.map(|f| f.unwrap().file_name().into_string().unwrap());
            let mut names: Vec<String> = names.collect();
            names.sort();
            names
        };
        let finished = run(&ws, project(), None).await;
        let all = outputs(&finished.record);
        for name in [
            "6_final.gds",
            "6_final.def",
            "6_final.def.cells",
            "metadata.json",
        ] {
            assert!(all.iter().any(|n| n == name), "{name} is not in {all:?}");
        }
        let last = finished.logs.last().unwrap();
        assert!(
            last.text
                .contains(&format!("outputs/{}", finished.record.run_id))
        );

        // The final layout is still there, but it is not a result of this run.
        let partial = run(&ws, project(), Some("place")).await;
        let some = outputs(&partial.record);
        assert!(some.iter().any(|n| n == "3_place.def"), "{some:?}");
        assert!(!some.iter().any(|n| n.starts_with("6_")), "{some:?}");
    }

    #[tokio::test]
    async fn runs_keep_their_settings_and_layouts() {
        let ws = Workspace::new("snapshots");
        let read = |path: &str| std::fs::read_to_string(ws.0.join(path)).unwrap();
        let first = run(&ws, project(), None).await.record;
        assert!(first.succeeded);
        assert_eq!(first.config_snapshot, Some(project().config));
        assert_eq!(first.target_node_id, None);
        let now = openhighway_workspace::sources_fingerprint(&ws.0, &project()).unwrap();
        assert_eq!(first.sources_fingerprint, Some(now));
        let report = |record: &RunRecord| {
            let path = record.report_snapshot_path.clone().unwrap();
            let own = format!(
                ".openhighway-work/proj-1/runs/{}/report.json",
                record.run_id
            );
            assert_eq!(path, own);
            let kept = serde_json::from_str::<DesignReport>(&read(&path)).unwrap();
            let run_id = Some(record.run_id.as_str());
            let served = openhighway_reports::run_report(&ws.0, "proj-1", run_id).unwrap();
            assert_eq!(json!(served), json!(kept));
            kept
        };
        let finished = report(&first);
        assert_eq!(finished.stage.as_deref(), Some("finish"));
        assert_eq!(
            (&*finished.project_id, finished.critical_paths.is_empty()),
            ("proj-1", false)
        );
        let snapshot = first.layout_snapshot_path.clone().unwrap();
        let dir = format!(".openhighway-work/proj-1/runs/{}", first.run_id);
        assert_eq!(snapshot, format!("{dir}/6_final.gds"));
        assert!(ws.0.join(format!("{snapshot}.markers.json")).is_file());
        let layout = read(&snapshot);

        // The same inputs again, but only a part of the flow.
        let partial = run(&ws, project(), Some("place")).await.record;
        assert_eq!(partial.target_node_id.as_deref(), Some("place"));
        assert_eq!(partial.sources_fingerprint, first.sources_fingerprint);
        // There is one of the last stage, which this run has not reached.
        assert_eq!(partial.report_snapshot_path, None);
        let placed = partial.layout_snapshot_path.unwrap();
        assert!(placed.ends_with(&format!("{}/3_place.def", partial.run_id)));
        assert_eq!(read(&placed), "place database\n");
        assert_eq!(read(&format!("{placed}.cells")), "MACRO cell\n");

        // Tools may write into the existing files.
        let results = format!(
            ".openhighway-work/proj-1/results/{}/{}/base",
            first.pdk,
            project().top_module
        );
        for file in ["6_final.gds", "3_place.def"] {
            std::fs::write(ws.0.join(&results).join(file), "of the next run").unwrap();
        }
        assert_eq!(read(&snapshot), layout);
        assert_eq!(read(&placed), "place database\n");

        let mut changed = project();
        let utilization = changed.config.insert("core_utilization".into(), json!(51));
        assert_ne!(utilization, Some(json!(51)));
        // There is no layout after the synthesis.
        let other = run(&ws, changed.clone(), Some("synth")).await.record;
        assert!(other.succeeded);
        assert_ne!(other.sources_fingerprint, first.sources_fingerprint);
        assert_eq!(other.config_snapshot, Some(changed.config));
        assert_eq!(other.layout_snapshot_path, None);
        assert_eq!(other.report_snapshot_path, None);
        assert_eq!(json!(report(&first)), json!(finished));
        assert_eq!(read(&snapshot), layout);
    }

    #[tokio::test]
    async fn changed_settings_discard_previous_results() {
        let ws = Workspace::new("settings");
        for utilization in [45, 45, 50] {
            let mut project = project();
            project
                .config
                .insert("core_utilization".into(), json!(utilization));
            assert!(run(&ws, project, Some("synth")).await.record.succeeded);
        }
        assert_eq!(
            ws.history(),
            [
                "ran synth util=45",
                "ran synth util=45",
                "clean_all",
                "ran synth util=50"
            ]
        );
    }

    #[tokio::test]
    async fn changed_headers_discard_previous_results() {
        let ws = Workspace::new("headers");
        let source = project().source_files[0].clone();
        let text = std::fs::read_to_string(ws.0.join(&source)).unwrap();
        std::fs::write(ws.0.join(&source), format!("`include \"width.vh\"\n{text}")).unwrap();
        let header = ws.0.join(&source).with_file_name("width.vh");
        // In seconds from now.
        for (age, text) in [
            (-100, "`define W 1"),
            (-100, "`define W 1"),
            (100, "`define W 2"),
        ] {
            std::fs::write(&header, text).unwrap();
            let time = chrono::Utc::now() + chrono::Duration::seconds(age);
            let file = std::fs::File::options().write(true).open(&header);
            file.unwrap().set_modified(time.into()).unwrap();
            assert!(run(&ws, project(), Some("synth")).await.record.succeeded);
        }
        let history = ws.history();
        let goals: Vec<&str> = history.iter().filter_map(|l| l.split(' ').next()).collect();
        assert_eq!(goals, ["ran", "ran", "clean_all", "ran"]);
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
        fn result(&self, file: &str) -> PathBuf {
            let (pdk, top) = (project().pdk, project().top_module);
            let dir = format!(".openhighway-work/proj-1/results/{pdk}/{top}/base");
            self.0.join(dir).join(file)
        }

        fn read(&self, file: &str) -> String {
            std::fs::read_to_string(self.result(file)).unwrap()
        }

        /// What was added to the history since the last call.
        fn news(&self) -> Vec<String> {
            let history = self.history();
            let _ = std::fs::remove_file(self.0.join(".openhighway-work/proj-1/history"));
            history
        }

        /// Changes a file as if that happened some seconds from now.
        fn set_time(&self, file: &Path, seconds: i64) {
            let time = chrono::Utc::now() + chrono::Duration::seconds(seconds);
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(time.into()).unwrap();
        }
    }

    #[tokio::test]
    async fn runs_start_in_the_middle() {
        let ws = Workspace::new("resume");
        assert!(run(&ws, project(), None).await.record.succeeded);
        ws.news();
        // Make would repeat everything because of this one.
        ws.set_time(&ws.0.join("src/counter.v"), 100);
        let done = run_from(&ws, project(), None, from("route")).await.unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(
            ws.news(),
            ["clean_route", "clean_finish", "ran route", "ran route"]
        );
        let stages: Vec<&String> = done.statuses.keys().collect();
        assert_eq!(stages, ["finish", "route"]);
        // Nothing was changed, so there is nothing to undo.
        assert!(!ws.0.join(".openhighway-work/proj-1/resume").exists());
    }

    #[tokio::test]
    async fn an_eco_changes_the_result_it_starts_from() {
        let ws = Workspace::new("eco");
        let original = "place database\n";
        assert!(run(&ws, project(), Some("cts")).await.record.succeeded);
        let constraints = ws.read("3_place.sdc");
        ws.news();

        let first = eco("cts", "size a\n");
        let done = run_from(&ws, project(), Some("cts"), first).await.unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(ws.read("3_place.odb"), format!("{original}size a\n"));
        assert_eq!(ws.read("3_place.sdc"), constraints);
        let history = ws.news();
        assert_eq!(history[..3], ["clean_cts", "clean_route", "clean_finish"]);
        assert!(history[3].starts_with("ran cts") && history.len() == 4);

        // It fails before anything is given up.
        let failing = eco("cts", "fail\n");
        let done = run_from(&ws, project(), Some("cts"), failing)
            .await
            .unwrap();
        assert!(!done.record.succeeded);
        let has_log = |text: &str| done.logs.iter().any(|line| line.text.contains(text));
        assert!(has_log(
            "the ECO failed with exit code 2, so 'cts' did not start"
        ));
        assert!(ws.news().is_empty());
        assert!(ws.result("4_cts.odb").is_file());

        // The next one does not add to it. The constraints are a file.
        std::fs::write(ws.0.join("src/eco.sdc"), "create_clock -period 1\n").unwrap();
        let second = FlowResumeOptions {
            eco_sdc_path: Some("src/eco.sdc".into()),
            ..eco("cts", "size b\n")
        };
        let done = run_from(&ws, project(), Some("cts"), second).await.unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert_eq!(ws.read("3_place.odb"), format!("{original}size b\n"));
        assert_eq!(ws.read("3_place.sdc"), "create_clock -period 1\n");
        ws.news();

        // Whatever comes later is made of it, until the project is run from the beginning.
        let later = run_from(&ws, project(), None, from("route")).await.unwrap();
        assert!(later.record.succeeded, "{:#?}", later.logs);
        assert_eq!(ws.read("3_place.odb"), format!("{original}size b\n"));
        ws.news();
        assert!(run(&ws, project(), Some("synth")).await.record.succeeded);
        assert_eq!(ws.read("3_place.odb"), original);
        assert_eq!(ws.read("3_place.sdc"), constraints);
        assert_eq!(ws.news()[..3], ["clean_cts", "clean_route", "clean_finish"]);
        assert!(!ws.0.join(".openhighway-work/proj-1/resume").exists());
    }

    #[tokio::test]
    async fn new_settings_of_a_resumed_run_are_not_those_of_the_earlier_stages() {
        let ws = Workspace::new("resume-settings");
        assert!(run(&ws, project(), Some("cts")).await.record.succeeded);
        ws.news();
        let mut changed = project();
        changed.config.insert("core_utilization".into(), json!(50));
        let done = run_from(&ws, changed, Some("cts"), from("cts"))
            .await
            .unwrap();
        assert!(done.record.succeeded, "{:#?}", done.logs);
        assert!(done.logs.iter().any(|line| {
            line.text
                .contains("have changed since the results of 'place' were made")
        }));
        assert_eq!(ws.news()[3..], ["ran cts util=50"]);
        // The first stages do not have to be repeated for the settings that they were made with.
        assert!(run(&ws, project(), Some("synth")).await.record.succeeded);
        assert_eq!(
            ws.news(),
            [
                "clean_cts",
                "clean_route",
                "clean_finish",
                "ran synth util=45"
            ]
        );
    }

    #[tokio::test]
    async fn a_run_cannot_start_without_results() {
        let ws = Workspace::new("resume-missing");
        let problem = async |stage: &str| {
            let refused = run_from(&ws, project(), None, from(stage)).await;
            match refused.err() {
                Some(CoreError::Config(text)) => text,
                other => panic!("expected a Config error, got {other:?}"),
            }
        };
        let text = problem("cts").await;
        assert!(
            text.contains("there is no result of 'place' for sky130hd"),
            "{text}"
        );
        assert!(run(&ws, project(), Some("place")).await.record.succeeded);
        assert!(problem("route").await.contains("no result of 'cts'"));
        ws.set_time(&ws.result("2_floorplan.odb"), 100);
        let text = problem("cts").await;
        assert!(
            text.contains("the result of 'place' is older than that of 'floorplan'"),
            "{text}"
        );
        std::fs::remove_file(ws.result("3_place.sdc")).unwrap();
        assert!(problem("cts").await.contains("no result of 'place'"));
    }

    #[tokio::test]
    async fn failing_stage_stops_the_flow() {
        let ws = Workspace::new("failing");
        let mut project = project();
        // Misconfigure on purpose: the first stage checks that the source file exists.
        project.source_files = vec!["src/missing.v".into()];
        let done = run(&ws, project, None).await;
        assert!(!done.record.succeeded);
        assert_eq!(done.statuses["synth"], NodeStatus::Failed);
        assert_eq!(done.statuses["finish"], NodeStatus::Skipped);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text.contains("`make synth` failed with exit code 2"))
        );
    }

    #[tokio::test]
    async fn missing_orfs_is_explained() {
        let ws = Workspace::new("no-orfs");
        let mut project = project();
        project.target = ExecutionTargetConfig::Local { tool_root: None };
        project
            .config
            .insert("flow_home".into(), json!("/does/not/exist"));
        let done = run(&ws, project, None).await;
        assert!(!done.record.succeeded);
        assert!(
            done.logs
                .iter()
                .any(|l| l.text.contains("not found in '/does/not/exist'"))
        );
    }
}

/// LEC and simulations must read the RTL as the synthesis does.
#[test]
fn tells_how_the_synthesis_reads_the_sources() {
    let options = |settings: Value| {
        let mut project = sample_project();
        project.source_files = vec!["src/counter.sv".into(), "inc/width.svh".into()];
        project.config.extend(settings.as_object().unwrap().clone());
        OrfsBackend::new().rtl_options(&project).unwrap()
    };
    let words = |text: &str| -> Vec<String> { text.split_whitespace().map(Into::into).collect() };
    let slang = "--keep-hierarchy --compat=vcs --ignore-assertions";

    let forms = json!({ "verilog_defines": "FAST W=8", "verilog_top_params": "WIDTH=8" });
    let rtl = options(forms.clone());
    assert_eq!(rtl.files, words("src/counter.sv inc/width.svh"));
    assert_eq!(rtl.include_dirs, words("inc"));
    assert_eq!(rtl.defines, words("FAST W=8"));
    assert_eq!(rtl.parameters, [("WIDTH".into(), "8".into())]);
    assert_eq!(rtl.slang, Some(words(&format!("{slang} --single-unit"))));
    assert!(rtl.drops_initial_values);

    let rtl = options(json!({ "hdl_frontend": "default" }));
    assert_eq!((rtl.slang, rtl.drops_initial_values), (None, false));

    // Additional variables replace the ones of the settings.
    let mut both = forms;
    both["extra_mk_vars"] = json!({
        "VERILOG_FILES": "a.v b.v", "VERILOG_INCLUDE_DIRS": "other",
        "VERILOG_DEFINES": "-DSLOW -D W=4", "VERILOG_TOP_PARAMS": "WIDTH 4 DEPTH 2",
        "SYNTH_SLANG_ARGS": "-Wnone",
    });
    let rtl = options(both.clone());
    assert_eq!(rtl.files, words("a.v b.v"));
    assert_eq!(rtl.include_dirs, words("other"));
    assert_eq!(rtl.defines, words("SLOW W=4"));
    let parameters = [("WIDTH", "4"), ("DEPTH", "2")];
    assert_eq!(
        rtl.parameters,
        parameters.map(|(n, v)| (n.into(), v.into()))
    );
    assert_eq!(rtl.slang, Some(words(&format!("{slang} -Wnone"))));
    both["extra_mk_vars"] = json!({ "SYNTH_HDL_FRONTEND": "" });
    assert_eq!(options(both).slang, None);
}

#[test]
fn violated_limits_are_counted_for_the_latest_stage() {
    let metadata = r#"{
        "placeopt__timing__drv__max_slew": 152, "placeopt__timing__drv__max_cap": 3,
        "finish__timing__drv__max_slew": 7, "finish__timing__drv__max_cap": 0
    }"#;
    let counts = |metadata: &str, node: &str| {
        let raw = reports(&[("metadata.json", metadata)]);
        let mut metrics = reports::run_metrics(&raw, node).unwrap();
        metrics.extra.remove("limit_violations")
    };
    for (node, slew, capacitance) in [("place", 152, 3), ("cts", 152, 3), ("finish", 7, 0)] {
        let expected = json!({ "max_slew_violations": slew, "max_cap_violations": capacitance });
        assert_eq!(counts(metadata, node), Some(expected), "{node}");
    }
    assert_eq!(counts(metadata, "floorplan"), None);
    assert_eq!(counts("{}", "finish"), None);
}

#[test]
fn defaults_of_the_schema_are_known_to_the_fingerprints() {
    let schema = OrfsBackend::new().config_schema();
    for field in schema.sections.iter().flat_map(|section| &section.fields) {
        let known = openhighway_workspace::default_setting("orfs", &field.key);
        assert_eq!(known, field.default_value, "{}", field.key);
    }
}
