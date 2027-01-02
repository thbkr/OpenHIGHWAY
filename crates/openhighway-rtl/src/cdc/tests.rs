use openhighway_core::{CdcViolation, ProjectManifest};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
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
    let design = structural::read(&[("rtl/top.sv", &code)], "top").unwrap();
    assert!(design.unexpanded.is_empty(), "{:?}", design.unexpanded);
    rules::audit(&design.graph)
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

/// What an audit says about the sources of a module, and about its netlists.
fn audits_of(top: &str, code: &str, netlists: &[&str]) -> Vec<CdcAuditResponse> {
    let dir = Dir::new(top);
    let path = format!("{top}.sv");
    dir.write(&path, code);
    let mut project = project(&[&path]);
    project.top_module = top.into();
    let mut audits = vec![dir.audit_project(project.clone()).unwrap()];
    for netlist in netlists {
        dir.synthesize(&project, ORFS, netlist);
        audits.push(dir.audit_project(project.clone()).unwrap());
    }
    let engines = audits.iter().map(|audit| audit.engine.as_str());
    let expected = ["rust_structural"].into_iter();
    let expected = expected.chain(netlists.iter().map(|_| "yosys_netlist"));
    assert!(engines.eq(expected), "{audits:?}");
    audits
}

#[test]
fn counters_fail_whatever_their_names_are() {
    let code = include_str!("fixtures/counters.sv");
    let netlists = [
        include_str!("fixtures/counters_word.json"),
        include_str!("fixtures/counters_gates.json"),
    ];
    for audit in audits_of("counters", code, &netlists) {
        assert!(!audit.passed && !audit.incomplete, "{audit:?}");
        let violations = audit.violations.iter();
        let found = violations.map(|v| (v.rule_id.as_str(), v.signal.as_str(), v.bit_width));
        let mut found: Vec<_> = found.collect();
        found.sort_unstable();
        let expected = ["gray_ptr", "grey_cnt"].map(|name| ("cdc_unsync_multi_bit", name, 4));
        assert_eq!(found, expected, "{}", audit.engine);
        let is_error = |v: &CdcViolation| v.severity == DiagnosticSeverity::Error;
        assert!(audit.violations.iter().all(is_error));
        assert!(
            audit.violations[0].message.contains("x ^ (x >> 1)"),
            "{audit:?}"
        );
    }
}

#[test]
fn gray_codes_pass_whatever_their_names_are() {
    let code = include_str!("fixtures/encoded.sv");
    let netlists = [
        include_str!("fixtures/encoded_word.json"),
        include_str!("fixtures/encoded_gates.json"),
    ];
    assert!(
        !code
            .to_lowercase()
            .replace("// a gray code", "")
            .contains("gray")
    );
    for audit in audits_of("encoded", code, &netlists) {
        assert!(audit.passed && !audit.incomplete, "{audit:?}");
        assert!(audit.violations.is_empty(), "{audit:?}");
        assert_eq!(audit.matrix.len(), 1);
        // One signal, even if it has a flip-flop for each bit.
        let cell = &audit.matrix[0];
        assert_eq!((cell.crossing_count, cell.synced_count), (1, 1));
    }
}

#[test]
fn audits_say_that_they_are_no_signoff() {
    let code = include_str!("fixtures/encoded.sv");
    let netlists = [include_str!("fixtures/encoded_word.json")];
    let audits = audits_of(
        "encoded_notes",
        &code.replace("encoded (", "encoded_notes ("),
        &[],
    );
    let of_sources = audits[0].coverage_note.as_deref().unwrap();
    for part in [
        "Advisory",
        "without a synthesized netlist",
        "Latches",
        "macros",
        "gating",
        "formal CDC signoff",
    ] {
        assert!(of_sources.contains(part), "{part}");
    }
    let netlist = netlists[0].replace(r#""encoded":"#, r#""encoded_netlist":"#);
    let code = code.replace("encoded (", "encoded_netlist (");
    let audits = audits_of("encoded_netlist", &code, &[&netlist]);
    let of_netlist = audits[1].coverage_note.as_deref().unwrap();
    for part in [
        "Advisory",
        "synthesized Yosys netlist",
        "does not replace dedicated formal CDC signoff",
    ] {
        assert!(of_netlist.contains(part), "{part}");
    }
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
    let design = structural::read(&[("bridge.sv", &code)], "bridge").unwrap();
    assert!(design.missing.is_empty() && design.unexpanded.is_empty() && !design.is_too_large);
    let graph = design.graph;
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

    // Known by the logic in front, whatever its name is.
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
        if let Ok(design) = structural::read(&[("top.sv", &code)], "top") {
            rules::audit(&design.graph);
        }
    }
    for text in ["", "{}", "[1]", r#"{"modules": {"top": {"cells": 3}}}"#] {
        if let Some(graph) = netlist::read(text, "top") {
            assert!(rules::audit(&graph).violations.is_empty());
        }
    }
}

