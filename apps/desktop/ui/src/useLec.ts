import { savedLec } from "./savedLec";
import { useEffect, useRef, useState } from "react";
import type { LecRequest, LecResult, LecTargetStage, ProjectManifest } from "./contracts/protocol";
import { isCancelled, jobFailure, recoverJob, type JobNotice } from "./JobNotice";
import type { OpenHighwayClient } from "./transport/client";

export type LecOptions = Pick<LecRequest, "hierarchical_blackbox" | "use_svf_guidance">;

export type LecState = JobNotice & {
  active?: LecTargetStage;
  cancelling?: boolean;
  result?: LecResult;
  restored?: boolean;
};

export function useLec(client: OpenHighwayClient, project: ProjectManifest, revision: string) {
  const [state, set] = useState<LecState>({});
  const job = useRef<LecRequest | undefined>(undefined);
  useEffect(() => {
    const empty: LecState = {};
    set(empty);
    let worker: Worker | undefined;
    let active = true;
    function restore(result?: LecResult) {
      worker?.terminate();
      // A proof started since opening the project always takes precedence.
      if (active && result) set(prev => prev === empty ? { result, restored: true } : prev);
    }
    if (project.domain !== "analog") {
      if (client.mode === "http" && typeof Worker !== "undefined") {
        // Chromium logs optional HTTP 404s on the page even when fetch handles them.
        try {
          worker = new Worker(new URL("./transport/lecReader.worker.ts", import.meta.url), { type: "module" });
          worker.onmessage = e => restore(e.data);
          worker.onerror = e => { e.preventDefault(); worker?.terminate(); };
          worker.postMessage(project.id);
        } catch { worker?.terminate(); }
      } else void savedLec(client, project.id).then(restore);
    }
    return () => { active = false; worker?.terminate(); job.current = undefined; };
  }, [client, project.id, project.domain, project.backend_id, project.pdk, project.top_module, revision]);

  async function command(stage: LecTargetStage | "cancel", options?: LecOptions) {
    if (stage === "cancel") {
      if (state.cancelling) return;
      if (state.status === "conflict") {
        set({ status: "conflict", cancelling: true });
        const notice = await recoverJob(() => client.cancelFormalLec(project.id));
        set(prev => prev.status === "conflict" && prev.cancelling ? notice : prev);
        return;
      }
      const current = job.current;
      if (!current) return;
      set(prev => ({ ...prev, cancelling: true }));
      try {
        const { cancelled } = await client.cancelFormalLec(project.id);
        if (!cancelled && job.current === current) set(prev => ({ ...prev, cancelling: false }));
      } catch (e) {
        if (job.current === current) set(prev => ({ ...prev, cancelling: false, error: String(e) }));
      }
      return;
    }
    if (job.current || state.cancelling) return;
    const request = { project, target_stage: stage, ...options };
    job.current = request;
    set({ active: stage });
    try {
      const result = await client.runFormalLec(request);
      if (job.current === request) set(isCancelled(result) ? { status: "cancelled" } : { result });
    } catch (e) {
      if (job.current === request) set(jobFailure(e));
    } finally { if (job.current === request) job.current = undefined; }
  }
  return { state, command };
}
