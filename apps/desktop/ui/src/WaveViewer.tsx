import { Splitter } from "./Splitter";
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp, ChevronDown, Maximize, Minus, Plus, X } from "lucide-react";
import type { EdgeDirection, WaveformInfo } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { surferFile } from "./viewerFiles";
import { formats, logicColor, measure, mountCanvas, rowHeight, ruler, type Format } from "./waveformCanvas";
import { cameraFor, hierarchy, initialSignals, jumpToEdge, zoom, type Scope } from "./waveformModel";

const SignalBrowser = memo(function SignalBrowser({ info, primary, ids, select }: {
  info: WaveformInfo; primary: string; ids: string[]; select: (ids: string[]) => void;
}) {
  const [hide, setHide] = useState(true);
  const [chosen, choose] = useState(primary);
  const [search, filter] = useState("");
  const { root, scopes } = useMemo(() => hierarchy(info.signals, hide), [info, hide]);
  const current = scopes.get(chosen) ?? scopes.get(primary) ?? root.values().next().value;
  const signals = current?.signals.filter(s => s.name.toLowerCase().includes(search.trim().toLowerCase())) ?? [];
  const selected = new Set(ids);
  function tree(children: Map<string, Scope>) {
    return [...children].map(([name, node]) => {
      const label = <button title={node.path} aria-pressed={node === current}
        onClick={() => { choose(node.path); filter(""); }}>{name || "(root)"}</button>;
      return node.children.size ? <details key={node.path} open={node.path === primary || primary.startsWith(node.path + ".")}>
        <summary><ChevronDown />{label}</summary>{tree(node.children)}
      </details> : <div className="scope-leaf" key={node.path}>{label}</div>;
    });
  }
  return <aside className="signal-tree">
    <section>
      <h3>Module Hierarchy</h3>
      <div className="scope-list">{tree(root)}</div>
    </section>
    <Splitter pane="hierarchy" />
    <section>
      <h3 title={current?.path}><span>Signals · {current?.path || "root"}</span>
        <button disabled={!signals.some(s => !selected.has(s.id))}
          onClick={() => select([...new Set([...ids, ...signals.map(s => s.id)])])}>Add All</button>
      </h3>
      <input type="search" aria-label="Find signals" placeholder="Find signals…" value={search} onChange={e => filter(e.target.value)} />
      <label><input type="checkbox" checked={hide} onChange={e => setHide(e.target.checked)} />Hide parameters/constants</label>
      <div className="signal-list">
        {signals.map(s => <label key={s.id} title={s.id}>
          <input type="checkbox" checked={selected.has(s.id)}
            onChange={e => select(e.target.checked ? [...ids, s.id] : ids.filter(id => id !== s.id))} />
          <span>{s.name}</span><small>{s.bit_width > 1 ? "[" + s.bit_width + "]" : s.unit}</small>
        </label>)}
        {!signals.length && <small>No matching signals in this scope.</small>}
      </div>
    </section>
  </aside>;
});

