import { filesChanged } from "./workspaceChanges";
import { friendlyError } from "./friendlyError";
import { rememberTimes, runOutcome, runSelection, sameTarget } from "./flowHistory";
import { errorJob, eventJob, jobProgress, runResult } from "./jobStatus";
import { mergeTunes } from "./autoTuneModel";
import { mergeRegressions } from "./regressionModel";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  AppEvent, AutoTuneRecord,
  FlowGraph, FlowResumeOptions,
  FlowNode,
  LogLine,
  ProjectManifest,
  RunMetrics,
  RunRecord,
  RegressionRecord,
  MonteCarloRecord,
  SweepRecord,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

// Snapshots and start responses can arrive after progress or cancellation.
export function mergeMonteCarlo(previous: MonteCarloRecord[], incoming: MonteCarloRecord[]) {
  const runs = new Map(previous.map(run => [run.mc_id, run]));
  for (const run of incoming) {
    const old = runs.get(run.mc_id);
    if (!old || (!old.completed && run.completed_trials >= old.completed_trials)) runs.set(run.mc_id, run);
  }
  return [...runs.values()].sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at));
}

const emptyLogs: LogLine[] = [];

type Session = {
  nodes: FlowNode[];
  logs: LogLine[];
  runId?: string;
  startedAt?: string;
  active?: boolean;
  cancelling?: boolean;
  metrics?: RunMetrics;
};

function update(session: Session, event: AppEvent, now: string): Session {
  if (event.event === "run_started") {
    // Replayed on reconnect or stream lag. Replace statuses, retain logs already received.
    const previous = session.runId === event.run_id ? session : { logs: [] };
    return { ...previous, nodes: event.graph.nodes, runId: event.run_id, active: true,
      startedAt: session.runId === event.run_id ? session.startedAt ?? now : now };
  }
  if (event.event === "run_finished") {
    if (event.record.run_id !== session.runId) return session;
    return { ...session, active: false, cancelling: false, metrics: event.record.metrics };
  }
  if (!("run_id" in event) || event.run_id !== session.runId) return session;
  switch (event.event) {
    case "node_status_changed": {
      const { node_id, status } = event;
      const nodes = session.nodes.map((node) => {
        if (node.id !== node_id) return node;
        if (status === "pending" || status === "queued") return { ...node, status };
        if (status === "running") return { ...node, status, started_at: now };
        return { ...node, status, finished_at: now };
      });
      return { ...session, nodes };
    }
    case "log_batch":
      return { ...session, logs: session.logs.concat(event.lines) };
    case "run_metrics_updated":
      return { ...session, metrics: event.metrics };
  }
}

// A live subscription can deliver workspace and job events even when planning failed.
type Subscription = { graph?: FlowGraph } | null | undefined;
export function flowConnection(subscription: Subscription, graph?: FlowGraph) {
  return {
    connected: !!subscription,
    disconnected: subscription === null,
    planReady: !!graph && subscription?.graph === graph,
  };
}

