import { corners } from "../demo";
import type {
  WaveformOverlayRequest, WaveformOverlayResponse,
  WaveformEdgeRequest, DigitalTransition, WaveformArtifact, WaveformInfo, WaveformQueryRequest,
  WaveformQueryResponse, WaveformSeries, WaveformSignalInfo,
} from "../contracts/protocol";

export function waveformFormat(path: string): WaveformArtifact["format"] | undefined {
  const ext = path.split(".").pop()?.toLowerCase();
  if (ext === "raw") return "spice_raw";
  if (ext === "vcd" || ext === "fst" || ext === "csv") return ext;
}

export function describe(document_id: string): WaveformInfo {
  const demo = document_id === "demo_waveform";
  const format = demo ? "vcd" : waveformFormat(document_id);
  if (!format) throw new Error("Unsupported waveform: " + document_id);
  const kind = document_id.match(/(?:^|\/)(tran|dc|noise)\.raw$/i)?.[1].toLowerCase();
  if (kind) {
    const noise = kind === "noise", dc = kind === "dc";
    const scope = kind + "1";
    return { document_id, format, x_axis_label: noise ? "Frequency" : dc ? "Voltage" : "Time",
      x_bounds: noise ? [1, 1e9] : dc ? [0, 1.8] : [0, 240], x_unit: noise ? "Hz" : dc ? "V" : "ns",
      x_is_log: noise, signals: (noise ? ["onoise_spectrum", "inoise_spectrum"] : ["v(out)", "v(in)"]).map(name =>
        ({ name, scope, id: scope + "." + name, bit_width: 1, domain: "analog", kind: "voltage", unit: noise ? "V/√Hz" : "V" })) };
  }
  const ac = format === "spice_raw";
  const analog = ac || format === "csv";
  const signals: WaveformSignalInfo[] = [];
  if (demo || !analog) {
    for (const id of ["tb.clk", "tb.rst_n", "tb.dut.count", "tb.dut.valid"]) {
      const name = id.split(".").pop()!;
      signals.push({ id, name, scope: id.slice(0, id.lastIndexOf(".")), bit_width: name === "count" ? 8 : 1,
        domain: "digital", kind: "reg" });
    }
  }
  if (demo || analog) {
    const scope = ac ? "ac1" : "tran1";
    for (const name of ["v(in)", "v(out)"]) {
      signals.push({ id: scope + "." + name, scope, name, bit_width: 1, domain: "analog", kind: "voltage", unit: "V" });
    }
  }
  if (ac) for (const [name, unit] of [["db(v(out))", "dB"], ["phase(v(out))", "°"], ["db(v(in))", "dB"], ["phase(v(in))", "°"]])
    signals.push({ id: "ac1." + name, scope: "ac1", name, bit_width: 1, domain: "analog", kind: "real", unit });
  return { document_id, format, signals, x_bounds: ac ? [1, 1e9] : [0, 240],
    x_unit: ac ? "Hz" : "ns", x_axis_label: ac ? "Frequency" : "Time", x_is_log: ac };
}

