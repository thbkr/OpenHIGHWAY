// Small designs whose size after the synthesis of ORFS is known. See the tests that read this file.

module sar_steps(input clk, input rst_n, input start, input comp, output reg [3:0] dac, output reg [3:0] result, output reg done);
  reg [2:0] step;
  always @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin dac <= 4'b0000; result <= 4'b0000; done <= 1'b0; step <= 3'd0; end
    else begin
      case (step)
        3'd0: if (start) begin dac <= 4'b1000; done <= 1'b0; step <= 3'd1; end
        3'd1: begin dac[3] <= comp; dac[2] <= 1'b1; step <= 3'd2; end
        3'd2: begin dac[2] <= comp; dac[1] <= 1'b1; step <= 3'd3; end
        3'd3: begin dac[1] <= comp; dac[0] <= 1'b1; step <= 3'd4; end
        3'd4: begin dac[0] <= comp; step <= 3'd5; end
        3'd5: begin result <= dac; done <= 1'b1; step <= 3'd0; end
        default: step <= 3'd0;
      endcase
    end
  end
endmodule

module sar_index(input wire clk, input wire rst_n, input wire start, input wire comp_out, output reg [3:0] dac, output reg [3:0] result, output reg done);
  reg [1:0] bit_idx; reg busy;
  always @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      dac <= 4'd0; result <= 4'd0; done <= 1'b0; busy <= 1'b0; bit_idx <= 2'd3;
    end else if (start && !busy) begin
      busy <= 1'b1; done <= 1'b0; dac <= 4'b1000; bit_idx <= 2'd3;
    end else if (busy) begin
      if (!comp_out) dac[bit_idx] <= 1'b0;
      if (bit_idx == 2'd0) begin
        busy <= 1'b0; done <= 1'b1; result <= {dac[3:1], comp_out};
      end else begin
        dac[bit_idx - 1'b1] <= 1'b1; bit_idx <= bit_idx - 1'b1;
      end
    end
  end
endmodule

module sar_mask #(parameter N = 8) (input clk, input rst, input go, input cmp, output [N-1:0] value, output reg [N-1:0] result, output valid, output sample);
  localparam S_WAIT = 2'd0, S_SAMPLE = 2'd1, S_CONV = 2'd2, S_DONE = 2'd3;
  reg [1:0] state; reg [N-1:0] mask;
  always @(posedge clk)
    if (rst) begin state <= S_WAIT; mask <= 0; result <= 0; end
    else case (state)
      S_WAIT: if (go) state <= S_SAMPLE;
      S_SAMPLE: begin state <= S_CONV; mask <= 1 << (N-1); result <= 0; end
      S_CONV: begin if (cmp) result <= result | mask; mask <= mask >> 1; if (mask[0]) state <= S_DONE; end
      S_DONE: if (!go) state <= S_WAIT;
    endcase
  assign sample = state == S_SAMPLE;
  assign value = result | mask;
  assign valid = state == S_DONE;
endmodule

module sar4 (input logic clk, rst_n, start, comp, output logic [3:0] dac, output logic done);
  logic [3:0] mask, value;
  logic busy;
  assign dac = value | mask;
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin mask <= '0; value <= '0; busy <= 1'b0; done <= 1'b0; end
    else if (start && !busy) begin mask <= 4'b1000; value <= '0; busy <= 1'b1; done <= 1'b0; end
    else if (busy) begin
      if (comp) value <= value | mask;
      mask <= mask >> 1;
      if (mask[0]) begin busy <= 1'b0; done <= 1'b1; end
    end
endmodule

module sar8(input clk, input rst_n, input start, input comp, output reg sample, output reg done,
            output reg [7:0] dac, output reg [7:0] result);
  localparam IDLE = 2'd0, SAMPLE = 2'd1, CONVERT = 2'd2, FINISH = 2'd3;
  reg [1:0] state;
  reg [2:0] index;
  always @(posedge clk or negedge rst_n) begin
    if (!rst_n) begin
      state <= IDLE; index <= 3'd7; dac <= 8'h00; result <= 8'h00; sample <= 1'b0; done <= 1'b0;
    end else begin
      case (state)
        IDLE: begin done <= 1'b0; if (start) begin sample <= 1'b1; state <= SAMPLE; end end
        SAMPLE: begin sample <= 1'b0; dac <= 8'h80; index <= 3'd7; state <= CONVERT; end
        CONVERT: begin
          if (!comp) dac[index] <= 1'b0;
          if (index == 0) state <= FINISH;
          else begin dac[index - 1] <= 1'b1; index <= index - 1'b1; end
        end
        FINISH: begin result <= dac; done <= 1'b1; state <= IDLE; end
        default: state <= IDLE;
      endcase
    end
  end
endmodule

module sar_two_process #(parameter int N = 8) (input logic clk, rst_n, start, comp, output logic [N-1:0] dac, result, output logic busy, done);
  typedef enum logic [1:0] {IDLE, SAMPLE, CONVERT, DONE} state_t;
  state_t state, next;
  logic [N-1:0] trial, next_dac;
  always_comb begin
    next = state;
    next_dac = dac;
    unique case (state)
      IDLE: if (start) next = SAMPLE;
      SAMPLE: begin next = CONVERT; next_dac = {1'b1, {(N-1){1'b0}}}; end
      CONVERT: begin
        next_dac = (comp ? dac : dac & ~trial) | (trial >> 1);
        if (trial[0]) next = DONE;
      end
      DONE: next = IDLE;
    endcase
  end
  always_ff @(posedge clk or negedge rst_n)
    if (!rst_n) begin state <= IDLE; dac <= '0; trial <= '0; result <= '0; end
    else begin
      state <= next; dac <= next_dac;
      if (state == SAMPLE) trial <= {1'b1, {(N-1){1'b0}}};
      else if (state == CONVERT) trial <= trial >> 1;
      if (state == DONE) result <= dac;
    end
  assign busy = state != IDLE;
  assign done = state == DONE;
