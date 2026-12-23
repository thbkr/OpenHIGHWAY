import { memo, useEffect, useMemo, useRef, useState } from "react";
import { Crosshair, Expand, Layers, Minus, Plus, Scan, SquareArrowOutUpRight } from "lucide-react";
import type { LayerInfo, LayoutInfo, OverlayMarker, RunMetrics, ViewportRequest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

const demo = "demo_soc";
type Camera = { x: number; y: number; zoom: number };
type Bounds = LayoutInfo["bounds_um"];

function fit([x0, y0, x1, y1]: Bounds): Camera {
  return { x: (x0 + x1) / 2, y: (y0 + y1) / 2, zoom: 1 };
}

function scale([x0, y0, x1, y1]: Bounds, camera: Camera, width: number, height: number) {
  // Keep a margin around the die and a valid viewport even for an empty cell.
  return (camera.zoom / 1.1) * Math.min(width / (x1 - x0 || 1), height / (y1 - y0 || 1));
}

function layerKey(layer: LayerInfo) {
  return `${layer.gds_layer}/${layer.gds_datatype}`;
}

export function layoutDocument(metrics?: RunMetrics) {
  const id = metrics?.extra.layout_document;
  return typeof id === "string" && id.trim() ? id : demo;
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

function focusMarker(marker: OverlayMarker, [left, bottom, right, top]: Bounds): Camera {
  const [x0, y0, x1, y1] = marker.bounds_um;
  const zoom = 0.7 * Math.min((right - left) / (x1 - x0), (top - bottom) / (y1 - y0));
  return { ...fit(marker.bounds_um), zoom: Math.max(0.25, Math.min(128, zoom || 1)) };
}

function drawMarkers(ctx: CanvasRenderingContext2D, req: ViewportRequest, markers: OverlayMarker[]) {
  const [left, bottom, right, top] = req.world_bounds_um;
  const sx = req.width_px / (right - left);
  const sy = req.height_px / (top - bottom);
  const pixel = req.width_px / ctx.canvas.clientWidth;
  ctx.lineWidth = 2 * pixel;
  for (const marker of markers) {
    const [x0, y0, x1, y1] = marker.bounds_um;
    const { x, y } = fit(marker.bounds_um);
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
  info,
  camera,
  visible,
  overlays,
  markers,
  move,
}: {
  client: OpenHighwayClient;
  info: LayoutInfo;
  camera: Camera;
  visible?: ViewportRequest["visible_layers"];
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
    const s = scale(info.bounds_um, camera, width, height);
    const dx = width / (2 * s),
      dy = height / (2 * s);
    const req: ViewportRequest = {
      document_id: info.document_id,
      width_px: width,
      height_px: height,
      world_bounds_um: [camera.x - dx, camera.y - dy, camera.x + dx, camera.y + dy],
      visible_layers: visible ?? [],
      show_overlays: overlays,
    };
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
  }, [client, info, camera, visible, overlays, markers, size]);

  useEffect(() => {
    if (!move) return;
    const canvas = ref.current!;
    function zoomAt(e: WheelEvent) {
      e.preventDefault();
      const box = canvas.getBoundingClientRect();
      const zoom = Math.min(128, Math.max(0.25, camera.zoom * Math.exp(-e.deltaY * 0.002)));
      const factor = (1 - camera.zoom / zoom) / scale(info.bounds_um, camera, box.width, box.height);
      move!({
        zoom,
        x: camera.x + (e.clientX - box.left - box.width / 2) * factor,
        y: camera.y - (e.clientY - box.top - box.height / 2) * factor,
      });
    }
    canvas.addEventListener("wheel", zoomAt, { passive: false });
    return () => canvas.removeEventListener("wheel", zoomAt);
  }, [camera, move, info]);

  return (
    <div className="frame">
      <canvas
        ref={ref}
        aria-label="Binary RGBA8 layout"
        title={move ? "Scroll to zoom · Drag to pan" : undefined}
        onPointerDown={(e) => {
          if (!move || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          drag.current = { x: e.clientX, y: e.clientY, start: camera };
        }}
        onLostPointerCapture={() => (drag.current = null)}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!move || !d) return;
          const s = scale(info.bounds_um, d.start, e.currentTarget.clientWidth, e.currentTarget.clientHeight);
          move({ ...d.start, x: d.start.x - (e.clientX - d.x) / s, y: d.start.y + (e.clientY - d.y) / s });
        }}
      />
      {error && <span className="frame-note">{error}</span>}
    </div>
  );
}

type DocumentProps = { client: OpenHighwayClient; documentId: string; metrics?: RunMetrics };

// A new key on each open isolates pending metadata, frames and camera state.
const DocumentView = memo(function DocumentView({
  client,
  documentId,
  metrics,
  preview,
}: DocumentProps & { preview?: boolean }) {
  const [info, setInfo] = useState<LayoutInfo>();
  const [error, setError] = useState("");
  useEffect(() => {
    let active = true;
    client.describeLayout(documentId).then(
      (value) => {
        if (active) setInfo(value);
      },
      (e) => {
        if (active) setError(String(e));
      },
    );
    return () => {
      active = false;
    };
  }, [client, documentId]);

  if (!info)
    return (
      <span className="layout-message" role={error ? "alert" : "status"}>
        {error || "Loading layout…"}
      </span>
    );
  if (preview) return <Frame client={client} info={info} camera={fit(info.bounds_um)} overlays={false} />;
  return <Viewer client={client} info={info} metrics={metrics} />;
});

