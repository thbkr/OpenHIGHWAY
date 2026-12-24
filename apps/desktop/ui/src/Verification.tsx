import { useEffect, useState } from "react";
import { ChevronDown } from "lucide-react";
import type { LvsResult, ProjectManifest, RtlLintResponse, StageCheckpoint } from "./contracts/protocol";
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
  const [lvsError, lvsFailed] = useState("");
  useEffect(() => {
    setLint(undefined);
    lintFailed("");
  }, [revision, project.source_files, project.top_module]);
  useEffect(() => {
    setLvs(undefined);
    lvsFailed("");
  }, [revision, latest, project.backend_id, project.pdk, project.top_module]);

  async function lintRtl() {
    showSources();
    setBusy("lint");
    setLint(undefined);
    lintFailed("");
    try { setLint(await client.lintRtlProject({ project })); }
    catch (e) { lintFailed(String(e)); }
    finally { setBusy(undefined); }
  }
  const [cancelling, setCancelling] = useState(false);
  async function cancel() {
    setCancelling(true);
    try {
      const response = await client.cancelPostLvs(project.id);
      if (!response.cancelled) setCancelling(false);
    } catch (e) { lvsFailed(String(e)); setCancelling(false); }
  }

  async function runLvs() {
    startLvs();
    setBusy("lvs");
    setLvs(undefined);
    lvsFailed("");
    try {
      const result = await client.runPostLvs({ project });
      setLvs(result);
      if (result.supported) record(result.error_count);
    } catch (e) { lvsFailed(String(e)); }
    finally { setBusy(undefined); setCancelling(false); }
  }
  return {
    busy: !!busy,
    lint: project.domain === "analog" ? undefined : {
      result: lint, error: lintError, busy: busy === "lint", run: lintRtl, jump,
    },
    lvs: project.backend_id !== "orfs" ? undefined : {
      result: lvs, error: lvsError, busy: busy === "lvs", run: runLvs, jump, cancel, cancelling,
    },
  };
}

export type Verification = ReturnType<typeof useVerification>;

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
  const { result, error, jump } = lvs;
  if (error) return <div className="error" role="alert">{error}</div>;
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
