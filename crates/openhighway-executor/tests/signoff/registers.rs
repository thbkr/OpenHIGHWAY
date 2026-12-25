//! LEC of registers that the netlist stores in another way, or without a name. Yosys makes the netlists here,
//! so these tests are skipped where it is not installed.

use super::*;

const LIBRARY: &str = "tools/share/pdk/sky130A/libs.ref/cells/lib/cells.lib";
const REGISTERS: &str = r#"
  cell (dffr) {
    ff (IQ, IQN) { clocked_on : "CK"; next_state : "D"; clear : "!RN"; }
    pin (CK) { direction : input; clock : true; }
    pin (RN) { direction : input; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
  }
}
"#;

/// The cells for what is left of the logic after the synthesis.
const GATES: &str = r"module \$_NOT_ (input A, output Y); inv _TECHMAP_REPLACE_ (.A(A), .Y(Y)); endmodule
module \$_NAND_ (input A, B, output Y); nand2 _TECHMAP_REPLACE_ (.A(A), .B(B), .Y(Y)); endmodule
";

/// The synthesis gives each state a bit. The shift needs the code of the RTL.
const SEQUENCER: &str = "module dut (input clk, input rst_n, input go, input stop, input [1:0] d,
            output reg [7:0] grant, output busy);
  localparam IDLE = 3'd0, LOAD = 3'd1, RUN = 3'd2, WAIT = 3'd3, DONE = 3'd4;
  reg [2:0] state;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) state <= IDLE;
    else case (state)
      IDLE: if (go) state <= LOAD;
      LOAD: state <= RUN;
      RUN: if (stop) state <= DONE; else if (d[0]) state <= WAIT;
      WAIT: if (d[1]) state <= RUN;
      DONE: state <= IDLE;
      default: state <= IDLE;
    endcase
  always @(posedge clk or negedge rst_n)
    if (!rst_n) grant <= 0; else grant <= 8'd1 << state;
  assign busy = state == RUN || state == WAIT;
endmodule
";
/// The register is a part of the memory for Yosys, which gives it a name of its own.
const BUFFER: &str = "module dut (input clk, input we, input re, input [1:0] wa, input [1:0] ra,
            input [3:0] d, output [3:0] y);
  reg [3:0] mem [0:3];
  reg [3:0] kept;
  always @(posedge clk) begin
    if (we) mem[wa] <= d;
    if (re) kept <= mem[ra];
  end
  assign y = ~kept;
endmodule
";

/// Makes the netlist of the RTL, and keeps all names that Yosys has given to registers itself away from it.
fn synthesize(workspace: &Workspace, request: &LecRequest, rtl: &str) -> String {
    let cells = CELLS.trim_end().strip_suffix('}').unwrap();
    workspace.write(LIBRARY, &(cells.to_string() + REGISTERS));
    workspace.write("gates.v", GATES);
    workspace.write("rtl/dut.v", rtl);
    let netlist = format!("{RESULTS}/1_2_yosys.v");
    let made = Command::new("yosys")
        .current_dir(&workspace.0)
        .args(["-q", "-p"])
        .arg(format!(
            "read_verilog -sv rtl/dut.v; synth -flatten -top dut; dfflibmap -liberty {LIBRARY}; abc -g NAND; techmap -map gates.v; splitnets; opt_clean -purge; write_verilog -noattr -noexpr {netlist}"
        ))
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert_eq!(request.target_stage, LecTargetStage::PostSynth);
    std::fs::read_to_string(workspace.0.join(netlist)).unwrap()
}

/// Compares the netlist of a design with the design itself, and with others that it does not implement.
async fn only_the_same_design_passes(rtl: &str, points: u64, others: &[(&str, &str)]) -> LecResult {
    let workspace = Workspace::new();
    let request = workspace.synthesized();
    let manager = workspace.manager();
    synthesize(&workspace, &request, rtl);
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!((result.checked_points, result.unproven_points), (points, 0));
    for (old, new) in others {
        assert!(rtl.contains(old), "{old}");
        workspace.write("rtl/dut.v", &rtl.replace(old, new));
        let other = manager.run_formal_lec(request.clone()).await.unwrap();
        assert!(
            !other.passed && !other.mismatches.is_empty(),
            "{new}: {other:?}"
        );
    }
    result
}

#[tokio::test]
async fn real_yosys_proves_shifts_by_a_state_with_other_codes() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    // Five bits of the state, eight of the register, and one output. The netlist also keeps the former code for
    // the shift. Two of its bits have a register of their own.
    let others = [
        ("8'd1 << state", "8'd2 << state"),
        ("8'd1 << state", "8'd1 << (state ^ 3'd4)"),
        ("(stop) state <= DONE", "(stop) state <= IDLE"),
        ("DONE: state <= IDLE", "DONE: state <= LOAD"),
        ("state == RUN || state == WAIT", "state == RUN"),
        ("DONE = 3'd4", "DONE = 3'd6"),
    ];
    let result = only_the_same_design_passes(SEQUENCER, 16, &others).await;
    assert!(result.detail.contains("rst_n = 0"), "{result:?}");
}

#[tokio::test]
async fn real_yosys_finds_nameless_registers_of_memories() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    // 16 bits of the memory, four of the register, and four outputs.
    let others = [
        ("kept <= mem[ra]", "kept <= mem[ra ^ 1]"),
        ("kept <= mem[ra]", "kept <= mem[ra] & 4'd7"),
        ("if (re) kept", "kept"),
        ("mem[wa] <= d", "mem[wa] <= d | 1"),
        ("y = ~kept", "y = ~{kept[3:2], kept[0], kept[1]}"),
    ];
    only_the_same_design_passes(BUFFER, 24, &others).await;
}

#[tokio::test]
async fn real_yosys_needs_no_registers_that_do_nothing() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    let workspace = Workspace::new();
    let mut request = workspace.synthesized();
    let manager = workspace.manager();
    // Yosys does not see that `seen` changes nothing.
    let rtl = |y: &str| {
        DUT.replace(
            "  assign",
            "  reg seen;\n  always @(posedge clk) seen <= a ^ seen;\n  assign",
        )
        .replace("~q", y)
    };
    workspace.write("rtl/dut.v", &rtl("~q & (seen | ~q)"));
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(result.passed, "{result:?}");
    assert_eq!(result.checked_points, 2);
    assert!(result.detail.ends_with("1 bits: seen"), "{result:?}");
    workspace.write("rtl/dut.v", &rtl("~q & (seen | q)"));
    let result = manager.run_formal_lec(request.clone()).await.unwrap();
    assert!(!result.passed, "{result:?}");
    let signals: Vec<_> = result.mismatches.iter().map(|m| &*m.signal).collect();
    assert_eq!(signals, ["seen", "y"], "{result:?}");

    // No value fits in a loop with an odd number of inversions, so all could be proven there.
    workspace.write("rtl/dut.v", DUT);
    let last = "inv u4 (.A(q), .Y(y));";
    let wrong = "wire h; nand2 u4 (.A(h), .B(q), .Y(h)); nand2 u5 (.A(h), .B(q), .Y(y));";
    assert!(NETLIST.contains(last));
    workspace.write("loop.v", &NETLIST.replace(last, wrong));
    request.netlist_path = Some("loop.v".into());
    let result = manager.run_formal_lec(request).await.unwrap();
    assert!(!result.passed, "{result:?}");
    let is_loop = |m: &LecMismatch| m.reason.contains("combinational loop");
    assert!(result.mismatches.iter().any(is_loop), "{result:?}");
}
