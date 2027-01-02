import type { OpenHighwayClient } from "./transport/client";
import { parentDir } from "./transport/workspace";
import { isInput, isSupply, nodeRank } from "./nodeNames";

/** Reads SPICE netlists and Xschem schematics as far as input suggestions need it. */
export type CircuitFile = { path: string; text: string };

const netlist = /\.(spice|spi|sp|cir|ckt|cdl|net)$/i;
const schematic = /\.sch$/i;
export const isCircuit = (path: string) => netlist.test(path) || schematic.test(path);
const stem = (path: string) => path.split(/[\\/]/).at(-1)!.replace(/\.[^.]*$/, "");

/** Statements with their continuation lines, as words. `W = 1u` is one word. */
function statements(text: string) {
  const found: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const code = line.split(/ \$ |;/, 1)[0].trim();
    if (!code || code.startsWith("*")) continue;
    if (!code.startsWith("+")) found.push(code);
    else if (found.length) found[found.length - 1] += " " + code.slice(1);
  }
  return found.map(code => code.replace(/\s*=\s*/g, "=").trim().split(/\s+/));
}

const untilParameters = (words: string[]) => {
  const end = words.findIndex(word => word.includes("=") || /^params:$/i.test(word));
  return end < 0 ? words : words.slice(0, end);
};

/** Subcircuits, and the devices in and outside of them. */
function parse(text: string) {
  const cells: { name: string; ports: string[]; devices: string[][] }[] = [];
  const devices: string[][] = [], includes: string[] = [];
  let depth = 0, control = false, scripted = false, analyzed = false;
  for (const words of statements(text)) {
    const card = words[0].toLowerCase();
    if (card === ".control") control = scripted = true;
    else if (card === ".endc") control = false;
    else if (control) continue;
    else if (card === ".subckt" && words[1]) {
      if (++depth === 1) cells.push({ name: words[1], ports: untilParameters(words.slice(2)), devices: [] });
    } else if (card === ".ends") depth = Math.max(0, depth - 1);
    else if (card === ".include" || card === ".inc") includes.push(words.slice(1).join(" ").replace(/^["']|["']$/g, ""));
    else if (/^\.(op|ac|dc|tran|noise|tf|sens|pz|disto|sp)$/.test(card)) analyzed = true;
    else if (/^[a-z]/.test(card)) {
      if (!depth) devices.push(words);
      else if (depth === 1) cells.at(-1)!.devices.push(words);
    }
  }
  return { cells, devices, includes, scripted, analyzed };
}

const pins: Record<string, number> = { r: 2, c: 2, l: 2, v: 2, i: 2, d: 2, b: 2, w: 2, f: 2, h: 2, j: 3, z: 3, q: 3, m: 4, s: 4, t: 4 };

/** The nodes of one device. */
function deviceNodes(words: string[]) {
  const kind = words[0][0].toLowerCase();
  const rest = untilParameters(words.slice(1));
  if (kind === "x") return rest.slice(0, -1);
  if (kind === "e" || kind === "g") return rest.slice(0, rest.length > 4 && !/^(poly|value|table|laplace)/i.test(rest[2]) ? 4 : 2);
  return rest.slice(0, pins[kind] ?? 0);
}

const instanceOf = (words: string[]) => /^x/i.test(words[0]) ? untilParameters(words.slice(1)).at(-1)?.toLowerCase() : undefined;

/** Keeps the first spelling. SPICE ignores the case of names. */
function unique(names: string[]) {
  const seen = new Map<string, string>();
  for (const name of names) if (!seen.has(name.toLowerCase())) seen.set(name.toLowerCase(), name);
  return [...seen.values()];
}
const isNode = (name: string) => !/^(0|gnd)$/i.test(name) && /^[^\s"'(){},$;]+$/.test(name);

/** Labels of the nets in a schematic, without those that Xschem numbers itself. */
function schematicNodes(text: string) {
  const labels = Array.from(text.matchAll(/\blab=(?:"([^"]*)"|([^\s{}"]+))/g), m => m[1] ?? m[2]);
  return labels.flatMap(label => label.split(",")).map(label => label.trim()).flatMap(label => {
    const bus = /^(.+)\[(\d+):(\d+)\]$/.exec(label);
    if (!bus) return label && !label.startsWith("#") ? [label] : [];
    const [high, low] = [+bus[2], +bus[3]].sort((a, b) => b - a);
    return high - low < 1024 ? Array.from({ length: high - low + 1 }, (_, i) => `${bus[1]}[${low + i}]`) : [];
  });
}

/**
 * Names for the analog top cell: the circuits that no other one uses first, as the backend looks for them.
 */
