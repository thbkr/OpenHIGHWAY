//! Finding the sources of a netlist.

use crate::{RtlIndex, RtlLocation};

const TOP: &str = "\
/* The top module,
   with a comment over several lines. */
module top (
    input  wire       clk,
    input  wire       rst_n,
    output reg  [7:0] q
);
    wire [7:0] level; // fifo level
    fifo #(.DEPTH(4)) u_fifo (.clk(clk), .level(level));
    generate
        genvar i;
        for (i = 0; i < 2; i = i + 1) begin : lane
            fifo u_lane (.clk(clk), .level());
        end
    endgenerate
    sram_1rw u_sram (.clk(clk));
    always @(posedge clk) q <= level;
endmodule
";
const FIFO: &str = "\
module fifo #(parameter DEPTH = 2) (clk, level);
    input clk;
    output [7:0] level;
    reg [7:0] level;

    reg [2:0] rp;
    typedef struct packed { logic [3:0] addr; } req_t;
    req_t req;
    always @(posedge clk) rp <= rp + 1;
endmodule
";

fn index() -> RtlIndex {
    let files = [("rtl/top.v", TOP), ("rtl/fifo.sv", FIFO)];
    RtlIndex::new(&files.map(|(path, text)| (path.to_string(), text.to_string())))
}

fn at(file: &str, line: u32) -> Option<RtlLocation> {
    let file = file.into();
    Some(RtlLocation { file, line })
}

#[test]
fn names_of_a_netlist_lead_to_their_declarations() {
    let index = index();
    let find = |name: &str| index.declaration("top", name);
    // Registers as Yosys, LibreLane and other tools name them, in flat designs and in others.
    for name in [
        "u_fifo/rp[0]$_DFFE_PN0P_",
        "u_fifo.rp[2]",
        "\\u_fifo.rp[1]$_DFF_P_ ",
        "u_fifo/rp_reg[0]",
        "lane[1].u_lane/rp[0]$_DFF_P_",
        "lane\\[0\\].u_lane.rp\\[0\\]",
    ] {
        assert_eq!(find(name), at("rtl/fifo.sv", 6), "{name}");
    }
    assert_eq!(find("q[7]$_DFF_P_"), at("rtl/top.v", 6));
    assert_eq!(find("rst_n"), at("rtl/top.v", 5));
    assert_eq!(find("level[3]"), at("rtl/top.v", 8));
    // Ports that are declared in the body.
    assert_eq!(find("u_fifo/clk"), at("rtl/fifo.sv", 2));
    assert_eq!(find("u_fifo/req.addr[1]"), at("rtl/fifo.sv", 8));
    // Instances, and macros without sources.
    assert_eq!(find("u_fifo"), at("rtl/top.v", 9));
    assert_eq!(find("u_sram"), at("rtl/top.v", 16));
    assert_eq!(find("u_sram/mem"), at("rtl/top.v", 16));
}

#[test]
fn names_without_a_meaning_lead_to_their_module_at_most() {
    let index = index();
    for name in [
        "u_fifo/_075_",
        "place140",
        "$auto$1",
        "_343_",
        "",
        "/",
        "u_x/y",
    ] {
        assert_eq!(index.declaration("top", name), None, "{name}");
    }
    let enclosing = |name: &str| index.enclosing("top", name);
    assert_eq!(enclosing("u_fifo/_075_"), at("rtl/fifo.sv", 1));
    assert_eq!(enclosing("lane[1].u_lane/place1"), at("rtl/fifo.sv", 1));
    assert_eq!(enclosing("u_sram/x/_1_"), at("rtl/top.v", 16));
    assert_eq!(enclosing("_343_"), None);
    assert_eq!(enclosing(""), None);
    assert_eq!(index.module("fifo"), at("rtl/fifo.sv", 1));
    assert_eq!(index.module("sram_1rw"), None);
}

#[test]
fn without_the_hierarchy_only_unique_names_count() {
    let index = index();
    // The netlist has another top module, or names that the sources do not.
    assert_eq!(
        index.declaration("chip", "u_core/rp[0]"),
        at("rtl/fifo.sv", 6)
    );
    assert_eq!(
        index.declaration("top", "u_core/rp[0]"),
        at("rtl/fifo.sv", 6)
    );
    // Two modules have this one.
    assert_eq!(index.declaration("chip", "clk"), None);
    assert!(RtlIndex::new(&[]).is_empty());
    let broken = [("a.v".to_string(), "module ( endmodule begin [".to_string())];
    assert!(RtlIndex::new(&broken).is_empty());
}
