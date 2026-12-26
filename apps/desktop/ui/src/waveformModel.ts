import type { WaveformInfo, WaveformSignalInfo as Signal } from "./contracts/protocol";
import type { Camera } from "./waveformCanvas";
import { nodeRank } from "./nodeNames";

const digital = (s: Signal) => s.domain === "digital" || /^(?:v\()?dig\d*_/i.test(s.name);
const voltage = (s: Signal) => s.kind === "voltage" || /^v\(/i.test(s.name);
const current = (s: Signal) => s.kind === "current" || /^i\(/i.test(s.name);

export function constant(signal: Signal) {
  if (digital(signal)) return false;
  return signal.kind === "other" || /_pkg(?:\.|$)/i.test(signal.scope);
}

export const signalLabel = ({ scope, name }: Signal) => scope ? scope + "." + name : name;

/** Signals of every module whose full name contains all words of the query. */
export function findSignals(signals: Signal[], query: string, hide: boolean) {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return signals.filter(signal => {
    if (hide && constant(signal)) return false;
    const label = signalLabel(signal).toLowerCase();
    return words.every(word => label.includes(word));
  });
}

const outputName = /(?:^|_)(?:o|out|output|dout|q|count|cnt|counter|sum|result|done)(?:_|\d|$)/;

const shown = 6;
/** Room for the clock, a few small buses that are always shown whole, and the results. */
const most = 16;

/** The signals of a co-simulation: ports and the buses to the analog side first, then voltages, then currents. */
function mixedSignals(signals: Signal[]) {
  const port = (s: Signal) => s.name.toLowerCase().replace(/^v\((.*)\)$/, "$1").replace(/^dig\d*_/, "").replace(/\s*\[\d+:\d+\]$/, "");
  const bit = (name: string) => /^(.+?)(?:_(\d+)|\[(\d+)\])$/.exec(name);
  const logic = signals.filter(digital);
  const nodes = signals.filter(s => !digital(s) && !current(s));
  const nodeNames = new Set(nodes.map(port));
  // Without a digital counterpart, the nodes of the converter are the bus.
  const ports = logic.some(s => /^dac/.test(port(s))) ? logic : [...logic, ...nodes.filter(s => /^dac(?:$|_|\[)/.test(port(s)))];
  const groups = new Map<string, { bits: Signal[]; whole?: Signal }>();
  const names = new Set(ports.map(port));
  for (const signal of ports) {
    const name = port(signal), match = bit(name);
    // A lone "stage_2" is a name and not a bit.
    const isBus = match && (names.has(match[1]) || [0, 1].some(i => i !== +(match[2] ?? match[3]) &&
      (names.has(`${match[1]}_${i}`) || names.has(`${match[1]}[${i}]`))));
    const key = isBus ? match[1] : name;
    const group = groups.get(key) ?? { bits: [] };
    if (isBus) group.bits.push(signal);
    else group.whole ??= signal;
    groups.set(key, group);
  }
  const bridge = (name: string) => /^dac/.test(name) || nodeNames.has(name + "_0") || nodeNames.has(name + "[0]");
  const rank = (name: string, small: boolean) => /^(clk|clock)$/.test(name) ? 0 : small && bridge(name) ? 1 :
    name === "result" ? 2 : name === "done" ? 3 : 4;
  const index = (s: Signal) => +(bit(port(s))?.slice(2).find(Boolean) ?? 0);
  const buses = [...groups].map(([name, { bits, whole }]) => {
    const small = bits.length > 0 && bits.length <= 8;
    const traces = whole && !(small && bridge(name)) ? [whole] : bits.sort((a, b) => index(a) - index(b));
    return { traces, rank: rank(name, traces.length <= 8) };
  }).sort((a, b) => a.rank - b.rank);

  const used = new Set(ports);
  // The analog end of a bridge repeats its port.
  const twin = (s: Signal) => names.has(port(s)) || names.has(bit(port(s))?.[1] ?? "");
  const order = (s: Signal) => (voltage(s) ? 0 : 20) + (twin(s) ? 10 : 0) + nodeRank(s.name);
  const voltages = nodes.filter(s => !used.has(s)).sort((a, b) => order(a) - order(b));
  // Reserve one trace for an analog voltage even when the bridge is a wide bus.
  const reserved = voltages.slice(0, 1);
  const chosen: Signal[] = [];
  for (const { traces, rank } of buses) {
    const room = (rank < 4 ? most : shown) - chosen.length - reserved.length;
    // Part of a small bus says nothing about its value.
    if (traces.length <= Math.max(room, 0)) chosen.push(...traces);
    else if (traces.length > 8 && room > 0) chosen.push(...traces.slice(0, room));
  }
  chosen.push(...reserved);
  const rest = [...voltages.slice(1), ...signals.filter(s => current(s) && !digital(s))];
  return [...chosen, ...rest.slice(0, Math.max(0, shown - chosen.length))];
}

/** The output of a DC sweep. The swept input is a straight line, and supplies are flat. */
export function sweptSignals(signals: Signal[], outputs: string[]) {
  const ranked = signals.filter(s => voltage(s) && !digital(s)).map(signal => ({ signal, rank: nodeRank(signal.name, outputs) }));
  const best = Math.min(...ranked.map(s => s.rank));
  return best <= 4 ? ranked.filter(s => s.rank === best).slice(0, shown).map(s => s.signal) : [];
}

export const isDcSweep = (signals: Signal[]) => signals.some(s => /^dc\d*$/i.test(s.scope));
export const isTransient = (signals: Signal[]) => signals.some(s => /^tran\d*$/i.test(s.scope)) && !signals.some(digital);

export function transientSignals(signals: Signal[], outputs: string[]) {
  return signals.filter(s => voltage(s) && !digital(s))
    .map(signal => ({ signal, rank: nodeRank(signal.name, outputs, "tran") }))
    .sort((a, b) => a.rank - b.rank).slice(0, shown).map(s => s.signal);
}

/** `outputs` names the output nodes of the project. */
export function initialSignals(signals: Signal[], top: string, outputs: string[] = []) {
  const eligible = signals.filter(signal => !constant(signal));
  const scopes = [...new Set(eligible.map(s => s.scope))];
  const dut = scopes.find(scope => /(?:^|\.)(?:u_?)?dut(?:_|$)/i.test(scope.split(".").at(-1)!))
    ?? scopes.find(scope => scope.split(".").at(-1) === top);
  // "count[7:0]" in the testbench and "count" in the design are the same net.
  const leaf = (signal: Signal) => signal.name.replace(/\s*\[\d+:\d+\]$/, "").toLowerCase();
  const primary = dut ?? scopes.find(s => /(^|\.)tb[_\w]*$/i.test(s)) ?? scopes[0] ?? "";
  // Co-simulation raw files often list every internal branch current before the ports.
  const mixed = eligible.some(s => digital(s) || s.scope === "cosim" || /^(?:v\()?(?:dac_|(?:result|done|clk)\b)/i.test(s.name));
  if (isDcSweep(eligible)) {
    const traces = sweptSignals(eligible, outputs);
    if (traces.length) return { primary, ids: traces.map(s => s.id) };
  } else if (isTransient(eligible)) {
    const traces = transientSignals(eligible, outputs);
    if (traces.length) return { primary, ids: traces.map(s => s.id) };
  } else if (mixed && eligible.some(s => current(s) || voltage(s)))
    return { primary, ids: mixedSignals(eligible).map(s => s.id) };
  const outside = new Set(eligible.filter(s => primary.startsWith(s.scope + ".")).map(leaf));
  // Waveforms do not record port directions. A register that is also visible outside drives an output.
  const output = (signal: Signal) => signal.domain !== "analog" && signal.scope === primary &&
    (outputName.test(leaf(signal)) || (signal.kind === "reg" && outside.has(leaf(signal))));
  const rank = (signal: Signal) => {
    const preferred = signal.scope === primary ? 0 : primary.startsWith(signal.scope + ".") ? 1 : 2;
    const clock = /(?:^|_)(?:[phs]?clk|clock)(?:_|$)/i.test(signal.name);
    const reset = /(?:^|_)(?:rst|reset)n?(?:_|$)/i.test(signal.name);
    return clock ? preferred : reset ? 3 + preferred : output(signal) ? 6 : 7 + preferred;
  };
  const seen = new Set<string>();
  const ranked = eligible.sort((a, b) => rank(a) - rank(b))
    .filter(signal => !seen.has(leaf(signal)) && !!seen.add(leaf(signal)));
  // Reserve room for data when reset trees expose many copies of the same control.
  const resets = ranked.filter(s => rank(s) >= 3 && rank(s) < 6);
  const deferred = new Set(resets.slice(2));
  const ordered = [...ranked.filter(s => !deferred.has(s)), ...deferred];
  return { primary, ids: ordered.slice(0, shown).map(s => s.id) };
}

export type Scope = { path: string; children: Map<string, Scope>; signals: Signal[] };
export function hierarchy(signals: Signal[], hide: boolean) {
  const scopes = new Map<string, Scope>();
  const root = new Map<string, Scope>();
  for (const signal of signals) {
    if (hide && constant(signal)) continue;
    let children = root;
    let path = "";
    for (const part of signal.scope.split(".")) {
      path = path ? path + "." + part : part;
      if (!children.has(part)) {
        const scope = { path, children: new Map(), signals: [] };
        children.set(part, scope);
        scopes.set(path, scope);
      }
      children = children.get(part)!.children;
    }
    scopes.get(path)!.signals.push(signal);
  }
  return { root, scopes };
}

export function bounds(info: WaveformInfo): [number, number] {
  const [a, b] = info.x_bounds;
  return info.x_is_log ? [Math.log(a), Math.log(b)] : [a, b];
}

export function clampRange(info: WaveformInfo, start: number, span: number): Camera["range"] {
  const [min, max] = bounds(info);
  const size = Math.min(max - min, Math.max((max - min) * 1e-8, span));
  const left = Math.max(min, Math.min(start, max - size));
  return [left, left + size];
}

export function cameraFor(info: WaveformInfo, previous?: Camera): Camera {
  const [a, b] = bounds(info);
  const at = (ratio: number) => info.x_is_log ? Math.exp(a + (b - a) * ratio) : a + (b - a) * ratio;
  if (!previous) return { range: [a, b], cursors: [at(.25), at(.75)], secondary: false };
  const clip = (x: number) => Math.max(info.x_bounds[0], Math.min(x, info.x_bounds[1]));
  return { range: clampRange(info, previous.range[0], previous.range[1] - previous.range[0]),
    cursors: [clip(previous.cursors[0]), clip(previous.cursors[1])], secondary: previous.secondary };
}

export function jumpToEdge(info: WaveformInfo, camera: Camera, x: number) {
  const [a, b] = camera.range;
  const projected = info.x_is_log ? Math.log(x) : x;
  camera.cursors[camera.secondary ? 1 : 0] = x;
  if (projected < a || projected > b) camera.range = clampRange(info, projected - (b - a) / 2, b - a);
}

export function zoom(info: WaveformInfo, camera: Camera, command: "in" | "out" | "ab" | "fit") {
  if (command === "fit") return bounds(info);
  if (command === "ab") {
    const [a, b] = camera.cursors.map(v => info.x_is_log ? Math.log(v) : v);
    return clampRange(info, Math.min(a, b), Math.abs(a - b));
  }
  const [left, right] = camera.range;
  const span = (right - left) * (command === "in" ? .5 : 2);
  return clampRange(info, (left + right - span) / 2, span);
}
