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
export function artifactTarget(paths: string[], runs: RunRecord[], live?: Scope): Scope | undefined {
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
  // A completed live stage can replace a shared workspace file before its run enters history.
  if (live && (!libreLane || live.backend_id === "librelane")) return live;
  return latest;
}

export function checkpointsFor(checkpoints: StageCheckpoint[], runs: RunRecord[], target: Scope, opened: Scope,
  completed?: string[]) {
  return checkpoints.filter(cp => {
    const paths = checkpointPaths(cp);
    const owner = artifactTarget(paths, runs, completed?.includes(cp.node_id) ? target : undefined);
    if (owner) return sameTarget(owner, target);
    if (paths.some(path => /(?:^|[\\/])runs[\\/]openhighway[\\/]/i.test(path)) && target.backend_id !== "librelane")
      return false;
    return sameTarget(opened, target);
  });
}

// A stage may publish a checkpoint before its metrics, or vice versa.
// Only advance past a reported document if it belongs to an earlier completed stage.
export function liveLayoutFile(document: string, checkpoints: StageCheckpoint[], completed?: string[]) {
  if (!completed) return document;
  const ready = checkpoints.filter(cp => completed.includes(cp.node_id) && (cp.gds_path || cp.def_path));
  if (document && !ready.some(cp => cp.def_path === document || cp.gds_path === document)) return document;
  const latest = ready.at(-1);
  return latest?.gds_path || latest?.def_path || document;
}

/** Parallel stages overlap. A replay may already contain earlier node timestamps. */
export function liveRuntime(nodes: FlowNode[], now: number, startedAt?: string) {
  let start = Date.parse(startedAt ?? "");
  for (const node of nodes) {
    const at = Date.parse(node.started_at ?? "");
    if (Number.isFinite(at) && (!Number.isFinite(start) || at < start)) start = at;
  }
  return Number.isFinite(start) ? Math.max(0, now - start) : 0;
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

// RunRecord stores total time only. Retain the timestamps seen by this viewer
// and use the span of persisted stage logs for older runs.
type StageTimes = Record<string, [string, string]>;
const timingKey = (run: RunRecord) => "ohw.stage-times." + JSON.stringify([run.project_id, run.backend_id, run.pdk]);

function savedTimes(run: RunRecord): [string, StageTimes][] {
  try {
    const entries = JSON.parse(localStorage.getItem(timingKey(run)) ?? "[]");
    return Array.isArray(entries) ? entries : [];
  } catch { return []; }
}

export function rememberTimes(run: RunRecord, nodes: FlowNode[]) {
  const times = Object.fromEntries(nodes.flatMap(n => n.started_at && n.finished_at ?
    [[n.id, [n.started_at, n.finished_at]]] : []));
  if (!Object.keys(times).length) return;
  try {
    const older = savedTimes(run).filter(([id]) => id !== run.run_id);
    localStorage.setItem(timingKey(run), JSON.stringify([[run.run_id, times], ...older.slice(0, 49)]));
  } catch { /* Logs remain available when browser storage is full or disabled. */ }
}

export function stageTimes(nodes: FlowNode[], run: RunRecord, logs: LogLine[]) {
  const times = new Map<string, [string, string]>();
  for (const { node_id, timestamp } of logs) {
    const at = Date.parse(timestamp);
    if (!node_id || !Number.isFinite(at)) continue;
    const [start, end] = times.get(node_id) ?? [timestamp, timestamp];
    times.set(node_id, [at < Date.parse(start) ? timestamp : start, at > Date.parse(end) ? timestamp : end]);
  }
  const saved = savedTimes(run).find(entry => entry?.[0] === run.run_id)?.[1];
  return nodes.map(node => {
    const span = saved?.[node.id] ?? times.get(node.id);
    if (!span || !(Date.parse(span[1]) >= Date.parse(span[0])) || node.started_at) return node;
    return { ...node, started_at: span[0], finished_at: span[1] };
  });
}
