use openhighway_core::{
    CoreError, DiagnosticSeverity, FloorplanPlan, FloorplanValidationResponse, IoPinGroup,
    MacroInstancePlacement, MacroPowerConfig, MacroReference, PinEdge, ProjectManifest,
};
use openhighway_workspace::{Workspace, inspect_macro_lef};
use serde_json::json;
use std::path::PathBuf;

use super::*;

const SRAM: &str = r##"# Written by a memory compiler
VERSION 5.7 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
PROPERTYDEFINITIONS
  MACRO CatenaDesignType STRING ;
END PROPERTYDEFINITIONS
LAYER met4
  TYPE ROUTING ;
  WIDTH 0.3 ;
END met4
MACRO other
  CLASS CORE ;
  SIZE 1 BY 2 ;
END other
MACRO sram_1k
  CLASS BLOCK ;
  ORIGIN 10 5 ;
  FOREIGN sram_1k -10.000 -5.000 ;
  SIZE 100.5 BY 40 ;
  SYMMETRY X Y R90 ;
  PIN clk
    DIRECTION INPUT ;
    USE CLOCK ;
    PORT
      LAYER met3 ;
        RECT -10 0 -9.5 0.4 ;
    END
  END clk
  PIN dout[0]
    DIRECTION OUTPUT TRISTATE ;
    PORT
      LAYER met4 ;
        RECT MASK 1 20 -5 20.3 -4.5;
      LAYER met2 ;
        POLYGON 21 -5 22 -5 22 -4 ;
        VIA 21 -5 M4M5 ;
    END
    PORT
      LAYER met4 ;
        RECT ITERATE 30 -5 30.3 -4.5 DO 3 BY 1 STEP 2 0 ;
    END
  END dout[0]
  PIN vdd
    DIRECTION INOUT ; USE POWER ;
  END vdd
  PIN gnd
    DIRECTION INOUT ; USE GROUND ;
  END gnd
  OBS
    LAYER met1 SPACING 0.14 ;
      RECT 0 0 100 40 ;
  END
END sram_1k
END LIBRARY
"##;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("ip")).unwrap();
        for (file, content) in [
            ("ip/sram_1k.lef", SRAM),
            ("ip/sram_1k.gds", ""),
            ("ip/sram_1k.lib", ""),
        ] {
            std::fs::write(dir.join(file), content).unwrap();
        }
        Self(dir)
    }

    fn workspace(&self) -> Workspace {
        Workspace::open(&self.0).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn reference(name: &str) -> MacroReference {
    MacroReference {
        name: name.into(),
        lef_path: format!("ip/{name}.lef"),
        gds_path: format!("ip/{name}.gds"),
        lib_path: Some(format!("ip/{name}.lib")),
        origin_um: None,
        orientation: None,
        power: Some(power("vdd", "gnd")),
        kind: None,
    }
}

fn power(vdd_pin: &str, gnd_pin: &str) -> MacroPowerConfig {
    MacroPowerConfig {
        vdd_pin: vdd_pin.into(),
        gnd_pin: gnd_pin.into(),
        connect_pdn: true,
    }
}

fn placement(instance: &str, x_um: f64, y_um: f64, orientation: &str) -> MacroInstancePlacement {
    MacroInstancePlacement {
        instance_name: instance.into(),
        macro_name: "sram_1k".into(),
        x_um,
        y_um,
        orientation: orientation.into(),
        halo_um: None,
        locked: false,
    }
}

fn project(placements: Vec<MacroInstancePlacement>) -> ProjectManifest {
    let mut project: ProjectManifest = serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": "top", "source_files": [], "target": { "kind": "local", "tool_root": null },
        "config": {}, "macros": [], "created_at": "2026-01-01T00:00:00Z",
        "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap();
    project.macros = vec![reference("sram_1k")];
    project.floorplan = Some(FloorplanPlan {
        die_area_um: Some([0.0, 0.0, 300.0, 200.0]),
        core_area_um: Some([10.0, 10.0, 290.0, 190.0]),
        macro_placements: placements,
        ..Default::default()
    });
    project
}

fn codes(response: &FloorplanValidationResponse) -> Vec<(&str, Option<&str>)> {
    let issues = response.issues.iter();
    let codes = issues.map(|i| (i.code.as_str(), i.instance_name.as_deref()));
    codes.collect()
}

#[test]
fn reads_a_macro() {
    let dir = Dir::new("lef");
    let info = inspect_macro_lef(&dir.workspace(), "./ip/sram_1k.lef").unwrap();
    assert_eq!(info.lef_path, "ip/sram_1k.lef");
    assert_eq!(info.macro_name, "sram_1k");
    assert_eq!((info.width_um, info.height_um), (100.5, 40.0));
    assert_eq!(info.class_name.as_deref(), Some("BLOCK"));
    let pins: Vec<_> = info
        .pins
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.direction.as_deref(),
                p.layer.as_deref(),
                p.bounds_um,
            )
        })
        .collect();
    assert_eq!(
        pins,
        [
            // Relative to the lower-left corner, not to the origin of the file.
            (
                "clk",
                Some("INPUT"),
                Some("met3"),
                Some([0.0, 5.0, 0.5, 5.4])
            ),
            (
                "dout[0]",
                Some("OUTPUT TRISTATE"),
                Some("met4"),
                Some([30.0, 0.0, 44.3, 1.0])
            ),
            ("vdd", Some("INOUT"), None, None),
            ("gnd", Some("INOUT"), None, None),
        ]
    );
    assert_eq!(info.power_pins, ["vdd"]);
    assert_eq!(info.ground_pins, ["gnd"]);

    // Named otherwise than what is in it.
    std::fs::write(dir.0.join("ip/lib.LEF"), SRAM).unwrap();
    let info = inspect_macro_lef(&dir.workspace(), "ip/lib.LEF").unwrap();
    assert_eq!(info.macro_name, "other");
}

