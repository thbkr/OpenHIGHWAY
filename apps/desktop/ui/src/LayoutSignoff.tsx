import { useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";
import type {
  LayoutHeatmap, LayoutInspectHit, LayoutInspectRequest, LayoutSignoffOverlays, OverlayKind, SignoffOverlayMarker,
} from "./contracts/protocol";
import { pathPdk } from "./flowHistory";
import { PaneVisible } from "./Pane";
import type { OpenHighwayClient } from "./transport/client";

export type Camera = { x: number; y: number; zoom: number };
export type ViewOptions = {
  projectId: string;
  activePdk?: string;
  metadata?: string;
  dynamicMap?: LayoutHeatmap | null;
  dynamicFocus?: { projectId: string; path?: string };
  powerLayout?: string;
  artifactPdk?: string;
  overlayPdk?: string;
  focus?: SignoffOverlayMarker;
  /** A cell to show from above or, with stack set, in 3D. Unlike a marker, it is no signoff result. */
  cell?: { name: string; bounds: SignoffOverlayMarker["bounds_um"]; stack: boolean };
  synced: boolean;
  setSynced: (enabled: boolean) => void;
};

export function useCamera(initial: Camera, { synced, projectId }: ViewOptions) {
  const [camera, setCamera] = useState(initial);
  const [linked, setLinked] = useState(false);
  const current = useRef(camera);
  const remote = useRef<Camera | undefined>(undefined);
  const channel = useRef<BroadcastChannel | null>(null);
  const visible = useContext(PaneVisible);
  const shown = useRef(visible);
  // Follow a synced window in a hidden tab, but render only once it is on screen.
  useEffect(() => {
    shown.current = visible;
    if (visible) setCamera(current.current);
  }, [visible]);
  useEffect(() => {
    setLinked(false);
    if (!synced || typeof BroadcastChannel === "undefined") return;
    const port = new BroadcastChannel("openhighway-camera:" + projectId);
    channel.current = port;
    const id = crypto.randomUUID?.() ?? String(Math.random());
    const peers = new Set<string>();
    const leave = () => port.postMessage({ type: "leave", id });
    port.onmessage = ({ data }: MessageEvent<Camera | { type: "join" | "present" | "leave"; id: string }>) => {
      if (!data || typeof data !== "object") return;
      if ("type" in data) {
        if (data.type === "leave") peers.delete(data.id);
        else peers.add(data.id);
        setLinked(peers.size > 0);
        if (data.type === "join") {
          port.postMessage({ type: "present", id });
          port.postMessage(current.current);
        }
        return;
      }
      if (![data.x, data.y, data.zoom].every(Number.isFinite) || data.zoom < .25 || data.zoom > 128) return;
      const { x, y, zoom } = current.current;
      if (x === data.x && y === data.y && zoom === data.zoom) return;
      // Remote updates never go through move, so two synced viewers cannot echo one another.
      current.current = remote.current = data;
      if (shown.current) setCamera(data);
    };
    port.postMessage({ type: "join", id });
    window.addEventListener("pagehide", leave);
    return () => {
      window.removeEventListener("pagehide", leave);
      leave();
      port.close();
      channel.current = null;
    };
  }, [synced, projectId]);
  const move = useCallback((next: Camera) => {
    current.current = next;
    setCamera(next);
    channel.current?.postMessage(next);
  }, []);
  return { camera, move, linked, remoteCamera: remote.current };
}

export function useOverlays(client: OpenHighwayClient, projectId: string, revision = 0) {
  const [data, setData] = useState<LayoutSignoffOverlays>();
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    setData(undefined);
    fail("");
    const timer = setTimeout(() => {
      client.getLayoutOverlays(projectId).then(result => {
        if (active && result.project_id === projectId) setData(result);
      }, e => { if (active) fail(String(e)); });
    }, 0);
    return () => { active = false; clearTimeout(timer); };
  }, [client, projectId, revision]);
  return { data, error };
}

