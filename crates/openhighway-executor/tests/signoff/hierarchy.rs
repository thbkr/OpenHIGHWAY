//! LEC of designs with macros, and with state machines whose codes only the synthesis knows. Yosys makes the
//! netlists here, so these tests are skipped where it is not installed.

use super::registers::{synthesize_with, write_cells};
use super::*;

/// Each state has three bits before and after the synthesis, so the names of the registers do not tell
/// whether that has changed them.
const THREE_STATES: &str =
    "module dut (input clk, input rst_n, input a, input b, output on, output off);
  reg [2:0] s;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) s <= 3'd0;
    else case (s)
      3'd0: if (a) s <= 3'd6;
      3'd6: if (b) s <= 3'd3;
      3'd3: s <= a ? 3'd6 : 3'd0;
      default: s <= 3'd0;
    endcase
  assign on = s == 3'd6, off = s == 3'd3 && b;
endmodule
";

#[tokio::test]
async fn real_yosys_follows_the_codes_of_the_synthesis() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    let manager = workspace.manager();
    write_cells(&workspace);
    workspace.write("rtl/dut.v", THREE_STATES);
    let compare = async |guided: bool, netlist: Option<&str>| {
        let mut request = request.clone();
        request.use_svf_guidance = (!guided).then_some(false);
        request.netlist_path = netlist.map(String::from);
        manager.run_formal_lec(request).await.unwrap()
    };

    // The log tells that the codes are still those of the RTL, or which ones they have become.
    let log = REPORTS.replace("/reports/", "/logs/") + "/1_2_yosys.txt";
    workspace.write(&log, "");
    // Bits of the state, and outputs. One of these is a bit of the state in the end.
    for (options, states, points) in [("-nofsm", 0, 5), ("", 1, 4)] {
        synthesize_with(&workspace, &format!("synth {options}"), "", &log);
        let text = std::fs::read_to_string(workspace.0.join(&log)).unwrap();
        assert_eq!(text.matches("Recoding FSM").count(), states, "{options}");
        let result = compare(true, None).await;
        assert!(result.passed, "{options}: {result:?}");
        assert_eq!(result.svf_guidance_used, Some(true), "{options}");
        assert_eq!(result.checked_points, points, "{options}: {result:?}");
        let result = compare(false, None).await;
        assert_eq!(result.svf_guidance_used, Some(false), "{options}");
        assert_eq!(result.passed, states == 1, "{options}: {result:?}");
    }
    let kept = ".openhighway-work/p/lec/lec_post_synth.fsm";
    assert!(!workspace.0.join(kept).exists());
    assert!(compare(true, None).await.passed);
    let codes = std::fs::read_to_string(workspace.0.join(kept)).unwrap();
    assert!(codes.starts_with(".fsm dut s\n.map "), "{codes}");
    assert_eq!(codes.lines().count(), 4, "{codes}");

    // Codes that Yosys does not choose by itself come from a file with the name of the netlist.
    let steps =
        "proc; opt -nodffe -nosdff; fsm -encoding binary -encfile net/dut.fsm; synth -nofsm";
    workspace.write("net/dut.fsm", "");
    synthesize_with(&workspace, steps, "net/dut.v", "net/dut.log");
    let result = compare(true, Some("net/dut.v")).await;
    assert!(result.passed, "{result:?}");
    // The state only has two bits there.
    assert_eq!(
        (result.checked_points, result.svf_guidance_used),
        (4, Some(true))
    );
    let result = compare(false, Some("net/dut.v")).await;
    assert!(!result.passed, "{result:?}");

    // What the synthesis tells is no proof.
    let codes = std::fs::read_to_string(workspace.0.join("net/dut.fsm")).unwrap();
    assert_eq!(codes.lines().count(), 4, "{codes}");
    let wrong = codes.replace(" 01\n", " x\n").replace(" 10\n", " 01\n");
    let wrong = wrong.replace(" x\n", " 10\n");
    assert_ne!(wrong, codes);
    workspace.write("net/dut.fsm", &wrong);
    let result = compare(true, Some("net/dut.v")).await;
    assert!(!result.passed, "{wrong}: {result:?}");
    workspace.write("net/dut.fsm", &codes);
    workspace.write("rtl/dut.v", &THREE_STATES.replace("if (b) s", "if (a) s"));
    let result = compare(true, Some("net/dut.v")).await;
    assert!(!result.passed, "{result:?}");
}

/// Two blocks, and the logic between them.
const CHIP: &str = "module dut (input clk, input [1:0] d, output [1:0] y);
  wire [1:0] a;
  block u_a (.clk(clk), .d(d), .q(a));
  block u_b (.clk(clk), .d(~{a[0], a[1]}), .q(y));
