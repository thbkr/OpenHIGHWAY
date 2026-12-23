import type { AnalogCornerMetrics, ProjectManifest, RunRecord } from "./contracts/protocol";

const created = "2026-01-01T00:00:00Z";
function project(top: string, name: string, files: string[], analog = false): ProjectManifest {
  return {
    id: "demo-" + top,
    name,
    domain: analog ? "analog" : "digital",
    pdk: analog ? "sky130A" : "sky130hd",
    backend_id: analog ? "spice" : "orfs",
    top_module: top,
    source_files: files,
    target: { kind: "local" },
    config: {},
    macros: [],
    created_at: created,
    updated_at: created,
  };
}

export const projects = [
  project("picorv32", "PicoRV32", ["rtl/picorv32.v", "rtl/registers.sv"]),
  project("counter", "Counter", ["rtl/counter.v"]),
  project("opamp_top", "Two-stage OpAmp", ["spice/opamp_top.spice"], true),
];

export const examples: Record<string, string> = {
  "rtl/picorv32.v": `// PicoRV32 demo • example instruction fetch interface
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
`,
  "rtl/registers.sv": `module registers (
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
`,
  "rtl/counter.v": `module counter(input clk, input reset, output reg [7:0] count);
    always @(posedge clk)
        count <= reset ? 8'b0 : count + 1'b1;
endmodule
`,
  "constraints/constraint.sdc": `# Example timing constraints
create_clock -name core_clock -period 10.0 [get_ports clk]
set_input_delay 2.0 -clock core_clock [all_inputs]
set_output_delay 2.0 -clock core_clock [all_outputs]
`,
  "spice/opamp_top.spice": `* Example two-stage amplifier
.subckt opamp_top inp inn out
E1 mid 0 inp inn 100
R1 mid n1 10k
C1 n1 0 1p
E2 out 0 n1 0 10
.ends opamp_top
`,
};

// The client has no run-history API. Keep example measurements separate from live plans.
const corners: AnalogCornerMetrics[] = [
  {
    corner_name: "tt_25c",
    process: "TT",
    voltage_v: 1.8,
    temperature_c: 25,
    dc_gain_db: 68.4,
    ugbw_hz: 24e6,
    phase_margin_deg: 68,
    power_mw: 1.23,
    passed: true,
    custom_specs: {},
  },
  {
    corner_name: "ss_125c",
    process: "SS",
    voltage_v: 1.62,
    temperature_c: 125,
    dc_gain_db: 58.1,
    ugbw_hz: 17e6,
    phase_margin_deg: 51,
    power_mw: 1.06,
    passed: false,
    custom_specs: {},
  },
  {
    corner_name: "ff_m40c",
    process: "FF",
    voltage_v: 1.98,
    temperature_c: -40,
    dc_gain_db: 72.8,
    ugbw_hz: 31e6,
    phase_margin_deg: 62,
    power_mw: 1.58,
    passed: true,
    custom_specs: {},
  },
];

export const runs: RunRecord[] = [
  // period, area, utilization, setup, hold, TNS, Fmax, power, DRC
  [12, 44860, 46.2, -0.31, 0.05, -6.8, 81.2, 10.2, 4],
  [11, 43510, 48.1, -0.14, 0.12, -2.1, 89.8, 10.8, 1],
  [10, 44120, 47.3, -0.19, 0.04, -4.2, 98.1, 11.2, 2],
  [10, 42510, 50.4, 0.05, 0.16, 0, 100.5, 10.7, 0],
  [9.5, 43140, 51.1, 0.16, 0.09, 0, 107.1, 11.4, 0],
  [9, 42280, 52.6, -0.02, 0.03, -0.2, 110.9, 12.1, 1],
  [9, 41660, 55.3, 0.08, 0.12, 0, 112.1, 11.8, 0],
  [8.5, 41900, 54.2, 0.27, 0.07, 0, 121.5, 12.6, 0],
  [8, 40920, 57.8, 0.18, 0.14, 0, 127.9, 12.3, 0],
  [8, 40480, 58.4, 0.36, 0.11, 0, 130.9, 12.8, 0],
].map(
  (
    [
      period,
      die_area_um2,
      utilization_pct,
      wns_ns,
      hold_wns_ns,
      tns_ns,
      fmax_mhz,
      total_power_mw,
      drc_violations,
    ],
    i,
  ) => ({
    run_id: String(i + 1).padStart(3, "0"),
    label: period + " ns",
    project_id: projects[0].id,
    backend_id: "orfs",
    pdk: "sky130hd",
    started_at: new Date(Date.parse(created) + i * 86400000).toISOString(),
    succeeded: wns_ns >= 0 && !drc_violations,
    metrics: {
      digital: {
        die_area_um2,
        utilization_pct,
        wns_ns,
        hold_wns_ns,
        tns_ns,
        fmax_mhz,
        total_power_mw,
        drc_violations,
        lvs_errors: 0,
        antenna_violations: 0,
      },
      analog_corners: corners,
      extra: {},
    },
  }),
);
