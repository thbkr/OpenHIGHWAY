import { memo, useEffect, useEffectEvent, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Box, Download, Layers, ScanLine } from "lucide-react";
import type {
  Camera3d, LayoutHeatmap, LayoutInfo, LayoutStackInfo, Pick3dHit, Render3dOverlayBox,
  SignoffOverlayMarker, StackLayer3d, ViaPillar, ViaPillarResponse, Viewport3dRequest,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import {
  around, dragCamera, fitCamera, fullSlice, layerHint, presets, slice, violationTarget, zoomCamera,
  type Preset, type Target,
} from "./layout3dCamera";
import { AxisGizmo } from "./layout3dGizmo";
import { Splitter } from "./Splitter";
import { useCanvasSize, useLayout3dFrame } from "./useLayout3dFrame";

const kinds = { drc_violation: "DRC", antenna_violation: "Antenna", timing_path: "Timing" };
const cameras = Object.keys(presets) as Preset[];
const fmt = (n: number) => +n.toFixed(3);
const coord = (point: number[]) => point.map(fmt).join(", ") + " µm";
const mapKey = (h: LayoutHeatmap, i: number) => h.kind === "dynamic_ir_drop" ? h.kind : String(i);
const mapNames = { ir_drop: "IR Drop", dynamic_ir_drop: "Dynamic IR Drop", density: "Density", congestion: "Congestion" };
const pdkNames: Record<string, string> = {
  sky130: "SKY130", "ihp-sg13g2": "IHP SG13G2", gf180: "GF180MCU", asap7: "ASAP7", nangate45: "Nangate45",
};

function PickCard({ hit, clear }: { hit: Pick3dHit; clear: () => void }) {
  return <section className="picked-element" aria-live="polite">
    <h3>Picked Element <button className="push" onClick={clear}>Clear</button></h3>
    <strong>{hit.layer_name} {hit.gds_layer != null && `(${hit.gds_layer}/${hit.gds_datatype ?? 0})`}</strong>
    <span>{hit.material ?? hit.kind} · Z {fmt(hit.z_min_um)}–{fmt(hit.z_max_um)} µm</span>
    <span>XY {coord(hit.bounds_um.slice(0,2))} → {coord(hit.bounds_um.slice(2))}</span>
    <span>Hit {coord(hit.hit_point_um)}</span>
    {hit.overlay_id && <span>Overlay {hit.overlay_id}</span>}
    {hit.instance_name && <span>Instance {hit.instance_name} {hit.cell_type}</span>}
    {!!hit.nets?.length && <span>Nets {hit.nets.join(", ")}</span>}
  </section>;
}

const via = (l: StackLayer3d) => ["via", "contact"].includes(l.material) || l.category === "via";
const groups = {
  All: () => true,
  "Metals + Vias": (l: StackLayer3d) => l.material === "metal" || via(l),
  "Vias Only": via,
  Devices: (l: StackLayer3d) => l.category === "device" || ["well", "poly", "diffusion"].includes(l.material),
};
const Legend = memo(function Legend({ stack, hidden, hide }: {
  stack: LayoutStackInfo; hidden: Set<StackLayer3d>; hide: (next: Set<StackLayer3d>) => void;
}) {
  const pdk = stack.pdk?.toLowerCase() ?? "";
  const family = stack.stack_source === "generic_inferred" ? undefined : Object.keys(pdkNames).find(key => pdk.startsWith(key));
  return <section>
    <h3><Layers /> Metal Stack</h3>
    <div className="stack-row"><b>{family ? pdkNames[family] : "Generic"}</b>{fmt(stack.total_height_um)} µm</div>
    <div className="stack-row">{Object.entries(groups).map(([name, matches]) => {
      const excluded = stack.layers.filter(l => !matches(l));
      return <button key={name} disabled={excluded.length === stack.layers.length}
        aria-pressed={excluded.length === hidden.size && excluded.every(l => hidden.has(l))}
        onClick={() => hide(new Set(excluded))}>{name}</button>;
    })}</div>
    {[...stack.layers].sort((a,b) => b.stack_order - a.stack_order).map(l =>
      <label className="stack-layer" key={l.gds_layer + "/" + l.gds_datatype}>
        <input type="checkbox" checked={!hidden.has(l)} disabled={!hidden.has(l) && hidden.size === stack.layers.length - 1}
          onChange={() => {
            const next = new Set(hidden);
            if (next.has(l)) next.delete(l); else next.add(l);
            hide(next);
          }} />
        <i style={{ background: l.color_hex }} />
        <span>{l.name} ({l.gds_layer}/{l.gds_datatype})
          <small>{fmt(l.z_min_um)}–{fmt(l.z_max_um)} µm · {fmt(l.thickness_um)} µm thick</small></span>
      </label>)}
  </section>;
});

type Props = {
  client: OpenHighwayClient; info: LayoutInfo; projectId: string; markers: SignoffOverlayMarker[];
  heatmaps: LayoutHeatmap[]; target: Target; aim: (target: Target) => void; modes: ReactNode;
};

// Keep large inspector lists out of camera updates during pointer gestures.
type JumpProps = { selected?: string; die: LayoutInfo["bounds_um"]; aim: Props["aim"] };
const PillarList = memo(function PillarList({ pillars, selected, aim, die }: JumpProps & { pillars: ViaPillar[] }) {
  return <div className="stack-list">{pillars.map(p => <button key={p.id} aria-pressed={selected === p.id}
    onClick={() => aim({ roi: around(p.center_um, 8, die), pillarId: p.id })}>
    {p.id} · {p.bottom_metal ?? p.via_layers[0]} → {p.top_metal ?? p.via_layers.at(-1)}
    <small>{p.stack_depth} levels · {p.cut_counts.join(" · ")}</small>
    {p.single_cut_risk && <b className="amber">Single-cut</b>}
  </button>)}</div>;
});

const MarkerList = memo(function MarkerList({ markers, selected, aim, die }: JumpProps & { markers: SignoffOverlayMarker[] }) {
  return <div className="stack-list">{markers.map(m => <button key={m.id} title={m.details ?? m.label}
    aria-pressed={selected === m.id} onClick={() => aim(violationTarget(m, die))}>
    <span className={m.severity === "error" ? "red" : "amber"}>{m.kind !== "macro_boundary" && kinds[m.kind]}</span> {m.label}
  </button>)}</div>;
});

export function Layout3DViewer({ client, info, projectId, markers, heatmaps, target, aim, modes }: Props) {
  const { document_id, bounds_um: die } = info;
  const canvas = useRef<HTMLCanvasElement>(null);
  const inspector = useRef<HTMLDivElement>(null);
  const size = useCanvasSize(canvas);
  const [stack, setStack] = useState<LayoutStackInfo>();
  const [stackError, failStack] = useState("");
  const [manual, setCamera] = useState<Camera3d>();
  const [preset, setPreset] = useState<Preset>("Iso");
  const [ortho, setOrtho] = useState(false);
  const [z, setZ] = useState(6);
  const [explode, setExplode] = useState(0);
  const [xray, setXray] = useState(false);
  const [substrate, setSubstrate] = useState(true);
  const [clip, setClip] = useState(fullSlice);
  const [hidden, hide] = useState(new Set<StackLayer3d>());
  const [hit, select] = useState<Pick3dHit>();
  const [report, setReport] = useState<ViaPillarResponse>();
  const [scanning, setScanning] = useState(false);
  const [highlight, setHighlight] = useState(false);
  const [riskOnly, setRiskOnly] = useState(false);
  const [show, setShow] = useState(true);
  const [filters, setFilters] = useState({ drc_violation: true, antenna_violation: true, timing_path: false });
  const [map, setMap] = useState("");
  const scanTarget = useRef(target);
  const [notice, notify] = useState("");
  const [saving, setSaving] = useState(false);
  const sequence = useRef(0);
  useEffect(() => {
    let active = true;
    client.getLayoutStack(document_id).then(result => {
      if (active && result.document_id === document_id) setStack(result);
    }, e => { if (active) failStack(String(e)); });
    return () => { active = false; };
  }, [client, document_id]);
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => notify(""), 4000);
    return () => clearTimeout(timer);
  }, [notice]);
  useLayoutEffect(() => {
    sequence.current++;
    scanTarget.current = target;
    select(undefined);
    setCamera(undefined);
    setPreset("Iso");
    setClip(fullSlice);
    const marker = target.marker;
    if (marker) {
      setShow(true);
      if (marker.kind !== "macro_boundary") {
        const kind = marker.kind;
        setFilters(old => old[kind] ? old : { ...old, [kind]: true });
      }
    }
  }, [target]);

  const roi = target.roi ?? die;
  const camera = useMemo<Camera3d>(() => {
    const projection = ortho ? "orthographic" : "perspective";
    if (manual) return { ...manual, projection };
    const height = stack?.total_height_um ?? 1, n = stack?.layers.length ?? 1;
    const exploded = height + explode * Math.max(.25, height / Math.max(1,n)) * Math.max(0,n - 1);
    return fitCamera(roi, exploded, z, size.width_px / size.height_px || 1, preset, projection);
  }, [roi, manual, stack, z, explode, size, preset, ortho]);
  const visible_layers = useMemo<[number, number][]>(() => !hidden.size || !stack ? [] :
    stack.layers.filter(l => !hidden.has(l)).map(l => [l.gds_layer, l.gds_datatype]), [stack, hidden]);
  const filtered = useMemo(() => markers.filter(m => m.kind !== "macro_boundary" && filters[m.kind]), [markers, filters]);
  const pillars = useMemo(() => report?.pillars.filter(p => !riskOnly || p.single_cut_risk) ?? [], [report, riskOnly]);
  const overlay_boxes = useMemo(() => {
    const boxes: Render3dOverlayBox[] = [];
    if (show && stack) for (const m of filtered) {
      boxes.push({ id: m.id, kind: m.kind, bounds_um: m.bounds_um, layer_hint: layerHint(m, stack.layers),
        color_hex: target.marker?.id === m.id ? "#fff46b" : m.kind === "timing_path" ? "#45efff" :
          m.kind === "antenna_violation" ? "#ffae48" : "#ff536a" });
    }
    const cell = target.marker?.kind === "macro_boundary" ? target.marker : undefined;
    if (cell) boxes.push({ id: cell.id, kind: "inspect_hit", bounds_um: cell.bounds_um, color_hex: "#fff46b" });
    for (const p of pillars) if (highlight || target.pillarId === p.id)
      boxes.push({ id: p.id, kind: "via_pillar", bounds_um: p.bounds_um, z_min_um: p.z_min_um, z_max_um: p.z_max_um,
        color_hex: target.pillarId === p.id ? "#45efff" : p.single_cut_risk ? "#ffb940" : "#66ffa8" });
    if (hit) boxes.push({ id: "picked", kind: "inspect_hit", bounds_um: hit.bounds_um, layer_hint: hit.layer_name,
      z_min_um: hit.z_min_um, z_max_um: hit.z_max_um, color_hex: "#ffffff" });
    return boxes;
  }, [stack, show, filtered, pillars, highlight, target, hit]);
  const heatmap = heatmaps.find((h, i) => mapKey(h, i) === map);
  const viewport = useMemo<Viewport3dRequest | undefined>(() => stack && size.width_px && size.height_px ? {
    document_id, ...size, camera, roi_bounds_um: target.roi, z_scale: z, explode_factor: explode, visible_layers,
    show_substrate: substrate, dim_non_vias: xray, clip, overlay_boxes, heatmap, interactive: false,
  } : undefined, [stack, size, document_id, camera, target, z, explode, visible_layers, substrate, xray, clip, overlay_boxes, heatmap]);
  const { displayed, error, interact, settle, hold } = useLayout3dFrame(client, canvas, viewport,
    target.marker || target.pillarId ? target : undefined);

  function snap(name: Preset) {
    setPreset(name);
    setCamera(undefined);
    canvas.current?.focus();
  }
  const drag = useRef<{ x: number; y: number; start: Camera3d; pan: boolean; moved: boolean }>(undefined);
  const zoom = useEffectEvent((delta: number) => {
    interact();
    setCamera(prev => zoomCamera(prev ?? camera, delta, die));
  });
  useEffect(() => {
    const node = canvas.current!;
    function wheel(e: WheelEvent) {
      e.preventDefault();
      zoom(e.deltaY);
    }
    node.addEventListener("wheel", wheel, { passive: false });
    return () => node.removeEventListener("wheel", wheel);
  }, []);

  async function pick(x: number, y: number) {
    const frame = displayed.current;
    if (!frame) return;
    const id = ++sequence.current;
    const rect = canvas.current!.getBoundingClientRect();
    try {
      // The previous selection must never intercept the next ray.
      const viewport = { ...frame, overlay_boxes: frame.overlay_boxes?.filter(o => o.kind !== "inspect_hit") };
      const response = await client.pickLayout3d({ viewport, x_px: (x - rect.left) * frame.width_px / rect.width,
        y_px: (y - rect.top) * frame.height_px / rect.height, project_id: projectId });
      if (id !== sequence.current || response.document_id !== document_id || !inspector.current) return;
      select(response.hit ?? undefined);
      if (response.hit) inspector.current.scrollTop = 0;
      else notify("No visible element here");
    } catch (e) { if (id === sequence.current) notify(String(e)); }
  }
  async function scan() {
    setScanning(true);
    try {
      const result = await client.analyzeViaPillars({ document_id, roi_bounds_um: target.roi });
      if (scanTarget.current === target && result.document_id === document_id) setReport(result);
    } catch (e) { notify(String(e)); }
    finally { setScanning(false); }
  }
  async function save() {
    if (!viewport) return;
    setSaving(true);
    try {
      const result = await client.exportLayout3dPng(viewport, info.top_cell + "-3d.png");
      notify(result.saved ? (client.mode === "mock" ? "Simulated PNG export" : "PNG exported") +
        (result.path ? " · " + result.path : "") : "Export cancelled");
    } catch (e) { notify(String(e)); }
    finally { setSaving(false); }
  }
  const slider = { onPointerDown: hold, onPointerUp: settle, onPointerCancel: settle, onLostPointerCapture: settle };
  return <>
    <div className="stack-view" tabIndex={0} aria-label="3D Stack Viewer" role="region" onKeyDown={e => {
      if (e.ctrlKey || e.metaKey || e.altKey || (e.target as Element).matches("input, select")) return;
      const key = e.key.toLowerCase();
      if (/^[1-5]$/.test(key)) snap(cameras[+key - 1]);
      else if (key === "x") setXray(!xray);
      else if (key === "p") setOrtho(!ortho);
      else if (key === "0" || key === "f") snap(preset);
      else return;
      e.preventDefault();
      e.stopPropagation();
    }}>
      <div className="strip stack-tools">
        {modes}
        <div className="stack-row">{cameras.map((name, i) =>
          <button key={name} title={name + " (" + (i+1) + ")"} aria-pressed={!manual && preset === name}
            onClick={() => snap(name)}>{name}</button>)}</div>
        <button title="Projection (P)" aria-pressed={ortho} onClick={() => setOrtho(!ortho)}>{ortho ? "Ortho" : "Persp"}</button>
        <button onClick={() => snap(preset)} title="Fit (F)">Fit</button>
        {target.roi && <button className="cyan" onClick={() => aim({})}>Full Die</button>}
        <label>Z-Scale<input type="range" aria-label="Z-Scale" min="1" max="20" value={z} {...slider}
          onChange={e => { interact(); setZ(+e.target.value); }} /><output>{z}×</output></label>
        <label>Explode<input type="range" aria-label="Explode" min="0" max="200" value={Math.round(explode*100)} {...slider}
          onChange={e => { interact(); setExplode(+e.target.value / 100); }} /><output>{Math.round(explode*100)}%</output></label>
        <div className="stack-row">
          <button aria-pressed={xray} onClick={() => setXray(!xray)}>X-Ray Vias</button>
          <button aria-pressed={substrate} onClick={() => setSubstrate(!substrate)}>Substrate</button>
          <button disabled={saving || !viewport} onClick={save}><Download /> Export PNG</button>
        </div>
      </div>
      <div className="stack-stage">
        <canvas ref={canvas} tabIndex={0} aria-label="3D layout" title="Click to pick · Drag to orbit · Shift-drag to pan · Scroll to zoom"
          onContextMenu={e => e.preventDefault()}
          onPointerDown={e => {
            if (e.button !== 0 && e.button !== 2 || e.ctrlKey || e.altKey || e.metaKey || !e.isPrimary) return;
            e.currentTarget.focus();
            e.currentTarget.setPointerCapture(e.pointerId);
            drag.current = { x: e.clientX, y: e.clientY, pan: e.button === 2 || e.shiftKey, start: camera, moved: false };
            hold();
          }}
          onPointerMove={e => {
            const d = drag.current;
            if (!d || !e.isPrimary) return;
            const dx = e.clientX - d.x, dy = e.clientY - d.y;
            if (!d.moved && Math.hypot(dx,dy) <= 4) return;
            d.moved = true;
            interact();
            setCamera(dragCamera(d.start, dx, dy, d.pan, e.currentTarget.clientHeight));
          }}
          onPointerUp={e => {
            const d = drag.current;
            if (d && !d.pan && !d.moved && Math.hypot(e.clientX-d.x, e.clientY-d.y) <= 4) void pick(e.clientX, e.clientY);
            drag.current = undefined;
            settle();
          }}
          onLostPointerCapture={() => { drag.current = undefined; settle(); }} />
        <AxisGizmo camera={camera} snap={snap} />
        <code className="stack-hud">Z {z}× · {target.roi ? "ROI" : "Die"} {fmt(roi[2]-roi[0])}×{fmt(roi[3]-roi[1])} µm</code>
        {!stack && !stackError && <span className="frame-note">Loading physical stack…</span>}
        {(error || stackError) && <span className="stack-toast red" role="alert">{stackError || error}</span>}
        {notice && <span className="stack-toast" role="status">{notice}</span>}
      </div>
    </div>
    <Splitter pane="layers" />
    <div className="layers stack-inspector" ref={inspector}>
      {hit && <PickCard hit={hit} clear={() => select(undefined)} />}
      <section>
        <h3><ScanLine /> Cross-Section</h3>
        {(["x","y","z"] as const).map(axis => <div className="slice-row" key={axis}>
          <strong>{axis.toUpperCase()}</strong>
          {(["min","max"] as const).map(side => {
            const value = Math.round(clip[`${axis}_${side}_frac`] * 100);
            return <label key={side}>{side} {value}%<input type="range" min="0" max="100" value={value}
              aria-label={axis.toUpperCase() + " " + side} {...slider}
              onChange={e => { interact(); setClip(slice(clip, axis, side, +e.target.value)); }} /></label>;
          })}
        </div>)}
        <button onClick={() => setClip(fullSlice)}>Reset Slice</button>
      </section>
      <section>
        <h3><Box /> Via Pillars</h3>
        <button disabled={scanning} onClick={scan}>Scan Via Pillars</button>
        {report && <>
          <div className="stack-row"><b>{report.total_pillars_found} pillars</b><b>Max depth {report.max_stack_depth}</b>
            {report.single_cut_pillar_count > 0 && <b className="amber">Single-cut risks {report.single_cut_pillar_count}</b>}</div>
          <small title={"XY " + coord(report.analyzed_bounds_um)}>{report.total_via_shapes_scanned} cuts scanned{report.truncated && " · truncated"}</small>
          {report.warnings?.map(w => <small key={w} className="amber">{w}</small>)}
          <label><input type="checkbox" checked={highlight} onChange={e => setHighlight(e.target.checked)} />Highlight Pillars</label>
          <label><input type="checkbox" checked={riskOnly} onChange={e => setRiskOnly(e.target.checked)} />Single-cut only</label>
          <PillarList pillars={pillars} selected={target.pillarId} aim={aim} die={die} />
        </>}
      </section>
      <section>
        <h3>3D Signoff</h3>
        <label>3D Floor Heatmap<select value={map} onChange={e => setMap(e.target.value)}>
          <option value="">None</option>
          {heatmaps.map((h, i) => <option key={i} value={mapKey(h, i)}>{h.label || mapNames[h.kind]}</option>)}
        </select></label>
        {heatmap && <small>{fmt(heatmap.min_value)} – {fmt(heatmap.max_value)} {heatmap.unit}</small>}
        <label><input type="checkbox" checked={show} onChange={e => setShow(e.target.checked)} />Show 3D Markers</label>
        <div className="stack-row">{(Object.keys(kinds) as (keyof typeof kinds)[]).map(k =>
          <label key={k}><input type="checkbox" checked={filters[k]} disabled={!show}
            onChange={e => setFilters({ ...filters, [k]: e.target.checked })} />{kinds[k]}</label>)}</div>
        <MarkerList markers={filtered} selected={target.marker?.id} aim={aim} die={die} />
      </section>
      {stack && <Legend stack={stack} hidden={hidden} hide={hide} />}
    </div>
  </>;
}
