module counter(input clk, input reset, output reg [7:0] count);
    always @(posedge clk)
        count <= reset ? 8'b0 : count + 1'b1;
endmodule
