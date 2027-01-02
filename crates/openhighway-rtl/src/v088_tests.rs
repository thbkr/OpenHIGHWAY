use openhighway_core::{PreflightRequest, PreflightResponse, ProjectManifest, QuickFixAction};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};

use crate::preflight;

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CHIP: &str = "module chip (input clk, rst, output reg [7:0] q);\n\
    wire out; amp u_amp (.vin(q[0]), .out(out));\n\
    always @(posedge clk) if (rst) q <= 0; else q <= q + out;\nendmodule\n";
const STUB: &str = "(* blackbox *) module amp (input vin, output out); endmodule\n";

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-v088-{name}-{}", std::process::id());
        let dir = Self(std::env::temp_dir().join(name));
        let lef = "MACRO amp\n CLASS BLOCK ;\n SIZE 40 BY 40 ;\nEND amp\n";
        for (path, text) in [
            ("chip.v", CHIP),
            ("amp.bb.v", STUB),
            ("amp.lef", lef),
            ("amp.gds", "layout"),
        ] {
            dir.write(path, text);
        }
        dir
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::create_dir_all(&self.0).unwrap();
        std::fs::write(self.0.join(path), text).unwrap();
    }

    /// `changes` replace fields of a project with a macro of 40 x 40 um.
    fn preflight(&self, changes: Value) -> PreflightResponse {
        let mut project = json!({
            "id": "p", "name": "p", "domain": "mixed_signal", "top_module": "chip",
            "source_files": ["chip.v", "amp.bb.v"], "pdk": "sky130hd", "backend_id": "orfs",
            "target": { "kind": "local" }, "config": { "clock_port": "clk" },
            "macros": [{ "name": "amp", "lef_path": "amp.lef", "gds_path": "amp.gds" }],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let changes = changes.as_object().unwrap().clone();
        project.as_object_mut().unwrap().extend(changes);
        let project: ProjectManifest = serde_json::from_value(project).unwrap();
        let workspace = Workspace::open(&self.0).unwrap();
        preflight(&workspace, &PreflightRequest { project }).unwrap()
    }

    /// The setting that is suggested, and why.
    fn suggested(&self, changes: Value) -> Option<(String, String, String)> {
        let issues = self.preflight(changes).issues.into_iter();
        let mut issues = issues.filter(|issue| issue.code == "macro_die_area");
        let issue = issues.next()?;
        assert!(issues.next().is_none());
        match issue.quick_fix.unwrap().action {
            QuickFixAction::SetConfig { key, value, .. } => {
                Some((key, value.as_str().unwrap().into(), issue.detail))
            }
            action => panic!("{action:?}"),
        }
    }
}

#[test]
fn macros_need_a_die_with_room_for_them() {
    let dir = Dir::new("die");
    let (key, value, detail) = dir.suggested(json!({})).unwrap();
    assert_eq!((&key[..], &value[..]), ("die_area", "0 0 170 170"));
    for text in [
        "utilization of 40%, which is the default, the core only has about 7",
        "too small for the macro 'amp' (40 x 40 um)",
        "A die area of 170 x 170 um has enough room.",
    ] {
        assert!(detail.contains(text), "{detail}");
    }
    // It is all that has to be done.
    let config = |config: Value| dir.suggested(json!({ "config": config }));
    assert_eq!(config(json!({ "die_area": value })), None);
    let plan =
        |die: [f64; 4]| json!({ "floorplan": { "die_area_um": die, "macro_placements": [] } });
    assert_eq!(dir.suggested(plan([0.0, 0.0, 170.0, 170.0])), None);

    // One that somebody has chosen may be too small as well.
    let fixed = "0 0 170 170".to_string();
    for (changes, cause) in [
        (
            plan([0.0, 0.0, 100.0, 100.0]),
            "only leaves a core of 90 x 90 um",
        ),
        (
            json!({ "config": { "die_area": "0 0 100 100" } }),
            "only leaves a core of 90 x 90 um",
        ),
        (
            json!({ "config": { "die_area": "0 0 170 170", "core_area": "20 20 80 80" } }),
            "'core_area' has to become larger as well, for example '8.5 8.5 161.5 161.5'",
        ),
        (
            json!({ "config": { "core_utilization": "20" } }),
            "At a core utilization of 20%, the core",
        ),
    ] {
        let (_, value, detail) = dir.suggested(changes.clone()).unwrap();
        assert_eq!(value, fixed, "{changes}");
        assert!(detail.contains(cause), "{detail}");
    }
    let changes = json!({ "backend_id": "librelane", "pdk": "sky130A", "config": { "DIE_AREA": "0 0 50 50" } });
    let (key, value, _) = dir.suggested(changes).unwrap();
    assert_eq!((&key[..], &value[..]), ("DIE_AREA", "0 0 170 170"));
}

/// The floorplan of ORFS fails within seconds for the first two, and works for the others.
#[test]
fn several_macros_on_nangate45_need_a_die_as_well() {
    let dir = Dir::new("nangate45");
    let two = CHIP.replace(
        "endmodule",
        "wire other; amp u_other (.vin(out), .out(other));\nendmodule",
    );
    let suggested = |chip: &str, config: Value| {
        dir.write("chip.v", chip);
        dir.suggested(json!({ "pdk": "nangate45", "config": config }))
    };
    let (key, value, detail) = suggested(CHIP, json!({})).unwrap();
    assert_eq!((&key[..], &value[..]), ("die_area", "0 0 160 160"));
    assert!(detail.contains("MPL-0048"), "{detail}");
    let (key, value, detail) = suggested(&two, json!({})).unwrap();
    assert_eq!((&key[..], &value[..]), ("die_area", "0 0 160 290"));
    let cause =
        "too small for the macros 2 x 'amp' (40 x 40 um): a macro needs space beside its pins";
    assert!(detail.contains(cause), "{detail}");
    assert_eq!(suggested(&two, json!({ "die_area": value })), None);

    // Pins on one side only need space there.
    let pin = |name: &str, usage: &str, area: &str| {
        format!(
            " PIN {name}\n  USE {usage} ;\n  PORT\n   LAYER metal3 ;\n    RECT {area} ;\n  END\n END {name}\n"
        )
    };
    let pins = [
        pin("vin", "SIGNAL", "0 10 0.5 10.1"),
        pin("out", "SIGNAL", "0 30 0.5 30.1"),
        pin("VDD", "POWER", "5 0 6 40"),
        pin("VSS", "GROUND", "35 0 40 40"),
    ];
    let lef = format!(
        "MACRO amp\n CLASS BLOCK ;\n SIZE 40 BY 40 ;\n{}END amp\n",
        pins.concat()
    );
    dir.write("amp.lef", &lef);
    assert_eq!(suggested(&two, json!({})), None);
    assert_eq!(suggested(CHIP, json!({})), None);
    assert!(suggested(CHIP, json!({ "core_utilization": 60 })).is_some());
}

#[test]
fn places_of_macros_decide_about_the_die() {
    let dir = Dir::new("places");
    let place = |x: f64, y: f64| json!({ "macro_placements": [{ "instance_name": "u_amp", "macro_name": "amp", "x_um": x, "y_um": y, "orientation": "N" }] });
    let value = |changes: Value| dir.suggested(changes).map(|(_, value, _)| value);
    let far = place(200.0, 100.0);
    assert_eq!(
        value(json!({ "floorplan": far })),
        Some("0 0 300 190".into())
    );
    for backend in ["orfs", "librelane"] {
        let near = json!({ "floorplan": place(20.0, 15.0), "backend_id": backend });
        assert_eq!(value(near), None, "{backend}");
    }
    // The origin in the macro library is a place as well.
    let origin = json!([{ "name": "amp", "lef_path": "amp.lef", "gds_path": "amp.gds", "origin_um": [200.0, 100.0] }]);
    assert_eq!(
        value(json!({ "macros": origin })),
        Some("0 0 300 190".into())
    );
}

#[test]
fn nothing_is_suggested_without_a_reason() {
    let dir = Dir::new("none");
    let ring = json!({ "enabled": true, "die_width_um": 100.0, "die_height_um": 100.0, "pad_ring_margin_um": 20.0, "pads": [] });
    for changes in [
        json!({ "macros": [] }),
        json!({ "macros": [{ "name": "amp", "lef_path": "gone.lef", "gds_path": "amp.gds" }] }),
        // The design does not use it.
        json!({ "source_files": ["amp.bb.v"], "top_module": "amp" }),
        json!({ "config": { "extra_mk_vars": { "DIE_AREA": "0 0 90 90", "CORE_AREA": "9 9 81 81" } } }),
        json!({ "config": { "die_area": "nothing" } }),
        json!({ "floorplan": { "macro_placements": [], "padring": ring } }),
    ] {
        assert_eq!(dir.suggested(changes.clone()), None, "{changes}");
    }
    // The core of a large design has enough room, and that of one that cannot be read may have.
    let with = |body: &str| {
        let chip = CHIP.replace("endmodule", &format!("{body}\nendmodule"));
        dir.write("chip.v", &chip);
        dir.suggested(json!({}))
    };
    assert_eq!(
        with("reg [999:0] s; always @(posedge clk) s <= {s, out};"),
        None
    );
    assert_eq!(with("wire x; dff u (.d(out), .q(x));"), None);
    assert!(with("reg [9:0] s; always @(posedge clk) s <= {s, out};").is_some());
}

/// At 40%, the floorplan of ORFS fails for the counter of the project template.
#[test]
fn the_counter_of_the_template_is_too_small_for_the_default_utilization() {
    let dir = Dir::new("template");
    let counter = include_str!("../../openhighway-workspace/src/templates/counter/counter.v");
    dir.write("counter.v", counter);
    let is_warned = |config: Value| {
        let checked = dir.preflight(json!({
            "domain": "digital", "top_module": "counter", "source_files": ["counter.v"],
            "macros": [], "config": config,
        }));
        let mut issues = checked.issues.iter();
        issues.any(|issue| issue.code == "small_design_utilization")
    };
    assert!(is_warned(json!({ "clock_port": "clk" })));
    assert!(is_warned(
        json!({ "clock_port": "clk", "core_utilization": 40 })
    ));
    assert!(!is_warned(
        json!({ "clock_port": "clk", "core_utilization": 25 })
    ));
}
