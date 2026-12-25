import { runDuration, runOutcome } from "./flowHistory";
import type { Verification } from "./Verification";
import { useEffect, useMemo, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  ArrowDownToLine, Maximize2, Minimize2, ExternalLink, PanelLeftClose,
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
import type { FlowNode, LogLine, NodeStatus, RunRecord, StageCheckpoint } from "./contracts/protocol";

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

type Selection = { nodes: FlowNode[]; selected?: FlowNode; select: (id?: string) => void };
export function Navigator({
  lint, locked, collapse, run, cancelled, pdk, action, live,
  nodes,
  selected,
  select,
  start,
  disabled,
  checkpoints,
  open,
}: Selection & Pick<Verification, "lint"> & {
  run?: RunRecord;
  pdk: string;
  action: string;
  live: boolean;
  cancelled?: boolean;
  locked: boolean;
  collapse: () => void;
  start: (id: string) => void;
  checkpoints: StageCheckpoint[];
  open: (path: string) => void;
  disabled: boolean;
}) {
  const [now, tick] = useState(Date.now);
  const current = nodes.find((node) => node.status === "running");
  useEffect(() => {
    if (!current) return;
    const timer = setInterval(() => tick(Date.now()), 250);
    return () => clearInterval(timer);
  }, [current]);
  const count = nodes.filter((n) => n.status.startsWith("succeeded")).length;
  const stopped = cancelled ?? (run && runOutcome(run).stopped);
  const failed = run?.succeeded === false || nodes.some(n => n.status === "failed");
  const total = runDuration(run) ?? nodes.reduce((ms, n) => ms + elapsed(n, now), 0);
  const complete = count > 0 && count === nodes.length;
  const groups = [...new Set(nodes.map((n) => n.group))];
  return (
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
                    title={n.label + " · " + n.status}
                    onClick={() => select(selected?.id === n.id ? undefined : n.id)}
                  >
                    <NodeIcon status={n.status} />
                    <span>{n.label.replace(/ \(KLayout\)$/, "")}</span>
                    {n.status === "failed" ? <strong className="red push">Failed</strong>
                      : <code>{n.started_at ? duration(elapsed(n, now)) : "—"}</code>}
                  </button>
                  {checkpoints.filter((cp) => cp.node_id === n.id).map((cp) => (
                    <div className="stage-files" key={cp.label}>
                      {[cp.def_path, cp.odb_path, cp.gds_path].map((path) => path && (
                        <button key={path} title={path} onClick={() => open(path)}>
                          {path.split(".").pop()?.toUpperCase()}
                        </button>
                      ))}
                    </div>
                  ))}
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
  );
}

const tabs = ["Live Logs", "Warnings", "Errors", "Artifacts", "Diagnostics"] as const;
const tabIcons = [SquareTerminal, TriangleAlert, CircleX, FileBox, Stethoscope];
type DockProps = Selection & {
  pop?: () => void; maximize: () => void; maximized: boolean;
  fresh: boolean; openHistory?: () => void;
  archivedId?: string; loading: boolean; diagnostics: React.ReactNode; count: number; logs: LogLine[]; clear: () => void; collapsed: boolean; toggle: () => void };
export function Dock({ fresh, openHistory, pop, maximize, maximized, archivedId, loading, diagnostics, count, logs, clear, nodes, selected, select, collapsed, toggle }: DockProps) {
  const [tab, setTab] = useState(0);
  const [query, search] = useState("");
  const [follow, setFollow] = useState(true);
  const parent = useRef<HTMLDivElement>(null);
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
  const artifacts = (selected ? [selected] : nodes).flatMap((n) => n.produced_artifacts);
  const rows = filtered[tab] ?? [];
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => parent.current,
    estimateSize: () => 23,
    overscan: 10,
  });
  useEffect(() => {
    if (!collapsed && follow && rows.length) virtual.scrollToIndex(rows.length - 1, { align: "end" });
  }, [rows.length, follow, virtual, collapsed, tab, selected?.id, query, virtual.scrollRect?.height]);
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
              {(i === 1 || i === 2) && <small>{filtered[i].length}</small>}
            </button>
          );
        })}
        {archivedId && tab < 3 && <code className="archive-id" title={archivedId}>{archivedId}</code>}
        <div className="spacer" />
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
                type="search"
                value={query}
                placeholder="Filter logs…"
                aria-label="Filter logs"
                onChange={(e) => search(e.target.value)}
              />
            </label>
            <button title="Follow latest" aria-pressed={follow} onClick={() => setFollow(!follow)}>
              <ArrowDownToLine />
            </button>
            <button title="Clear logs" onClick={clear}>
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
      {!collapsed && fresh && !tab && !selected && !query && <div className="session-note">
        No live logs yet in this session.
        {openHistory && <button className="purple" onClick={openHistory}>View latest run logs</button>}
      </div>}
      {!collapsed && tab !== 4 && (
        <div className="logs" ref={parent}>
          {tab === 3 ? (
            artifacts.length ? (
              artifacts.map((a) => (
                <p key={a.id}>
                  {a.kind} · {a.relative_path} {a.size_bytes != null && a.size_bytes + " B"}
                </p>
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
                    className={"log " + line.severity}
                    data-index={item.index}
                    ref={virtual.measureElement}
                    key={item.key}
                    style={{ transform: `translateY(${item.start}px)` }}
                  >
                    <time>{line.timestamp.slice(11, 19)}</time>
                    <b>{line.severity === "warning" ? "WARN" : line.severity.toUpperCase()}</b>
                    <span>{line.node_id ?? "system"}</span>
                    <div>{line.text}</div>
                  </div>
                );
              })}
            </div>
          ) : fresh && !tab && !archivedId && !selected && !query ? null : (
            <p>{selected || query ? "No matching entries." : archivedId && tab === 0 ? "No saved logs for this run." : "No " + tabs[tab].toLowerCase() + "."}</p>
          )}
        </div>
      )}
    </section>
  );
}
