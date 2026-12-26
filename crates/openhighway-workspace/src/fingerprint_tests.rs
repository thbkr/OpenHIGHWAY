//! Tests of the fingerprints of projects with digital and analog circuits.

use openhighway_core::{DesignDomain, ProjectManifest};
use serde_json::{Value, json};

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
