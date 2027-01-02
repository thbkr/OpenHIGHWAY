import { technicalInput } from "./desktopInput";
import { workspacePath } from "./transport/workspace";
import { resumeStages, runResume } from "./flowResume";
import { Modal } from "./Modal";
import { flowArtifacts } from "./flowArtifacts";
import { liveRuntime, runDuration, runOutcome } from "./flowHistory";
import { logLevel, logText, logTime } from "./logText";
import { countLint, isRoutine } from "./logWarnings";
import { friendlyError } from "./friendlyError";
import { download } from "./projectFile";
import type { Verification } from "./Verification";
import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDownToLine, Copy, Download, Maximize2, Minimize2, ExternalLink, PanelLeftClose,
  Stethoscope,
  Ban,
  ChevronDown,
  ChevronUp,
  Circle,
  CircleCheck,
  CircleDashed,
  CircleX,
  Clock3,
  FileBox,
  ListFilter,
  LoaderCircle,
  Play,
  Search,
  SkipForward,
  SquareTerminal,
  Trash2,
  TriangleAlert,
  Workflow,
  X,
} from "lucide-react";
import type {
  FlowDiagnostic, FlowGraph, FlowNode, FlowResumeOptions, LogLine, NodeStatus, QuickFixAction, RunRecord, StageCheckpoint,
} from "./contracts/protocol";
import type { RunResult } from "./jobStatus";

const icons = {
  pending: Circle,
  queued: CircleDashed,
  running: LoaderCircle,
  succeeded: CircleCheck,
  succeeded_with_warnings: TriangleAlert,
  failed: CircleX,
  skipped: SkipForward,
  cancelled: Ban,
};
function NodeIcon({ status }: { status: NodeStatus }) {
  const Icon = icons[status];
  return <Icon aria-label={status.replaceAll("_", " ")} className={status} />;
}
function elapsed(node: FlowNode, now: number) {
  return node.started_at && (node.finished_at || node.status === "running")
    ? Math.max(0, (node.finished_at ? Date.parse(node.finished_at) : now) - Date.parse(node.started_at))
    : 0;
}
function duration(ms: number) {
  return [Math.floor(ms / 60000), Math.floor(ms / 1000) % 60]
    .map((n) => String(n).padStart(2, "0"))
    .join(":");
}

type StartFlow = (target?: string, resume?: FlowResumeOptions) => void;

type EcoDraft = { sdc: string; tcl: string };
const emptyEco: EcoDraft = { sdc: "", tcl: "" };