endmodule
";
const BLOCK: &str = "module block (input clk, input [1:0] d, output reg [1:0] q);
  always @(posedge clk) q <= {d[0] & d[1], ~d[0]};
endmodule
";

#[tokio::test]
async fn real_yosys_leaves_out_what_is_inside_of_macros() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    let workspace = Workspace::new();
    let mut request = workspace.synthesized();
    let manager = workspace.manager();
    write_cells(&workspace);
    let pin = |(name, direction): (&str, &str)| {
        format!(" PIN {name}\n  DIRECTION {direction} ;\n END {name}\n")
    };
    let pins = [
        ("clk", "INPUT"),
        ("d[0]", "INPUT"),
        ("d[1]", "INPUT"),
        ("q[0]", "OUTPUT"),
        ("q[1]", "OUTPUT"),
    ];
    let pins: String = pins.map(pin).concat();
    let lef = format!("MACRO block\n CLASS BLOCK ;\n SIZE 9 BY 9 ;\n{pins}END block\n");
    workspace.write("macros/block/block.lef", &lef);
    let block = json!({ "name": "block", "lef_path": "macros/block/block.lef", "gds_path": "" });
    request.project.macros = vec![serde_json::from_value(block).unwrap()];
    let compare = async |hierarchical: Option<bool>, sources: &[&str]| {
        let mut request = request.clone();
        request.hierarchical_blackbox = hierarchical;
        request.project.source_files = sources.iter().map(|file| file.to_string()).collect();
        manager.run_formal_lec(request).await.unwrap()
    };

    // The netlist has the macros. It does not matter if the RTL has a module for them, too, nor what that does.
    workspace.write("rtl/dut.v", CHIP);
    workspace.write("rtl/block.v", &BLOCK.replace("q <= {", "q <= ~{"));
    workspace.write(
        "block.bb.v",
        &BLOCK.replace("module block", "(* blackbox *) module block"),
    );
    synthesize_with(
        &workspace,
        "read_verilog -lib block.bb.v; synth",
        "",
        "yosys.log",
    );
    // d is swapped and inverted in front of u_b, and y comes from it. The clock counts as well.
    for sources in [&["rtl/dut.v"][..], &["rtl/dut.v", "rtl/block.v"]] {
        for hierarchical in [None, Some(true), Some(false)] {
            let result = compare(hierarchical, sources).await;
            assert!(result.passed, "{sources:?}: {result:?}");
            assert_eq!(result.checked_points, 8, "{sources:?}: {result:?}");
            assert_eq!(result.blackboxed_macros, ["block"]);
        }
    }
    // The one that it was packaged with comes first, but only if it has the ports.
    for stub in [BLOCK, "module block (input clk); endmodule\n"] {
        workspace.write("macros/block/block.bb.v", stub);
        assert!(compare(None, &["rtl/dut.v"]).await.passed, "{stub}");
    }
    workspace.write("rtl/dut.v", &CHIP.replace("{a[0], a[1]}", "a"));
    let result = compare(None, &["rtl/dut.v", "rtl/block.v"]).await;
    let wrong = result.mismatches.iter().map(|m| m.signal.as_str());
    let mut wrong: Vec<&str> = wrong.collect();
    wrong.sort_unstable();
    assert_eq!(wrong, ["u_b.d[0]", "u_b.d[1]"], "{result:?}");

    // A netlist with a hierarchy has modules for them as well. They are only compared if someone wants that.
    workspace.write("rtl/dut.v", CHIP);
    workspace.write("rtl/block.v", BLOCK);
    synthesize_with(
        &workspace,
        "read_verilog rtl/block.v; synth",
        "",
        "yosys.log",
    );
    let sources = ["rtl/dut.v", "rtl/block.v"];
    let result = compare(None, &sources).await;
    assert!(result.passed && result.checked_points == 8, "{result:?}");
    assert_eq!(result.blackboxed_macros, ["block"]);
    let result = compare(Some(false), &sources).await;
    // Two registers, and two that are outputs.
    assert!(result.passed && result.checked_points == 4, "{result:?}");
    assert!(result.blackboxed_macros.is_empty(), "{result:?}");
    workspace.write("rtl/block.v", &BLOCK.replace("d[0] & d[1]", "d[0] | d[1]"));
    assert!(compare(None, &sources).await.passed);
    assert!(!compare(Some(false), &sources).await.passed);

    // The synthesis has used the module, so that there is no macro.
    workspace.write("rtl/block.v", BLOCK);
    let flat = "read_verilog rtl/block.v; synth -flatten";
    synthesize_with(&workspace, flat, "", "yosys.log");
    let result = compare(None, &sources).await;
    assert!(result.passed && result.checked_points == 4, "{result:?}");
    assert!(result.blackboxed_macros.is_empty(), "{result:?}");
    assert!(
        result.detail.contains("the logic of some macros instead"),
        "{result:?}"
    );
}
