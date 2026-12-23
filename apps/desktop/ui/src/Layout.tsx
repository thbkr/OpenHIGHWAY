import { useEffect, useMemo, useRef, useState } from "react";
import { Crosshair, Expand, Layers, Minus, Plus, Scan, SquareArrowOutUpRight } from "lucide-react";
import type { OverlayMarker, RunMetrics, ViewportRequest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

// The sole document served by both transports is demo_soc (200 × 200 µm).
// Its layer IDs are fixed, independent of the project being configured.
const layers = [
  [68, 20, "met1", "#4895ef"],
  [69, 20, "met2", "#e6618e"],
  [70, 20, "met3", "#52d69e"],
  [71, 20, "met4", "#f4b942"],
  [235, 4, "prBoundary", "#a0aab9"],
] as const;
const fit = { x: 100, y: 100, zoom: 1 };
const all = layers.map(([id]) => id);
type Camera = typeof fit;

function scale(camera: Camera, width: number, height: number) {
  return (Math.min(width, height) * camera.zoom) / 220;
}

function diagnostics(metrics?: RunMetrics): OverlayMarker[] {
  const markers = metrics?.extra.overlay_markers;
  if (!Array.isArray(markers)) return [];
  return markers.filter(
    (m): m is OverlayMarker =>
      (m?.kind === "drc_violation" || m?.kind === "timing_path") &&
      typeof m.id === "string" &&
      typeof m.label === "string" &&
      (m.details === null || typeof m.details === "string") &&
      Array.isArray(m.bounds_um) &&
      m.bounds_um.length === 4 &&
      m.bounds_um.every(Number.isFinite),
  );
}

function focusMarker({ bounds_um: [x0, y0, x1, y1] }: OverlayMarker): Camera {
  return {
    x: (x0 + x1) / 2,
    y: (y0 + y1) / 2,
    zoom: Math.max(0.25, Math.min(128, 140 / Math.max(x1 - x0, y1 - y0))),
  };
}

function drawMarkers(ctx: CanvasRenderingContext2D, req: ViewportRequest, markers: OverlayMarker[]) {
  const [left, bottom, right, top] = req.world_bounds_um;
  const sx = req.width_px / (right - left);
  const sy = req.height_px / (top - bottom);
  const pixel = req.width_px / ctx.canvas.clientWidth;
  ctx.lineWidth = 2 * pixel;
  for (const marker of markers) {
    const [x0, y0, x1, y1] = marker.bounds_um;
    const { x, y } = focusMarker(marker);
    // Match the renderer's upward Y axis and keep subpixel violations visible.
    const w = Math.max(6 * pixel, (x1 - x0) * sx);
    const h = Math.max(6 * pixel, (y1 - y0) * sy);
    const px = (x - left) * sx - w / 2;
    const py = (top - y) * sy - h / 2;
    const color = marker.kind === "drc_violation" ? "#ff7889" : "#f3b95e";
    ctx.fillStyle = color + "30";
    ctx.strokeStyle = color;
    ctx.fillRect(px, py, w, h);
    ctx.strokeRect(px, py, w, h);
  }
}

function Frame({
  client,
  camera,
  visible,
  overlays,
  markers,
  move,
}: {
  client: OpenHighwayClient;
  camera: Camera;
  visible: number[];
  overlays: boolean;
  markers?: OverlayMarker[];
  move?: (c: Camera) => void;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const drag = useRef<{ x: number; y: number; start: Camera } | null>(null);
  const [error, setError] = useState("");
  const [size, setSize] = useState({ width: 0, height: 0 });
  const pending = useRef<() => void>(undefined);
  const busy = useRef(false);
  useEffect(() => {
    const canvas = ref.current!;
    const observer = new ResizeObserver(() => {
      const ratio = Math.min(devicePixelRatio, 2, 3072 / Math.max(canvas.clientWidth, canvas.clientHeight));
      setSize({
        width: Math.round(canvas.clientWidth * ratio),
        height: Math.round(canvas.clientHeight * ratio),
      });
    });
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const canvas = ref.current!;
    const { width, height } = size;
    if (!width || !height) return;
    let disposed = false;
    const ctx = canvas.getContext("2d")!;
    const s = scale(camera, width, height);
    const dx = width / (2 * s),
      dy = height / (2 * s);
    const req: ViewportRequest = {
      document_id: "demo_soc",
      width_px: width,
      height_px: height,
      world_bounds_um: [camera.x - dx, camera.y - dy, camera.x + dx, camera.y + dy],
      visible_layers: layers.filter(([id]) => visible.includes(id)).map(([id, type]) => [id, type]),
      show_overlays: overlays,
    };
    // Empty visible_layers means *all* on the server.
    if (!visible.length) {
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      setError("");
      return;
    }
    // Limit the binary stream to one request in flight and coalesce input.
    async function draw() {
      if (disposed) return;
      if (busy.current) {
        pending.current = draw;
        return;
      }
      busy.current = true;
      try {
        const pixels = await client.renderLayoutFrame(req);
        if (disposed && !pending.current) return;
        if (pixels.length !== width * height * 4) throw new Error("Invalid RGBA8 frame length");
        const rgba =
          pixels.buffer instanceof ArrayBuffer
            ? new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length)
            : new Uint8ClampedArray(pixels);
        const image = new ImageData(rgba, width, height);
        if (canvas.width !== width) canvas.width = width;
        if (canvas.height !== height) canvas.height = height;
        ctx.putImageData(image, 0, 0);
        if (overlays && markers) drawMarkers(ctx, req, markers);
        setError("");
      } catch (e) {
        if (!disposed) setError(String(e));
      } finally {
        busy.current = false;
        const next = pending.current;
        pending.current = undefined;
        next?.();
      }
    }
    const handle = requestAnimationFrame(draw);
    return () => {
      disposed = true;
      pending.current = undefined;
      cancelAnimationFrame(handle);
    };
  }, [client, camera, visible, overlays, markers, size]);

  useEffect(() => {
    if (!move) return;
    const canvas = ref.current!;
    function zoomAt(e: WheelEvent) {
      e.preventDefault();
      const box = canvas.getBoundingClientRect();
      const zoom = Math.min(128, Math.max(0.25, camera.zoom * Math.exp(-e.deltaY * 0.002)));
      const factor = (1 - camera.zoom / zoom) / scale(camera, box.width, box.height);
      move!({
        zoom,
        x: camera.x + (e.clientX - box.left - box.width / 2) * factor,
        y: camera.y - (e.clientY - box.top - box.height / 2) * factor,
      });
    }
    canvas.addEventListener("wheel", zoomAt, { passive: false });
    return () => canvas.removeEventListener("wheel", zoomAt);
  }, [camera, move]);

  return (
    <div className="frame">
      <canvas
        ref={ref}
        aria-label="Binary RGBA8 layout"
        onPointerDown={(e) => {
          if (!move || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = { x: e.clientX, y: e.clientY, start: camera };
        }}
        onLostPointerCapture={() => (drag.current = null)}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!move || !d) return;
          const s = scale(d.start, e.currentTarget.clientWidth, e.currentTarget.clientHeight);
          move({ ...d.start, x: d.start.x - (e.clientX - d.x) / s, y: d.start.y + (e.clientY - d.y) / s });
        }}
      />
      {(error || !visible.length) && <span className="frame-note">{error || "All layers hidden"}</span>}
    </div>
  );
}

