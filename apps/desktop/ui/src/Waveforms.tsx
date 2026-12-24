import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, Maximize, Play, RefreshCw } from "lucide-react";
import type { ProjectManifest, RtlSimulator, TestbenchInfo, WaveformArtifact, WaveformInfo, WaveformSignalInfo } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { formats, measure, mountCanvas, type Camera, type Format } from "./waveformCanvas";
import { isPackageOrHeader, pathKey, simulationErrors, simulationRequest } from "./hdl";
import { Modal } from "./Modal";

type Props = { client: OpenHighwayClient; project: ProjectManifest; locked: boolean };
const demo = "demo_waveform";

function Simulation({ client, project, locked, close, open }: Props & { close: () => void; open: (path: string) => void }) {
  const [files, setFiles] = useState<string[]>([]);
  const [benches, setBenches] = useState<TestbenchInfo[]>([]);
  const [loading, setLoading] = useState(true);
  const [recommended, setRecommended] = useState(false);
  const [design, setDesign] = useState(project.source_files);
  const [path, setPath] = useState("");
  const [top, setTop] = useState("");
  const [args, setArgs] = useState("");
  const [extras, setExtras] = useState<string[]>([]);
  const [simulator, select] = useState<RtlSimulator>("auto");
  const [busy, setBusy] = useState(false);
  const [message, report] = useState("");
  const bench = benches.find(tb => tb.path === path.trim());
  // Share a single ordered list between the checklist and request, including an empty override.
  const used = new Set([pathKey(path.trim())]);
  const unique = (paths: string[]) => paths.filter(file => {
    const key = pathKey(file);
    if (used.has(key)) return false;
    used.add(key);
    return true;
  });
  const suggested = bench?.recommended_sources ?? [];
  const suggestedHelpers = bench?.recommended_helpers ?? [];
  const order = recommended ? [...suggested, ...project.source_files] : [...project.source_files, ...suggested];
  const helperKeys = new Set(suggestedHelpers.map(pathKey));
  const rtl = unique(order.filter(f => !helperKeys.has(pathKey(f))));
  benches.forEach(tb => used.add(pathKey(tb.path)));
  const helpers = unique([...suggestedHelpers, ...(project.sim_files ?? []), ...files]);
  const request = simulationRequest(project, simulator, path, top, args, helpers.filter(f => extras.includes(f)),
    rtl.filter(f => design.includes(f)));
  const { topError, argsError } = simulationErrors(request);
  const invalid = topError || argsError;

  function chooseTestbench(file: string) {
    setPath(file);
    setTop("");
    setRecommended(false);
    setDesign(project.source_files);
    setExtras([]);
    report("");
  }

  function addArgument(file: string, name: string) {
    if (file !== path) chooseTestbench(file);
    const arg = "+" + name;
    if (!args.split(/\s+/).some(value => value.split("=")[0] === arg))
      setArgs([args.trim(), arg].filter(Boolean).join(" "));
  }

  useEffect(() => {
    let active = true;
    client.inspectTestbenches({ project }).then(({ testbenches }) => {
      if (!active) return;
      const ordered = [...testbenches].sort((a,b) => +a.is_legacy - +b.is_legacy ||
        +(b.target_dut === project.top_module) - +(a.target_dut === project.top_module));
      setBenches(ordered);
      setPath(prev => prev || ordered[0]?.path || "");
    }, e => { if (active) report(String(e)); }).finally(() => { if (active) setLoading(false); });
    client.listWorkspaceTree().then(entries => {
      if (active) setFiles(entries.filter(e => !e.is_dir && /\.s?v$/i.test(e.path)).map(e => e.path));
    }, () => { /* Manual paths and the inspector remain usable without a workspace listing. */ });
    return () => { active = false; };
  }, [client, project]);

  function checklist(label: string, paths: string[], checked: string[], update: (files: string[]) => void) {
    return paths.map(file => <label key={file}>
      <input type="checkbox" checked={checked.includes(file)}
        onChange={e => update(paths.filter(p => p === file ? e.target.checked : checked.includes(p)))} />
      <span><b>{label === "RTL" && isPackageOrHeader(file) ? "Package / header" : label}</b> {file}</span>
    </label>);
  }

  async function simulate() {
    if (invalid || !request.testbench_file || busy || locked || loading) return;
    setBusy(true);
    report("");
    try {
      const result = await client.runRtlSim(request);
      if (result.succeeded && result.waveform_path) open(result.waveform_path);
      else report([result.error || (result.succeeded ? "No waveform generated. Check $dumpfile and $dumpvars." : "Simulation failed."),
        result.stderr, result.stdout].filter(Boolean).join("\n"));
    } catch (e) {
      report(String(e));
    } finally {
      setBusy(false);
    }
  }
  return <Modal title="Run RTL Sim" close={close} busy={busy}>
    <form onSubmit={e => { e.preventDefault(); void simulate(); }}>
      <fieldset className="testbenches" disabled={busy}>
        <legend>Testbenches</legend>
        {loading ? <small role="status">Inspecting testbenches…</small> : !benches.length &&
          <small>No testbenches detected. Enter a workspace path below.</small>}
        {benches.map(tb => <div key={tb.path} className={tb.is_legacy ? "legacy" : ""}>
          <button type="button" aria-pressed={path === tb.path} onClick={() => chooseTestbench(tb.path)}>
            <code>{tb.path}</code>
            <span className="dut" title="Target DUT">→ {tb.target_dut || "Unknown DUT"}</span>
            {tb.is_legacy && <span>legacy</span>}
            {tb.has_dumpfile && <span className="green">$dumpfile</span>}
          </button>
          {tb.detected_plusargs.map(arg => <button key={arg} className="plusarg" type="button"
            onClick={() => addArgument(tb.path, arg)}>+{arg}</button>)}
        </div>)}
      </fieldset>
      <label>Workspace path<input disabled={busy} value={path} list="sim-files" placeholder="rtl/tb.sv" onChange={e => chooseTestbench(e.target.value)} /></label>
      <datalist id="sim-files">{files.map(f => <option key={f} value={f} />)}</datalist>
      {path.length > 48 && <code>{path}</code>}
      <div className="sim-options">
        <label>Simulator
          <select disabled={busy} value={simulator} onChange={e => select(e.target.value as RtlSimulator)}>
            {["auto", "iverilog", "verilator"].map(s => <option key={s}>{s}</option>)}
          </select>
        </label>
        <label>Top module (optional)
          <input disabled={busy} spellCheck={false} placeholder={bench?.top_module || "Auto-detect testbench"} value={top} aria-invalid={!!topError}
            onChange={e => setTop(e.target.value)} />
        </label>
      </div>
      <label>Plusargs
        <input disabled={busy} spellCheck={false} placeholder="+DUMP_VCD +N_CYCLES=1000" value={args} aria-invalid={!!argsError}
          onChange={e => setArgs(e.target.value)} />
      </label>
      <fieldset className="sim-extras" disabled={busy}>
        <legend>Compile Sources Checklist</legend>
        <button type="button" className="auto-dut" disabled={!bench} onClick={() => {
          if (!bench) return;
          setRecommended(true);
          setDesign(bench.recommended_sources);
          setExtras(bench.recommended_helpers);
        }}>Auto-select DUT files</button>
        <small>Compile order · {request.source_files_override!.length} design · {request.extra_sources.length} helpers · testbench last</small>
        <div>
          {checklist("RTL", rtl, design, setDesign)}
          {checklist("Helper", helpers, extras, setExtras)}
          {path.trim() && <label><input type="checkbox" checked disabled /><span><b>TB</b> {path.trim()}</span></label>}
        </div>
      </fieldset>
      {(invalid || message) && <div className="error" role="alert">{invalid || message}</div>}
      <div className="actions"><button className="primary" disabled={locked || busy || loading || !!invalid || !request.testbench_file}>
        <Play />{busy ? "Running…" : "Run simulation"}
      </button></div>
    </form>
  </Modal>;
}

