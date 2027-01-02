// Binary counters that go to another clock bit by bit. Their names are wrong.
module counters (
  input  logic clk_a, clk_b, rst_n, en,
  output logic [7:0] seen
);
  logic [3:0] gray_ptr, grey_cnt, gray_ptr_sync, grey_cnt_sync;

  always_ff @(posedge clk_a or negedge rst_n)
    if (!rst_n) gray_ptr <= '0;
    else if (en) gray_ptr <= gray_ptr + 4'd1;

  always_ff @(posedge clk_a) grey_cnt <= grey_cnt + {3'b0, en};

  always_ff @(posedge clk_b) begin
    gray_ptr_sync <= gray_ptr;
    grey_cnt_sync <= grey_cnt;
    seen <= {grey_cnt_sync, gray_ptr_sync};
  end
endmodule
