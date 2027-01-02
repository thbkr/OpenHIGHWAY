import type { WaveformInfo, WaveformQueryResponse, WaveformSeries } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export const formats = ["Hex", "Bin", "Dec", "Signed"] as const;
export type Format = typeof formats[number];
type Range = [number, number];
export type Camera = { range: Range; cursors: Range; secondary: boolean };
export const rowHeight = 56, ruler = 29;

export function logicColor(value: string, normal: string) {
  return /x/i.test(value) ? "#f87171" : /z/i.test(value) ? "#fbbf24" : normal;
}
const colors = ["#54d7a4", "#75bfff", "#ba9aff", "#efad64", "#66dee7", "#fa8cac"];
const cursorColors = ["#ffce70", "#dd9dff"];
const seconds: Record<string, number> = { s: 1, ms: 1e-3, us: 1e-6, "µs": 1e-6, "μs": 1e-6, ns: 1e-9, ps: 1e-12, fs: 1e-15 };
const fmt = (x: number) => String(+x.toPrecision(5));

export function measure([a, b]: Range, unit: string) {
  const delta = Math.abs(b - a);
  const hz = 1 / (delta * seconds[unit]);
  const scale = hz >= 1e9 ? 1e9 : hz >= 1e6 ? 1e6 : hz >= 1e3 ? 1e3 : 1;
  const suffix = scale === 1e9 ? "GHz" : scale === 1e6 ? "MHz" : scale === 1e3 ? "kHz" : "Hz";
  return [fmt(a), fmt(b), fmt(delta), Number.isFinite(hz) ? fmt(hz / scale) + " " + suffix : "—"];
}

export function bus(value: string, width: number, format: Format) {
  if (width === 1 || format === "Bin" || !/^[01]+$/.test(value)) return value;
  const n = BigInt("0b" + value);
  if (format === "Signed") return BigInt.asIntN(width, n).toString();
  if (format === "Hex") return n.toString(16).toUpperCase().padStart(Math.ceil(width / 4), "0");
  return n.toString();
}

export function valueAt(series: WaveformSeries, x: number, format: Format, raw?: string | null) {
  if (raw === null) return "—";
  if (raw !== undefined) {
    if (series.domain === "digital") return bus(raw, series.bit_width, format);
    return Number.isFinite(Number(raw)) ? fmt(Number(raw)) + (series.unit ?? "") : "—";
  }
  const samples = series.domain === "digital" ? series.transitions : series.buckets;
  let lo = 0, hi = samples.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (samples[mid].x <= x) lo = mid + 1;
    else hi = mid;
  }
  if (series.domain === "digital") {
    const transition = series.transitions[lo - 1];
    if (transition?.is_multi) return "≋";
    return bus(transition?.value ?? series.initial_value ?? "x", series.bit_width, format);
  }
  const bucket = series.buckets[Math.max(0, lo - 1)];
  return bucket ? fmt(bucket.first) + (series.unit ?? "") : "—";
}

