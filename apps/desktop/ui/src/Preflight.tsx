import { isAreaFix } from "./floorplan";
import { friendlyError } from "./friendlyError";
import { circuitSetting } from "./runFailure";
import { orfsLocation, orfsMissing } from "./orfsLocation";
import { extraSettings } from "./signoffModel";
import { SdcButton, type GenerateSdc } from "./RtlActions";
import { needsSdc } from "./rtlTools";
import { useEffect, useState } from "react";
import type { PreflightResponse, ProjectManifest, QuickFix, QuickFixAction } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { Modal } from "./Modal";

export function Preflight({ client, project, target, auto, applied, disabled, generate, clocks, close, run, apply, edit }: {
  client: OpenHighwayClient;
  project: ProjectManifest;
  target?: string;
  auto: boolean;
  /** The fix that led to this check. */
  applied?: string;
  generate: GenerateSdc;
  clocks: string[];
  disabled: boolean;
  close: () => void;
  run: () => void;
  /** Applies a fix. One that changes the project also starts the next check. */
  apply: (action: QuickFixAction, label: string, rerun: boolean) => void;
  edit: (key: string) => void;
}) {
  const [result, setResult] = useState<PreflightResponse>();
  const [error, fail] = useState("");
  const [copied, report] = useState("");
  useEffect(() => {
    let active = true;
    // The previous answer was about other settings.
    setResult(undefined);
    fail("");
    client.preflightProject({ project }).then(check => {
      if (active) setResult(check);
    }, e => { if (active) fail(friendlyError(e)); });
    return () => { active = false; };
  }, [client, project]);

  const clockIssue = result?.issues.some(i => i.code === "multiple_clocks_without_sdc");
  const multiClock = needsSdc(project, clocks) || clockIssue;
  const hardError = result && (!result.ready || result.issues.some(issue => issue.severity === "error"));
  const warnings = multiClock || result?.issues.length;
  useEffect(() => {
    if (auto && !multiClock && !disabled && result?.ready && !result.issues.length) run();
  }, [auto, disabled, result, run, multiClock]);

  function fix({ action, label }: QuickFix, rerun = auto) {
    if (action.kind === "set_config" && action.key === "extra_json" && project.backend_id === "librelane") {
      // The streamout fix can carry serialized JSON. The schema field stores an object.
      try {
        action = { ...action, value: { ...extraSettings(project.config.extra_json), ...extraSettings(action.value) } };
      } catch {
        return fail("Invalid Extra JSON. Review the object in Flow Config before applying this fix.");
      }
    }
    if (action.kind === "run_command_hint") {
      if (!navigator.clipboard) return report("Copy the command manually.");
      navigator.clipboard.writeText(action.command).then(() => report("Command copied"),
        () => report("Copy the command manually."));
    } else {
      close();
      apply(action, label, action.kind === "open_panel" ? false : rerun);
    }
  }
  return <Modal title="Preflight" close={close}>
    {applied && <p role="status" className="green">Applied · {applied}</p>}
    {!result && !error && <p role="status">Checking project…</p>}
    {error && <div role="alert" className="error">Preflight unavailable · {error}</div>}
    {result && <strong className={!hardError ? warnings ? "amber" : "green" : "red"}>
      {!hardError ? warnings ? "Review warnings" : "Ready to run" : "Preflight found errors"}
    </strong>}
    {result?.issues.map(({ code, severity, title, detail, quick_fix: quick }, i) => {
      const circuit = quick?.action.kind !== "open_panel" && circuitSetting(project, title, detail);
      return <section className="preflight-issue" key={code + i}>
        <h3><small className={severity === "error" ? "red" : severity === "warning" ? "amber" : "blue"}>{severity}</small>{title}</h3>
        <p>{detail}</p>
        {quick?.action.kind === "run_command_hint" && <code>{quick.action.command}</code>}
        {quick && <button className="purple" title={quick.description} onClick={() => fix(quick)}>{quick.label}</button>}
        {!auto && quick?.action.kind === "set_config" && isAreaFix(quick.action.key) &&
          <button disabled={disabled} onClick={() => fix(quick, true)}>Apply &amp; run</button>}
        {orfsMissing(project, code, title, detail) &&
          <button onClick={() => { close(); edit(orfsLocation); }}>Open ORFS Location setting</button>}
        {circuit && <button onClick={() => { close(); edit(circuit.key); }}>{circuit.label}</button>}
      </section>;
    })}
    {multiClock && !clockIssue && <p className="amber">Multiple clocks without a custom SDC · {clocks.join(", ")}</p>}
    {multiClock && <SdcButton {...{ generate, disabled }} />}
    {copied && <small role="status">{copied}</small>}
    {hardError && <p className="red" role="alert">Resolve the errors before continuing the run.</p>}
    <div className="actions">
      <button className="cancel" onClick={close}>Close</button>
      {(error || result) && <button className="primary" disabled={disabled || hardError} onClick={run}>
        {result?.ready && !warnings ? "Run Flow" : "Continue Run"}{target && " to " + target}
      </button>}
    </div>
  </Modal>;
}
