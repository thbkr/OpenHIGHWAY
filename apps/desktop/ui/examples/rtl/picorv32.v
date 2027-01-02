// PicoRV32 demo • example instruction fetch interface
module picorv32 #(
    parameter [31:0] RESET_ADDR = 32'h0000_0000
) (
    input  wire        clk,
    input  wire        resetn,
    input  wire        mem_ready,
    output reg         mem_valid,
    output reg  [31:0] mem_addr
);

    always @(posedge clk) begin
        if (!resetn) begin
            mem_addr  <= RESET_ADDR;
            mem_valid <= 1'b0;
        end else begin
            mem_valid <= 1'b1;
            if (mem_valid && mem_ready)
                mem_addr <= mem_addr + 32'd4;
        end
    end

endmodule
