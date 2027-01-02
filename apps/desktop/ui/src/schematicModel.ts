import type { SchematicStageNode, TimingPath, TimingPathSchematic } from "./contracts/protocol";
import { pathInputs, terminals, type Terminals } from "./schematicSymbols";

export type PathTarget = Pick<TimingPath, "path_type" | "startpoint" | "endpoint"> & { rank?: number };
/** What the netlist views show. Kept outside of them, so that it is still there after a look at the layout. */
export type SchematicView = {
  tab: "summary" | "path" | "module";
  path?: PathTarget;
  stage?: number;
  module?: string;
  focus?: string;
  node?: string;
};

/** The schematic of a row in the design report. The rank only decides between paths with the same ends. */
export function matchPath<T extends PathTarget>(paths: T[], target: PathTarget) {
  const matches = paths.filter(path => path.startpoint === target.startpoint && path.endpoint === target.endpoint &&
    path.path_type.toLowerCase() === target.path_type.toLowerCase());
  return matches.find(path => path.rank === target.rank) ?? matches[0];
}

/** Keeps both ends of a long name, because the last part of a hierarchy path says the most. */
export function shorten(name: string, length: number) {
  if (name.length <= length) return name;
  const tail = Math.ceil((length - 1) * .65);
  return name.slice(0, length - 1 - tail) + "…" + name.slice(-tail);
}

/** sky130_fd_sc_hd__nand2_1 → nand2_1 */
export function shortCell(type: string) {
  return type.replace(/^(?:sky130_\w+?__|sg13g2_|gf180mcu_\w+?__)/, "").replace(/_ASAP7_75t_\w+$/, "");
}

export function ns(value: number | null | undefined, signed = false) {
  if (value == null) return "—";
  // Hold paths and short wires are a few picoseconds.
  const text = value.toFixed(value && Math.abs(value) < .0995 ? 3 : 2);
  return (signed && value >= 0 ? "+" : "") + text + " ns";
}

export const stageWidth = 188;
const rowHeight = 184;
// The labels of a stage reach from here to there, around the middle of its symbol.
const above = 62, below = 86;

/** How many stages go into one row, so that the whole path is as large as possible in the pane. */
export function stagesPerRow(count: number, width: number, height: number) {
  let best = 1, size = 0;
  for (let columns = 1; columns <= count; columns++) {
    const scale = Math.min(width / (columns * stageWidth), height / (Math.ceil(count / columns) * rowHeight), 1.15);
    if (scale > size + 1e-6) [best, size] = [columns, scale];
  }
  return best;
}

export type StageLayout = { stage: SchematicStageNode; x: number; y: number; pins: Terminals };
/** The label of a wire stands at x and y. It has more room where a wire goes to the next row. */
export type WireLayout = { from: number; d: string; x: number; y: number; room: number; wraps?: boolean };

/** Signal flow from left to right. A long path continues on the next row. */
export function layoutPath({ nodes, edges }: Pick<TimingPathSchematic, "nodes" | "edges">, columns: number) {
  const stages = nodes.map((stage, i): StageLayout => ({
    stage, x: (i % columns) * stageWidth, y: Math.floor(i / columns) * rowHeight,
    pins: terminals(stage.symbol, pathInputs(stage.symbol, stage.input_pin), stage.output_pin ? [stage.output_pin] : []),
  }));
  const byIndex = new Map(stages.map(item => [item.stage.index, item]));
  const wires = edges.flatMap((edge, i): WireLayout[] => {
    const a = byIndex.get(edge.from_index), b = byIndex.get(edge.to_index);
    if (!a || !b) return [];
    const out = a.pins.outputs[0], input = b.pins.inputs.find(pin => pin.name === b.stage.input_pin) ?? b.pins.inputs[0];
    const x = a.x + (out?.x ?? 32), y = a.y + (out?.y ?? 0), u = b.x + (input?.x ?? -32), v = b.y + (input?.y ?? 0);
    if (b.y === a.y && u > x) {
      const turn = u - 12;
      return [{ from: i, d: v === y ? `M${x},${y}H${u}` : `M${x},${y}H${turn}V${v}H${u}`, x: (x + turn) / 2, y, room: turn - x }];
    }
    const gap = b.y - above - (rowHeight - above - below) / 2;
    return [{ from: i, d: `M${x},${y}H${x + 14}V${gap}H${u - 14}V${v}H${u}`, x: (x + u) / 2, y: gap, room: Math.max(stageWidth, x - u), wraps: true }];
  });
  const last = stages.at(-1);
  return { stages, wires, bounds: [-stageWidth / 2, -above, Math.min(columns, Math.max(1, nodes.length)) * stageWidth, (last?.y ?? 0) + above + below] as const };
}
