use openhighway_core::{DiagnosticSeverity, PreflightRequest, ProjectManifest};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};

use crate::macro_checks::{MacroProblem, supply_pin_problems};
use crate::{blocked_strap_problems, narrow_channel_problems, placement_problems, preflight};

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    /// With a chip that has two instances of a macro.
    fn new(name: &str) -> Self {
        let name = format!("openhighway-v091-{name}-{}", std::process::id());
        let dir = Self(std::env::temp_dir().join(name));
        std::fs::create_dir_all(&dir.0).unwrap();
        let chip = "module chip (input clk, output [1:0] q);\n\
            blk u_a (.clk(clk), .q(q[0]));\nblk u_b (.clk(clk), .q(q[1]));\nendmodule\n";
        let stub = "(* blackbox *) module blk (input clk, output q); endmodule\n";
        std::fs::write(dir.0.join("chip.v"), chip).unwrap();
        std::fs::write(dir.0.join("blk.bb.v"), stub).unwrap();
        std::fs::write(dir.0.join("blk.gds"), "layout").unwrap();
        dir.use_layer("met4");
        dir
    }

    /// Makes the macro of 40 x 30 um with supply pins and an obstruction on the layer.
    fn use_layer(&self, layer: &str) {
        let pin = |name: &str, usage: &str, x: u32| {
            format!(
                " PIN {name}\n  DIRECTION INOUT ;\n  USE {usage} ;\n  PORT\n   LAYER m1 ;\n    RECT {x} 0 {} 30 ;\n  END\n END {name}\n",
                x + 2
            )
        };
        let text = format!(
            "MACRO blk\n CLASS BLOCK ;\n SIZE 40 BY 30 ;\n{}{} OBS\n  LAYER {layer} ;\n   RECT 0 0 40 30 ;\n END\nEND blk\n",
            pin("VDD", "POWER", 4),
            pin("VSS", "GROUND", 14)
        );
        std::fs::write(self.0.join("blk.lef"), text).unwrap();
    }

    fn workspace(&self) -> Workspace {
        Workspace::open(&self.0).unwrap()
    }
}

/// `changes` replace fields of the project.
fn project(changes: Value) -> ProjectManifest {
    let mut project = json!({
        "id": "p", "name": "p", "domain": "digital", "top_module": "chip",
        "source_files": ["chip.v", "blk.bb.v"], "pdk": "sky130hd", "backend_id": "orfs",
        "target": { "kind": "local" }, "config": { "clock_port": "clk" },
        "macros": [{ "name": "blk", "lef_path": "blk.lef", "gds_path": "blk.gds" }],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    });
    let changes = changes.as_object().unwrap().clone();
    project.as_object_mut().unwrap().extend(changes);
    serde_json::from_value(project).unwrap()
}

fn codes(problems: &[MacroProblem]) -> Vec<&str> {
    problems.iter().map(|problem| problem.code).collect()
}

