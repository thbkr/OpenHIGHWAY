import { FloorplanEditor } from "./FloorplanEditor";
import { Splitter } from "./Splitter";
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { Crosshair, Expand, Layers, Minus, Plus, RefreshCw, Ruler, Scan, SquareArrowOutUpRight } from "lucide-react";
import type { ProjectManifest, ExternalViewerKind, ExternalViewerStatus, StageCheckpoint, LayerInfo, LayoutInfo, OverlayMarker, RunMetrics, ViewportRequest } from "./contracts/protocol";
import { NetlistInspector } from "./NetlistInspector";
import { attachRuler, matchesPreset, presets } from "./layoutTools";
import type { OpenHighwayClient } from "./transport/client";

const demo = "demo_soc";
const defLayers = ["Core area", "Fill / tap", "Cells", "Macros", "Pins"];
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

export function layoutDocument(metrics?: RunMetrics, sample = false) {
  const id = metrics?.extra.layout_document;
  if (typeof id === "string" && id.trim() && id !== demo) return id;
  return sample ? demo : "";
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

const BACKGROUND = "#0b1020";
const INTERACTIVE_MAX_DIM = 1100;
const INTERACTIVE_SCALE = 0.65;
const WHEEL_SETTLE_MS = 120;
const HUD_SYNC_MS = 50;

function worldBounds(bounds: Bounds, camera: Camera, width: number, height: number): Bounds {
  const s = scale(bounds, camera, width, height);
  const dx = width / (2 * s);
  const dy = height / (2 * s);
  return [camera.x - dx, camera.y - dy, camera.x + dx, camera.y + dy];
}

function visibleLayersKey(visible?: ViewportRequest["visible_layers"]): string {
  return visible?.length ? visible.map(([l, d]) => `${l}/${d}`).join(",") : "*";
}

function drawMarkers(ctx: CanvasRenderingContext2D, width: number, height: number, bounds: Bounds, markers: OverlayMarker[]) {
  const [left, bottom, right, top] = bounds;
  const sx = width / (right - left);
  const sy = height / (top - bottom);
  const pixel = width / (ctx.canvas.clientWidth || width);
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

type FrameSnapshot = {
  canvas: HTMLCanvasElement;
  bounds: Bounds;
  styleKey: string;
};

function Frame({
  client,
  info,
  camera,
  visible,
  overlays,
  markers,
  ruler = 0,
  move,
}: {
  client: OpenHighwayClient;
  info: LayoutInfo;
  camera: Camera;
  visible?: ViewportRequest["visible_layers"];
  overlays: boolean;
  markers?: OverlayMarker[];
  ruler?: number;
  move?: (c: Camera) => void;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const drag = useRef<{ x: number; y: number; start: Camera; moved: boolean } | null>(null);
  const [error, setError] = useState("");
  const [size, setSize] = useState({ width: 0, height: 0 });

  // Live refs keep pan/zoom independent of React re-renders and prevent dropping in-flight frames.
  const liveCamera = useRef(camera);
  const lastReported = useRef<Camera | undefined>(undefined);
  const lastHudSync = useRef(0);
  const sizeRef = useRef(size);
  sizeRef.current = size;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const overlaysRef = useRef(overlays);
  overlaysRef.current = overlays;
  const markersRef = useRef(markers);
  markersRef.current = markers;
  const moveRef = useRef(move);
  moveRef.current = move;

  const mounted = useRef(true);
  const inFlight = useRef(false);
  const dirty = useRef(false);
  const interactive = useRef(false);
  const presentRaf = useRef(0);
  const syncCamera = useRef(false);
  const settleTimer = useRef<number | undefined>(undefined);
  const snapshot = useRef<FrameSnapshot | null>(null);
  const offscreen = useRef<HTMLCanvasElement | null>(null);

  const overlay = useRef<HTMLCanvasElement>(null);
  const readout = useRef<HTMLOutputElement>(null);
  const measurement = useRef<ReturnType<typeof attachRuler> | null>(null);
  useEffect(() => {
    if (!ruler) return;
    const canvas = ref.current!;
    measurement.current = attachRuler(canvas, overlay.current!, readout.current!, () =>
      worldBounds(info.bounds_um, liveCamera.current, canvas.width, canvas.height));
    return () => {
      measurement.current?.dispose();
      measurement.current = null;
    };
  }, [info, ruler]);

  const currentStyleKey = () =>
    `${info.document_id}|${overlaysRef.current ? 1 : 0}|${visibleLayersKey(visibleRef.current)}`;

  function flushCameraToReact() {
    const cam = liveCamera.current;
    if (cam === lastReported.current) return;
    lastReported.current = cam;
    lastHudSync.current = performance.now();
    moveRef.current?.(cam);
  }

  // Reprojects the latest rendered bitmap into the current camera immediately (0ms pan/zoom latency).
  function present() {
    const canvas = ref.current;
    const { width, height } = sizeRef.current;
    if (!canvas || !width || !height) return;
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const target = worldBounds(info.bounds_um, liveCamera.current, width, height);
    ctx.fillStyle = BACKGROUND;
    ctx.fillRect(0, 0, width, height);

    const snap = snapshot.current;
    if (snap) {
      const [sx0, sy0, sx1, sy1] = snap.bounds;
      const [tx0, ty0, tx1, ty1] = target;
      const tw = tx1 - tx0;
      const th = ty1 - ty0;
      if (tw > 0 && th > 0) {
        const dstX = ((sx0 - tx0) / tw) * width;
        const dstY = ((ty1 - sy1) / th) * height;
        const dstW = ((sx1 - sx0) / tw) * width;
        const dstH = ((sy1 - sy0) / th) * height;
        ctx.imageSmoothingEnabled = true;
        ctx.drawImage(snap.canvas, dstX, dstY, dstW, dstH);
      }
    }
    if (overlaysRef.current && markersRef.current) {
      drawMarkers(ctx, width, height, target, markersRef.current);
    }
    measurement.current?.draw(target);
  }

  function schedulePresent(reportToReact = false) {
    if (reportToReact) syncCamera.current = true;
    if (presentRaf.current) return;
    presentRaf.current = requestAnimationFrame((now) => {
      presentRaf.current = 0;
      present();
      if (syncCamera.current && now - lastHudSync.current >= HUD_SYNC_MS) {
        syncCamera.current = false;
        flushCameraToReact();
      }
    });
  }

  async function pump() {
    if (inFlight.current || !mounted.current) return;
    inFlight.current = true;
    try {
      while (dirty.current && mounted.current) {
        dirty.current = false;
        const { width, height } = sizeRef.current;
        if (!width || !height) break;

        const isInteractive = interactive.current && !!moveRef.current;
        const factor = isInteractive
          ? Math.min(INTERACTIVE_SCALE, INTERACTIVE_MAX_DIM / Math.max(width, height))
          : 1;
        const reqW = Math.max(1, Math.round(width * factor));
        const reqH = Math.max(1, Math.round(height * factor));
        const reqCamera = liveCamera.current;
        const reqBounds = worldBounds(info.bounds_um, reqCamera, reqW, reqH);
        const reqStyleKey = currentStyleKey();
        const req: ViewportRequest = {
          document_id: info.document_id,
          width_px: reqW,
          height_px: reqH,
          world_bounds_um: reqBounds,
          visible_layers: visibleRef.current ?? [],
          show_overlays: overlaysRef.current,
        };

        try {
          const pixels = await client.renderLayoutFrame(req);
          if (!mounted.current) break;
          if (pixels.length !== reqW * reqH * 4) throw new Error("Invalid RGBA8 frame length");

          // Ignore frames rendered for an outdated layer/overlay selection, but always keep pan/zoom frames.
          if (reqStyleKey === currentStyleKey()) {
            const backing = offscreen.current ?? (offscreen.current = document.createElement("canvas"));
            if (backing.width !== reqW) backing.width = reqW;
            if (backing.height !== reqH) backing.height = reqH;
            const offCtx = backing.getContext("2d")!;
            const rgba =
              pixels.buffer instanceof ArrayBuffer
                ? new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length)
                : new Uint8ClampedArray(pixels);
            offCtx.putImageData(new ImageData(rgba, reqW, reqH), 0, 0);
            snapshot.current = { canvas: backing, bounds: reqBounds, styleKey: reqStyleKey };
            // Present against the *current* liveCamera so fast drags never jump backwards.
            present();
          }
          setError("");
        } catch (e) {
          if (mounted.current) setError(String(e));
        }
      }
    } finally {
      inFlight.current = false;
      if (dirty.current && mounted.current) void pump();
    }
  }

  function requestBackendRender(isInteractive: boolean) {
    interactive.current = isInteractive;
    dirty.current = true;
    void pump();
  }

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (presentRaf.current) cancelAnimationFrame(presentRaf.current);
      if (settleTimer.current !== undefined) window.clearTimeout(settleTimer.current);
    };
  }, []);

  useEffect(() => {
    snapshot.current = null;
  }, [client, info.document_id]);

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

  // Respond to external camera changes (Fit, Zoom +/- buttons, DRC marker jump, coordinate jump).
  useEffect(() => {
    if (camera === lastReported.current) return;
    liveCamera.current = camera;
    if (settleTimer.current !== undefined) {
      window.clearTimeout(settleTimer.current);
      settleTimer.current = undefined;
    }
    present();
    requestBackendRender(false);
  }, [camera]);

  // Respond to size, layer visibility, overlay toggle, or document/client changes.
  useEffect(() => {
    if (!size.width || !size.height) return;
    present();
    requestBackendRender(false);
  }, [client, info, visible, overlays, markers, size]);

  // Attach wheel listener once per document instead of tearing it down on every camera change.
  useEffect(() => {
    if (!move) return;
    const canvas = ref.current!;
    function zoomAt(e: WheelEvent) {
      e.preventDefault();
      const box = canvas.getBoundingClientRect();
      const cam = liveCamera.current;
      const zoom = Math.min(128, Math.max(0.25, cam.zoom * Math.exp(-e.deltaY * 0.002)));
      const factor = (1 - cam.zoom / zoom) / scale(info.bounds_um, cam, box.width, box.height);
      liveCamera.current = {
        zoom,
        x: cam.x + (e.clientX - box.left - box.width / 2) * factor,
        y: cam.y - (e.clientY - box.top - box.height / 2) * factor,
      };
      schedulePresent(true);
      requestBackendRender(true);
      if (settleTimer.current !== undefined) window.clearTimeout(settleTimer.current);
      settleTimer.current = window.setTimeout(() => {
        settleTimer.current = undefined;
        flushCameraToReact();
        if (!drag.current) requestBackendRender(false);
      }, WHEEL_SETTLE_MS);
    }
    canvas.addEventListener("wheel", zoomAt, { passive: false });
    return () => canvas.removeEventListener("wheel", zoomAt);
  }, [info, move]);

  function finishDrag() {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    if (!d.moved) return;
    syncCamera.current = false;
    flushCameraToReact();
    if (settleTimer.current !== undefined) {
      window.clearTimeout(settleTimer.current);
      settleTimer.current = undefined;
    }
    requestBackendRender(false);
  }

  return (
    <div className="frame">
      <canvas
        ref={ref}
        aria-label="Binary RGBA8 layout"
        className={ruler ? "measuring" : undefined}
        title={ruler ? "Click two points or drag to measure" : move ? "Scroll to zoom · Drag to pan" : undefined}
        onPointerDown={(e) => {
          if (ruler || !move || e.button !== 0) return;
          e.currentTarget.setPointerCapture(e.pointerId);
          if (settleTimer.current !== undefined) {
            window.clearTimeout(settleTimer.current);
            settleTimer.current = undefined;
          }
          drag.current = { x: e.clientX, y: e.clientY, start: liveCamera.current, moved: false };
        }}
        onPointerUp={finishDrag}
        onLostPointerCapture={finishDrag}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!move || !d) return;
          d.moved = true;
          const s = scale(info.bounds_um, d.start, e.currentTarget.clientWidth, e.currentTarget.clientHeight);
          liveCamera.current = {
            ...d.start,
            x: d.start.x - (e.clientX - d.x) / s,
            y: d.start.y + (e.clientY - d.y) / s,
          };
          schedulePresent(true);
          requestBackendRender(true);
        }}
      />
      {!!ruler && <>
        <canvas ref={overlay} aria-hidden="true" className="ruler-overlay" />
        <output ref={readout} className="ruler-readout" aria-label="Ruler measurement" />
      </>}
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
      {documentId && !/\.odb$/i.test(documentId)
        ? <DocumentView key={documentId} client={client} documentId={documentId} preview />
        : <span className="layout-message">Open Layout</span>}
    </button>
  );
}