endmodule

module detector(input clk, input rst, input d, output reg hit);
  reg [2:0] state;
  always @(posedge clk)
    if (rst) begin state <= 0; hit <= 0; end
    else begin
      hit <= 0;
      case (state)
        3'd0: state <= d ? 3'd1 : 3'd0;
        3'd1: state <= d ? 3'd1 : 3'd2;
        3'd2: state <= d ? 3'd3 : 3'd0;
        3'd3: begin state <= d ? 3'd4 : 3'd2; hit <= d; end
        3'd4: state <= d ? 3'd1 : 3'd2;
        default: state <= 0;
      endcase
    end
endmodule

module seqdet(input logic clk, rst_n, din, output logic found);
  typedef enum logic [2:0] {S0, S1, S10, S101, S1011} state_e;
  state_e state, next;
  always_ff @(posedge clk or negedge rst_n) if (!rst_n) state <= S0; else state <= next;
  always_comb begin
    next = S0;
    case (state)
      S0: next = din ? S1 : S0;
      S1: next = din ? S1 : S10;
      S10: next = din ? S101 : S0;
      S101: next = din ? S1011 : S10;
      S1011: next = din ? S1 : S10;
      default: next = S0;
    endcase
  end
  assign found = state == S1011;
endmodule

module traffic(input clk, input rst_n, input car, output reg [2:0] main_light, output reg [2:0] side_light);
  localparam MG = 2'd0, MY = 2'd1, SG = 2'd2, SY = 2'd3;
  reg [1:0] state, next; reg [3:0] timer; wire expired = timer == 4'd0;
  always @(*) begin
    next = state;
    case (state)
      MG: if (car && expired) next = MY;
      MY: if (expired) next = SG;
      SG: if (expired) next = SY;
      SY: if (expired) next = MG;
    endcase
  end
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin state <= MG; timer <= 4'd9; end
    else begin state <= next;
      if (next != state) timer <= (next == MG || next == SG) ? 4'd9 : 4'd2;
      else if (!expired) timer <= timer - 4'd1; end
  always @(*) begin
    main_light = 3'b100; side_light = 3'b100;
    case (state) MG: main_light = 3'b001; MY: main_light = 3'b010; SG: side_light = 3'b001; SY: side_light = 3'b010; endcase
  end
endmodule