type Scope = { children: Map<string, Scope>; signals: WaveformSignalInfo[] };
function hierarchy(signals: WaveformSignalInfo[], search: string) {
  const root: Scope = { children: new Map(), signals: [] };
  for (const s of signals) {
    if (!s.id.toLowerCase().includes(search.trim().toLowerCase())) continue;
    let scope = root;
    for (const name of s.scope.split(".").filter(Boolean)) {
      if (!scope.children.has(name)) scope.children.set(name, { children: new Map(), signals: [] });
      scope = scope.children.get(name)!;
    }
    scope.signals.push(s);
  }
  return root;
}

const pageSize = 12;
function Viewer({ info, client }: { info: WaveformInfo; client: OpenHighwayClient }) {
  const [ids, select] = useState(() => info.signals.slice(0, 6).map(s => s.id));
  const [page, setPage] = useState(0);
  const current = Math.min(page, Math.max(0, Math.ceil(ids.length / pageSize) - 1));
  const visible = useMemo(() => ids.slice(current * pageSize, (current + 1) * pageSize), [ids, current]);
  const [search, filter] = useState("");
  const tree = useMemo(() => hierarchy(info.signals, search), [info, search]);
  const [format, setFormat] = useState<Format>("Hex");
  const [error, fail] = useState("");
  const canvas = useRef<HTMLCanvasElement>(null);
  const [start, end] = info.x_bounds.map(x => info.x_is_log ? Math.log(x) : x);
  const initial = (part: number) => {
    const x = start + (end - start) * part;
    return info.x_is_log ? Math.exp(x) : x;
  };
  const camera = useRef<Camera>({ range: [start, end], cursors: [initial(0.25), initial(0.75)], secondary: false });
  const [secondary, setSecondary] = useState(false);
  const [values, readout] = useState(() => measure(camera.current.cursors, info.x_unit));
  const [revision, reset] = useState(0);
  useEffect(() => mountCanvas(canvas.current!, client, info, visible, format, camera.current, readout, fail),
    [client, info, visible, format, revision]);

  function render(scope: Scope) {
    return <>
      {scope.signals.map(s => <label key={s.id} title={s.id}>
        <input type="checkbox" checked={ids.includes(s.id)} onChange={e => {
          if (e.target.checked) {
            setPage(Math.floor(ids.length / pageSize));
            select([...ids, s.id]);
          } else select(ids.filter(id => id !== s.id));
        }} />
        {s.name} <small>{s.bit_width > 1 ? "[" + s.bit_width + "]" : s.unit}</small>
      </label>)}
      {[...scope.children].map(([name, child]) => <details open key={name}>
        <summary><ChevronDown />{name}</summary>{render(child)}
      </details>)}
    </>;
  }
  return <>
    <div className="strip wave-controls">
      <select aria-label="Bus format" value={format} onChange={e => setFormat(e.target.value as Format)}>
        {formats.map(f => <option key={f}>{f}</option>)}
      </select>
      {["A", "B"].map((label, i) => <button key={label} aria-pressed={secondary === !!i}
        onClick={() => { camera.current.secondary = !!i; setSecondary(!!i); }}>
        {label} {values[i]} {info.x_unit}
      </button>)}
      <code>{info.x_is_log ? "Δx" : "Δt"} {values[2]} {info.x_unit}</code>
      {!info.x_is_log && <code>1/Δt {values[3]}</code>}
      {ids.length > pageSize && <select aria-label="Signal page" value={current} onChange={e => setPage(+e.target.value)}>
        {Array.from({ length: Math.ceil(ids.length / pageSize) }, (_, i) => <option value={i} key={i}>Page {i + 1}</option>)}
      </select>}
      <button className="push" onClick={() => { camera.current.range = [start, end]; reset(n => n + 1); }}><Maximize />Fit</button>
    </div>
    {error && <div className="error" role="alert">{error}</div>}
    <div className="wave-grid">
      <aside className="signal-tree">
        <input type="search" aria-label="Find signals" placeholder="Find signals…" value={search} onChange={e => filter(e.target.value)} />
        <div key={search}>{render(tree)}</div>
      </aside>
      <div className="wave-scroll">
        <canvas aria-label="Waveform traces" ref={canvas} style={{ minHeight: 29 + visible.length * 48 }} />
        {!ids.length && <div className="frame-note">Select signals to display.</div>}
      </div>
    </div>
    <small className="wave-help">Drag to pan · Scroll to zoom · Click for selected cursor · Shift-click for B · ≋ Dense transitions</small>
  </>;
}

