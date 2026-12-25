use openhighway_core::{CdcViolation, ProjectManifest};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, SystemTime};

use super::rules::Findings;
use super::*;

const BRIDGE: &str = include_str!("fixtures/bridge.sv");
/// The same design, read by the slang plugin of Yosys.
const BRIDGE_SLANG: &str = include_str!("fixtures/bridge_slang.json");
/// The same design, read by the Verilog reader of Yosys.
const BRIDGE_VERILOG: &str = include_str!("fixtures/bridge_verilog.json");

fn check(code: &str) -> Findings {
    let code = crate::lexer::without_comments(code);
    let (graph, warnings) = structural::read(&[("rtl/top.sv", &code)], "top").unwrap();
    let mut findings = rules::audit(&graph);
    findings.warnings.extend(warnings);
    findings
}

/// Rule, signal and number of bits of each violation.
fn found(findings: &Findings) -> Vec<(&str, &str, u32)> {
    let violations = findings.violations.iter();
    let mut found: Vec<_> = violations
        .map(|v| (v.rule_id.as_str(), v.signal.as_str(), v.bit_width))
        .collect();
    found.sort_unstable();
    found
}

/// Source clock, destination clock, crossings, synchronized ones and violations.
fn matrix(findings: &Findings) -> Vec<(&str, &str, u32, u32, u32)> {
    let cells = findings.matrix.iter();
    cells
        .map(|c| {
            let clocks = (c.src_clock.as_str(), c.dst_clock.as_str());
            (
                clocks.0,
                clocks.1,
                c.crossing_count,
                c.synced_count,
                c.violation_count,
            )
        })
        .collect()
}

/// A module with two clocks, two resets and some code.
fn two_clocks(code: &str) -> String {
    format!(
        "module top (input logic clk_a, clk_b, rst_a_n, rst_b_n, input logic [7:0] din,\n\
         output logic [7:0] dout, output logic q);\n{code}\nendmodule\n"
    )
}

#[test]
fn sources_and_netlists_give_the_same_result() {
    let code = crate::lexer::without_comments(BRIDGE);
    let (graph, warnings) = structural::read(&[("bridge.sv", &code)], "bridge").unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let netlists = [BRIDGE_SLANG, BRIDGE_VERILOG];
    let netlists = netlists.map(|text| netlist::read(text, "bridge").unwrap());
    for graph in [&graph].into_iter().chain(&netlists) {
        let findings = rules::audit(graph);
        assert_eq!(findings.clocks, ["clk_a", "clk_b"]);
        assert_eq!(findings.resets, ["rst_a_n", "rst_b_n", "soft_rst_n"]);
        let cells = [("clk_a", "clk_b", 10, 4, 6), ("clk_b", "clk_a", 1, 1, 0)];
        assert_eq!(matrix(&findings), cells);
        let expected = [
            ("cdc_combo_before_sync", "p_a", 1),
            ("cdc_combo_before_sync", "q_a", 1),
            ("cdc_unsync_multi_bit", "bus_a", 8),
            ("cdc_unsync_multi_bit", "count_a", 8),
            ("cdc_unsync_single_bit", "bit_a", 1),
            ("cdc_unsync_single_bit", "flag_a", 1),
            ("rdc_async_reset_crossing", "soft_a", 1),
        ];
        assert_eq!(found(&findings), expected);
        assert!(findings.warnings[0].contains("clk_div"));
        for violation in &findings.violations {
            let is_error = violation.rule_id.starts_with("cdc_unsync");
            assert_eq!(violation.severity == DiagnosticSeverity::Error, is_error);
            let path = violation.file_path.as_deref().unwrap();
            assert!(path.ends_with("bridge.sv") && violation.line.is_some());
            assert!(!violation.message.is_empty() && !violation.recommendation.is_empty());
        }
        let ids = findings.violations.iter().map(|v| v.id.as_str());
        let ids: BTreeSet<&str> = ids.collect();
        assert_eq!(ids.len(), findings.violations.len());
    }
}

