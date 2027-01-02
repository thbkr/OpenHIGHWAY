import type { AnalogAnalysisSpec, AnalogOpReport, AnalogOpReportRequest, DeviceOpEntry, ProjectManifest, SchematicProbeTarget } from "../contracts/protocol";
import { corners } from "../demo";
import { analogTop } from "../signoffModel";

export function opReport({ project_id, corner = "tt_25c" }: AnalogOpReportRequest): AnalogOpReport {
  const c = corners.find(c => c.corner_name === (corner ?? "tt_25c"));
  if (!c) throw new Error("No device dump for this corner.");
  function mos(instance: string, p: boolean, current: number, vds: number, gm_us: number): DeviceOpEntry {
    const sign = p ? -1 : 1, id_ua = sign * current;
    const vdsat = .16, vth = p ? .49 : .44;
    const headroom_v = vds - vdsat;
    return { instance, device_type: p ? "pmos" : "nmos", model: p ? "pfet_01v8" : "nfet_01v8",
      region: headroom_v < 0 ? "linear" : "saturation", id_ua, vgs_v: sign * (vth + .18), vds_v: sign * vds,
      vth_v: sign * vth, vdsat_v: sign * vdsat, vov_v: .18, headroom_v, gm_us, gm_id: gm_us / current,
      gds_us: current / 10, ro_kohm: 10000 / current, cgg_ff: current * .34 };
  }
  return { project_id, corner: c.corner_name, available_corners: corners.map(a => a.corner_name).sort(),
    supply_v: c.voltage_v, temperature_c: c.temperature_c, total_power_mw: c.power_mw,
    devices: [mos("M1", false, 25, c.voltage_v * .32, 360), mos("M2", false, 25, c.voltage_v * .33, 359),
      mos("M3", true, 25, c.voltage_v * .35, 295), mos("M4", true, 25, c.voltage_v * .105, 298),
      mos("M5", false, 50, c.voltage_v * .06, 152), mos("M6", true, 420, c.voltage_v / 2, 4120),
      { instance: "Q1", model: "npn_05v5", device_type: "npn", region: "forward_active", id_ua: 4, gm_us: 154 }],
    warnings: ["M5 is linear. M4 has less than 50 mV of headroom."] };
}

function command(a: AnalogAnalysisSpec) {
  switch (a.kind) {
    case "op": return a.include_device_table !== false ? "op\nprint all > devices_op.txt" : "op";
    case "ac": return `ac ${a.sweep_type} ${a.points} ${a.start_hz} ${a.stop_hz}`;
    case "tran": return `tran ${a.step_ns}n ${a.stop_ns}n ${a.start_ns ?? 0}n` + (a.max_step_ns ? ` ${a.max_step_ns}n` : "");
    case "dc": return `dc ${a.source} ${a.start} ${a.stop} ${a.step}` +
      (a.second_source ? ` ${a.second_source} ${a.second_start} ${a.second_stop} ${a.second_step}` : "");
    case "noise": return `noise v(${a.output_node}${a.reference_node ? "," + a.reference_node : ""}) ${a.input_source} ${a.sweep_type} ${a.points} ${a.start_hz} ${a.stop_hz}`;
  }
}

export function mockDeck(project: ProjectManifest, vdd: unknown) {
  const setup = project.analog_setup;
  const lines = ["* Mock SPICE deck", ".title " + analogTop(project), ".param VDD=" + vdd];
  if (setup?.sim_view === "post_layout_pex") lines.push('.include "' + setup.pex_netlist_path + '"');
  if (setup?.analyses?.length) {
    lines.push(".control");
    for (const a of setup.analyses) lines.push(command(a), `write ${a.kind}.raw ${a.kind === "ac" && a.output_node ? "v(" + a.output_node + ")" : "all"}`);
    lines.push(".endc");
  }
  for (const m of setup?.measurements ?? []) lines.push(`.meas ${m.analysis} ${m.name} ${m.expression}`);
  return [...lines, ".end"].join("\n");
}

export const probes: SchematicProbeTarget[] = [
  { kind: "device", name: "X1", spice_name: "M1", bbox: [264, 95, 144, 162] },
  { kind: "net", name: "out", bbox: [452, 158, 154, 36] },
  { kind: "net", name: "in", bbox: [36, 188, 158, 34] },
];

export const schematic = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360">
<rect width="640" height="360" fill="#10151e"/>
<g fill="none" stroke-width="2.5" stroke-linejoin="round">
<path stroke="#62dabe" d="M75 205H264M264 145H206V64H286M354 64H460V176H408M460 176H560M320 117V79M320 235V275M206 145V300H126"/>
<path stroke="#c2acff" fill="#201d37" d="M264 95V257L408 176Z"/>
<path stroke="#c2acff" d="M286 64l6 -10 10 20 10 -20 10 20 10 -20 10 20 12 -10M274 145h16M274 205h16m-8 -8v16"/>
<g fill="#62dabe" stroke="#62dabe"><circle cx="460" cy="176" r="4"/><circle cx="206" cy="145" r="4"/></g>
</g><g fill="#e9ebf5" font-family="monospace" font-size="15">
<text x="40" y="210">IN</text><text x="568" y="181">OUT</text><text x="283" y="39">RF 10k</text>
<text x="333" y="95">VDD</text><text x="333" y="269">VSS</text><text x="68" y="306">VREF</text><text x="305" y="181">X1</text></g></svg>`;
