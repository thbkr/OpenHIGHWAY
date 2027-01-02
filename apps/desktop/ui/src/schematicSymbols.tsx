import type { GateSymbolKind } from "./contracts/protocol";

export type Pin = { name: string; x: number; y: number };
export type Terminals = { inputs: Pin[]; outputs: Pin[]; height: number };

/** Every symbol is drawn around (0, 0). Its wires end at the left and right of this width. */
export const symbolWidth = 64;
const edge = symbolWidth / 2;
const clockPin = /^(?:CLK|CK|CP|GCLK|GATE|G|EN_?CK)(?:_?[BN])?$/i;
const selectPin = /^(?:S\d?|SEL\w*)$/i;
const boxes: GateSymbolKind[] = ["dff", "latch", "adder", "macro", "combo"];

const usual: Partial<Record<GateSymbolKind, string[]>> = {
  and: ["A", "B"], nand: ["A", "B"], or: ["A", "B"], nor: ["A", "B"], xor: ["A", "B"], xnor: ["A", "B"],
  mux: ["A0", "A1", "S"], aoi_oai: ["A1", "A2", "B1"], adder: ["A", "B", "CIN"], dff: ["D", "CLK"], latch: ["D", "GATE"],
};

export function isClockPin(pin: string) {
  return clockPin.test(pin);
}

/** A timing path names only the pins it goes through. The other inputs of the gate are drawn as well. */
export function pathInputs(kind: GateSymbolKind, pin?: string | null): string[] {
  if (kind === "port_in") return [];
  const names = usual[kind] ?? [];
  if (!pin) return names;
  if (names.includes(pin)) return names;
  if (!names.length) return [pin];
  const last = clockPin.test(pin) || selectPin.test(pin);
  return last || kind === "aoi_oai" ? [...names.slice(0, -1), pin] : [pin, ...names.slice(1)];
}

function spread(names: string[], reach: number): Pin[] {
  return names.map((name, i) => ({ name, x: -edge, y: names.length < 2 ? 0 : -reach + 2 * reach * i / (names.length - 1) }));
}

/** Where the wires of a gate end. */
export function terminals(kind: GateSymbolKind, inputs: string[], outputs: string[]): Terminals {
  const pins = Math.max(inputs.length, outputs.length);
  const height = boxes.includes(kind) ? Math.max(44, 12 * pins) : kind === "port_in" || kind === "port_out" ? 20 : 44;
  let left: Pin[];
  if (kind === "mux") {
    // The select input comes in from below.
    const select = inputs.filter(name => selectPin.test(name));
    left = [...spread(inputs.filter(name => !select.includes(name)), 9), ...select.map((name, i) => ({ name, x: -edge, y: 25 + 5 * i }))];
  } else if (kind === "dff" || kind === "latch") {
    left = spread([...inputs.filter(name => !clockPin.test(name)), ...inputs.filter(name => clockPin.test(name))], height / 2 - 11);
  } else left = spread(inputs, kind === "adder" || kind === "macro" || kind === "combo" ? height / 2 - 9 : inputs.length > 2 ? 14 : 9);
  const reach = kind === "dff" || kind === "latch" || kind === "adder" ? height / 2 - 11 : kind === "macro" ? height / 2 - 9 : 0;
  return { inputs: left, height,
    // A single output of a register leaves next to D.
    outputs: outputs.map((name, i) => ({ name, x: edge, y: outputs.length > 1 ? -reach + 2 * reach * i / (outputs.length - 1)
      : kind === "dff" || kind === "latch" ? -reach : 0 })) };
}

const or = "M-20,-18C-4,-18 11,-11 20,0C11,11 -4,18 -20,18C-12,7 -12,-7 -20,-18Z";
const and = "M-18,-18H0A18,18 0 0 1 0,18H-18Z";
const cloud = "M-15,15A9,9 0 0 1 -19,-1A10,10 0 0 1 -8,-13A12,12 0 0 1 12,-12A9,9 0 0 1 20,2A8,8 0 0 1 14,15Z";