function ResumeDialog({ initial, stages, disabled, close, start, ecoDraft, setEcoDraft }: {
  ecoDraft: EcoDraft; setEcoDraft: (draft: EcoDraft) => void;
  initial: string; stages: ReturnType<typeof resumeStages>; disabled: boolean; close: () => void; start: StartFlow;
}) {
  const [from, choose] = useState(initial);
  const [target, stopAt] = useState("");
  const [error, fail] = useState("");
  const index = stages.findIndex(stage => stage.from === from);
  const checkpoint = stages[index]?.predecessor;
  return <Modal title="Incremental ECO & Resume" close={close}>
    <form onSubmit={e => {
      e.preventDefault();
      if (disabled || !checkpoint) return;
      const sdc = ecoDraft.sdc.trim();
      const { tcl } = ecoDraft;
      const resume: FlowResumeOptions = { from_node_id: from };
      if (sdc) {
        try { resume.eco_sdc_path = workspacePath(sdc); }
        catch { return fail("Use a workspace-relative SDC path without '..'."); }
      }
      if (tcl.trim()) resume.eco_tcl = tcl;
      close();
      start(target || undefined, resume);
    }}>
      <label>Starting stage<select name="from_node_id" value={from} onChange={e => { choose(e.target.value); stopAt(""); }}>
        {stages.filter(s => s.predecessor).map(({ from, node }) => <option key={from} value={from}>{node.label}</option>)}
      </select></label>
      {checkpoint ? <small>Resume from {checkpoint.label} checkpoint<code>{checkpoint.odb_path || checkpoint.def_path}</code></small>
        : <small className="amber">The predecessor checkpoint is unavailable.</small>}
      <label>Target stage<select name="target_node_id" value={target} onChange={e => stopAt(e.target.value)}>
        <option value="">Through end of flow</option>
        {stages.slice(index).map(({ node }) => <option key={node.id} value={node.id}>{node.label}</option>)}
      </select></label>
      <label>Updated SDC path (optional)<input {...technicalInput} name="eco_sdc_path" value={ecoDraft.sdc}
        onChange={e => { fail(""); setEcoDraft({ ...ecoDraft, sdc: e.target.value }); }} placeholder="constraints/updated.sdc" /></label>
      {error && <div className="error" role="alert">{error}</div>}
      <label>Inline ECO Tcl (optional)<textarea {...technicalInput} name="eco_tcl" value={ecoDraft.tcl}
        onChange={e => setEcoDraft({ ...ecoDraft, tcl: e.target.value })} rows={5} placeholder="OpenROAD commands to apply before resuming" /></label>
      <div className="actions">
        {(ecoDraft.sdc || ecoDraft.tcl) && <button type="button" onClick={() => {
          fail("");
          setEcoDraft(emptyEco);
        }}>Clear</button>}
        <button type="button" className="cancel" onClick={close}>Cancel</button>
        <button className="primary" disabled={disabled || !checkpoint}><Play />Resume flow</button>
      </div>
    </form>
  </Modal>;
}

