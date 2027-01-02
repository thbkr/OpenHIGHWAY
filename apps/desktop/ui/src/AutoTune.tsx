import { SweepWarnings } from "./SweepWarnings";
import { friendlyError } from "./friendlyError";
import { useEffect, useState } from "react";
import { Play, Plus, X } from "lucide-react";
import type { AutoTuneKnob, AutoTuneObjective, AutoTuneRecord, ConfigField, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { useRunGuard } from "./SaveGuard";
import { power } from "./engineering";
import { executionEnvironmentFailed, knobFor, trialNumber, validKnobs } from "./autoTuneModel";

const objectives: Record<AutoTuneObjective, string> = {
  close_timing: "Close Timing", max_fmax: "Max Fmax", min_area: "Min Area",
  min_power: "Min Power", balanced_ppa: "Balanced PPA",
  meet_specs: "Meet Specs", max_gain: "Max Gain", max_bandwidth: "Max Bandwidth",
};
const fmt = (value?: number | null) => value == null ? "—" : String(+value.toPrecision(5));

export type TuneProps = {
  tunes: AutoTuneRecord[];
  mergeTunes: (runs: AutoTuneRecord[]) => void;
  connected: boolean;
  jobsActive: boolean;
};

export function AutoTune({ client, project, fields, locked, apply, tunes, mergeTunes, connected, jobsActive }: TuneProps & {
  client: OpenHighwayClient; project: ProjectManifest; fields: ConfigField[]; locked: boolean;
  apply: (config: ProjectManifest["config"]) => void;
}) {
  const guard = useRunGuard();
  const [objective, choose] = useState<AutoTuneObjective>("close_timing");
  const [limit, setLimit] = useState(8);
  const [timing, setTiming] = useState(true);
  const [drc, setDrc] = useState(true);
  const [knobs, edit] = useState<AutoTuneKnob[]>([]);
  const [selected, select] = useState("");
  const [busy, pending] = useState(false);
  const [error, fail] = useState("");
  const [listError, report] = useState("");
  const [lockClock, lock] = useState(false);
  const label = (key: string) => fields.find(f => f.key === key)?.label ?? key;
  const settings = (values: Record<string, unknown>) =>
    Object.entries(values).map(([key, value]) => label(key) + " = " + value).join(" · ");
  const clock = (key: string) => key === "clock_period_ns" || key === "CLOCK_PERIOD";
  const numeric = fields.filter(f => (!lockClock || !clock(f.key)) && ["float", "integer"].includes(f.field_type.type));
  const unused = numeric.filter(f => !knobs.some(k => k.key === f.key));
  const active = tunes.find(r => !r.completed && !r.cancelled);
  const runningTrial = active?.trials.find(t => t.status === "running");
  const run = tunes.find(r => r.tune_id === selected) ?? active ?? tunes[0];
  const noValidTrial = run?.completed && !run.cancelled && !run.converged && run.best_trial_index == null;
  const best = noValidTrial ? undefined : run?.best_overrides;
  const compatible = run?.backend_id === project.backend_id && run.pdk === project.pdk;
  const utilization = numeric.find(f => f.key === "core_utilization" || f.key === "FP_CORE_UTIL");
  // An empty knob list asks the backend to vary the clock too.
  const effective = lockClock && !knobs.length && utilization ? [knobFor(utilization, project.config)] : knobs;
  const valid = (!lockClock || effective.length > 0) && validKnobs(effective);

  useEffect(() => {
    let current = true;
    client.listAutoTunes(project.id).then(records => {
      if (current) { mergeTunes(records); report(""); }
    }, e => { if (current) report(friendlyError(e)); });
    return () => { current = false; };
  }, [client, project.id, mergeTunes, connected]);

  async function submit(cancel: boolean) {
    pending(true);
    fail("");
    try {
      const record = cancel && active ? await client.cancelAutoTune(active.tune_id) :
        await client.startAutoTune({ project, objective, max_trials: limit, knobs: effective,
          require_timing_clean: timing, require_drc_clean: drc });
      mergeTunes([record]);
      select(record.tune_id);
    } catch (e) { fail(friendlyError(e)); }
    finally { pending(false); }
  }

  return <div className="ade lab-panel tuner">
    <form className="ade-card" onSubmit={e => { e.preventDefault(); if (!locked && !jobsActive && !busy && !active && valid) guard("Auto-Tune", () => void submit(false)); }}>
      <h3>Adaptive PPA Auto-Tuner</h3>
      <SweepWarnings project={project} axes={effective.length ? effective : numeric} />
      <div className="ade-fields">
        <label><input type="checkbox" checked={lockClock} onChange={e => {
          lock(e.target.checked);
          if (e.target.checked) edit(knobs.filter(k => !clock(k.key)));
        }} />Lock Clock Period</label>
        <label>Objective<select value={objective} onChange={e => choose(e.target.value as AutoTuneObjective)}>
          {Object.entries(objectives).map(([key, label]) => <option value={key} key={key}>{label}</option>)}
        </select></label>
        <label>Max Trials<input type="number" min={2} max={50} required value={limit || ""} onChange={e => setLimit(+e.target.value)} /></label>
        <label><input type="checkbox" checked={timing} onChange={e => setTiming(e.target.checked)} />Require Timing Clean</label>
        <label><input type="checkbox" checked={drc} onChange={e => setDrc(e.target.checked)} />Require DRC Clean</label>
      </div>
      <div className="ade-row">
        <button type="button" disabled={!unused.length} onClick={() => edit([...knobs, knobFor(unused[0], project.config)])}><Plus />Add Knob</button>
        {!knobs.length && <small>Default knobs · {lockClock ? "Core Utilization" : "Clock Period, Core Utilization"}</small>}
        {!valid && <small className="red">{!effective.length ? "Add a non-clock knob to start." : "Min must be below Max and Step must be positive."}</small>}
      </div>
      {knobs.map(k => {
        const field = numeric.find(f => f.key === k.key)!;
        const type = field.field_type;
        const replace = (next: AutoTuneKnob) => edit(knobs.map(v => v === k ? next : v));
        return <div className="ade-fields knob" key={k.key}>
          <label>Key<select aria-label="Key" value={k.key} onChange={e => replace(knobFor(numeric.find(f => f.key === e.target.value)!, project.config))}>
            {[field, ...unused].map(f => <option key={f.key} value={f.key}>{f.label}</option>)}
          </select></label>
          {(["min", "max", "step"] as const).map(key => <label key={key}>{key[0].toUpperCase() + key.slice(1)}
            <input type="number" required step={type.type === "integer" ? 1 : "any"}
              min={key !== "step" && "min" in type ? type.min ?? undefined : undefined}
              max={key !== "step" && "max" in type ? type.max ?? undefined : undefined}
              value={Number.isFinite(k[key]) ? k[key] : ""} onChange={e => replace({ ...k, [key]: e.target.valueAsNumber })} />
          </label>)}
          <button type="button" aria-label={"Remove " + field.label} onClick={() => edit(knobs.filter(v => v !== k))}><X /></button>
        </div>;
      })}
      {active && runningTrial && <div className="active-trial">
        <b>Trial {trialNumber(active)} / {active.max_trials} · Running</b>
        <code>{settings(runningTrial.overrides) || "Baseline settings"}</code>
      </div>}
      <div className="ade-row actions">
        <button className="primary" disabled={locked || jobsActive || busy || !!active || !valid}><Play />Start Auto-Tune</button>
        <button className="cancel" type="button" disabled={busy || !active} onClick={() => void submit(true)}>Cancel</button>
        {active && <button type="button" onClick={() => select(active.tune_id)}>Running · {trialNumber(active)} / {active.max_trials}</button>}
      </div>
    </form>
    {(error || listError) && <div role="alert" className="red">{error || listError}</div>}
    {run && <section className="ade-card">
      <div className="ade-row">
        <select aria-label="Auto-Tune history" value={run.tune_id} onChange={e => select(e.target.value)}>
          {tunes.map(r => <option key={r.tune_id} value={r.tune_id}>{objectives[r.objective]} · {new Date(r.started_at).toLocaleString()} · {r.pdk}</option>)}
        </select>
        <progress aria-label="Trial progress" value={run.completed_trials} max={run.max_trials} />
        <span>{run.completed_trials} / {run.max_trials}</span>
        <span role="status" className={"ade-badge" + (run.converged ? " saturation" : "")}>
          {run.cancelled ? "Cancelled" : run.converged ? "Converged" : noValidTrial ? "No valid trial" : run.completed ? "Completed" : "Running"}
        </span>
      </div>
      {noValidTrial && <small className="amber">{executionEnvironmentFailed(run.trials)
        ? "Trials could not run because the execution environment failed. Review the error below and check Environment Doctor before retrying."
        : "No trial met the constraints. Review failed trials or relax the constraints before retrying."}</small>}
      <div className="ade-row">
        <h3>Trial Trajectory</h3>
        {best && <code className="green">{settings(best)}</code>}
        <button className="push purple" disabled={locked || !!active || !compatible || !best || !Object.keys(best).length}
          onClick={() => best && apply(best)}>Apply Best Settings</button>
      </div>
      {!compatible && <small>Switch to {run.backend_id} · {run.pdk} to apply these settings.</small>}
      <div className="table-wrap"><table aria-label="Trial Trajectory">
        <thead><tr>{["Trial", "Overrides", "Rationale", "Score", "Constraints Met", "WNS (ns)", "Fmax (MHz)", "Area (µm²)", "DRC", "Power"].map(s => <th key={s}>{s}</th>)}</tr></thead>
        <tbody>{run.trials.map(t => {
          const m = t.metrics?.digital;
          return <tr key={t.index} className={t === runningTrial ? "running-trial" : t.index === run.best_trial_index ? "current" : ""}>
            <td data-label="Trial">{t.index === run.best_trial_index && "★ "}{t.index} · {t.status}</td>
            <td data-label="Overrides">{settings(t.overrides) || "Baseline"}</td>
            <td data-label="Rationale">{t.rationale}{t.error && <div className="red trial-error">{t.error}</div>}</td>
            <td data-label="Score">{fmt(t.score)}</td>
            <td data-label="Constraints Met" className={t.constraints_met ? "green" : "muted"}>{t.status === "succeeded" ? t.constraints_met ? "Yes" : "No" : "—"}</td>
            <td data-label="WNS (ns)">{fmt(m?.wns_ns)}</td><td data-label="Fmax (MHz)">{fmt(m?.fmax_mhz)}</td>
            <td data-label="Area (µm²)">{fmt(m?.die_area_um2)}</td><td data-label="DRC">{fmt(m?.drc_violations)}</td>
            <td data-label="Power">{power(m?.total_power_mw)}</td>
          </tr>;
        })}</tbody>
      </table></div>
    </section>}
  </div>;
}