/// A project whose top module is `bridge`.
fn project(sources: &[&str]) -> ProjectManifest {
    serde_json::from_value(json!({
        "id": "p", "name": "p", "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": "bridge", "source_files": sources, "target": { "kind": "local" },
        "config": {}, "macros": [],
        "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
    }))
    .unwrap()
}

/// Where ORFS leaves the netlist of such a project.
const ORFS: &str = ".openhighway-work/p/results/sky130hd/bridge/base/1_openhighway_rtl.json";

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
        self.audit_project(project(sources))
    }

    /// What a flow does: the netlist is made of the sources as they are before.
    fn synthesize(&self, project: &ProjectManifest, path: &str, netlist: &str) {
        let workspace = Workspace::open(&self.0).unwrap();
        let inputs = SynthesisInputs::of(&workspace, project);
        self.write(path, netlist);
        inputs.save(&workspace, &project.id).unwrap();
    }

    fn audit_project(&self, project: ProjectManifest) -> Result<CdcAuditResponse> {
        let workspace = Workspace::open(&self.0).unwrap();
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

    let librelane = ".openhighway-work/p/runs/openhighway/05-yosys-jsonheader/bridge.h.json";
    // Tools in a container see the workspace somewhere else.
    let netlist = BRIDGE_SLANG.replace("bridge.sv:", "/work/rtl/bridge.sv:");
    let project = project(&sources);
    for path in [ORFS, librelane] {
        dir.synthesize(&project, path, &netlist);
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
    dir.synthesize(&project, ORFS, &netlist);
    assert_eq!(dir.audit(&sources).unwrap().engine, "yosys_netlist");
    dir.write("rtl/sizes.svh", "`define WIDTH 9\n");
    let outdated = dir.audit(&sources).unwrap();
    assert_eq!(outdated.engine, "rust_structural");
    assert!(outdated.warnings[0].starts_with("rtl/sizes.svh has changed"));
    dir.touch("rtl/sizes.svh", hour * 2);

    dir.synthesize(&project, ORFS, "not a netlist");
    let broken = dir.audit(&sources).unwrap();
    assert_eq!(broken.engine, "rust_structural");
    assert!(broken.warnings.iter().any(|w| w.contains("cannot be used")));
}

/// A design whose second source has a module that the first one uses.
fn design_with_two_sources(dir: &Dir) -> [&'static str; 2] {
    let top =
        "module bridge (input clk, d, output q); dma u_dma (.clk(clk), .d(d), .q(q)); endmodule";
    let dma = "module dma (input clk, d, output reg q); always @(posedge clk) q <= d; endmodule";
    let sources = ["rtl/top.v", "rtl/dma.v"];
    for (path, text) in sources.into_iter().zip([top, dma]) {
        dir.write(path, text);
        // The netlist is newer than all of them.
        dir.touch(path, Duration::from_secs(3600));
    }
    sources
}

#[test]
fn netlists_of_other_sources_are_not_used() {
    let dir = Dir::new("stale");
    let sources = design_with_two_sources(&dir);
    let complete = project(&sources);
    dir.synthesize(&complete, ORFS, BRIDGE_SLANG);
    let audit = |project: &ProjectManifest| dir.audit_project(project.clone()).unwrap();
    let engine = |project: &ProjectManifest| audit(project).engine;
    assert_eq!(engine(&complete), "yosys_netlist");

    // The netlist still has the module of a source that was removed from the project. Its file may stay or go.
    let without = project(&sources[..1]);
    let is_caught = || {
        let removed = audit(&without);
        assert_eq!(removed.engine, "rust_structural");
        assert!(!removed.passed);
        let [stale, missing] = &removed.warnings[..] else {
            panic!("{:?}", removed.warnings)
        };
        assert_eq!(
            stale,
            "The sources or settings of the project are not those of the last synthesis, so the sources were checked instead of the netlist"
        );
        assert!(missing.starts_with(MISSING_MODULES) && missing.ends_with(": dma"));
    };
    is_caught();
    fs::remove_file(dir.0.join("rtl/dma.v")).unwrap();
    is_caught();

    // The netlist is as good as before with the same sources.
    design_with_two_sources(&dir);
    assert_eq!(engine(&complete), "yosys_netlist");
    // Changed, by someone who keeps the time of the file.
    dir.write(
        "rtl/dma.v",
        "module dma (input clk, d, output q); endmodule",
    );
    dir.touch("rtl/dma.v", Duration::from_secs(7200));
    assert_eq!(engine(&complete), "rust_structural");
    design_with_two_sources(&dir);
    // Added, also as something that no module uses yet.
    dir.write("rtl/new.v", "module new_one (input clk); endmodule");
    dir.touch("rtl/new.v", Duration::from_secs(3600));
    let added = project(&["rtl/top.v", "rtl/dma.v", "rtl/new.v"]);
    assert_eq!(engine(&added), "rust_structural");
    // Another top module, or other settings of the RTL.
    let mut other = complete.clone();
    let defines = json!({ "VERILOG_DEFINES": "-D FAST" });
    other.config.insert("extra_mk_vars".into(), defines);
    assert_eq!(engine(&other), "rust_structural");
    // The layout makes no difference.
    let mut placed = complete.clone();
    placed.config.insert("core_utilization".into(), json!(40));
    assert_eq!(engine(&placed), "yosys_netlist");
}

#[test]
fn netlists_of_unknown_sources_are_not_used() {
    let dir = Dir::new("unknown");
    let sources = design_with_two_sources(&dir);
    // Nobody has written down what this one was made of.
    dir.write(ORFS, BRIDGE_SLANG);
    let audit = dir.audit(&sources).unwrap();
    assert_eq!(audit.engine, "rust_structural");
    let warning = "It is not known which sources the last synthesis has read, so the sources were checked instead of the netlist";
    assert_eq!(audit.warnings, [warning]);

    // A synthesis that leaves no new netlist says nothing about the one before.
    let workspace = Workspace::open(&dir.0).unwrap();
    let project = project(&sources);
    let inputs = SynthesisInputs::of(&workspace, &project);
    inputs.save(&workspace, "p").unwrap();
    assert_eq!(dir.audit(&sources).unwrap().engine, "rust_structural");
    // And neither does a run whose netlist came from sources that were changed while it ran.
    let inputs = SynthesisInputs::of(&workspace, &project);
    dir.write(
        "rtl/dma.v",
        "module dma (input clk, d, output q); endmodule",
    );
    dir.touch("rtl/dma.v", Duration::from_secs(3600));
    dir.write(ORFS, BRIDGE_VERILOG);
    inputs.save(&workspace, "p").unwrap();
    assert_eq!(dir.audit(&sources).unwrap().engine, "rust_structural");
    dir.synthesize(&project, ORFS, BRIDGE_SLANG);
    assert_eq!(dir.audit(&sources).unwrap().engine, "yosys_netlist");
}

#[test]
fn netlists_of_the_user_need_all_of_their_sources() {
    let dir = Dir::new("own");
    dir.write("rtl/other.sv", "module other (input clk); endmodule");
    for source in ["rtl/other.sv", "rtl/bridge.sv"] {
        dir.touch(source, Duration::from_secs(3600));
    }
    let netlist = BRIDGE_SLANG.replacen("bridge.sv:12.", "/work/rtl/gone.sv:12.", 1);
    // Yosys has a file of its own for the operators.
    let known = BRIDGE_SLANG.replacen("bridge.sv:12.", "/usr/share/yosys/techmap.v:12.", 1);
    let own = ".openhighway-work/p/mine.yosys.json";
    let sources = ["rtl/bridge.sv", "rtl/other.sv"];
    for text in [BRIDGE_SLANG, &known] {
        dir.write(own, text);
        assert_eq!(dir.audit(&sources).unwrap().engine, "yosys_netlist");
    }
    dir.write(own, &netlist);
    let removed = dir.audit(&sources).unwrap();
    assert_eq!(removed.engine, "rust_structural");
    let warning = "The netlist was made of '/work/rtl/gone.sv', which is not among the sources, so the sources were checked instead of the netlist";
    assert_eq!(removed.warnings[0], warning);
}

#[test]
fn projects_without_code_are_refused() {
    let dir = Dir::new("refused");
    let refused = |sources: &[&str]| dir.audit(sources).unwrap_err();
    assert!(matches!(refused(&[]), CoreError::Config(_)));
    dir.write("sch/amp.sch", "v {xschem version=3.4.5}");
    dir.write("rtl/defs.vh", "`define WIDTH 8\n");
    for sources in [&["sch/amp.sch"][..], &["rtl/defs.vh"]] {
        let error = refused(sources).to_string();
        assert!(error.ends_with("no Verilog sources to check"), "{error}");
    }
    dir.write("rtl/other.sv", "module other (input clk); endmodule");
    assert!(matches!(refused(&["rtl/other.sv"]), CoreError::Config(_)));
}

#[test]
fn missing_sources_are_named() {
    let dir = Dir::new("missing");
    let missing = |sources: &[&str]| dir.audit(sources).unwrap_err().to_string();
    let expected = "Source file is missing: 'rtl/gone.sv' does not exist in the workspace.";
    // Whether the top module is in the file, or anything else.
    for sources in [
        &["rtl/gone.sv"][..],
        &["rtl/bridge.sv", "rtl/gone.sv", "rtl/gone_too.sv"],
    ] {
        let error = missing(sources);
        assert!(error.ends_with(expected), "{error}");
    }
    // The netlist of an earlier synthesis says nothing about them.
    dir.synthesize(
        &project(&["rtl/bridge.sv", "rtl/gone.sv"]),
        ORFS,
        BRIDGE_SLANG,
    );
    let error = missing(&["rtl/bridge.sv", "rtl/gone.sv"]);
    assert!(error.ends_with(expected), "{error}");
    // Lists of sources and headers are as important, with a netlist or without one.
    for gone in ["rtl/design.f", "rtl/defs.svh", "sch/amp.spice"] {
        let sources = ["rtl/bridge.sv", gone];
        for has_netlist in [true, false] {
            let error = missing(&sources);
            let expected =
                format!("Source file is missing: '{gone}' does not exist in the workspace.");
            assert!(error.ends_with(&expected), "{error}");
            match has_netlist {
                true => fs::remove_file(dir.0.join(ORFS)).unwrap(),
                false => dir.synthesize(&project(&sources), ORFS, BRIDGE_SLANG),
            }
        }
    }
}

#[test]
fn filelists_are_no_sources() {
    let dir = Dir::new("filelist");
    let refused = |sources: &[&str]| match dir.audit(sources) {
        Err(CoreError::Config(text)) => text,
        other => panic!("{other:?}"),
    };
    let list = "Filelist among the source files: 'rtl/design.f' is a .f filelist, which cannot be passed directly as an RTL source. Expand it with 'Import .f Filelist' instead, so that the project has the files that it lists.";
    dir.write("rtl/design.f", "bridge.sv\n");
    // Next to the file that it lists, alone, and with the netlist of an earlier synthesis.
    let sources = ["rtl/bridge.sv", "rtl/design.f"];
    assert_eq!(refused(&sources), list);
    assert_eq!(refused(&["rtl/design.f"]), list);
    dir.synthesize(&project(&sources), ORFS, BRIDGE_SLANG);
    assert_eq!(refused(&sources), list);
    // It comes before whatever else is wrong.
    assert_eq!(refused(&["rtl/gone.sv", "rtl/design.f"]), list);

    // No module of the design needs the file, so nothing else would tell that it is missing.
    dir.write("rtl/design.f", "bridge.sv\nunused.sv\n");
    let missing = "File of a filelist is missing: 'rtl/design.f' lists 'rtl/unused.sv', which does not exist in the workspace.";
    assert_eq!(refused(&sources), format!("{list} {missing}"));
}

#[test]
fn designs_with_missing_modules_do_not_pass() {
    let dir = Dir::new("incomplete");
    let top = |instances: &str| {
        let code = format!(
            "primitive p_buf (o, i); output o; input i; table 0 : 0; 1 : 1; endtable endprimitive\n\
             module bridge (input clk, d, output reg q, output w, x);\n\
             always @(posedge clk) q <= d;\n{instances}\nendmodule\n"
        );
        dir.write("rtl/top.v", &code);
    };
    let sources = ["rtl/top.v"];
    let audit = |project: ProjectManifest| {
        let audit = dir.audit_project(project).unwrap();
        assert_eq!(audit.engine, "rust_structural");
        assert!(audit.violations.is_empty(), "{audit:?}");
        audit
    };
    let warning = |names: &str| {
        format!("These modules are not in the sources, so crossings in them are not found: {names}")
    };

    top("");
    let complete = audit(project(&sources));
    assert!(
        complete.passed && complete.warnings.is_empty(),
        "{complete:?}"
    );

    top("dma u_dma (.clk(clk), .q(w));");
    let incomplete = audit(project(&sources));
    assert!(!incomplete.passed);
    assert_eq!(incomplete.warnings, [warning("dma")]);
    // It is saved like that.
    let workspace = Workspace::open(&dir.0).unwrap();
    let saved = openhighway_workspace::load_cdc_audit(workspace.root(), &project(&sources));
    assert!(!saved.unwrap().unwrap().passed);
    dir.write(
        "rtl/dma.v",
        "module dma (input clk, output q); assign q = clk; endmodule",
    );
    assert!(audit(project(&["rtl/top.v", "rtl/dma.v"])).passed);

    // Hard macros have no source, but only those that the project knows. Neither have the cells of the PDK.
    let cell = "sky130_fd_sc_hd__buf_1";
    top(&format!(
        "ram u_ram (.clk(clk), .q(w));\n{cell} u_buf (.A(d), .X(x));\np_buf u_p (x, d);"
    ));
    let names = warning(&format!("p_buf, ram, {cell}"));
    let unknown = audit(project(&sources));
    assert!(!unknown.passed);
    assert_eq!(unknown.warnings, [names.clone()]);
    let mut with_macro = project(&sources);
    let ram = json!({ "name": "ram", "lef_path": "ip/ram.lef", "gds_path": "ip/ram.gds" });
    with_macro.macros = vec![serde_json::from_value(ram).unwrap()];
    let known = audit(with_macro);
    assert!(known.passed, "{known:?}");
    assert_eq!(known.warnings, [names]);
}

#[test]
fn sources_are_read_quickly() {
    let code = crate::lexer::without_comments(BRIDGE);
    // Tests may share the processor, so the best of some attempts counts.
    let time = |_| {
        let start = Instant::now();
        let design = structural::read(&[("bridge.sv", &code)], "bridge").unwrap();
        rules::audit(&design.graph);
        start.elapsed()
    };
    let best = (0..5).map(time).min().unwrap();
    assert!(best < Duration::from_millis(50), "{best:?}");
}

#[test]
fn audits_tell_which_sources_they_are_about() {
    let dir = Dir::new("fingerprint");
    let audit = || {
        let audit = dir.audit(&["rtl/bridge.sv"]).unwrap();
        audit.sources_fingerprint.unwrap()
    };
    let before = audit();
    assert_eq!(before.len(), 64);
    assert_eq!(audit(), before);
    dir.write("rtl/bridge.sv", &format!("{BRIDGE}\n// changed\n"));
    assert_ne!(audit(), before);
}

/// A module with the macros that a library of flip-flops would define.
const WITH_MACROS: &str = "module macros (input clk_a, clk_b, d, output q);
  logic a, s1, s2;
  `FF(a, d, 1'b0, clk_a)
  `FF(s1, a, 1'b0, clk_b)
  `FF(s2, s1, 1'b0, clk_b)
  assign q = s2;
endmodule
";

#[test]
fn macros_that_are_not_expanded_fail() {
    let definition = "`define FF(q, d, reset, clk) always_ff @(posedge clk) q <= d;\n";
    // The definition may be missing, or there, where it is not known what it does to other code.
    for (top, code) in [
        ("macros", WITH_MACROS.to_string()),
        ("macros_known", definition.to_string() + WITH_MACROS),
    ] {
        let code = code.replace("module macros", &format!("module {top}"));
        let audits = audits_of(top, &code, &[]);
        let audit = &audits[0];
        assert!(audit.incomplete && !audit.passed, "{audit:?}");
        let warning =
            "These macros are not expanded, so registers and crossings in them are not found: FF";
        assert_eq!(audit.warnings, [warning]);
        assert_eq!(incomplete_reasons(audit), [warning]);
    }
}

#[test]
fn only_macros_that_may_hide_something_count() {
    let unexpanded = |code: &str| {
        let code = crate::lexer::without_comments(code);
        let design = structural::read(&[("top.sv", &code)], "top").unwrap();
        design.unexpanded.into_iter().collect::<Vec<String>>()
    };
    let module = |ports: &str, code: &str| {
        format!("module top #(parameter FAST = 0) ({ports});\n{code}\nendmodule\n")
    };
    let ports = "input clk, rst_n, d, output logic q";
    for (code, expected) in [
        ("`FFL(q, d, en, 1'b0)", vec!["FFL"]),
        ("`FLOP(q, d); `REG(q, d)", vec!["FLOP", "REG"]),
        ("`FFARN(q, d, 1'b0, clk, rst_n)", vec!["FFARN"]),
        (
            "always_ff @(posedge clk) begin `UPDATE(q, d); end",
            vec!["UPDATE"],
        ),
        (
            "always_ff @(posedge clk) if (`IS_SET(d)) q <= 1;",
            vec!["IS_SET"],
        ),
        ("always_ff @(`EDGES(clk, rst_n)) q <= d;", vec!["EDGES"]),
        ("assign `FIELD(q) = d;", vec!["FIELD"]),
        ("`FLOPS", vec!["FLOPS"]),
        // Only what this design has of them.
        ("if (FAST) begin `FF(q, d) end else assign q = d;", vec![]),
        ("assign q = d == `LEVEL;", vec![]),
    ] {
        assert_eq!(unexpanded(&module(ports, code)), expected, "{code}");
    }
    assert_eq!(unexpanded(&module("`BUS(a), input clk", "")), ["BUS"]);
    let other = "module other; `FF(a, b) endmodule\n";
    assert!(unexpanded(&(module(ports, "") + other)).is_empty());

    // Those that are known to be logic, or nothing at all.
    let known = "`define MAX(a, b) ((a) > (b) ? (a) : (b))
        `define EDGES(clk, rst) posedge clk or negedge rst
        `define CHECK(name, prop) name: assert property (@(posedge clk) prop);\n";
    let code = "`CHECK(no_x, d)
        always_ff @(`EDGES(clk, rst_n)) if (!rst_n) q <= 0; else q <= `MAX(d, q);";
    let code = known.to_string() + &module(ports, code);
    assert!(unexpanded(&code).is_empty());
    let findings = check(&code);
    assert_eq!(
        (findings.clocks, findings.resets),
        (vec!["clk".into()], vec!["rst_n".into()])
    );
}

#[test]
fn designs_that_are_too_large_do_not_pass() {
    let too_large = "The design is too large for this check";
    // Modules in modules without an end.
    let code = "module deep (input clk); deep u_deep (.clk(clk)); endmodule";
    let audits = audits_of("deep", code, &[]);
    let audit = &audits[0];
    assert!(audit.incomplete && !audit.passed, "{audit:?}");
    assert_eq!(
        audit.warnings,
        [format!("{too_large}. Only a part of it was read")]
    );
    assert_eq!(incomplete_reasons(audit).len(), 1);

    // More resets than anybody looks at.
    let resets = 0..=100;
    let registers = resets.map(|i| {
        format!("always_ff @(posedge clk or negedge rst[{i}]) if (!rst[{i}]) q[{i}] <= 0; else q[{i}] <= 1;\n")
    });
    let code = format!(
        "module resets (input clk, input [100:0] rst, output logic [100:0] q);\n{}endmodule\n",
        registers.collect::<String>()
    );
    let audits = audits_of("resets", &code, &[]);
    let audit = &audits[0];
    assert!(audit.incomplete && !audit.passed, "{audit:?}");
    let expected = "There are too many combinations of clocks and resets: 101. Crossings between resets were not checked";
    assert_eq!(incomplete_reasons(audit), [expected]);
}

#[test]
fn values_with_too_many_sources_are_noticed() {
    use super::graph::{Edge, Graph, Kind, Net, Node};
    let graph = |inputs: usize| {
        let node = |kind| Node::new(String::new(), kind, Some(1));
        let mut nodes = vec![node(Kind::Register)];
        for id in 1..=inputs {
            nodes.push(node(Kind::Input));
            let from = Net { id, bits: None };
            nodes[0].inputs.push(Edge::wire(from, None));
        }
        Graph::new(nodes)
    };
    for (inputs, is_cut) in [(10, false), (100_002, true)] {
        let graph = graph(inputs);
        graph.origins(0);
        assert_eq!(graph.is_cut(), is_cut);
    }
}

#[test]
fn gray_codes_of_functions_are_followed() {
    let package = "package codes;
          function automatic logic [7:0] encode(input logic [7:0] value);
            return value ^ (value >> 1);
          endfunction
          function automatic logic [7:0] to_gray(input logic [7:0] value);
            return value;
          endfunction
        endpackage\n";
    let code = |value: &str| {
        let code = format!(
            "import codes::*; logic [7:0] bin, ptr, s1;
             always_ff @(posedge clk_a) begin bin <= bin + 8'd1; ptr <= {value}; end
             always_ff @(posedge clk_b) begin s1 <= ptr; dout <= s1; end"
        );
        package.to_string() + &two_clocks(&code)
    };
    for clean in ["codes::encode(bin)", "encode(bin)", "encode(.value(bin))"] {
        let findings = check(&code(clean));
        // Names of arguments are not understood, so it is not known that this is fine.
        let is_known = !clean.contains('.');
        assert_eq!(findings.violations.is_empty(), is_known, "{clean}");
    }
    for loose in [
        "to_gray(bin)",
        "codes::to_gray(bin)",
        "bin2gray(bin)",
        "encode(bin) + 8'd1",
    ] {
        let findings = check(&code(loose));
        assert_eq!(
            found(&findings),
            [("cdc_unsync_multi_bit", "ptr", 8)],
            "{loose}"
        );
    }
}

#[test]
fn signals_without_a_known_width_need_a_gray_code() {
    let code = |value: &str| {
        two_clocks(&format!(
            "logic [WIDTH-1:0] bin, next, ptr, s1, s2;
             assign next = bin + 1'b1;
             always_ff @(posedge clk_a) begin bin <= next; ptr <= {value}; end
             always_ff @(posedge clk_b) begin s1 <= ptr; s2 <= s1; end
             assign q = s2[0];"
        ))
    };
    for gray in ["next ^ (next >> 1)", "din[0] ? (next >> 1) ^ next : '0"] {
        let findings = check(&code(gray));
        assert!(findings.violations.is_empty(), "{:?}", findings.violations);
    }
    for other in [
        "next",
        "next ^ (bin >> 1)",
        "din[0] ? next ^ (next >> 1) : next",
        "next ^ (next >> 2)",
    ] {
        let findings = check(&code(other));
        assert_eq!(
            found(&findings),
            [("cdc_unsync_multi_bit", "ptr", 1)],
            "{other}"
        );
        let message = &findings.violations[0].message;
        assert!(
            message.ends_with("The sources do not tell how many bits it has"),
            "{message}"
        );
    }
}