const viewers = [
  ["open_road_gui", "OpenROAD GUI"],
  ["k_layout", "KLayout"],
  ["xschem", "Xschem"],
  ["surfer", "Surfer"],
] as const;

function ExtractedLayout({ client, project, odb_path }: {
  client: OpenHighwayClient; project: ProjectManifest; odb_path: string;
}) {
  const [def, setDef] = useState("");
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    // Defer past StrictMode's mount probe to avoid starting OpenROAD twice.
    const timer = setTimeout(() => {
      client.extractOdbDef({ project, odb_path }).then(
        result => { if (active) setDef(result.def_path); },
        e => { if (active) fail(String(e)); },
      );
    }, 0);
    return () => { active = false; clearTimeout(timer); };
  }, [client, project, odb_path]);
  if (error) return <div className="layout-message" role="alert">{error}</div>;
  if (!def) return <div className="layout-message" role="status">Extracting DEF from {odb_path}…</div>;
  return <DocumentView client={client} documentId={def} />;
}

export function viewerProps(status?: ExternalViewerStatus, failed = false) {
  return {
    disabled: !status?.available,
    title: status?.hint || (failed ? "Viewer availability could not be verified." : "Checking local installation…"),
  };
}

export function Layout({
  client, documentId: result, metrics, checkpoints, checkpointError, artifact, refresh, project, onDocument, update, locked,
}: DocumentProps & {
  update: (project: ProjectManifest) => void;
  locked: boolean;
  checkpoints: StageCheckpoint[];
  checkpointError: string;
  artifact?: string;
  onDocument: (path: string) => void;
  refresh: () => void;
  project: ProjectManifest;
}) {
  const sources = project.source_files;
  const initial = artifact ?? result;
  const [mode, setMode] = useState<"viewer" | "floorplan" | "netlist">("viewer");
  const [statuses, setStatuses] = useState<ExternalViewerStatus[]>();
  useEffect(() => {
    let active = true;
    const timer = setTimeout(() => {
      client.checkExternalViewers().then(
        result => { if (active) setStatuses(result); },
        () => { if (active) setStatuses([]); },
      );
    }, 0);
    return () => { active = false; clearTimeout(timer); };
  }, [client]);
  const [documentId, select] = useState(initial);
  const [path, setPath] = useState(initial === demo ? "" : initial);
  const [revision, setRevision] = useState(0);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const [launching, setLaunching] = useState(false);
  const files = checkpoints.flatMap((cp) =>
    [cp.def_path, cp.odb_path, cp.gds_path].flatMap((file) => file ? [{ label: cp.label, file }] : []),
  );

  const stage = checkpoints.find(cp => documentId && [cp.def_path, cp.odb_path, cp.gds_path].includes(documentId));
  const synth = /(^|[\\/])1_synth(?:[._-]|$)/i.test(documentId) || stage?.node_id === "synth" || stage?.label === "1_synth";
  const editor = mode === "floorplan";
  const inspect = !editor && (mode === "netlist" || synth);
  const physical = /\.odb$/i.test(documentId) && stage?.def_path ? stage.def_path : documentId;

  function open(id: string) {
    setMode("viewer");
    select(id);
    onDocument(id);
    setPath(id === demo ? "" : id);
    setRevision((n) => n + 1);
    setMessage("");
    setError("");
  }

  async function launch(viewer: ExternalViewerKind) {
    setError("");
    setMessage("");
    let file = path.trim();
    const stage = checkpoints.find((cp) => file && [cp.def_path, cp.odb_path, cp.gds_path].includes(file));
    if (viewer === "open_road_gui" && stage?.odb_path) file = stage.odb_path;
    if (viewer === "k_layout" && stage?.odb_path === file) file = stage.gds_path ?? stage.def_path ?? file;
    if (viewer === "xschem" && !/\.(sch|sym)$/i.test(file))
      file = sources.find((p) => /\.(sch|sym)$/i.test(p)) ?? file;
    if (viewer === "surfer" && !/\.(vcd|fst|ghw)$/i.test(file))
      file = sources.find((p) => /\.(vcd|fst|ghw)$/i.test(p)) ?? file;
    if (!file) return setError("Select a checkpoint or enter a workspace artifact path.");
    setLaunching(true);
    try {
      const response = await client.openExternalViewer(viewer, file);
      if (!response.launched) throw new Error("The viewer did not launch.");
      setMessage((client.mode === "mock" ? "Simulated · " : "Launched · ") + response.command);
    } catch (e) {
      setError(String(e));
    } finally {
      setLaunching(false);
    }
  }

  return (
    <div className="layout-tab">
      <div>
        {!editor && <form className="strip document-picker" onSubmit={(e) => { e.preventDefault(); open(path.trim()); }}>
          <Scan />
          {client.mode === "mock" && <button type="button" aria-pressed={documentId === demo} onClick={() => open(demo)}>demo_soc</button>}
          {result && result !== demo && (
            <button type="button" title={result} aria-pressed={documentId === result} onClick={() => open(result)}>
              Run result
            </button>
          )}
          <select aria-label="Stage checkpoint" value={files.some((f) => f.file === documentId) ? documentId : ""}
            onChange={(e) => open(e.target.value)}>
            <option value="" disabled>Stage checkpoints</option>
            {files.map(({ label, file }) => (
              <option key={file} value={file}>{label} · {file.split("/").pop()}</option>
            ))}
          </select>
          <button type="button" aria-label="Refresh checkpoints" title="Refresh checkpoints" onClick={refresh}><RefreshCw /></button>
          <input aria-label="Workspace artifact path" placeholder="Workspace path · .def, .gds or viewer artifact"
            value={path} onChange={(e) => setPath(e.target.value)} required spellCheck={false} />
          <button disabled={!path.trim()}>Open</button>
        </form>}
        <div className="strip viewer-actions">
          <button aria-pressed={!inspect && !editor} onClick={() => {
            if (synth) open(result === documentId ? "" : result);
            else { setMode("viewer"); onDocument(documentId); }
          }}>GDS/DEF Viewer</button>
          <button aria-pressed={editor} onClick={() => setMode("floorplan")}>Floorplan Editor</button>
          <button aria-pressed={inspect} onClick={() => {
            setMode("netlist");
            onDocument(synth ? documentId : "1_synth");
          }}>Netlist Inspector</button>
          {!editor && viewers.map(([viewer, name]) => {
            const props = viewerProps(statuses?.find(s => s.viewer === viewer), !!statuses);
            return <button disabled={launching || props.disabled} title={props.title} key={viewer} onClick={() => launch(viewer)}>
              <SquareArrowOutUpRight />{name}
            </button>;
          })}
          {checkpointError && <small className="amber" title={checkpointError}>Checkpoints unavailable</small>}
        </div>
        {error && <div className="error" role="alert">{error}</div>}
        {message && <div className="strip green" role="status">{message}</div>}
      </div>
      {editor ? (
        <FloorplanEditor {...{ client, project, update, locked }} documents={[physical, result, ...files.map(f => f.file)]} />
      ) : inspect ? (
        <NetlistInspector key={revision} client={client} projectId={project.id} />
      ) : /\.odb$/i.test(physical) ? (
        <ExtractedLayout key={revision} client={client} project={project} odb_path={physical} />
      ) : (client.mode === "mock" && physical === demo) || /\.(def|gds|gdsii)$/i.test(physical) ? (
        <DocumentView key={revision} client={client} documentId={physical}
          metrics={documentId === result ? metrics : undefined} />
      ) : (
        <div className="layout-message">
          {documentId ? "Choose an external viewer above." : "Select a checkpoint, inspect synthesis or open a DEF / GDS file."}
        </div>
      )}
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
  const [ruler, setRuler] = useState(0);
  useEffect(() => {
    function shortcut(event: KeyboardEvent) {
      if (event.repeat || event.ctrlKey || event.metaKey || event.altKey || document.querySelector("dialog[open]")) return;
      if (event.key === "Escape") setRuler(0);
      if (event.target instanceof Element && event.target.closest("input, select, textarea, [contenteditable]")) return;
      if (event.key.toLowerCase() === "r") setRuler(n => n ? 0 : 1);
    }
    document.addEventListener("keydown", shortcut);
    return () => document.removeEventListener("keydown", shortcut);
  }, []);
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
          <button aria-pressed={!!ruler} title="Ruler (R)" onClick={() => setRuler(n => n ? 0 : 1)}>
            <Ruler /> Ruler
          </button>
          {/* Keep the toolbar height constant when the ruler toggles in a narrow pane. */}
          <button style={{ visibility: ruler ? "visible" : "hidden" }} disabled={!ruler}
            onClick={() => setRuler(n => n + 1)}>Clear</button>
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
          ruler={ruler}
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
      <Splitter pane="layers" />
      <div className="layers">
        <h3>
          <Layers /> Layers <small>{layers.length - hidden.size}/{layers.length}</small>
          <button className="push" disabled={!hidden.size} onClick={() => setHidden(new Set())}>
            All
          </button>
        </h3>
        <div className="layer-presets">
          {(Object.keys(presets) as (keyof typeof presets)[]).map(name => {
            const excluded = layers.filter(l => !matchesPreset(l, name)).map(layerKey);
            return <button key={name} disabled={excluded.length === layers.length}
              aria-pressed={excluded.length === hidden.size && excluded.every(key => hidden.has(key))}
              onClick={() => setHidden(new Set(excluded))}>{name}</button>;
          })}
        </div>
        <div className="layer-list" role="group" aria-label="GDS layer / datatype">
          {layers.map((layer) => {
            const key = layerKey(layer);
            const name = layer.name || (layer.gds_layer === 10000 ? defLayers[layer.gds_datatype] : undefined);
            return (
              <label key={key} title={`GDS layer / datatype · ${key} · ${layer.color_hex}`}>
                <input type="checkbox" checked={!hidden.has(key)} onChange={() => toggle(key)} />
                <i style={{ background: layer.color_hex }} />
                <code>{name ? name + " (" + key + ")" : key}</code>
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
      </div>
    </div>
  );
}
