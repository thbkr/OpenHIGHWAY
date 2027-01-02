import type {
  DesignReport, GateSymbolKind, ModuleSchematicEdge, ModuleSchematicNode, ModuleSchematicRequest, ModuleSchematicResponse,
  SchematicStageNode, TimingPath, TimingPathSchematic,
} from "../contracts/protocol";

type Box = [number, number, number, number];
/** Finds the first source line that contains one of the texts. */
export type RtlLookup = (...texts: string[]) => { rtl_file: string; rtl_line: number } | undefined;

// Cell, symbol, input pin, output pin, cell delay, incoming net delay, fanout, load (pF), column and row of the mock placement.
type Gate = [string, GateSymbolKind, string, string, number, number, number, number, number, number];
type Recipe = { latency: number; names: string[]; nets: string[]; gates: Gate[] };

const long: Recipe = {
  latency: .38,
  names: ["u_decode/rd_q", "u_decode/_0417_", "u_decode/_0422_", "u_alu/fanout118", "u_alu/_0911_", "u_alu/_0912_", "u_alu/_0934_",
    "u_alu/_0951_", "u_alu/_0952_", "u_alu/_0967_", "u_alu/_0971_", "u_alu/_0980_", "u_alu/_0984_", "u_alu/sum_d"],
  nets: ["u_decode/rd_q", "u_decode/_0031_", "u_decode/_0036_", "u_alu/net118", "u_alu/carry[7]", "u_alu/carry[8]", "u_alu/_0204_",
    "u_alu/_0211_", "u_alu/_0212_", "u_alu/_0227_", "u_alu/_0231_", "u_alu/_0240_", "u_alu/_0244_"],
  gates: [
    ["dfxtp_2", "dff", "CLK", "Q", .62, 0, 3, .011, 5, 5],
    ["nand2_1", "nand", "B", "Y", .38, .03, 1, .006, 7, 5],
    ["a21oi_1", "aoi_oai", "A1", "Y", .47, .05, 2, .009, 7, 11],
    ["buf_2", "buf", "A", "X", 1.62, .11, 24, .164, 9, 10],
    ["fa_1", "adder", "CIN", "COUT", .71, .24, 1, .014, 12, 14],
    ["fa_1", "adder", "CIN", "COUT", .68, .04, 2, .015, 13, 14],
    ["xnor2_1", "xnor", "B", "Y", .42, .04, 1, .007, 13, 15],
    ["mux2_1", "mux", "S", "X", .53, .05, 3, .012, 14, 15],
    ["inv_1", "inv", "A", "Y", .16, .02, 1, .004, 15, 15],
    ["nor2_1", "nor", "A", "Y", .41, .03, 1, .006, 15, 16],
    ["o21ai_0", "aoi_oai", "A2", "Y", .37, .04, 1, .005, 14, 16],
    ["and2_0", "and", "A", "X", .33, .05, 1, .004, 14, 17],
    ["or2_1", "or", "B", "X", .31, .04, 1, .003, 13, 17],
    ["dfxtp_1", "dff", "D", "", 0, .02, 0, 0, 14, 16],
  ],
};
const short: Recipe = {
  latency: .02,
  names: ["u_fifo/ptr_q", "u_fifo/_0102_", "u_fifo/hold4", "u_fifo/valid_d"],
  nets: ["u_fifo/ptr_q", "u_fifo/_0044_", "u_fifo/net4"],
  gates: [
    ["dfxtp_1", "dff", "CLK", "Q", .03, 0, 2, .006, 17, 9],
    ["nand2_1", "nand", "A", "Y", .01, .002, 1, .003, 19, 7],
    ["dlygate4sd3_1", "buf", "A", "X", .018, .002, 1, .003, 21, 9],
    ["dfxtp_1", "dff", "D", "", 0, .002, 0, 0, 23, 11],
  ],
};
const medium: Recipe = {
  latency: .41,
  names: ["u_alu/sum_q", "u_alu/_1003_", "u_alu/_1010_", "u_regs/fanout41", "u_regs/_2213_", "u_regs/_2218_", "u_regs/_2240_",
    "u_regs/_2251_", "u_regs/_2260_", "u_regs/_2262_", "u_regs/data_d"],
  nets: ["u_alu/sum_q", "u_alu/_0301_", "u_alu/_0308_", "u_regs/net41", "u_regs/_0711_", "u_regs/_0716_", "u_regs/_0738_",
    "u_regs/_0749_", "u_regs/_0758_", "u_regs/_0760_"],
  gates: [
    ["dfxtp_1", "dff", "CLK", "Q", .7, 0, 4, .013, 14, 16],
    ["xor2_1", "xor", "A", "X", .55, .06, 1, .008, 16, 17],
    ["nand2_1", "nand", "B", "Y", .42, .05, 1, .006, 17, 17],
    ["buf_8", "buf", "A", "X", 1.18, .12, 32, .21, 18, 15],
    ["mux2_1", "mux", "S", "X", .94, .66, 1, .009, 20, 17],
    ["mux2_1", "mux", "A1", "X", .78, .05, 1, .009, 21, 17],
    ["nor2_1", "nor", "B", "Y", .48, .04, 1, .006, 22, 16],
    ["a21oi_1", "aoi_oai", "B1", "Y", .39, .03, 1, .005, 23, 17],
    ["inv_1", "inv", "A", "Y", .17, .02, 1, .004, 24, 16],
    ["and2_0", "and", "B", "X", .68, .03, 1, .003, 24, 17],
    ["dfxtp_1", "dff", "D", "", 0, .02, 0, 0, 25, 15],
  ],
};