#[test]
fn macros_on_the_layer_of_the_straps_are_found_before_a_run() {
    let dir = Dir::new("straps");
    let workspace = dir.workspace();
    for (pdk, backend, top, below) in [
        ("sky130hd", "orfs", "met5", "met4"),
        ("sky130hs", "orfs", "met5", "met4"),
        ("gf180", "orfs", "Metal5", "Metal4"),
        ("ihp-sg13g2", "orfs", "TopMetal2", "TopMetal1"),
        ("nangate45", "orfs", "metal7", "metal6"),
        ("asap7", "orfs", "M6", "M5"),
        ("sky130A", "librelane", "met5", "met4"),
        ("gf180mcuD", "librelane", "Metal5", "Metal4"),
        ("ihp-sg13g2", "librelane", "TopMetal2", "TopMetal1"),
    ] {
        let mut chip = project(json!({ "pdk": pdk, "backend_id": backend }));
        dir.use_layer(below);
        assert_eq!(blocked_strap_problems(&workspace, &chip), [], "{pdk}");
        dir.use_layer(top);
        let problems = blocked_strap_problems(&workspace, &chip);
        assert_eq!(codes(&problems), ["macro_blocks_top_straps"], "{pdk}");
        assert_eq!(problems[0].severity, DiagnosticSeverity::Warning);
        for text in [
            &format!("The macro 'blk' has shapes on {top},"),
            "PDN-0233",
            "PSM-0069",
            "\"Build as Hard Macro\"",
            "package it again",
        ] {
            assert!(problems[0].message.contains(text), "{problems:?}");
        }
        // Without a place in the floorplan as well, and in all lists.
        assert_eq!(placement_problems(&workspace, &chip), problems);

        // A block for a larger chip has no straps on the highest layer, but on the one below.
        chip.config.insert("build_as_macro".into(), json!(true));
        assert_eq!(blocked_strap_problems(&workspace, &chip), []);
        dir.use_layer(below);
        let problems = blocked_strap_problems(&workspace, &chip);
        assert_eq!(codes(&problems), ["macro_blocks_top_straps"], "{pdk}");
        assert!(problems[0].message.contains("Turn it off"), "{problems:?}");
    }
}

#[test]
fn macros_on_the_layer_of_the_straps_may_be_wanted() {
    let dir = Dir::new("wanted");
    let workspace = dir.workspace();
    dir.use_layer("met5");
    let own = |power: Value| {
        json!([{
            "name": "blk", "lef_path": "blk.lef", "gds_path": "blk.gds",
            "power": { "vdd_pin": "VDD", "gnd_pin": "VSS", "connect_pdn": power },
        }])
    };
    let librelane = |extra: Value| json!({ "pdk": "sky130A", "backend_id": "librelane", "config": { "extra_json": extra } });
    for (changes, is_found) in [
        (json!({ "macros": own(json!(true)) }), true),
        (json!({ "macros": own(json!(false)) }), false),
        (json!({ "config": { "PDN_TCL": "own.tcl" } }), false),
        (
            json!({ "config": { "extra_mk_vars": { "PDN_TCL": "own.tcl" } } }),
            false,
        ),
        (librelane(json!({})), true),
        (librelane(json!({ "PDN_CFG": "own.tcl" })), false),
        (
            librelane(json!({ "PDN_MACRO_CONNECTIONS": ["u_a a b c d"] })),
            false,
        ),
        // Nothing is known about it, and a missing file is reported elsewhere.
        (json!({ "pdk": "own" }), false),
        (
            json!({ "macros": [{ "name": "blk", "lef_path": "no.lef", "gds_path": "" }] }),
            false,
        ),
    ] {
        let found = blocked_strap_problems(&workspace, &project(changes.clone()));
        assert_eq!(!found.is_empty(), is_found, "{changes}");
    }

    // There is no flow that could draw this one again.
    let analog = json!({ "macros": [{
        "name": "blk", "lef_path": "blk.lef", "gds_path": "blk.gds", "kind": "analog",
    }] });
    let found = blocked_strap_problems(&workspace, &project(analog));
    assert!(found[0].message.contains("Draw its layout without met5"));
}

/// A chip whose core goes from 10 to 210 um, with these places of the macros in it.
fn placed(backend: &str, places: &[(&str, f64, f64, Value)]) -> ProjectManifest {
    let places = places.iter().map(|(name, x, y, halo)| {
        json!({
            "instance_name": name, "macro_name": "blk", "x_um": x, "y_um": y, "orientation": "N",
            "halo_um": halo,
        })
    });
    let plan = json!({
        "die_area_um": [0, 0, 220, 220], "core_area_um": [10, 10, 210, 210],
        "macro_placements": places.collect::<Vec<_>>(),
    });
    project(json!({ "backend_id": backend, "floorplan": plan }))
}