export function useInspection(client: OpenHighwayClient, layers: LayoutInspectRequest["visible_layers"]) {
  const [enabled, enable] = useState(false);
  const [hits, setHits] = useState<LayoutInspectHit[]>([]);
  const [index, select] = useState(0);
  const [message, setMessage] = useState("");
  const sequence = useRef(0);
  useEffect(() => {
    setHits([]);
    setMessage("");
    return () => { sequence.current++; };
  }, [enabled, layers]);
  async function inspect(req: LayoutInspectRequest) {
    const id = ++sequence.current;
    setHits([]);
    setMessage("Looking up point…");
    try {
      const result = await client.inspectLayoutPoint(req);
      if (id !== sequence.current || result.document_id !== req.document_id) return;
      select(0);
      setHits(result.hits);
      setMessage(result.hits.length ? "" : "No visible cell or shape here.");
    } catch (e) {
      if (id === sequence.current) setMessage(String(e));
    }
  }
  const hit = hits[index];
  const panel = enabled && <section className="cell-inspector" aria-live="polite">
    <h3>Instance/Cell Inspector</h3>
    {!hit ? <small>{message || "Click a point in the layout."}</small> : <>
      {hits.length > 1 && <select aria-label="Inspection hit" value={index} onChange={e => select(+e.target.value)}>
        {hits.map((h, i) => <option key={i} value={i}>{h.kind} · {h.name}</option>)}
      </select>}
      <strong>{hit.name}</strong>
      <dl>{Object.entries({ Cell: hit.cell_type, Layer: hit.layer, Orientation: hit.orientation,
        Nets: hit.nets?.join(", "), "Worst slack": hit.worst_slack_ns == null ? null : hit.worst_slack_ns + " ns",
      }).map(([key, value]) => <div key={key}><dt>{key}</dt><dd>{value || "—"}</dd></div>)}</dl>
    </>}
  </section>;
  return { enabled, enable, inspect, hit: enabled ? hit : undefined, panel };
}

const kinds = { drc_violation: "DRC", antenna_violation: "Antenna", timing_path: "Timing Paths" } as const;
const maps = { ir_drop: "IR Drop", dynamic_ir_drop: "Dynamic IR Drop", congestion: "Congestion", density: "Density" };