const round = (n: number, digits = 3) => +n.toFixed(digits);
// The same 7 × 6 µm pitch as the cells of the mock layout frames.
const place = (column: number, row: number): Box => [column * 7, row * 6, column * 7 + 5, row * 6 + 4];
const middle = ([x, y, u, v]: Box) => [(x + u) / 2, (y + v) / 2];

function pathSchematic(path: TimingPath, rtl: RtlLookup, layout: string | undefined, report: string): TimingPathSchematic {
  const recipe = path.path_type === "hold" ? short : (path.logic_levels ?? 0) > 9 ? long : medium;
  const sum = recipe.gates.reduce((total, gate) => total + gate[4] + gate[5], 0);
  // The stages add up to the arrival time that the design report lists.
  const scale = ((path.arrival_ns ?? sum) - recipe.latency) / sum;
  const sources = [["rd,", "count"], ["mem_valid && mem_ready", "reset ?"], ["mem_addr + 32'd4", "count + 1'b1"]];
  let arrival = recipe.latency;
  const last = recipe.gates.length - 1;
  const nodes = recipe.gates.map(([cell, symbol, input_pin, output_pin, delay, net, fanout, cap_pf, column, row], index): SchematicStageNode => {
    arrival += (delay + net) * scale;
    const hint = index === 0 ? sources[0] : index === 2 ? sources[1] : index === last ? sources[2] : [];
    return {
      index, instance_name: index === last ? path.endpoint : index ? recipe.names[index] : path.startpoint,
      cell_type: "sky130_fd_sc_hd__" + cell, symbol, input_pin, output_pin: output_pin || null,
      transition: index === last ? null : index % 2 ? "fall" : "rise",
      cell_delay_ns: round(delay * scale), net_delay_ns: round(net * scale), arrival_ns: round(arrival),
      ...(index < last && { slew_ns: round(.06 + cap_pf * 4.2), cap_pf, fanout }),
      delay_share_pct: round(100 * (delay + net) / sum, 1), is_bottleneck: (delay + net) / sum >= .2,
      ...(layout && { layout_bounds_um: place(column, row) }), ...rtl(...hint),
    };
  });
  if (!nodes.some(node => node.is_bottleneck)) {
    const worst = nodes.reduce((a, b) => b.delay_share_pct > a.delay_share_pct ? b : a);
    worst.is_bottleneck = true;
  }
  return {
    path_id: path.path_type + "-" + path.rank, rank: path.rank, path_type: path.path_type,
    startpoint: path.startpoint, endpoint: path.endpoint, clock_group: "clk", corner: path.corner, slack_ns: path.slack_ns,
    arrival_ns: path.arrival_ns, required_ns: path.required_ns, data_path_delay_ns: round(arrival - recipe.latency),
    logic_levels: path.logic_levels ?? last - 1, report_file: report, report_line: 1, layout_document: layout, nodes,
    edges: recipe.nets.map((net_name, i) => {
      const [from, to] = [nodes[i], nodes[i + 1]];
      const [a, b] = [from, to].map(node => node.layout_bounds_um && middle(node.layout_bounds_um));
      return { from_index: i, to_index: i + 1, net_name, net_delay_ns: to.net_delay_ns, fanout: from.fanout, cap_pf: from.cap_pf,
        slew_ns: from.slew_ns, ...(a && b && { manhattan_um: round(Math.abs(a[0] - b[0]) + Math.abs(a[1] - b[1]), 2) }) };
    }),
  };
}

