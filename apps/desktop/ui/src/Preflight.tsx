import { useEffect, useState } from "react";
import type { PreflightResponse, ProjectManifest, QuickFixAction } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { Modal } from "./Modal";

export function Preflight({ client, project, target, auto, disabled, close, run, apply }: {
  client: OpenHighwayClient;
  project: ProjectManifest;
  target?: string;
  auto: boolean;
  disabled: boolean;
  close: () => void;
  run: () => void;
  apply: (action: QuickFixAction) => void;
}) {
  const [result, setResult] = useState<PreflightResponse>();
  const [error, fail] = useState("");
  const [copied, report] = useState("");
  useEffect(() => {
    let active = true;
    client.preflightProject({ project }).then(check => {
      if (active) setResult(check);
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, project]);

  useEffect(() => {
    if (auto && !disabled && result?.ready && !result.issues.length) run();
  }, [auto, disabled, result, run]);

  function fix(action: QuickFixAction) {
    if (action.kind === "run_command_hint") {
      if (!navigator.clipboard) return report("Copy the command manually.");
      navigator.clipboard.writeText(action.command).then(() => report("Command copied"),
        () => report("Copy the command manually."));
    } else {
      close();
      apply(action);
    }
  }
  return <Modal title="Preflight" close={close}>
    {!result && !error && <p role="status">Checking project…</p>}
    {error && <div role="alert" className="error">Preflight unavailable · {error}</div>}
    {result && <strong className={result.ready ? result.issues.length ? "amber" : "green" : "red"}>
      {result.ready ? result.issues.length ? "Review warnings" : "Ready to run" : "Preflight found errors"}
    </strong>}
    {result?.issues.map(({ code, severity, title, detail, quick_fix: quick }, i) =>
      <section className="preflight-issue" key={code + i}>
        <h3><small className={severity === "error" ? "red" : severity === "warning" ? "amber" : "blue"}>{severity}</small>{title}</h3>
        <p>{detail}</p>
        {quick?.action.kind === "run_command_hint" && <code>{quick.action.command}</code>}
        {quick && <button className="purple" title={quick.description} onClick={() => fix(quick.action)}>{quick.label}</button>}
      </section>)}
    {copied && <small role="status">{copied}</small>}
    <div className="actions">
      <button className="cancel" onClick={close}>Close</button>
      {(error || result) && <button className="primary" disabled={disabled} onClick={run}>
        {result?.ready && !result.issues.length ? "Run Flow" : "Continue Run"}{target && " to " + target}
      </button>}
    </div>
  </Modal>;
}