export function topCells(files: CircuitFile[]) {
  const netlists = files.filter(f => !schematic.test(f.path)).map(f => parse(f.text));
  const used = new Set(netlists.flatMap(n => [...n.devices, ...n.cells.flatMap(c => c.devices)]).map(instanceOf));
  const drawn = files.filter(f => schematic.test(f.path));
  for (const { text } of drawn)
    for (const [, symbol] of text.matchAll(/^\s*C \{([^}]+)\}/gm)) used.add(stem(symbol).toLowerCase());
  const names = unique([...drawn.map(f => stem(f.path)), ...netlists.flatMap(n => n.cells.map(c => c.name))]);
  const top = (name: string) => !used.has(name.toLowerCase());
  return { top: names.filter(top), inner: names.filter(name => !top(name)) };
}

/**
 * The circuits that the backend cannot choose between. Netlists that are a testbench themselves need no choice.
 * `analyses` tells that the project has analyses of its own.
 */
export function ambiguousTops(files: CircuitFile[], analyses: boolean) {
  const [drawn, netlists] = [true, false].map(is => files.filter(f => schematic.test(f.path) === is));
  const parsed = netlists.map(f => parse(f.text));
  const bench = parsed.some(p => p.scripted) || parsed.some(p => analyses ? p.devices.length > 0 : p.analyzed);
  const top = topCells(drawn.length ? drawn : bench ? [] : netlists).top;
  return top.length > 1 ? top : [];
}

// Keep these aliases in sync with amplifier_node in the SPICE backend.
const amplifierPorts = Object.entries({
  inp: /^(inp|vinp|in_p|vin_p|ip|vip|vp|plus|in\+)$/i,
  inn: /^(inn|vinn|in_n|vin_n|vn|minus|in-)$/i,
  out: /^(out|vout|vo|output)$/i,
  vdd: /^(vdd|avdd|vdda|vcc|avcc|vpwr)$/i,
  ground: /^(vss|avss|vssa|gnd|agnd|gnda|vgnd|vee|sub|0)$/i,
});

/** ADE generates an unprefixed testbench only for a bare amplifier with a known role for every port. */
function amplifierBench(parsed: ReturnType<typeof parse>[]) {
  if (parsed.some(p => p.devices.length || p.scripted || p.analyzed)) return;
  const cells = parsed.flatMap(p => p.cells);
  const used = new Set(cells.flatMap(c => c.devices.map(instanceOf)));
  const top = cells.filter(c => !used.has(c.name.toLowerCase()));
  if (top.length !== 1) return;
  const roles = top[0].ports.map(port => amplifierPorts.find(([, pattern]) => pattern.test(port))?.[0]);
  if (roles.includes(undefined) || ["inp", "inn", "out"].some(role => roles.filter(r => r === role).length !== 1)) return;
  const supply = roles.includes("vdd");
  return {
    sources: supply ? [["Vin", "inp", "0"], ["Vsupply", "vdd", "0"]] : [["Vin", "inp", "0"]],
    nodes: supply ? ["out", "inp", "inn", "vdd"] : ["out", "inp", "inn"],
  };
}

function analysisNetlists(files: CircuitFile[]) {
  const parsed = files.filter(f => !schematic.test(f.path)).map(f => parse(f.text));
  return { parsed, bench: parsed.length === files.length ? amplifierBench(parsed) : undefined };
}

function sourceDevices(files: CircuitFile[]) {
  const { parsed, bench } = analysisNetlists(files);
  return bench?.sources ?? parsed.flatMap(p => p.devices).filter(words => words.length >= 3 && /^[vi]/i.test(words[0]));
}

/** Independent sources that a DC or noise analysis can address at the top level. */
export function circuitSources(files: CircuitFile[]) {
  return unique(sourceDevices(files).map(words => words[0]));
}

/**
 * The source that a new DC sweep starts with: an input, or else a voltage source that is no supply. A source that
 * is only numbered is told by its node, as in `V1 vdd 0 1.8`. Current sources need another range than the default.
 */
export function sweepSource(files: CircuitFile[]) {
  const rank = ([name, node]: string[]) => isInput(name) ? 0 : isSupply(name) ? 3 : isInput(node) ? 1 : isSupply(node) ? 3 : 2;
  const sources = sourceDevices(files).filter(words => /^v/i.test(words[0]));
  return sources.sort((a, b) => rank(a) - rank(b))[0]?.[0] ?? "";
}

export type AnalogNode = { name: string; detail: string; bus?: boolean };

/** Noise measures one physical node. Bus aliases only exist for bridge mapping. */
export function noiseOutput(nodes: AnalogNode[], outputs: string[]) {
  if (outputs.length) return outputs[0];
  const candidates = nodes.filter(n => !n.bus && !isSupply(n.name) && !isInput(n.name));
  return candidates.sort((a, b) => nodeRank(a.name) - nodeRank(b.name))[0]?.name ?? "";
}

/**
 * Nodes for ADE or a co-simulation bridge. Only ADE generates a testbench. Otherwise, only nodes outside
 * of subcircuits exist under their own name, and those inside as `xdac.n0`.
 */
