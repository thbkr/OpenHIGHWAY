import { technicalInput } from "./desktopInput";
import { SimulationView } from "./PhysicalFields";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { analogNodes, circuitSources, noiseOutput, sweepSource, type CircuitFile } from "./netlistNodes";
import { outputNodes } from "./nodeNames";
import type { AnalogAnalysisSpec, AnalogSetupConfig, ConfigSchema, MonteCarloConfig, ProjectManifest } from "./contracts/protocol";

const labels = { op: "OP", ac: "AC", tran: "Tran", dc: "DC", noise: "Noise" };
const frequency = { sweep_type: "dec", points: 20, start_hz: 1, stop_hz: 1e9 } as const;
const defaults: AnalogAnalysisSpec[] = [
  { kind: "op", include_device_table: true },
  { kind: "ac", ...frequency },
  { kind: "tran", step_ns: 1, stop_ns: 1000 },
  { kind: "dc", source: "", start: 0, stop: 1, step: .01 },
  { kind: "noise", ...frequency, output_node: "", input_source: "" },
];

export function cornerOptions(project: ProjectManifest, schema: ConfigSchema) {
  const fallback = schema.sections.flatMap(s => s.fields).find(f => f.key === "corners")?.default_value;
  return [...new Set(String(project.config.corners ?? fallback ?? "").split(/[,\s]+/).filter(Boolean))];
}

export function mcDefaults(corners: string[]): MonteCarloConfig {
  return { trials: 30, seed: 42, mode: "mismatch", corner: corners[0] ?? "" };
}

function Numeric({ label, value, set, min, max, integer, optional }: {
  label: string; value?: number | null; set: (v: number) => void; min?: number; max?: number;
  integer?: boolean; optional?: () => void;
}) {
  const [draft, edit] = useState<string>();
  return <label>{label}<input type="number" min={min} max={max} step={integer ? 1 : "any"}
    required={!optional} placeholder={optional ? "Optional" : ""} value={draft ?? value ?? ""}
    onBlur={e => { if (e.target.validity.valid) edit(undefined); }} onChange={e => {
      const input = e.currentTarget;
      edit(input.value);
      if (!input.value && !input.validity.badInput) optional?.();
      else if (input.validity.valid && Number.isFinite(input.valueAsNumber)) set(input.valueAsNumber);
    }} /></label>;
}

export function MonteCarloFields({ value, corners, update }: {
  value: MonteCarloConfig; corners: string[]; update: (v: MonteCarloConfig) => void;
}) {
  return <div className="ade-fields">
    <Numeric label="Trials" value={value.trials} integer min={2} max={1000} set={trials => update({ ...value, trials })} />
    <Numeric label="Seed" value={value.seed} integer min={0} max={Number.MAX_SAFE_INTEGER} set={seed => update({ ...value, seed })} />
    <label>Corner<select required value={value.corner} onChange={e => update({ ...value, corner: e.target.value })}>
      {[...new Set([...corners, value.corner])].map(c => <option key={c} value={c}>{c || "Set corners first"}</option>)}
    </select></label>
    <label>Mode<select value={value.mode} onChange={e => update({ ...value, mode: e.target.value as MonteCarloConfig["mode"] })}>
      <option value="mismatch">Mismatch</option><option value="process">Process</option><option value="both">Both</option>
    </select></label>
    <Numeric label="Max parallel" value={value.max_parallel} integer min={1} set={max_parallel => update({ ...value, max_parallel })}
      optional={() => update({ ...value, max_parallel: null })} />
  </div>;
}

