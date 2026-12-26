import { friendlyError } from "./friendlyError";
import { useEffect, useState } from "react";
import { JobNotice, isCancelled, jobFailure, recoverJob } from "./JobNotice";
import { ChevronDown, TriangleAlert } from "lucide-react";
import type { LvsResult, ProjectManifest, RtlLintResponse, RtlSimResult, StageCheckpoint } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import type { SourceLocation } from "./Sources";

export function hasFinalGds(checkpoints: StageCheckpoint[], documentId: string) {
  return [documentId, ...checkpoints.map(c => c.gds_path)].some(path => /(?:^|[\\/])6_final\.gds$/i.test(path ?? ""));
}

export function useVerification(client: OpenHighwayClient, project: ProjectManifest, revision: string,
  latest: string | undefined, record: (count: number) => void, jump: (location: SourceLocation) => void,
  showSources: () => void, startLvs: () => void) {
  const [busy, setBusy] = useState<"lint" | "lvs">();
  const [lint, setLint] = useState<RtlLintResponse>();
  const [lvs, setLvs] = useState<LvsResult>();
  const [lintError, lintFailed] = useState("");
  const [notice, setNotice] = useState<JobNotice>({});
  useEffect(() => {
    setLint(undefined);
    lintFailed("");
  }, [revision, project.source_files, project.top_module]);
  useEffect(() => {
    setLvs(undefined);
    setNotice({});
  }, [revision, latest, project.backend_id, project.pdk, project.top_module]);

  async function lintRtl() {
    showSources();
    setBusy("lint");
    setLint(undefined);
    lintFailed("");
    try { setLint(await client.lintRtlProject({ project })); }
    catch (e) { lintFailed(friendlyError(e)); }
    finally { setBusy(undefined); }
  }
  const [cancelling, setCancelling] = useState(false);
  async function cancel() {
    if (cancelling) return;
    setCancelling(true);
    if (notice.status === "conflict") {
      const outcome = await recoverJob(() => client.cancelPostLvs(project.id));
      setNotice(outcome);
      setCancelling(false);
      return;
    }
    try {
      const response = await client.cancelPostLvs(project.id);
      if (!response.cancelled) setCancelling(false);
    } catch (e) { setNotice({ error: friendlyError(e) }); setCancelling(false); }
  }

  async function runLvs() {
    startLvs();
    setBusy("lvs");
    setLvs(undefined);
    setNotice({});
    try {
      const result = await client.runPostLvs({ project });
      if (isCancelled(result)) return setNotice({ status: "cancelled" });
      setLvs(result);
      if (result.supported) record(result.error_count);
    } catch (e) { setNotice(jobFailure(e)); }
    finally { setBusy(undefined); setCancelling(false); }
  }
  return {
    busy: !!busy || cancelling,
    lint: project.domain === "analog" ? undefined : {
      result: lint, error: lintError, busy: busy === "lint", run: lintRtl, jump,
    },
    lvs: project.backend_id !== "orfs" ? undefined : {
      result: lvs, notice, busy: busy === "lvs", run: runLvs, jump, cancel, cancelling,
    },
  };
}

export type Verification = ReturnType<typeof useVerification>;

const staleText = "RTL sources changed after this netlist was generated. Run synthesis or PnR again before trusting this result.";

/** What a simulation passed or failed with that the simulator itself did not report. */
export function simWarnings({ stale_netlist, warnings, sim_mode_used }: RtlSimResult) {
  const texts = (warnings ?? []).map(text => text.trim()).filter(Boolean);
  const stale = !!stale_netlist || ((sim_mode_used ?? "rtl") !== "rtl" && texts.some(text => /\b(stale|outdated)\b/i.test(text)));
  return { stale, texts: stale && !texts.length ? [staleText] : texts };
}

/** Qualifies a simulation result, because a passing run on an old netlist proves nothing about the RTL. */
export function SimWarnings({ result }: { result: RtlSimResult }) {
  const { stale, texts } = simWarnings(result);
  if (!texts.length) return null;
  return <div className="sim-warnings" role="status" aria-label="Simulation warnings">
    <strong className="stale-badge">{stale ? "Outdated netlist" : "Warnings"}</strong>
    {texts.map((text, i) => <small className="amber" key={i}><TriangleAlert />{text}</small>)}
  </div>;
}

export function LintPanel({ lint }: Pick<Verification, "lint">) {
  if (!lint) return null;
  const { result, error, jump } = lint;
  if (error) return <div className="error" role="alert">{error}</div>;
  if (!result) return null;
  return <details className="lint-results" open>
    <summary>
      <ChevronDown />{result.tool_used}
      <span className={result.passed ? "green" : "red"}>
        {result.passed ? "Pass" : "Fail"} · {result.error_count} errors · {result.warning_count} warnings · {(result.duration_ms / 1000).toFixed(1)}s
      </span>
    </summary>
    <div>
      {result.issues.map(({ severity, code, file_path, line, column, message, snippet }, i) =>
        <button key={i} disabled={!file_path} title={snippet ?? message}
          onClick={() => file_path && jump({ path: file_path, line, column })}>
          <b className={severity === "error" ? "red" : "amber"}>{code || severity}</b>
          <code>{[file_path, line, column].filter(Boolean).join(":")}</code>
          <span>{message}</span>
        </button>)}
      {!result.issues.length && !result.passed && <pre>{result.raw_output}</pre>}
    </div>
  </details>;
}

export function LvsPanel({ lvs }: Pick<Verification, "lvs">) {
  if (!lvs) return null;
  const { result, notice, jump } = lvs;
  if (notice.status || notice.error) return <JobNotice {...notice} job="LVS" stopping={lvs.cancelling} cancel={lvs.cancel} />;
  if (!result?.supported) return null;
  const report = result.report_path;
  return <details className="lvs-results" open={!result.passed}>
    <summary><ChevronDown />{result.passed ? "Circuits match" : "LVS mismatches"} · {result.duration_ms} ms</summary>
    <div>
      {result.detail}
      {result.mismatches.map((issue, i) => <div key={i}><b>{issue.kind}</b> {issue.summary}</div>)}
      {report && <button className="purple" onClick={() => jump({ path: report })}>Open lvs.rpt</button>}
    </div>
  </details>;
}
