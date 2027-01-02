// 8-bit counter with enable and synchronous reset.
module counter (
    input  wire       clk,
    input  wire       rst_n,
    input  wire       en,
    output reg  [7:0] count,
    output wire       carry
);

  assign carry = en & (&count);

  always @(posedge clk) begin
    if (!rst_n) count <= 8'd0;
    else if (en) count <= count + 8'd1;
  end

endmodule
