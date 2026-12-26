use openhighway_core::{PreflightRequest, PreflightResponse, QuickFixAction};
use openhighway_workspace::Workspace;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::{output_widths, preflight};

const COUNTER: &str = "module counter #(parameter N = 8) (
  input clk, input rst_n, input en, output reg [N-1:0] q
);
  always @(posedge clk or negedge rst_n)
    if (!rst_n) q <= 0; else if (en) q <= q + 1;
endmodule
";

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("openhighway-v086-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("counter.v"), COUNTER).unwrap();
        Self(dir)
    }

    /// `changes` replace whole fields of the project.
    fn preflight(&self, changes: Value) -> PreflightResponse {
        let mut project = json!({
            "id": "p", "name": "p", "domain": "digital", "top_module": "counter",
            "source_files": ["counter.v"], "pdk": "sky130hd", "backend_id": "orfs",
            "target": { "kind": "local" }, "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        for (key, value) in changes.as_object().unwrap() {
            project[key] = value.clone();
        }
        let project = serde_json::from_value(project).unwrap();
        let workspace = Workspace::open(&self.0).unwrap();
        preflight(&workspace, &PreflightRequest { project }).unwrap()
    }

    /// The utilization that is suggested instead, if any.
    fn suggested(&self, changes: Value) -> Option<Value> {
        let checked = self.preflight(changes);
        assert!(checked.ready, "{checked:?}");
        let mut issues = checked.issues.into_iter();
        let issue = issues.find(|issue| issue.code == "small_design_utilization")?;
        match issue.quick_fix.unwrap().action {
            QuickFixAction::SetConfig { key, value, .. } if key == "core_utilization" => {
                Some(value)
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn small_designs_need_a_lower_utilization() {
    let dir = Dir::new("small");
    let checked = dir.preflight(json!({}));
    assert!(checked.ready, "{checked:?}");
    let [issue] = &checked.issues[..] else {
        panic!("{checked:?}");
    };
    let issue = serde_json::to_value(issue).unwrap();
    assert_eq!(issue["severity"], "warning", "{issue}");
    assert_eq!(issue["code"], "small_design_utilization");
    let detail = issue["detail"].as_str().unwrap();
    for part in ["'counter'", "40%, which is the default", "PDN-0185"] {
        assert!(detail.contains(part), "{part} is not in {detail}");
    }
    assert_eq!(
        issue["quick_fix"]["action"],
        json!({ "kind": "set_config", "key": "core_utilization", "value": 15, "rerun_from_node": null })
    );

    let config = |config: Value| dir.suggested(json!({ "config": config }));
    // Forms send numbers as text as well.
    for utilization in [
        json!(30),
        json!(40),
        json!("40"),
        json!(70),
        json!(null),
        json!(""),
    ] {
        let suggested = config(json!({ "core_utilization": utilization }));
        assert_eq!(suggested, Some(json!(15)), "{utilization}");
    }
    // The quick fix is enough.
    for utilization in [json!(29), json!(15), json!("15"), json!(5)] {
        let suggested = config(json!({ "core_utilization": utilization }));
        assert_eq!(suggested, None, "{utilization}");
    }
}

#[test]
fn only_small_designs_with_a_calculated_core_are_warned_about() {
    let dir = Dir::new("own-core");
    let config = |config: Value| dir.suggested(json!({ "config": config }));
    for own in [
        json!({ "die_area": "0 0 100 100" }),
        json!({ "die_area": "0 0 100 100", "core_area": "10 10 90 90" }),
        json!({ "extra_mk_vars": { "CORE_UTILIZATION": "10" } }),
        json!({ "extra_mk_vars": { "DIE_AREA": "0 0 100 100", "CORE_AREA": "10 10 90 90" } }),
        // A larger design.
        json!({ "verilog_top_params": "N=64" }),
    ] {
        assert_eq!(config(own.clone()), None, "{own}");
    }
    let plan = json!({ "die_area_um": [0.0, 0.0, 100.0, 100.0], "macro_placements": [] });
    assert_eq!(dir.suggested(json!({ "floorplan": plan })), None);
    assert_eq!(
        dir.suggested(json!({ "backend_id": "librelane", "pdk": "sky130A" })),
        None
    );

    // How small is too small depends on the power grid of the platform.
    let wide = json!({ "verilog_top_params": "N=16" });
    for (pdk, narrow_fix, wide_fix) in [
        ("sky130hd", Some(15), None),
        ("sky130hs", Some(15), None),
        ("ihp-sg13g2", Some(15), Some(15)),
        ("gf180", Some(10), Some(15)),
        ("nangate45", Some(5), Some(10)),
        ("asap7", None, None),
    ] {
        let narrow = dir.suggested(json!({ "pdk": pdk }));
        assert_eq!(narrow, narrow_fix.map(|value| json!(value)), "{pdk}");
        let wide = dir.suggested(json!({ "pdk": pdk, "config": wide }));
        assert_eq!(wide, wide_fix.map(|value| json!(value)), "{pdk}");
    }
    // The lowest utilization is not low enough for a single register.
    let checked = dir.preflight(json!({ "config": { "verilog_top_params": "N=1" } }));
    assert!(
        checked.issues[0]
            .detail
            .contains("may even need a die area")
    );
}

#[test]
fn outputs_have_widths_if_wires_fit() {
    let package = "package p; typedef enum logic [1:0] {A, B} state_t;\n\
                   typedef logic [3:0] list_t [2]; typedef struct { logic a; } loose_t;\n\
                   typedef struct packed { logic [2:0] a; state_t b; } record_t; endpackage\n";
    let defines = "`define WIDE 12\n";
    let rtl = "module m import p::*; #(parameter W = 4, localparam N = W * 2) (\n\
               input clk, output reg done, output [W-1:0] result, output logic signed [N:0] sum,\n\
               output integer count, output state_t state, output p::record_t record,\n\
               output [`WIDE-1:0] wide, output [`GONE:0] gone, output other_t other,\n\
               output real level, output realtime t, output logic [1:0] pair [2],\n\
               output list_t list, output p::loose_t loose, inout pad\n\
               `ifdef SYNTHESIS , output netlist_only\n`else , output debug\n`endif\n);\nendmodule\n";
    let files = [("p.sv", package), ("d.vh", defines), ("m.sv", rtl)];
    let files = files.map(|(path, text)| (path.to_string(), text.to_string()));
    let widths = |parameters: &[(&str, &str)]| {
        let parameters = parameters.iter();
        let parameters = parameters.map(|(name, value)| (name.to_string(), value.to_string()));
        output_widths(&files, "m", &parameters.collect::<Vec<_>>())
    };
    let expected = [
        ("count", 32),
        ("debug", 1),
        ("done", 1),
        ("record", 5),
        ("result", 4),
        ("state", 2),
        ("sum", 9),
        ("wide", 12),
    ];
    let expected: BTreeMap<String, u32> = expected.map(|(name, w)| (name.into(), w)).into();
    assert_eq!(widths(&[]), expected);
    let set = widths(&[("W", "5'd16"), ("MODE", "\"fast\"")]);
    assert_eq!((set["result"], set["sum"]), (16, 33));
    assert!(output_widths(&files, "nothing", &[]).is_empty());
    // Declared after the names, as in old Verilog.
    let old = "module o (q, r);\noutput [2:0] q;\nreg [2:0] q;\noutput r;\nendmodule\n";
    let found = output_widths(&[("o.v".into(), old.into())], "o", &[]);
    assert_eq!(found, BTreeMap::from([("q".into(), 3), ("r".into(), 1)]));
}