export function Waveforms({ client, project, locked, sample }: Props & { sample: boolean }) {
  const [files, setFiles] = useState<WaveformArtifact[]>([]);
  const [path, setPath] = useState("");
  const [document, setDocument] = useState({ id: sample ? demo : "" });
  const [info, describe] = useState<WaveformInfo>();
  const [simulation, show] = useState(false);
  const [error, fail] = useState("");
  const [listError, report] = useState("");
  const [revision, refresh] = useState(0);
  useEffect(() => {
    let active = true;
    client.listWaveforms(project.id).then(data => {
      if (active) { setFiles(data); report(""); }
    }, e => { if (active) report(String(e)); });
    return () => { active = false; };
  }, [client, project.id, revision]);
  useEffect(() => {
    let active = true;
    if (!document.id || (document.id === demo && client.mode !== "mock")) return;
    client.describeWaveform(document.id).then(data => {
      if (!active) return;
      if (!(data.x_bounds[1] > data.x_bounds[0]) || (data.x_is_log && data.x_bounds[0] <= 0)) fail("Invalid waveform range.");
      else describe(data);
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, document]);
  function open(id: string) {
    if (id === demo && !sample) return fail("Choose a workspace waveform file.");
    describe(undefined);
    fail("");
    setPath(id === demo ? "" : id);
    setDocument({ id });
  }
  return <div className="waveforms">
    <form className="strip" onSubmit={e => { e.preventDefault(); open(path.trim()); }}>
      <select aria-label="Waveform" value={document.id} onChange={e => open(e.target.value)}>
        {sample ? <option value={demo}>demo_waveform</option> : <option value="" disabled>Choose waveform…</option>}
        {document.id && document.id !== demo && !files.some(f => f.path === document.id) && <option>{document.id}</option>}
        {files.filter(f => f.path !== demo).map(f => <option key={f.path} value={f.path}>{f.path}</option>)}
      </select>
      <button type="button" title="Refresh waveforms" onClick={() => refresh(n => n + 1)}><RefreshCw /></button>
      <input aria-label="Waveform path" placeholder="Open .vcd / .fst / .raw / .csv path" value={path} onChange={e => setPath(e.target.value)} />
      <button disabled={!path.trim()}>Open</button>
      <button type="button" className="purple" disabled={locked} onClick={() => show(true)}><Play />Run RTL Sim</button>
    </form>
    {document.id && document.id !== demo && <code className="wave-help">{document.id}</code>}
    {listError && <div className="error">{listError}</div>}
    {info ? <Viewer info={info} client={client} /> :
      <div className="layout-message" role={error ? "alert" : undefined}>{error || (document.id ? "Opening waveform…" : "Select a waveform or run an RTL simulation.")}</div>}
    {simulation && <Simulation client={client} project={project} locked={locked} close={() => show(false)}
      open={id => { show(false); open(id); refresh(n => n + 1); }} />}
  </div>;
}
