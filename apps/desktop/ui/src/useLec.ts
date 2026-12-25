import { useEffect, useRef, useState } from "react";
import type { LecRequest, LecResult, LecTargetStage, ProjectManifest } from "./contracts/protocol";
import { isCancelled, jobFailure, recoverJob, type JobNotice } from "./JobNotice";
import type { OpenHighwayClient } from "./transport/client";

export type LecState = JobNotice & {
  active?: LecTargetStage;
  cancelling?: boolean;
  result?: LecResult;
};

export function useLec(client: OpenHighwayClient, project: ProjectManifest, revision: string) {
  const [state, set] = useState<LecState>({});
  const job = useRef<LecRequest | undefined>(undefined);
  useEffect(() => {
    set({});
    return () => { job.current = undefined; };
  }, [project.id, project.backend_id, project.pdk, project.top_module, revision]);

  async function command(stage: LecTargetStage | "cancel") {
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
    const request = { project, target_stage: stage };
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
