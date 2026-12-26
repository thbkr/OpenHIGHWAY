import type { FlowDiagnostic, FlowNode, LogLine, RunMetrics, RunRecord, StageCheckpoint } from "./contracts/protocol";

type Scope = Pick<RunRecord, "backend_id" | "pdk">;

export function sameTarget(a: Scope, b: Scope) {
  return a.backend_id === b.backend_id && a.pdk === b.pdk;
}

// History is oldest first. Reviewing another PDK must not change the active flow.
export function runSelection(runs: RunRecord[], target: Scope, review?: string, live = false) {
  const latest = runs.filter(run => sameTarget(run, target)).at(-1);
  const current = live ? undefined : latest;
  const selected = runs.find(run => run.run_id === review && run.backend_id === target.backend_id) ?? current;
  const navigatorRun = selected && sameTarget(selected, target) ? selected : current;
  return { latest, selected, navigatorRun };
}

export function pathPdk(path?: string | null) {
  return path?.match(/(?:^|[\\/])(?:results|reports|logs|objects)[\\/]([^\\/]+)[\\/]/i)?.[1];
}

export function checkpointPaths(cp: StageCheckpoint) {
  return [cp.gds_path, cp.def_path, cp.odb_path].filter((p): p is string => !!p);
}

// StageCheckpoint has no run ID or PDK. Prefer evidence in the files themselves
// over the latest project layout, which can be from a different backend.
export function artifactTarget(paths: string[], runs: RunRecord[]): Scope | undefined {
  const files = paths.map(path => path.replaceAll("\\", "/"));
  const pdk = files.map(pathPdk).find(Boolean);
  if (pdk) return { backend_id: "orfs", pdk };

  const libreLane = files.some(path => /(^|\/)runs\/openhighway\//i.test(path));
  const parts = new Set(files.flatMap(path => path.split("/")));
  let latest: RunRecord | undefined;
  for (let i = runs.length - 1; i >= 0; i--) {
    const run = runs[i];
    if (libreLane && run.backend_id !== "librelane") continue;
    if (run.layout_snapshot_path && files.includes(run.layout_snapshot_path.replaceAll("\\", "/"))) return run;
    const doc = run.metrics.extra.layout_document;
    if (typeof doc === "string" && files.includes(doc.replaceAll("\\", "/"))) return run;
    if (parts.has(run.run_id)) return run;
    if (!latest || (!latest.metrics.extra.layout_document && doc)) latest = run;
  }
  return latest;
}

export function checkpointsFor(checkpoints: StageCheckpoint[], runs: RunRecord[], target: Scope, opened: Scope) {
  return checkpoints.filter(cp => {
    const paths = checkpointPaths(cp);
    const owner = artifactTarget(paths, runs);
    if (owner) return sameTarget(owner, target);
    if (paths.some(path => /(?:^|[\\/])runs[\\/]openhighway[\\/]/i.test(path)) && target.backend_id !== "librelane")
      return false;
    return sameTarget(opened, target);
  });
}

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

const clockMissing = /\bunconstrained\b|\bno clocks?\b|\b(?:missing|undefined|unknown)[ _.-]clock|\bclock(?:[ _]port)?\b[^.]*\b(?:missing|not[ _]found|not defined|undefined)\b/i;

/** Why the timing of a digital run says nothing: no clock constrains it. `port` is the clock port of the project. */
export function clockWarning(metrics?: Pick<RunMetrics, "extra">, diagnostics: FlowDiagnostic[] = [], port = "") {
  const text = metrics?.extra?.clock_warning;
  if (typeof text === "string" && text.trim()) return text.trim();
  if (text === true) return "The clock is missing, so the timing is unconstrained.";
  const found = diagnostics.find(d => clockMissing.test(d.title) || clockMissing.test(d.rule_id.replaceAll("_", " ")));
  if (found) return found.summary || found.title;
  // OpenSTA only names the port that the constraints were looking for.
  if (port && diagnostics.some(d => /\bport '([^']+)' not found/i.exec(d.evidence ?? "")?.[1] === port))
    return `Clock port '${port}' was not found, so the timing is unconstrained.`;
}

/** Without a clock, a signoff that has finished did not check any timing. */
export function markUnclocked(nodes: FlowNode[]) {
  return nodes.map(node => node.status === "succeeded" && (node.kind === "finishing" || /sign-?off|\bSTA\b/i.test(node.group + " " + node.label))
    ? { ...node, status: "succeeded_with_warnings" as const } : node);
}

export function runTarget(run: RunRecord) {
  return run.target_node_id || run.label.match(/\(to (.+)\)$/)?.[1];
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
  const target = run && runTarget(run);
  if (run?.succeeded) {
    if (target) complete(target);
    else nodes.forEach(n => complete(n.id));
  } else {
    if (latest) checkpoints.forEach(({ node_id }) => complete(node_id));
    // An executor error or cancellation during a stage implies its prerequisites ran.
    interrupted.forEach(id => byId.get(id)?.depends_on?.forEach(complete));
  }
  // A SPICE process can exit successfully while a specification fails.
  const warnings = new Set((run?.metrics?.analog_corners ?? [])
    .filter(c => !c.passed || c.warnings?.length).map(c => c.corner_name));
  return nodes.map(n => {
    if (n.status !== "pending" && n.status !== "succeeded") return n;
    if (!run?.succeeded && outcome?.cancelled.has(n.id)) return { ...n, status: "cancelled" as const };
    if (!run?.succeeded && outcome?.failed.has(n.id)) return { ...n, status: "failed" as const };
    const corner = /^(?:sim|corner)_(.+)$/.exec(n.id)?.[1];
    const summary = n.id === "summarize" && (completed.has(n.id) || n.status === "succeeded");
    if (warnings.size && (summary || (corner && warnings.has(corner))))
      return { ...n, status: "succeeded_with_warnings" as const };
    return completed.has(n.id) ? { ...n, status: "succeeded" as const } : n;
  });
}
