import type { AnalogCornerMetrics, AnalogPexResult, AnalogSimView, PackageAnalogMacroResponse, ProjectManifest, RunRecord } from "./contracts/protocol";

/** The analog circuit. The top module of a mixed-signal project is that of its RTL. */
export function analogTop(project: Pick<ProjectManifest, "analog_setup" | "top_module">) {
  return project.analog_setup?.top_cell?.trim() || project.top_module;
}

/** The cell that DRC, LVS and PEX look for in a layout, unless the user names another one. */
export function layoutCell(project: ProjectManifest, path: string) {
  const top = project.analog_setup?.top_cell?.trim();
  if (top) return top;
  // Without an analog top cell, the name of the layout is a better guess than the top of the RTL.
  return project.domain === "mixed_signal" && layoutStem(path) || layoutCellName(project.top_module, path);
}

const layoutStem = (path: string) => path.split(/[\\/]/).at(-1)?.replace(/\.(gds|gdsii|oas|oasis|mag)$/i, "");

export function layoutCellName(top: string, path: string) {
  const stem = layoutStem(path);
  return /_tb$/i.test(top) && stem ? stem : top;
}

export const simViews: Record<AnalogSimView, string> = { schematic: "Schematic", post_layout_pex: "Post-Layout PEX" };

/** What a SPICE run simulated. Older records only have it among their metrics, or not at all. */
export function runView(run: RunRecord): AnalogSimView | undefined {
  if (run.backend_id !== "spice") return;
  const view = run.sim_view ?? run.metrics.extra?.sim_view;
  return view === "post_layout_pex" || view === "schematic" ? view : undefined;
}

/** `[Schematic]` or `[Post-Layout PEX]`, to tell runs with the same label apart. */
export function viewTag(run: RunRecord) {
  const view = runView(run);
  return view ? "[" + simViews[view] + "]" : "";
}

export function extraSettings(value: unknown): Record<string, unknown> {
  const settings = typeof value === "string" ? JSON.parse(value) : value ?? {};
  if (!settings || typeof settings !== "object" || Array.isArray(settings)) throw new Error("Extra JSON must be an object.");
  return settings;
}

export function attachMacro(project: ProjectManifest, result: Pick<PackageAnalogMacroResponse, "macro_reference" | "blackbox_verilog_path">, includeStub: boolean): ProjectManifest {
  const ref = result.macro_reference;
  if (project.macros.some(m => m.name === ref.name)) throw new Error("This macro name is already in the library.");
  const stub = result.blackbox_verilog_path;
  const add = includeStub && stub && project.domain !== "analog" && !project.source_files.includes(stub);
  return { ...project, macros: [...project.macros, ref], source_files: add ? [...project.source_files, stub] : project.source_files };
}

export function removeMacro(project: ProjectManifest, macro: ProjectManifest["macros"][number]): ProjectManifest {
  const macros = project.macros.filter(m => m !== macro);
  const stub = macro.lef_path.replace(/\.lef$/i, ".bb.v");
  if (stub === macro.lef_path || macros.some(m => m.lef_path === macro.lef_path)) return { ...project, macros };
  return { ...project, macros, source_files: project.source_files.filter(path => path !== stub) };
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

/** Changes from one corner result to another. `custom` are the measurements of the project, compared in percent. */
export function cornerDelta(before: AnalogCornerMetrics, after: AnalogCornerMetrics, custom: string[] = []) {
  const change = (key: string, label: string, unit: string, percent: boolean, pre?: number | null, post?: number | null) => {
    const delta = pre == null || post == null || (percent && pre === 0) ? null :
      percent ? 100 * (post - pre) / Math.abs(pre) : post - pre;
    const degraded = delta != null && ((key === "ugbw_hz" && delta < -10) || (key === "phase_margin_deg" && delta < -5));
    return { key, label, unit, percent, custom: custom.includes(key), pre, post, delta, degraded };
  };
  return [
    ...metrics.map(([key, label, unit, percent]) => change(key, label, unit, percent, before[key], after[key])),
    ...custom.map(key => change(key, key, "", true, before.custom_specs?.[key], after.custom_specs?.[key])),
  ];
}

// Run history can include legacy, unmarked schematic runs and partial corner lists.
export function compareCorners(runs: RunRecord[]) {
  const history = runs.filter(r => r.backend_id === "spice" && r.metrics.analog_corners.length)
    .sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at));
  const post = history.find(r => runView(r) === "post_layout_pex");
  if (!post) return;
  const pre = history.find(r => r.project_id === post.project_id && r.pdk === post.pdk &&
    (runView(r) ?? "schematic") === "schematic");
  if (!pre) return;
  const pairs = pre.metrics.analog_corners.flatMap(before => {
    const after = post.metrics.analog_corners.find(c => c.corner_name === before.corner_name);
    return after ? [{ before, after }] : [];
  });
  const custom = [...new Set(pairs.flatMap(({ before, after }) =>
    [...Object.keys(before.custom_specs ?? {}), ...Object.keys(after.custom_specs ?? {})]))]
    .filter(key => !metrics.some(([name]) => name === key)).sort();
  const rows = pairs.map(({ before, after }) => ({ name: before.corner_name, values: cornerDelta(before, after, custom) }));
  // A digital or custom circuit has no gain or bandwidth. Leave out what no corner of either run has.
  const measured = new Set(rows.flatMap(row => row.values).filter(v => v.pre != null || v.post != null).map(v => v.key));
  return { pre, post, rows: rows.map(row => ({ ...row, values: row.values.filter(v => measured.has(v.key)) })) };
}
