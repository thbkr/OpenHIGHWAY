import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ProjectManifest, WaveformInfo, WaveformOverlayResponse } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { cameraFor, clampRange, zoom } from "./waveformModel";
import { type overlaySession, overlayDefault, cornerColor, cornerArtifacts, cursorValue, drawOverlay, fmt, left, phaseId, right } from "./overlayModel";

type Props = {
  session: ReturnType<typeof overlaySession>;
  client: OpenHighwayClient; projectId: string; files: ReturnType<typeof cornerArtifacts>; bode: boolean;
};

export default function CornerOverlay({ session, client, projectId, files, bode, path, project }: Props & { path: string; project: ProjectManifest }) {
  const [choice, choose] = useState(session.analysis ?? files.find(f => f.path === path)?.analysis);
  const kinds = [...new Set(files.map(f => f.analysis))];
  const preferred = kinds.includes("tran") ? "tran" : kinds[0];
  const kind = bode ? "ac" : choice && kinds.includes(choice) ? choice : preferred;
  const corners = useMemo(() => files.filter(f => f.analysis === kind), [files, kind]);
  const [info, describe] = useState<WaveformInfo>();
  const [error, fail] = useState("");
  const [signal, select] = useState("");
  useEffect(() => {
    let active = true;
    describe(undefined);
    fail("");
    client.describeWaveform(corners[0].path).then(data => {
      if (active) describe(data);
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, corners]);
  const signals = info?.signals.filter(s => s.domain === "analog" && (!bode ||
    (s.id.includes(".db(") && info.signals.some(p => p.id === phaseId(s.id))))) ?? [];
  const id = signals.find(s => s.id === signal)?.id ?? overlayDefault(project, kind, signals) ?? signals[0]?.id;
  return <div className="ade ade-overlay">
    <div className="ade-row">
      <select aria-label="Overlay analysis" value={kind} disabled={bode} onChange={e => { select(""); session.analysis = e.target.value; choose(e.target.value); }}>
        {kinds.map(k => <option key={k} value={k}>{k.toUpperCase()}</option>)}
      </select>
      {id && <select aria-label="Overlay signal" value={id} onChange={e => select(e.target.value)}>
        {signals.map(s => <option key={s.id}>{s.id}</option>)}
      </select>}
      {info && <small>{info.x_axis_label} ({info.x_unit}) {(bode || info.x_is_log) && "· log"}</small>}
    </div>
    {error ? <div className="ade-warning">{error}</div> : !info ? <small>Opening traces…</small> : !id ?
      <small>{bode ? "No paired dB and phase signals." : "No analog signals."}</small> :
      <OverlayPlot key={kind + id} kind={kind} {...{ session, client, projectId, bode, id, info }} files={corners} />}
  </div>;
}

function OverlayPlot({ session, kind, client, projectId, files, bode, id, info }: Props & { kind: string; id: string; info: WaveformInfo }) {
  const [hidden, hide] = useState<string[]>([]);
  const [response, display] = useState<{ data: WaveformOverlayResponse; positions: number[] }>();
  const data = response?.data;
  const [error, fail] = useState("");
  const [size, resize] = useState({ width: 0, height: 0 });
  const { width } = size;
  const canvas = useRef<HTMLCanvasElement>(null);
  const ids = useMemo(() => bode ? [id, phaseId(id)] : [id], [bode, id]);
  const colors = useMemo(() => new Map(files.map(f => [f.path, cornerColor(f.label)] as const)
    .filter(([path]) => !hidden.includes(path))), [files, hidden]);
  const sources = useMemo(() => files.flatMap(({ label, path }) => colors.has(path) ?
    ids.map(signal_id => ({ label, path, signal_id })) : []), [files, colors, ids]);
  const axis = useMemo(() => ({ ...info, x_bounds: data?.x_bounds ?? info.x_bounds,
    x_is_log: bode || (data?.x_is_log ?? info.x_is_log) }), [info, data, bode]);
  const cursorKey = JSON.stringify([bode, kind, info.x_bounds, info.x_unit]);
  const [camera, move] = useState(() => {
    const initial = cameraFor(axis);
    return { ...initial, cursors: session.positions.get(cursorKey) ?? initial.cursors };
  });
  const [fit, setFit] = useState(true);
  const drag = useRef<{ x: number; start: number; moved: boolean } | null>(null);
  const range = fit ? undefined : camera.range;
  const log = axis.x_is_log;
  // cameraFor and pointer-up already convert log coordinates to Hz.
  const cursor_x = camera.cursors;
  useEffect(() => {
    if (!width) return;
    let active = true;
    const timer = setTimeout(() => {
      const x_range: [number, number] | undefined = log && range ? [Math.exp(range[0]), Math.exp(range[1])] : range;
      client.queryWaveformOverlay({ project_id: projectId, sources, max_buckets: Math.min(4096, Math.max(64, width)), x_range, cursor_x })
        .then(result => {
          if (!active) return;
          if ((log && result.x_bounds[0] <= 0) || result.x_bounds[1] <= result.x_bounds[0])
            throw new Error("Invalid overlay axis range.");
          display({ data: result, positions: cursor_x });
          fail("");
          if (fit) move(c => ({ ...c, range: cameraFor({ ...info, x_is_log: log, x_bounds: result.x_bounds }).range }));
        }).catch(e => { if (active) fail(String(e)); });
    }, 65);
    return () => { active = false; clearTimeout(timer); };
  }, [client, info, projectId, sources, width, range, log, fit, cursor_x]);

  useLayoutEffect(() => {
    const view = canvas.current!;
    const observer = new ResizeObserver(() => resize({ width: view.clientWidth, height: view.clientHeight }));
    observer.observe(view);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(() => {
    if (data) drawOverlay(canvas.current!, data, camera, ids, colors);
  }, [data, camera, ids, colors, size]);

  function fraction(view: HTMLCanvasElement, x: number) {
    return Math.min(1, Math.max(0, (x - view.getBoundingClientRect().left - left) / (view.clientWidth - left - right)));
  }
  useEffect(() => {
    const view = canvas.current!;
    function wheel(e: WheelEvent) {
      e.preventDefault();
      const f = fraction(view, e.clientX);
      setFit(false);
      move(c => {
        const [a, b] = c.range;
        const span = (b - a) * Math.exp(Math.max(-1, Math.min(1, e.deltaY * .002)));
        return { ...c, range: clampRange(axis, a + (b - a - span) * f, span) };
      });
    }
    view.addEventListener("wheel", wheel, { passive: false });
    return () => view.removeEventListener("wheel", wheel);
  }, [axis]);

  const [a, b] = camera.range;
  return <>
    <div className="ade-row">
      {files.map(({ label, path }) => <button key={path} style={{ color: cornerColor(label) }}
        aria-pressed={colors.has(path)} disabled={colors.size === 1 && colors.has(path)}
        onClick={() => hide(colors.has(path) ? [...hidden, path] : hidden.filter(p => p !== path))}>
        {colors.has(path) ? "●" : "○"} {label}
      </button>)}
      {(["in", "out", "fit"] as const).map((cmd, i) => <button key={cmd} aria-label={"Overlay zoom " + cmd}
        onClick={() => { setFit(cmd === "fit"); move({ ...camera, range: zoom(axis, camera, cmd) }); }}>{["+", "−", "Fit"][i]}</button>)}
    </div>
    {error && <div role="alert" className="ade-warning">{error}</div>}
    <canvas className="ade-plot" ref={canvas} aria-label={bode ? "Magnitude (dB) and Phase (°)" : "Corner traces"}
      onPointerDown={e => {
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX, start: a, moved: false };
      }}
      onPointerMove={e => {
        const d = drag.current;
        if (!d || (!d.moved && Math.abs(d.x - e.clientX) < 3)) return;
        d.moved = true;
        const shift = (d.x - e.clientX) * (b - a) / (e.currentTarget.clientWidth - left - right);
        setFit(false);
        move({ ...camera, range: clampRange(axis, d.start + shift, b - a) });
      }}
      onLostPointerCapture={() => { drag.current = null; }}
      onPointerUp={e => {
        if (!drag.current || drag.current.moved) return;
        const v = a + (b - a) * fraction(e.currentTarget, e.clientX);
        const cursors: [number, number] = [...camera.cursors];
        cursors[e.shiftKey || camera.secondary ? 1 : 0] = log ? Math.exp(v) : v;
        session.positions.set(cursorKey, cursors);
        move({ ...camera, cursors });
      }} />
    <div className="ade-row">
      {camera.cursors.map((v, i) => <button key={i} aria-pressed={camera.secondary === !!i} onClick={() => move({ ...camera, secondary: !!i })}>
        {i ? "B" : "A"} · {fmt(v)} {axis.x_unit}</button>)}
      <small>Click to set cursor · Shift-click B · Drag to pan · Wheel to zoom</small>
    </div>
    {data && !error && <div className="table-wrap">
      <table aria-label="Corner readings"><thead><tr><th>Corner</th>
        {bode && <><th>UGBW (Hz)</th><th>PM (°)</th><th>GM (dB)</th></>}
        {ids.map((key, i) => <ReadoutHeaders key={key} unit={bode ? i ? "°" : "dB" : data.traces[0]?.unit} />)}
      </tr></thead><tbody>
        {files.filter(f => colors.has(f.path)).map(({ path, label }) => {
          const traces = ids.map(key => data.traces.find(t => t.path === path && t.signal_id === key));
          const m = traces[0]?.bode_markers;
          return <tr key={path}><td data-label="Corner" style={{ color: colors.get(path) }}>{label}</td>
            {bode && <><td data-label="UGBW (Hz)">{fmt(m?.ugbw_hz)}</td><td data-label="PM (°)">{fmt(m?.phase_margin_deg)}</td><td data-label="GM (dB)">{fmt(m?.gain_margin_db)}</td></>}
            {traces.flatMap((trace, j) => camera.cursors.map((v, i) =>
              <td key={j * 2 + i} data-label={(i ? "B " : "A ") + (trace?.unit ?? "")}>
                {trace && response.positions[i] === v ? cursorValue(trace, v, data.x_range, i) : "—"}
              </td>))}
          </tr>;
        })}
      </tbody></table>
    </div>}
  </>;
}

function ReadoutHeaders({ unit }: { unit?: string | null }) {
  return <><th>A {unit}</th><th>B {unit}</th></>;
}
