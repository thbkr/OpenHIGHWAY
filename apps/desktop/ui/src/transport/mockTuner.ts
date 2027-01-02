import type { AutoTuneKnob, AutoTuneRecord, AutoTuneRequest, AutoTuneTrial, ConfigSchema } from "../contracts/protocol";
import { knobFor, validKnobs } from "../autoTuneModel";

const clockKeys = ["clock_period_ns", "CLOCK_PERIOD"];
const utilKeys = ["core_utilization", "FP_CORE_UTIL"];
const now = () => new Date().toISOString();

export class MockTuner {
  private history = new Map<string, AutoTuneRecord[]>();
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  constructor(private publish: (run: AutoTuneRecord) => void) {}
  list(id: string) { return structuredClone(this.history.get(id) ?? []); }
  clear(id: string) { this.history.delete(id); }

  private update(run: AutoTuneRecord) {
    if (run.completed) {
      run.finished_at = now();
      clearTimeout(this.timers.get(run.tune_id));
      this.timers.delete(run.tune_id);
    }
    this.publish(structuredClone(run));
    return structuredClone(run);
  }
  cancel(id: string) {
    const run = [...this.history.values()].flat().find(r => r.tune_id === id);
    if (!run) throw new Error("Unknown auto-tune run.");
    if (!run.completed) {
      run.completed = run.cancelled = true;
      for (const trial of run.trials) if (trial.status === "running") trial.status = "cancelled";
    }
    return this.update(run);
  }

  start(req: AutoTuneRequest, schema: ConfigSchema) {
    const { project, objective = "close_timing" } = req;
    const previous = this.history.get(project.id) ?? [];
    if (previous.some(r => !r.completed)) throw new Error("Auto-tune already active.");
    const fields = schema.sections.flatMap(s => s.fields).filter(f => ["float", "integer"].includes(f.field_type.type));
    const defaults = fields.filter(f => [...clockKeys, ...utilKeys].includes(f.key));
    const knobs = req.knobs?.length ? req.knobs : (defaults.length ? defaults : fields.slice(0, 1)).map(f => knobFor(f, project.config));
    if (!knobs.length || !validKnobs(knobs) || knobs.some(k => !fields.some(f => f.key === k.key))) throw new Error("Invalid tuning knobs.");
    const run: AutoTuneRecord = {
      project_id: project.id, backend_id: project.backend_id, pdk: project.pdk, tune_id: crypto.randomUUID(),
      objective, knobs, max_trials: Math.min(50, Math.max(2, req.max_trials ?? 8)), started_at: now(),
      completed: false, converged: false, cancelled: false, completed_trials: 0, trials: [],
    };
    this.history.set(project.id, [run, ...previous.slice(0, 19)]);
    const clock = knobs.find(k => clockKeys.includes(k.key)), util = knobs.find(k => utilKeys.includes(k.key));
    const config = { ...Object.fromEntries(fields.map(f => [f.key, Number(f.default_value)])), ...project.config };
    const baseline = Object.fromEntries(knobs.map(k => [k.key, Number(config[k.key] ?? k.min)]));
    const visited = new Set<string>();
    let best = -Infinity;

    const launch = (values: Record<string, number>, rationale: string) => {
      visited.add(JSON.stringify(values));
      const trial: AutoTuneTrial = { index: run.trials.length + 1, overrides: values, rationale, status: "running", constraints_met: false };
      run.trials.push(trial);
      this.timers.set(run.tune_id, setTimeout(() => {
        const options = { ...config, ...values };
        const period = Number(options.clock_period_ns ?? options.CLOCK_PERIOD ?? 10);
        const density = Number(options.core_utilization ?? options.FP_CORE_UTIL ?? 40);
        const wns = +(period - 10.35 - (density - 40) * .01).toFixed(4);
        const drc = Math.max(0, Math.ceil(density - 75));
        const freq = 1000 / Math.max(.01, period), area = 1750000 / Math.max(1, density);
        const power = (3 + .07 * freq + (density - 40) ** 2 * .006) * (Number(options.vdd_v ?? 1.8) / 1.8) ** 2;
        trial.metrics = { analog_corners: [], extra: {}, digital: { wns_ns: wns, hold_wns_ns: .04,
          drc_violations: drc, fmax_mhz: freq, die_area_um2: area, total_power_mw: power } };
        trial.status = "succeeded";
        trial.duration_ms = 420;
        trial.constraints_met = (req.require_timing_clean === false || wns >= 0) && (req.require_drc_clean === false || !drc);
        trial.score = { close_timing: wns, max_fmax: freq, min_area: -area, min_power: -power,
          balanced_ppa: freq / 100 - area / 50000 - power / 10,
          meet_specs: -power, max_gain: -power, max_bandwidth: -power }[objective];
        if (trial.constraints_met && trial.score > best) {
          best = trial.score;
          run.best_trial_index = trial.index;
          run.best_overrides = values;
        }
        run.completed_trials++;
        const tryNext = (k: AutoTuneKnob, delta: number, reason: string) => {
          const value = k.min + Math.round((values[k.key] + delta - k.min) / k.step) * k.step;
          const next = { ...values, [k.key]: +Math.max(k.min, Math.min(k.max, value)).toPrecision(9) };
          if (visited.has(JSON.stringify(next))) return false;
          launch(next, reason);
          return true;
        };
        if (trial.constraints_met && objective === "close_timing") run.converged = true;
        else if (run.completed_trials < run.max_trials) {
          const changed = (drc && util && tryNext(util, -Math.max(drc, util.step), "Reduce utilization to clear routing DRC")) ||
            (wns < 0 && clock && tryNext(clock, -wns + clock.step / 2, "Relax clock period by the measured setup deficit plus margin")) ||
            (objective === "max_fmax" && clock && tryNext(clock, -clock.step, "Tighten the clean clock period")) ||
            (objective === "min_area" && util && tryNext(util, util.step, "Increase utilization to reduce area")) ||
            knobs.some(k => tryNext(k, k.step, "Explore higher " + k.label) || tryNext(k, -k.step, "Explore lower " + k.label));
          run.converged = !changed;
        }
        run.completed = run.converged || run.completed_trials >= run.max_trials;
        this.update(run);
      }, 420));
    };
    launch(baseline, "Baseline configuration");
    return this.update(run);
  }
}