export function LayoutPreview({ client, open }: { client: OpenHighwayClient; open: () => void }) {
  return (
    <button className="panel thumbnail" onClick={open} title="Open Layout">
      <span className="panel-title">
        Layout preview <Expand size={15} />
      </span>
      <Frame client={client} camera={fit} visible={all} overlays={false} />
    </button>
  );
}

export function Layout({ client, metrics }: { client: OpenHighwayClient; metrics?: RunMetrics }) {
  const markers = useMemo(() => diagnostics(metrics), [metrics]);
  const [camera, move] = useState(fit);
  const [visible, setVisible] = useState<number[]>(all);
  const [overlays, setOverlays] = useState(true);
  return (
    <div className="layout">
      <div className="viewport">
        <div className="strip">
          <Scan /> demo_soc <small>200 × 200 µm</small>
          <div className="spacer" />
          <button
            aria-label="Zoom out"
            onClick={() => move({ ...camera, zoom: Math.max(0.25, camera.zoom / 1.5) })}
          >
            <Minus />
          </button>
          <code>{Math.round(camera.zoom * 100)}%</code>
          <button
            aria-label="Zoom in"
            onClick={() => move({ ...camera, zoom: Math.min(128, camera.zoom * 1.5) })}
          >
            <Plus />
          </button>
          <button onClick={() => move(fit)}>
            <Expand /> Fit
          </button>
        </div>
        <Frame
          client={client}
          camera={camera}
          visible={visible}
          overlays={overlays}
          markers={markers}
          move={move}
        />
        <div className="strip">
          <Crosshair />
          <code>
            {camera.x.toFixed(2)}, {camera.y.toFixed(2)} µm
          </code>
          <small className="push">Scroll to zoom · Drag to pan</small>
        </div>
      </div>
      <div className="layers">
        <h3>
          <Layers /> Layers <small className="push">sky130hd</small>
        </h3>
        {layers.map(([id, type, name, color]) => (
          <label key={id}>
            <input
              type="checkbox"
              checked={visible.includes(id)}
              onChange={(e) =>
                setVisible(e.target.checked ? [...visible, id] : visible.filter((l) => l !== id))
              }
            />
            <i style={{ background: color }} />
            {name}
            <code className="push">
              {id}/{type}
            </code>
          </label>
        ))}
        <label>
          <input type="checkbox" checked={overlays} onChange={() => setOverlays(!overlays)} /> Show overlays
        </label>
        <h3>
          Diagnostics <small className="push">{markers.length}</small>
        </h3>
        <div className="diagnostics">
          {!markers.length && <small>No DRC or timing markers.</small>}
          {markers.map((marker) => {
            const camera = focusMarker(marker);
            const drc = marker.kind === "drc_violation";
            return (
              <button
                key={marker.id}
                title={marker.details ?? marker.label}
                onClick={() => {
                  setOverlays(true);
                  move(camera);
                }}
              >
                <span className={drc ? "red" : "amber"}>{drc ? "DRC" : "Timing"}</span>
                {marker.label}
                <code>
                  {camera.x.toFixed(2)}, {camera.y.toFixed(2)} µm
                </code>
              </button>
            );
          })}
        </div>
        <h3>Jump to coordinates</h3>
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const data = new FormData(e.currentTarget);
            move({ x: Number(data.get("x")), y: Number(data.get("y")), zoom: 5 });
          }}
        >
          {["x", "y"].map((axis) => (
            <input
              key={axis}
              aria-label={axis + " in µm"}
              type="number"
              required
              step="any"
              placeholder={axis + " µm"}
              name={axis}
            />
          ))}
          <button>Go</button>
        </form>
        <h3>External viewers</h3>
        <small>Launch unavailable in this transport</small>
        {["OpenROAD GUI", "KLayout", "Surfer", "Xschem"].map((name) => (
          <button disabled key={name}>
            <SquareArrowOutUpRight />
            {name}
          </button>
        ))}
      </div>
    </div>
  );
}