function trace(ctx: CanvasRenderingContext2D, series: WaveformSeries, width: number, height: number,
  pixel: (x: number) => number, color: string, format: Format) {
  const top = 9, bottom = height - 9;
  ctx.strokeStyle = ctx.fillStyle = color;
  ctx.lineWidth = 1.45;
  ctx.beginPath();
  if (series.domain === "analog") {
    const [min, max] = series.y_bounds;
    const y = (v: number) => max === min ? height / 2 : bottom - (v - min) / (max - min) * (bottom - top);
    for (const b of series.buckets) {
      const x = pixel(b.x);
      ctx.lineTo(x, y(b.first));
      ctx.lineTo(x, y(b.last));
    }
    ctx.stroke();
    ctx.globalAlpha = 0.55;
    ctx.beginPath();
    for (const b of series.buckets) {
      const x = pixel(b.x);
      ctx.moveTo(x, y(b.min));
      ctx.lineTo(x, y(b.max));
    }
    ctx.stroke();
    return;
  }

  const bits = series.bit_width;
  const multiBit = bits > 1;
  const y = (v: string) => v === "1" ? top : v === "0" ? bottom : height / 2;
  let from = 0, value = series.initial_value ?? "x";
  function segment(to: number) {
    const tint = logicColor(value, color);
    if (ctx.strokeStyle !== tint) {
      ctx.stroke();
      ctx.beginPath();
      ctx.strokeStyle = ctx.fillStyle = tint;
      if (!multiBit) ctx.moveTo(from, y(value));
    }
    if (multiBit) {
      const bevel = Math.min(4, (to - from) / 2);
      for (const edge of [top, bottom]) {
        ctx.moveTo(from, height / 2);
        ctx.lineTo(from + bevel, edge);
        ctx.lineTo(to - bevel, edge);
        ctx.lineTo(to, height / 2);
      }
      if (to - from > 16) {
        const label = bus(value, bits, format);
        if (label.length * 7 + 8 < to - from) ctx.fillText(label, (from + to) / 2, height / 2);
      }
    } else {
      ctx.lineTo(from, y(value));
      ctx.lineTo(to, y(value));
      if (!/^[01]$/.test(value) && to - from > 15) ctx.fillText(value, (from + to) / 2, height / 2 - 8);
    }
    from = to;
  }
  for (const t of series.transitions) {
    segment(pixel(t.x));
    if (!multiBit) ctx.lineTo(from, y(t.value));
    value = t.value;
  }
  segment(width);
  ctx.stroke();
  // Merge adjacent busy pixels before hatching so dense regions stay legible.
  const bands: Range[] = [];
  for (const t of series.transitions) {
    if (!t.is_multi) continue;
    const x = pixel(t.x);
    const last = bands.at(-1);
    if (last && x - 3 <= last[1]) last[1] = x + 3;
    else bands.push([x - 3, x + 3]);
  }
  for (const [left, right] of bands) {
    ctx.save();
    ctx.beginPath();
    ctx.rect(left, top, right - left, bottom - top);
    ctx.clip();
    ctx.fillStyle = "#413123";
    ctx.fillRect(left, top, right - left, bottom - top);
    ctx.beginPath();
    for (let x = left - height; x < right; x += 6) {
      ctx.moveTo(x, bottom);
      ctx.lineTo(x + bottom - top, top);
    }
    ctx.strokeStyle = "#ffcb76";
    ctx.stroke();
    ctx.restore();
  }
}

