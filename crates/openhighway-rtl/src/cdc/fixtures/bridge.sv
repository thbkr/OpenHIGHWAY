// Several ways to go from one clock to another, right and wrong ones.
module async_fifo #(parameter int WIDTH = 8, parameter int DEPTH = 4) (
  input  logic wclk, wrst_n, rclk, rrst_n,
  input  logic winc, rinc,
  input  logic [WIDTH-1:0] wdata,
  output logic [WIDTH-1:0] rdata,
  output logic wfull, rempty
);
  localparam int AW = $clog2(DEPTH);
  logic [WIDTH-1:0] mem [DEPTH];
  logic [AW:0] wbin, wptr, rbin, rptr, wq1, wq2, rq1, rq2;
  wire [AW:0] wbin_next = wbin + (AW+1)'(winc & ~wfull);
  wire [AW:0] wgray = (wbin_next >> 1) ^ wbin_next;
  wire [AW:0] rbin_next = rbin + (AW+1)'(rinc & ~rempty);
  wire [AW:0] rgray = (rbin_next >> 1) ^ rbin_next;

  always_ff @(posedge wclk) if (winc && !wfull) mem[wbin[AW-1:0]] <= wdata;
  always_ff @(posedge wclk or negedge wrst_n)
    if (!wrst_n) {wbin, wptr} <= '0;
    else {wbin, wptr} <= {wbin_next, wgray};
  always_ff @(posedge wclk or negedge wrst_n)
    if (!wrst_n) {wq2, wq1} <= '0;
    else {wq2, wq1} <= {wq1, rptr};
  always_ff @(posedge rclk or negedge rrst_n)
    if (!rrst_n) {rbin, rptr} <= '0;
    else {rbin, rptr} <= {rbin_next, rgray};
  always_ff @(posedge rclk or negedge rrst_n)
    if (!rrst_n) {rq2, rq1} <= '0;
    else {rq2, rq1} <= {rq1, wptr};
  assign rempty = rptr == rq2;
  assign wfull = wptr == {~wq2[AW:AW-1], wq2[AW-2:0]};
  always_ff @(posedge rclk) if (rinc && !rempty) rdata <= mem[rbin[AW-1:0]];
endmodule

module sync_bit #(parameter int STAGES = 2) (input logic clk, rst_n, d, output logic q);
  logic [STAGES-1:0] stage;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) stage <= '0;
    else stage <= {stage[STAGES-2:0], d};
  assign q = stage[STAGES-1];
endmodule

module bridge (
  input  logic clk_a, clk_b, rst_a_n, rst_b_n, soft_rst_n,
  input  logic [7:0] din,
  input  logic valid_in, ready_b,
  output logic [7:0] dout, held_out, bad_bus_out, count_out,
  output logic full, empty, bad_bit_out, early_out, combo_out, rdc_out, div_out, good_out
);
  // Right: a FIFO.
  async_fifo #(.WIDTH(8), .DEPTH(8)) u_fifo (
    .wclk(clk_a), .wrst_n(rst_a_n), .rclk(clk_b), .rrst_n(rst_b_n),
    .winc(valid_in), .rinc(ready_b), .wdata(din), .rdata(dout), .wfull(full), .rempty(empty));

  // Right: data that is held until a synchronized request has arrived.
  logic req_a, req_b, req_d;
  logic [7:0] held_a;
  always_ff @(posedge clk_a or negedge rst_a_n)
    if (!rst_a_n) begin req_a <= 0; held_a <= 0; end
    else if (valid_in) begin req_a <= ~req_a; held_a <= din; end
  sync_bit #(.STAGES(3)) u_req (.clk(clk_b), .rst_n(rst_b_n), .d(req_a), .q(req_b));
  always_ff @(posedge clk_b or negedge rst_b_n)
    if (!rst_b_n) begin req_d <= 0; held_out <= 0; end
    else begin
      req_d <= req_b;
      if (req_b ^ req_d) held_out <= held_a;
    end
  assign good_out = req_d;

  // Wrong: no synchronizer at all.
  logic bit_a;
  logic [7:0] bus_a, count_a, count_s1;
  always_ff @(posedge clk_a or negedge rst_a_n)
    if (!rst_a_n) begin bit_a <= 0; bus_a <= 0; count_a <= 0; end
    else begin bit_a <= valid_in & din[0]; bus_a <= din; count_a <= count_a + 1; end
  always_ff @(posedge clk_b or negedge rst_b_n)
    if (!rst_b_n) begin bad_bit_out <= 0; bad_bus_out <= 0; end
    else begin bad_bit_out <= bit_a; bad_bus_out <= bus_a; end

  // Wrong: a counter that is not Gray-coded.
  always_ff @(posedge clk_b) begin count_s1 <= count_a; count_out <= count_s1; end

  // Wrong: the first flip-flop is used.
  logic flag_a, early1, early2;
  always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) flag_a <= 0; else flag_a <= din[1];
  always_ff @(posedge clk_b or negedge rst_b_n)
    if (!rst_b_n) {early2, early1} <= '0; else {early2, early1} <= {early1, flag_a};
  always_ff @(posedge clk_b) early_out <= early1 & ~early2;

  // Doubtful: logic in front of a synchronizer.
  logic p_a, q_a;
  always_ff @(posedge clk_a or negedge rst_a_n)
    if (!rst_a_n) {p_a, q_a} <= '0; else {p_a, q_a} <= din[3:2];
  sync_bit u_combo (.clk(clk_b), .rst_n(rst_b_n), .d(p_a & q_a), .q(combo_out));

  // Doubtful: a register with another reset.
  logic soft_a;
  always_ff @(posedge clk_a or negedge soft_rst_n) if (!soft_rst_n) soft_a <= 0; else soft_a <= din[4];
  always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) rdc_out <= 0; else rdc_out <= soft_a;

  // Right: a divided clock is still the same clock.
  logic clk_div;
  always_ff @(posedge clk_a or negedge rst_a_n) if (!rst_a_n) clk_div <= 0; else clk_div <= ~clk_div;
  always_ff @(posedge clk_div or negedge rst_a_n) if (!rst_a_n) div_out <= 0; else div_out <= bit_a;
endmodule
