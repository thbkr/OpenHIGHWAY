import { FileBrowse } from "./FileBrowse";
import { fileSlots } from "./filePick";
import { Cosim, type CosimStream } from "./Cosim";
import type { RegressionProps } from "./Regression";
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from "react";
import { cornerArtifacts } from "./overlayModel";
import { RefreshCw } from "lucide-react";
import type { WaveformArtifact, WaveformInfo } from "./contracts/protocol";
import { SimulationRunner, type RunnerProps } from "./SimulationRunner";
import { WavePanel } from "./WavePanel";
import { outputNodes } from "./nodeNames";
import { recallWaveform, rememberWaveform } from "./waveSession";

const CornerOverlay = lazy(() => import("./CornerOverlay"));
const demo = "demo_waveform";

export function Waveforms(props: CosimStream & RunnerProps & RegressionProps & {
  /** The Co-Simulation page is in front of the waveforms. */
  cosim: boolean; showCosim: (show: boolean) => void;
  sample: boolean; active: boolean; doc?: string; onDocument: (path: string) => void;
  /** The waveform of a run that has just ended. Its file can be one that was already open. */
  result?: { path: string } }) {
  const { client, project, sample, active, cosim, showCosim } = props;
  const [suite, showSuite] = useState(false);
  const [files, setFiles] = useState<WaveformArtifact[]>([]);
  const corners = useMemo(() => cornerArtifacts(files), [files]);
  const [mode, switchMode] = useState<"single" | "overlay" | "bode">("single");
  const ac = corners.some(f => f.analysis === "ac");
  const overlay = corners.length > 0 && mode !== "single" && (mode !== "bode" || ac);
  const fallback = sample ? demo : "";
  const [document, setDocument] = useState<{ id: string; bench?: string }>(
    () => ({ id: props.doc || recallWaveform(project.id)?.path || fallback }));
  const [path, setPath] = useState(document.id === demo ? "" : document.id);
  // A file from before a reload can be gone. That is no error of the user's.
  const restoring = useRef(!props.doc && document.id !== fallback ? document.id : undefined);
  const [info, describe] = useState<WaveformInfo>();
  const [session, newSession] = useState(0);
  const [error, fail] = useState("");
  const [listError, report] = useState("");
  const [revision, refresh] = useState(0);
  useEffect(() => {
    if (!active) return;
    let current = true;
    client.listWaveforms(project.id).then(data => {
      if (current) {
        setFiles(prev => JSON.stringify(prev) === JSON.stringify(data) ? prev : data);
        report("");
      }
    }, e => { if (current) report(String(e)); });
    return () => { current = false; };
  }, [client, project.id, revision, active]);
  useEffect(() => {
    let active = true;
    if (!document.id || (document.id === demo && client.mode !== "mock")) return;
    client.describeWaveform(document.id).then(data => {
      if (!active) return;
      if (!(data.x_bounds[1] > data.x_bounds[0]) || (data.x_is_log && data.x_bounds[0] <= 0)) fail("Invalid waveform range.");
      else describe(data);
      if (restoring.current === document.id) props.onDocument(document.id);
      restoring.current = undefined;
    }, e => {
      if (!active) return;
      if (restoring.current !== document.id) return fail(String(e));
      restoring.current = undefined;
      rememberWaveform(project.id);
      setPath("");
      setDocument({ id: fallback });
    });
    return () => { active = false; };
  }, [client, document]);
  const latest = useRef(props.result);
  useEffect(() => {
    const { result } = props;
    if (result && result !== latest.current) {
      latest.current = result;
      // The view stays the one that the user has chosen. An overlay reads the new files as well.
      load(result.path);
      refresh(n => n + 1);
    } else if (props.doc && props.doc !== document.id) open(props.doc, undefined, true);
  }, [props.doc, props.result]);
  function load(id: string, bench?: string) {
    if (!bench || (bench !== document.bench && id !== document.id)) { describe(undefined); newSession(n => n + 1); }
    fail("");
    setPath(id === demo ? "" : id);
    setDocument({ id, bench });
  }
  function open(id: string, bench?: string, synced = false) {
    showCosim(false);
    showSuite(false);
    switchMode("single");
    if (!synced) props.onDocument(id);
    if (id === demo && !sample) return fail("Choose a workspace waveform file.");
    load(id, bench);
  }
  const cosimFile = document.id === props.savedCosim.result?.waveform_path || /(?:^|[\\/])cosim\.raw$/i.test(document.id);
  return <div className="waveforms" data-cosim={cosim} data-overlay={overlay} data-suite={suite}>
    {project.domain !== "digital" && <>
      <div className="ade ade-row wave-modes">
        <button aria-pressed={!cosim} onClick={() => showCosim(false)}>Waveform Viewer</button>
        <button aria-pressed={cosim} onClick={() => showCosim(true)}>Co-Simulation</button>
      </div>
      <Cosim {...props} visible={active && cosim}
        waveform={active && !overlay && !suite && cosimFile ? info : undefined}
        open={id => { open(id); refresh(n => n + 1); }} />
    </>}
    {project.domain !== "analog" && <SimulationRunner {...props} suite={suite} toggle={() => showSuite(!suite)} open={(id, bench) => { open(id, bench); refresh(n => n + 1); }} />}
    {!suite && corners.length > 0 && <div className="strip ade">
      <button aria-pressed={!overlay} onClick={() => switchMode("single")}>Single View</button>
      <button aria-pressed={mode === "overlay"} onClick={() => switchMode("overlay")}>Overlay Corners</button>
      {ac && <button aria-pressed={mode === "bode"} onClick={() => switchMode("bode")}>Bode View</button>}
    </div>}
    {!suite && overlay && <Suspense fallback="Opening overlay…"><CornerOverlay project={project} key={mode} client={client} projectId={project.id} files={corners} path={document.id} bode={mode === "bode"} /></Suspense>}
    <form className="strip" onSubmit={e => { e.preventDefault(); open(path.trim()); }}>
      <select aria-label="Waveform" value={document.id} onChange={e => open(e.target.value)}>
        {sample ? <option value={demo}>demo_waveform</option> : <option value="" disabled>Choose waveform…</option>}
        {document.id && document.id !== demo && !files.some(f => f.path === document.id) && <option>{document.id}</option>}
        {files.filter(f => f.path !== demo).map(f => <option key={f.path} value={f.path}>{f.path}</option>)}
      </select>
      <button type="button" title="Refresh waveforms" onClick={() => refresh(n => n + 1)}><RefreshCw /></button>
      <input aria-label="Waveform path" placeholder="Open .vcd / .fst / .raw / .csv path" value={path} onChange={e => setPath(e.target.value)} />
      <FileBrowse client={client} slot={fileSlots.waveform} apply={([file]) => open(file)} />
      <button disabled={!path.trim()}>Open</button>
    </form>
    {(listError || (!overlay && error)) && <div className="error" role="alert">{listError || error}</div>}
    {info ? <WavePanel key={session} outputs={outputNodes(project)} projectId={project.id} path={document.id} info={info} client={client} top={project.top_module} active={active && !cosim && !overlay && !suite} /> : !overlay && !suite &&
      <div className="layout-message">{!error && (document.id ? "Opening waveform…" : "Select a waveform or run a simulation.")}</div>}
  </div>;
}