type Selection = { nodes: FlowNode[]; selected?: FlowNode; select: (id?: string) => void };
export function Navigator({
  hidden, latest, outdated, lint, locked, collapse, run, cancelled, pdk, action, live, startedAt, reviewNumber,
  nodes,
  selected,
  select,
  start,
  disabled,
  checkpoints,
  open,
}: Selection & Pick<Verification, "lint"> & {
  hidden: boolean;
  latest?: RunRecord;
  outdated: boolean;
  run?: RunRecord;
  reviewNumber?: number;
  pdk: string;
  action: string;
  live: boolean;
  startedAt?: string;
  cancelled?: boolean;
  locked: boolean;
  collapse: () => void;
  start: StartFlow;
  checkpoints: StageCheckpoint[];
  open: (path: string) => void;
  disabled: boolean;
}) {
  const stages = resumeStages(nodes, checkpoints);
  const [resume, setResume] = useState<string>();
  const [ecoDraft, setEcoDraft] = useState(emptyEco);
  const lastOpenedRun = useRef<string>(undefined);
  function openResume(from: string) {
    // Seed only once per failure, so an explicit Clear survives closing and reopening.
    if (latest && !latest.succeeded && latest.run_id !== lastOpenedRun.current && !ecoDraft.tcl && !ecoDraft.sdc) {
      const saved = runResume(latest);
      if (saved) setEcoDraft({ sdc: saved.eco_sdc_path ?? "", tcl: saved.eco_tcl ?? "" });
    }
    lastOpenedRun.current = latest?.run_id;
    setResume(from);
  }
  const [now, tick] = useState(Date.now);
  const current = !hidden && (live || nodes.some(node => node.status === "running"));
  useEffect(() => {
    if (!current) return;
    tick(Date.now());
    const timer = setInterval(() => tick(Date.now()), 250);
    return () => clearInterval(timer);
  }, [current]);
  if (hidden) return null;
  const count = nodes.filter((n) => n.status.startsWith("succeeded")).length;
  const stopped = cancelled ?? (run && runOutcome(run).stopped);
  const failed = run?.succeeded === false || nodes.some(n => n.status === "failed");
  // While waiting for run_started, the visible nodes still belong to the previous run.
  const total = live && !startedAt ? 0 : current ? liveRuntime(nodes, now, startedAt) :
    runDuration(run) ?? nodes.reduce((ms, n) => ms + elapsed(n, now), 0);
  const showOutdated = !live && outdated;
  const complete = count > 0 && count === nodes.length;
  const groups = [...new Set(nodes.map((n) => n.group))];
  return (
    <>
    {resume && <ResumeDialog initial={resume} {...{ stages, disabled, start, ecoDraft, setEcoDraft }} close={() => setResume(undefined)} />}
    <aside className="navigator">
      <h3>
        <Workflow /> <span>Flow Navigator</span>
        {lint && <button className="push purple" disabled={locked} onClick={lint.run}>{lint.busy ? "Linting…" : "Lint RTL"}</button>}
        <button title="Collapse Flow Navigator" aria-label="Collapse Flow Navigator" onClick={collapse}><PanelLeftClose /></button>
      </h3>
      <div className="stages">
        {groups.map((group) => (
          <details open key={group}>
            <summary>
              <ChevronDown />
              {group}
            </summary>
            {nodes
              .filter((n) => n.group === group)
              .map((n) => (
                <div key={n.id}>
                  <button
                    className="stage"
                    aria-pressed={selected?.id === n.id}
                    disabled={!!reviewNumber && n.status === "pending"}
                    title={reviewNumber && n.status === "pending" ? "Not reached in Run #" + reviewNumber : n.label + " · " + n.status}
                    onClick={() => select(selected?.id === n.id ? undefined : n.id)}
                  >
                    <NodeIcon status={n.status} />
                    <span>{n.label.replace(/ \(KLayout\)$/, "")}</span>
                    {n.status === "failed" ? <strong className="red push">Failed</strong>
                      : <code>{n.started_at ? duration(elapsed(n, now)) : "—"}</code>}
                  </button>
                  {checkpoints.filter((cp) => cp.node_id === n.id).map((cp) => (
                    <div className="stage-files" key={cp.label}>
                      {[cp.def_path, cp.odb_path, cp.gds_path].map(file => {
                        if (!file) return null;
                        const snapshot = run?.layout_snapshot_path;
                        const path = snapshot?.endsWith("/" + file.split(/[\\/]/).pop()) ? snapshot : file;
                        return <button key={path} title={path} onClick={() => open(path)}>
                          {path.split(".").pop()?.toUpperCase()}
                        </button>;
                      })}
                    </div>
                  ))}
                  {stages.filter(s => s.node === n && s.predecessor).map(({ from }) =>
                    <button key={from} className="resume-stage purple" disabled={disabled} onClick={() => openResume(from)}>
                      Resume from {from === "cts" ? "CTS" : from[0].toUpperCase() + from.slice(1)}
                    </button>)}
                  {selected?.id === n.id && (
                    <button className="run-here" disabled={disabled} onClick={() => start(n.id)}>
                      <Play />
                      Run up to here
                    </button>
                  )}
                </div>
              ))}
          </details>
        ))}
      </div>
      <div className="progress">
        {showOutdated && <small className="amber">Outdated · inputs changed since latest run</small>}
        {reviewNumber && <small>{showOutdated && " · "}Workspace checkpoints hidden for Run #{reviewNumber}</small>}
        {run?.target_node_id && <small className="purple">
          {(showOutdated || reviewNumber) && " · "}Partial ({run.target_node_id})
        </small>}
        {!run && !live && <p className="run-hint amber">No {pdk} run yet — click {action}</p>}
        <div>
          <span>{current ? "Running" : stopped ? "Cancelled" : failed ? "Flow failed" : complete ? "Flow complete" : "Flow progress"}</span>
          <code className="push">
            {count} / {nodes.length}
          </code>
        </div>
        <div className="segments">
          {nodes.map((n) => (
            <i key={n.id} className={n.status} />
          ))}
        </div>
        <div>
          <Clock3 /> Total runtime{" "}
          <code className="push">{total > 0 && total < 1000 ? Math.round(total) + " ms" : duration(total)}</code>
        </div>
      </div>
    </aside>
    </>
  );
}

const tabs = ["Live Logs", "Warnings", "Errors", "Artifacts", "Diagnostics"] as const;
const tabIcons = [SquareTerminal, TriangleAlert, CircleX, FileBox, Stethoscope];
type DockProps = Selection & {
  projectPath: string;
  plan?: FlowGraph;
  run?: RunRecord;
  checkpoints: StageCheckpoint[];
  openArtifact: (path: string) => void;
  pop?: () => void; maximize: () => void; maximized: boolean;
  fresh: boolean; cleared: boolean; restore: () => void;
  /** Opens a tab from outside, such as Diagnostics from the failure banner. */
  request?: number; handled: () => void;
  /** Names of the hard macros of the project. A warning that names one of them is about the design. */
  macros: string[];
  archivedId?: string; loading: boolean; diagnostics: React.ReactNode; count: number; logs: LogLine[]; clear: () => void; collapsed: boolean; toggle: () => void };
/** From this many on, the Warnings tab tells routine ones apart. */
const manyWarnings = 10;
const warningKinds = ["All", "To review", "Routine"];
export function Dock({ projectPath, plan, run, checkpoints, openArtifact, macros, fresh, cleared, restore, request, handled, pop, maximize, maximized, archivedId, loading, diagnostics, count, logs, clear, nodes, selected, select, collapsed, toggle }: DockProps) {
  const [tab, setTab] = useState(0);
  const [warningKind, showWarnings] = useState(0);
  const [query, search] = useState("");
  const [follow, setFollow] = useState(true);
  const parent = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (request === undefined) return;
    if (request === 1) {
      showWarnings(0);
      search("");
      select();
    }
    setTab(request);
    handled();
  }, [request]);
  const totals = useMemo(() => {
    const counts = [logs.length, 0, 0];
    for (const line of logs) {
      if (line.severity === "warning") counts[1]++;
      if (line.severity === "error") counts[2]++;
    }
    return counts;
  }, [logs]);
  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const lines =
      !selected && !needle
        ? logs
        : logs.filter(
            (line) =>
              (!selected || line.node_id === selected.id) &&
              (!needle || line.text.toLowerCase().includes(needle)),
          );
    const warnings: LogLine[] = [],
      errors: LogLine[] = [];
    for (const line of lines) {
      if (line.severity === "warning") warnings.push(line);
      if (line.severity === "error") errors.push(line);
    }
    return [lines, warnings, errors];
  }, [logs, query, selected]);
  const artifacts = tab === 3 && !collapsed ? flowArtifacts(nodes, checkpoints, plan, run, selected?.id) : [];
  const warnings = useMemo(() => {
    if (tab !== 1 || collapsed || filtered[1].length < manyWarnings) return;
    const [review, routine]: LogLine[][] = [[], []];
    const lint = countLint(logs);
    for (const line of filtered[1]) (isRoutine(line.text, macros, lint) ? routine : review).push(line);
    return [filtered[1], review, routine];
  }, [tab, collapsed, filtered, macros, logs]);
  const rows = warnings?.[warningKind] ?? filtered[tab] ?? [];
  const [saving, setSaving] = useState(false);
  const [report, setReport] = useState("");
  useEffect(() => {
    if (!report) return;
    const timer = setTimeout(() => setReport(""), 5000);
    return () => clearTimeout(timer);
  }, [report]);
  const amount = rows.length.toLocaleString() + (rows.length === 1 ? " line" : " lines");
  async function copyLogs() {
    try {
      await navigator.clipboard.writeText(logText(rows));
      setReport("Copied " + amount);
    } catch {
      setReport("Clipboard unavailable");
    }
  }
  async function saveLogs() {
    const kind = ["", "-warnings", "-errors"][tab];
    setSaving(true);
    setReport("");
    try {
      const path = await download((archivedId ?? "live") + kind + "-log.txt", logText(rows), "text/plain", projectPath);
      if (path !== null) setReport("Saved " + amount + " to " + path);
    } catch (e) {
      setReport("Could not save log. " + friendlyError(e));
    } finally {
      setSaving(false);
    }
  }
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => 23,
    overscan: 10,
  });
  useEffect(() => {
    if (!collapsed && follow && rows.length) virtual.scrollToIndex(rows.length - 1, { align: "end" });
  }, [rows.length, follow, virtual, collapsed, tab, selected?.id, query, virtual.scrollRect?.height]);
  // Reading older lines pauses the follow mode. Returning to the end resumes it.
  const offset = useRef(0);
  function scrolled({ scrollTop, scrollHeight, clientHeight }: HTMLDivElement) {
    const gap = scrollHeight - clientHeight - scrollTop;
    if (scrollTop < offset.current && gap > 24) setFollow(false);
    else if (scrollTop > offset.current && gap < 4) setFollow(true);
    offset.current = scrollTop;
  }
  return (
    <section className="dock">
      <div className="dock-head">
        {tabs.map((name, i) => {
          const Icon = tabIcons[i];
          return (
            <button
              key={name}
              aria-pressed={tab === i}
              onClick={() => {
                setTab(i);
                if (collapsed) toggle();
              }}
            >
              <Icon />
              {i === 0 && archivedId ? "Run Logs" : name}
              {i === 4 && <small>{count}</small>}
              {(i === 1 || i === 2) && <small>{totals[i]}</small>}
            </button>
          );
        })}
        {archivedId && tab < 3 && <code className="archive-id" title={archivedId}>{archivedId}</code>}
        <div className="spacer" />
        {report && <span className="save-notice" role="status">{report}</span>}
        {selected && tab !== 4 && (
          <button className="filter" title="Clear stage filter" onClick={() => select()}>
            <ListFilter />
            {selected.id}
            <X />
          </button>
        )}
        {tab < 3 && (
          <>
            <label className="search">
              <Search />
              <input
                {...technicalInput}
                type="search"
                value={query}
                placeholder="Filter logs…"
                aria-label="Filter logs"
                onChange={(e) => search(e.target.value)}
              />
            </label>
            <button title={follow ? "Follow latest" : "Follow latest · Paused"} aria-label="Follow latest" aria-pressed={follow} onClick={() => setFollow(!follow)}>
              <ArrowDownToLine />
            </button>
            <button title="Copy logs" aria-label="Copy logs" disabled={!rows.length} onClick={() => void copyLogs()}>
              <Copy />
            </button>
            <button title="Save log (.txt)" aria-label="Save log (.txt)" disabled={!rows.length || saving} onClick={saveLogs}>
              <Download />
            </button>
            <button title="Clear logs from view" aria-label="Clear logs" onClick={clear}>
              <Trash2 />
            </button>
          </>
        )}
        {pop && <>
          <button title="Pop out Logs" aria-label="Pop out Logs" onClick={pop}><ExternalLink /></button>
          <button title={maximized ? "Restore dock" : "Maximize dock"} onClick={maximize}>
            {maximized ? <Minimize2 /> : <Maximize2 />}
          </button>
        <button title={collapsed ? "Expand console" : "Collapse console"} onClick={toggle}>
          {collapsed ? <ChevronUp /> : <ChevronDown />}
        </button>
        </>}
      </div>
      {!collapsed && tab === 4 && diagnostics}
      {!collapsed && fresh && !archivedId && !cleared && !tab && !selected && !query && <div className="session-note">
        No live logs yet in this session.
      </div>}
      {warnings && <div className="warning-kinds" role="group" aria-label="Kinds of warnings">
        {warningKinds.map((name, i) => <button key={name} aria-pressed={warningKind === i} onClick={() => showWarnings(i)}>
          {name} <small>{warnings[i].length.toLocaleString()}</small></button>)}
        <small>Routine warnings are PDK and tool messages that repeat for every design.</small>
      </div>}
      {!collapsed && tab !== 4 && (
        <div className="logs" ref={parent} onScroll={tab < 3 ? e => scrolled(e.currentTarget) : undefined}>
          {tab === 3 ? (
            artifacts.length ? (
              artifacts.map((a) => (
                <button className="artifact-file" key={a.relative_path} onClick={() => openArtifact(a.relative_path)}>
                  {a.kind} · {a.relative_path} {a.size_bytes != null && a.size_bytes + " B"}
                </button>
              ))
            ) : (
              <p>No artifacts reported for this plan.</p>
            )
          ) : loading ? <p role="status">Loading run logs…</p> : rows.length ? (
            <div style={{ height: virtual.getTotalSize() }}>
              {virtual.getVirtualItems().map((item) => {
                const line = rows[item.index];
                return (
                  <div
                    className={"log " + (/^\s*Elapsed time\b/i.test(line.text) ? "info" : line.severity)}
                    data-index={item.index}
                    ref={virtual.measureElement}
                    key={item.key}
                    style={{ transform: `translateY(${item.start}px)` }}
                  >
                    <time dateTime={line.timestamp}>{logTime(line.timestamp)}</time>
                    <b>{logLevel(line.severity)}</b>
                    <span>{line.node_id ?? "system"}</span>
                    <div>{line.text}</div>
                  </div>
                );
              })}
            </div>
          ) : cleared && !selected && !query ? (
            <p role="status">Logs cleared from view; saved log intact.
              <button className="purple" onClick={restore}>Show again</button></p>
          ) : fresh && !tab && !archivedId && !selected && !query ? null : (
            <p>{selected || query ? "No matching entries." : archivedId && tab === 0 ? "No saved logs for this run." : "No " + tabs[tab].toLowerCase() + "."}</p>
          )}
        </div>
      )}
    </section>
  );
}

