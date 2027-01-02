import type { AutoTuneKnob, AutoTuneRecord, ConfigField } from "./contracts/protocol";

export function trialNumber(run: AutoTuneRecord) {
  return run.trials.find(t => t.status === "running")?.index ?? Math.min(run.max_trials, run.completed_trials + 1);
}

export function executionEnvironmentFailed(trials: AutoTuneRecord["trials"]) {
  return trials.length > 0 && trials.every(t => t.status === "failed" &&
    /(?:^|:\s+)(?:runtime execution error|io error):/im.test(t.error ?? ""));
}

export function mergeTunes(previous: AutoTuneRecord[], incoming: AutoTuneRecord[], projectId: string) {
  const runs = new Map(previous.filter(r => r.project_id === projectId).map(r => [r.tune_id, r]));
  for (const run of incoming) {
    if (run.project_id !== projectId) continue;
    const old = runs.get(run.tune_id);
    // A slow history read or start response must never rewind live trials.
    if (old && (old.completed || old.cancelled || old.completed_trials > run.completed_trials ||
      (!run.completed && old.completed_trials === run.completed_trials && old.trials.length > run.trials.length))) continue;
    runs.set(run.tune_id, run);
  }
  return [...runs.values()].sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at)).slice(0, 20);
}

export function knobFor(field: ConfigField, config: Record<string, unknown>): AutoTuneKnob {
  const type = field.field_type;
  if (type.type !== "float" && type.type !== "integer") throw new Error("Select a numeric field.");
  const value = Number(config[field.key] ?? field.default_value ?? type.min ?? 0);
  const step = type.type === "integer" ? 1 : type.step || 0.1;
  const span = Math.max(step, Math.abs(value) * 0.25);
  const round = (n: number) => type.type === "integer" ? Math.round(n) : +n.toPrecision(8);
  return { key: field.key, label: field.label, step,
    min: Math.max(type.min ?? -Infinity, round(value - span)),
    max: Math.min(type.max ?? Infinity, round(value + span)) };
}

export function validKnobs(knobs: AutoTuneKnob[]) {
  return new Set(knobs.map(k => k.key)).size === knobs.length &&
    knobs.every(k => k.key && k.min < k.max && k.step > 0 && [k.min, k.max, k.step].every(Number.isFinite));
}