#[test]
fn finds_supply_pins() {
    let supplies = |pins: &[(&str, &str)]| {
        let pins = pins.iter();
        let pins = pins.map(|(name, text)| format!("  PIN {name}\n    {text}\n  END {name}\n"));
        let pins: String = pins.collect();
        let text = format!("MACRO a\n  SIZE 1 BY 2 ;\n{pins}END a\n");
        let info = openhighway_workspace::find_macro(&text, "a.lef", "a").unwrap();
        (info.power_pins, info.ground_pins)
    };
    let check = |pins: &[(&str, &str)], power: &[&str], ground: &[&str]| {
        let found = supplies(pins);
        assert_eq!(found.0, power, "{pins:?}");
        assert_eq!(found.1, ground, "{pins:?}");
    };
    // Whatever their names are. The main one comes first.
    let shape = "PORT\n LAYER m4 ;\n RECT 0 0 1 1 ;\n END\n USE power ;";
    check(
        &[
            ("clk", "USE CLOCK ;"),
            ("VSS!", "DIRECTION INOUT ; USE GROUND ;"),
            ("VDDARRAY!", "USE POWER ; DIRECTION INOUT ;"),
            ("VDD!", shape),
            // Not one of them, as the file tells which are.
            ("VPWR", "DIRECTION INPUT ;"),
        ],
        &["VDD!", "VDDARRAY!"],
        &["VSS!"],
    );
    // By name, if the file does not tell. The first ones are the most usual.
    let pins = ["a", "vssd1", "VDDX", "vdd", "vgnd", "Vccd1"];
    check(
        &pins.map(|pin| (pin, "DIRECTION INOUT ;")),
        &["Vccd1", "vdd"],
        &["vssd1", "vgnd"],
    );
    check(
        &[("VSSE", ""), ("VDDCE", ""), ("VDD", "USE SIGNAL ;")],
        &["VDD", "VDDCE"],
        &["VSSE"],
    );
    // Connections of wells are the last choice, even if only they are told to be supplies.
    let on = |layer: &str| format!("PORT\n LAYER {layer} ;\n RECT 0 0 1 1 ;\n END\n");
    let (well, metal) = (on("nwell") + "USE POWER ;", on("nwell") + &on("met4"));
    let (substrate, power) = (on("pwell") + "USE GROUND ;", metal.clone() + "USE POWER ;");
    check(
        &[
            ("VPB", &well),
            ("VNB", &substrate),
            ("VPWR", &power),
            ("VGND", "USE GROUND ;"),
        ],
        &["VPWR", "VPB"],
        &["VGND", "VNB"],
    );
    check(
        &[
            ("VPB", &well),
            ("VNB", &substrate),
            ("VPWR", &metal),
            ("VGND", &metal),
        ],
        &["VPWR", "VPB"],
        &["VGND", "VNB"],
    );
    // Only one of the two is told.
    check(
        &[("vccd1", "USE POWER ;"), ("VDD", ""), ("vssd1", "")],
        &["vccd1"],
        &["vssd1"],
    );
    check(&[("VSS", "USE POWER ;"), ("a", "")], &["VSS"], &[]);
}