/** The outcome of a run that needs attention, with the fix that is most likely to help. */
export function RunBanner({ result, config, items, disabled, locked, apply, again, diagnostics, dismiss }: {
  result: RunResult & { run: RunRecord };
  config: Record<string, unknown>;
  items: FlowDiagnostic[];
  disabled: boolean;
  locked: boolean;
  apply: (action: QuickFixAction) => false | void;
  again: () => void;
  diagnostics: () => void;
  dismiss: () => void;
}) {
  const [change, setChange] = useState<{ label: string; before?: typeof config }>();
  const applied = change?.before !== config && change?.label;
  const found = useMemo(() => {
    for (const item of items) {
      const fix = item.quick_fixes.find(q => q.action.kind !== "run_command_hint");
      if (fix) return { title: item.title, fix };
    }
  }, [items]);
  const title = found?.title ?? items[0]?.title;
  return <div className={"run-banner " + result.level} role="alert">
    {result.level === "error" ? <CircleX /> : <TriangleAlert />}
    <span><strong>{result.text}</strong>{applied ? " · Applied " + applied : title && " · " + title}</span>
    {found && !applied && <button className="purple" disabled={locked} title={found.fix.description} onClick={() => {
      const { action, label } = found.fix;
      if (apply(action) !== false && action.kind !== "open_file" && action.kind !== "open_panel")
        setChange({ label, before: action.kind === "set_config" ? config : undefined });
    }}>{found.fix.label}</button>}
    {applied && <button className="purple" disabled={disabled} onClick={again}>Run again</button>}
    <button onClick={diagnostics}>Open Diagnostics{items.length > 0 && " (" + items.length + ")"}</button>
    <button aria-label="Dismiss run result" onClick={dismiss}><X /></button>
  </div>;
}