#[test]
fn two_flip_flops_in_a_row_are_clean() {
    let code = "logic a, s1, s2;
        always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) a <= 1'b0; else a <= din[0];
        always_ff @(posedge clk_b or negedge rst_b_n)
          if (!rst_b_n) begin s1 <= 0; s2 <= 0; end else begin s1 <= a; s2 <= s1; end
        assign q = s2;";
    let findings = check(&two_clocks(code));
    assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    assert_eq!(matrix(&findings), [("clk_a", "clk_b", 1, 1, 0)]);

    let direct = code.replace("s2 <= s1;", "s2 <= din[1];");
    let findings = check(&two_clocks(&direct));
    assert_eq!(found(&findings), [("cdc_unsync_single_bit", "a", 1)]);
    let CdcViolation {
        id,
        src_clock,
        dst_clock,
        file_path,
        line,
        ..
    } = &findings.violations[0];
    assert_eq!((id.as_str(), src_clock.as_str()), ("cdc-1", "clk_a"));
    assert_eq!(dst_clock, "clk_b");
    assert_eq!((file_path.as_deref(), *line), (Some("rtl/top.sv"), Some(6)));
}

#[test]
fn a_design_with_one_clock_has_no_crossings() {
    let code = "module top (input clk, input rst, input d, output reg q);
        reg r;
        always @(posedge clk or posedge rst) if (rst) r <= 0; else r <= d;
        always @(negedge clk) q <= r;
        endmodule";
    let findings = check(code);
    assert_eq!(findings.clocks, ["clk"]);
    assert_eq!(findings.resets, ["rst"]);
    assert!(findings.matrix.is_empty() && findings.violations.is_empty());
}

#[test]
fn old_verilog_and_instances_are_understood() {
    let code = "module top (clk_a, clk_b, d, q);
          input clk_a, clk_b; input [3:0] d; output [3:0] q;
          wire [3:0] between;
          stage #(4) first (clk_a, d, between);
          stage #(.W(4)) second (.c(clk_b), .d(between), .q(q));
        endmodule
        module stage (c, d, q);
          parameter W = 1;
          input c; input [W-1:0] d; output [W-1:0] q; reg [W-1:0] q;
          integer i;
          always @(posedge c) for (i = 0; i < W; i = i + 1) q[i] <= d[i];
        endmodule";
    let findings = check(code);
    assert_eq!(findings.clocks, ["clk_a", "clk_b"]);
    assert_eq!(found(&findings), [("cdc_unsync_multi_bit", "first.q", 4)]);
}

#[test]
fn values_between_statements_are_followed() {
    // The logic between is in a function, a variable and an `always_comb`.
    let code = "logic [7:0] a, mixed;
        function automatic logic [7:0] swap(input logic [7:0] v); return {v[3:0], v[7:4]}; endfunction
        always_ff @(posedge clk_a) a <= din;
        always_comb begin mixed = '0; if (din[0]) mixed = swap(a); end
        always_ff @(posedge clk_b) begin automatic logic [7:0] t; t = mixed + 1; dout <= t; end";
    let findings = check(&two_clocks(code));
    assert_eq!(found(&findings), [("cdc_unsync_multi_bit", "a", 8)]);
}

#[test]
fn structs_and_generated_blocks_are_understood() {
    let code = "typedef struct packed { logic valid; logic [2:0] data; } item_t;
        item_t a; logic [1:0] sync_valid;
        always_ff @(posedge clk_a) begin a.valid <= din[7]; a.data <= din[2:0]; end
        always_ff @(posedge clk_b) sync_valid <= {sync_valid[0], a.valid};
        for (genvar i = 0; i < 3; i++) begin : g_bit
          always_ff @(posedge clk_b) dout[i] <= a.data[i];
        end
        assign q = sync_valid[1];";
    let findings = check(&two_clocks(code));
    let [(rule, signal, bits)] = found(&findings)[..] else {
        panic!("{:?}", findings.violations);
    };
    assert_eq!((rule, bits), ("cdc_unsync_multi_bit", 3));
    assert!(signal.starts_with('a'));
}

