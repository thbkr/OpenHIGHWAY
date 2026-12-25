import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  LayoutInspectHit, LayoutInspectRequest, LayoutSignoffOverlays, OverlayKind, SignoffOverlayMarker,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export type Camera = { x: number; y: number; zoom: number };
export type ViewOptions = {
  projectId: string;
  focus?: SignoffOverlayMarker;
  synced: boolean;
  setSynced: (enabled: boolean) => void;
};

export function useCamera(initial: Camera, { synced, projectId }: ViewOptions) {
  const [camera, setCamera] = useState(initial);
  const current = useRef(camera);
  const remote = useRef<Camera | undefined>(undefined);
  const channel = useRef<BroadcastChannel | null>(null);
  useEffect(() => {
    if (!synced || typeof BroadcastChannel === "undefined") return;
    const port = new BroadcastChannel("openhighway-camera:" + projectId);
    channel.current = port;
    port.onmessage = ({ data }: MessageEvent<Camera | "join">) => {
      if (data === "join") return port.postMessage(current.current);
      if (!data || ![data.x, data.y, data.zoom].every(Number.isFinite) || data.zoom < .25 || data.zoom > 128) return;
      const { x, y, zoom } = current.current;
      if (x === data.x && y === data.y && zoom === data.zoom) return;
      // Remote updates never go through move, so two synced viewers cannot echo one another.
      current.current = remote.current = data;
      setCamera(data);
    };
    port.postMessage("join");
    return () => { port.close(); channel.current = null; };
  }, [synced, projectId]);
  const move = useCallback((next: Camera) => {
    current.current = next;
    setCamera(next);
    channel.current?.postMessage(next);
  }, []);
  return { camera, move, remoteCamera: remote.current };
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
const maps = { ir_drop: "IR Drop", congestion: "Congestion", density: "Density" };

export function useSignoff(client: OpenHighwayClient, options: ViewOptions, fallback: SignoffOverlayMarker[],
  hit: LayoutInspectHit | undefined, focus: (marker: SignoffOverlayMarker) => void) {
  const { projectId, synced, setSynced } = options;
  const { data, error } = useOverlays(client, projectId);
  const [hidden, hide] = useState<OverlayKind[]>([]);
  const [show, setShow] = useState(true);
  const [kind, choose] = useState("");
  const markers = data?.markers.length ? data.markers : fallback;
  const heatmap = data?.heatmaps?.find(m => m.kind === kind);
  const filtered = useMemo(() => markers.filter(m => !hidden.includes(m.kind)), [markers, hidden]);
  const scene = useMemo(() => ({ markers: show ? filtered : [], heatmap, hit }), [show, filtered, heatmap, hit]);
  const controls = <section className="overlay-controls" aria-label="Signoff Overlays">
    <h3>Signoff Overlays <small className="push">{show ? filtered.length : 0}/{markers.length}</small></h3>
    <small>Latest project artifacts</small>
    <label><input type="checkbox" checked={show} onChange={e => setShow(e.target.checked)} />Show markers</label>
    <div>{(Object.keys(kinds) as (keyof typeof kinds)[]).map(key =>
      <label key={key}><input type="checkbox" disabled={!show} checked={!hidden.includes(key)} onChange={e =>
        hide(e.target.checked ? hidden.filter(k => k !== key) : [...hidden, key])} />{kinds[key]}</label>)}</div>
    <label>Heatmap<select value={kind} onChange={e => choose(e.target.value)}>
      <option value="">None</option>
      {Object.entries(maps).map(([key, label]) =>
        <option value={key} key={key} disabled={!data?.heatmaps?.some(m => m.kind === key)}>{label}</option>)}
    </select></label>
    <label title="Enable in both Layout views to compare different checkpoints">
      <input type="checkbox" checked={synced} disabled={typeof BroadcastChannel === "undefined"}
        onChange={e => setSynced(e.target.checked)} />Sync Camera
    </label>
    {error && <small className="amber">Overlays unavailable · {error}</small>}
    {data?.warnings?.map((message, i) => <small className="amber" key={i}>{message}</small>)}
    <div className="diagnostics">
      {!filtered.length && <small>{markers.length ? "All markers hidden" : "No signoff markers"}</small>}
      {filtered.map(marker => {
        const [a, b, c, d] = marker.bounds_um;
        return <button key={marker.id} title={marker.details || marker.label} onClick={() => { setShow(true); focus(marker); }}>
          <span className={marker.severity === "error" ? "red" : "amber"}>
            {marker.kind === "macro_boundary" ? "Macro" : kinds[marker.kind]}
          </span>{marker.label}
          <code>{((a + c) / 2).toFixed(2)}, {((b + d) / 2).toFixed(2)} µm</code>
        </button>;
      })}
    </div>
  </section>;
  return { controls, scene };
}
