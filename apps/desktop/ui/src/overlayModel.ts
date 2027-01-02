import type { ProjectManifest, OverlayTraceSeries, WaveformArtifact, WaveformSignalInfo, WaveformOverlayResponse } from "./contracts/protocol";
import type { Camera } from "./waveformCanvas";
import { sweptSignals, transientSignals } from "./waveformModel";
import { outputNodes } from "./nodeNames";

export function cornerArtifacts(files: WaveformArtifact[]) {
  return files.flatMap(({ path }) => {
    const match = path.replaceAll("\\", "/").match(/(?:^|\/)sim_([^/]+)\/(ac|tran|dc|noise)\.raw$/i);
    return match ? [{ path, label: match[1], analysis: match[2].toLowerCase() }] : [];
  });
}

export const fmt = (n?: number | null) => n == null ? "—" : String(+n.toPrecision(5));
export const phaseId = (id: string) => id.replace(".db(", ".phase(");
export function cornerColor(label: string) {
  const name = label.trim().toLowerCase();
  const index = ["tt", "ss", "ff", "sf", "fs"].indexOf(name);
  if (index >= 0) return ["#54d7a4", "#75bfff", "#efad64", "#ba9aff", "#fa8cac"][index];
  let hash = 0;
  for (const letter of name) hash = (Math.imul(31, hash) + letter.charCodeAt(0)) >>> 0;
  return "hsl(" + (hash % 360) + " 80% 70%)";
}
export const left = 68, right = 22;

export function cursorValue(trace: OverlayTraceSeries, value: number, [low, high]: number[], index = 0) {
  // Exact readings cover the whole trace, including cursors outside the zoomed range.
  if (trace.cursor_values?.length) return fmt(trace.cursor_values[index]);
  if (value < low || value > high) return "—";
  const buckets = trace.buckets;
  let i = 0, end = buckets.length;
  while (i < end) {
    const mid = (i + end) >>> 1;
    if (buckets[mid].x <= value) i = mid + 1;
    else end = mid;
  }
  const bucket = buckets[i - 1];
  if (!bucket) return "—";
  const endX = buckets[i]?.x ?? high;
  if (endX <= bucket.x) return fmt(bucket.last);
  // Only the first sample in each bucket has a known X coordinate.
  const endY = buckets[i]?.first ?? bucket.last;
  return fmt(bucket.first + (endY - bucket.first) * ((value - bucket.x) / (endX - bucket.x)));
}

// Use decade ticks on wide log spans and evenly spaced ticks after zooming in.
export function frequencyTicks(a: number, b: number, width: number, log: boolean) {
  const count = Math.max(1, Math.floor(width / 82));
  const decades = (b - a) / Math.LN10;
  if (log && decades >= 2) {
    const start = Math.ceil(a / Math.LN10 - 1e-9);
    const step = Math.ceil(decades / count - 1e-9);
    const ticks = [];
    for (let n = start; n <= b / Math.LN10 + 1e-9; n += step) ticks.push(n * Math.LN10);
    return ticks;
  }
  return Array.from({ length: count + 1 }, (_, i) => a + (b - a) * i / count);
}

function tickLabel(value: number) {
  for (const [scale, suffix] of [[1e9, "G"], [1e6, "M"], [1e3, "k"]] as const)
    if (Math.abs(value) >= scale * .999999) return fmt(value / scale) + suffix;
  return fmt(value);
}

