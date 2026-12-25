module gtop #(parameter N = 2) (input clk, input [3:0] a);
  for (genvar i = 0; i < N; i++) begin : g
    if (i == 1) begin : g_last ram #(.W(3)) u_ram (.clk); end
    else begin ram u_ram (.clk); end
  end
  ram u_arr [1:0] (.clk);
  core u_core (.clk);
  model u_m [1:0] (.clk);
endmodule
module core(input clk); ram u_ram(.clk); endmodule
module model(input clk); reg q; always @(posedge clk) q <= 1; endmodule
