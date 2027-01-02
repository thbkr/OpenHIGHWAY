import type { ModuleSchematicEdge, ModuleSchematicNode } from "./contracts/protocol";
import { isClockPin, terminals, type Terminals } from "./schematicSymbols";

export type GateLayout = { node: ModuleSchematicNode; x: number; y: number; pins: Terminals };
export type NetLayout = { key: string; name: string; clock: boolean; driver: string; loads: string[]; d: string; joints: [number, number][] };
type Net = { key: string; name: string; clock: boolean; from: string; pin: string; sinks: { id: string; pin: string }[] };
// A gate, or the room that a passing net needs in a layer.
type Slot = { id: string; layer: number; y: number; height: number; gate?: { node: ModuleSchematicNode; pins: Terminals } };
type Point = { slot: Slot; dy: number };
type Channel = { net: Net; left: Point[]; right: Point[] };

const gateWidth = 124, labels = 36, gap = 16, track = 9, margin = 14;
const outputName = /^(?:Y|X|Z|ZN|Q|QN|Q_N|QB|SUM|CO|COUT|HI|LO|OUT\w*|GCLK)$/i;

/** All connections that start at one pin. Parallel edges are the same wire. */
export function netsOf(nodes: ModuleSchematicNode[], edges: ModuleSchematicEdge[]) {
  const known = new Map(nodes.map(node => [node.id, node]));
  const nets = new Map<string, Net>();
  for (const edge of edges) {
    if (!known.has(edge.from_node) || !known.has(edge.to_node)) continue;
    const key = JSON.stringify([edge.from_node, edge.from_pin]);
    let net = nets.get(key);
    if (!net) nets.set(key, net = { key, name: edge.net_name, clock: true, from: edge.from_node, pin: edge.from_pin, sinks: [] });
    if (!net.sinks.some(sink => sink.id === edge.to_node && sink.pin === edge.to_pin)) net.sinks.push({ id: edge.to_node, pin: edge.to_pin });
  }
  for (const net of nets.values()) net.clock = net.sinks.every(sink => isClockPin(sink.pin));
  return [...nets.values()];
}

function pinsOf(node: ModuleSchematicNode, nets: Net[]) {
  const outputs = new Set<string>(), inputs = new Set<string>();
  for (const net of nets) {
    if (net.from === node.id) outputs.add(net.pin);
    for (const sink of net.sinks) if (sink.id === node.id) inputs.add(sink.pin);
  }
  // No wire tells the direction of an open pin, so its name has to.
  for (const pin of node.ports ?? []) {
    if (outputs.has(pin) || inputs.has(pin)) continue;
    if (node.symbol === "port_in" || (node.symbol !== "port_out" && outputName.test(pin) && !(node.symbol === "mux" && /^S/i.test(pin)))) outputs.add(pin);
    else inputs.add(pin);
  }
  const ordered = (pins: Set<string>) => [...pins].sort((a, b) => (node.ports?.indexOf(a) ?? 0) - (node.ports?.indexOf(b) ?? 0));
  return terminals(node.symbol, ordered(inputs), ordered(outputs));
}

