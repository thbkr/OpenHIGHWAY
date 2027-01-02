import type { ProjectManifest } from "./contracts/protocol";

/** Metrics that every corner has. The other names of a metric follow the usual one. */
const metrics = [
  ["dc_gain_db", "gain_db", "dc_gain"],
  ["ugbw_hz", "ugbw", "gbw_hz", "gbw", "ugf_hz", "ugf"],
  ["phase_margin_deg", "phase_margin", "pm"],
  ["gain_margin_db", "gain_margin", "gm_db"],
  ["power_mw", "power_w", "power"],
  ["integrated_noise_uvrms", "noise_uvrms"],
  ["non_sat_mosfets"],
];
export const builtInSpecs = metrics.map(([name]) => name);
const known = metrics.flat();
/** Names for another unit. The usual name would change the meaning of the limit. */
const otherUnits = ["power_w", "power"];
/** ngspice reports these itself, but nobody means them by a similar name. */
const totals = ["onoise_total", "inoise_total"];

function distance(a: string, b: string) {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 0; i < a.length; i++) {
    const next = [i + 1];
    for (let j = 0; j < b.length; j++)
      next.push(Math.min(row[j] + +(a[i] !== b[j]), row[j + 1] + 1, next[j] + 1));
    row = next;
  }
  return row[b.length];
}

/** The metric that was probably meant. Follows the backend, so that Preflight offers the same name. */
export function closestSpec(name: string, measured: string[] = []) {
  const names = [...known, ...measured];
  let best: string | undefined;
  let least = Math.floor(name.length / 3) + 1;
  for (const other of names) {
    const edits = distance(name, other);
    if (edits && edits < least) [best, least] = [other, edits];
  }
  // `gain` is one of the words of `dc_gain_db`.
  if (!best && name.length > 3) best = names.find(other => other.split("_").includes(name));
  if (!best || otherUnits.includes(best)) return best;
  return metrics.find(group => group.includes(best))?.[0] ?? best;
}

const limitName = (spec: string) => spec.split(/[<>=]/, 1)[0].trim();

export type SpecIssue = { name: string; meant?: string };

/** Limits on metrics that nothing measures. A limit without a comparison is still being typed. */
export function unknownSpecs(specs: unknown, measured: string[]): SpecIssue[] {
  if (typeof specs !== "string") return [];
  const names = specs.split(/[,;\n]/).filter(spec => /[<>=]/.test(spec)).map(spec => limitName(spec).toLowerCase());
  const valid = new Set([...known, ...totals, ...measured]);
  return [...new Set(names)].filter(name => name && !valid.has(name))
    .map(name => ({ name, meant: closestSpec(name, measured) }));
}

/** Corrects a name and leaves the rest as it was written. */
export function renameSpec(specs: string, name: string, meant: string) {
  return specs.split(/(?<=[,;\n])/).map(spec => {
    const metric = limitName(spec);
    return metric.toLowerCase() === name ? spec.replace(metric, () => meant) : spec;
  }).join("");
}

/** Names that a netlist or schematic may give a value, with .meas cards, or meas, print, let and echo commands. */
export function measuredNames(text: string) {
  return text.toLowerCase().split("\n").flatMap(line => {
    const words = line.match(/[\w.]+/g) ?? [];
    const start = words.findIndex(word => /^(\.?meas(ure)?|print|let|echo)$/.test(word));
    return start < 0 ? [] : words.slice(start + 1);
  });
}

export function configuredNames(project: ProjectManifest) {
  return (project.analog_setup?.measurements ?? []).map(m => m.name.trim().toLowerCase()).filter(Boolean);
}
