import { NativeTool } from "./NativeTool";
import { isAreaFix } from "./floorplan";
import { friendlyError } from "./friendlyError";
import { orfsLocation, orfsMissing } from "./orfsLocation";
import { circuitSetting, type RunFailure } from "./runFailure";
import { WarningGroups } from "./WarningGroups";
import { useEffect, useMemo, useState } from "react";
import type { FlowDiagnostic, LogLine, ProjectManifest, QuickFixAction, RunMetrics } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export function useDiagnostics(client: OpenHighwayClient, project: ProjectManifest, logs: LogLine[],
  metrics: RunMetrics | undefined, failed: string | undefined, running: boolean, demo: boolean, loadingLogs: boolean) {
  const [items, setItems] = useState<FlowDiagnostic[]>([]);
  const [error, fail] = useState("");
  const [pending, wait] = useState(false);
  useEffect(() => {
    let active = true;
    setItems([]);
    fail("");
    wait(false);
    if (running || loadingLogs || (!logs.length && !metrics && !failed && !demo)) return;
    const examples: LogLine[] = demo ? (project.backend_id === "spice" ? ["ngspice: timestep too small"] : [
      "Routing congestion near macro boundary",
      project.source_files[0] + ":3: missing port clk",
      "yosys: command not found",
    ]).map((text, i) => ({ text, severity: "error", seq: logs.length + i + 1, timestamp: project.created_at })) : [];
    wait(true);
    client.analyzeDiagnostics({ project, logs: demo ? logs.concat(examples) : logs, metrics, failed_node_id: failed })
      .then(result => { if (active) setItems(result.diagnostics); },
        e => { if (active) fail(friendlyError(e)); })
      .finally(() => { if (active) wait(false); });
    return () => { active = false; };
  }, [client, project, logs, metrics, failed, running, demo, loadingLogs]);
  return { items, error, demo, running, pending: pending || loadingLogs };
}

const plural = (count: number, name: string) => `${count.toLocaleString()} ${name}${count === 1 ? "" : "s"}`;
const maxCorners = 4, maxErrors = 3;

/** Stands in for diagnostics when no rule matches a run that failed. */
function FailureSummary({ failure, open }: { failure: RunFailure; open: (what: "errors" | "logs" | "corners") => void }) {
  const { broken, errors, corners, total } = failure;
  const found = [errors.length && plural(errors.length, "error line") + " in the log",
    corners.length && `${corners.length} of ${plural(total, "corner")} failed`].filter(Boolean);
  return <article className="failure-summary" aria-label="Run failure summary">
    <div>
      <strong className={broken ? "red" : "amber"}>{broken ? "error" : "warning"}</strong>
      <b>{broken ? "Run failed" : "Specifications not met"}</b> <small>No diagnostic rule matched</small>
      <p>{found.join(" · ") || "The log has no error lines. Its last lines show where the run stopped."}</p>
      {corners.slice(0, maxCorners).map(c => <code key={c.corner_name}>
        <b>{c.corner_name}</b> · {c.failed_specs?.join(" · ") || "Failed without a reported specification"}
      </code>)}
      {corners.length > maxCorners && <small>{corners.length - maxCorners} more in PVT Corners</small>}
      {errors.slice(0, maxErrors).map(line => <code className="red" key={line.seq}>{line.node_id && line.node_id + " · "}{line.text}</code>)}
    </div>
    <div>
      <div className="fix">
        {errors.length > 0 && <button onClick={() => open("errors")}>Open Errors ({errors.length.toLocaleString()})</button>}
        <button onClick={() => open("logs")}>Open Logs</button>
        {corners.length > 0 && <button onClick={() => open("corners")}>Open PVT Corners</button>}
      </div>
    </div>
  </article>;
}

/** The setting that a SPICE rule is about, if no quick fix of the backend leads there. */
function relatedSetting(project: ProjectManifest, d: FlowDiagnostic) {
  if (d.quick_fixes.some(f => f.action.kind === "set_config" || f.action.kind === "open_panel")) return;
  if (["spice.unmeasured_spec", "spice.spec_not_met"].includes(d.rule_id)) return { key: "specs", label: "Edit Specifications" };
  if (/^spice\./.test(d.rule_id) && d.summary.includes("'Load PDK Models'")) return { key: "load_pdk_models", label: "Open Load PDK Models setting" };
  return circuitSetting(project, d.title, d.evidence);
}