export function useFlow(client: OpenHighwayClient, project: ProjectManifest, graph: FlowGraph | undefined,
  initialRuns: RunRecord[], sampleSession?: (graph: FlowGraph) => Session,
  onPhysicalLog?: (kind: "verify" | "pex", text?: string) => void) {
  const [tunes, setTunes] = useState<AutoTuneRecord[]>([]);
  const [cosimLogs, setCosimLogs] = useState<LogLine[]>([]);
  const [regressions, setRegressions] = useState<RegressionRecord[]>([]);
  const activeProject = useRef(project.id);
  // Error events name a job but not its project. Remember who owns each job, and
  // hold an error from an unknown job until an event or a response claims it.
  const owners = useRef(new Map<string, string>());
  const unclaimed = useRef(new Map<string, string>());
  const claim = useCallback((job: string, owner: string) => {
    owners.current.set(job, owner);
    const message = unclaimed.current.get(job);
    unclaimed.current.delete(job);
    if (message && owner === activeProject.current) setError(message);
  }, []);
  useEffect(() => {
    activeProject.current = project.id;
    setRegressions([]);
    setTunes([]);
    setCosimLogs([]);
  }, [project.id]);
  const mergeAutoTunes = useCallback((records: AutoTuneRecord[]) => {
    records.forEach(r => claim(r.tune_id, r.project_id));
    if (activeProject.current === project.id) setTunes(prev => mergeTunes(prev, records, project.id));
  }, [project.id, claim]);
  const mergeRegressionRuns = useCallback((records: RegressionRecord[]) => {
    records.forEach(r => claim(r.reg_id, r.project_id));
    if (activeProject.current !== project.id) return;
    setRegressions(prev => mergeRegressions(prev, records.filter(r => r.project_id === project.id)));
  }, [project.id, claim]);
  const simStream = useRef<((lines: LogLine[]) => void) | null>(null);
  const [verificationLogs, setVerificationLogs] = useState<LogLine[]>();
  const [outcomes, setOutcomes] = useState(new Map<string, ReturnType<typeof runOutcome>>());
  const [session, setSession] = useState<Session>({ nodes: [], logs: [] });
  const [history, setHistory] = useState(initialRuns);
  const [monteCarlo, setMonteCarlo] = useState<MonteCarloRecord[]>([]);
  const [mcError, setMcError] = useState("");
  function mergeRuns(records: MonteCarloRecord[]) {
    records.forEach(r => claim(r.mc_id, r.project_id));
    setMonteCarlo(prev => mergeMonteCarlo(prev, records));
  }
  const [sweeps, setSweeps] = useState<SweepRecord[]>([]);
  const [sweepError, setSweepError] = useState("");
  const [reviewId, setReview] = useState<string>();
  const [logRevision, reload] = useState(0);
  const [archive, setArchive] = useState<{ key: string; lines: LogLine[]; error?: string }>();
  function selectRun(runId?: string) {
    setVerificationLogs(undefined);
    setReview(runId);
    reload(n => n + 1);
  }
  const scope = JSON.stringify([project.id, project.backend_id, project.pdk]);
  const previousScope = useRef(scope);
  const [subscription, setSubscription] = useState<Subscription>();
  const { connected, disconnected, planReady } = flowConnection(subscription, graph);
  // The run that ended while this window was open. Archived runs never set it.
  const [finished, finish] = useState<RunRecord>();
  const [cleared, setCleared] = useState<{ source: string; logs: number; verification: number }>();
  // Restore progress even when the Auto-Tune or Regression panel has not been mounted yet.
  useEffect(() => {
    if (!connected || project.domain === "analog") return;
    let active = true;
    client.listAutoTunes(project.id).then(records => {
      if (active) mergeAutoTunes(records);
    }).catch(() => { /* The Auto-Tune panel offers a separate history read. */ });
    client.listRtlRegressions(project.id).then(records => {
      if (active) mergeRegressionRuns(records);
    }).catch(() => { /* So does the Regression panel. */ });
    return () => { active = false; };
  }, [client, project.id, project.domain, connected, mergeAutoTunes, mergeRegressionRuns]);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    const switched = previousScope.current !== scope;
    previousScope.current = scope;
    if (switched) {
      setVerificationLogs(undefined);
      setReview(undefined);
      finish(undefined);
    }
    setError("");
    function handleAuxiliaryEvent(event: AppEvent) {
      if (event.event === "workspace_files_changed") {
        filesChanged(client, event.paths);
        return true;
      }
      const source = eventJob(event);
      if (source) claim(source.job, source.project);
      if (event.event === "auto_tune_updated") {
        if (event.run.project_id === project.id) mergeAutoTunes([event.run]);
        return true;
      }
      if (event.event === "regression_updated") {
        if (event.run.project_id === project.id) mergeRegressionRuns([event.run]);
        return true;
      }
      if (event.event === "monte_carlo_updated") {
        // This error has no job ID, but the final record repeats it as a warning.
        const { warning, project_id } = event.run;
        const failed = warning && [...unclaimed.current.keys()].find(message => warning.includes(message));
        if (failed) {
          unclaimed.current.delete(failed);
          if (project_id === project.id) setError(failed);
        }
        if (event.run.project_id === project.id) mergeRuns([event.run]);
        return true;
      }
      if (event.event !== "log_batch") return false;
      if (event.run_id === "cosim-" + project.id) {
        setCosimLogs(prev => prev.concat(event.lines).slice(-1000));
        return true;
      }
      for (const kind of ["verify", "pex"] as const) {
        if (event.run_id === "analog-" + kind + "-" + project.id) {
          onPhysicalLog?.(kind, event.lines.at(-1)?.text);
          return true;
        }
      }
      if (event.run_id === "lec-" + project.id || event.run_id === "lvs-" + project.id) {
        setVerificationLogs(lines => [...(lines ?? []), ...event.lines]);
        return true;
      }
      if (event.run_id !== "sim-" + project.id) return false;
      simStream.current?.(event.lines);
      return true;
    }
    function reportConnection(ready: boolean) {
      setSubscription(ready ? { graph } : null);
    }
    if (!graph) {
      if (switched) setSession({ nodes: [], logs: [] });
      return client.subscribeEvents(handleAuxiliaryEvent, reportConnection);
    }
    setSession(prev => {
      if (switched || !prev.nodes.length)
        return sampleSession ? sampleSession(graph) : { nodes: graph.nodes, logs: [] };
      // Replanning can change the DAG. Keep outcomes for stages that still exist.
      const prior = new Map(prev.nodes.map(n => [n.id, n]));
      const nodes = graph.nodes.map(n => {
        const old = prior.get(n.id);
        if (!old || old.status === "pending") return n;
        const { status, started_at, finished_at, produced_artifacts } = old;
        return { ...n, status, started_at, finished_at, produced_artifacts };
      });
      return { ...prev, nodes };
    });

    function reportError(event: Extract<AppEvent, { event: "error" }>) {
      const { message, project_id } = event as typeof event & { project_id?: string | null };
      const job = errorJob(message);
      const owner = project_id ?? (job && owners.current.get(job));
      if (owner) {
        if (owner === project.id) setError(message);
      } else if (job || /^The Monte Carlo analysis could not start/i.test(message)) {
        unclaimed.current.set(job ?? message, message);
        if (unclaimed.current.size > 50) unclaimed.current.delete(unclaimed.current.keys().next().value!);
      } else {
        // Only problems with the stream itself name no job.
        setError(message);
      }
    }
    // The stream covers every project. Match the planned graph before adopting a run ID.
    // A replay or point update may arrive before the persistence snapshot resolves.
    let generation = 0;
    const streamed = new Map<string, SweepRecord>();
    function merge(records: SweepRecord[]) {
      const merged = new Map(records.map(record => [record.sweep_id, record]));
      streamed.forEach((record, id) => merged.set(id, record));
      return [...merged.values()].sort((a, b) => Date.parse(a.started_at) - Date.parse(b.started_at));
    }
    const unsubscribe = client.subscribeEvents(
      (event) => {
        if (handleAuxiliaryEvent(event)) return;
        if (event.event === "sweep_updated") {
          const { sweep } = event;
          if (sweep.project_id === project.id) {
            streamed.set(sweep.sweep_id, sweep);
            setSweeps(prev => merge(prev));
          }
          return;
        }
        if (event.event === "error") {
          reportError(event);
          return;
        }
        if (event.event === "run_started") {
          if (event.graph.id !== graph.id || event.graph.backend_id !== graph.backend_id) return;
          claim(event.run_id, project.id);
          finish(undefined);
          setStarting(false);
          setVerificationLogs(undefined);
          setReview(undefined);
        }
        if (event.event === "run_finished") {
          const { record } = event;
          if (record.project_id === project.id) finish(record);
          setHistory((prev) => (prev.some((r) => r.run_id === record.run_id) ? prev : [...prev, record]));
        }
        const now = new Date().toISOString();
        setSession((prev) => update(prev, event, now));
      },
      (ready) => {
        const token = ++generation;
        reportConnection(ready);
        if (ready) {
          if (project.backend_id === "spice") {
            setMcError("");
            client.listMonteCarloRuns(project.id).then(
              records => { if (token === generation) mergeRuns(records); },
              e => { if (token === generation) setMcError(friendlyError(e)); },
            );
          }
          setSweepError("");
          client.listSweeps(project.id).then(
            records => {
              records.forEach(r => claim(r.sweep_id, r.project_id));
              if (token === generation) setSweeps(merge(records));
            },
            e => { if (token === generation) setSweepError(friendlyError(e)); },
          );
        } else streamed.clear();
        // Only active runs will be replayed. Don't leave a run stuck if it ends offline.
        if (!ready) {
          setStarting(false);
          setSession((prev) =>
            prev.active ? { ...prev, active: false, cancelling: false, nodes: graph.nodes } : prev,
          );
        }
      },
    );
    return () => { ++generation; unsubscribe(); };
  }, [client, graph, scope, sampleSession, onPhysicalLog, mergeRegressionRuns, mergeAutoTunes, claim]);

  function restoreRuns(projectId: string, records: RunRecord[]) {
    selectRun(undefined);
    finish(undefined);
    setSession({ nodes: [], logs: [] });
    setOutcomes(new Map());
    setHistory((prev) => [
      ...prev.filter((r) => r.project_id !== projectId),
      ...records.filter((r) => r.project_id === projectId),
    ]);
  }

  const running = starting || !!session.active;
  async function start(manifest: ProjectManifest, targetNodeId?: string, resume?: FlowResumeOptions) {
    if (!planReady || running) return;
    setStarting(true);
    setError("");
    try {
      // Only run_started sets the active ID. Even run_finished can precede the response.
      claim(await client.runFlow(manifest, targetNodeId, resume), manifest.id);
    } catch (e) {
      setStarting(false);
      setError(friendlyError(e));
    }
  }

  async function cancel() {
    const { runId } = session;
    if (!runId || !session.active || session.cancelling) return;
    setSession((prev) => ({ ...prev, cancelling: true }));
    try {
      const response = await client.cancelRun(runId);
      if (response?.cancelled === false)
        setSession(prev => prev.runId === runId ? { ...prev, cancelling: false } : prev);
    } catch (e) {
      setSession((prev) => (prev.runId === runId ? { ...prev, cancelling: false } : prev));
      setError(friendlyError(e));
    }
  }

  const projectRuns = useMemo(() => history.filter(r => r.project_id === project.id), [history, project.id]);
  const runs = useMemo(() => projectRuns.filter(r => r.backend_id === project.backend_id),
    [projectRuns, project.backend_id]);
  const switching = previousScope.current !== scope;
  const review = switching ? undefined : reviewId;
  const { latest, selected, navigatorRun } = runSelection(runs, project, review, session.active);
  // Keep archived logs separate so a late response cannot replace the live stream.
  const showSession = !review && ((sampleSession && selected?.succeeded !== false) || session.runId === selected?.run_id);
  const archivedId = showSession ? undefined : selected?.run_id;
  const key = JSON.stringify([project.id, archivedId, logRevision]);
  useEffect(() => {
    if (!archivedId) return;
    let active = true;
    client.getRunLogs(project.id, archivedId).then(
      lines => {
        if (!active) return;
        setArchive({ key, lines });
        if (selected && !selected.succeeded)
          setOutcomes(prev => new Map(prev).set(archivedId, runOutcome(selected, lines)));
      },
      e => { if (active) setArchive({ key, lines: [], error: friendlyError(e) }); },
    );
    return () => { active = false; };
  }, [client, project.id, archivedId, key]);
  // RunRecord has no cancellation field. Read ambiguous comparison rows one
  // at a time and retain only their outcomes, independently of the dock.
  const unresolved = runs.find(r => !r.succeeded && r.run_id !== archivedId && r.run_id !== session.runId &&
    !outcomes.has(r.run_id) && !runOutcome(r).stopped);
  useEffect(() => {
    if (!unresolved) return;
    let active = true;
    client.getRunLogs(project.id, unresolved.run_id).catch(() => []).then(lines => {
      if (active) setOutcomes(prev => new Map(prev).set(unresolved.run_id, runOutcome(unresolved, lines)));
    });
    return () => { active = false; };
  }, [client, project.id, unresolved]);
  const loaded = archive?.key === key ? archive : undefined;
  const logs = archivedId ? loaded?.lines ?? emptyLogs : session.logs;
  // Wait for cancellation evidence before restoring a failure. Never replace a live result
  // or offer a fix from a different run while browsing history.
  const restoredFailure = !running && !review && latest?.succeeded === false && archivedId === latest.run_id &&
    loaded && !(outcomes.get(latest.run_id) ?? runOutcome(latest)).stopped ? latest : undefined;
  // Clearing only moves the start of the view. Diagnostics and outcomes still read every line.
  const logSource = JSON.stringify([key, session.runId]);
  const hidden = cleared?.source === logSource ? cleared : undefined;
  const dockLogs = useMemo(() => {
    const verification = verificationLogs ?? emptyLogs;
    // A new verification starts from an empty list, so an older offset no longer applies.
    const skip = hidden && hidden.verification <= verification.length ? hidden.verification : 0;
    const lines = hidden ? logs.slice(hidden.logs) : logs;
    return verification.length ? lines.concat(verification.slice(skip)) : lines;
  }, [logs, verificationLogs, hidden]);
  useEffect(() => {
    if (session.active || !session.runId) return;
    const record = runs.find(r => r.run_id === session.runId);
    if (!record || record.succeeded) return;
    const cancelled = session.nodes.some(n => n.status === "cancelled");
    const outcome = runOutcome(cancelled ? { ...record, cancelled } : record, session.logs);
    setOutcomes(prev => new Map(prev).set(record.run_id, outcome));
  }, [session, runs]);
  const jobs = useMemo(() => {
    const own = <T extends { project_id: string }>(records: T[]) => records.filter(r => r.project_id === project.id);
    return jobProgress({ sweeps: own(sweeps), mcRuns: own(monteCarlo), tunes: own(tunes), regressions: own(regressions) });
  }, [project.id, sweeps, monteCarlo, tunes, regressions]);
  useEffect(() => {
    if (finished && finished.run_id === session.runId && !session.active) rememberTimes(finished, session.nodes);
  }, [finished, session.runId, session.active, session.nodes]);
  const result = useMemo(() => {
    if (!finished || running || finished.project_id !== project.id || !sameTarget(finished, project)) return;
    const stopped = runOutcome(finished, session.runId === finished.run_id ? session.logs : []).stopped ||
      (session.runId === finished.run_id && session.nodes.some(n => n.status === "cancelled"));
    return { ...runResult(finished, stopped), run: finished };
  }, [finished, running, project, session]);
  return {
    ...session,
    tunes: tunes.filter(r => r.project_id === project.id),
    mergeAutoTunes,
    cosimLogs,
    clearCosim: () => setCosimLogs([]),
    regressions,
    mergeRegressionRuns,
    resetJobs: () => { setRegressions([]); setTunes([]); setCosimLogs([]); },
    simStream,
    review,
    reviewing: !!review,
    setHistory,
    verificationLogs,
    setVerificationLogs,
    recordLvs(count: number) {
      setHistory(prev => prev.map(run => run !== latest ? run : {
        ...run, metrics: { ...run.metrics, digital: { ...run.metrics.digital, lvs_errors: count } },
      }));
    },
    logRevision,
    archivedId,
    fresh: !session.runId && !session.logs.length && !review && !running,
    loadingLogs: !!archivedId && !loaded,
    logsCleared: !!hidden,
    jobs,
    result,
    banner: restoredFailure ? { ...runResult(restoredFailure), run: restoredFailure } : result,
    disconnected,
    logs, dockLogs, outcomes,
    sweeps: sweeps.filter(s => s.project_id === project.id && s.backend_id === project.backend_id && s.pdk === project.pdk),
    sweepError,
    mcError,
    mcRuns: monteCarlo.filter(r => r.project_id === project.id),
    mergeRuns,
    runs, projectRuns, latest, navigatorRun,
    restoreRuns,
    selected,
    selectRun,
    metrics: selected?.metrics ?? (switching ? undefined : session.metrics),
    connected,
    planReady,
    error: error || loaded?.error,
    dismiss: () => {
      setError("");
      if (loaded?.error) setArchive({ key, lines: [] });
    },
    start,
    cancel,
    running,
    clear: () => setCleared({ source: logSource, logs: logs.length, verification: verificationLogs?.length ?? 0 }),
    unclear: () => setCleared(undefined),
  };
}
