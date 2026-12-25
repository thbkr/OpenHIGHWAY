use openhighway_core::RtlScanReport;

use crate::lexer::without_comments;
use crate::{DesignInstances, outline, scan_files};

fn scan(code: &str) -> RtlScanReport {
    scan_files(&[("top.sv".into(), code.into())], Some("top"))
}

fn instances(code: &str, macros: &[&str]) -> DesignInstances {
    let files = [("top.sv".into(), code.into())];
    let found = outline(&files, "top", macros, &[]);
    found.unwrap().instances
}

fn names(found: &DesignInstances) -> Vec<(&str, &str)> {
    let found = found.instances.iter();
    found
        .map(|i| (i.instance_name.as_str(), i.module_name.as_str()))
        .collect()
}

#[test]
fn reports_have_ports_and_instances_of_the_top_module() {
    let report = scan(
        "module top #(parameter W = 8) (input logic clk, input logic [W-1:0] d, output [3:0][1:0] q, inout vin);
           core u_core (.clk, .d(d));
           sram_32x8 #(.INIT(0)) u_ram (.clk0(clk));
           sky130_fd_sc_hd__inv_1 u_inv (.A(d[0]));
         endmodule
         module core (input clk, input [7:0] d);
           sram_32x8 u_ram (.clk0(clk)); stage u_stage (.clk); sky130_fd_sc_hd__buf_1 u_buf ();
         endmodule
         module stage (input clk); reg q; always @(posedge clk) q <= !q; endmodule",
    );
    let ports = report.top_ports.iter();
    let ports: Vec<(&str, &str, u32)> = ports
        .map(|p| (p.name.as_str(), p.direction.as_str(), p.width))
        .collect();
    assert_eq!(
        ports,
        [
            ("clk", "input", 1),
            ("d", "input", 8),
            ("q", "output", 8),
            ("vin", "inout", 1)
        ]
    );
    let instances = report.macro_instances.iter();
    let instances: Vec<(&str, &str)> = instances
        .map(|i| (i.instance_name.as_str(), i.module_name.as_str()))
        .collect();
    // Black boxes first. What is below other modules does not matter unless it is one.
    assert_eq!(
        instances,
        [
            ("u_core.u_ram", "sram_32x8"),
            ("u_ram", "sram_32x8"),
            ("u_core", "core")
        ]
    );
}

#[test]
fn generated_instances_have_the_names_of_their_blocks() {
    let code = "module top (input clk);
          localparam N = 2;
          for (genvar i = 0; i < N; i = i + 1) begin : g_bank
            if (i == 1) begin : g_last ram u_ram (.clk); end
            else ram u_ram (.clk);
          end
          genvar j;
          generate for (j = 3; j >= 2; j--) begin : g_down bank #(.HAS_RAM(j == 2)) u_bank (.clk); end endgenerate
          ram u_array [1:0] (.clk);
        endmodule
        module bank #(parameter HAS_RAM = 0) (input clk);
          generate if (HAS_RAM) begin : g_ram ram u_ram (.clk); end endgenerate
        endmodule";
    let found = instances(code, &[]);
    assert_eq!(
        names(&found),
        [
            ("g_bank[0].genblk1.u_ram", "ram"),
            ("g_bank[1].g_last.u_ram", "ram"),
            ("g_down[2].u_bank.g_ram.u_ram", "ram"),
            ("u_array[0]", "ram"),
            ("u_array[1]", "ram"),
            ("g_down[3].u_bank", "bank"),
            ("g_down[2].u_bank", "bank"),
        ]
    );
    // Because of the block without a name.
    assert!(!found.is_complete);
    assert!(found.find("g_down[2]/u_bank/g_ram/u_ram").is_some());
    assert!(!found.lacks("genblk1.g_bank[0].u_ram"));
    assert!(found.lacks("u_sram"));
    assert!(instances(&code.replace("else ram", "else if (0) ram"), &[]).is_complete);
}

#[test]
fn models_and_stubs_of_macros_are_black_boxes() {
    let code = "module top (input clk); core u_core (.clk); endmodule
        module core (input clk); ram u_ram (.clk); model u_model (.clk); endmodule
        (* blackbox *) module ram (input clk); endmodule
        module model (input clk); reg q; always @(posedge clk) q <= 1; endmodule";
    let found = instances(code, &[]);
    assert_eq!(names(&found), [("u_core.u_ram", "ram"), ("u_core", "core")]);
    assert!(found.is_complete && found.lacks("u_ram"));
    let found = instances(code, &["model"]);
    assert_eq!(names(&found)[1], ("u_core.u_model", "model"));
    // Whatever a macro stands for is not known.
    let code = "module top (input clk); `RAM(u_ram, clk) ram u_other (.clk); endmodule";
    let found = instances(code, &[]);
    assert_eq!(names(&found), [("u_other", "ram")]);
    assert!(!found.lacks("u_ram") && found.lacks("u_core"));
    assert!(outline(&[], "top", &[], &[]).is_none());
}