#[test]
fn refuses_files_that_are_not_macros() {
    let dir = Dir::new("lef-errors");
    let inspect = |path: &str| inspect_macro_lef(&dir.workspace(), path).unwrap_err();
    for path in ["../secret.lef", "/etc/secret.lef", "ip/../../x.lef"] {
        assert!(matches!(inspect(path), CoreError::Config(_)), "{path}");
    }
    assert!(matches!(inspect("ip/none.lef"), CoreError::NotFound(_)));
    let message = inspect("ip/sram_1k.gds").to_string();
    assert!(message.contains("not a .lef file"), "{message}");
    for (content, problem) in [
        ("", "has no MACRO"),
        ("module top; endmodule", "has no MACRO"),
        ("\u{0}\u{6}\u{2}", "has no MACRO"),
        ("MACRO a\n CLASS BLOCK ;\nEND a", "SIZE of the macro 'a'"),
        ("MACRO a\n SIZE 1 BY 2 ;\n", "ends within the macro 'a'"),
        ("MACRO a\n SIZE 1 2 ;\nEND a", "in line 2"),
        ("MACRO a\n SIZE 0 BY 2 ;\nEND a", "in line 2"),
        ("MACRO a\n SIZE 1 BY nan ;\nEND a", "in line 2"),
        (
            "MACRO a\n SIZE 1 BY 2 ;\nEND b",
            "'END b' instead of 'END a'",
        ),
        (
            "MACRO a\nPIN p\nPORT\nLAYER m1 ;\nRECT 0 0 1 ;\nEND\nEND p\nEND a",
            "needs 4 numbers instead of '0 0 1' in line 5",
        ),
        ("MACRO a\nPIN p\nPORT\nLAYER m1 ;", "ends within PORT"),
        ("MACRO", "incomplete"),
    ] {
        std::fs::write(dir.0.join("ip/bad.lef"), content).unwrap();
        let error = inspect("ip/bad.lef");
        assert!(matches!(error, CoreError::Config(_)), "{error}");
        assert!(error.to_string().contains(problem), "{content}: {error}");
    }
}

#[test]
fn accepts_a_good_floorplan() {
    let dir = Dir::new("plan");
    let mut project = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        // Next to the first one.
        placement("u_b", 110.5, 10.0, "FS"),
        // 40 x 100.5
        placement("u_c", 250.0, 89.5, "FW"),
    ]);
    let response = validate_floorplan(&dir.workspace(), &project);
    assert_eq!(codes(&response), []);
    assert!(response.valid);
    assert_eq!(response.macro_area_um2, 3.0 * 100.5 * 40.0);
    assert_eq!(response.core_area_um2, Some(280.0 * 180.0));
    let coverage = response.macro_coverage_pct.unwrap();
    assert!((coverage - 23.928).abs() < 1e-3, "{coverage}");

    project.floorplan = None;
    let response = validate_floorplan(&dir.workspace(), &project);
    assert!(response.valid && response.issues.is_empty());
    assert_eq!(
        (response.core_area_um2, response.macro_coverage_pct),
        (None, None)
    );
}

