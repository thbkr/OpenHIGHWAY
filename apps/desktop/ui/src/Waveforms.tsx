import { useEffect, useState } from "react";
import { RefreshCw } from "lucide-react";
import type { WaveformArtifact, WaveformInfo } from "./contracts/protocol";
import { SimulationRunner, type RunnerProps } from "./SimulationRunner";
import { WaveViewer } from "./WaveViewer";

const demo = "demo_waveform";

export function Waveforms(props: RunnerProps & { sample: boolean; active: boolean; doc?: string; onDocument: (path: string) => void }) {
  const { client, project, sample, active } = props;
  const [files, setFiles] = useState<WaveformArtifact[]>([]);
  const [path, setPath] = useState(props.doc ?? "");
  const [document, setDocument] = useState<{ id: string; bench?: string }>({ id: props.doc ?? (sample ? demo : "") });
  const [info, describe] = useState<WaveformInfo>();
  const [session, newSession] = useState(0);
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
  useEffect(() => {
    if (props.doc && props.doc !== document.id) open(props.doc, undefined, true);
  }, [props.doc]);
  function open(id: string, bench?: string, synced = false) {
    if (!synced) props.onDocument(id);
    if (id === demo && !sample) return fail("Choose a workspace waveform file.");
    if (!bench || (bench !== document.bench && id !== document.id)) { describe(undefined); newSession(n => n + 1); }
    fail("");
    setPath(id === demo ? "" : id);
    setDocument({ id, bench });
  }
  return <div className="waveforms">
    {project.domain !== "analog" && <SimulationRunner {...props} open={(id, bench) => { open(id, bench); refresh(n => n + 1); }} />}
    <form className="strip" onSubmit={e => { e.preventDefault(); open(path.trim()); }}>
      <select aria-label="Waveform" value={document.id} onChange={e => open(e.target.value)}>
        {sample ? <option value={demo}>demo_waveform</option> : <option value="" disabled>Choose waveform…</option>}
        {document.id && document.id !== demo && !files.some(f => f.path === document.id) && <option>{document.id}</option>}
        {files.filter(f => f.path !== demo).map(f => <option key={f.path} value={f.path}>{f.path}</option>)}
      </select>
      <button type="button" title="Refresh waveforms" onClick={() => refresh(n => n + 1)}><RefreshCw /></button>
      <input aria-label="Waveform path" placeholder="Open .vcd / .fst / .raw / .csv path" value={path} onChange={e => setPath(e.target.value)} />
      <button disabled={!path.trim()}>Open</button>
    </form>
    {(listError || error) && <div className="error" role="alert">{listError || error}</div>}
    {info ? <WaveViewer key={session} info={info} client={client} top={project.top_module} active={active} /> :
      <div className="layout-message">{!error && (document.id ? "Opening waveform…" : "Select a waveform or run a simulation.")}</div>}
  </div>;
}
