// A Gray code that goes to another clock bit by bit. Its name does not tell what it is.
module encoded (
  input  logic clk_a, clk_b, rst_n, en,
  output logic [3:0] seen
);
  logic [3:0] bin, wptr_encoded, wptr_sync;
  wire  [3:0] bin_next = bin + {3'b0, en};

  always_ff @(posedge clk_a or negedge rst_n)
    if (!rst_n) begin
      bin <= '0;
      wptr_encoded <= '0;
    end else begin
      bin <= bin_next;
      wptr_encoded <= bin_next ^ (bin_next >> 1);
    end

  always_ff @(posedge clk_b) begin
    wptr_sync <= wptr_encoded;
    seen <= wptr_sync;
  end
endmodule