// Outline, left and right end of the body, and whether the output is inverted.
const shapes: Partial<Record<GateSymbolKind, [path: string, left: number, right: number, inverted?: boolean]>> = {
  port_in: ["M-22,-9H12L22,0L12,9H-22Z", -22, 22],
  port_out: ["M-22,-9H12L22,0L12,9H-22L-13,0Z", -13, 22],
  buf: ["M-16,-17L18,0L-16,17Z", -16, 18],
  inv: ["M-16,-17L14,0L-16,17Z", -16, 14, true],
  and: [and, -18, 18], nand: [and, -18, 18, true],
  or: [or, -15, 20], nor: [or, -15, 20, true],
  xor: [or, -21, 20], xnor: [or, -21, 20, true],
  mux: ["M-15,-20L15,-11V11L-15,20Z", -15, 15],
  aoi_oai: ["M-9,-19C4,-19 14,-10 21,0C14,10 4,19 -9,19C-3,8 -3,-8 -9,-19Z", -5, 21, true],
  combo: [cloud, -19, 20],
};

/** One logic symbol of a netlist, as in IEEE Std 91 with distinctive shapes. */
export function GateSymbol({ kind, pins, active = [] }: {
  kind: GateSymbolKind;
  pins: Terminals;
  /** The pins on the critical path. */
  active?: (string | null | undefined)[];
}) {
  const shape = shapes[kind];
  const half = pins.height / 2;
  const [outline, left, right, inverted] = shape ?? [`M-20,${-half}H20V${half}H-20Z`, -20, 20];
  const end = inverted ? right + 7 : right;
  const clock = pins.inputs.find(pin => clockPin.test(pin.name)) ?? pins.inputs[1];
  const gate = kind === "aoi_oai" ? pins.inputs.slice(0, 2) : [];
  return <g className={"gate gate-" + kind} data-symbol={kind}>
    {pins.inputs.map((pin, i) => <path key={i} className={active.includes(pin.name) ? "pin active" : "pin"}
      d={pin.y > half ? `M${pin.x},${pin.y}H${4 * (pin.y - 25)}V14` : `M${pin.x},${pin.y}H${gate.includes(pin) ? -24 : left}`} />)}
    {pins.outputs.map((pin, i) => <path key={i} className={active.includes(pin.name) ? "pin active" : "pin"}
      d={`M${end},${pin.y}H${pin.x}`} />)}
    <path className="body" d={outline} />
    {(kind === "xor" || kind === "xnor") && <path className="line" d="M-26,-18C-18,-7 -18,7 -26,18" />}
    {gate.length > 1 && <path className="body" d={`M-24,${gate[0].y - 4}H-16A${half},${(gate[1].y - gate[0].y) / 2 + 4} 0 0 1 -16,${gate[1].y + 4}H-24Z`} />}
    {inverted && <circle className="body" cx={right + 3.5} r="3.5" />}
    {kind === "dff" && clock && <path className="line" d={`M-20,${clock.y - 6}L-10,${clock.y}L-20,${clock.y + 6}`} />}
    {(kind === "dff" || kind === "latch") && <>
      <text x={kind === "latch" ? -16 : -17} y={(pins.inputs[0]?.y ?? 1 - half / 2) + 3.5}>D</text>
      {kind === "latch" && <text x="-16" y={(clock?.y ?? half / 2) + 3.5}>G</text>}
      <text x="16" y={(pins.outputs[0]?.y ?? -half / 2) + 3.5} textAnchor="end">Q</text>
    </>}
    {kind === "mux" && <><text x="-12" y="-5.5">0</text><text x="-12" y="12.5">1</text></>}
    {kind === "adder" && <path className="line" d="M-8,0H8M0,-8V8" />}
    {kind === "macro" && <rect className="line" x="-15" y={5 - half} width="30" height={2 * half - 10} />}
  </g>;
}