// Keep pointer input and cached frame projection independent of React and query latency.
export function mountCanvas(canvas: HTMLCanvasElement, client: OpenHighwayClient, info: WaveformInfo,
  ids: string[], formats: ReadonlyMap<string, Format>, camera: Camera, readout: (values: string[]) => void,
  fail: (msg: string) => void, scroll: HTMLDivElement, first: number,
  values: (data: Map<string, string[]>) => void, select: (id: string) => void) {
  const ctx = canvas.getContext("2d")!;
  const cache = document.createElement("canvas");
  const log = info.x_is_log;
  const project = (v: number) => log ? Math.log(v) : v;
  const unproject = (v: number) => log ? Math.exp(v) : v;
  const min = project(info.x_bounds[0]), max = project(info.x_bounds[1]);
  const at = (v: number) => v <= min ? info.x_bounds[0] : v >= max ? info.x_bounds[1] : unproject(v);
  let width = 0, height = 0, dpr = 1;
  let response: WaveformQueryResponse | undefined;
  let frame = 0, timer = 0;
  let disposed = false, querying = false, dirty = false;
  let drag: { x: number; start: number; moved: boolean } | undefined;

  // Exact samples belong to a timestamp, independently of the projected trace frame.
  const exact = new Map<string, { x: number; raw: string | null }[]>();
  let cursorTimer = 0;
  let includeB = camera.secondary;
  function positions(secondary = camera.secondary) {
    return camera.cursors.slice(0, secondary ? 2 : 1);
  }
  function remember(xs: number[], data: WaveformQueryResponse) {
    for (const [id, samples] of Object.entries(data.cursor_values ?? {})) {
      const pair = exact.get(id) ?? [];
      samples.forEach((raw, i) => {
        if (xs[i] === camera.cursors[i]) pair[i] = { x: xs[i], raw };
      });
      exact.set(id, pair);
    }
  }
  function cursorValues(lookup?: number[]) {
    const signal_ids: string[] = [];
    const data = new Map<string, string[]>();
    for (const series of response?.series ?? []) {
      const id = series.signal_id;
      let missing = false;
      data.set(id, camera.cursors.map((x, i) => {
        const sample = exact.get(id)?.[i];
        const raw = sample?.x === x ? sample.raw : undefined;
        if (raw === undefined && (!response || x < response.x_range[0] || x > response.x_range[1])) return "—";
        const value = valueAt(series, x, formats.get(id) ?? "Hex", raw);
        if (lookup?.[i] === x && raw === undefined && (series.domain === "analog" || value === "≋")) missing = true;
        return value;
      }));
      if (missing) signal_ids.push(id);
    }
    values(data);
    if (!lookup) return;
    includeB = lookup.length === 2;
    window.clearTimeout(cursorTimer);
    if (!signal_ids.length || !response) return;
    const request = { document_id: info.document_id, signal_ids, cursor_x: lookup, x_range: response.x_range, max_buckets: 64 };
    cursorTimer = window.setTimeout(async () => {
      try {
        const result = await client.queryWaveform(request);
        if (disposed || lookup.some((x, i) => x !== camera.cursors[i])) return;
        remember(lookup, result);
        cursorValues();
      } catch {
        // Keep the cached frame and conservative readout if exact lookup is unavailable.
      }
    }, 60);
  }

  function draw() {
    frame = 0;
    const [left, right] = camera.range;
    const px = (x: number) => (project(x) - left) * width / (right - left);
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = "#0e1118";
    ctx.fillRect(0, 0, width, height);
    ctx.font = "11px 'JetBrains Mono', monospace";
    ctx.textBaseline = "middle";
    ctx.fillStyle = "#191d27";
    ctx.fillRect(0, 0, width, ruler);
    const offset = first * rowHeight - scroll.scrollTop;
    ctx.fillStyle = "#252a36";
    for (let i = 0; i <= ids.length; i++) {
      const y = ruler + offset + i * rowHeight;
      if (y >= ruler) ctx.fillRect(0, y, width, 1);
    }
    ctx.save();
    const ticks = Math.max(2, Math.floor(width / 92));
    for (let i = 0; i <= ticks; i++) {
      const x = width * i / ticks;
      ctx.fillStyle = "#272c39";
      ctx.fillRect(x, 0, 1, height);
      ctx.fillStyle = "#aab4c9";
      ctx.textAlign = i === ticks ? "right" : i ? "center" : "left";
      const tick = fmt(at(left + i * (right - left) / ticks));
      if (!i && camera.cursors.every(v => px(v) < -1 || px(v) > 47))
        ctx.fillText("Trace", 6, ruler / 2);
      else if (i && camera.cursors.every(v => Math.abs(px(v) - x) > tick.length * 4 + 10))
        ctx.fillText(tick, x, ruler / 2);
    }
    if (response) {
      const [a, b] = response.x_range;
      ctx.save();
      ctx.beginPath();
      ctx.rect(0, ruler, width, height - ruler);
      ctx.clip();
      ctx.drawImage(cache, px(a), ruler + offset, px(b) - px(a), ids.length * rowHeight);
      ctx.restore();
    }
    ctx.textAlign = "center";
    camera.cursors.forEach((v, i) => {
      const x = px(v);
      ctx.fillStyle = cursorColors[i];
      ctx.fillRect(x, ruler - 4, 1.25, height);
      if (x < -1 || x > width + 1) return;
      const label = Math.min(width - 8, Math.max(8, x));
      ctx.fillRect(label - 7, 6, 15, 18);
      ctx.fillStyle = "#101217";
      ctx.fillText(i ? "B" : "A", label, 15);
    });
    ctx.restore();
  }

  function repaint() {
    if (!frame) frame = requestAnimationFrame(draw);
  }

  async function query() {
    timer = 0;
    if (!ids.length || width <= 0 || disposed) return;
    dirty = false;
    querying = true;
    const [a, b] = camera.range;
    const pad = (b - a) * 0.35;
    const x_range: Range = [at(a - pad), at(b + pad)];
    const density = (project(x_range[1]) - project(x_range[0])) / (b - a);
    const max_buckets = Math.min(4096, Math.max(64, Math.ceil(width * density * dpr)));
    try {
      const cursor_x = positions();
      const data = await client.queryWaveform({ document_id: info.document_id, signal_ids: ids, x_range, max_buckets, cursor_x });
      if (disposed || width <= 0 || data.x_range[1] < at(camera.range[0]) || data.x_range[0] > at(camera.range[1])) return;
      response = data;
      remember(cursor_x, data);
      const [lo, hi] = data.x_range.map(project);
      cache.width = Math.ceil(width * density * dpr);
      cache.height = Math.ceil(ids.length * rowHeight * dpr);
      const c = cache.getContext("2d")!;
      const pixel = (x: number) => (project(x) - lo) * cache.width / dpr / (hi - lo);
      c.scale(dpr, dpr);
      c.font = "11px 'JetBrains Mono', monospace";
      c.textAlign = "center";
      c.textBaseline = "middle";
      ids.forEach((id, i) => {
        const s = data.series.find(item => item.signal_id === id);
        if (!s) return;
        c.save();
        c.translate(0, rowHeight * i);
        trace(c, s, cache.width / dpr, rowHeight, pixel, colors[(first + i) % colors.length], formats.get(id) ?? "Hex");
        c.restore();
      });
      fail("");
      const current = positions(includeB);
      cursorValues(current.some((x, i) => cursor_x[i] !== x) ? current : undefined);
      repaint();
    } catch (e) {
      if (!disposed && !dirty) fail(String(e));
    } finally {
      querying = false;
      if (dirty && !disposed) refresh(0);
    }
  }

  function refresh(delay = 65) {
    repaint();
    // At most one request in flight, with a trailing update for the latest
    // camera. Continuous drags can cross the overscan before pointerup.
    dirty = true;
    if (!timer && !querying) timer = window.setTimeout(query, delay);
  }
  function resize() {
    dpr = window.devicePixelRatio || 1;
    width = canvas.clientWidth;
    height = scroll.clientHeight;
    canvas.style.height = height + "px";
    canvas.width = Math.round(canvas.clientWidth * dpr);
    canvas.height = Math.round(height * dpr);
    refresh(0);
  }
  function move(start: number, span: number) {
    const left = Math.max(min, Math.min(max - span, start));
    camera.range = [left, left + span];
    refresh();
  }
  function wheel(e: WheelEvent) {
    if (scroll.scrollHeight > scroll.clientHeight && !e.ctrlKey && !e.metaKey) return;
    e.preventDefault();
    const [a, b] = camera.range;
    const anchor = Math.max(0, Math.min(1, (e.clientX - canvas.getBoundingClientRect().left) / width));
    const span = Math.max((max - min) * 1e-8, Math.min(max - min, (b - a) * Math.exp(e.deltaY * 0.002)));
    move(a + (b - a - span) * anchor, span);
  }
  function down(e: PointerEvent) {
    if (e.button !== 0) return;
    canvas.setPointerCapture(e.pointerId);
    drag = { x: e.clientX, start: camera.range[0], moved: false };
  }
  function pan(e: PointerEvent) {
    if (!drag) return;
    const dx = e.clientX - drag.x;
    if (!drag.moved && Math.abs(dx) < 3) return;
    drag.moved = true;
    const span = camera.range[1] - camera.range[0];
    move(drag.start - dx * span / width, span);
  }
  function up(e: PointerEvent) {
    if (drag && !drag.moved) {
      const [a, b] = camera.range;
      const x = Math.min(1, Math.max(0, (e.offsetX) / width));
      camera.cursors[e.shiftKey || camera.secondary ? 1 : 0] = at(a + (b - a) * x);
      const id = ids[Math.floor((e.offsetY - ruler + scroll.scrollTop) / rowHeight) - first];
      if (id && e.offsetY >= ruler) select(id);
      readout(measure(camera.cursors, info.x_unit));
      cursorValues(positions(e.shiftKey || camera.secondary));
      repaint();
    }
    cancel();
  }
  function cancel() { drag = undefined; }
  const observer = new ResizeObserver(resize);
  observer.observe(scroll);
  observer.observe(canvas);
  scroll.addEventListener("scroll", repaint);
  canvas.addEventListener("wheel", wheel, { passive: false });
  canvas.addEventListener("pointerdown", down);
  canvas.addEventListener("pointermove", pan);
  canvas.addEventListener("pointerup", up);
  canvas.addEventListener("lostpointercapture", cancel);
  function dispose() {
    disposed = true;
    window.clearTimeout(cursorTimer);
    observer.disconnect();
    scroll.removeEventListener("scroll", repaint);
    window.clearTimeout(timer);
    cancelAnimationFrame(frame);
    canvas.removeEventListener("wheel", wheel);
    canvas.removeEventListener("pointerdown", down);
    canvas.removeEventListener("pointermove", pan);
    canvas.removeEventListener("pointerup", up);
    canvas.removeEventListener("lostpointercapture", cancel);
  }
  return { dispose, updateCursors: () => cursorValues(positions()) };
}