export function pathSchematics(report: DesignReport, rtl: RtlLookup, layout: string | undefined, file: string) {
  return report.critical_paths.map(path => pathSchematic(path, rtl, layout, file));
}

/** The OpenSTA report that the schematics come from, with the line of each path. */
export function timingReport(paths: TimingPathSchematic[]) {
  const lines: string[] = [];
  const column = (value: number | null | undefined, digits = 3) => (value == null ? "" : value.toFixed(digits)).padStart(9);
  for (const path of paths) {
    path.report_line = lines.length + 1;
    lines.push("Startpoint: " + path.startpoint, "Endpoint: " + path.endpoint, "Path Group: " + path.clock_group,
      "Path Type: " + (path.path_type === "hold" ? "min" : "max"), "Corner: " + path.corner, "",
      "   Fanout      Cap     Slew    Delay     Time   Description");
    for (const node of path.nodes) {
      const pin = node.output_pin ?? node.input_pin;
      lines.push(String(node.fanout ?? "").padStart(9) + column(node.cap_pf) + column(node.slew_ns) +
        column(node.cell_delay_ns + node.net_delay_ns) + column(node.arrival_ns) + " " + (node.transition === "fall" ? "v" : "^") + " " +
        node.instance_name + "/" + pin + " (" + node.cell_type + ")");
    }
    lines.push("", `${path.slack_ns.toFixed(3)}   slack (${path.slack_ns < 0 ? "VIOLATED" : "MET"})`, "");
  }
  return lines.join("\n");
}

/** A register slice per bit, with a carry chain between the bits. */
function slices(bits: number, rtl: RtlLookup) {
  const nodes: ModuleSchematicNode[] = [];
  const edges: ModuleSchematicEdge[] = [];
  const hint = rtl("mem_addr + 32'd4", "count + 1'b1");
  function add(instance_name: string, cell: string, symbol: GateSymbolKind, ports: string[], at?: [number, number], source?: ReturnType<RtlLookup>) {
    const port = symbol === "port_in" || symbol === "port_out";
    const id = (port ? "port:" : "") + instance_name;
    nodes.push({ id, instance_name, cell_type: port ? symbol === "port_in" ? "input" : "output" : "sky130_fd_sc_hd__" + cell, symbol, ports,
      ...(at && { layout_bounds_um: place(...at) }), ...source });
    return id;
  }
  const wire = (from: string, from_pin: string, to: string, to_pin: string, net_name: string) =>
    edges.push({ from_node: from, from_pin, to_node: to, to_pin, net_name });
  const clk = add("clk", "", "port_in", ["clk"]), enable = add("enable", "", "port_in", ["enable"]);
  const select = add("_0100_", "inv_1", "inv", ["A", "Y"], [3, 2]);
  wire(enable, "enable", select, "A", "enable");
  let carry: [string, string, string] | undefined;
  for (let bit = 0; bit < bits; bit++) {
    const number = (offset: number) => "_" + String(200 + 10 * bit + offset).padStart(4, "0") + "_";
    const row = 2 + bit;
    const input = add(`d[${bit}]`, "", "port_in", [`d[${bit}]`]);
    const gate = add(number(0), "nand2_1", "nand", ["A", "B", "Y"], [5, row]);
    const sum = add(number(1), "fa_1", "adder", ["A", "B", "CIN", "COUT", "SUM"], [7, row]);
    const mux = add(number(2), "mux2_1", "mux", ["A0", "A1", "S", "X"], [9, row]);
    const register = add(`value_q[${bit}]`, "dfxtp_1", "dff", ["CLK", "D", "Q"], [11, row], hint);
    const output = add(`q[${bit}]`, "", "port_out", [`q[${bit}]`]);
    wire(input, `d[${bit}]`, gate, "A", `d[${bit}]`);
    wire(select, "Y", gate, "B", "enable_n");
    wire(gate, "Y", sum, "A", number(5));
    if (carry) wire(carry[0], carry[1], sum, "CIN", carry[2]);
    wire(sum, "SUM", mux, "A1", number(6));
    wire(enable, "enable", mux, "S", "enable");
    wire(mux, "X", register, "D", number(7));
    wire(clk, "clk", register, "CLK", "clk");
    wire(register, "Q", sum, "B", `value_q[${bit}]`);
    wire(register, "Q", mux, "A0", `value_q[${bit}]`);
    wire(register, "Q", output, `q[${bit}]`, `value_q[${bit}]`);
    carry = [sum, "COUT", `carry[${bit}]`];
  }
  return { nodes, edges };
}