#[test]
fn finds_macros_in_wrong_places() {
    let dir = Dir::new("places");
    let check = |project: &ProjectManifest| validate_floorplan(&dir.workspace(), project);
    let turned = |orientation| check(&project(vec![placement("u_a", 240.0, 50.0, orientation)]));
    for fits in ["E", "W", "FE", "FW"] {
        assert!(turned(fits).valid, "{fits}");
    }
    for sticks_out in ["N", "S", "FN", "FS"] {
        let response = turned(sticks_out);
        assert_eq!(codes(&response), [("macro_out_of_bounds", Some("u_a"))]);
        assert!(!response.valid);
    }
    let response = turned("R90");
    assert_eq!(codes(&response), [("invalid_orientation", Some("u_a"))]);

    let mut plan = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        placement("u_b", 100.0, 30.0, "N"),
    ]);
    let both = [
        ("macro_overlap", Some("u_a")),
        ("macro_overlap", Some("u_b")),
    ];
    let response = check(&plan);
    assert_eq!(codes(&response), both);
    assert!(response.issues[0].message.contains("overlap"));

    let placements = |plan: &mut ProjectManifest, f: &dyn Fn(&mut MacroInstancePlacement)| {
        f(&mut plan.floorplan.as_mut().unwrap().macro_placements[1]);
    };
    // 4.5 um apart.
    placements(&mut plan, &|b| b.x_um = 115.0);
    assert!(check(&plan).valid);
    placements(&mut plan, &|b| b.halo_um = Some([5.0, 0.0, 0.0, 0.0]));
    let response = check(&plan);
    assert_eq!(codes(&response), both);
    assert_eq!(response.issues[0].message, "'u_a' is in the halo of 'u_b'");
    // On the other side, it does not matter.
    placements(&mut plan, &|b| b.halo_um = Some([4.5, 9.0, 9.0, 9.0]));
    assert!(check(&plan).valid);
    placements(&mut plan, &|b| b.halo_um = Some([-1.0, 0.0, 0.0, 0.0]));
    let narrow = ("narrow_macro_channel", Some("u_a"));
    assert_eq!(
        codes(&check(&plan)),
        [("invalid_halo", Some("u_b")), narrow]
    );
}

#[test]
fn placements_have_to_be_instances_of_the_rtl() {
    let dir = Dir::new("instances");
    let rtl = "module chip (input clk);\n sram_1k u_a (.clk(clk));\n bank u_bank (.clk(clk));\nendmodule\n\
        module bank (input clk); sram_1k u_ram (.clk(clk)); endmodule\n";
    std::fs::write(dir.0.join("chip.v"), rtl).unwrap();
    let mut project = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        placement("u_bank/u_sram", 10.0, 80.0, "N"),
    ]);
    project.top_module = "chip".into();
    project.source_files = vec!["chip.v".into()];
    let response = validate_floorplan(&dir.workspace(), &project);
    assert!(!response.valid);
    let expected = ("unknown_macro_instance", Some("u_bank/u_sram"));
    assert!(codes(&response).contains(&expected), "{response:?}");
    assert!(!codes(&response).contains(&("unknown_macro_instance", Some("u_a"))));
    // It tells how the instance is really called.
    let mut messages = response.issues.iter().map(|issue| &issue.message);
    assert!(messages.any(|m| m.contains("u_bank/u_ram") || m.contains("u_bank.u_ram")));

    let plan = project.floorplan.as_mut().unwrap();
    plan.macro_placements[1].instance_name = "u_bank/u_ram".into();
    let response = validate_floorplan(&dir.workspace(), &project);
    assert!(response.valid && response.issues.is_empty(), "{response:?}");
}

