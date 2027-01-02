import { technicalInput } from "./desktopInput";
import { useEffect, useId, useState } from "react";
import { Play, Square, Zap } from "lucide-react";
import type { DynamicPowerResult } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import type { PowerState } from "./useDynamicPower";
import {
  changeActivity, formatPower, lowActivity, powerForm, powerInputs, powerRows, type PowerDraft, type PowerInputs,
} from "./powerModel";
import { Badge, DigitalTable } from "./DigitalTable";
import { friendlyError } from "./friendlyError";
import { JobNotice } from "./JobNotice";
import { useWorkspaceChanges } from "./workspaceChanges";

export type PowerProps = {
  state: PowerState;
  outdated: boolean;
  command: (input: PowerInputs | "cancel") => void;
  viewHeatmap: () => void;
};

type Props = PowerProps & {
  client: OpenHighwayClient;
  projectId: string;
  locked: boolean;
  openReport: (path: string) => void;
};

export default function DynamicPower({ client, projectId, state, locked, command, outdated, ...actions }: Props) {
  const list = useId();
  const [paths, setPaths] = useState<string[]>();
  const [revision, refresh] = useState(0);
  const [draft, setDraft] = useState<PowerDraft>({});
  const [net, setNet] = useState("");
  const [error, fail] = useState("");
  const { active, cancelling, result } = state;
  const { activity, scope, window: [start, end], ir } = powerForm(draft, result);
  useWorkspaceChanges(client, files => {
    if ([...files].some(file => /\.(vcd|saif)$/i.test(file))) refresh(n => n + 1);
  });
  useEffect(() => {
    let current = true;
    Promise.all([client.listWaveforms(projectId).catch(() => []), client.listWorkspaceTree().catch(() => [])])
      .then(([waves, files]) => {
        const all = [...waves, ...files.filter(f => !f.is_dir)].map(f => f.path);
        if (current) setPaths([...new Set(all.filter(p => /\.(vcd|saif)$/i.test(p)))]);
      });
    return () => { current = false; };
  }, [client, projectId, revision]);
  const cancel = () => command("cancel");
  return <section className="panel dynamic-power" aria-label="Dynamic Power & IR Drop (VCD/SAIF)">
    <div className="digital-row">
      <h3><Zap className="purple" />Dynamic Power &amp; IR Drop (VCD/SAIF)</h3>
      {outdated && <span className="digital-badge amber">Outdated</span>}
    </div>
    <form onChange={() => fail("")} onSubmit={e => {
      e.preventDefault();
      if (locked || !activity.trim()) return;
      try { command(powerInputs(activity, scope, start, end, ir, net)); }
      catch (e) { fail(friendlyError(e)); }
    }}>
      <fieldset disabled={active}>
        <div>
          <label htmlFor={list + "-path"}>Activity file</label>
          <input {...technicalInput} id={list + "-path"} list={list} placeholder="Workspace path · .vcd or .saif" value={activity}
            aria-describedby={paths?.length === 0 ? list + "-hint" : undefined}
            onFocus={() => refresh(n => n + 1)}
            onChange={e => setDraft(changeActivity(draft, activity, e.target.value))} />
          <datalist id={list}>{paths?.map(file => <option key={file} value={file} />)}</datalist>
          {paths?.length === 0 && <small id={list + "-hint"}>
            RTL simulations without <code>$dumpfile</code> write .fst waveforms. Dynamic power requires a .vcd or .saif file.
            Add <code>$dumpfile("sim.vcd")</code> to the testbench or enter a file path.
          </small>}
        </div>
        <label>Scope<input {...technicalInput} value={scope} placeholder="Auto-detect (e.g. tb/u_dut)"
          onChange={e => setDraft({ ...draft, scope: e.target.value })} /></label>
        <div>Time Window (ns)
          <div className="time-window">
            <input aria-label="Start (ns)" placeholder="Start" type="number" step="any" min="0" value={start}
              onChange={e => setDraft({ ...draft, window: [e.target.value, end] })} />
            <input aria-label="End (ns)" placeholder="End" type="number" step="any" min="0" value={end}
              onChange={e => setDraft({ ...draft, window: [start, e.target.value] })} />
          </div>
        </div>
        {ir && <label>Supply Net<input {...technicalInput} placeholder="Auto (VDD/VPWR)" value={net} onChange={e => setNet(e.target.value)} /></label>}
      </fieldset>
      <div className="digital-row">
        <label><input type="checkbox" checked={ir} disabled={active} onChange={e => setDraft({ ...draft, ir: e.target.checked })} />
          Run Dynamic IR Drop (PDNSim)</label>
        {active ? <>
          <progress aria-label="Dynamic power in progress" />
          <button type="button" className="cancel" disabled={cancelling} onClick={cancel}><Square />{cancelling ? "Cancelling…" : "Cancel"}</button>
        </> : <button className="report-link push" disabled={locked || !activity.trim()}><Play />Run Dynamic Power</button>}
      </div>
    </form>
    {error && <div role="alert" className="red">{error}</div>}
    <JobNotice job="Dynamic power" status={state.status} error={state.error} stopping={cancelling} cancel={cancel} />
    {result && <PowerResult result={result} {...actions} />}
  </section>;
}

