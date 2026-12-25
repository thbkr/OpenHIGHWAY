import type { FlowNode, LogLine, RunRecord, StageCheckpoint } from "./contracts/protocol";

export function runDuration(run?: RunRecord & { duration_ms?: number }) {
  if (!run) return;
  const ms = run.duration_ms ?? (run.duration_secs == null
    ? Date.parse(run.finished_at ?? "") - Date.parse(run.started_at)
    : run.duration_secs * 1000);
  return Number.isFinite(ms) && ms >= 0 ? ms : undefined;
}

// The executor records cancellation as a warning, and stage failures as errors.
export function runOutcome(run: RunRecord & { cancelled?: boolean }, logs: LogLine[] = []) {
  const failed = new Set<string>();
  const cancelled = new Set<string>();
  let stopped = run.cancelled || run.metrics?.extra?.cancelled === true || /\bcancell?ed(?: by user)?[.)]?$/i.test(run.label);
  const failure = run.metrics?.extra?.failed_node_id;
  if (typeof failure === "string") failed.add(failure);
  for (const line of logs) {
    if (line.severity === "warning" && /^(?:(?:simulation|flow|run) )?cancell?ed(?: by (?:the )?user)?[.!]?$/i.test(line.text.trim())) {
      stopped = true;
      if (line.node_id) cancelled.add(line.node_id);
    } else if (line.severity === "error" && line.node_id) failed.add(line.node_id);
  }
  return { failed, cancelled, stopped: !run.succeeded && stopped };
}

// Checkpoints belong to the current workspace, never to an older run.
export function hydrateStages(nodes: FlowNode[], checkpoints: StageCheckpoint[], run?: RunRecord, latest = true,
  outcome = run && runOutcome(run)) {
  const byId = new Map(nodes.map(n => [n.id, n]));
  const completed = new Set<string>();
  const interrupted = new Set(run?.succeeded ? [] : [...(outcome?.failed ?? []), ...(outcome?.cancelled ?? [])]);
  const blocked = new Set(interrupted);
  // A checkpoint downstream of a failed stage can only belong to a different run.
  function complete(id: string): boolean {
    if (completed.has(id)) return true;
    const node = byId.get(id);
    if (!node || blocked.has(id)) return false;
    blocked.add(id);
    if (node.depends_on && !node.depends_on.every(complete)) return false;
    blocked.delete(id);
    completed.add(id);
    return true;
  }
  const target = run?.label.match(/\(to (.+)\)$/)?.[1];
  if (run?.succeeded) {
    if (target) complete(target);
    else nodes.forEach(n => complete(n.id));
  } else {
    if (latest) checkpoints.forEach(({ node_id }) => complete(node_id));
    // An executor error or cancellation during a stage implies its prerequisites ran.
    interrupted.forEach(id => byId.get(id)?.depends_on?.forEach(complete));
  }
  return nodes.map(n => {
    if (n.status !== "pending") return n;
    if (!run?.succeeded && outcome?.cancelled.has(n.id)) return { ...n, status: "cancelled" as const };
    if (!run?.succeeded && outcome?.failed.has(n.id)) return { ...n, status: "failed" as const };
    return completed.has(n.id) ? { ...n, status: "succeeded" as const } : n;
  });
}