/** Three blocks around the bus interface of the sample core. */
function core(modules: string[], rtl: RtlLookup) {
  const { nodes, edges } = slices(3, rtl);
  modules.forEach((name, i) => {
    nodes.push({ id: name, instance_name: name, cell_type: name, symbol: "macro", ports: ["clk", "in", "out"],
      layout_bounds_um: [10 + 60 * i, 120, 60 + 60 * i, 180] });
    edges.push({ from_node: "port:clk", from_pin: "clk", to_node: name, to_pin: "clk", net_name: "clk" });
    edges.push(i ? { from_node: modules[i - 1], from_pin: "out", to_node: name, to_pin: "in", net_name: "bus_" + i }
      : { from_node: "value_q[0]", from_pin: "Q", to_node: name, to_pin: "in", net_name: "value_q[0]" });
  });
  return { nodes, edges };
}

export function moduleSchematic({ project_id, module_name, focus_instance, max_nodes }: ModuleSchematicRequest, options: {
  top: string; report: DesignReport; rtl: RtlLookup; netlist?: string; layout?: string;
}): ModuleSchematicResponse {
  const { top, report, rtl, netlist, layout } = options;
  const name = module_name || top;
  if (!netlist) return { project_id, module_name: name, total_cells: 0, truncated: false, nodes: [], edges: [],
    warnings: ["No synthesized netlist yet. Run Synthesis first."] };
  const entry = report.hierarchy_area.find(item => item.module_name === name);
  if (!entry && name !== top) throw new Error("not found: module " + name);
  const counter = top === "counter";
  const graph = name === top && !counter ? core(report.hierarchy_area.map(m => m.module_name), rtl)
    : slices(name === "u_regs" ? 9 : name === "u_decode" ? 3 : counter ? 8 : 5, rtl);
  const warnings: string[] = [];
  const isPort = (node: ModuleSchematicNode) => node.symbol === "port_in" || node.symbol === "port_out";
  const cells = graph.nodes.filter(node => !isPort(node)).length;
  const limit = Math.min(250, Math.max(10, max_nodes ?? 80));
  let keep = new Set(graph.nodes.slice(0, limit).map(node => node.id));
  const focus = focus_instance?.trim();
  if (focus) {
    const start = graph.nodes.find(node => node.instance_name === focus || node.id === focus);
    if (!start) warnings.push(`Instance ${focus} is not in ${name}. Showing the default view.`);
    else {
      keep = new Set([start.id]);
      // Two hops in both directions. Clock and enable would pull in every register.
      for (let hop = 0; hop < 2; hop++) for (const edge of graph.edges.filter(e => keep.has(e.from_node) !== keep.has(e.to_node))) {
        if (edge.from_node === "port:clk" && edge.to_node !== start.id) continue;
        if (keep.size < limit) keep.add(edge.from_node).add(edge.to_node);
      }
    }
  }
  const nodes = graph.nodes.filter(node => keep.has(node.id)).map(node => layout ? node : { ...node, layout_bounds_um: undefined });
  const total_cells = counter ? cells : name === top ? cells : entry?.instance_count ?? cells;
  return { project_id, module_name: name, netlist_path: netlist, layout_document: layout, total_cells,
    truncated: nodes.filter(node => !isPort(node)).length < total_cells, nodes,
    edges: graph.edges.filter(edge => keep.has(edge.from_node) && keep.has(edge.to_node)), ...(warnings.length && { warnings }) };
}