#[test]
fn narrow_strips_beside_macros_are_found_before_a_run() {
    let dir = Dir::new("strips");
    let workspace = dir.workspace();
    let none = Value::Null;
    let halo = |um: f64| json!([um, um, um, um]);
    let edges = |x: f64, y: f64, halo: &Value| {
        let chip = placed("orfs", &[("u_a", x, y, halo.clone())]);
        let found = narrow_channel_problems(&workspace, &chip);
        // One for each macro, with all of its edges.
        assert!(found.len() <= 1, "{found:?}");
        let message = found.into_iter().next().map(|problem| {
            assert_eq!(problem.code, "narrow_macro_channel");
            assert_eq!(problem.severity, DiagnosticSeverity::Warning);
            assert_eq!(problem.instance.as_deref(), Some("u_a"));
            problem.message
        });
        message.unwrap_or_default()
    };
    for (x, y, halo, expected) in [
        (100.0, 100.0, &none, ""),
        // Up to the edge, and a strip without space for cells.
        (10.0, 12.0, &none, ""),
        (30.0, 30.0, &none, ""),
        (12.1, 100.0, &none, "2.1 um at the left edge"),
        (100.0, 29.9, &none, "19.9 um at the bottom edge"),
        (165.0, 100.0, &none, "5 um at the right edge"),
        (
            155.0,
            165.0,
            &none,
            "15 um at the right edge, 15 um at the top edge",
        ),
        // The halo keeps cells out of a part of the strip, or out of all of it.
        (35.0, 100.0, &halo(10.0), "15 um at the left edge"),
        (25.0, 100.0, &halo(15.0), ""),
    ] {
        let found = edges(x, y, halo);
        match expected {
            "" => assert_eq!(found, "", "{x} {y}"),
            _ => assert!(found.contains(expected), "{x} {y}: {found}"),
        }
    }

    for (x, y, halo, expected) in [
        (105.0, 100.0, &none, Some("5 um is free")),
        (100.0, 100.0, &none, None),
        (120.0, 100.0, &none, None),
        // Above each other, and with a part of the sides only.
        (90.0, 142.0, &none, Some("12 um is free")),
        // Only the corners are close.
        (105.0, 135.0, &none, None),
        (105.0, 100.0, &halo(2.5), None),
        // On top of each other, which is another problem.
        (80.0, 100.0, &none, None),
    ] {
        let places = [
            ("u_a", 60.0, 100.0, halo.clone()),
            ("u_b", x, y, halo.clone()),
        ];
        let found = narrow_channel_problems(&workspace, &placed("orfs", &places));
        assert_eq!(found.len(), usize::from(expected.is_some()), "{found:?}");
        if let Some(expected) = expected {
            assert_eq!(found[0].code, "narrow_macro_channel");
            let message = &found[0].message;
            assert!(message.contains(expected), "{message}");
            assert!(message.contains("between 'u_a' and 'u_b'"), "{message}");
        }
    }
}

#[test]
fn narrow_strips_depend_on_the_flow() {
    let dir = Dir::new("flows");
    let workspace = dir.workspace();
    let count = |chip: &ProjectManifest| narrow_channel_problems(&workspace, chip).len();
    let near = |backend| placed(backend, &[("u_a", 25.0, 100.0, Value::Null)]);
    assert_eq!(count(&near("orfs")), 1);
    // The macros of LibreLane have a halo of 10 um on their own.
    let mut chip = near("librelane");
    let found = narrow_channel_problems(&workspace, &chip);
    assert!(found[0].message.contains("5 um at the left"), "{found:?}");
    let extra = json!({ "FP_MACRO_HORIZONTAL_HALO": 15 });
    chip.config.insert("extra_json".into(), extra);
    assert_eq!(count(&chip), 0);
    assert_eq!(count(&near("spice")), 0);

    // The core that ORFS makes leaves 10 um at each edge of such a die.
    let mut chip = near("orfs");
    chip.floorplan.as_mut().unwrap().core_area_um = None;
    assert_eq!(count(&chip), 1);
    // Without a die, the core depends on the cells.
    chip.floorplan.as_mut().unwrap().die_area_um = None;
    assert_eq!(count(&chip), 0);
    let area = json!({ "DIE_AREA": "0 0 220 220", "CORE_AREA": "10 10 210 210" });
    chip.config.insert("extra_mk_vars".into(), area);
    assert_eq!(count(&chip), 1);
}

