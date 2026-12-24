import type {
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
  return { document_id, format, signals, x_bounds: ac ? [1, 1e9] : [0, 240],
    x_unit: ac ? "Hz" : "ns", x_axis_label: ac ? "Frequency" : "Time", x_is_log: ac };
}

export function query(req: WaveformQueryRequest): WaveformQueryResponse {
  const { document_id, signal_ids, x_range } = req;
  const [lo, hi] = x_range;
  const n = Math.max(64, Math.min(4096, Math.ceil(req.max_buckets)));
  const { signals, x_is_log } = describe(document_id);
  const series = signal_ids.map((signal_id): WaveformSeries => {
    const signal = signals.find(s => s.id === signal_id);
    if (!signal) throw new Error("Unknown signal: " + signal_id);
    const { name, bit_width } = signal;
    if (signal.domain === "digital") {
      const step = name === "clk" ? 5 : name === "valid" ? 0.125 : 10;
      function logic(t: number) {
        const tick = Math.floor(t / step);
        if (name === "count" && t < 20) return t < 10 ? "xxxxxxxx" : "zzzzzzzz";
        if (name === "rst_n" && t < 10) return "x";
        if (name === "valid" && t < 10) return "z";
        if (name === "rst_n") return t >= 20 ? "1" : "0";
        if (name === "count") return (t < 20 ? 0 : 122 + tick).toString(2).padStart(8, "0");
        if (name === "valid" && (t < 88 || t >= 132)) return t >= 20 && t % 40 < 20 ? "1" : "0";
        return String(tick % 2);
      }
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
    const sample = (x: number) => {
      if (x_is_log) return name === "v(in)" ? 1 : 1.8 / Math.hypot(1, x / 1e5);
      return name === "v(in)" ? 0.9 + 0.75 * Math.sin(x * Math.PI / 28)
        : 0.9 + 0.72 * Math.tanh(3 * Math.sin((x - 6) * Math.PI / 28)) + 0.06 * Math.cos(x * 2);
    };
    const buckets = Array.from({ length: n }, (_, i) => {
      const x = at(i), first = sample(x), last = sample(at(i + 1)), mid = sample(at(i + 0.5));
      return { x, first, last, min: Math.min(first, mid, last), max: Math.max(first, mid, last) };
    });
    return { domain: "analog", signal_id, unit: "V", buckets, y_bounds: [0, 1.8] };
  });
  return { document_id, x_range, series };
}

// The entire demo is 240 ns with a shortest step of 0.125 ns. At 4096
// buckets every transition is distinct, independent of the displayed range.
export function findEdge({ document_id, signal_id, from_x, direction }: WaveformEdgeRequest) {
  const { x_bounds } = describe(document_id);
  const [series] = query({ document_id, signal_ids: [signal_id], x_range: x_bounds, max_buckets: 4096 }).series;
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
