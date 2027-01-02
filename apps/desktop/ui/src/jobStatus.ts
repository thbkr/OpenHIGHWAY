import { timingOverview } from "./timingOverview";
import { trialNumber } from "./autoTuneModel";
import { clockWarning } from "./flowHistory";
import type {
  AppEvent, AutoTuneRecord, MonteCarloRecord, RegressionRecord, RunRecord, SweepRecord,
} from "./contracts/protocol";

export type Jobs = {
  sweeps: SweepRecord[];
  mcRuns: MonteCarloRecord[];
  tunes: AutoTuneRecord[];
  regressions: RegressionRecord[];
};

const active = (job: { completed: boolean; cancelled: boolean }) => !job.completed && !job.cancelled;

/** One footer label for every background job that is still running. */
export function jobProgress({ sweeps, mcRuns, tunes, regressions }: Jobs) {
  return [
    ...sweeps.filter(active).map(({ points }) => {
      const done = points.filter(p => p.status !== "pending" && p.status !== "running").length;
      return `Sweeping · ${done} / ${points.length}`;
    }),
    ...regressions.filter(active).map(r => `Regression · ${r.completed_tests} / ${r.total_tests}`),
    ...mcRuns.filter(active).map(r => `Monte Carlo · ${r.completed_trials} / ${r.total_trials}`),
    ...tunes.filter(active).map(r => `Auto-Tuning · Trial ${trialNumber(r)} / ${r.max_trials}`),
  ];
}

export type RunResult = { level: "success" | "warning" | "error" | "cancelled"; text: string };

const failingCorners = (run: RunRecord) => {
  const summary = run.metrics.extra?.corner_summary as { failed_corners?: unknown } | undefined;
  return Array.isArray(summary?.failed_corners) ? summary.failed_corners.length : 0;
};

/** The headline for a run that ended in this session. */
export function runResult(run: RunRecord, stopped = false): RunResult {
  const job = run.backend_id === "spice" ? "PVT run" : "Flow";
  // A run up to one stage says nothing about the stages after it.
  const done = run.target_node_id ? `Stage finished (${run.target_node_id})` : job + " finished";
  if (!run.succeeded) return stopped ? { level: "cancelled", text: "Run cancelled" } : { level: "error", text: "Run failed" };
  const { wns_ns, drc_violations, antenna_violations } = run.metrics.digital ?? {};
  const { whs, slew, cap } = timingOverview(run.metrics);
  const issues: string[] = [];
  if (run.backend_id !== "spice" && clockWarning(run.metrics)) issues.push("Clock missing, timing is unconstrained");
  if (wns_ns != null && wns_ns < 0) issues.push(`Timing violation (WNS ${+wns_ns.toFixed(3)} ns)`);
  if (whs != null && whs < 0) issues.push(`Hold violation (WHS ${+whs.toFixed(3)} ns)`);
  for (const [label, count] of [["Slew", slew], ["Capacitance", cap], ["DRC", drc_violations], ["Antenna", antenna_violations]] as const)
    if (count != null && count > 0) issues.push(`${count} ${label} violation${count === 1 ? "" : "s"}`);
  if (issues.length) return { level: "warning", text: [done, ...issues].join(" · ") };
  const corners = failingCorners(run);
  if (corners) return { level: "warning", text: `${done} · ${corners} failing ${corners === 1 ? "corner" : "corners"}` };
  return { level: "success", text: done };
}

/**
 * Error events carry no project ID. The backend quotes the ID of the job that
 * failed, so the job decides which project window reports the error.
 */
export function errorJob(message: string) {
  return message.match(/\b(?:sweep|run|auto-tuner|regression|Monte Carlo analysis) '([^']+)'/i)?.[1];
}

/** The project and job named by an event, for telling this project's jobs from the others. */
export function eventJob(event: AppEvent): { job: string; project: string } | undefined {
  switch (event.event) {
    case "sweep_updated": return { job: event.sweep.sweep_id, project: event.sweep.project_id };
    case "monte_carlo_updated": return { job: event.run.mc_id, project: event.run.project_id };
    case "regression_updated": return { job: event.run.reg_id, project: event.run.project_id };
    case "auto_tune_updated": return { job: event.run.tune_id, project: event.run.project_id };
    case "run_finished": return { job: event.record.run_id, project: event.record.project_id };
  }
}
