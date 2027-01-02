use openhighway_core::{PreflightRequest, ProjectManifest};
use openhighway_workspace::Workspace;
use serde_json::json;

use crate::preflight;

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether the floorplan of ORFS really fails with these was found out with ORFS.
#[test]
fn only_designs_without_enough_room_are_warned_about() {
    let dir = std::env::temp_dir().join(format!("openhighway-v087-size-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = Dir(dir);
    let designs = include_str!("fixtures/small_designs.sv");
    let counter = "module counter #(parameter N = 8) (input clk, rst_n, en, output reg [N-1:0] q);\n\
                   always @(posedge clk or negedge rst_n)\n\
                   if (!rst_n) q <= 0; else if (en) q <= q + 1;\nendmodule\n";
    std::fs::write(dir.0.join("designs.sv"), [designs, counter].concat()).unwrap();
    let workspace = Workspace::open(&dir.0).unwrap();
    let is_warned = |top: &str, utilization: u32, parameters: &str| {
        let project: ProjectManifest = serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "top_module": top,
            "source_files": ["designs.sv"], "pdk": "sky130hd", "backend_id": "orfs",
            "target": { "kind": "local" }, "macros": [],
            "config": { "core_utilization": utilization, "verilog_top_params": parameters },
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        let checked = preflight(&workspace, &PreflightRequest { project }).unwrap();
        let mut issues = checked.issues.iter();
        issues.any(|issue| issue.code == "small_design_utilization")
    };
    for (top, fails) in [
        ("counter", true),
        ("detector", true),
        ("seqdet", true),
        ("traffic", true),
        ("stretch", true),
        ("mux4", true),
        ("clkdiv", true),
        ("sar_steps", false),
        ("sar_index", false),
        ("sar_mask", false),
        ("sar4", false),
        ("sar8", false),
        ("sar_two_process", false),
        ("arbiter", false),
        ("compare", false),
        ("pwm", false),
        ("accumulator", false),
        ("debounce", false),
        ("uart_tx", false),
        ("gray", false),
        ("sync_reset", true),
        ("async_reset", true),
        ("up_down", false),
        ("up_or_down", false),
        ("loadable", false),
        ("modulo", false),
        ("terminal_count", true),
        ("overflow_flag", true),
        ("next_value", true),
        ("clearable", true),
        ("carry_register", true),
        ("carry_when_full", true),
        ("counting_down", true),
        ("all_of_it", false),
        ("up_to_limit", false),
        ("johnson", true),
        ("parallel_in", true),
        ("timer", true),
        ("lfsr8", true),
        ("edges", true),
        ("vending", true),
        ("reloading", false),
        ("serial_in", true),
        ("universal_shift", true),
        ("seconds", true),
        ("counter_match", false),
        ("gray_register", false),
        ("sar5", false),
        ("parity", true),
        ("maximum", true),
        ("steps", true),
        ("handshake", true),
    ] {
        assert_eq!(is_warned(top, 40, ""), fails, "{top}");
    }
    for (width, utilization, fails) in [
        ("N=4", 40, true),
        ("N=9", 40, true),
        ("N=10", 40, false),
        ("N=16", 40, false),
        ("N=6", 30, true),
        ("N=8", 30, false),
    ] {
        let warned = is_warned("counter", utilization, width);
        assert_eq!(warned, fails, "{width} at {utilization}%");
    }
}