#[test]
fn held_data_and_gray_code_are_accepted() {
    let handshake = "logic [7:0] held; logic req, s1, s2;
        always_ff @(posedge clk_a) if (din[0]) begin held <= din; req <= ~req; end
        always_ff @(posedge clk_b) begin s1 <= req; s2 <= s1; if (s2) dout <= held; end";
    let findings = check(&two_clocks(handshake));
    assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    // An address that is held in the same way, and a flag that is not.
    let selected = handshake.replace("if (s2) dout", "if (s2 && held == 8'h12) dout");
    let findings = check(&two_clocks(&selected));
    assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    let flag = "logic flag; always_ff @(posedge clk_a) flag <= din[1];";
    let flagged = flag.to_string() + &handshake.replace("if (s2) dout", "if (s2 && flag) dout");
    let findings = check(&two_clocks(&flagged));
    assert_eq!(found(&findings), [("cdc_unsync_single_bit", "flag", 1)]);
    let always = handshake.replace("if (s2) dout", "dout");
    let findings = check(&two_clocks(&always));
    assert_eq!(found(&findings), [("cdc_unsync_multi_bit", "held", 8)]);

    // Known by its name, or by the logic in front.
    let gray = "logic [7:0] bin, gray, s1; wire [7:0] next = bin + 1'b1;
        always_ff @(posedge clk_a) begin bin <= next; gray <= next ^ (next >> 1); end
        always_ff @(posedge clk_b) begin s1 <= gray; dout <= s1; end";
    for code in [gray, &gray.replace("gray", "ptr")] {
        let findings = check(&two_clocks(code));
        assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    }
    let counter = gray
        .replace("next ^ (next >> 1)", "next")
        .replace("gray", "count");
    let findings = check(&two_clocks(&counter));
    assert_eq!(found(&findings), [("cdc_unsync_multi_bit", "count", 8)]);
}

#[test]
fn resets_within_one_clock_are_checked() {
    let code = "logic r;
        always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) r <= 0; else r <= din[0];
        always_ff @(posedge clk_a or negedge rst_b_n) if (!rst_b_n) q <= 0; else q <= r;";
    let findings = check(&two_clocks(code));
    assert_eq!(found(&findings), [("rdc_async_reset_crossing", "r", 1)]);
    assert_eq!(findings.violations[0].severity, DiagnosticSeverity::Warning);

    // The same reset, or none that is asynchronous.
    for same in [
        code.replace("rst_b_n", "rst_a_n"),
        code.replace(" or negedge rst_a_n", ""),
    ] {
        let findings = check(&two_clocks(&same));
        assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    }
}

#[test]
fn a_synchronized_reset_is_the_same_reset() {
    let code = "logic [1:0] r_sync; logic a;
        always_ff @(posedge clk_a or negedge rst_a_n)
          if (!rst_a_n) r_sync <= '0; else r_sync <= {r_sync[0], 1'b1};
        always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) a <= 0; else a <= din[0];
        always_ff @(posedge clk_a or negedge r_sync[1]) if (!r_sync[1]) q <= 0; else q <= a;";
    let findings = check(&two_clocks(code));
    assert_eq!(findings.resets, ["rst_a_n"]);
    assert!(findings.violations.is_empty(), "{:?}", findings.violations);
}