export function useSignoff(client: OpenHighwayClient, options: ViewOptions, fallback: SignoffOverlayMarker[],
  hit: LayoutInspectHit | undefined, focus: (marker: SignoffOverlayMarker) => void, linked: boolean,
  jump3d: (marker: SignoffOverlayMarker) => void) {
  const { projectId, synced, setSynced } = options;
  const { data, error } = useOverlays(client, projectId);
  // Paths cross most of the die, so they stay off until someone asks for them.
  const [hidden, hide] = useState<OverlayKind[]>(["timing_path"]);
  const [show, setShow] = useState(true);
  const [mapIndex, choose] = useState("");
  const [path, isolate] = useState<string>();
  const target = options.focus;
  useEffect(() => {
    if (target?.kind !== "timing_path") return;
    hide(prev => prev.filter(kind => kind !== "timing_path"));
    isolate(target.id);
    setShow(true);
  }, [target]);
  const markers = data?.markers.length ? data.markers : fallback;
  const heatmaps = useMemo(() => {
    const available = data?.heatmaps ?? [];
    // A mounted viewer can predate the latest analysis. Prefer its returned grid immediately.
    if (options.dynamicMap === undefined) return available;
    const other = available.filter(map => map.kind !== "dynamic_ir_drop");
    return options.dynamicMap ? [...other, options.dynamicMap] : other;
  }, [data, options.dynamicMap]);
  useEffect(() => {
    if (options.dynamicFocus?.projectId === projectId) choose("dynamic_ir_drop");
  }, [options.dynamicFocus, projectId]);
  const heatmap = mapIndex === "dynamic_ir_drop" ? heatmaps.find(map => map.kind === mapIndex)
    : mapIndex === "" ? undefined : heatmaps[Number(mapIndex)];
  const filtered = useMemo(() => markers.filter(m => !hidden.includes(m.kind)), [markers, hidden]);
  const visible = useMemo(() => path == null ? filtered :
    filtered.filter(m => m.kind !== "timing_path" || m.id === path), [filtered, path]);
  const scene = useMemo(() => ({ markers: show ? visible : [], heatmap, hit }), [show, visible, heatmap, hit]);
  const { activePdk, artifactPdk } = options;
  const overlayPdk = data?.markers.map(m => pathPdk(m.source_file)).find(Boolean) ?? options.overlayPdk;
  const mismatch = activePdk && ((artifactPdk && artifactPdk !== activePdk) ||
    (overlayPdk && overlayPdk !== activePdk));
  const controls = <section className="overlay-controls" aria-label="Signoff Overlays">
    {options.metadata && <span className="layout-metadata" title={options.metadata}>{options.metadata}</span>}
    <h3>Signoff Overlays <small className="push">{show ? visible.length : 0}/{markers.length}</small></h3>
    <small>Latest project artifacts</small>
    {mapIndex === "dynamic_ir_drop" && !options.powerLayout && <small className="amber overlay-pdk">
      Dynamic IR · Run layout unknown. Verify this layout matches the analyzed design.
    </small>}
    {mismatch && <small className="amber overlay-pdk">
      {artifactPdk && <span>Layout {artifactPdk} · </span>}
      {overlayPdk && <span>Overlays {overlayPdk} · </span>}Active PDK {activePdk}
    </small>}
    <label><input type="checkbox" checked={show} onChange={e => setShow(e.target.checked)} />Show markers</label>
    <div>{(Object.keys(kinds) as (keyof typeof kinds)[]).map(key =>
      <label key={key}><input type="checkbox" disabled={!show} checked={!hidden.includes(key)} onChange={e =>
        hide(e.target.checked ? hidden.filter(k => k !== key) : [...hidden, key])} />{kinds[key]}</label>)}</div>
    {path != null && <button className="purple" onClick={() => {
      isolate(undefined);
      setShow(true);
      hide(hidden.filter(k => k !== "timing_path"));
    }}>Show all paths</button>}
    <label>Heatmap<select value={mapIndex} onChange={e => choose(e.target.value)}>
      <option value="">None</option>
      {heatmaps.map((map, i) =>
        <option value={map.kind === "dynamic_ir_drop" ? map.kind : i} key={i}>{map.label || maps[map.kind]}</option>)}
    </select></label>
    <label title="Enable in both Layout views to compare different checkpoints">
      <input type="checkbox" checked={synced} disabled={typeof BroadcastChannel === "undefined"}
        onChange={e => setSynced(e.target.checked)} />Sync Camera
    </label>
    {synced && !linked && <small>Enable Sync Camera in a split or detached Layout view to sync</small>}
    {error && <small className="amber">Overlays unavailable · {error}</small>}
    {data?.warnings?.map((message, i) => <small className="amber" key={i}>{message}</small>)}
    <div className="marker-list">
      {!filtered.length && <small>{markers.length ? "All markers hidden" : "No signoff markers"}</small>}
      {filtered.map(marker => {
        const [a, b, c, d] = marker.bounds_um;
        return <div key={marker.id} className="marker-actions">
          <div className="diagnostics">
            <button title={marker.details || marker.label}
              aria-pressed={marker.kind === "timing_path" ? path === marker.id : undefined}
              onClick={() => {
                if (marker.kind === "timing_path") isolate(marker.id);
                setShow(true);
                focus(marker);
              }}>
              <span className={marker.severity === "error" ? "red" : "amber"}>
                {marker.kind === "macro_boundary" ? "Macro" : kinds[marker.kind]}
              </span>{marker.label}
              <code>{((a + c) / 2).toFixed(2)}, {((b + d) / 2).toFixed(2)} µm</code>
            </button>
          </div>
          {marker.kind !== "macro_boundary" && <button title={"View " + marker.label + " in 3D"}
            aria-label={"3D · " + marker.label} onClick={() => jump3d(marker)}>3D</button>}
        </div>;
      })}
    </div>
  </section>;
  return { controls, scene, markers, heatmaps };
}