#[test]
fn problems_with_the_places_of_macros_are_in_all_lists() {
    let dir = Dir::new("lists");
    dir.use_layer("met5");
    let workspace = dir.workspace();
    let none = Value::Null;
    let places = [
        ("u_a", 60.0, 100.0, none.clone()),
        ("u_b", 105.0, 100.0, none),
    ];
    let project = placed("orfs", &places);
    let expected = ["macro_blocks_top_straps", "narrow_macro_channel"];
    let found = placement_problems(&workspace, &project);
    assert_eq!(codes(&found), expected, "{found:#?}");
    let issues = preflight(&workspace, &PreflightRequest { project })
        .unwrap()
        .issues;
    for code in expected {
        let found: Vec<_> = issues.iter().filter(|issue| issue.code == code).collect();
        assert_eq!(found.len(), 1, "{issues:#?}");
        assert_eq!(found[0].severity, DiagnosticSeverity::Warning);
        assert!(found[0].detail.ends_with('.'), "{}", found[0].detail);
    }
}

#[test]
fn supply_pins_must_be_in_the_lef_file() {
    let dir = Dir::new("supply");
    let workspace = dir.workspace();
    let chip = |vdd: &str, gnd: &str, connect: bool, changes: Value| {
        let mut chip = project(changes);
        let power = json!({ "vdd_pin": vdd, "gnd_pin": gnd, "connect_pdn": connect });
        chip.macros[0].power = serde_json::from_value(power).unwrap();
        chip
    };
    for backend in ["orfs", "librelane"] {
        let chip = chip("vccd1", "vss", true, json!({ "backend_id": backend }));
        let problems = supply_pin_problems(&workspace, &chip);
        assert_eq!(codes(&problems), ["unknown_supply_pin"; 2]);
        for (problem, texts) in problems.iter().zip([
            ["power pin of the macro 'blk' is set to 'vccd1'", "'VDD'"],
            ["ground pin of the macro 'blk' is set to 'vss'", "'VSS'"],
        ]) {
            assert_eq!(problem.severity, DiagnosticSeverity::Warning);
            for text in texts.into_iter().chain(["its LEF file 'blk.lef'"]) {
                assert!(problem.message.contains(text), "{}", problem.message);
            }
        }
        // In the floorplan editor and before a run, but it does not prevent the run.
        assert!(codes(&placement_problems(&workspace, &chip)).contains(&"unknown_supply_pin"));
        let request = PreflightRequest { project: chip };
        let issues = preflight(&workspace, &request).unwrap().issues;
        let found = issues.iter().filter(|i| i.code == "unknown_supply_pin");
        assert_eq!(found.count(), 2, "{issues:#?}");
    }

    let own_grid = json!({ "config": { "clock_port": "clk", "PDN_TCL": "pdn.tcl" } });
    for chip in [
        chip("VDD", " VSS ", true, json!({})),
        chip("", "VSS", true, json!({})),
        // Someone else connects them.
        chip("vccd1", "vssd1", false, json!({})),
        chip("vccd1", "vssd1", true, own_grid),
        project(json!({})),
    ] {
        assert_eq!(supply_pin_problems(&workspace, &chip), []);
    }
    // Nothing is known about the pins of a macro that is not in the file, or without a file.
    let mut other = chip("vccd1", "vssd1", true, json!({}));
    other.macros[0].name = "other".into();
    assert_eq!(supply_pin_problems(&workspace, &other), []);
    std::fs::remove_file(dir.0.join("blk.lef")).unwrap();
    let chip = chip("vccd1", "vssd1", true, json!({}));
    assert_eq!(supply_pin_problems(&workspace, &chip), []);
}
