import type { LayerInfo, LayoutInfo } from "./contracts/protocol";

type Bounds = LayoutInfo["bounds_um"];
type Point = [number, number];

export const presets = {
  Routing: ["routing", "via"],
  Cells: ["cells", "device"],
  Boundary: ["boundary"],
};

export function matchesPreset(layer: LayerInfo, preset: keyof typeof presets) {
  return presets[preset].includes(layer.category ?? "");
}

export function rulerPoint(x: number, y: number, [left, bottom, right, top]: Bounds): Point {
  return [left + x * (right - left), top - y * (top - bottom)];
}

export function measurement(a: Point, b: Point) {
  const dx = b[0] - a[0], dy = b[1] - a[1];
  return { dx, dy, distance: Math.hypot(dx, dy) };
}

// Only the transparent overlay is redrawn on pointer motion. Store endpoints in
// world coordinates so measurements stay attached to the die during zoom/fit.
export function attachRuler(base: HTMLCanvasElement, overlay: HTMLCanvasElement, output: HTMLOutputElement,
  bounds: () => Bounds) {
  const ctx = overlay.getContext("2d")!;
  let start: Point | undefined, end: Point | undefined;
  let down: Point | undefined;
  let complete = false;

  function point(e: PointerEvent) {
    const rect = base.getBoundingClientRect();
    return rulerPoint((e.clientX - rect.left) / rect.width, (e.clientY - rect.top) / rect.height, bounds());
  }

  function draw([left, bottom, right, top]: Bounds) {
    const { width, height } = base;
    if (overlay.width !== width) overlay.width = width;
    if (overlay.height !== height) overlay.height = height;
    ctx.clearRect(0, 0, width, height);
    if (!start || !end) return;
    const pixel = width / (base.clientWidth || width);
    const x = (p: Point) => width * (p[0] - left) / (right - left);
    const y = (p: Point) => height * (top - p[1]) / (top - bottom);
    ctx.lineWidth = 1.5 * pixel;
    ctx.strokeStyle = "#ffdc80";
    ctx.setLineDash([4 * pixel, 4 * pixel]);
    ctx.beginPath();
    ctx.moveTo(x(start), y(start));
    ctx.lineTo(x(end), y(start));
    ctx.lineTo(x(end), y(end));
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(x(start), y(start));
    ctx.lineTo(x(end), y(end));
    ctx.stroke();
    for (const p of [start, end]) {
      ctx.beginPath();
      ctx.arc(x(p), y(p), 4 * pixel, 0, Math.PI * 2);
      ctx.fillStyle = "#101217";
      ctx.fill();
      ctx.stroke();
    }
  }

  function update(e: PointerEvent) {
    if (!start || complete) return;
    end = point(e);
    const { dx, dy, distance } = measurement(start, end);
    output.textContent = `Δx ${dx.toFixed(3)} µm · Δy ${dy.toFixed(3)} µm · Distance ${distance.toFixed(3)} µm`;
    draw(bounds());
  }
  function begin(e: PointerEvent) {
    if (e.button !== 0 || !e.isPrimary) return;
    base.setPointerCapture(e.pointerId);
    if (start && !complete) {
      update(e);
      complete = true;
      return;
    }
    complete = false;
    start = point(e);
    down = [e.clientX, e.clientY];
    update(e);
  }
  function finish(e: PointerEvent) {
    if (!down) return;
    if (Math.hypot(e.clientX - down[0], e.clientY - down[1]) >= 3) {
      update(e);
      complete = true;
    }
    down = undefined;
  }
  output.textContent = "Click two points or drag · Esc to exit";
  draw(bounds());
  base.addEventListener("pointerdown", begin);
  base.addEventListener("pointermove", update);
  base.addEventListener("pointerup", finish);
  return {
    draw,
    dispose() {
      base.removeEventListener("pointerdown", begin);
      base.removeEventListener("pointermove", update);
      base.removeEventListener("pointerup", finish);
    },
  };
}