export function Diagnostics({ client, items, error, demo, running, pending, project, logs, stopped, runLabel, locked, apply, edit, failure, open }: ReturnType<typeof useDiagnostics> & {
  client: OpenHighwayClient;
  project: ProjectManifest;
  /** The log of the run under review. */
  logs: LogLine[];
  /** The user has stopped the run. */
  stopped: boolean;
  /** Set if the run under review failed. */
  failure?: RunFailure;
  open: (what: "errors" | "warnings" | "logs" | "corners") => void;
  /** What a rerun does: the target that the user asked for, not only the failed stage. */
  runLabel: string;
  locked: boolean; edit: (key: string) => void; apply: (action: QuickFixAction, rerun?: boolean) => void;
}) {
  const [copy, report] = useState("");
  async function copyCommand(command: string) {
    try {
      await navigator.clipboard.writeText(command);
      report("Copied " + command);
    } catch {
      report("Clipboard unavailable. Select and copy the command manually.");
    }
  }
  const settled = !items.length && !running && !pending && !stopped;
  const warned = useMemo(() => settled && logs.some(line => line.severity === "warning"), [settled, logs]);
  return <div className="fix-list">
    {demo && <small>Mock examples · Actions modify this project</small>}
    {copy && <small role="status">{copy}</small>}
    {error && <div className="error" role="alert">{error}</div>}
    {!items.length && (running ? <p>Diagnostics will update when the run finishes.</p>
      : pending ? <p role="status">Checking this run…</p>
      : failure ? <FailureSummary {...{ failure, open }} /> : !error && <p>No diagnostics for this run.</p>)}
    {warned && <WarningGroups {...{ logs, project }} open={() => open("warnings")} />}
    {items.map(d => {
      const config = d.quick_fixes.find(f => f.action.kind === "set_config")?.action;
      const setting = relatedSetting(project, d);
      return <article key={d.id}>
      <div>
        <strong className={d.severity === "error" ? "red" : d.severity === "warning" ? "amber" : "blue"}>{d.severity}</strong>
        {config?.kind === "set_config" ?
          <button className="purple" onClick={() => edit(config.key)}>{d.title}</button> : <b>{d.title}</b>} <small>{d.node_id && d.node_id + " · "}{d.rule_id}</small>
        <p>{d.summary}</p>
        {d.file_path && <NativeTool client={client} viewer="vs_code" path={d.file_path} options={() => ({ line: d.line_number })} />}
        {d.file_path && <code className="purple">{d.file_path}{d.line_number != null && ":" + d.line_number}</code>}
        {d.evidence && <code>{d.evidence}</code>}
      </div>
      <div>
        {d.quick_fixes.map(({ id, action, label, description }) => <div className="fix" key={id} title={description}>
          {action.kind === "run_command_hint" ? <>
            {d.rule_id.startsWith("spice.") && <small>{label}</small>}
            <code>{action.command}</code>
            <button onClick={() => void copyCommand(action.command)}>{action.command.startsWith(".") ? "Copy line" : "Copy command"}</button>
          </> : <>
            <button disabled={locked} onClick={() => apply(action)}>
              {label}{action.kind === "set_config" && " · " + action.key + " = " + JSON.stringify(action.value)}
            </button>
            {action.kind === "set_config" && <button onClick={() => edit(action.key)}>Edit {action.key}</button>}
            {action.kind === "set_config" && (action.rerun_from_node || isAreaFix(action.key)) &&
              <button disabled={locked} onClick={() => apply(action, true)}>Apply &amp; {runLabel}</button>}
          </>}
        </div>)}
        {orfsMissing(project, d.rule_id, d.evidence, d.summary) && <div className="fix">
          <button onClick={() => edit(orfsLocation)}>Open ORFS Location setting</button>
        </div>}
        {d.rule_id === "flow.warning_summary" && <div className="fix">
          <button onClick={() => open("warnings")}>Open Warnings</button>
        </div>}
        {setting && <div className="fix"><button onClick={() => edit(setting.key)}>{setting.label}</button></div>}
      </div>
    </article>;
    })}
  </div>;
}