function AnalysisFields({ a, list, update }: { list: string; a: AnalogAnalysisSpec; update: (v: AnalogAnalysisSpec) => void }) {
  if (a.kind === "op") return <label><input type="checkbox" checked={a.include_device_table ?? true}
    onChange={e => update({ ...a, include_device_table: e.target.checked })} /> Include device table</label>;
  if (a.kind === "tran") return <>
    <Numeric label="Step (ns)" min={Number.MIN_VALUE} value={a.step_ns} set={step_ns => update({ ...a, step_ns })} />
    <Numeric label="Stop (ns)" min={Number.MIN_VALUE} value={a.stop_ns} set={stop_ns => update({ ...a, stop_ns })} />
    <Numeric label="Start (ns)" min={0} value={a.start_ns} set={start_ns => update({ ...a, start_ns })} optional={() => update({ ...a, start_ns: null })} />
    <Numeric label="Max step (ns)" min={Number.MIN_VALUE} value={a.max_step_ns} set={max_step_ns => update({ ...a, max_step_ns })} optional={() => update({ ...a, max_step_ns: null })} />
  </>;
  if (a.kind === "dc") return <>
    <label data-config-key="dc_source">Source<input {...technicalInput} list={list + "-sources"} required placeholder="Enter voltage/current source" value={a.source} onChange={e => update({ ...a, source: e.target.value })} /></label>
    <Numeric label="Start" value={a.start} set={start => update({ ...a, start })} />
    <Numeric label="Stop" value={a.stop} set={stop => update({ ...a, stop })} />
    <Numeric label="Step" value={a.step} set={step => update({ ...a, step })} />
    <label>Second source<input {...technicalInput} list={list + "-sources"} placeholder="Optional" value={a.second_source ?? ""} onChange={e => update(e.target.value ?
      { ...a, second_source: e.target.value } : { ...a, second_source: null, second_start: null, second_stop: null, second_step: null })} /></label>
    {a.second_source && <>
      <Numeric label="Second start" value={a.second_start} set={second_start => update({ ...a, second_start })} />
      <Numeric label="Second stop" value={a.second_stop} set={second_stop => update({ ...a, second_stop })} />
      <Numeric label="Second step" value={a.second_step} set={second_step => update({ ...a, second_step })} />
    </>}
  </>;
  return <>
    <label>Sweep<select value={a.sweep_type} onChange={e => update({ ...a, sweep_type: e.target.value as typeof a.sweep_type })}>
      <option value="dec">Decade</option><option value="oct">Octave</option><option value="lin">Linear</option>
    </select></label>
    <Numeric label="Points" integer min={1} value={a.points} set={points => update({ ...a, points })} />
    <Numeric label="Start (Hz)" min={Number.MIN_VALUE} value={a.start_hz} set={start_hz => update({ ...a, start_hz })} />
    <Numeric label="Stop (Hz)" min={Number.MIN_VALUE} value={a.stop_hz} set={stop_hz => update({ ...a, stop_hz })} />
    <label>Output node<input {...technicalInput} list={list + "-nodes"} required={a.kind === "noise"} placeholder={a.kind === "ac" ? "Optional" : undefined}
      pattern={a.kind === "noise" ? ".*\\S.*" : undefined}
      value={a.output_node ?? ""} onChange={e => update(a.kind === "ac" ?
        { ...a, output_node: e.target.value || null } : { ...a, output_node: e.target.value })} /></label>
    {a.kind === "noise" && <>
      <label>Reference node<input {...technicalInput} placeholder="Optional" value={a.reference_node ?? ""}
        onChange={e => update({ ...a, reference_node: e.target.value || null })} /></label>
      <label data-config-key="noise_input_source">Input source<input {...technicalInput} list={list + "-sources"} required pattern=".*\S.*" value={a.input_source} onChange={e => update({ ...a, input_source: e.target.value })} /></label>
    </>}
  </>;
}