export function drawOverlay(canvas: HTMLCanvasElement, data: WaveformOverlayResponse, camera: Camera,
  ids: string[], colors: Map<string, string>) {
  const width = canvas.clientWidth, height = canvas.clientHeight;
  const ratio = devicePixelRatio || 1;
  if (!width || !height) return;
  if (canvas.width !== Math.round(width * ratio)) canvas.width = Math.round(width * ratio);
  if (canvas.height !== Math.round(height * ratio)) canvas.height = Math.round(height * ratio);
  const ctx = canvas.getContext("2d")!;
  ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  ctx.font = '11px "JetBrains Mono", monospace';
  const log = data.x_is_log || ids.length === 2;
  const [a, b] = camera.range, w = width - left - right;
  const x = (n: number) => left + ((log ? Math.log(n) : n) - a) * w / (b - a);
  const axis = frequencyTicks(a, b, w, log);
  function line(x1: number, y1: number, x2: number, y2: number, stroke: string) {
    ctx.strokeStyle = stroke;
    ctx.beginPath(); ctx.moveTo(x1, y1); ctx.lineTo(x2, y2); ctx.stroke();
  }
  const h = (height - 30) / ids.length;
  ids.forEach((id, index) => {
    const traces = data.traces.filter(t => t.signal_id === id && colors.has(t.path));
    if (!traces.length) return;
    const ref = ids.length === 2 ? (index ? -180 : 0) : undefined;
    const title = ref == null ? id + " · " + (traces[0].unit ?? "") : index ? "Phase (°)" : "Magnitude (dB)";
    const min = Math.min(ref ?? Infinity, ...traces.map(t => t.y_bounds[0]));
    const max = Math.max(ref ?? -Infinity, ...traces.map(t => t.y_bounds[1]));
    const pad = (max - min || Math.abs(max) || 1) * .08;
    const top = index * h + 25, bottom = (index + 1) * h - 7;
    const y = (v: number) => bottom - (v - min + pad) / (max - min + 2 * pad) * (bottom - top);
    ctx.fillStyle = "#d2dbea"; ctx.textAlign = "left"; ctx.fillText(title, 8, top - 9);
    ctx.textAlign = "right"; ctx.fillStyle = "#a2adc2";
    for (let i = 0; i <= 4; i++) {
      const n = min - pad + (max - min + 2 * pad) * i / 4;
      line(left, y(n), left + w, y(n), "#262d3b");
      ctx.fillText(fmt(n), left - 7, y(n) + 4, left - 10);
    }
    axis.forEach(v => {
      const px = left + w * (v - a) / (b - a);
      line(px, top, px, bottom, "#262d3b");
      if (index === ids.length - 1) {
        ctx.textAlign = px > width - 40 ? "right" : "center";
        ctx.fillText(tickLabel(log ? Math.exp(v) : v), px, bottom + 20, 63);
      }
    });
    if (ref != null) {
      ctx.setLineDash([6, 4]);
      line(left, y(ref), left + w, y(ref), "#ff8599");
      ctx.setLineDash([]);
      ctx.fillStyle = "#ff9bac"; ctx.textAlign = "right";
      ctx.fillText(index ? "−180°" : "0 dB", left + w, y(ref) - 4);
    }
    ctx.save();
    ctx.beginPath(); ctx.rect(left, top, w, bottom - top); ctx.clip();
    for (const t of traces) {
      ctx.strokeStyle = colors.get(t.path)!;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      for (const bucket of t.buckets) {
        const px = x(bucket.x);
        ctx.lineTo(px, y(bucket.first)); ctx.lineTo(px, y(bucket.min));
        ctx.lineTo(px, y(bucket.max)); ctx.lineTo(px, y(bucket.last));
      }
      ctx.stroke();
    }
    ctx.restore();
  });
  camera.cursors.forEach((v, i) => {
    const px = x(v);
    if (px < left || px > left + w) return;
    const tone = i ? "#dd9dff" : "#ffce70";
    line(px, 20, px, height - 34, tone);
    ctx.fillStyle = tone; ctx.textAlign = "center"; ctx.fillText(i ? "B" : "A", px, 14);
  });
}

export function overlayDefault(project: ProjectManifest, analysis: string, signals: WaveformSignalInfo[]) {
  if (analysis === "dc") return sweptSignals(signals, outputNodes(project))[0]?.id;
  if (analysis === "tran") return transientSignals(signals, outputNodes(project))[0]?.id;
  return bodeDefault(project, signals.map(s => s.id));
}

export function bodeDefault(project: ProjectManifest, ids: string[]) {
  for (const node of outputNodes(project)) {
    const match = ids.find(id => id.toLowerCase().endsWith(".db(v(" + node + "))"));
    if (match) return match;
  }
  // An output is a better start than an input, and any voltage than the current of an inductor or source.
  const magnitudes = ids.filter(id => id.includes(".db("));
  const voltages = magnitudes.filter(id => /\.db\(v\(/i.test(id));
  for (const node of ["out", "vout", "tb_out"]) {
    const match = voltages.find(id => id.toLowerCase().endsWith("(v(" + node + "))"));
    if (match) return match;
  }
  return voltages.find(id => /out/i.test(id.slice(id.lastIndexOf("(")))) ?? voltages[0] ??
    magnitudes.find(id => !/\.db\((i\(|@)|#branch/i.test(id)) ?? magnitudes[0];
}

/** Owned by one Waveforms panel, independent of Single View and Bode View. */
export function overlaySession() {
  const positions = new Map<string, [number, number]>();
  return {
    analysis: undefined as string | undefined,
    positions,
  };
}
