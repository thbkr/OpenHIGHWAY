//! LEC of chips, whose ports are all `inout` because pads are bonded to them. The clock comes in through one of them.
//! These tests are skipped where Yosys is not installed.

use openhighway_viz_core::Chip;

use super::*;

const CORE: &str = "module dut (input clk, input [1:0] a, output [1:0] q, output y,
  input io_in, output io_out, output io_oe);
  reg r, s;
  always @(posedge clk) begin r <= a[0] & a[1]; s <= ~io_in; end
  assign q = {s, r}, y = ~(r & s), io_out = ~a[0], io_oe = r;
endmodule
";
/// What the synthesis makes of the chip.
const CHIP_NETLIST: &str = "module dut_chip (a_PAD, clk_PAD, io_PAD, q_PAD, y_PAD);
  inout [1:0] a_PAD, q_PAD; inout clk_PAD, io_PAD, y_PAD;
  wire [1:0] a; wire clk, r, s, n1, n2, n3, y, io_in, io_out;
  sg13g2_IOPadIn p_clk (.pad(clk_PAD), .p2c(clk));
  sg13g2_IOPadIn p_a0 (.pad(a_PAD[0]), .p2c(a[0]));
  sg13g2_IOPadIn p_a1 (.pad(a_PAD[1]), .p2c(a[1]));
  sg13g2_IOPadOut16mA p_q0 (.pad(q_PAD[0]), .c2p(r));
  sg13g2_IOPadOut16mA p_q1 (.pad(q_PAD[1]), .c2p(s));
  sg13g2_IOPadOut16mA p_y (.pad(y_PAD), .c2p(y));
  sg13g2_IOPadInOut16mA p_io (.pad(io_PAD), .c2p(io_out), .c2p_en(r), .p2c(io_in));
  nand2 u1 (.A(a[0]), .B(a[1]), .Y(n1));
  inv u2 (.A(n1), .Y(n2));
  inv u3 (.A(io_in), .Y(n3));
  nand2 u4 (.A(r), .B(s), .Y(y));
  inv u5 (.A(a[0]), .Y(io_out));
  dff \\u_core.r$_DFF_P_ (.CK(clk), .D(n2), .Q(r));
  dff \\u_core.s$_DFF_P_ (.CK(clk), .D(n3), .Q(s));
endmodule
";
/// Input and output pads have a function in this library, like those of IHP, and bidirectional ones have none.
const PAD_CELLS: &str = r#"
  cell (nor2) {
    pin (A) { direction : input; }
    pin (B) { direction : input; }
    pin (Y) { direction : output; function : "!(A+B)"; }
  }
  cell (buff) {
    pin (A) { direction : input; }
    pin (Y) { direction : output; function : "A"; }
  }
  cell (sg13g2_IOPadIn) {
    pin (pad) { direction : input; is_pad : true; }
    pin (p2c) { direction : output; function : "pad"; }
  }
  cell (sg13g2_IOPadOut16mA) {
    pin (c2p) { direction : input; }
    pin (pad) { direction : output; is_pad : true; function : "c2p"; }
  }
  cell (sg13g2_IOPadInOut16mA) {
    pin (c2p) { direction : input; }
    pin (c2p_en) { direction : input; }
    pin (p2c) { direction : output; function : "pad"; }
    pin (pad) { direction : inout; is_pad : true; }
  }
  cell (sg13g2_IOPadVdd) { }
  cell (sg13g2_IOPadVss) { }
  cell (sg13g2_IOPadIOVdd) { }
  cell (sg13g2_IOPadIOVss) { }
  cell (sg13g2_Corner) { }
}
"#;