module arbiter(input clk, input rst_n, input [3:0] req, output reg [3:0] grant);
  reg [1:0] last;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin grant <= 0; last <= 0; end
    else begin
      grant <= 0;
      if (req[last + 2'd1]) begin grant[last + 2'd1] <= 1; last <= last + 1; end
      else if (req[last + 2'd2]) begin grant[last + 2'd2] <= 1; last <= last + 2; end
      else if (req[last]) grant[last] <= 1;
    end
endmodule

module compare(input clk, input rst, input [7:0] a, b, output reg gt, eq, lt, output reg [7:0] max, output reg [7:0] min);
  always @(posedge clk)
    if (rst) begin gt <= 0; eq <= 0; lt <= 0; max <= 0; min <= 0; end
    else begin gt <= a > b; eq <= a == b; lt <= a < b; max <= a > b ? a : b; min <= a > b ? b : a; end
endmodule

module pwm(input clk, input rst_n, input [7:0] duty, output reg out);
  reg [7:0] count;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin count <= 0; out <= 0; end
    else begin count <= count + 1'b1; out <= count < duty; end
endmodule

module accumulator(input clk, input rst_n, input en, input [5:0] d, output reg [7:0] sum);
  always @(posedge clk or negedge rst_n) if (!rst_n) sum <= 0; else if (en) sum <= sum + d;
endmodule

module debounce(input clk, input rst_n, input noisy, output reg clean);
  reg [1:0] sync; reg [9:0] count;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin sync <= 0; count <= 0; clean <= 0; end
    else begin sync <= {sync[0], noisy};
      if (sync[1] == clean) count <= 0; else begin count <= count + 1; if (count == 10'd999) begin clean <= sync[1]; count <= 0; end end end
endmodule

module uart_tx #(parameter DIV = 16) (input clk, input rst, input start, input [7:0] data, output reg tx, output busy);
  reg [7:0] shift; reg [3:0] bits; reg [7:0] count; reg [1:0] state;
  assign busy = state != 0;
  always @(posedge clk)
    if (rst) begin state <= 0; tx <= 1; count <= 0; bits <= 0; shift <= 0; end
    else case (state)
      0: if (start) begin shift <= data; state <= 1; count <= 0; tx <= 0; end
      1: if (count == DIV - 1) begin count <= 0; state <= 2; bits <= 0; tx <= shift[0]; end else count <= count + 1;
      2: if (count == DIV - 1) begin count <= 0; shift <= shift >> 1;
           if (bits == 7) begin state <= 3; tx <= 1; end else begin bits <= bits + 1; tx <= shift[1]; end
         end else count <= count + 1;
      3: if (count == DIV - 1) begin state <= 0; count <= 0; end else count <= count + 1;
    endcase
endmodule

module stretch(input clk, input rst_n, input pulse, output out);
  reg [3:0] n;
  assign out = |n;
  always @(posedge clk or negedge rst_n) if (!rst_n) n <= 0; else if (pulse) n <= 4'd15; else if (n != 0) n <= n - 1'b1;
endmodule

module mux4(input clk, input [1:0] sel, input [3:0] a, b, c, d, output reg [3:0] y);
  always @(posedge clk) case (sel) 0: y <= a; 1: y <= b; 2: y <= c; 3: y <= d; endcase
endmodule

module clkdiv #(parameter DIV = 50) (input clk, input rst, output reg tick);
  reg [$clog2(DIV)-1:0] n;
  always @(posedge clk) if (rst) begin n <= 0; tick <= 0; end
    else if (n == DIV - 1) begin n <= 0; tick <= 1; end else begin n <= n + 1; tick <= 0; end
endmodule

module gray(input clk, input rst, input en, output [7:0] g);
  reg [7:0] b;
  always @(posedge clk) if (rst) b <= 0; else if (en) b <= b + 1;
  assign g = b ^ (b >> 1);
endmodule

// Counters in different styles, and others of about the size that has just enough room.

module sync_reset(input clk, rst, output reg [7:0] q);
  always @(posedge clk) if (rst) q <= 8'd0; else q <= q + 8'd1;
endmodule

module async_reset(input clk, rst_n, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 8'd0; else q <= q + 8'd1;
endmodule

module up_down(input clk, rst_n, en, up, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) begin if (up) q <= q + 1; else q <= q - 1; end
endmodule

module up_or_down(input clk, rst_n, up, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= up ? q + 8'd1 : q - 8'd1;
endmodule

module loadable(input clk, rst_n, en, load, input [7:0] d, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (load) q <= d; else if (en) q <= q + 1;
endmodule

module modulo(input clk, rst_n, en, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) begin if (q == 8'd199) q <= 0; else q <= q + 1; end
endmodule

module terminal_count(input clk, rst_n, en, output reg [7:0] q, output tc);
  assign tc = (q == 8'hFF);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 8'h00; else if (en) q <= q + 8'h01;
endmodule

module overflow_flag(input clk, rst_n, en, output reg [7:0] count, output wire overflow);
  assign overflow = en && (count == 8'hFF);
  always @(posedge clk or negedge rst_n) if (!rst_n) count <= 8'h00; else if (en) count <= count + 1'b1;
endmodule

module next_value(input clk, rst_n, en, output [7:0] q);
  reg [7:0] cnt, nxt;
  assign q = cnt;
  always @* begin nxt = cnt; if (en) nxt = cnt + 8'd1; end
  always @(posedge clk or negedge rst_n) if (!rst_n) cnt <= 0; else cnt <= nxt;
endmodule

module clearable(input clk, rst_n, clear, en, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (clear) q <= 0; else if (en) q <= q + 1;
endmodule

module carry_register #(parameter WIDTH = 8) (input clk, rst_n, en, output reg [WIDTH-1:0] count, output reg overflow);
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin count <= {WIDTH{1'b0}}; overflow <= 1'b0; end
    else if (en) {overflow, count} <= count + 1'b1;
endmodule

module carry_when_full #(parameter WIDTH = 8) (input clk, rst_n, en, output reg [WIDTH-1:0] count, output reg overflow);
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin count <= {WIDTH{1'b0}}; overflow <= 1'b0; end
    else begin overflow <= en & (&count); if (en) count <= count + 1'b1; end
endmodule

module counting_down(input clk, rst_n, en, output reg [7:0] q, output zero);
  assign zero = ~|q;
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 8'hff; else if (en) q <= q - 1;
endmodule

module all_of_it(input clk, rst_n, en, load, up, input [7:0] d, output reg [7:0] q, output tc);
  assign tc = up ? &q : ~|q;
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (load) q <= d; else if (en) q <= up ? q + 1 : q - 1;
endmodule

module up_to_limit(input clk, rst_n, en, input [7:0] max, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) begin if (q >= max) q <= 0; else q <= q + 1; end
endmodule

module bcd(input clk, rst_n, en, output reg [3:0] lo, hi);
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin lo <= 0; hi <= 0; end
    else if (en) begin
      if (lo == 4'd9) begin lo <= 0; hi <= (hi == 4'd9) ? 4'd0 : hi + 4'd1; end
      else lo <= lo + 4'd1;
    end
endmodule

module johnson(input clk, rst, output reg [7:0] q);
  always @(posedge clk) if (rst) q <= 8'b0; else q <= {~q[0], q[7:1]};
endmodule

module parallel_in(input clk, rst_n, load, input [7:0] d, output so);
  reg [7:0] s; assign so = s[0];
  always @(posedge clk or negedge rst_n) if (!rst_n) s <= 8'd0; else if (load) s <= d; else s <= {1'b0, s[7:1]};
endmodule

module timer(input clk, rst_n, start, input [5:0] period, output reg [5:0] t, output busy);
  assign busy = |t;
  always @(posedge clk or negedge rst_n) if (!rst_n) t <= 0; else if (start) t <= period; else if (busy) t <= t - 1'b1;
endmodule

module saturating(input clk, rst_n, en, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en && q != 8'hFF) q <= q + 1'b1;
endmodule

module lfsr8(input clk, rst_n, en, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 8'h1; else if (en) q <= {q[6:0], q[7] ^ q[5] ^ q[4] ^ q[3]};
endmodule

module edges(input clk, rst_n, input [3:0] a, output reg [3:0] rise);
  reg [3:0] s1, s2;
  always @(posedge clk or negedge rst_n) if (!rst_n) begin s1 <= 0; s2 <= 0; rise <= 0; end
    else begin s1 <= a; s2 <= s1; rise <= s1 & ~s2; end
endmodule

module calculator(input clk, input [1:0] op, input [3:0] a, b, output reg [3:0] y);
  always @(posedge clk) case (op) 2'd0: y <= a + b; 2'd1: y <= a - b; 2'd2: y <= a & b; default: y <= a ^ b; endcase
endmodule

module vending(input clk, rst, nickel, dime, output reg open);
  localparam S0=0, S5=1, S10=2, S15=3; reg [1:0] st;
  always @(posedge clk) if (rst) begin st <= S0; open <= 0; end else case (st)
    S0: begin open <= 0; if (nickel) st <= S5; else if (dime) st <= S10; end
    S5: if (nickel) st <= S10; else if (dime) st <= S15;
    S10: if (nickel | dime) st <= S15;
    S15: begin open <= 1; st <= S0; end
  endcase
endmodule

module data_register(input clk, rst_n, en, input [9:0] d, output reg [9:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) q <= d;
endmodule

module reloading(input clk, rst_n, input [7:0] n, output reg [7:0] c, output reg tick);
  always @(posedge clk or negedge rst_n) if (!rst_n) begin c <= 0; tick <= 0; end
    else if (c == 0) begin c <= n; tick <= 1; end else begin c <= c - 1; tick <= 0; end
endmodule

module serial_in(input clk, rst_n, en, si, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) q <= {q[6:0], si};
endmodule

module universal_shift(input clk, rst_n, input [1:0] m, input l, r, input [3:0] d, output reg [3:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else case (m) 2'b01: q <= {r, q[3:1]}; 2'b10: q <= {q[2:0], l}; 2'b11: q <= d; default: q <= q; endcase
endmodule

module seconds(input clk, rst_n, en, output reg [5:0] s, output wrap);
  assign wrap = en && (s == 6'd59);
  always @(posedge clk or negedge rst_n) if (!rst_n) s <= 0; else if (wrap) s <= 0; else if (en) s <= s + 1;
endmodule

module counter_match(input clk, rst_n, en, input [7:0] t, output reg [7:0] q, output hit);
  assign hit = (q == t);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else if (en) q <= q + 8'd1;
endmodule

module gray_register(input clk, rst_n, en, output reg [5:0] g);
  reg [5:0] b; wire [5:0] n = b + 6'd1;
  always @(posedge clk or negedge rst_n) if (!rst_n) begin b <= 0; g <= 0; end else if (en) begin b <= n; g <= n ^ (n >> 1); end
endmodule

module sar5(input clk, rst_n, start, comp, output reg [4:0] dac, output reg busy);
  reg [4:0] bitsel;
  always @(posedge clk or negedge rst_n) if (!rst_n) begin dac <= 0; bitsel <= 0; busy <= 0; end
    else if (!busy) begin if (start) begin dac <= 5'b10000; bitsel <= 5'b10000; busy <= 1; end end
    else begin dac <= (comp ? dac : dac & ~bitsel) | (bitsel >> 1); bitsel <= bitsel >> 1; if (bitsel[0]) busy <= 0; end
endmodule

module parity(input clk, rst_n, valid, input [7:0] d, output reg [7:0] q, output reg p);
  always @(posedge clk or negedge rst_n) if (!rst_n) begin q <= 0; p <= 0; end else if (valid) begin q <= d; p <= ^d; end
endmodule

module maximum(input clk, rst_n, input [4:0] d, output reg [4:0] m);
  always @(posedge clk or negedge rst_n) if (!rst_n) m <= 0; else if (d > m) m <= d;
endmodule

module steps(input clk, rst_n, input [2:0] step, output reg [7:0] q);
  always @(posedge clk or negedge rst_n) if (!rst_n) q <= 0; else q <= q + step;
endmodule

module handshake(input clk, rst_n, iv, ir, input [6:0] d, output reg ov, output or_, output reg [6:0] q);
  assign or_ = !ov || ir;
  always @(posedge clk or negedge rst_n) if (!rst_n) begin ov <= 0; q <= 0; end else if (or_) begin ov <= iv; q <= d; end
endmodule
