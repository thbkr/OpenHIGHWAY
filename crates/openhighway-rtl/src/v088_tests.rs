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
    assert_eq!((&key[..], &value[..]), ("die_area", "0 0 150 150"));
    for text in [
        "utilization of 40%, which is the default, the core only has about 7",
        "too small for the macro 'amp' (40 x 40 um)",
        "A die area of 150 x 150 um has enough room.",
    ] {
        assert!(detail.contains(text), "{detail}");
    }
    // It is all that has to be done.
    let config = |config: Value| dir.suggested(json!({ "config": config }));
    assert_eq!(config(json!({ "die_area": value })), None);
    let plan =
        |die: [f64; 4]| json!({ "floorplan": { "die_area_um": die, "macro_placements": [] } });
    assert_eq!(dir.suggested(plan([0.0, 0.0, 150.0, 150.0])), None);

    // One that somebody has chosen may be too small as well.
    let fixed = "0 0 150 150".to_string();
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
            json!({ "config": { "die_area": "0 0 150 150", "core_area": "20 20 80 80" } }),
            "'core_area' has to become larger as well, for example '7.5 7.5 142.5 142.5'",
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
    assert_eq!((&key[..], &value[..]), ("DIE_AREA", "0 0 150 150"));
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
