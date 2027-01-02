import type { RunMetrics, RunRecord, StaCornerSummary } from "./contracts/protocol";
import { runOutcome } from "./flowHistory";

// Several corners may report the same offending net. Show the worst count, never a sum.
export function timingOverview(metrics?: RunMetrics, corners: StaCornerSummary[] = []) {
  const extra = metrics?.extra;
  const values = (keys: string[]) => [metrics?.digital, extra, extra?.signoff, extra?.limit_violations, ...corners].flatMap(source =>
    keys.map(k => (source as Record<string, unknown> | undefined)?.[k]).filter((v): v is number => Number.isFinite(v)));
  const hold = values(["hold_wns_ns", "whs_ns"]);
  const slew = Math.max(0, ...values(["max_slew_violations", "max_transition_violations", "max_transition"]));
  const cap = Math.max(0, ...values(["max_cap_violations", "max_capacitance_violations"]));
  return { whs: hold.length ? Math.min(...hold) : undefined, slew, cap };
}

export function pvtStatus(run?: RunRecord, outcome = run && runOutcome(run)) {
  if (run && !run.succeeded) return outcome?.stopped ? "Cancelled" : "Incomplete";
}

// The latest report endpoint stays the same across consecutive runs.
export function timingReportKey(projectId: string, selected?: RunRecord, archivedId?: string, live = false, revision = 0) {
  return JSON.stringify([projectId, selected?.run_id, archivedId, live, revision]);
}