#[test]
fn finds_missing_macros_and_files() {
    let dir = Dir::new("missing");
    let mut project = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        placement("u_a", 10.0, 80.0, "N"),
    ]);
    let plan = project.floorplan.as_mut().unwrap();
    plan.macro_placements[1].macro_name = "rom".into();
    project.macros[0].gds_path = "ip/none.gds".into();
    project.macros[0].lib_path = Some("../lib/x.lib".into());
    let mut pdk = reference("pll");
    pdk.lef_path = "/foss/pdks/pll.lef".into();
    pdk.gds_path.clear();
    pdk.lib_path = None;
    project.macros.push(pdk);
    let response = validate_floorplan(&dir.workspace(), &project);
    assert_eq!(
        codes(&response),
        [
            ("missing_macro_file", None),
            ("missing_macro_file", None),
            ("missing_macro_file", None),
            ("missing_macro_file", None),
            ("duplicate_instance", Some("u_a")),
            ("missing_macro_ref", Some("u_a")),
        ]
    );
    let severities: Vec<_> = response.issues.iter().map(|i| i.severity).collect();
    use DiagnosticSeverity::{Error, Warning};
    assert_eq!(severities, [Error, Error, Warning, Warning, Error, Error]);
    // The one that is known.
    assert_eq!(response.macro_area_um2, 100.5 * 40.0);
}

#[test]
fn warns_about_coverage_sizes_and_pins() {
    let dir = Dir::new("warnings");
    let mut project = project(vec![placement("u_a", 0.0, 0.0, "N")]);
    let plan = project.floorplan.as_mut().unwrap();
    plan.core_area_um = None;
    plan.die_area_um = Some([0.0, 0.0, 110.0, 50.0]);
    let group = |edge, patterns: &[&str], spacing_multiplier| IoPinGroup {
        edge,
        patterns: patterns.iter().map(|p| p.to_string()).collect(),
        spacing_multiplier,
    };
    plan.io_pin_groups = vec![
        group(PinEdge::North, &["clk", "data_.*", "clk"], None),
        group(PinEdge::South, &["^clk$", "rst"], Some(2.0)),
        group(PinEdge::West, &["clk", "(a"], Some(-1.0)),
    ];
    let response = validate_floorplan(&dir.workspace(), &project);
    assert_eq!(
        codes(&response),
        [
            ("high_macro_coverage", None),
            ("narrow_macro_channel", Some("u_a")),
            ("duplicate_pin_pattern", None),
            ("invalid_pin_spacing", None),
            ("invalid_pin_pattern", None),
        ]
    );
    assert!(edge_pins(&project).is_err());
    let plan = project.floorplan.as_mut().unwrap();
    plan.io_pin_groups.pop();
    assert!(validate_floorplan(&dir.workspace(), &project).valid);
    let edges = edge_pins(&project).unwrap();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].patterns, [r"clk(\[\d+\])?", "data_.*"]);
    assert_eq!(edges[1].patterns, [r"rst(\[\d+\])?"]);
    assert_eq!(edges[1].spacing, Some(2.0));

    // Whatever is more specific goes first, and then whatever comes first.
    let plan = project.floorplan.as_mut().unwrap();
    plan.io_pin_groups = vec![
        group(PinEdge::East, &["d_*", "clk"], None),
        group(
            PinEdge::West,
            &["d_valid", "d_en[0]", "d_e.*|x", "c[3]"],
            Some(3.0),
        ),
        group(PinEdge::East, &["d_en", "c[*]"], Some(1.5)),
    ];
    let edges = edge_pins(&project).unwrap();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].spacing, Some(1.5));
    assert_eq!(
        edges[0].patterns,
        [
            r"(?!(?:d_valid(\[\d+\])?|d_en\[0\]|d_en(\[\d+\])?)$)d_.*",
            r"clk(\[\d+\])?",
            r"(?!(?:d_en\[0\])$)d_en(\[\d+\])?",
            r"(?!(?:c\[3\])$)c\[\d+\]",
        ]
    );
    assert_eq!(
        edges[1].patterns,
        [
            r"d_valid(\[\d+\])?",
            r"d_en\[0\]",
            concat!(
                r"(?!(?:d_.*|clk(\[\d+\])?|d_valid(\[\d+\])?|d_en\[0\]|c\[3\]|d_en(\[\d+\])?",
                r"|c\[\d+\])$)(?:d_e.*|x)"
            ),
            r"c\[3\]",
        ]
    );

    // The settings of the backend win.
    project
        .config
        .insert("die_area".into(), json!("0 0 400 400"));
    let response = validate_floorplan(&dir.workspace(), &project);
    assert_eq!(response.core_area_um2, Some(160_000.0));
    assert_eq!(codes(&response)[0].0, "die_area_conflict");
    project.config.insert("die_area".into(), json!("0 0 400"));
    let response = validate_floorplan(&dir.workspace(), &project);
    assert_eq!(codes(&response)[0].0, "invalid_die_area");
    assert_eq!(codes(&response)[1].0, "missing_die_area");
}