export function analogNodes(files: CircuitFile[], mode: "ade" | "cosim" = "ade") {
  if (!files.length) return { nodes: [] as AnalogNode[], pinsOnly: false };
  if (schematic.test(files[0].path)) {
    const names = unique(schematicNodes(files[0].text)).filter(isNode);
    return { nodes: withBuses(names, "Net label"), pinsOnly: false };
  }
  const { parsed, bench } = analysisNetlists(files);
  if (mode === "ade" && bench) return { nodes: withBuses(bench.nodes, "ADE testbench"), pinsOnly: false };
  const cells = new Map(parsed.flatMap(p => p.cells).map(cell => [cell.name.toLowerCase(), cell]));
  const devices = parsed.flatMap(p => p.devices);
  const nodes = withBuses(unique(devices.flatMap(deviceNodes)).filter(isNode), "Node");
  for (const device of devices) {
    const cell = cells.get(instanceOf(device) ?? "");
    if (!cell) continue;
    const ports = new Set(cell.ports.map(p => p.toLowerCase()));
    const inside = unique(cell.devices.flatMap(deviceNodes)).filter(name => isNode(name) && !ports.has(name.toLowerCase()));
    nodes.push(...inside.map(name => ({ name: device[0] + "." + name, detail: "Inside " + cell.name })));
  }
  if (nodes.length) return { nodes: nodes.slice(0, 500), pinsOnly: false };
  const ports = [...cells.values()].flatMap(cell => cell.ports.filter(isNode).map(name => ({ name, detail: "Pin of " + cell.name })));
  return { nodes: ports.slice(0, 500), pinsOnly: ports.length > 0 };
}

/** A bridge names a bus without its bits: `dac` stands for `dac_0`, `dac_1` or `dac[0]`, `dac[1]`. */
function withBuses(names: string[], detail: string): AnalogNode[] {
  const buses = new Map<string, string[]>();
  for (const name of names) {
    const base = /^(.+?)(?:_\d+|\[\d+\])$/.exec(name)?.[1];
    if (base) buses.set(base, [...(buses.get(base) ?? []), name]);
  }
  return [
    ...[...buses].filter(([base, bits]) => bits.length > 1 && !names.includes(base))
      .map(([name, bits]) => ({ name, bus: true, detail: `Bus · ${bits[0]} … ${bits.at(-1)}` })),
    ...names.map(name => ({ name, detail })),
  ];
}

function resolve(from: string, file: string) {
  const parts: string[] = [];
  for (const part of [...parentDir(from).split("/"), ...file.replaceAll("\\", "/").split("/")]) {
    if (part === "..") {
      if (!parts.pop()) return;
    } else if (part && part !== ".") parts.push(part);
  }
  return parts.join("/");
}

const maxFiles = 40;

/** Reads circuits and the workspace files that they include. Incomplete if any of them could not be read. */
export async function readCircuits(client: Pick<OpenHighwayClient, "readWorkspaceFile">, paths: string[]) {
  const files: CircuitFile[] = [];
  const waiting = paths.filter(isCircuit);
  const seen = new Set(waiting);
  let complete = true;
  while (waiting.length) {
    if (files.length >= maxFiles) return { files, complete: false };
    const path = waiting.shift()!;
    const text = await client.readWorkspaceFile(path).then(file => file.content, () => undefined);
    if (typeof text !== "string") { complete = false; continue; }
    files.push({ path, text });
    if (schematic.test(path)) continue;
    for (const include of parse(text).includes) {
      const next = /^([\\/$~]|[a-z]:)/i.test(include) ? undefined : resolve(path, include);
      if (!next) complete = false;
      else if (!seen.has(next)) { seen.add(next); waiting.push(next); }
    }
  }
  return { files, complete };
}

/** Every word of the devices outside of subcircuits. Any of them may be a node, as the backend sees it. */
const words = (files: CircuitFile[]) => new Set(files.flatMap(f => schematic.test(f.path) ? schematicNodes(f.text) :
  parse(f.text).devices.flatMap(device => device.slice(1).join(" ").split(/[\s(),={}'"]+/))).map(name => name.toLowerCase()));

/** The nodes that a bridge connects: `dac_0`, `dac_1`, or `dac[0]`, `dac[1]` if the circuit has those. */
export function bridgeNodes(files: CircuitFile[], node: string, width: number) {
  if (width <= 1) return [node];
  const names = words(files);
  const bits = Array.from({ length: Math.min(width, 1024) }, (_, i) => i);
  const brackets = bits.some(i => names.has(`${node.toLowerCase()}[${i}]`));
  return bits.map(i => brackets ? `${node}[${i}]` : `${node}_${i}`);
}

/** Nodes of a bridge that the circuit does not have. Empty as long as that is not certain. */
export function missingNodes({ files, complete }: { files: CircuitFile[]; complete: boolean }, node: string, width: number) {
  if (!complete || !node || node.includes(".") || files.some(f => schematic.test(f.path))) return [];
  const names = words(files);
  return names.size ? bridgeNodes(files, node, width).filter(name => !names.has(name.toLowerCase())) : [];
}