/** Columns from left to right. An edge that closes a loop, such as a register feeding itself, does not count. */
function layersOf(nodes: ModuleSchematicNode[], nets: Net[]) {
  const next = new Map(nodes.map(node => [node.id, new Set<string>()]));
  const fed = new Set<string>();
  for (const net of nets) for (const sink of net.sinks) if (sink.id !== net.from) {
    next.get(net.from)!.add(sink.id);
    fed.add(sink.id);
  }
  const rank = (node: ModuleSchematicNode) => node.symbol === "port_in" ? 0 : !fed.has(node.id) ? 1 : node.symbol === "dff" || node.symbol === "latch" ? 2 : 3;
  const roots = [...nodes].sort((a, b) => rank(a) - rank(b));
  const state = new Map<string, "open" | "done">();
  const order: string[] = [];
  const forward = new Map<string, string[]>();
  for (const root of roots) {
    if (state.has(root.id)) continue;
    const stack = [{ id: root.id, todo: [...next.get(root.id)!] }];
    state.set(root.id, "open");
    forward.set(root.id, []);
    while (stack.length) {
      const top = stack.at(-1)!;
      const id = top.todo.shift();
      if (id === undefined) {
        state.set(top.id, "done");
        order.unshift(top.id);
        stack.pop();
      } else if (state.get(id) !== "open") {
        forward.get(top.id)!.push(id);
        if (state.has(id)) continue;
        state.set(id, "open");
        forward.set(id, []);
        stack.push({ id, todo: [...next.get(id)!] });
      }
    }
  }
  const layer = new Map(nodes.map(node => [node.id, 0]));
  for (const id of order) for (const to of forward.get(id)!) layer.set(to, Math.max(layer.get(to)!, layer.get(id)! + 1));
  // Inputs stand right before the first gate that reads them.
  for (const id of order) {
    const loads = forward.get(id)!;
    if (!fed.has(id) && loads.length) layer.set(id, Math.min(...loads.map(to => layer.get(to)!)) - 1);
  }
  const first = Math.min(0, ...layer.values());
  for (const [id, value] of layer) layer.set(id, value - first);
  return { layer, order };
}

const mean = (values: number[]) => values.reduce((a, b) => a + b, 0) / values.length;

/** Moves the slots of a column to where they want to be, as far as their order and size allow. */
function settle(column: Slot[], wanted: (slot: Slot) => number) {
  // Least squares with a minimum distance: pool neighbours that would overlap.
  const offsets: number[] = [];
  column.forEach((slot, i) => offsets.push(i ? offsets[i - 1] + (column[i - 1].height + slot.height) / 2 : 0));
  const pools: { sum: number; weight: number; count: number }[] = [];
  column.forEach((slot, i) => {
    // A bend in a passing wire costs more than a gate that is a little off.
    const weight = slot.gate ? 1 : 4;
    pools.push({ sum: weight * (wanted(slot) - offsets[i]), weight, count: 1 });
    while (pools.length > 1 && pools.at(-2)!.sum / pools.at(-2)!.weight > pools.at(-1)!.sum / pools.at(-1)!.weight) {
      const last = pools.pop()!, pool = pools.at(-1)!;
      pool.sum += last.sum;
      pool.weight += last.weight;
      pool.count += last.count;
    }
  });
  let i = 0;
  for (const { sum, weight, count } of pools) for (let n = 0; n < count; n++, i++) column[i].y = sum / weight + offsets[i];
}

function crossings(channels: Channel[], position: Map<Slot, number>) {
  let count = 0;
  const lines = channels.flatMap(({ left, right }) => left.flatMap(a => right.map(b =>
    [position.get(a.slot)! + a.dy / 1000, position.get(b.slot)! + b.dy / 1000])));
  for (let i = 0; i < lines.length; i++) for (let j = i + 1; j < lines.length; j++)
    if ((lines[i][0] - lines[j][0]) * (lines[i][1] - lines[j][1]) < 0) count++;
  return count;
}