#[test]
fn placements_for_scripts_are_checked() {
    let good = project(vec![placement("u_core/g[1].u_a", -0.0, 10.0, "FE")]);
    let placed = placed_macros(&good).unwrap();
    assert_eq!(placed[0].location, [0.0, 10.0]);
    assert!(placed[0].location[0].is_sign_positive());
    assert_eq!(placed[0].orientation.openroad_name(), "MYR90");
    let refused = |change: &dyn Fn(&mut ProjectManifest)| {
        let mut project = good.clone();
        change(&mut project);
        matches!(placed_macros(&project), Err(CoreError::Config(_)))
    };
    fn first(project: &mut ProjectManifest) -> &mut MacroInstancePlacement {
        &mut project.floorplan.as_mut().unwrap().macro_placements[0]
    }
    assert!(!refused(&|_| {}));
    for name in ["", "a b", "a;exit", "$a", "a}", "[exec ls]", "a\\"] {
        assert!(refused(&|p| first(p).instance_name = name.into()), "{name}");
        assert!(refused(&|p| p.macros[0].name = name.into()), "{name}");
    }
    assert!(refused(&|p| first(p).orientation = "n".into()));
    assert!(refused(&|p| first(p).macro_name = "rom".into()));
    assert!(refused(&|p| first(p).x_um = f64::NAN));
    assert!(refused(&|p| {
        let placement = first(p).clone();
        p.floorplan
            .as_mut()
            .unwrap()
            .macro_placements
            .push(placement);
    }));
    for path in ["", "../a.lef", "a b.lef", "a;b.lef", "$(shell ls).lef"] {
        assert!(refused(&|p| p.macros[0].lef_path = path.into()), "{path}");
    }
    assert!(refused(&|p| p.macros[0].gds_path = "a/../../b".into()));
    assert!(refused(&|p| p.macros[0].lib_path = Some("*.lib".into())));
}

