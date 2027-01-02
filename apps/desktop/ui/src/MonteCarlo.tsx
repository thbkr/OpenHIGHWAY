import { engineering, measurementUnits } from "./engineering";
import { useState } from "react";
import { cornerOptions, mcDefaults, MonteCarloFields } from "./AnalogSetup";
import type { ConfigSchema, MonteCarloConfig, MonteCarloRecord, MonteCarloSpecStats, MonteCarloTrial, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { useRunGuard } from "./SaveGuard";
import { histogramScale, tick, type EdgeLimit } from "./yieldHistogram";

const percent = (n: number) => n.toFixed(1) + "%";

const hasLimits = (s: MonteCarloSpecStats) => s.limit_min != null || s.limit_max != null;

function hasSpecs(run: MonteCarloRecord, configured: boolean) {
  return run.stats.some(hasLimits) || (configured && !run.warning?.includes("No specification limits configured"));
}

function failedToStart(run: MonteCarloRecord) {
  return run.completed && !run.cancelled && run.completed_trials === 0;
}

export function simulationFailed(run: MonteCarloRecord) {
  return run.completed_trials > 0 && run.trials?.filter(t => t.succeeded).length === 0;
}

export function overallYield(run: MonteCarloRecord, configured = false) {
  if (simulationFailed(run)) return { partial: false, value: "Failed to run (0/" + run.completed_trials + " simulated)" };
  if (failedToStart(run)) return { partial: false, value: "Failed to start" };
  const partial = run.cancelled && run.completed_trials < run.total_trials;
  if (configured && !run.completed_trials) return { partial: false, value: run.cancelled ? "Cancelled" : "Pending" };
  const value = !hasSpecs(run, configured) ? "N/A (No specs)" :
    run.completed_trials ? percent(run.overall_yield_pct) : "N/A";
  return { partial, value };
}

/** Names a limit outside of the chart, with an arrow to the side where it lies. */
function LimitEdge({ kind, limit, side, margin, unit }: EdgeLimit & { unit: string }) {
  const text = `Spec ${kind === "min" ? "≥" : "≤"} ${engineering(limit, unit)} (${margin < 0 ? "−" : "+"}${engineering(Math.abs(+margin.toPrecision(3)), unit)} margin)`;
  return <span className={"amber limit-" + side}>{side === "left" ? "← " + text : text + " →"}</span>;
}

function Histogram({ stat, unit }: { stat: MonteCarloSpecStats; unit: string }) {
  const fmt = (n: number) => engineering(n, unit);
  const [index, select] = useState<number>();
  const { bins, mean, sigma3_low, sigma3_high, limit_min, limit_max } = stat;
  const limited = hasLimits(stat);
  const counts = (bin: typeof bins[number]) => limited
    ? `${bin.pass_count} pass / ${bin.count - bin.pass_count} fail` : `${bin.count} samples`;
  if (!bins.length) return <small>No distribution yet.</small>;
  const peak = Math.max(1, ...bins.map(b => b.count));
  const { min, max, lines, edges } = histogramScale(stat);
  const x = (n: number) => 45 + (n - min) / (max - min) * 510;
  const height = (n: number) => n / peak * 132;
  const selected = index == null ? null : bins[index];
  // The mean has a row of its own, and the ±3σ labels point away from each other, so none can overlap.
  const markers = [["μ", mean, "middle", 11], ["−3σ", sigma3_low, "end", 25], ["+3σ", sigma3_high, "start", 25]] as const;
  return <div>
    {edges.length > 0 && <div className="ade-row limit-edges">{edges.map(edge => <LimitEdge key={edge.kind} {...edge} unit={unit} />)}</div>}
    <svg viewBox="0 -8 600 203" className="ade-hist" aria-label="Yield histogram">
      {[0, .5, 1].map(f => <g key={f} transform={`translate(0,${166 - height(peak * f)})`}>
        <line x1="40" x2="560" stroke="var(--line)" /><text textAnchor="end" x="33" y="4">{peak * f}</text>
      </g>)}
      {bins.map((b, i) => {
        const width = Math.max(1, x(b.high) - x(b.low) - 2);
        return <g key={i} transform={`translate(${x(b.low) + 1},166)`} tabIndex={0} role="button"
          aria-label={`${engineering(b.low)} to ${engineering(b.high)}, ${counts(b)}`}
          aria-description={unit || undefined}
          onPointerEnter={() => select(i)} onClick={() => select(i)} onFocus={() => select(i)}
          onKeyDown={e => { if (e.key === "Enter") select(i); }}>
          <rect width={width} height={132} y={-132} fill={i === index ? "#ffffff18" : "transparent"} />
          {limited ? <>
            <rect width={width} height={height(b.pass_count)} y={-height(b.pass_count)} fill="var(--mint)" />
            <rect width={width} height={height(b.count - b.pass_count)} y={-height(b.count)} fill="var(--red)" />
          </> : <rect width={width} height={height(b.count)} y={-height(b.count)} fill="var(--accent)" />}
        </g>;
      })}
      {markers.map(([label, value, anchor, y], i) => (i === 0 || stat.std_dev > 0) && <g key={label} pointerEvents="none">
        <line x1={x(value)} x2={x(value)} y1={y + 5} y2="170" stroke="var(--accent)" strokeWidth="2" strokeDasharray="4 3" />
        <text x={x(value)} y={y} textAnchor={anchor}>{label}</text>
      </g>)}
      {lines.map((value, i) => <line key={i} x1={x(value)} x2={x(value)} y1="30" y2="170" stroke="var(--amber)" strokeWidth="2" pointerEvents="none" />)}
      {[0, .25, .5, .75, 1].map(f => <text key={f} x={45 + 510 * f} y="190" textAnchor="middle">{fmt(tick(min + f * (max - min), max - min))}</text>)}
    </svg>
    <div className="ade-row">
      {limited && <><span className="green">● Pass</span><span className="red">● Fail</span></>}
      {limit_min != null && lines.includes(limit_min) && <span className="amber">Min ≥ {fmt(limit_min)}</span>}
      {limit_max != null && lines.includes(limit_max) && <span className="amber">Max ≤ {fmt(limit_max)}</span>}
      <small>{selected ? `${fmt(selected.low)} – ${fmt(selected.high)} · ${counts(selected)}` : "Hover a bin for counts"}</small>
    </div>
  </div>;
}

export function varianceWarning(run: MonteCarloRecord) {
  if (simulationFailed(run)) {
    const cause = run.trials.find(t => t.error)?.error;
    const messages = [run.warning, cause && !run.warning?.includes(cause) ? cause : null];
    return messages.filter(Boolean).join(" · ") || "Simulation failed. Check the ngspice log.";
  }
  return run.warning || (run.completed_trials >= 2 && run.stats.length && run.stats.every(s => s.std_dev === 0)
    ? "Zero variance across all specs. Enable Load PDK Models or add gauss() or agauss() parameters." : "");
}

export function trialNotes(trial: MonteCarloTrial, stats: MonteCarloSpecStats[], warning?: string | null) {
  if (trial.error) return [trial.error];
  const notes = new Set<string>();
  // The executor reports specs missing from every trial in the run warning.
  const missing = warning?.match(/Specifications that no trial measured:\s*([^.]+)/i);
  for (const name of missing?.[1].split(",") ?? []) notes.add("Unmeasured: " + name.trim());
  for (const key of ["failed_specs", "failure_reasons", "failure_details", "unmeasured_specs", "unmeasured_spec_notes", "warnings", "notes"]) {
    const details: unknown = Reflect.get(trial, key);
    for (const message of Array.isArray(details) ? details : [details]) {
      if (typeof message === "string" && message)
        notes.add(key === "unmeasured_specs" ? "Unmeasured: " + message : message);
    }
  }
  if (trial.succeeded && !trial.passed) {
    for (const stat of stats.filter(hasLimits)) {
      const value = trial.measurements[stat.name];
      if (!Number.isFinite(value)) notes.add("Unmeasured: " + stat.name);
      else if (stat.limit_min != null && value < stat.limit_min) notes.add(stat.name + ": " + value + " < " + stat.limit_min);
      else if (stat.limit_max != null && value > stat.limit_max) notes.add(stat.name + ": " + value + " > " + stat.limit_max);
    }
  }
  return [...notes];
}

function Distribution({ run, project }: { run: MonteCarloRecord; project: ProjectManifest }) {
  const [name, select] = useState("");
  const [trial, inspect] = useState<number>();
  const selected = run.trials.find(t => t.index === trial);
  const s = simulationFailed(run) ? undefined : run.stats.find(s => s.name === name) ?? run.stats[0];
  const unitFor = measurementUnits(project.analog_setup);
  const unit = s ? unitFor(s.name, s.unit) : "";
  const fmt = (n: number) => engineering(n, unit);
  const warning = varianceWarning(run);
  const evaluated = hasSpecs(run, !!String(project.config.specs ?? "").trim());
  return <>
    {warning && <div className="ade-warning" role="alert">{warning}</div>}
    {s && <section className="ade-card">
      <div className="ade-row">
        <h3>Distribution</h3>
        <select aria-label="Measured spec" value={s.name} onChange={e => select(e.target.value)}>
          {run.stats.map(stat => <option key={stat.name} value={stat.name}>{stat.name} {unitFor(stat.name, stat.unit)}</option>)}
        </select>
        {hasLimits(s) && <small>{s.passed_count} / {s.sample_count} passed</small>}
      </div>
      <div className="ade-stats">
        {[["Mean", fmt(s.mean)], ["σ", fmt(s.std_dev)], ["±3σ", fmt(s.sigma3_low) + " … " + fmt(s.sigma3_high)],
          ["Min / Max", fmt(s.min) + " / " + fmt(s.max)], ["p05", fmt(s.p05)], ["Median", fmt(s.median)],
          ["p95", fmt(s.p95)], ["Yield", hasLimits(s) ? percent(s.yield_pct) : "N/A"]].map(([label, value]) =>
            <div key={label}><small>{label}</small><code>{value}</code></div>)}
      </div>
      <Histogram key={s.name} stat={s} unit={unit} />
    </section>}
    {run.trials.length > 0 && <section className="ade-card">
      <h3>Worst-case trials</h3>
      <small>{run.trials.filter(t => !t.succeeded).length} simulation errors
        {evaluated && " · " + run.trials.filter(t => t.succeeded && !t.passed).length + " spec failures"}</small>
      <div className="table-wrap"><table aria-label="Worst-case trials">
        <thead><tr><th>Spec</th><th>Trial</th><th>Seed</th><th>Value</th><th>Overall</th></tr></thead>
        <tbody>{run.stats.map(stat => {
          const t = run.trials.find(t => t.index === stat.worst_trial_index);
          if (!t) return null;
          return <tr key={stat.name} className={s === stat ? "current" : ""}
            onClick={() => { select(stat.name); inspect(t.index); }}>
            <td data-label="Spec"><button>{stat.name}</button></td><td data-label="Trial">#{t.index}</td><td data-label="Seed">{t.seed}</td>
            <td data-label="Value">{t.measurements[stat.name] == null ? "—" : engineering(t.measurements[stat.name], unitFor(stat.name, stat.unit))}</td>
            <td data-label="Overall" className={!t.succeeded ? "red" : !evaluated ? "muted" : t.passed ? "green" : "red"}>{!t.succeeded ? "Error" : !evaluated ? "N/A" : t.passed ? "Pass" : "Fail"}</td>
          </tr>;
        })}</tbody>
      </table></div>
      <select aria-label="Inspect trial" value={trial ?? ""} onChange={e => inspect(e.target.value === "" ? undefined : +e.target.value)}>
        <option value="">Inspect a trial…</option>
        {run.trials.map(t => <option key={t.index} value={t.index}>#{t.index} · Seed {t.seed} · {!t.succeeded ? "Error" : !evaluated ? "N/A" : t.passed ? "Pass" : "Fail"}</option>)}
      </select>
      {selected && <div className="ade-row">
        {trialNotes(selected, run.stats, run.warning).map(note => <span key={note} className="amber">{note}</span>)}
        {Object.entries(selected.measurements).map(([key, value]) => <code key={key}>{key} = {engineering(value, unitFor(key, run.stats.find(stat => stat.name === key)?.unit))}</code>)}
        {selected.raw_paths?.map(path => <code key={path}>{path}</code>)}
      </div>}
    </section>}
  </>;
}

export type MonteCarloDraft = { projectId: string; config: MonteCarloConfig };

export function monteCarloInputs(project: ProjectManifest, corners: string[], draft?: MonteCarloDraft) {
  return draft?.projectId === project.id ? draft.config : project.analog_setup?.monte_carlo ?? mcDefaults(corners);
}

export function MonteCarlo({ client, project, schema, locked, records, listError, merge, draft, edit }: {
  draft?: MonteCarloDraft; edit: (draft: MonteCarloDraft) => void;
  client: OpenHighwayClient; project: ProjectManifest; schema: ConfigSchema; locked: boolean;
  records: MonteCarloRecord[]; listError: string; merge: (runs: MonteCarloRecord[]) => void;
}) {
  const guard = useRunGuard();
  const corners = cornerOptions(project, schema);
  const config = monteCarloInputs(project, corners, draft);
  const [id, select] = useState("");
  const [busy, wait] = useState(false);
  const [error, fail] = useState("");
  const active = records.find(r => !r.completed && !r.cancelled);
  const run = records.find(r => r.mc_id === id) ?? active ?? records[0];
  const configured = !!String(project.config.specs ?? "").trim();
  const yieldInfo = run && overallYield(run, configured);
  const startFailed = run && (failedToStart(run) || simulationFailed(run));
  async function submit(cancel: boolean) {
    wait(true);
    fail("");
    try {
      const result = cancel && active ? await client.cancelMonteCarlo(active.mc_id) :
        await client.startMonteCarlo({ project, ...config });
      merge([result]);
      select(result.mc_id);
    } catch (e) { fail(String(e)); }
    finally { wait(false); }
  }
  return <div className="ade ade-mc">
    <form className="ade-card" onSubmit={e => { e.preventDefault(); if (!active && !busy && !locked) guard("Monte Carlo", () => void submit(false)); }}>
      <MonteCarloFields value={config} corners={corners} update={config => edit({ projectId: project.id, config })} />
      <div className="ade-row">
        <button className="primary" disabled={locked || busy || !!active || !config.corner}>Run Monte Carlo</button>
        <button className="cancel" type="button" disabled={!active || busy} onClick={() => void submit(true)}>Cancel</button>
        {active && <><progress max={active.total_trials} value={active.completed_trials} />
          <code>{active.completed_trials} / {active.total_trials}</code></>}
      </div>
    </form>
    {(error || listError) && <div className="ade-warning" role="alert">{error || listError}</div>}
    {run ? <>
      <div className="ade-row">
        <select aria-label="Monte Carlo history" value={run.mc_id} onChange={e => select(e.target.value)}>
          {records.map(r => <option key={r.mc_id} value={r.mc_id}>
            {new Date(r.started_at).toLocaleString()} · {r.corner} · {r.mode} · Seed {r.seed}
          </option>)}
        </select>
        <small>
          {!startFailed && (run.cancelled ? "Cancelled · " : run.completed ? "Completed · " : "Running · ")}
          {run.completed_trials} / {run.total_trials}
        </small>
        <b className={yieldInfo.partial || startFailed ? "ade-warning" : "ade-badge"}>
          {!startFailed && "Overall yield "}{yieldInfo.value}
          {yieldInfo.partial && ` · Partial (${run.completed_trials} / ${run.total_trials} trials)`}
        </b>
      </div>
      <Distribution key={run.mc_id} run={run} project={project} />
    </> : configured ? <b className="ade-badge">Overall yield Pending</b> : <small>Run Monte Carlo to measure variation and yield.</small>}
  </div>;
}
