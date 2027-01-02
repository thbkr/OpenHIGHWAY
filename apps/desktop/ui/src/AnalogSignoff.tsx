import { technicalInput } from "./desktopInput";
import { NativeTool } from "./NativeTool";
import { useEffect, useMemo, useRef, useState } from "react";
import type { AnalogPexResult, AnalogVerifyResult, PexMode, RunRecord } from "./contracts/protocol";
import { PackageMacro, type PackageProps } from "./PackageMacro";
import { Outdated } from "./Outdated";
import { LayoutPath, layoutFile, SchematicPath, SimulationView } from "./PhysicalFields";
import { engineering, measurementUnits } from "./engineering";
import { compareCorners, layoutCell, pinDifferences, runView, simViews } from "./signoffModel";
import type { ExtractedView, PhysicalCommand, PhysicalState } from "./useSignoff";

type Props = PackageProps & {
  signoffRequest: number;
  state: PhysicalState;
  runs: RunRecord[];
  /** Changes the simulated view, and keeps it in the project file. */
  saveView: (view: ExtractedView) => void;
  /** The inputs of the DRC and LVS result have changed since. */
  outdated: boolean;
  pexOutdated: boolean;
  run: (command: PhysicalCommand) => void;
  open: (path: string) => void;
};

function Checks({ result, outdated, open }: Pick<Props, "open" | "outdated"> & { result: AnalogVerifyResult }) {
  const { drc, lvs } = result;
  return <>
    {outdated && <div className="ade-row stale-note"><Outdated />
      <small className="amber">Sources, layout or settings changed since these checks. Run Verify again.</small></div>}
    <small className={result.passed && !outdated ? "green" : "amber"}>{result.detail} · {result.duration_ms} ms</small>
    {drc && <div className="signoff-result">
      <div className="ade-row">
        <b className={drc.passed && !outdated ? "green" : "amber"}>DRC · {drc.violation_count} violation{drc.violation_count !== 1 && "s"}</b>
        {drc.report_path && <button onClick={() => open(drc.report_path!)}>Open DRC Report</button>}
      </div>
      {drc.rules.map(({ rule, count }) => <div className="ade-row" key={rule}><span>{rule}</span><code>{count}</code></div>)}
      <small>{drc.detail}</small>
    </div>}
    {lvs && <div className="signoff-result">
      <div className="ade-row">
        <b className={lvs.passed && !outdated ? "green" : "amber"}>LVS · {!lvs.supported ? "Unsupported" : lvs.passed ? "Matched" : "Mismatch"}</b>
        {lvs.report_path && <button onClick={() => open(lvs.report_path!)}>Open LVS Report</button>}
      </div>
      <small>{lvs.detail}</small>
      {lvs.supported && <div>{lvs.matched_devices ?? "—"} devices · {lvs.matched_nets ?? "—"} nets matched · {lvs.error_count} error{lvs.error_count !== 1 && "s"}</div>}
      {lvs.mismatches.map((m, i) => <div className="amber" key={i}>{m.kind} · {m.summary}</div>)}
    </div>}
  </>;
}

function Extraction({ result, open }: { result: AnalogPexResult; open: Props["open"] }) {
  const { missing, extra } = pinDifferences(result);
  const matched = result.port_order_matched;
  return <div className="signoff-result">
    {result.supported ? <>
      <div className="ade-row">
        <b>{result.mode === "rc" ? "R+C" : "C-only"} · {result.parasitic_caps} capacitors · {result.parasitic_resistors} resistors</b>
        <small>{result.duration_ms} ms</small>
      </div>
      <div className="ade-row">Port order
        <b className={"ade-badge " + (matched ? "matched" : "mismatch")}>{matched ? "Matched" : "Mismatch"}</b>
        {result.pex_netlist_path && <button title={result.pex_netlist_path} onClick={() => open(result.pex_netlist_path)}>Open netlist</button>}
      </div>
      {!matched && <div className="ade-warning">
        {!!missing.length && <div>Missing pins · {missing.join(", ")}</div>}
        {!!extra.length && <div>Extra pins · {extra.join(", ")}</div>}
        <div>Schematic · {result.schematic_ports?.join(" → ") || "—"}</div>
        <div>Extracted · {result.extracted_ports?.join(" → ") || "—"}</div>
      </div>}
    </> : <b className="amber">Extraction unavailable</b>}
    {result.warnings?.map((text, i) => <small key={i} className="amber">{text}</small>)}
  </div>;
}