#[test]
fn warns_about_macros_without_power() {
    let dir = Dir::new("power");
    let mut project = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        placement("u_b", 10.0, 110.0, "N"),
    ]);
    let check = |project: &ProjectManifest| validate_floorplan(&dir.workspace(), project);
    let warning = [("macro_missing_power_pins", Some("u_a"))];
    assert_eq!(codes(&check(&project)), []);

    project.macros[0].power = None;
    // Not placed, so there is nothing to connect.
    for extension in ["lef", "gds", "lib"] {
        let text = SRAM.replace("sram_1k", "rom");
        std::fs::write(dir.0.join(format!("ip/rom.{extension}")), text).unwrap();
    }
    project.macros.push(reference("rom"));
    project.macros[1].power = None;
    let response = check(&project);
    assert_eq!(codes(&response), warning);
    assert!(response.valid);
    assert_eq!(response.issues[0].severity, DiagnosticSeverity::Warning);
    let message = &response.issues[0].message;
    assert!(message.contains("'sram_1k'") && message.contains("'PDN_TCL'"));
    project.backend_id = "librelane".into();
    let message = check(&project).issues.remove(0).message;
    assert!(message.contains("'PDN_MACRO_CONNECTIONS'"), "{message}");

    for (backend, key, setting) in [
        ("orfs", "extra_mk_vars", "PDN_TCL"),
        ("librelane", "extra_json", "PDN_MACRO_CONNECTIONS"),
        ("librelane", "extra_json", "FP_PDN_MACRO_HOOKS"),
    ] {
        project.backend_id = backend.into();
        project
            .config
            .insert(key.into(), json!({ setting: "own.tcl" }));
        assert_eq!(codes(&check(&project)), [], "{setting}");
        // Left from another backend.
        project.backend_id = if backend == "orfs" {
            "librelane"
        } else {
            "orfs"
        }
        .into();
        assert_eq!(codes(&check(&project)), warning, "{setting}");
        project.backend_id = backend.into();
        project.config.insert(key.into(), json!({ "OTHER": "1" }));
        assert_eq!(codes(&check(&project)), warning, "{setting}");
    }

    let mut check_power = |vdd: &str, gnd: &str, connect_pdn| {
        project.macros[0].power = Some(MacroPowerConfig {
            connect_pdn,
            ..power(vdd, gnd)
        });
        let response = check(&project);
        let codes = response.issues.into_iter().map(|issue| issue.code);
        let codes: Vec<String> = codes.collect();
        (response.valid, codes.join(" "))
    };
    assert_eq!(check_power(" vdd ", "gnd", true), (true, "".into()));
    let lef = SRAM.replace("vdd", "VDD!").replace("gnd", "VSS!");
    std::fs::write(dir.0.join("ip/sram_1k.lef"), lef).unwrap();
    assert_eq!(check_power("VDD!", "VSS!", true), (true, "".into()));
    let unknown = (true, "unknown_supply_pin".into());
    assert_eq!(check_power("VDD!", "gnd", true), unknown);
    assert_eq!(check_power("VDD!", "gnd", false), (true, "".into()));
    for (vdd, gnd) in [("", ""), ("VDD!", " "), ("", "VSS!")] {
        let missing = (true, "macro_missing_power_pins".into());
        assert_eq!(check_power(vdd, gnd, true), missing);
        // On purpose.
        assert_eq!(check_power(vdd, gnd, false), (true, "".into()));
    }
    for (vdd, gnd) in [("VDD!", "VDD!"), ("v dd", "VSS!"), ("VDD!", "[exit]")] {
        let invalid = (false, "invalid_power_pin".into());
        assert_eq!(check_power(vdd, gnd, true), invalid);
    }
}

#[test]
fn power_pins_for_scripts_are_checked() {
    let mut project = project(vec![
        placement("u_a", 10.0, 10.0, "N"),
        placement("g[1].u_b", 10.0, 80.0, "N"),
    ]);
    project.macros[0].power = Some(power(" VDD! ", "VSS!"));
    project.macros.push(reference("rom"));
    project.macros[1].power = None;
    project.macros.push(reference("pll"));
    let found = powered_macros(&project).unwrap();
    let names: Vec<&str> = found.iter().map(|m| m.reference.name.as_str()).collect();
    assert_eq!(names, ["sram_1k", "pll"]);
    assert_eq!(found[0].power_pins, ["VDD!", "VDDARRAY!"]);
    assert_eq!(found[0].ground_pin, "VSS!");
    assert_eq!(found[0].instances, ["u_a", "g[1].u_b"]);
    assert_eq!(found[1].power_pins, ["vdd"]);
    project.macros[0].power = Some(power("VDDARRAY!", "VSS!"));
    let found = powered_macros(&project).unwrap();
    assert_eq!(found[0].power_pins, ["VDDARRAY!", "VDD!"]);
    assert!(found[1].instances.is_empty());

    for bad in [
        "a b", "a;b", "[exec]", "$x", "$(shell)", "a\nb", "a}", "{a", "a\"", "a\\", "a#", ".*",
        "a|b", "-net", "1", "a[0]", "`a`", "\u{e9}",
    ] {
        for power in [power(bad, "gnd"), power("vdd", bad)] {
            project.macros[0].power = Some(power);
            let error = powered_macros(&project).unwrap_err();
            assert!(matches!(error, CoreError::Config(_)), "{bad}: {error}");
        }
    }
    project.macros[0].power = Some(power("a;b", "gnd"));
    project
        .config
        .insert("extra_mk_vars".into(), json!({ "PDN_TCL": "own.tcl" }));
    assert!(powered_macros(&project).unwrap().is_empty());
}
