// To write `slang_ast.json` again:
// slang --quiet --allow-toplevel-iface-ports --ast-json-detailed-types --ast-json slang_ast.json --top dma slang.sv
`define BUS(name, w) logic [(w)-1:0] name
package bus_pkg;
  parameter int unsigned AW = 32;
  typedef enum logic [1:0] {READ, WRITE, FLUSH} op_t;
  typedef struct packed {
    logic valid;
    logic [AW-1:0] addr;
    op_t op;
    logic [$clog2(64)-1:0] id;
  } req_t;
  typedef union packed {
    logic [7:0] all;
    struct packed { logic [3:0] high, low; } half;
  } word_t;
endpackage
interface bus_if; logic a; endinterface
module fifo #(parameter int W = 4) (input logic clk_i, input logic [W-1:0] d);
endmodule
module dma import bus_pkg::*; #(
  parameter int CHANNELS = 2,
  parameter int unsigned DEPTH = 8 * 8,
  parameter type word = word_t,
  localparam int LANES = CHANNELS * 2
) (
  input logic clk_i,
  input logic spi_clk,
  input req_t [CHANNELS-1:0] req_i,       // 2 * (1 + 32 + 2 + 6) = 82
  output `BUS(data_o, 8 * LANES),         // 32
  output logic [3:0] split_o [2],         // 8
  input wire [$clog2(DEPTH)-1:0] level_i, // 6
  input int unsigned count_i,             // 32
  input word word_i,                      // 8
  inout tri pad,
  output var logic [4:0] state_o,
  bus_if bus
);
  for (genvar i = 0; i < CHANNELS; i++) begin : g_channel
    fifo #(.W(8)) u_fifo (.clk_i, .d('0));
  end
endmodule