const format = (n?: number | null) => n == null ? "—" : String(+n.toPrecision(4));
function readings(pre: number | null | undefined, post: number | null | undefined, unit: string) {
  const peak = Math.max(pre ?? 0, post ?? 0);
  const scale = unit !== "Hz" ? 1 : peak >= 1e9 ? 1e9 : peak >= 1e6 ? 1e6 : peak >= 1e3 ? 1e3 : 1;
  const show = (n?: number | null) => n == null ? "—" : format(n / scale);
  const prefix = scale === 1e9 ? "G" : scale === 1e6 ? "M" : scale === 1e3 ? "k" : "";
  return show(pre) + " → " + show(post) + " " + prefix + unit;
}

function ViewTag({ run, runs }: { run: RunRecord; runs: RunRecord[] }) {
  const view = runView(run) ?? "schematic";
  return <span className="view-tag" data-view={view} title={run.run_id}>
    Run #{runs.indexOf(run) + 1} [{simViews[view]}]
  </span>;
}

function DeltaTable({ runs, project }: Pick<Props, "runs" | "project">) {
  const comparison = useMemo(() => compareCorners(runs), [runs]);
  if (!comparison) return null;
  const { pre, post, rows } = comparison;
  const unitFor = measurementUnits(project.analog_setup);
  return <div className="ade-card signoff-delta">
    <div className="ade-row">
      <h3>Pre-Layout vs Post-Layout</h3>
      <span className="ade-row"><ViewTag {...{ runs }} run={pre} /> → <ViewTag {...{ runs }} run={post} /></span>
    </div>
    {!rows.length ? <small>No matching corners in these runs.</small> : !rows[0].values.length ?
      <small>Neither run measured anything. Add a .meas entry in Flow Config to compare it here.</small> : <>
      <div className="table-wrap"><table aria-label="Pre-Layout vs Post-Layout" data-dense={rows[0].values.length > 8}>
        <thead><tr><th>Corner</th>
          {rows[0].values.map(({ key, label, percent }) => <th key={key}>{label} Δ{percent && "%"}</th>)}
        </tr></thead>
        <tbody>{rows.map(row => <tr key={row.name}>
          <td data-label="Corner">{row.name}</td>
          {row.values.map(({ key, label, pre, post, unit, delta, percent, degraded, custom }) =>
            <td key={key} className={degraded ? "degraded" : ""} data-label={label + (percent ? " Δ%" : " Δ")}>
              <b>{delta == null ? "—" : (delta > 0 ? "+" : "") + format(delta) + (percent ? "%" : " " + unit)}</b>
              <small>{custom ? engineering(pre, unitFor(key)) + " → " + engineering(post, unitFor(key)) : readings(pre, post, unit)}</small>
            </td>)}
        </tr>)}</tbody>
      </table></div>
      <small>Pre → post values below each change. Amber marks UGBW loss over 10% or phase margin loss over 5°.</small>
    </>}
  </div>;
}