#[test]
fn sampled_inputs_are_no_clocks() {
    let clocks = |code: &str| {
        let ports = "input clk, input sck, input spi_clk, input [1:0] d, output reg q";
        scan(&format!("module top ({ports}); {code}")).detected_clocks
    };
    let register = "always @(posedge clk) q <= d[0];";
    // As in many SPI slaves: directly, through logic, and in a module below.
    for sampled in [
        "reg [1:0] s; always @(posedge clk) s <= {s[0], sck}; endmodule",
        "reg s, next; always @(*) begin next = sck; end always @(posedge clk) s <= next; endmodule",
        "reg s; wire x = ~sck; always_ff @(posedge clk) if (x) s <= 1; endmodule",
        "sync u_sync (.c(clk), .d(sck)); endmodule
         module sync (input c, d); reg q; always @(posedge c) q <= d; endmodule",
        "sync u_sync (clk, sck); endmodule
         module sync (input c, d); reg q; always @(posedge c) q <= d; endmodule",
    ] {
        assert_eq!(clocks(&format!("{register}{sampled}")), ["clk", "spi_clk"]);
    }
    // Other uses, or none at all, do not rule it out.
    for clock in [
        "reg s; always @(posedge sck) s <= d[1]; endmodule",
        "reg s, t; always @(posedge clk) t <= sck; wire c = sck & d[0]; always @(negedge c) s <= d[1]; endmodule",
        "reg s; always @(posedge clk) s <= sck; ram u_ram (.clk1(sck)); endmodule",
        "reg s; always @(posedge clk) s <= sck; `FF(s, d, sck) endmodule",
        "reg s, t; always @(posedge clk) s <= sck; always @* if (sck) t = d[1]; endmodule",
        "reg s; always @(posedge clk) s <= sck; buffer u_buffer (.a(sck), .y(c)); reg t; always @(posedge c) t <= 1; endmodule
         module buffer (input a, output y); assign y = a; endmodule",
        "endmodule",
    ] {
        let found = clocks(&format!("{register}{clock}"));
        assert_eq!(found, ["clk", "spi_clk", "sck"], "{clock}");
    }
}

#[test]
fn unfinished_code_has_instances_too() {
    let code = without_comments(
        "module top (input clk); for (genvar i = 0; i < 4; i++) begin : g if (i > 1) begin ram u (.clk); end end
         always @(posedge clk) begin if (a) b <= c; end bank #(.N(2)) u_bank [1:0] (.*); endmodule
         module bank #(N = 1) (input clk); bank u_bank (.*); ram u_ram (clk); endmodule",
    );
    for end in (0..code.len()).filter(|end| code.is_char_boundary(*end)) {
        scan(&code[..end]);
    }
}

#[test]
fn an_outline_has_what_a_compiler_is_asked_for() {
    let code = "interface bus_if; endinterface
        module top #(parameter N = 1, parameter type T = logic, localparam M = 2) (
          input clk, input sck, input [N-1:0] d, bus_if bus);
          reg s; always @(posedge clk) s <= sck;
          for (genvar i = 0; i < N; i++) begin : g ram u_ram (); end
        endmodule";
    let files = [("top.sv".into(), code.into())];
    let found = outline(&files, "top", &[], &[("N".into(), "4'd3".into())]).unwrap();
    assert_eq!(found.modules, ["top"]);
    let ports: Vec<&str> = found.ports.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(ports, ["clk", "sck", "d"]);
    assert_eq!(found.interfaces, ["bus"]);
    assert_eq!(found.parameters, ["N"]);
    assert_eq!(found.sampled, ["sck"]);
    assert_eq!(names(&found.instances).len(), 3);
}

#[test]
fn names_of_macros_are_no_ports() {
    let code = "`define BUS(name, w) logic [w-1:0] name
        module top (input clk, output `BUS(data, 8), input en); endmodule";
    let report = scan(code);
    let ports = report.top_ports.iter().map(|port| port.name.as_str());
    assert_eq!(ports.collect::<Vec<_>>(), ["clk", "en"]);
    assert_eq!(report.estimated_io_pins, Some(3));
}
