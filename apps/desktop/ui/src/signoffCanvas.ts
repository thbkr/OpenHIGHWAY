import type { LayoutHeatmap, LayoutInspectHit, SignoffOverlayMarker, TimingPath } from "./contracts/protocol";

type Bounds = SignoffOverlayMarker["bounds_um"];
export type SignoffScene = { roiHighlight?: Bounds; cell?: { name: string; bounds: Bounds }; markers: SignoffOverlayMarker[]; heatmap?: LayoutHeatmap; hit?: LayoutInspectHit };

export function timingMarker(path: TimingPath, markers: SignoffOverlayMarker[]) {
  // The contract has no shared path ID. Never use the list index, as unresolved paths can be omitted.
  const timing = markers.filter(m => m.kind === "timing_path");
  const matches = timing.filter(m => {
    const text = m.label + " " + (m.details ?? "");
    return text.includes(path.startpoint) && text.includes(path.endpoint);
  });
  if (matches.length === 1) return matches[0];
  const candidates = matches.length ? matches : timing;
  const ranked = candidates.filter(m =>
    Number(/(?:#|(?:path|timing)[\s#:_-]*)(\d+)\b/i.exec(m.label + " " + m.id)?.[1]) === path.rank);
  if (ranked.length === 1) return ranked[0];
  const bySlack = candidates.filter(m => {
    const text = m.label + " " + (m.details ?? "");
    const ns = /([+-]?\d+(?:\.\d+)?)\s*ns\b/i.exec(text);
    return text.toLowerCase().includes(path.path_type.toLowerCase()) && ns && Number(ns[1]) === path.slack_ns;
  });
  return bySlack.length === 1 ? bySlack[0] : undefined;
}

const raster = new WeakMap<LayoutHeatmap, HTMLCanvasElement>();
function color(value: number) {
  return `hsl(${220 * (1 - Math.max(0, Math.min(1, value)))} 96% 56%)`;
}

function heatmapImage(map: LayoutHeatmap) {
  const existing = raster.get(map);
  if (existing) return existing;
  const image = document.createElement("canvas");
  image.width = map.cols;
  image.height = map.rows;
  const ctx = image.getContext("2d")!;
  map.values.forEach((v, i) => {
    ctx.fillStyle = color((v - map.min_value) / (map.max_value - map.min_value || 1));
    // DEF rows start at min_y. Canvas rows start at the top.
    ctx.fillRect(i % map.cols, map.rows - 1 - Math.floor(i / map.cols), 1, 1);
  });
  raster.set(map, image);
  return image;
}

function legend(ctx: CanvasRenderingContext2D, map: LayoutHeatmap, width: number, height: number) {
  const length = Math.min(width < 450 ? 104 : 190, width - 40);
  if (length < 40 || height < 50) return;
  ctx.fillStyle = "#080c19df";
  ctx.fillRect(6, height - 38, length + 16, 32);
  const scale = ctx.createLinearGradient(14, 0, 14 + length, 0);
  for (let i = 0; i <= 10; i++) scale.addColorStop(i / 10, color(i / 10));
  ctx.fillStyle = scale;
  ctx.fillRect(14, height - 32, length, 6);
  ctx.fillStyle = "white";
  ctx.font = "11px monospace";
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.fillText(`${+map.min_value.toPrecision(4)} → ${+map.max_value.toPrecision(4)} ${map.unit}`, 14, height - 15, length);
}

export function drawSignoff(canvas: HTMLCanvasElement, width: number, height: number,
  [left, bottom, right, top]: Bounds, { heatmap, markers, hit, roiHighlight, cell }: SignoffScene) {
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  const ctx = canvas.getContext("2d")!;
  const pixel = width / (canvas.clientWidth || width);
  const w = width / pixel, h = height / pixel;
  ctx.setTransform(pixel, 0, 0, pixel, 0, 0);
  ctx.clearRect(0, 0, w, h);
  const x = (u: number) => w * (u - left) / (right - left);
  const y = (v: number) => h * (top - v) / (top - bottom);
  if (heatmap && heatmap.cols && heatmap.rows) {
    const [a, b, c, d] = heatmap.bounds_um;
    ctx.globalAlpha = .52;
    ctx.imageSmoothingEnabled = false;
    ctx.drawImage(heatmapImage(heatmap), x(a), y(d), x(c) - x(a), y(b) - y(d));
    ctx.globalAlpha = 1;
  }
  function box([a, b, c, d]: Bounds, ink: string) {
    const dx = Math.max(7, x(c) - x(a)), dy = Math.max(7, y(b) - y(d));
    const px = x((a + c) / 2) - dx / 2, py = y((b + d) / 2) - dy / 2;
    ctx.fillStyle = ink + "38";
    ctx.fillRect(px, py, dx, dy);
    ctx.lineWidth = 2;
    ctx.strokeStyle = ink;
    ctx.strokeRect(px, py, dx, dy);
  }
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.font = "bold 10px monospace";
  ctx.lineJoin = "round";
  for (const marker of markers) {
    const [a, b, c, d] = marker.bounds_um;
    if (a > right || c < left || b > top || d < bottom) continue;
    const points = marker.waypoints_um;
    if (marker.kind !== "timing_path" || !points || points.length < 2) {
      box(marker.bounds_um, marker.kind === "drc_violation" ? "#ff536a" : "#ffc14b");
      continue;
    }
    const ink = marker.severity === "error" ? "#ffec79" : "#5bffff";
    ctx.beginPath();
    points.forEach(([u, v]) => ctx.lineTo(x(u), y(v)));
    ctx.strokeStyle = "#081326";
    ctx.lineWidth = 5;
    ctx.stroke();
    ctx.strokeStyle = ctx.shadowColor = ink;
    ctx.shadowBlur = 6 * pixel;
    ctx.lineWidth = 2;
    ctx.stroke();
    ctx.shadowBlur = 0;
    for (const [i, [u, v]] of points.entries()) {
      ctx.beginPath();
      ctx.arc(x(u), y(v), 8, 0, 2 * Math.PI);
      ctx.fillStyle = "#081326";
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = "white";
      ctx.fillText(String(i + 1), x(u), y(v));
    }
  }
  if (cell) {
    box(cell.bounds, "#fff46b");
    const [a, , c, d] = cell.bounds;
    const center = x((a + c) / 2), above = Math.min(y(d), y((cell.bounds[1] + d) / 2) - 4) - 12;
    const label = Math.min(w, ctx.measureText(cell.name).width + 12);
    ctx.fillStyle = "#0c1222e8";
    ctx.fillRect(center - label / 2, above - 8, label, 16);
    ctx.fillStyle = "#fff46b";
    ctx.fillText(cell.name, center, above, label);
  }
  if (hit) box(hit.bounds_um, "#ffffff");
  if (roiHighlight) {
    const [a, b, c, d] = roiHighlight;
    ctx.save();
    ctx.lineWidth = 2;
    ctx.strokeStyle = "#45efff";
    ctx.setLineDash([7, 4]);
    ctx.strokeRect(Math.round(x(a)), Math.round(y(d)), Math.round(x(c)) - Math.round(x(a)), Math.round(y(b)) - Math.round(y(d)));
    ctx.restore();
  }
  if (heatmap) legend(ctx, heatmap, w, h);
}
