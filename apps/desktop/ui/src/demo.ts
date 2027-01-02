import type { AnalogCornerMetrics, ProjectManifest, RunRecord } from "./contracts/protocol";

const exampleRoot = "apps/desktop/ui/examples/";
const created = "2026-01-01T00:00:00Z";
const defaultTarget: ProjectManifest["target"] =
  typeof navigator !== "undefined" && /Win/i.test(navigator.platform || navigator.userAgent)
    ? { kind: "docker", image: "", mounts: [] }
    : { kind: "local" };

function project(top: string, name: string, files: string[], backend: string): ProjectManifest {
  const analog = backend === "spice";
  return {
    id: "demo-" + top,
    name,
    domain: analog ? "analog" : "digital",
    pdk: backend === "orfs" ? "sky130hd" : "sky130A",
    backend_id: backend,
    top_module: top,
    source_files: files.map((file) => exampleRoot + file),
    target: defaultTarget,
    config: analog ? { load_pdk_models: false } : {},
    macros: [],
    created_at: created,
    updated_at: created,
  };
}

export const projects = [
  { ...project("picorv32", "PicoRV32", ["rtl/picorv32.v", "rtl/registers.sv"], "orfs"),
    sim_files: ["sim/tb_picorv32.sv", "sim/tb_reset.sv", "sim/assertions_a.sv"] },
  project("counter", "Counter", ["rtl/counter.v"], "librelane"),
  project("opamp_top", "Two-stage OpAmp", ["spice/opamp_top.spice"], "spice"),
];

// The server and CLI resolve these paths from the repository root.
const files = import.meta.glob<string>("../examples/**/*.{v,sv,spice}", {
  eager: true,
  query: "?raw",
  import: "default",
});
export const examples = Object.fromEntries(
  Object.entries(files).map(([path, content]) => [path.replace("../examples/", exampleRoot), content]),
);

// Sample measurements for the offline mock transport.
export const corners: AnalogCornerMetrics[] = [
  {
    corner_name: "tt_25c",
    process: "TT",
    voltage_v: 1.8,
    temperature_c: 25,
    dc_gain_db: 68.4,
    ugbw_hz: 24e6,
    phase_margin_deg: 68,
    gain_margin_db: 15, integrated_noise_uvrms: 22, non_sat_mosfets: 1,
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
    gain_margin_db: 9, integrated_noise_uvrms: 30, non_sat_mosfets: 1,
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
    gain_margin_db: 12, integrated_noise_uvrms: 19, non_sat_mosfets: 1,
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
  // The last three runs differ only in their seeds, which gives the run diff a noise band.
  [8, 41900, 54.2, 0.27, 0.07, 0, 129.4, 12.6, 0],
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
    label: period + " ns" + (i > 6 ? " · seed " + (i - 6) : ""),
    project_id: projects[0].id,
    backend_id: "orfs",
    pdk: "sky130hd",
    started_at: new Date(Date.parse(created) + i * 86400000).toISOString(),
    succeeded: wns_ns >= 0 && !drc_violations,
    metrics: {
      digital: {
        synth_area_um2: 21000 + i * 10,
        instance_count: 1811,
        sequential_count: 608,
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
        total_wirelength_um: Math.round(44200 + 9 * (57 - utilization_pct) ** 2 - 1100 * wns_ns),
      },
      analog_corners: corners,
      extra: {},
    },
  }),
);
