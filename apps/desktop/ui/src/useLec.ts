import { useEffect, useRef, useState } from "react";
import type { LecRequest, LecResult, LecTargetStage, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export type LecState = {
  active?: LecTargetStage;
  cancelling?: boolean;
  result?: LecResult;
  error?: string;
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
    if (job.current) return;
    const request = { project, target_stage: stage };
    job.current = request;
    set({ active: stage });
    try {
      const result = await client.runFormalLec(request);
      if (job.current === request) set({ result });
    } catch (e) {
      if (job.current === request) set({ error: String(e) });
    } finally { if (job.current === request) job.current = undefined; }
  }
  return { state, command };
}