export type CosimTrace = { info: WaveformInfo; vdd_v: number };
export function query(req: WaveformQueryRequest, trace?: CosimTrace): WaveformQueryResponse {
  const { document_id, signal_ids, x_range } = req;
  const [lo, hi] = x_range;
  const n = Math.max(64, Math.min(4096, Math.ceil(req.max_buckets)));
  const { signals, x_is_log, x_bounds } = trace?.info ?? describe(document_id);
  const cursor_values: Record<string, (string | null)[]> = {};
  const period = trace ? trace.info.x_bounds[1] / 8 : 0;
  const series = signal_ids.map((signal_id): WaveformSeries => {
    const signal = signals.find(s => s.id === signal_id);
    if (!signal) throw new Error("Unknown signal: " + signal_id);
    const { name, bit_width } = signal;
    if (signal.domain === "digital") {
      const step = trace ? period : name === "clk" ? 5 : name === "valid" ? 0.125 : 10;
      function logic(t: number) {
        const tick = Math.floor(t / step);
        if (trace) return String(tick % 2).repeat(bit_width);
        if (name === "count" && t < 20) return t < 10 ? "xxxxxxxx" : "zzzzzzzz";
        if (name === "rst_n" && t < 10) return "x";
        if (name === "valid" && t < 10) return "z";
        if (name === "rst_n") return t >= 20 ? "1" : "0";
        if (name === "count") return (t < 20 ? 0 : 122 + tick).toString(2).padStart(8, "0");
        if (name === "valid" && (t < 88 || t >= 132)) return t >= 20 && t % 40 < 20 ? "1" : "0";
        return String(tick % 2);
      }
      if (req.cursor_x?.length) cursor_values[signal_id] = req.cursor_x.map(x =>
        Number.isFinite(x) && x >= x_bounds[0] ? logic(Math.min(x, x_bounds[1])) : null);
      let value = logic(lo);
      const transitions: DigitalTransition[] = [];
      let previous = -1;
      for (let x = (Math.floor(lo / step) + 1) * step; x <= hi; x += step) {
        if (logic(x) === value) continue;
        value = logic(x);
        const bucket = Math.min(n - 1, Math.floor((x - lo) * n / (hi - lo)));
        if (bucket === previous) Object.assign(transitions.at(-1)!, { is_multi: true, value });
        else transitions.push({ x, value, is_multi: false });
        previous = bucket;
      }
      return { domain: "digital", signal_id, bit_width, initial_value: logic(lo), transitions };
    }
    const at = (i: number) => x_is_log ? lo * (hi / lo) ** (i / n) : lo + (hi - lo) * i / n;
    const c = cornerFor(document_id);
    const speed = c.ugbw_hz! / 24e6;
    const sample = (x: number) => {
      if (trace) return trace.vdd_v * (.5 - .5 * Math.tanh(6 * Math.sin(x * Math.PI / period)));
      if (signal.scope === "noise1") return (name.startsWith("o") ? 5e-8 : 2e-9) * Math.sqrt(1 + 500 / x) / speed;
      if (signal.scope === "dc1") return name === "v(in)" ? x : c.voltage_v / (1 + Math.exp(16 * (x - c.voltage_v / 2)));
      if (signal.scope === "ac1") {
        if (name.endsWith("(v(in))")) return 0;
        const f = x / c.ugbw_hz!, gain = 10 ** (c.dc_gain_db! / 20);
        const pole = Math.sqrt(gain ** 2 - 1);
        if (name.startsWith("phase")) {
          const phase = Math.atan(f * pole) * 180 / Math.PI;
          const lag = 180 - c.phase_margin_deg! - Math.atan(pole) * 180 / Math.PI;
          const crossover = 10 ** (c.gain_margin_db! / 20);
          const extra = 180 - Math.atan(crossover * pole) * 180 / Math.PI;
          const ratio = 180 / lag - 1;
          const slope = Math.log(ratio / (180 / extra - 1)) / Math.log(crossover);
          return -phase - 180 / (1 + ratio * f ** -slope);
        }
        const mag = gain / Math.hypot(1, f * pole);
        if (name.startsWith("db")) return 20 * Math.log10(mag);
        return name === "v(in)" ? 1 : mag;
      }

      return name === "v(in)" ? 0.9 + 0.75 * Math.sin(x * Math.PI / 28)
        : 0.9 + 0.72 * Math.tanh(3 * Math.sin((x - 6 / speed) * Math.PI / 28)) + 0.06 * Math.cos(x * 2);
    };
    if (req.cursor_x?.length) cursor_values[signal_id] = req.cursor_x.map(x =>
      x >= x_bounds[0] && x <= x_bounds[1] ? String(sample(x)) : null);
    const buckets = Array.from({ length: n }, (_, i) => {
      const x = at(i), first = sample(x), last = sample(at(i + 1)), mid = sample(at(i + 0.5));
      return { x, first, last, min: Math.min(first, mid, last), max: Math.max(first, mid, last) };
    });
    return { domain: "analog", signal_id, unit: signal.unit, buckets, y_bounds: [Math.min(...buckets.map(b => b.min)), Math.max(...buckets.map(b => b.max))] };
  });
  return { document_id, x_range, series, ...(req.cursor_x?.length ? { cursor_values } : {}) };
}

// The entire demo is 240 ns with a shortest step of 0.125 ns. At 4096
// buckets every transition is distinct, independent of the displayed range.
export function findEdge({ document_id, signal_id, from_x, direction }: WaveformEdgeRequest, trace?: CosimTrace) {
  const { x_bounds } = trace?.info ?? describe(document_id);
  const [series] = query({ document_id, signal_ids: [signal_id], x_range: x_bounds, max_buckets: 4096 }, trace).series;
  if (series.domain !== "digital") return { found: false };
  const edges = series.transitions;
  let lo = 0, hi = edges.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (direction === "prev" ? edges[mid].x < from_x : edges[mid].x <= from_x) lo = mid + 1;
    else hi = mid;
  }
  const edge = edges[direction === "prev" ? lo - 1 : lo];
  return edge ? { found: true, x: edge.x, value: edge.value } : { found: false };
}

function cornerFor(path: string) {
  return corners.find(c => path.includes("sim_" + c.corner_name + "/")) ?? corners[0];
}

export function overlay({ sources, x_range, max_buckets, cursor_x }: WaveformOverlayRequest): WaveformOverlayResponse {
  if (!sources.length) throw new Error("Select a corner.");
  const docs = sources.map(s => describe(s.path));
  const { x_axis_label, x_unit, x_is_log } = docs[0];
  const x_bounds: [number, number] = [Math.min(...docs.map(d => d.x_bounds[0])), Math.max(...docs.map(d => d.x_bounds[1]))];
  const range = x_range ?? x_bounds;
  if (!(range[0] < range[1]) || (x_is_log && range[0] <= 0)) throw new Error("Invalid overlay range.");
  const traces = sources.map((source, i) => {
    const { path, signal_id } = source;
    if (docs[i].x_unit !== x_unit || docs[i].x_is_log !== x_is_log)
      throw new Error("Choose compatible analog axes.");
    const { series: [series], cursor_values } = query({ document_id: path, signal_ids: [signal_id],
      x_range: range, max_buckets, cursor_x: cursor_x?.slice(0, 16) });
    if (series.domain !== "analog") throw new Error("Choose analog signals.");
    const { dc_gain_db, ugbw_hz, phase_margin_deg, gain_margin_db } = cornerFor(path);
    return { ...source, ...series, cursor_values: cursor_values?.[signal_id]?.map(v => v == null ? null : Number(v)),
      bode_markers: signal_id.endsWith(".db(v(out))") ? {
      dc_gain_db, ugbw_hz, phase_margin_deg, gain_margin_db, phase_crossover_hz: ugbw_hz! * 10 ** (gain_margin_db! / 20),
    } : null };
  });
  return { x_axis_label, x_unit, x_is_log, x_bounds, x_range: range, traces,
    y_bounds: [Math.min(...traces.map(t => t.y_bounds[0])), Math.max(...traces.map(t => t.y_bounds[1]))] };
}
