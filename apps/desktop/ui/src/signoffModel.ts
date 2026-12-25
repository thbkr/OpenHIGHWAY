import type { AnalogCornerMetrics, AnalogPexResult, PackageAnalogMacroResponse, ProjectManifest, RunRecord } from "./contracts/protocol";

export function layoutCellName(top: string, path: string) {
  const stem = path.split(/[\\/]/).at(-1)?.replace(/\.(gds|mag)$/i, "");
  return /_tb$/i.test(top) && stem ? stem : top;
}

export function extraSettings(value: unknown): Record<string, unknown> {
  const settings = typeof value === "string" ? JSON.parse(value) : value ?? {};
  if (!settings || typeof settings !== "object" || Array.isArray(settings)) throw new Error("Extra JSON must be an object.");
  return settings;
}

export function attachMacro(project: ProjectManifest, result: PackageAnalogMacroResponse, includeStub: boolean): ProjectManifest {
  const ref = result.macro_reference;
  if (project.macros.some(m => m.name === ref.name)) throw new Error("This macro name is already in the library.");
  const stub = result.blackbox_verilog_path;
  const add = includeStub && project.domain !== "analog" && !project.source_files.includes(stub);
  return { ...project, macros: [...project.macros, ref], source_files: add ? [...project.source_files, stub] : project.source_files };
}

export function pinDifferences(result: AnalogPexResult) {
  const { schematic_ports: before = [], extracted_ports: after = [] } = result;
  const missing = (from: string[], to: string[]) => {
    const names = new Set(to.map(n => n.toLowerCase()));
    return from.filter(n => !names.has(n.toLowerCase()));
  };
  return { missing: missing(before, after), extra: missing(after, before) };
}

export const metrics = [
  ["dc_gain_db", "DC Gain", "dB", false],
  ["ugbw_hz", "UGBW", "Hz", true],
  ["phase_margin_deg", "Phase Margin", "°", false],
  ["gain_margin_db", "Gain Margin", "dB", false],
  ["power_mw", "Power", "mW", true],
  ["integrated_noise_uvrms", "Noise", "µVrms", true],
] as const;

export function cornerDelta(before: AnalogCornerMetrics, after: AnalogCornerMetrics) {
  return metrics.map(([key, label, unit, percent]) => {
    const pre = before[key], post = after[key];
    const delta = pre == null || post == null || (percent && pre === 0) ? null :
      percent ? 100 * (post - pre) / pre : post - pre;
    const degraded = delta != null && ((key === "ugbw_hz" && delta < -10) || (key === "phase_margin_deg" && delta < -5));
    return { key, label, unit, percent, pre, post, delta, degraded };
  });
}

// Run history can include legacy, unmarked schematic runs and partial corner lists.
export function compareCorners(runs: RunRecord[]) {
  const history = runs.filter(r => r.backend_id === "spice" && r.metrics.analog_corners.length)
    .sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at));
  const post = history.find(r => r.metrics.extra.sim_view === "post_layout_pex");
  if (!post) return;
  const pre = history.find(r => r.project_id === post.project_id && r.pdk === post.pdk &&
    (r.metrics.extra.sim_view ?? "schematic") === "schematic");
  if (!pre) return;
  const rows = pre.metrics.analog_corners.flatMap(before => {
    const after = post.metrics.analog_corners.find(c => c.corner_name === before.corner_name);
    return after ? [{ name: before.corner_name, values: cornerDelta(before, after) }] : [];
  });
  return { pre, post, rows };
}
