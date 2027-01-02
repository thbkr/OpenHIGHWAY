//! Tests of the fingerprints of projects with digital and analog circuits.

use openhighway_core::{
    CdcAuditResponse, DesignDomain, DynamicPowerResult, FloorplanPlan, LecTargetStage,
    ProjectManifest, RunMetrics, SdcAuditResponse,
};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime};

use crate::tests::Fixture;
use crate::*;

/// A converter with an amplifier, whose settings are those of all tools.
fn converter(fixture: &Fixture, backend_id: &str) -> ProjectManifest {
    for (path, text) in [
        (
            "rtl/soc.v",
            "`include \"defs.vh\"\nmodule soc(input clk); endmodule",
        ),
        ("rtl/defs.vh", "`define BITS 4"),
        ("soc.sdc", "create_clock clk"),
        (
            "ana/amp.spice",
            ".include \"bias.spice\"\n.subckt amp in out\n.ends",
        ),
        ("ana/bias.spice", "* bias"),
        ("ana/tb_cosim.spice", "Xamp in out amp\nR1 out 0 1k"),
        ("ana/tb_other.spice", ".subckt other a\n.ends\nV1 a 0 1"),
        ("ana/amp.gds", "layout"),
        ("ana/amp_pex.spice", ".subckt amp in out\n.ends"),
    ] {
        fixture.put(path, text);
    }
    let project = json!({
        "id": "p", "name": "p", "domain": "mixed_signal", "pdk": "sky130hd",
        "backend_id": backend_id, "top_module": "soc",
        "source_files": [
            "rtl/soc.v", "ana/amp.spice", "ana/tb_cosim.spice", "ana/tb_other.spice"
        ],
        "target": {"kind": "local", "tool_root": null},
        "config": {
            "custom_sdc_file": "soc.sdc", "core_utilization": 30, "load_pdk_models": true,
            "corners": "tt_25c"
        },
        "macros": [],
        "floorplan": {"die_area_um": [0.0, 0.0, 100.0, 100.0]},
        "analog_setup": {
            "analyses": [{"kind": "op"}], "top_cell": "amp", "layout_path": "ana/amp.gds"
        },
        "cosim_setup": {
            "digital_top": "soc", "digital_sources": ["rtl/soc.v"],
            "analog_netlist": "ana/tb_cosim.spice",
            "bridges": [{"name": "clk", "analog_node": "out", "direction": "analog_to_digital"}],
            "vdd_v": 1.8, "tran_step_ns": 1.0, "tran_stop_ns": 100.0
        },
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    serde_json::from_value(project).unwrap()
}

/// Which of the three fingerprints change: those of the backend, of the checks of the analog layout, and of
/// the co-simulation.
fn changes(
    fixture: &Fixture,
    project: &ProjectManifest,
    change: impl FnOnce(&mut Value),
) -> [bool; 3] {
    let of = |project: &ProjectManifest| {
        let project = project.clone();
        fingerprint_now(&fixture.root, &FingerprintRequest { project }).unwrap()
    };
    let mut changed = serde_json::to_value(project).unwrap();
    let before = of(project);
    change(&mut changed);
    let after = of(&serde_json::from_value(changed).unwrap());
    [
        before.sources_fingerprint != after.sources_fingerprint,
        before.analog_verify_fingerprint != after.analog_verify_fingerprint,
        before.cosim_fingerprint != after.cosim_fingerprint,
    ]
}

#[test]
fn settings_only_change_the_results_of_their_domain() {
    let fixture = Fixture::new();
    let (digital, analog) = (converter(&fixture, "orfs"), converter(&fixture, "spice"));
    // JSON pointer, new value, and what changes: a digital flow, an analog one, the checks of the layout,
    // and the co-simulation.
    let post_layout = json!({
        "analyses": [{"kind": "op"}], "top_cell": "amp", "layout_path": "ana/amp.gds",
        "sim_view": "post_layout_pex", "pex_netlist_path": "ana/amp_pex.spice"
    });
    let cases = [
        // Turning on an analysis says nothing about the layout of the digital design.
        (
            "/analog_setup/analyses",
            json!([]),
            [false, true, false, false],
        ),
        ("/analog_setup", Value::Null, [false, true, true, false]),
        (
            "/analog_setup/top_cell",
            json!("other"),
            [false, true, true, false],
        ),
        (
            "/analog_setup/layout_path",
            json!("ana/other.gds"),
            [false, false, true, false],
        ),
        (
            "/analog_setup/pex_netlist_path",
            json!("ana/amp_pex.spice"),
            [false; 4],
        ),
        ("/analog_setup", post_layout, [false, true, false, true]),
        (
            "/cosim_setup/tran_stop_ns",
            json!(200.0),
            [false, false, false, true],
        ),
        ("/cosim_setup", Value::Null, [false, false, false, true]),
        (
            "/config/corners",
            json!("ss_125c"),
            [false, true, false, false],
        ),
        (
            "/config/core_utilization",
            json!(40),
            [true, false, false, false],
        ),
        ("/floorplan", Value::Null, [true, false, false, false]),
        // Of an analog circuit only if it has no name of its own.
        ("/top_module", json!("chip"), [true, false, false, true]),
        ("/pdk", json!("gf180"), [true; 4]),
        ("/name", json!("other"), [false; 4]),
        (
            "/source_files",
            json!(["rtl/soc.v"]),
            [false, true, true, true],
        ),
    ];
    for (pointer, value, expected) in cases {
        let set = |project: &mut Value| *project.pointer_mut(pointer).unwrap() = value.clone();
        let [by_digital, verify, cosim] = changes(&fixture, &digital, set);
        let [by_analog, verify_again, cosim_again] = changes(&fixture, &analog, set);
        assert_eq!(
            [by_digital, by_analog, verify, cosim],
            expected,
            "{pointer} {value}"
        );
        assert_eq!((verify, cosim), (verify_again, cosim_again), "{pointer}");
    }
}

#[test]
fn files_only_change_the_results_of_their_domain() {
    let fixture = Fixture::new();
    let (digital, analog) = (converter(&fixture, "orfs"), converter(&fixture, "spice"));
    for (file, expected) in [
        ("rtl/soc.v", [true, false, false, true]),
        ("rtl/defs.vh", [true, false, false, true]),
        ("soc.sdc", [true, false, false, false]),
        ("ana/amp.spice", [false, true, true, true]),
        ("ana/bias.spice", [false, true, true, true]),
        ("ana/tb_cosim.spice", [false, true, true, true]),
        // The co-simulation does not use it.
        ("ana/tb_other.spice", [false, true, true, false]),
        ("ana/amp.gds", [false, false, true, false]),
        ("ana/amp_pex.spice", [false; 4]),
    ] {
        let path = fixture.root.join(file);
        let content = std::fs::read_to_string(&path).unwrap();
        let edit = |_: &mut Value| fixture.put(file, &format!("{content}\n* changed"));
        let [by_digital, verify, cosim] = changes(&fixture, &digital, edit);
        fixture.put(file, &content);
        let [by_analog, ..] = changes(&fixture, &analog, edit);
        fixture.put(file, &content);
        assert_eq!([by_digital, by_analog, verify, cosim], expected, "{file}");
    }
}

#[test]
fn the_active_backend_does_not_matter_to_the_other_checks() {
    let fixture = Fixture::new();
    let of = |backend: &str| {
        let mut project = converter(&fixture, backend);
        // As the UI does when the backend changes.
        project.config.clear();
        let pdk = if backend == "spice" {
            "sky130A"
        } else {
            "sky130hd"
        };
        project.pdk = pdk.into();
        (
            analog_verify_fingerprint(&fixture.root, &project).unwrap(),
            cosim_fingerprint(&fixture.root, &project).unwrap(),
        )
    };
    assert!(of("orfs").0.is_some() && of("orfs").1.is_some());
    assert_eq!(of("orfs"), of("spice"));
}

/// Chooses another backend like the UI, which keeps the settings of the one before.
fn switch(project: &mut ProjectManifest, backend_id: &str, pdk: &str) {
    let settings = project.backend_configs.remove(backend_id);
    let before = std::mem::replace(&mut project.config, settings.unwrap_or_default());
    let id = std::mem::replace(&mut project.backend_id, backend_id.into());
    project.backend_configs.insert(id, before);
    project.pdk = pdk.into();
}

#[test]
fn settings_of_other_backends_do_not_matter() {
    let fixture = Fixture::new();
    for active in ["orfs", "spice", "librelane"] {
        let project = converter(&fixture, active);
        let kept = json!({
            "orfs": {"core_utilization": 55, "custom_sdc_file": "other.sdc"},
            "librelane": {"FP_CORE_UTIL": 45},
        });
        let keep = |project: &mut Value| project["backend_configs"] = kept.clone();
        assert_eq!(changes(&fixture, &project, keep), [false; 3], "{active}");
    }
    // An old copy of the settings that are in use.
    let project = converter(&fixture, "spice");
    let keep = |project: &mut Value| {
        project["cosim_setup"]["vdd_v"] = Value::Null;
        project["backend_configs"] = json!({"spice": {"corners": "ss_125c", "vdd_v": 1.2}});
    };
    let unset = |project: &mut Value| project["cosim_setup"]["vdd_v"] = Value::Null;
    assert_eq!(changes(&fixture, &project, keep), [false; 3]);
    assert_eq!(changes(&fixture, &project, unset), [false; 3]);
}

#[test]
fn choosing_another_backend_and_coming_back_changes_nothing() {
    let fixture = Fixture::new();
    let of = |project: &ProjectManifest| {
        let project = project.clone();
        fingerprint_now(&fixture.root, &FingerprintRequest { project }).unwrap()
    };
    let mut project = converter(&fixture, "orfs");
    project.config.remove("corners");
    // The supply is a setting of the analog backend then.
    project.cosim_setup.as_mut().unwrap().vdd_v = None;
    let analog = [("vdd_v", json!(1.2)), ("corners", json!("ss_125c"))];
    let analog = analog.map(|(key, value)| (key.to_string(), value));
    project
        .backend_configs
        .insert("spice".into(), analog.into());

    let layout = of(&project);
    switch(&mut project, "spice", "sky130A");
    assert_eq!(project.config["vdd_v"], 1.2);
    let simulation = of(&project);
    assert_ne!(layout.sources_fingerprint, simulation.sources_fingerprint);
    // They do not depend on the active backend.
    let checks = |of: &FingerprintResponse| {
        let (verify, cosim) = (&of.analog_verify_fingerprint, &of.cosim_fingerprint);
        [verify.clone().unwrap(), cosim.clone().unwrap()]
    };
    assert_eq!(checks(&layout), checks(&simulation));

    // Also after the project was saved and opened again in between.
    let store = fixture.store(ProjectScope::Workspace);
    let saved = store.save_as("soc.ohw", project).unwrap();
    let mut project = store.open(&saved.path).unwrap().project;
    switch(&mut project, "orfs", "sky130hd");
    assert_eq!(project.config["core_utilization"], 30);
    assert_eq!(of(&project), layout);
    switch(&mut project, "spice", "sky130A");
    assert_eq!(of(&project), simulation);
    // The circuits of the co-simulation run with the supply of the analog backend.
    let supply = project.config.insert("vdd_v".into(), json!(1.5));
    assert_eq!(supply, Some(json!(1.2)));
    assert_ne!(of(&project).cosim_fingerprint, simulation.cosim_fingerprint);
}

#[test]
fn settings_of_other_backends_stay_in_the_project_file() {
    let fixture = Fixture::new();
    let store = fixture.store(ProjectScope::Workspace);
    let created = store.create_from_template("counter_sky130_orfs", "chip", "Chip");
    let created = created.unwrap();
    let text = std::fs::read_to_string(fixture.root.join(&created.path)).unwrap();
    assert!(!text.contains("backend_configs"), "{text}");

    let mut project = created.project;
    let digital = project.config.clone();
    switch(&mut project, "spice", "sky130A");
    project.config.insert("vdd_v".into(), json!(1.2));
    switch(&mut project, "orfs", "sky130hd");
    assert_eq!(project.config, digital);
    let kept = project.backend_configs.clone();
    assert_eq!(kept["spice"]["vdd_v"], 1.2);
    // Over the same file, and as a copy.
    let path = &created.path;
    let hash = store.save(path, project.clone(), None).unwrap().file_hash;
    let hash = hash.as_deref();
    store.save(path, project.clone(), hash).unwrap();
    let copy = store.save_as("copy/chip", project).unwrap();
    for path in [path, &copy.path] {
        let opened = store.open(path).unwrap().project;
        assert_eq!(opened.backend_configs, kept, "{path}");
        assert_eq!(opened.config, digital, "{path}");
    }
}

#[test]
fn projects_without_analog_circuits_have_one_fingerprint() {
    let fixture = Fixture::new();
    let mut project = converter(&fixture, "orfs");
    project.domain = DesignDomain::Digital;
    project.source_files.truncate(1);
    (project.analog_setup, project.cosim_setup) = (None, None);
    let request = FingerprintRequest { project };
    let answer = fingerprint_now(&fixture.root, &request).unwrap();
    assert_eq!(answer.sources_fingerprint.len(), 64);
    assert_eq!(answer.analog_verify_fingerprint, None);
    assert_eq!(answer.cosim_fingerprint, None);
}

#[test]
fn an_unfinished_setup_means_the_defaults() {
    let fixture = Fixture::new();
    let full = converter(&fixture, "orfs");
    let mut short = full.clone();
    let setup = short.cosim_setup.as_mut().unwrap();
    (setup.digital_top, setup.vdd_v) = (Some(" ".into()), None);
    setup.digital_sources.clear();
    setup.analog_netlist = Some("ana/tb_cosim.spice ".into());
    setup.corner = Some(String::new());
    let of = |project: &ProjectManifest| cosim_fingerprint(&fixture.root, project).unwrap();
    assert_eq!(of(&short), of(&full));
}

#[test]
fn the_supply_of_a_cosimulation_is_that_of_the_pdk() {
    let fixture = Fixture::new();
    let of = |project: &ProjectManifest| cosim_fingerprint(&fixture.root, project).unwrap();
    let with = |pdk: &str, vdd_v: Option<f64>| {
        let mut project = converter(&fixture, "orfs");
        project.pdk = pdk.into();
        project.cosim_setup.as_mut().unwrap().vdd_v = vdd_v;
        project
    };
    for (pdk, volts) in [
        ("sky130hd", 1.8),
        ("ihp-sg13g2", 1.2),
        ("gf180", 3.3),
        ("asap7", 0.7),
        ("nangate45", 1.1),
    ] {
        assert_eq!(of(&with(pdk, None)), of(&with(pdk, Some(volts))), "{pdk}");
    }

    // The analog backend may be set to another one, which can be a text.
    let mut project = with("ihp-sg13g2", None);
    for (setting, volts) in [
        (json!(1.5), 1.5),
        (json!(" 1.5 "), 1.5),
        (json!(""), 1.2),
        (json!(0), 1.2),
    ] {
        let analog = [("vdd_v".to_string(), setting.clone())];
        project
            .backend_configs
            .insert("spice".into(), analog.into());
        assert_eq!(analog_supply_v(&project), volts, "{setting}");
        let mut same = project.clone();
        same.cosim_setup.as_mut().unwrap().vdd_v = Some(volts);
        assert_eq!(of(&project), of(&same), "{setting}");
    }
}

#[test]
fn parts_of_a_magic_layout_count() {
    let fixture = Fixture::new();
    let mut project = converter(&fixture, "orfs");
    project.analog_setup.as_mut().unwrap().layout_path = Some("mag/amp.mag".into());
    fixture.put("mag/amp.mag", "use pair");
    fixture.put("mag/pair.mag", "rect");
    let of = || analog_verify_fingerprint(&fixture.root, &project).unwrap();
    let before = of();
    fixture.put("mag/notes.txt", "other");
    assert_eq!(of(), before);
    fixture.put("mag/pair.mag", "rect rect");
    assert_ne!(of(), before);
}

#[test]
fn the_rtl_of_a_flow_has_its_headers() {
    let fixture = Fixture::new();
    let project = converter(&fixture, "spice");
    let files = rtl_inputs(&fixture.root, &project).unwrap();
    assert_eq!(files, ["rtl/soc.v", "rtl/defs.vh"]);
}

/// The fingerprints of LEC after synthesis, and after place and route.
fn proofs(fixture: &Fixture, project: &ProjectManifest) -> [Option<String>; 2] {
    let project = project.clone();
    let answer = fingerprint_now(&fixture.root, &FingerprintRequest { project }).unwrap();
    [
        answer.lec_post_synth_fingerprint,
        answer.lec_post_pnr_fingerprint,
    ]
}

/// A block with a macro that was packaged with an empty module.
fn block(fixture: &Fixture) -> ProjectManifest {
    let mut project = converter(fixture, "orfs");
    let reference = json!({
        "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds", "lib_path": "ip/ram.lib"
    });
    project.macros = vec![serde_json::from_value(reference).unwrap()];
    for (path, text) in [
        ("ip/ram.lef", "MACRO ram"),
        ("ip/ram.gds", "layout"),
        ("ip/ram.lib", "library (ram)"),
        ("ip/ram.bb.v", "module ram(input a); endmodule"),
    ] {
        fixture.put(path, text);
    }
    project
}

#[test]
fn proofs_depend_on_the_rtl_and_on_their_netlist() {
    let fixture = Fixture::new();
    let project = block(&fixture);
    let results = ".openhighway-work/p/results/sky130hd/soc/base";
    // There is one before the first run, so that it changes as soon as there is a netlist.
    let [synth, pnr] = proofs(&fixture, &project);
    assert!(synth.is_some() && pnr.is_some() && synth != pnr);
    let changed = |before: &mut [Option<String>; 2]| {
        let now = proofs(&fixture, &project);
        let changed = [now[0] != before[0], now[1] != before[1]];
        *before = now;
        changed
    };
    let mut before = [synth, pnr];
    for (path, text, expected) in [
        ("1_synth.v", "module soc; endmodule", [true, false]),
        ("6_final.v", "module soc; endmodule", [false, true]),
        // An ECO makes it again, and nothing else.
        ("6_final.v", "module soc; BUF u(); endmodule", [false, true]),
        (
            "6_final.v",
            "module soc; BUF u(); endmodule",
            [false, false],
        ),
        ("6_final.gds", "layout", [false, false]),
    ] {
        fixture.put(&format!("{results}/{path}"), text);
        assert_eq!(changed(&mut before), expected, "{path}: {text}");
    }
    for (path, expected) in [
        ("rtl/defs.vh", true),
        ("rtl/soc.v", true),
        ("ip/ram.bb.v", true),
        // Not needed, because the empty module has the ports.
        ("ip/ram.lib", false),
        ("ip/ram.lef", false),
        ("ip/ram.gds", false),
        ("soc.sdc", false),
        ("ana/amp.spice", false),
    ] {
        fixture.put(path, "changed");
        assert_eq!(changed(&mut before), [expected; 2], "{path}");
    }
    std::fs::remove_file(fixture.root.join("ip/ram.bb.v")).unwrap();
    assert_eq!(changed(&mut before), [true; 2]);
    fixture.put("ip/ram.lib", "changed again");
    assert_eq!(changed(&mut before), [true; 2]);
}

#[test]
fn proofs_depend_on_how_the_rtl_is_read() {
    let fixture = Fixture::new();
    let project = block(&fixture);
    fixture.put("rtl/other.v", "module other; endmodule");
    let before = proofs(&fixture, &project);
    let with = |key: &str, value: Value| {
        let mut project = project.clone();
        project.config.insert(key.into(), value);
        project
    };
    let mut other = project.clone();
    other.macros[0].origin_um = Some((1.0, 2.0));
    other.floorplan = None;
    other.name = "Other".into();
    for project in [
        other,
        with("core_utilization", json!(50)),
        with("verilog_defines", json!(" ")),
        with("extra_mk_vars", json!({"PLACE_DENSITY": "0.7"})),
    ] {
        assert_eq!(proofs(&fixture, &project), before);
    }
    let (mut top, mut pdk, mut backend) = (project.clone(), project.clone(), project.clone());
    top.top_module = "other".into();
    pdk.pdk = "nangate45".into();
    backend.backend_id = "librelane".into();
    let more = json!("{\"VERILOG_FILES\": \"rtl/soc.v rtl/other.v\"}");
    let more = with("extra_mk_vars", more);
    for project in [
        top,
        pdk,
        backend,
        more.clone(),
        with("verilog_defines", json!("X=1")),
        with("hdl_frontend", json!("slang")),
        with("extra_json", json!({"SYNTH_PARAMETERS": ["N=1"]})),
    ] {
        let now = proofs(&fixture, &project);
        assert!(now[0] != before[0] && now[1] != before[1]);
    }
    let before = proofs(&fixture, &more);
    fixture.put("rtl/other.v", "changed");
    assert_ne!(proofs(&fixture, &more), before);

    // Nothing to compare.
    let mut amplifier = project;
    amplifier.domain = DesignDomain::Analog;
    amplifier.source_files = vec!["ana/amp.spice".into()];
    assert_eq!(proofs(&fixture, &amplifier), [None, None]);
}

#[test]
fn proofs_only_depend_on_padrings_that_are_built() {
    let fixture = Fixture::new();
    let wrapper = ".openhighway-work/p/soc_chip.v";
    let with = |project: &ProjectManifest, enabled: bool, die: f64| {
        let mut project = project.clone();
        let ring = json!({
            "enabled": enabled, "die_width_um": die, "die_height_um": die, "pad_ring_margin_um": 200.0
        });
        let plan = project.floorplan.as_mut().unwrap();
        plan.padring = serde_json::from_value(ring).unwrap();
        project
    };
    for backend in ["orfs", "librelane"] {
        let mut project = block(&fixture);
        project.backend_id = backend.into();
        let before = proofs(&fixture, &project);
        let (off, on) = (with(&project, false, 2000.0), with(&project, true, 2000.0));
        assert_eq!(proofs(&fixture, &off), before);
        // Only ORFS puts pads around the design.
        let is_chip = backend == "orfs";
        assert_eq!(chip_wrapper(&on), is_chip.then(|| wrapper.into()));
        let planned = proofs(&fixture, &on);
        assert_eq!(planned != before, is_chip);
        // The next run writes the chip, and one with other pads later.
        fixture.put(wrapper, "module soc_chip; soc u_core(); endmodule");
        let built = proofs(&fixture, &on);
        assert_eq!(built != planned, is_chip);
        // Until then, it is the one that was compared.
        assert_eq!(proofs(&fixture, &with(&project, true, 3000.0)), built);
        fixture.put(wrapper, "module soc_chip; PAD p(); soc u_core(); endmodule");
        assert_eq!(proofs(&fixture, &on) != built, is_chip);
        // The design itself is still the same.
        assert_eq!(proofs(&fixture, &off), before);
        assert_eq!(proofs(&fixture, &project), before);
        std::fs::remove_file(fixture.root.join(wrapper)).unwrap();
    }
}

#[test]
fn other_netlists_have_proofs_of_their_own() {
    let fixture = Fixture::new();
    let mut project = block(&fixture);
    let own = ".openhighway-work/p/results/sky130hd/soc/base/6_final.v";
    fixture.put(own, "module soc; endmodule");
    fixture.put("gates.v", "module soc; endmodule");
    let stage = LecTargetStage::PostPnr;
    let now = lec_fingerprint(&fixture.root, &project, stage).unwrap();
    let of = |project: &ProjectManifest, netlist| {
        proof_fingerprint(&fixture.root, project, stage, netlist).unwrap()
    };
    assert_eq!(of(&project, Some(own)), now);
    assert_ne!(of(&project, Some("gates.v")), now);

    // What is here of the results of a server may be old.
    let target = json!({
        "kind": "ssh_remote", "host": "lab", "port": 22, "user": "me", "remote_workdir": "~/oh"
    });
    project.target = serde_json::from_value(target).unwrap();
    let before = of(&project, Some(own));
    fixture.put(own, "changed");
    assert_eq!(of(&project, None), before);
    let run = json!({
        "run_id": "r1", "label": "", "project_id": "p", "backend_id": "orfs", "pdk": "sky130hd",
        "started_at": "2026-01-01T00:00:00Z", "succeeded": true, "metrics": RunMetrics::default(),
    });
    let run = serde_json::from_value(run).unwrap();
    append_run(&fixture.root, &run).unwrap();
    assert_ne!(of(&project, None), before);
}

#[test]
fn runs_of_earlier_versions_stay_up_to_date() {
    let fixture = Fixture::new();
    fixture.put("rtl/top.v", "`include \"defs.vh\"\nmodule top; endmodule\n");
    fixture.put("rtl/defs.vh", "`define X 1\n");
    fixture.put("top.sdc", "create_clock clk\n");
    fixture.put("ram.gds", "ram");
    let project = json!({
        "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": "top", "source_files": ["rtl/top.v"],
        "target": {"kind": "local", "tool_root": null},
        "config": {"custom_sdc_file": "top.sdc", "core_utilization": 30.0},
        "macros": [{
            "name": "ram", "lef_path": "ram.lef", "gds_path": "ram.gds", "lib_path": null,
            "origin_um": [1.0, 2.0], "orientation": "N"
        }],
        "floorplan": {"die_area_um": [0.0, 0.0, 100.0, 100.0]},
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    let mut project: ProjectManifest = serde_json::from_value(project).unwrap();
    let of = |project: &ProjectManifest| sources_fingerprint(&fixture.root, project).unwrap();
    // Those of v0.8.6.
    assert_eq!(
        of(&project),
        "f08aa098ea7ea581951dd21f61965dfeed9d43b3fd704382c61d4bc3502a50d4"
    );
    fixture.put("ana/amp.spice", ".include \"bias.spice\"\n");
    fixture.put("ana/bias.spice", "* bias\n");
    (project.domain, project.backend_id) = (DesignDomain::Analog, "spice".into());
    project.source_files = vec!["ana/amp.spice".into()];
    (project.macros, project.floorplan) = (vec![], None);
    project.config = [("corners".to_string(), json!("tt_25c"))].into();
    let setup = json!({"analyses": [{"kind": "op"}]});
    project.analog_setup = serde_json::from_value(setup).unwrap();
    assert_eq!(
        of(&project),
        "1786e5b433fde3e52bf17e42c5261753c93a4dec51d6a3e116ee55b73836e555"
    );
}

fn power(fixture: &Fixture, project: &ProjectManifest) -> Option<String> {
    let project = project.clone();
    let answer = fingerprint_now(&fixture.root, &FingerprintRequest { project }).unwrap();
    answer.dynamic_power_fingerprint
}

/// Changes a file, and tells whether the fingerprints of the power and of the sources are other ones.
fn power_changes(fixture: &Fixture, project: &ProjectManifest, change: impl FnOnce()) -> [bool; 2] {
    let of = || {
        let sources = sources_fingerprint(&fixture.root, project).unwrap();
        (power(fixture, project).unwrap(), sources)
    };
    let before = of();
    change();
    let after = of();
    [before.0 != after.0, before.1 != after.1]
}

#[test]
fn the_power_depends_on_the_results_of_orfs() {
    let fixture = Fixture::new();
    let project = block(&fixture);
    let results = ".openhighway-work/p/results/sky130hd/soc/base";
    let change =
        |path: &str, text: &str| power_changes(&fixture, &project, || fixture.put(path, text));
    for name in [
        "1_synth.v",
        "1_synth.odb",
        "5_route.odb",
        "6_final.odb",
        "6_final.v",
        "6_final.sdc",
        "6_final.spef",
    ] {
        let path = format!("{results}/{name}");
        // The first run, the same result again, and an ECO that changes neither settings nor RTL.
        assert_eq!(change(&path, "first"), [true, false], "{name}");
        assert_eq!(change(&path, "first"), [false, false], "{name}");
        assert_eq!(change(&path, "after the ECO"), [true, false], "{name}");
    }
    // An ECO that fails leaves no parasitics.
    let spef = fixture.root.join(results).join("6_final.spef");
    let remove = || std::fs::remove_file(&spef).unwrap();
    assert_eq!(power_changes(&fixture, &project, remove), [true, false]);

    for path in [
        "6_final.gds",
        "6_report.log",
        "../../../nangate45/soc/base/6_final.odb",
        "../../other/base/6_final.odb",
        "../../../../power/dynamic_power.json",
        "../../../../runs/openhighway/06-yosys-synthesis/soc.nl.v",
    ] {
        let path = format!("{results}/{path}");
        assert_eq!(change(&path, "other"), [false, false], "{path}");
    }
    for path in ["rtl/defs.vh", "rtl/soc.v", "soc.sdc", "ip/ram.lib"] {
        assert_eq!(change(path, "changed"), [true, true], "{path}");
    }
    // Circuits are no part of it.
    assert_eq!(change("ana/amp.spice", "changed"), [false, false]);
}

#[test]
fn the_power_depends_on_the_results_of_librelane() {
    let fixture = Fixture::new();
    let mut project = block(&fixture);
    (project.backend_id, project.pdk) = ("librelane".into(), "sky130A".into());
    let work = ".openhighway-work/p";
    let run = format!("{work}/runs/openhighway");
    let change =
        |path: &str, text: &str| power_changes(&fixture, &project, || fixture.put(path, text));
    let state = |step: &str, slack: &str| {
        // Paths are those of a container, and Python writes numbers that JSON does not have.
        let path = |file: &str| format!("/workspace/{run}/{step}/{file}");
        let text = json!({
            "nl": path("soc.nl.v"), "odb": path("soc.odb"), "sdc": path("soc.sdc"),
            "spef": {"nom_*": path("nom/soc.nom.spef"), "max_*": path("max/soc.max.spef")},
            "metrics": {"timing__setup__ws": "SLACK"},
        });
        text.to_string().replace("\"SLACK\"", slack)
    };
    // Steps that no stage ended with do not matter, such as those of a stage that is running.
    let done = format!("{run}/50-done/state_out.json");
    assert_eq!(change(&done, &state("50-done", "1.0")), [false, false]);
    let stages = json!({ "inputs": [], "stages": [
        {"node_id": "synth", "label": "", "last_step": 12},
        {"node_id": "cts", "label": "", "last_step": 38},
        {"node_id": "signoff", "label": "", "last_step": 50},
    ]});
    let stages_json = format!("{work}/stages.json");
    assert_eq!(change(&stages_json, &stages.to_string()), [true, false]);
    let settings = json!({"DEFAULT_CORNER": "nom_tt_025C_1v80"}).to_string();
    fixture.put(&format!("{run}/resolved.json"), &settings);

    for (path, expected) in [
        ("50-done/soc.odb", true),
        ("50-done/soc.nl.v", true),
        ("50-done/soc.sdc", true),
        ("50-done/nom/soc.nom.spef", true),
        // Of another corner.
        ("50-done/max/soc.max.spef", false),
        ("38-openroad-stamidpnr-2/state_out.json", false),
        ("49-other/soc.odb", false),
        ("12-openroad-staprepnr/state_out.json", true),
    ] {
        let path = format!("{run}/{path}");
        assert_eq!(change(&path, "{}"), [expected, false], "{path}");
        let eco = "{\"changed\": \"by the ECO\"}";
        assert_eq!(change(&path, eco), [expected, false], "{path}");
    }
    // Its files still count if there is no slack.
    let infinite = state("50-done", "Infinity");
    assert_eq!(change(&done, &infinite), [true, false]);
    let odb = format!("{run}/50-done/soc.odb");
    assert_eq!(change(&odb, "another ECO"), [true, false]);
    // A run that starts in the middle gives up what comes after.
    let stages = stages.to_string().replace("signoff", "other");
    assert_eq!(change(&stages_json, &stages), [true, false]);
}

#[test]
fn the_power_of_a_design_on_a_server_depends_on_its_runs() {
    let fixture = Fixture::new();
    let mut project = block(&fixture);
    let target = json!({
        "kind": "ssh_remote", "host": "lab", "port": 22, "user": "me", "remote_workdir": "~/oh"
    });
    project.target = serde_json::from_value(target).unwrap();
    // What is here of its results may be old.
    let own = ".openhighway-work/p/results/sky130hd/soc/base/6_final.odb";
    let copy = || fixture.put(own, "layout");
    assert_eq!(power_changes(&fixture, &project, copy), [false, false]);
    for id in ["r1", "r2"] {
        let run = crate::tests::record(&project, id);
        let append = || append_run(&fixture.root, &run).unwrap();
        assert_eq!(power_changes(&fixture, &project, append), [true, false]);
    }

    // Nothing to analyze.
    let mut amplifier = project;
    amplifier.domain = DesignDomain::Analog;
    amplifier.source_files = vec!["ana/amp.spice".into()];
    assert_eq!(power(&fixture, &amplifier), None);
}

/// Keeps the result of an analysis with an activity file, and returns its fingerprint.
fn analyzed(fixture: &Fixture, project: &ProjectManifest, activity_path: &str) -> Option<String> {
    let of = dynamic_power_fingerprint_for(&fixture.root, project, Some(activity_path)).unwrap();
    let result = json!({
        "project_id": project.id, "engine": "opensta", "activity_path": activity_path,
        "format": "vcd", "dynamic_power": {"total_mw": 5.0}, "sources_fingerprint": of,
        "duration_ms": 1,
    });
    let result: DynamicPowerResult = serde_json::from_value(result).unwrap();
    save_dynamic_power(&fixture.root, &project.id, &result).unwrap();
    of
}

#[test]
fn another_simulation_makes_the_power_outdated() {
    let fixture = Fixture::new();
    let project = block(&fixture);
    let vcd = "sim/counter.vcd";
    let now = || power(&fixture, &project);
    let sources = sources_fingerprint(&fixture.root, &project).unwrap();
    // Before the first analysis, there is no activity file that counts.
    fixture.put(vcd, "#0\n0!\n#5\n1!\n");
    let without = now();
    assert_eq!(
        dynamic_power_fingerprint_for(&fixture.root, &project, None).unwrap(),
        without
    );
    let saved = analyzed(&fixture, &project, vcd);
    assert!(saved.is_some() && saved != without);
    assert_eq!(now(), saved);

    // The same path with other bytes, also if they are as many.
    fixture.put(vcd, "#0\n1!\n#5\n0!\n");
    let overwritten = now();
    assert_ne!(overwritten, saved);
    fixture.put(vcd, "");
    let emptied = now();
    std::fs::remove_file(fixture.root.join(vcd)).unwrap();
    let removed = now();
    let all = [&saved, &without, &overwritten, &emptied, &removed];
    assert_eq!(std::collections::BTreeSet::from(all).len(), all.len());
    fixture.put(vcd, "#0\n0!\n#5\n1!\n");
    assert_eq!(now(), saved);

    // Only the file of the last analysis counts, and it is no part of the design.
    fixture.put("sim/other.vcd", "#0\n");
    assert_eq!(now(), saved);
    assert_eq!(
        sources_fingerprint(&fixture.root, &project).unwrap(),
        sources
    );
    let other = analyzed(&fixture, &project, "sim/other.vcd");
    assert_ne!(other, saved);
    fixture.put(vcd, "changed");
    assert_eq!(now(), other);
}

/// What Icarus Verilog writes, with a date and the rest after it.
fn vcd_of(date: &str, changes: &str) -> String {
    format!(
        "$date\n\t{date}\n$end\n$version\n\tIcarus Verilog\n$end\n$timescale\n\t1ps\n$end\n\
         $scope module tb $end\n$var wire 1 ! clk $end\n$upscope $end\n$enddefinitions $end\n{changes}"
    )
}

#[test]
fn the_same_simulation_again_keeps_the_power() {
    const MONDAY: &str = "Mon Dec 28 03:12:14 2026";
    const TUESDAY: &str = "Tue Dec 29 15:00:00 2026";
    let fixture = Fixture::new();
    let project = block(&fixture);
    let now = || power(&fixture, &project);
    let vcd = "sim/counter.vcd";
    let changes = "#0\n0!\n#5\n1!\n";
    fixture.put(vcd, &vcd_of(MONDAY, changes));
    let saved = analyzed(&fixture, &project, vcd);
    fixture.put(vcd, &vcd_of(TUESDAY, changes));
    assert_eq!(now(), saved);
    fixture.put(vcd, &vcd_of("", changes));
    assert_eq!(now(), saved);
    // Everything else counts, also if it looks like a date.
    let first = vcd_of(MONDAY, changes);
    for other in [
        vcd_of(MONDAY, "#0\n1!\n#5\n0!\n"),
        vcd_of(MONDAY, "#0\n0!\n#6\n1!\n"),
        vcd_of(MONDAY, &format!("{changes}$date {TUESDAY} $end\n")),
        first.replace("1ps", "1ns"),
        first.replace("clk", "rst"),
        first.replace("Icarus Verilog", "Other"),
        first.replacen("$end", "", 1),
    ] {
        fixture.put(vcd, &other);
        assert_ne!(now(), saved, "{other}");
    }

    let saif = "sim/counter.saif";
    let saif_of = |date: &str, toggles: u32| {
        format!(
            "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DATE \"{date}\")\n(DURATION 100)\n\
             (INSTANCE tb\n(NET\n(clk (T0 50) (T1 50) (TX 0) (TC {toggles}) (IG 0))\n)\n)\n)\n"
        )
    };
    fixture.put(saif, &saif_of(MONDAY, 20));
    let saved = analyzed(&fixture, &project, saif);
    fixture.put(saif, &saif_of(TUESDAY, 20));
    assert_eq!(now(), saved);
    fixture.put(saif, &saif_of(MONDAY, 21));
    assert_ne!(now(), saved);
}

#[test]
fn the_date_of_a_large_activity_file_counts_only_for_other_results() {
    let fixture = Fixture::new();
    let mut project = block(&fixture);
    // The digest of the whole file and that without the date are kept side by side.
    let vcd = "sim/large.vcd";
    project.config.insert("CUSTOM_FILE".into(), json!(vcd));
    let write = |date: &str, value: &str, age: u64| {
        let changes = format!("#0\n{value}!\n{}", "#5\n0!\n#6\n1!\n".repeat(200_000));
        fixture.put(vcd, &vcd_of(date, &changes));
        let file = std::fs::File::options()
            .write(true)
            .open(fixture.root.join(vcd));
        let time = SystemTime::now() - Duration::from_secs(age);
        file.unwrap().set_modified(time).unwrap();
        let sources = sources_fingerprint(&fixture.root, &project).unwrap();
        let activity = |project: &ProjectManifest| {
            dynamic_power_fingerprint_for(&fixture.root, project, Some(vcd)).unwrap()
        };
        let mut other = project.clone();
        other.config.clear();
        (sources, activity(&other))
    };
    let first = write("Mon", "0", 100);
    let again = write("Tue", "0", 90);
    assert_ne!(again.0, first.0);
    assert_eq!(again.1, first.1);
    let changed = write("Tue", "1", 80);
    assert_ne!(changed.1, first.1);
}

#[test]
fn an_activity_file_has_one_fingerprint() {
    let fixture = Fixture::new();
    let mut project = block(&fixture);
    let of = |project: &ProjectManifest, path: &str| {
        dynamic_power_fingerprint_for(&fixture.root, project, Some(path)).unwrap()
    };
    fixture.put("sim/a.vcd", "#0\n");
    fixture.put("sim/b.vcd", "#0\n");
    let first = of(&project, "sim/a.vcd");
    let absolute = fixture.root.join("sim/a.vcd");
    for path in ["./sim/a.vcd", " sim/a.vcd ", absolute.to_str().unwrap()] {
        assert_eq!(of(&project, path), first, "{path}");
    }
    assert_ne!(of(&project, "sim/b.vcd"), first);
    // Nothing outside is read.
    let outside = "../outside/secret.txt";
    assert_eq!(of(&project, outside), of(&project, outside));

    // A run on a server still reads the file that is here.
    let target = json!({
        "kind": "ssh_remote", "host": "lab", "port": 22, "user": "me", "remote_workdir": "~/oh"
    });
    project.target = serde_json::from_value(target).unwrap();
    let before = analyzed(&fixture, &project, "sim/a.vcd");
    assert_eq!(power(&fixture, &project), before);
    fixture.put("sim/a.vcd", "#1\n");
    assert_ne!(power(&fixture, &project), before);
}

#[test]
fn changes_of_large_files_are_noticed() {
    let fixture = Fixture::new();
    let project = block(&fixture);
    let waveform = "sim/large.vcd";
    fixture.put(waveform, "");
    analyzed(&fixture, &project, waveform);
    for path in [
        ".openhighway-work/p/results/sky130hd/soc/base/6_final.odb",
        waveform,
    ] {
        large_file_is_followed(&fixture, &project, path);
    }
}

fn large_file_is_followed(fixture: &Fixture, project: &ProjectManifest, path: &str) {
    let write = |byte: &str, time: SystemTime| {
        // All have the same size.
        fixture.put(path, &byte.repeat(1024 * 1024));
        let mut options = std::fs::File::options();
        let file = options.write(true).open(fixture.root.join(path));
        file.unwrap().set_modified(time).unwrap();
        power(fixture, project)
    };
    let now = SystemTime::now();
    let ago = |seconds| now - Duration::from_secs(seconds);
    let first = write("a", ago(100));
    assert_eq!(power(fixture, project), first);
    let second = write("b", ago(50));
    assert_ne!(second, first);
    // The content counts, and not its time.
    assert_eq!(write("a", ago(10)), first);
    // Twice within the resolution of the time, which is not over before the test is.
    let soon = now + Duration::from_secs(3600);
    let (third, fourth) = (write("c", soon), write("d", soon));
    let all = std::collections::BTreeSet::from([first, second, third, fourth]);
    assert_eq!(all.len(), 4, "{path}");
}

/// A chip with a macro and two pads, and constraints that read another file.
fn chip(fixture: &Fixture) -> ProjectManifest {
    for (path, text) in [
        (
            "rtl/top.v",
            "`include \"defs.vh\"\nmodule top(input clk); endmodule",
        ),
        ("rtl/defs.vh", "`define BITS 4"),
        (
            "sdc/top.sdc",
            "create_clock clk -period $::env(MY_PERIOD)\nsource -echo \"io.sdc\"\n",
        ),
        ("sdc/io.sdc", "set_input_delay 1 [all_inputs]"),
        ("ram.lef", "MACRO ram"),
        ("ram.gds", "layout"),
    ] {
        fixture.put(path, text);
    }
    let pad = |name: &str, order: u32, signal: &str| {
        json!({
            "instance_name": name, "edge": "north", "order": order, "role": "digital_in",
            "signal_name": signal
        })
    };
    let project = json!({
        "id": "chip", "name": "chip", "domain": "digital", "pdk": "sky130hd",
        "backend_id": "orfs", "top_module": "top", "source_files": ["rtl/top.v"],
        "target": {"kind": "local", "tool_root": null},
        "config": {
            "custom_sdc_file": "sdc/top.sdc", "core_utilization": 30,
            "extra_mk_vars": {"MY_PERIOD": "10", "MACRO_PLACE_HALO": "5 5"}
        },
        "macros": [{
            "name": "ram", "lef_path": "ram.lef", "gds_path": "ram.gds", "lib_path": null,
            "origin_um": [10.0, 10.0], "orientation": "N"
        }],
        "floorplan": {
            "die_area_um": [0.0, 0.0, 900.0, 900.0],
            "macro_placements": [],
            "padring": {
                "enabled": true, "die_width_um": 900.0, "die_height_um": 900.0,
                "pad_ring_margin_um": 200.0,
                "pads": [pad("u_clk", 0, "clk"), pad("u_d", 1, "d")]
            }
        },
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    serde_json::from_value(project).unwrap()
}

/// What the audits of a project are about: the clock domains, and the constraints.
fn audited(fixture: &Fixture, project: &ProjectManifest) -> [String; 2] {
    let cdc = cdc_fingerprint(&fixture.root, project).unwrap();
    [cdc, sdc_fingerprint(&fixture.root, project).unwrap()].map(Option::unwrap)
}

type Edit = fn(&mut ProjectManifest);

#[test]
fn audits_are_not_about_the_floorplan() {
    let fixture = Fixture::new();
    let project = chip(&fixture);
    let before = audited(&fixture, &project);
    let run = || sources_fingerprint(&fixture.root, &project).unwrap();
    let edits: [(&str, [bool; 2], Edit); 16] = [
        ("macro", [false; 2], |p| {
            p.macros[0].origin_um = Some((50.0, 60.0))
        }),
        ("orientation", [false; 2], |p| {
            p.macros[0].orientation = Some("FS".into())
        }),
        ("die", [false; 2], |p| {
            let plan = p.floorplan.as_mut().unwrap();
            plan.die_area_um = Some([0.0, 0.0, 950.0, 950.0]);
            plan.padring.as_mut().unwrap().die_width_um = 950.0;
        }),
        ("order of the pads", [false; 2], |p| {
            let ring = p.floorplan.as_mut().unwrap().padring.as_mut().unwrap();
            ring.pads.reverse();
            ring.pads[0].order = 0;
            ring.pads[1].order = 1;
        }),
        ("utilization", [false; 2], |p| {
            p.config.insert("core_utilization".into(), json!(45));
        }),
        ("halo", [false; 2], |p| {
            p.config.get_mut("extra_mk_vars").unwrap()["MACRO_PLACE_HALO"] = json!("9 9");
        }),
        ("name", [false; 2], |p| p.name = "other".into()),
        ("top", [true; 2], |p| p.top_module = "other".into()),
        ("sources", [true; 2], |p| {
            p.source_files.push("rtl/defs.vh".into());
        }),
        // An audit fails with it.
        ("filelist", [true; 2], |p| {
            p.source_files.push("rtl/top.f".into());
        }),
        ("defines", [true; 2], |p| {
            p.config.insert("verilog_defines".into(), json!("FAST"));
        }),
        ("parameters", [true; 2], |p| {
            p.config.get_mut("extra_mk_vars").unwrap()["VERILOG_TOP_PARAMS"] = json!("WIDTH 8");
        }),
        ("period", [false, true], |p| {
            p.config.insert("clock_period_ns".into(), json!(5));
        }),
        ("variable of the constraints", [false, true], |p| {
            p.config.get_mut("extra_mk_vars").unwrap()["MY_PERIOD"] = json!("8");
        }),
        ("signal of a pad", [false, true], |p| {
            let ring = p.floorplan.as_mut().unwrap().padring.as_mut().unwrap();
            ring.pads[1].signal_name = Some("e".into());
        }),
        ("padring", [false, true], |p| {
            let ring = p.floorplan.as_mut().unwrap().padring.as_mut().unwrap();
            ring.enabled = false;
        }),
    ];
    for (what, expected, edit) in edits {
        let mut edited = project.clone();
        edit(&mut edited);
        let now = audited(&fixture, &edited);
        let changed = [now[0] != before[0], now[1] != before[1]];
        assert_eq!(changed, expected, "{what}");
        // Those that the audits skip still matter to a run.
        let is_other_run = sources_fingerprint(&fixture.root, &edited).unwrap() != run();
        assert_eq!(is_other_run, what != "name", "{what}");
    }

    for (path, text, expected) in [
        ("ram.lef", "MACRO ram SIZE 2 BY 2", [false; 2]),
        ("sdc/top.sdc", "source io.sdc # $MY_PERIOD", [false, true]),
        (
            "sdc/io.sdc",
            "set_input_delay 2 [all_inputs]",
            [false, true],
        ),
        ("rtl/defs.vh", "`define BITS 8", [true; 2]),
    ] {
        let before = audited(&fixture, &project);
        fixture.put(path, text);
        let now = audited(&fixture, &project);
        let changed = [now[0] != before[0], now[1] != before[1]];
        assert_eq!(changed, expected, "{path}");
    }

    let mut empty = project.clone();
    empty.source_files = vec!["amp.spice".into()];
    assert_eq!(cdc_fingerprint(&fixture.root, &empty).unwrap(), None);
    assert_eq!(sdc_fingerprint(&fixture.root, &empty).unwrap(), None);
}

#[test]
fn saved_audits_are_only_outdated_by_what_they_are_about() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let mut project = chip(&fixture);
    let now = |project: &ProjectManifest| sources_fingerprint(root, project).ok();
    let saved = |project: &ProjectManifest| {
        let cdc = load_cdc_audit(root, project).unwrap();
        let sdc = load_sdc_audit(root, project).unwrap();
        cdc.zip(sdc)
            .map(|(cdc, sdc)| [cdc.sources_fingerprint, sdc.sources_fingerprint])
    };
    assert!(saved(&project).is_none());
    let cdc: CdcAuditResponse = serde_json::from_value(json!({
        "engine": "rust_structural", "passed": true, "duration_ms": 3, "clocks": ["clk"],
        "resets": [], "matrix": [], "violations": [], "warnings": [],
        "sources_fingerprint": now(&project),
    }))
    .unwrap();
    let sdc: SdcAuditResponse = serde_json::from_value(json!({
        "passed": true, "defined_clocks": [], "unconstrained_inputs": [],
        "unconstrained_outputs": [], "unconstrained_endpoints": 0, "missing_clock_groups": false,
        "issues": [], "summary": "fine", "sources_fingerprint": now(&project),
    }))
    .unwrap();
    let [about_cdc, about_sdc] = audited(&fixture, &project).map(Some);
    save_cdc_audit(root, &project.id, about_cdc, &cdc).unwrap();
    save_sdc_audit(root, &project.id, about_sdc, &sdc).unwrap();
    let first = now(&project);
    assert_eq!(saved(&project).unwrap(), [first.clone(), first.clone()]);

    // The layout is another one, so a run is outdated. The audits are not.
    project.macros[0].origin_um = Some((50.0, 60.0));
    assert_ne!(now(&project), first);
    assert_eq!(saved(&project).unwrap(), [now(&project), now(&project)]);

    let constraints = std::fs::read_to_string(root.join("sdc/top.sdc")).unwrap();
    fixture.put("sdc/top.sdc", "create_clock clk -period 3");
    assert_eq!(saved(&project).unwrap(), [now(&project), first.clone()]);
    fixture.put("sdc/top.sdc", &constraints);
    assert_eq!(saved(&project).unwrap(), [now(&project), now(&project)]);
    fixture.put("rtl/top.v", "module top(input clk, input d); endmodule");
    assert_eq!(saved(&project).unwrap(), [first.clone(), first.clone()]);

    // Those of a project that could not be read are never up to date.
    save_cdc_audit(root, &project.id, None, &cdc).unwrap();
    assert_eq!(saved(&project).unwrap()[0], first);
    fixture.put(".openhighway-work/chip/audits/cdc.json", "{");
    assert!(load_cdc_audit(root, &project).unwrap().is_none());
    clean_work_dir(root, &project.id, true).unwrap();
    assert!(load_sdc_audit(root, &project).unwrap().is_none());
}

/// All fingerprints of a digital project: of the flow, the two proofs, the audits, and the power.
fn all_of(fixture: &Fixture, project: &ProjectManifest) -> [String; 6] {
    let sources = sources_fingerprint(&fixture.root, project).unwrap();
    let [synth, pnr] = proofs(fixture, project).map(Option::unwrap);
    let [cdc, sdc] = audited(fixture, project);
    let power = power(fixture, project).unwrap();
    [sources, synth, pnr, cdc, sdc, power]
}

/// Which of them are other ones after setting a value.
fn changed_by(fixture: &Fixture, project: &ProjectManifest, key: &str, value: &Value) -> [bool; 6] {
    let mut changed = project.clone();
    changed.config.insert(key.into(), value.clone());
    let (before, after) = (all_of(fixture, project), all_of(fixture, &changed));
    std::array::from_fn(|i| before[i] != after[i])
}

#[test]
fn defaults_count_like_missing_settings() {
    let fixture = Fixture::new();
    // Defaults may be the names of files as well.
    for name in ["clk", "auto", "delay", "default"] {
        fixture.put(name, "text");
    }
    let mut project = chip(&fixture);
    // The constraints use the variables of the flows.
    let constraints = "create_clock $::env(CLOCK_PORT) -period $::env(CLOCK_PERIOD)\n";
    fixture.put("sdc/top.sdc", constraints);
    let blanks = [Value::Null, json!(""), json!("  "), json!([])];
    let maps = [
        Value::Null,
        json!(""),
        json!({}),
        json!("{}"),
        json!(" { } "),
    ];
    // Setting, ways to write its default, another value, and which fingerprints the other value changes.
    let flow = [true, false, false, false, false, true];
    let rtl = [true; 6];
    let timing = [true, false, false, false, true, true];
    let orfs = [
        (
            "hdl_frontend",
            vec![json!("auto"), json!(" auto ")],
            json!("slang"),
            rtl,
        ),
        ("synth_hierarchical", vec![json!(false)], json!(true), flow),
        (
            "clock_port",
            vec![json!("clk"), json!("clk ")],
            json!("clk2"),
            timing,
        ),
        (
            "clock_period_ns",
            vec![json!(10.0), json!(10)],
            json!(8),
            timing,
        ),
        (
            "core_utilization",
            vec![json!(40), json!(40.0)],
            json!(41),
            flow,
        ),
        (
            "place_density",
            vec![json!(0.6), json!(0.60)],
            json!(0.61),
            flow,
        ),
        ("abc_area", vec![json!("delay")], json!("area"), flow),
        ("build_as_macro", vec![json!(false)], json!(true), flow),
        ("core_margin", blanks.to_vec(), json!(2), flow),
        ("verilog_defines", blanks.to_vec(), json!("X=1"), rtl),
        ("extra_mk_vars", maps.to_vec(), json!({"SKIP_CTS": 1}), flow),
    ];
    let librelane = [
        ("USE_SLANG", vec![json!("auto")], json!("true"), rtl),
        ("SYNTH_NO_FLAT", vec![json!(false)], json!(true), rtl),
        ("CLOCK_PORT", vec![json!("clk")], json!("clk2"), timing),
        (
            "CLOCK_PERIOD",
            vec![json!(10.0), json!(10)],
            json!(8),
            timing,
        ),
        ("SYNTH_STRATEGY", blanks.to_vec(), json!("AREA 0"), flow),
        (
            "GRT_REPAIR_ANTENNAS",
            vec![json!("default")],
            json!("true"),
            flow,
        ),
        (
            "RUN_MAGIC_DRC",
            vec![json!("default")],
            json!("false"),
            flow,
        ),
        (
            "RUN_KLAYOUT_DRC",
            vec![json!("default")],
            json!("false"),
            flow,
        ),
        ("RUN_LVS", vec![json!("default")], json!("false"), flow),
        ("build_as_macro", vec![json!(false)], json!(true), flow),
        ("extra_json", maps.to_vec(), json!({"RUN_CTS": false}), flow),
    ];
    let sdc = [
        ("orfs", "custom_sdc_file", orfs.to_vec()),
        ("librelane", "PNR_SDC_FILE", librelane.to_vec()),
    ];
    for (backend_id, sdc_key, cases) in sdc {
        project.backend_id = backend_id.into();
        project.config = [(sdc_key.to_string(), json!("sdc/top.sdc"))].into();
        for (key, same, other, expected) in &cases {
            for value in same {
                let changed = changed_by(&fixture, &project, key, value);
                assert_eq!(changed, [false; 6], "{backend_id} {key} {value}");
            }
            let changed = changed_by(&fixture, &project, key, other);
            assert_eq!(changed, *expected, "{backend_id} {key} {other}");
        }
        // Constraints that the flow makes itself.
        let with_own = project.clone();
        project.config.clear();
        for value in &blanks {
            let changed = changed_by(&fixture, &project, sdc_key, value);
            assert_eq!(changed, [false; 6], "{backend_id} {sdc_key} {value}");
        }
        assert_ne!(all_of(&fixture, &project), all_of(&fixture, &with_own));
        // All at a time.
        let before = all_of(&fixture, &project);
        for (key, same, ..) in &cases {
            project.config.insert(key.to_string(), same[0].clone());
        }
        assert_eq!(all_of(&fixture, &project), before);
    }
}

#[test]
fn defaults_of_circuits_count_like_missing_settings() {
    let fixture = Fixture::new();
    fixture.put("out", "text");
    let mut project = converter(&fixture, "spice");
    project.config.clear();
    let of = |project: &ProjectManifest| sources_fingerprint(&fixture.root, project).unwrap();
    let before = of(&project);
    for (key, same, other) in [
        ("corners", json!("tt_25c,ss_125c,ff_m40c"), json!("tt_25c")),
        ("load_cap_pf", json!(1), json!(2)),
        ("output_node", json!("out"), json!("vout")),
        ("load_pdk_models", json!(true), json!(false)),
        ("max_parallel", json!(4.0), json!(2)),
        ("specs", json!(""), json!("dc_gain_db >= 60")),
        // Its default is that of the PDK.
        ("vdd_v", json!(null), json!(1.8)),
    ] {
        for (value, is_same) in [(same, true), (other, false)] {
            let mut project = project.clone();
            project.config.insert(key.into(), value.clone());
            assert_eq!(of(&project) == before, is_same, "{key} {value}");
        }
    }
}

#[test]
fn defaults_are_those_of_the_active_backend() {
    let fixture = Fixture::new();
    let mut project = chip(&fixture);
    // An extra variable replaces what the flow would use otherwise, so it is never left out.
    project.config = [("extra_mk_vars".into(), json!({"PLACE_DENSITY": 0.6}))].into();
    let with_extra = all_of(&fixture, &project);
    project.config.clear();
    assert_ne!(all_of(&fixture, &project)[0], with_extra[0]);
    // This one belongs to ORFS.
    let place_density = json!(0.6);
    let is_changed = |project: &ProjectManifest| {
        changed_by(&fixture, project, "place_density", &place_density)[0]
    };
    assert!(!is_changed(&project));
    project.backend_id = "librelane".into();
    assert!(is_changed(&project));
}

#[test]
fn empty_floorplans_count_like_none() {
    let fixture = Fixture::new();
    let mut project = chip(&fixture);
    for backend_id in ["orfs", "librelane"] {
        project.backend_id = backend_id.into();
        project.floorplan = None;
        let before = all_of(&fixture, &project);
        project.floorplan = Some(FloorplanPlan::default());
        assert_eq!(all_of(&fixture, &project), before);
        // One with something in it is not the same.
        project.floorplan.as_mut().unwrap().snap_grid_um = Some(0.46);
        assert_ne!(all_of(&fixture, &project)[0], before[0]);
    }
}