export function WaveViewer({ info, client, top, active, path }: {
  path: string;
  info: WaveformInfo; client: OpenHighwayClient; top: string; active: boolean;
}) {
  const { primary, ids: defaults } = useMemo(() => initialSignals(info.signals, top), [info, top]);
  const signals = useMemo(() => new Map(info.signals.map(s => [s.id, s])), [info]);
  const [ids, select] = useState(defaults);
  const [selected, highlight] = useState(defaults[0]);
  const current = ids.includes(selected) ? selected : ids[0];
  const [radix, setRadix] = useState(new Map<string, Format>());
  const [error, fail] = useState("");
  const [notice, notify] = useState("");
  const [seeking, seek] = useState(false);
  const [revision, reset] = useState(0);
  const camera = useRef(cameraFor(info));
  const previous = useRef(info);
  const [values, readout] = useState(() => measure(camera.current.cursors, info.x_unit));
  const [samples, setSamples] = useState(new Map<string, string[]>());
  const controller = useRef<ReturnType<typeof mountCanvas>>(undefined);
  const canvas = useRef<HTMLCanvasElement>(null);
  const scroll = useRef<HTMLDivElement>(null);
  const [windowRows, setRows] = useState({ first: 0, count: 20 });
  const first = Math.min(windowRows.first, Math.max(0, ids.length - 1));
  const visible = useMemo(() => ids.slice(first, first + windowRows.count), [ids, first, windowRows.count]);

  useLayoutEffect(() => {
    if (previous.current === info) return;
    const compatible = previous.current.x_is_log === info.x_is_log && previous.current.x_unit === info.x_unit;
    previous.current = info;
    camera.current = cameraFor(info, compatible ? camera.current : undefined);
    readout(measure(camera.current.cursors, info.x_unit));
    select(old => {
      const kept = old.filter(id => signals.has(id));
      return old.length && !kept.length ? defaults : kept;
    });
    setRadix(old => new Map([...old].filter(([id]) => signals.has(id))));
    setSamples(new Map());
    notify("");
  }, [info, signals, defaults]);

  useEffect(() => {
    const el = scroll.current!;
    function update() {
      const first = Math.max(0, Math.floor(el.scrollTop / rowHeight / 6) * 6 - 6);
      const count = Math.ceil(el.clientHeight / rowHeight) + 18;
      setRows(old => first === old.first && count === old.count ? old : { first, count });
    }
    const observer = new ResizeObserver(update);
    observer.observe(el);
    el.addEventListener("scroll", update);
    return () => { observer.disconnect(); el.removeEventListener("scroll", update); };
  }, []);

  useEffect(() => {
    if (!active || visible.some(id => !signals.has(id))) return;
    controller.current = mountCanvas(canvas.current!, client, info, visible, radix, camera.current, readout, fail,
      scroll.current!, first, setSamples, highlight);
    return () => {
      controller.current?.dispose();
      controller.current = undefined;
    };
  }, [active, client, info, visible, signals, first, radix, revision]);

  function move(index: number, step: number) {
    const next = [...ids];
    [next[index], next[index + step]] = [next[index + step], next[index]];
    select(next);
    highlight(next[index + step]);
  }
  const cam = camera.current;
  function changeZoom(command: Parameters<typeof zoom>[2]) {
    cam.range = zoom(info, cam, command);
    reset(n => n + 1);
  }
  const canSeek = signals.get(current)?.domain === "digital" && !seeking;
  async function edge(direction: EdgeDirection) {
    if (!canSeek) return;
    seek(true);
    notify("");
    const from_x = cam.cursors[cam.secondary ? 1 : 0];
    try {
      const result = await client.findWaveformEdge({ document_id: info.document_id, signal_id: current, from_x, direction });
      if (previous.current !== info) return;
      if (!result.found || result.x == null) return notify("No further transitions.");
      jumpToEdge(info, cam, result.x);
      setSamples(new Map());
      readout(measure(cam.cursors, info.x_unit));
      reset(n => n + 1);
    } catch (e) { notify(String(e)); }
    finally { seek(false); }
  }
  useLayoutEffect(() => {
    if (!active) return;
    function key(e: KeyboardEvent) {
      if (e.ctrlKey || e.altKey || e.metaKey || document.querySelector("dialog[open]") ||
        (e.target instanceof Element && e.target.closest("input,select,textarea,[contenteditable]"))) return;
      if (e.key === "[" || e.key === "]") { e.preventDefault(); void edge(e.key === "[" ? "prev" : "next"); }
    }
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  });
  return <>
    <div className="strip wave-controls">
      {["A", "B"].map((label, i) => <button key={label} aria-pressed={cam.secondary === !!i}
        onClick={() => { cam.secondary = !!i; controller.current?.updateCursors(); readout(measure(cam.cursors, info.x_unit)); }}>
        {label} {values[i]} {info.x_unit}
      </button>)}
      <code>{info.x_is_log ? "Δx" : "Δt"} {values[2]} {info.x_unit}</code>
      {!info.x_is_log && <code>1/Δt {values[3]}</code>}
      <button disabled={!canSeek} title={current + " · ["} onClick={() => edge("prev")}>← Prev Edge</button>
      <button disabled={!canSeek} title={current + " · ]"} onClick={() => edge("next")}>Next Edge →</button>
      <button className="push" aria-label="Zoom in" onClick={() => changeZoom("in")}><Plus /></button>
      <button aria-label="Zoom out" onClick={() => changeZoom("out")}><Minus /></button>
      <button disabled={cam.cursors[0] === cam.cursors[1]} onClick={() => changeZoom("ab")}>Zoom A–B</button>
      <button onClick={() => changeZoom("fit")}><Maximize />Fit</button>
      {surferFile(path) && <button onClick={async () => {
        notify("");
        try {
          const result = await client.openExternalViewer("surfer", path);
          if (!result.launched) notify("Surfer did not launch.");
        } catch (e) { notify(String(e)); }
      }}>Open in Surfer</button>}
    </div>
    {(error || notice) && <div className="error" role="alert">{error || notice}</div>}
    <div className="wave-grid">
      <SignalBrowser {...{ info, primary, ids, select }} />
      <Splitter pane="browser" />
      <div className="wave-scroll" ref={scroll}>
        <div className="wave-sheet" style={{ height: ruler + rowHeight * ids.length }}>
          <Splitter pane="gutter" />
          <div className="trace-sticky">
            <div className="wave-columns" style={{ height: ruler }}><b>Signal</b><b>@A</b><b>@B</b></div>
            <canvas ref={canvas} aria-label="Waveform traces" />
          </div>
          {visible.map((id, offset) => {
            const i = first + offset;
            const signal = signals.get(id);
            if (!signal) return null;
            return <div className="wave-columns trace-row" key={id} data-active={current === id}
              style={{ top: ruler + i * rowHeight, height: rowHeight }} onClick={() => highlight(id)}>
              <div>
                <button className="signal-name" aria-pressed={current === id} title={id}>{id}</button>
                <div className="trace-actions">
                  {signal.domain === "digital" && <select aria-label={"Radix " + id} value={radix.get(id) ?? "Hex"}
                    onChange={e => setRadix(new Map(radix).set(id, e.target.value as Format))}>
                    {formats.map(f => <option key={f}>{f}</option>)}
                  </select>}
                  <button aria-label={"Move up " + id} disabled={!i} onClick={() => move(i, -1)}><ArrowUp /></button>
                  <button aria-label={"Move down " + id} disabled={i === ids.length - 1} onClick={() => move(i, 1)}><ArrowDown /></button>
                  <button aria-label={"Remove " + id} onClick={e => {
                    e.stopPropagation(); select(ids.filter(x => x !== id));
                  }}><X /></button>
                </div>
              </div>
              {[0, 1].map(j => {
                const value = samples.get(id)?.[j] ?? "—";
                return <code key={j} title={value} style={{ color: logicColor(value, j ? "#dd9dff" : "#ffce70") }}>{value}</code>;
              })}
            </div>;
          })}
          {!ids.length && <p className="empty">Select signals to display.</p>}
        </div>
      </div>
    </div>
    <small className="wave-help">Trace · {info.x_axis_label} ({info.x_unit}) {info.x_is_log && "· log"} · Drag to pan · Ctrl/⌘ + wheel to zoom · Shift-click for B · [ / ] edges</small>
  </>;
}