function powerCell(mw?: number | null) {
  return mw == null ? null : <span title={mw + " mW"}>{formatPower(mw)}</span>;
}

function PowerResult({ result, openReport, viewHeatmap }: Pick<Props, "openReport" | "viewHeatmap"> & { result: DynamicPowerResult }) {
  const { engine, scope, stage, toggle_coverage_pct, annotated_nets, total_nets, dynamic_ir_drop, report_path } = result;
  const low = lowActivity(result);
  return <>
    <div className="digital-row power-result">
      <strong className={low ? "amber" : undefined}>Toggle Coverage {toggle_coverage_pct == null ? "—" : toggle_coverage_pct + "%"}
        {low && " · Low coverage"}</strong>
      {annotated_nets != null && total_nets != null && <span>{annotated_nets} / {total_nets} nets</span>}
      <code className="digital-badge purple">{engine}</code>
      {stage && <span>{stage === "post_pnr" ? "Post-PnR" : stage === "post_synth" ? "Post-Synthesis" : stage}</span>}<span>{result.duration_ms} ms</span>
      {report_path && <button className="purple push" onClick={() => openReport(report_path)}>Open report</button>}
    </div>
    <small>{result.format.toUpperCase()} · {result.activity_path}{scope && " · Scope " + scope} ·{" "}
      <strong>{result.time_window_ns ? "Window " + result.time_window_ns.join("–") + " ns" : "Full trace"}</strong>
    </small>
    {result.warnings?.map((warning, i) => <div key={i} className="amber">{warning}</div>)}
    <h3>Dynamic vs Static (Vectorless) Power</h3>
    <DigitalTable title="Dynamic vs Static (Vectorless) Power" columns={["Component", "Dynamic", "Static", "Delta %"]}
      rows={powerRows(result.dynamic_power, result.static_power).map(([name, dynamic, baseline, delta]) =>
        [name, powerCell(dynamic), powerCell(baseline), delta])} />
    {(!!dynamic_ir_drop?.length || result.heatmap) && <>
      <div className="digital-row">
        <h3>Dynamic IR Drop (window average)</h3>
        {result.heatmap && <button className="report-link push" onClick={viewHeatmap}>View Dynamic IR Heatmap</button>}
      </div>
      <small>PDNSim reports window-average IR drop over the activity interval. It does not measure single-cycle instantaneous peaks.</small>
    </>}
    {!!dynamic_ir_drop?.length && <DigitalTable title="Dynamic IR Drop"
      columns={["Net", "Supply (V)", "Worst (mV)", "Avg (mV)", "Drop %", "Status"]}
      rows={dynamic_ir_drop.map(n => [n.net_name, n.supply_v, n.worst_drop_mv, n.avg_drop_mv,
        n.drop_pct == null ? null : n.drop_pct + "%", n.passed && low
          ? <span className="digital-badge amber">Pass (low activity)</span>
          : <Badge status={n.passed ? "Pass" : "Fail"} />])} />}
  </>;
}