#[test]
fn broken_code_ends() {
    for code in [
        "module top",
        "module top (input a); always @(",
        "module top (input clk); always @(posedge clk) begin case (clk) begin if ( endmodule",
        "module top (input clk); reg r; always @(posedge clk) for (;;) r <= ; endmodule",
        "module top (input clk); top again (.clk(clk)); endmodule",
    ] {
        let code = crate::lexer::without_comments(code);
        if let Ok((graph, _)) = structural::read(&[("top.sv", &code)], "top") {
            rules::audit(&graph);
        }
    }
    for text in ["", "{}", "[1]", r#"{"modules": {"top": {"cells": 3}}}"#] {
        if let Some(graph) = netlist::read(text, "top") {
            assert!(rules::audit(&graph).violations.is_empty());
        }
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("openhighway-cdc-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("rtl")).unwrap();
        fs::write(dir.join("rtl/bridge.sv"), BRIDGE).unwrap();
        Self(dir)
    }

    fn audit(&self, sources: &[&str]) -> Result<CdcAuditResponse> {
        let workspace = Workspace::open(&self.0).unwrap();
        let project: ProjectManifest = serde_json::from_value(json!({
            "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
            "top_module": "bridge", "source_files": sources, "target": { "kind": "local" },
            "config": {}, "macros": [],
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        cdc_audit(&workspace, &CdcAuditRequest { project })
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn touch(&self, path: &str, age: Duration) {
        let file = fs::File::options()
            .write(true)
            .open(self.0.join(path))
            .unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_netlist_is_used_while_it_is_up_to_date() {
    let dir = Dir::new("engines");
    let hour = Duration::from_secs(3600);
    dir.touch("rtl/bridge.sv", hour * 2);
    let sources = ["rtl/bridge.sv"];
    let from_sources = dir.audit(&sources).unwrap();
    assert_eq!(from_sources.engine, "rust_structural");
    assert!(!from_sources.passed);

    let orfs = ".openhighway-work/p/results/sky130hd/bridge/base/1_openhighway_rtl.json";
    let librelane = ".openhighway-work/p/runs/openhighway/05-yosys-jsonheader/bridge.h.json";
    // Tools in a container see the workspace somewhere else.
    let netlist = BRIDGE_SLANG.replace("bridge.sv:", "/work/rtl/bridge.sv:");
    for path in [orfs, librelane] {
        dir.write(path, &netlist);
        let from_netlist = dir.audit(&sources).unwrap();
        assert_eq!(from_netlist.engine, "yosys_netlist");
        let matrix = |response: &CdcAuditResponse| json!(response.matrix);
        assert_eq!(matrix(&from_netlist), matrix(&from_sources));
        for violation in &from_netlist.violations {
            assert_eq!(violation.file_path.as_deref(), Some("rtl/bridge.sv"));
        }

        // The source has been changed after the synthesis.
        dir.touch(path, hour * 3);
        let outdated = dir.audit(&sources).unwrap();
        assert_eq!(outdated.engine, "rust_structural");
        assert!(outdated.warnings.iter().any(|w| w.contains("has changed")));
    }

    // A header that the project does not list, but that the source can include.
    dir.touch(orfs, hour);
    assert_eq!(dir.audit(&sources).unwrap().engine, "yosys_netlist");
    dir.write("rtl/sizes.svh", "`define WIDTH 9\n");
    let outdated = dir.audit(&sources).unwrap();
    assert_eq!(outdated.engine, "rust_structural");
    assert!(outdated.warnings[0].starts_with("rtl/sizes.svh has changed"));
    dir.touch("rtl/sizes.svh", hour * 2);

    dir.write(orfs, "not a netlist");
    let broken = dir.audit(&sources).unwrap();
    assert_eq!(broken.engine, "rust_structural");
    assert!(broken.warnings.iter().any(|w| w.contains("cannot be used")));
}

#[test]
fn projects_without_code_are_refused() {
    let dir = Dir::new("refused");
    let refused = |sources: &[&str]| dir.audit(sources).unwrap_err();
    assert!(matches!(refused(&[]), CoreError::Config(_)));
    assert!(matches!(refused(&["sch/amp.sch"]), CoreError::Config(_)));
    assert!(dir.audit(&["rtl/missing.sv"]).is_err());
    dir.write("rtl/other.sv", "module other (input clk); endmodule");
    assert!(matches!(refused(&["rtl/other.sv"]), CoreError::Config(_)));
}

#[test]
fn sources_are_read_quickly() {
    let code = crate::lexer::without_comments(BRIDGE);
    // Tests may share the processor, so the best of some attempts counts.
    let time = |_| {
        let start = Instant::now();
        let (graph, _) = structural::read(&[("bridge.sv", &code)], "bridge").unwrap();
        rules::audit(&graph);
        start.elapsed()
    };
    let best = (0..5).map(time).min().unwrap();
    assert!(best < Duration::from_millis(50), "{best:?}");
}