export function LayoutPreview({ client, documentId, open }: DocumentProps & { open: () => void }) {
  return (
    <button className="panel thumbnail" onClick={open} title={`Open ${documentId}`}>
      <span className="panel-title">
        Layout preview <Expand size={15} />
      </span>
      <DocumentView key={documentId} client={client} documentId={documentId} preview />
    </button>
  );
}

export function Layout({ client, documentId: result, metrics }: DocumentProps) {
  const [{ documentId, revision }, select] = useState({ documentId: result, revision: 0 });
  const [path, setPath] = useState(result === demo ? "" : result);
  function open(id: string) {
    select({ documentId: id, revision: revision + 1 });
    if (id !== demo) setPath(id);
  }

  return (
    <div className="layout-tab">
      <form
        className="strip document-picker"
        onSubmit={(e) => {
          e.preventDefault();
          open(path.trim());
        }}
      >
        <Scan />
        <button type="button" aria-pressed={documentId === demo} onClick={() => open(demo)}>
          demo_soc
        </button>
        {result !== demo && (
          <button
            type="button"
            title={result}
            aria-pressed={documentId === result}
            onClick={() => open(result)}
          >
            Run result
          </button>
        )}
        {client.mode === "mock" ? (
          <small>Connect to a server to open GDSII files.</small>
        ) : (
          <>
            <input
              aria-label="Workspace-relative GDSII path"
              placeholder="Workspace path · results/design.gds"
              value={path}
              onChange={(e) => setPath(e.target.value)}
              required
              spellCheck={false}
            />
            <button disabled={!path.trim()}>Open</button>
          </>
        )}
      </form>
      <DocumentView
        key={revision}
        client={client}
        documentId={documentId}
        metrics={documentId === result ? metrics : undefined}
      />
    </div>
  );
}

function Viewer({
  client,
  info,
  metrics,
}: {
  client: OpenHighwayClient;
  info: LayoutInfo;
  metrics?: RunMetrics;
}) {
  const { layers, bounds_um: bounds } = info;
  const [left, bottom, right, top] = bounds;
  const markers = useMemo(() => diagnostics(metrics), [metrics]);
  const [camera, move] = useState(() => fit(bounds));
  const [hidden, setHidden] = useState<Set<string>>(new Set());
  const [overlays, setOverlays] = useState(true);
  const visible = useMemo<ViewportRequest["visible_layers"]>(
    () =>
      hidden.size
        ? layers.filter((l) => !hidden.has(layerKey(l))).map((l) => [l.gds_layer, l.gds_datatype])
        : [],
    [hidden, layers],
  );
  function toggle(key: string) {
    const next = new Set(hidden);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    // The wire format treats an empty selection as all layers.
    setHidden(next.size === layers.length ? new Set() : next);
  }
  return (
    <div className="layout">
      <div className="viewport">
        <div className="strip">
          <strong title={info.document_id}>{info.top_cell}</strong>
          <small title={`Bounds (µm) · ${bounds.join(", ")}`}>
            {Number((right - left).toPrecision(6))} × {Number((top - bottom).toPrecision(6))} µm
          </small>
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
          <button onClick={() => move(fit(bounds))}>
            <Expand /> Fit
          </button>
        </div>
        <Frame
          client={client}
          info={info}
          camera={camera}
          visible={visible}
          overlays={overlays}
          markers={info.overlay_markers ? undefined : markers}
          move={move}
        />
        <div className="strip">
          <Crosshair />
          <code>
            {camera.x.toFixed(2)}, {camera.y.toFixed(2)} µm
          </code>
          <code className="push document-id" title={info.document_id}>
            {info.document_id}
          </code>
        </div>
      </div>
      <div className="layers">
        <h3>
          <Layers /> Layers <small>{layers.length - hidden.size}/{layers.length}</small>
          <button className="push" disabled={!hidden.size} onClick={() => setHidden(new Set())}>
            All
          </button>
        </h3>
        <div className="layer-list" role="group" aria-label="GDS layer / datatype">
          {layers.map((layer) => {
            const key = layerKey(layer);
            return (
              <label key={key} title={`GDS layer / datatype · ${key} · ${layer.color_hex}`}>
                <input type="checkbox" checked={!hidden.has(key)} onChange={() => toggle(key)} />
                <i style={{ background: layer.color_hex }} />
                <code>{key}</code>
              </label>
            );
          })}
        </div>
        <label>
          <input type="checkbox" checked={overlays} onChange={() => setOverlays(!overlays)} /> Show overlays
          <small className="push">{info.overlay_markers || markers.length}</small>
        </label>
        <h3>
          Diagnostics <small className="push">{markers.length}</small>
        </h3>
        <div className="diagnostics">
          {!markers.length && (
            <small>{info.overlay_markers ? "Marker details unavailable." : "No DRC or timing markers."}</small>
          )}
          {markers.map((marker) => {
            const camera = focusMarker(marker, bounds);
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