/// Replaces a part of the netlist by something wrong, and names of signals that this changes, one of which must be
/// reported. A single gate each, and then connections of pads.
const CORRUPTED: [(&str, &str, &[&str]); 16] = [
    ("nand2 u1", "nor2 u1", R),
    ("inv u2", "buff u2", R),
    ("inv u3", "buff u3", S),
    ("nand2 u4", "nor2 u4", Y),
    ("inv u5", "buff u5", &["p_io.c2p"]),
    (".CK(clk), .D(n2)", ".CK(n3), .D(n2)", R),
    (".D(n2)", ".D(n1)", R),
    (".D(n2)", ".D(1'b0)", R),
    (
        "p_y (.pad(y_PAD), .c2p(y))",
        "p_y (.pad(y_PAD), .c2p(r))",
        Y,
    ),
    ("p_y (.pad(y_PAD), .c2p(y))", "p_y (.pad(y_PAD))", Y),
    ("p_y (.pad(y_PAD),", "p_y (", &["y_PAD"]),
    (
        "p_q0 (.pad(q_PAD[0])",
        "p_q0 (.pad(q_PAD[1])",
        &["q_PAD[0]"],
    ),
    ("p_a1 (.pad(a_PAD[1])", "p_a1 (.pad(a_PAD[0])", A1),
    ("p_clk (.pad(clk_PAD)", "p_clk (.pad(a_PAD[1])", CLK),
    // The pad would drive what comes in there.
    (
        "p_y (.pad(y_PAD)",
        "p_y (.pad(clk_PAD)",
        &["y_PAD", "clk_PAD"],
    ),
    ("p_io (.pad(io_PAD),", "p_io (", &["io_PAD"]),
];
/// The registers and what they drive, which can have several names.
const R: &[&str] = &["u_core.r", "q_PAD[0]", "p_q0.c2p", "p_io.c2p_en"];
/// Pads of inputs. Either the register that depends on one is reported, or the port that has lost its pad.
const A1: &[&str] = &["q_PAD[0]", "p_io.c2p_en", "a_PAD[1]"];
const CLK: &[&str] = &["q_PAD[0]", "p_io.c2p_en", "clk_PAD"];
const S: &[&str] = &["u_core.s", "q_PAD[1]", "p_q1.c2p"];
const Y: &[&str] = &["y_PAD", "p_y.c2p"];

/// Compares a netlist with the chip as it is, and with each of these changes. `prepare` writes everything else.
/// Returns the number of signals.
async fn only_the_right_netlist_passes(
    prepare: impl Fn(&Workspace) -> LecRequest,
    path: &str,
    netlist: &str,
) -> u64 {
    let right = ("", "", &[][..]);
    let mut running = tokio::task::JoinSet::new();
    let mut checked = 0;
    for (old, new, signals) in std::iter::once(right).chain(CORRUPTED) {
        let workspace = Workspace::new();
        let request = prepare(&workspace);
        assert!(netlist.contains(old), "{old}");
        workspace.write(path, &netlist.replacen(old, new, 1));
        while running.len() >= 6 {
            running.join_next().await.unwrap().unwrap();
        }
        let compare = async move {
            let result = workspace.manager().run_formal_lec(request).await.unwrap();
            assert_eq!(result.passed, new.is_empty(), "{new}: {result:?}");
            let mut found = result.mismatches.iter().map(|m| m.signal.as_str());
            let is_named = found.any(|signal| signals.contains(&signal));
            assert_eq!(is_named, !new.is_empty(), "{new}: {result:?}");
            result.checked_points
        };
        match new {
            "" => checked = compare.await,
            _ => _ = running.spawn(compare),
        }
    }
    while let Some(ended) = running.join_next().await {
        ended.unwrap();
    }
    checked
}