export default function AnalogSignoff(props: Props) {
  const panel = useRef<HTMLElement>(null);
  useEffect(() => {
    if (props.signoffRequest) panel.current?.scrollIntoView({ block: "start" });
  }, [props.signoffRequest]);
  const { project, client, locked, update, saveView, runs, state, outdated, run, open } = props;
  const setup = project.analog_setup ?? {};
  const path = setup.layout_path ?? "";
  const [cell, setCell] = useState("");
  const defaultCell = layoutCell(project, path);
  const cell_name = cell.trim() || defaultCell;
  const [drc, setDrc] = useState(true);
  const [lvs, setLvs] = useState(true);
  const [schematic, setSchematic] = useState("");
  const [mode, setMode] = useState<PexMode>(setup.pex_mode ?? "c_only");
  const [cap, setCap] = useState("0.01");
  const [res, setRes] = useState("10");
  const disabled = locked || !layoutFile.test(path);
  const progress = (kind: "verify" | "pex") => <div className="ade-row">
    <progress aria-label={kind + " progress"} />
    <button disabled={state.cancelling} onClick={() => run({ kind: "cancel" })}>Cancel</button>
    <code role="status">{state.cancelling ? "Cancelling…" : state.log || "Starting…"}</code>
  </div>;
  return <section ref={panel} className="ade signoff" aria-label="Analog Signoff">
    <div className="ade-row">
      <h3>Analog Signoff &amp; PEX</h3>
      <PackageMacro {...{ client, project, update, locked }} />
    </div>
    <LayoutPath client={client} value={path} disabled={locked} update={layout_path => {
      if (layoutFile.test(path) && path !== layout_path) setCell("");
      const reset = path && path !== layout_path && setup.pex_netlist_path ? { pex_netlist_path: null, sim_view: "schematic" as const } : {};
      update({ ...project, analog_setup: { ...setup, ...reset, layout_path: layout_path || null } });
    }} />
    {layoutFile.test(path) && <div className="ade-row">
      <NativeTool client={client} viewer="magic" path={path} options={() => ({ pdk: project.pdk, cell_name })} />
    </div>}
    <label>Layout Cell Name
      <input {...technicalInput} disabled={locked} value={cell} placeholder={defaultCell}
        onChange={e => setCell(e.target.value)} />
      {!cell.trim() && setup.top_cell?.trim() && <small>From Analog Top Cell</small>}
    </label>
    {path && setup.pex_netlist_path && <small>Changing the layout clears the PEX selection and restores schematic simulation.</small>}
    {state.error && <div role="alert" className="ade-warning">{state.error}</div>}
    <div className="signoff-grid">
      <div className="ade-card">
        <h3>Analog DRC + LVS</h3>
        {lvs && <SchematicPath client={client} value={schematic} update={setSchematic} disabled={locked} />}
        <div className="ade-row">
          <label><input type="checkbox" disabled={locked} checked={drc} onChange={e => setDrc(e.target.checked)} />DRC</label>
          <label><input type="checkbox" disabled={locked} checked={lvs} onChange={e => setLvs(e.target.checked)} />LVS</label>
          {state.active !== "verify" && <button className="primary" disabled={disabled || !(drc || lvs)}
            onClick={() => run({ kind: "verify", cell_name, run_drc: drc, run_lvs: lvs,
              schematic_path: (lvs && schematic.trim()) || undefined })}>Run Verify</button>}
        </div>
        {state.active === "verify" && progress("verify")}
        {state.cancelled === "verify" && <span className="muted" role="status">Cancelled</span>}
        {state.verify && <Checks result={state.verify} {...{ open, outdated }} />}
      </div>
      <div className="ade-card">
        <h3>Post-Layout PEX</h3>
        <div className="ade-fields">
          <label>PEX mode<select disabled={locked} value={mode} onChange={e => setMode(e.target.value as PexMode)}>
            <option value="c_only">C-only (Fast)</option><option value="rc">R+C (Signoff)</option>
          </select></label>
          <label>cthresh (fF)<input disabled={locked} type="number" min="0" step="any" value={cap} onChange={e => setCap(e.target.value)} /></label>
          <label>rthresh (Ω)<input disabled={locked || mode !== "rc"} type="number" min="0" step="any" value={res} onChange={e => setRes(e.target.value)} /></label>
        </div>
        {state.active === "pex" ? progress("pex") :
          <button className="primary" disabled={disabled || !cap || +cap < 0 || (mode === "rc" && (!res || +res < 0))}
            onClick={() => run({ kind: "pex", cell_name, mode, cthresh_ff: +cap, rthresh_ohm: mode === "rc" ? +res : null })}>Extract PEX</button>}
        {state.cancelled === "pex" && <span className="muted" role="status">Cancelled</span>}
        {state.pex && props.pexOutdated && <div className="ade-row stale-note"><Outdated />
          <small className="amber">Sources or layout changed. Extract parasitics again.</small></div>}
        {state.pex && <Extraction result={state.pex} open={open} />}
      </div>
    </div>
    <SimulationView setup={setup} disabled={locked} update={next => {
      const { layout_path, pex_netlist_path, pex_mode, sim_view } = next;
      // Choosing a view is one step. A path is still being typed.
      if (pex_netlist_path === setup.pex_netlist_path) saveView({ layout_path, pex_netlist_path, pex_mode, sim_view });
      else update({ ...project, analog_setup: next });
    }} />
    <DeltaTable {...{ runs, project }} />
  </section>;
}
