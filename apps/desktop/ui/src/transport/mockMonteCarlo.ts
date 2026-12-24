import type { MonteCarloRecord, MonteCarloRequest, MonteCarloSpecStats, MonteCarloTrial } from "../contracts/protocol";
import { corners } from "../demo";

type Spec = { name: string; unit: string; nominal: number; spread: number; limit_min?: number; limit_max?: number };
const passes = (s: Spec, n: number) => n >= (s.limit_min ?? -Infinity) && n <= (s.limit_max ?? Infinity);

function statistics(s: Spec, trials: MonteCarloTrial[]): MonteCarloSpecStats {
  const { name, unit, limit_min, limit_max } = s;
  const values = trials.map(t => t.measurements[name]);
  const sorted = [...values].sort((a, b) => a - b);
  const n = values.length, min = sorted[0], max = sorted[n - 1];
  const mean = min === max ? min : values.reduce((a, b) => a + b, 0) / n;
  const std_dev = Math.sqrt(values.reduce((sum, v) => sum + (v - mean) ** 2, 0) / Math.max(1, n - 1));
  function percentile(p: number) {
    const k = (n - 1) * p, i = Math.floor(k);
    return sorted[i] + (sorted[Math.ceil(k)] - sorted[i]) * (k - i);
  }
  const width = (max - min || 1) / 12;
  const start = min === max ? min - .5 : min;
  const bins = Array.from({ length: 12 }, (_, i) =>
    ({ low: start + i * width, high: start + (i + 1) * width, count: 0, pass_count: 0 }));
  let worst = 0, margin = Infinity, passed_count = 0;
  values.forEach((v, i) => {
    const bin = bins[Math.min(11, Math.floor((v - start) / width))];
    bin.count++;
    if (passes(s, v)) { bin.pass_count++; passed_count++; }
    const distance = Math.min(v - (limit_min ?? -Infinity), (limit_max ?? Infinity) - v);
    if (distance < margin) { worst = i; margin = distance; }
  });
  return { name, unit, sample_count: n, mean, min, max, std_dev, p05: percentile(.05), median: percentile(.5),
    p95: percentile(.95), sigma3_low: mean - 3 * std_dev, sigma3_high: mean + 3 * std_dev, limit_min, limit_max,
    passed_count, yield_pct: 100 * passed_count / n, worst_trial_index: trials[worst].index, bins };
}

export class MockMonteCarlo {
  private records = new Map<string, MonteCarloRecord>();
  constructor(private emit: (run: MonteCarloRecord) => void) {}

  list(projectId: string) {
    return structuredClone([...this.records.values()].filter(r => r.project_id === projectId));
  }
  cancel(id: string) {
    const run = this.records.get(id);
    if (!run) throw new Error("Unknown Monte Carlo run.");
    if (!run.completed) {
      Object.assign(run, { cancelled: true, completed: true, finished_at: new Date().toISOString() });
      this.emit(structuredClone(run));
    }
    return structuredClone(run);
  }
  start({ project, seed, corner, mode, trials, max_parallel }: MonteCarloRequest) {
    if (!Number.isInteger(trials) || trials < 2) throw new Error("At least two trials are required.");
    if (this.list(project.id).some(r => !r.completed)) throw new Error("Monte Carlo already running.");
    const c = corners.find(c => c.corner_name === corner) ?? corners[0];
    const specs: Spec[] = [
      { name: "dc_gain_db", unit: "dB", nominal: c.dc_gain_db!, spread: 3.5, limit_min: 65 },
      { name: "phase_margin_deg", unit: "°", nominal: c.phase_margin_deg!, spread: 6, limit_min: 60 },
      { name: "power_mw", unit: "mW", nominal: c.power_mw!, spread: .09, limit_max: 1.35 },
    ];
    for (const match of String(project.config.specs ?? "").matchAll(/(\w+)\s*(>=|<=)\s*([-+.\deE]+)/g)) {
      const spec = specs.find(s => s.name === match[1]);
      if (spec && Number.isFinite(+match[3])) spec[match[2] === ">=" ? "limit_min" : "limit_max"] = +match[3];
    }
    const run: MonteCarloRecord = { mc_id: crypto.randomUUID(), project_id: project.id, seed, corner, mode,
      total_trials: Math.min(1000, trials), completed_trials: 0, passed_trials: 0, overall_yield_pct: 0,
      started_at: new Date().toISOString(), completed: false, cancelled: false, stats: [], trials: [] };
    this.records.set(run.mc_id, run);
    const scale = mode === "both" ? 1.4 : mode === "process" ? 1.15 : 1;
    function trial(index: number) {
      // Mix adjacent trial seeds before taking the first Box-Muller sample.
      let state = Math.imul(seed + index, 0x9e3779b1);
      function random() {
        state = (Math.imul(1664525, state) + 1013904223) >>> 0;
        return state / 2 ** 32;
      }
      const measurements: Record<string, number> = {};
      for (const s of specs) {
        const z = Math.cos(2 * Math.PI * random()) * Math.sqrt(-2 * Math.log(1 - random()));
        measurements[s.name] = s.nominal + z * s.spread * scale;
      }
      const passed = specs.every(s => passes(s, measurements[s.name]));
      if (passed) run.passed_trials++;
      run.trials.push({ index, seed: seed + index, succeeded: true, passed, measurements });
    }
    const step = () => {
      if (run.completed) return;
      const batch = Math.max(1, Math.min(max_parallel ?? 32, Math.ceil(run.total_trials / 30)));
      const stop = Math.min(run.total_trials, run.completed_trials + batch);
      while (run.completed_trials < stop) trial(run.completed_trials++);
      run.stats = specs.map(s => statistics(s, run.trials));
      run.overall_yield_pct = 100 * run.passed_trials / stop;
      run.completed = stop === run.total_trials;
      if (run.completed) run.finished_at = new Date().toISOString();
      else setTimeout(step, 85);
      this.emit(structuredClone(run));
    };
    setTimeout(step, 85);
    return structuredClone(run);
  }
}