#[tokio::test]
async fn real_yosys_notices_each_wrong_gate_of_a_chip_with_a_padring() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    let pad = |(instance, edge, role, signal): (&str, &str, &str, Option<&str>)| json!({ "instance_name": instance, "edge": edge, "order": 0, "role": role, "signal_name": signal });
    let pads = [
        ("p_clk", "north", "digital_in", Some("clk")),
        ("p_a0", "north", "digital_in", Some("a[0]")),
        ("p_a1", "north", "digital_in", Some("a[1]")),
        ("p_q0", "east", "digital_out", Some("q[0]")),
        ("p_q1", "east", "digital_out", Some("q[1]")),
        ("p_y", "east", "digital_out", Some("y")),
        ("p_io", "west", "digital_inout", Some("io")),
        ("p_vdd", "west", "vdd_core", None),
        ("p_vss", "west", "vss_core", None),
        ("p_vddio", "south", "vdd_io", None),
        ("p_vssio", "south", "vss_io", None),
    ];
    let floorplan = json!({ "padring": {
        "enabled": true, "die_width_um": 1500.0, "die_height_um": 1500.0, "pad_ring_margin_um": 400.0,
        "pads": pads.map(pad)
    } });
    let prepare = |workspace: &Workspace| {
        let mut request = workspace.synthesized();
        request.project.pdk = "ihp-sg13g2".into();
        request.project.floorplan = Some(serde_json::from_value(floorplan.clone()).unwrap());
        let cells = CELLS.trim_end().strip_suffix('}').unwrap().to_string() + PAD_CELLS;
        let library = "tools/share/pdk/ihp-sg13g2/libs.ref/cells/lib/cells.lib";
        workspace.write(library, &cells);
        workspace.write("rtl/dut.v", CORE);
        let sources = [("rtl/dut.v".to_string(), CORE.to_string())];
        let chip = Chip::of(&request.project, &sources, &[]).unwrap().unwrap();
        assert!(chip.wrapper.contains("inout wire clk_PAD"));
        workspace.write(".openhighway-work/p/dut_chip.v", &chip.wrapper);
        request
    };
    let path = ".openhighway-work/p/results/ihp-sg13g2/dut/base/1_2_yosys.v";
    let checked = only_the_right_netlist_passes(prepare, path, CHIP_NETLIST).await;
    // Two registers that are outputs as well, y, the port of the bidirectional pad, and the two pins that it gets.
    assert_eq!(checked, 6);
}

/// The same chip, written by hand. The pads of its I/O cells are all `inout`, and nothing else tells what they do.
#[tokio::test]
async fn real_yosys_finds_out_what_the_ports_of_a_chip_are_for() {
    if Command::new("yosys").arg("-V").output().is_err() {
        eprintln!("skipped: Yosys is not installed");
        return;
    }
    let boxes = PAD_CELLS
        .replace("direction : input; is_pad", "direction : inout; is_pad")
        .replace(
            "direction : output; is_pad : true; function : \"c2p\"",
            "direction : inout; is_pad : true",
        );
    assert_eq!(boxes.matches("direction : inout").count(), 3);
    let cells = CELLS.trim_end().strip_suffix('}').unwrap().to_string() + &boxes;
    let rtl = "module dut (inout [1:0] a_PAD, inout clk_PAD, inout io_PAD, inout [1:0] q_PAD, inout y_PAD);
  wire [1:0] a, q; wire clk, y, io_in, io_out, io_oe;
  core u_core (.clk(clk), .a(a), .q(q), .y(y), .io_in(io_in), .io_out(io_out), .io_oe(io_oe));
  sg13g2_IOPadIn p_clk (.pad(clk_PAD), .p2c(clk));
  sg13g2_IOPadIn p_a0 (.pad(a_PAD[0]), .p2c(a[0]));
  sg13g2_IOPadIn p_a1 (.pad(a_PAD[1]), .p2c(a[1]));
  sg13g2_IOPadOut16mA p_q0 (.pad(q_PAD[0]), .c2p(q[0]));
  sg13g2_IOPadOut16mA p_q1 (.pad(q_PAD[1]), .c2p(q[1]));
  sg13g2_IOPadOut16mA p_y (.pad(y_PAD), .c2p(y));
  sg13g2_IOPadInOut16mA p_io (.pad(io_PAD), .c2p(io_out), .c2p_en(io_oe), .p2c(io_in));
endmodule
";
    let rtl = rtl.to_string() + &CORE.replace("module dut", "module core");
    let prepare = |workspace: &Workspace| {
        let request = workspace.synthesized();
        let library = "tools/share/pdk/sky130A/libs.ref/cells/lib/cells.lib";
        workspace.write(library, &cells);
        workspace.write("rtl/dut.v", &rtl);
        request
    };
    let netlist = CHIP_NETLIST.replace("module dut_chip", "module dut");
    let path = format!("{RESULTS}/1_2_yosys.v");
    let checked = only_the_right_netlist_passes(prepare, &path, &netlist).await;
    // The pins that macros get, which are all pads here, and the ports of the pads that drive one.
    assert_eq!(checked, 12);
}
