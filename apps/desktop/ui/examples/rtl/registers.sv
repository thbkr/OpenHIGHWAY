module registers (
    input  logic clk, we,
    input  logic [4:0] rd, rs,
    input  logic [31:0] data,
    output logic [31:0] value
);
    logic [31:0] regs [1:31];
    always_ff @(posedge clk)
        if (we && rd != 0) regs[rd] <= data;
    assign value = (rs == 0) ? 32'b0 : regs[rs];
endmodule