/** A layered drawing of the gates of a module, with right-angled wires. */
export function layoutModule(all: ModuleSchematicNode[], edges: ModuleSchematicEdge[], showClock: boolean) {
  const everyNet = netsOf(all, edges);
  const nets = showClock ? everyNet : everyNet.filter(net => !net.clock);
  // A clock port would stand alone without its wires.
  const nodes = showClock ? all : all.filter(node => node.symbol !== "port_in" ||
    !everyNet.some(net => net.from === node.id) || nets.some(net => net.from === node.id));
  const { layer, order } = layersOf(nodes, nets);
  const columns: Slot[][] = Array.from({ length: Math.max(0, ...layer.values()) + 1 }, () => []);
  const gates = new Map<string, Slot>();
  const byId = new Map(nodes.map(node => [node.id, node]));
  const add = (slot: Slot) => { columns[slot.layer].push(slot); return slot; };
  for (const id of order) {
    const node = byId.get(id)!, pins = pinsOf(node, everyNet);
    gates.set(id, add({ id, layer: layer.get(id)!, y: 0, height: pins.height + labels + gap, gate: { node, pins } }));
  }
  // Channel c lies between the columns c - 1 and c.
  const channels: Channel[][] = Array.from({ length: columns.length + 1 }, () => []);
  const at = (slot: Slot, side: "inputs" | "outputs", name: string): Point =>
    ({ slot, dy: (slot.gate!.pins[side].find(pin => pin.name === name)?.y ?? 0) - labels / 2 });
  for (const net of nets) {
    const from = gates.get(net.from)!;
    const parts = new Map<number, Channel>();
    const channel = (c: number) => {
      let part = parts.get(c);
      if (!part) {
        parts.set(c, part = { net, left: [], right: [] });
        channels[c].push(part);
      }
      return part;
    };
    const pass = (layer: number, back: boolean) => ({ slot: add({ id: net.key + (back ? "<" : ">") + layer, layer, y: 0, height: 14 }), dy: 0 });
    channel(from.layer + 1).left.push(at(from, "outputs", net.pin));
    const sinks = net.sinks.map(sink => at(gates.get(sink.id)!, "inputs", sink.pin));
    for (const sink of sinks) channel(sink.slot.layer).right.push(sink);
    for (let c = from.layer + 1; c < Math.max(...sinks.map(sink => sink.slot.layer)); c++) {
      const point = pass(c, false);
      channel(c).right.push(point);
      channel(c + 1).left.push(point);
    }
    // A wire back to an earlier column passes the columns in between from right to left.
    for (let c = from.layer; c >= Math.min(...sinks.map(sink => sink.slot.layer)); c--) {
      const point = pass(c, true);
      channel(c + 1).left.push(point);
      channel(c).right.push(point);
    }
  }

  const neighbours = new Map<Slot, { left: [Point, Point][]; right: [Point, Point][] }>();
  for (const column of columns) for (const slot of column) neighbours.set(slot, { left: [], right: [] });
  for (const { left, right } of channels.flat()) for (const a of left) for (const b of right) {
    neighbours.get(a.slot)!.right.push([a, b]);
    neighbours.get(b.slot)!.left.push([b, a]);
  }
  const position = new Map<Slot, number>();
  const number = () => columns.forEach(column => column.forEach((slot, i) => position.set(slot, i)));
  number();
  const score = () => channels.reduce((sum, channel) => sum + crossings(channel, position), 0);
  let best = columns.map(column => [...column]), least = score();
  for (let sweep = 0; sweep < 12 && least; sweep++) {
    const right = sweep % 2 === 0;
    for (const column of right ? columns : [...columns].reverse()) {
      const weight = new Map(column.map(slot => {
        const points = neighbours.get(slot)![right ? "left" : "right"];
        return [slot, points.length ? mean(points.map(([, other]) => position.get(other.slot)! + other.dy / 1000)) : position.get(slot)!];
      }));
      column.sort((a, b) => weight.get(a)! - weight.get(b)!);
      column.forEach((slot, i) => position.set(slot, i));
    }
    const count = score();
    if (count < least) [best, least] = [columns.map(column => [...column]), count];
  }
  best.forEach((column, i) => columns[i] = column);

  for (const column of columns) settle(column, () => 0);
  for (let sweep = 0; sweep < 17; sweep++) for (const column of sweep % 2 ? [...columns].reverse() : columns) {
    settle(column, slot => {
      const { left, right } = neighbours.get(slot)!;
      // A passing wire goes on straight. Between both ends it would climb a little in every column.
      const before = sweep % 2 ? right : left;
      const points = !slot.gate && before.length ? before : [...left, ...right];
      return points.length ? mean(points.map(([own, other]) => other.slot.y + other.dy - own.dy)) : slot.y;
    });
  }
  // A wire that is almost straight becomes straight.
  for (const column of columns) column.forEach((slot, i) => {
    const { left, right } = neighbours.get(slot)!;
    const shifts = [...left, ...right].map(([own, other]) => other.slot.y + other.dy - slot.y - own.dy).sort((a, b) => Math.abs(a) - Math.abs(b));
    for (const shift of shifts) {
      const clear = (other?: Slot) => !other || Math.abs(other.y - slot.y - shift) >= (other.height + slot.height) / 2 - 1;
      if (Math.abs(shift) > 10) break;
      if (!clear(column[i - 1]) || !clear(column[i + 1])) continue;
      slot.y += shift;
      break;
    }
  });
  const slots = columns.flat();
  const top = Math.min(0, ...slots.map(slot => slot.y - slot.height / 2));
  for (const slot of slots) slot.y = Math.round(4 * (slot.y - top)) / 4;

  const drawn = new Map(nets.map(net => [net, { d: "", joints: [] as [number, number][] }]));
  const y = (point: Point) => point.slot.y + point.dy;
  let x = 0;
  const centers: number[] = [];
  channels.forEach((channel, c) => {
    const spans = channel.map(({ net, left, right }) => {
      const ys = [...left, ...right].map(y);
      return { net, left: [...new Set(left.map(y))], right: [...new Set(right.map(y))], low: Math.min(...ys), high: Math.max(...ys), track: -1 };
    });
    // A wire that arrives at some height must turn before another one leaves at the same height.
    const visiting = new Set<typeof spans[number]>();
    const tracks: typeof spans[] = [];
    function place(span: typeof spans[number]) {
      if (span.track >= 0 || visiting.has(span)) return;
      visiting.add(span);
      let index = 0;
      for (const other of spans) if (other !== span && other.left.some(a => span.right.some(b => Math.abs(a - b) < 4))) {
        place(other);
        index = Math.max(index, other.track + 1);
      }
      while (tracks[index]?.some(other => other.low <= span.high + 4 && other.high >= span.low - 4)) index++;
      (tracks[index] ??= []).push(span);
      span.track = index;
    }
    const bent = spans.filter(span => span.low !== span.high);
    bent.sort((a, b) => a.low - b.low).forEach(place);
    const width = (c === 0 || c === columns.length) && !spans.length ? 0 : 2 * margin + Math.max(0, tracks.length - 1) * track;
    for (const span of spans) {
      const wire = drawn.get(span.net)!;
      if (span.low === span.high) {
        wire.d += `M${x},${span.low}H${x + width}`;
        continue;
      }
      const t = x + margin + span.track * track;
      wire.d += `M${t},${span.low}V${span.high}` + span.left.map(v => `M${x},${v}H${t}`).join("") + span.right.map(v => `M${t},${v}H${x + width}`).join("");
      for (const v of new Set([...span.left, ...span.right])) {
        const ways = +span.left.includes(v) + +span.right.includes(v) + +(v > span.low) + +(v < span.high);
        if (ways > 2) wire.joints.push([t, v]);
      }
    }
    x += width;
    if (c < columns.length) {
      centers.push(x + gateWidth / 2);
      x += gateWidth;
    }
  });
  for (const net of nets) {
    const wire = drawn.get(net)!;
    const from = gates.get(net.from)!;
    const stub = (point: Point, side: 1 | -1) => {
      const center = centers[point.slot.layer];
      wire.d += `M${center + side * 32},${y(point)}H${center + side * gateWidth / 2}`;
    };
    stub(at(from, "outputs", net.pin), 1);
    for (const sink of net.sinks) stub(at(gates.get(sink.id)!, "inputs", sink.pin), -1);
  }
  for (const channel of channels) for (const { net, left } of channel) for (const point of left) if (!point.slot.gate)
    drawn.get(net)!.d += `M${centers[point.slot.layer] - gateWidth / 2},${y(point)}H${centers[point.slot.layer] + gateWidth / 2}`;

  return {
    gates: [...gates.values()].map((slot): GateLayout => ({ ...slot.gate!, x: centers[slot.layer], y: slot.y - labels / 2 })),
    nets: nets.map((net): NetLayout => ({ key: net.key, name: net.name, clock: net.clock, driver: net.from,
      loads: net.sinks.map(sink => sink.id), ...drawn.get(net)! })),
    clocks: everyNet.filter(net => net.clock).length,
    width: x, height: Math.max(1, ...slots.map(slot => slot.y + slot.height / 2)),
  };
}