export function AnalogSetup({ project, schema, update, files }: {
  files?: CircuitFile[];
  project: ProjectManifest; schema: ConfigSchema; update: (s: AnalogSetupConfig) => void;
}) {
  const list = useId();
  const sources = useMemo(() => circuitSources(files ?? []), [files]);
  const swept = useMemo(() => sweepSource(files ?? []), [files]);
  const nodes = useMemo(() => analogNodes(files ?? []).nodes, [files]);
  const setup = project.analog_setup ?? {};
  const { analyses = [], measurements = [], monte_carlo } = setup;
  const corners = cornerOptions(project, schema);
  function withDefaults(a: AnalogAnalysisSpec): AnalogAnalysisSpec {
    if (a.kind === "dc") return { ...a, source: a.source || swept };
    if (a.kind === "noise") return { ...a, output_node: a.output_node || noiseOutput(nodes, outputNodes(project)),
      input_source: a.input_source || swept };
    return a;
  }
  // Only finish newly enabled analyses when the netlists arrive. Keep any fields already filled in.
  const awaiting = useRef(new Set<AnalogAnalysisSpec["kind"]>());
  useEffect(() => {
    if (!files || !awaiting.current.size) return;
    const next = analyses.map(a => awaiting.current.has(a.kind) ? withDefaults(a) : a);
    awaiting.current.clear();
    update({ ...setup, analyses: next });
  }, [files]);
  return <section className="ade ade-setup" tabIndex={-1} aria-label="Analog Setup">
    <datalist id={list + "-sources"}>{sources.map(name => <option key={name} value={name} />)}</datalist>
    <datalist id={list + "-nodes"}>{nodes.map(n => <option key={n.name} value={n.name} />)}</datalist>
    <SimulationView setup={setup} update={update} />
    <h3>Analyses &amp; measurements</h3>
    <small>{analyses.length ? "An existing .control block takes precedence." : "No overrides. The netlist controls the analysis."}</small>
    {defaults.map(d => {
      const enabled = analyses.filter(a => a.kind === d.kind);
      return <div className="ade-card" key={d.kind}>
        <label><input type="checkbox" data-analysis={d.kind} checked={!!enabled.length} onChange={e => {
          if (e.target.checked && !files && (d.kind === "dc" || d.kind === "noise")) awaiting.current.add(d.kind);
          else awaiting.current.delete(d.kind);
          update({ ...setup, analyses: e.target.checked ? [...analyses, withDefaults(d)] : analyses.filter(a => a.kind !== d.kind) });
        }} />{labels[d.kind]}</label>
        {enabled.map((a, i) => <div className="ade-fields" key={i}>
          <AnalysisFields list={list} a={a} update={value => update({ ...setup, analyses: analyses.map(x => x === a ? value : x) })} />
        </div>)}
      </div>;
    })}
    <div className="ade-row"><h3>Measurements</h3>
      <button onClick={() => update({ ...setup, measurements: [...measurements, {
        name: "", analysis: analyses.find(a => a.kind !== "op")?.kind ?? "ac", expression: "",
      }] })}>+ Add .meas</button>
    </div>
    {measurements.map((m, i) => {
      function edit(key: string, value: string) {
        update({ ...setup, measurements: measurements.map((row, j) => i === j ? { ...row, [key]: value } : row) });
      }
      return <div key={i} className="ade-fields ade-card">
        <label>Analysis<select value={m.analysis} onChange={e => edit("analysis", e.target.value)}>
          {Object.entries(labels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
        </select></label>
        <label>Name<input {...technicalInput} required value={m.name} onChange={e => edit("name", e.target.value)} /></label>
        <label className="ade-full">Expression<input {...technicalInput} required value={m.expression} onChange={e => edit("expression", e.target.value)} /></label>
        <label>Unit<input {...technicalInput} value={m.unit ?? ""} onChange={e => edit("unit", e.target.value)} /></label>
        <button onClick={() => update({ ...setup, measurements: measurements.filter((_, j) => i !== j) })}>Remove</button>
      </div>;
    })}
    <label><input type="checkbox" checked={!!monte_carlo}
      onChange={e => update({ ...setup, monte_carlo: e.target.checked ? mcDefaults(corners) : null })} />Monte Carlo defaults</label>
    {monte_carlo && <MonteCarloFields value={monte_carlo} corners={corners} update={value => update({ ...setup, monte_carlo: value })} />}
  </section>;
}
