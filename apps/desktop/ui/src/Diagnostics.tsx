import { friendlyError } from "./friendlyError";
import { orfsLocation, orfsMissing } from "./orfsLocation";
import { useEffect, useState } from "react";
import type { FlowDiagnostic, LogLine, ProjectManifest, QuickFixAction, RunMetrics } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export function useDiagnostics(client: OpenHighwayClient, project: ProjectManifest, logs: LogLine[],
  metrics: RunMetrics | undefined, failed: string | undefined, running: boolean, demo: boolean) {
  const [items, setItems] = useState<FlowDiagnostic[]>([]);
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    setItems([]);
    fail("");
    if (running || (!logs.length && !metrics && !failed && !demo)) return;
    const examples: LogLine[] = demo ? (project.backend_id === "spice" ? ["ngspice: timestep too small"] : [
      "Routing congestion near macro boundary",
      project.source_files[0] + ":3: missing port clk",
      "yosys: command not found",
    ]).map((text, i) => ({ text, severity: "error", seq: logs.length + i + 1, timestamp: project.created_at })) : [];
    client.analyzeDiagnostics({ project, logs: demo ? logs.concat(examples) : logs, metrics, failed_node_id: failed })
      .then(result => { if (active) setItems(result.diagnostics); },
        e => { if (active) fail(friendlyError(e)); });
    return () => { active = false; };
  }, [client, project, logs, metrics, failed, running, demo]);
  return { items, error, demo, running };
}

export function Diagnostics({ items, error, demo, running, project, runLabel, locked, apply, edit }: ReturnType<typeof useDiagnostics> & {
  project: ProjectManifest;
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
  return <div className="fix-list">
    {demo && <small>Mock examples · Actions modify this project</small>}
    {copy && <small role="status">{copy}</small>}
    {error ? <div className="error" role="alert">{error}</div> : !items.length &&
      <p>{running ? "Diagnostics will update when the run finishes." : "No diagnostics for this run."}</p>}
    {items.map(d => {
      const config = d.quick_fixes.find(f => f.action.kind === "set_config")?.action;
      return <article key={d.id}>
      <div>
        <strong className={d.severity === "error" ? "red" : d.severity === "warning" ? "amber" : "blue"}>{d.severity}</strong>
        {config?.kind === "set_config" ?
          <button className="purple" onClick={() => edit(config.key)}>{d.title}</button> : <b>{d.title}</b>} <small>{d.node_id && d.node_id + " · "}{d.rule_id}</small>
        <p>{d.summary}</p>
        {d.file_path && <code className="purple">{d.file_path}{d.line_number != null && ":" + d.line_number}</code>}
        {d.evidence && <code>{d.evidence}</code>}
      </div>
      <div>
        {d.quick_fixes.map(({ id, action, label, description }) => <div className="fix" key={id} title={description}>
          {action.kind === "run_command_hint" ? <>
            <code>{action.command}</code>
            <button onClick={() => void copyCommand(action.command)}>Copy command</button>
          </> : <>
            <button disabled={locked} onClick={() => apply(action)}>
              {label}{action.kind === "set_config" && " · " + action.key + " = " + JSON.stringify(action.value)}
            </button>
            {action.kind === "set_config" && <button onClick={() => edit(action.key)}>Edit {action.key}</button>}
            {action.kind === "set_config" && action.rerun_from_node &&
              <button disabled={locked} onClick={() => apply(action, true)}>Apply &amp; {runLabel}</button>}
          </>}
        </div>)}
        {orfsMissing(project, d.rule_id, d.evidence, d.summary) && <div className="fix">
          <button onClick={() => edit(orfsLocation)}>Open ORFS Location setting</button>
        </div>}
      </div>
    </article>;
    })}
  </div>;
}
