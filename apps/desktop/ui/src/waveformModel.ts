import type { WaveformInfo, WaveformSignalInfo as Signal } from "./contracts/protocol";
import type { Camera } from "./waveformCanvas";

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

export function initialSignals(signals: Signal[], top: string) {
  const eligible = signals.filter(signal => !constant(signal));
  const scopes = [...new Set(eligible.map(s => s.scope))];
  const dut = scopes.find(scope => /(?:^|\.)(?:u_?)?dut(?:_|$)/i.test(scope.split(".").at(-1)!))
    ?? scopes.find(scope => scope.split(".").at(-1) === top);
  // "count[7:0]" in the testbench and "count" in the design are the same net.
  const leaf = (signal: Signal) => signal.name.replace(/\s*\[\d+:\d+\]$/, "").toLowerCase();
  const primary = dut ?? scopes.find(s => /(^|\.)tb[_\w]*$/i.test(s)) ?? scopes[0] ?? "";
  // Co-simulation raw files often list every internal branch current before the ports.
  const mixed = eligible.some(s => digital(s) || s.scope === "cosim" || /^(?:v\()?(?:dac_|(?:result|done|clk)\b)/i.test(s.name));
  if (mixed && eligible.some(s => current(s) || voltage(s))) {
    const priority = (s: Signal) => {
      const name = leaf(s).replace(/^v\((.*)\)$/, "$1").replace(/^dig\d*_/, "");
      if (current(s)) return 5;
      if (/^(clk|clock|done|result)$/.test(name)) return 0;
      if (/^dac(?:$|_|\[)/.test(name)) return 1;
      return digital(s) ? 2 : voltage(s) ? 3 : 4;
    };
    const traces = eligible.sort((a, b) => priority(a) - priority(b)).slice(0, 6);
    // Reserve one trace for an analog voltage even when the bridge is a wide bus.
    const analog = eligible.find(s => voltage(s) && !digital(s));
    if (analog && !traces.includes(analog)) traces[traces.length - 1] = analog;
    return { primary, ids: traces.map(s => s.id) };
  }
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
  return { primary, ids: ordered.slice(0, 6).map(s => s.id) };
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
