import { useEffect, useRef, useState } from "react";
import type { DynamicPowerResult, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import type { PowerInputs } from "./powerModel";
import { jobFailure, recoverJob, type JobNotice } from "./JobNotice";
import { friendlyError } from "./friendlyError";

export type PowerState = JobNotice & { layout?: string; active?: boolean; cancelling?: boolean; result?: DynamicPowerResult };

export function useDynamicPower(client: OpenHighwayClient, project: ProjectManifest, revision: string, connectedPanel: boolean) {
  const [state, set] = useState<PowerState>({});
  const sequence = useRef(0);
  useEffect(() => {
    const request = ++sequence.current;
    set({});
    if (project.domain === "analog" || connectedPanel) return;
    client.getDynamicPower(project.id).then(result => {
      if (request === sequence.current && result?.project_id === project.id) set({ result });
    }, e => {
      if (request === sequence.current) set({ error: "Could not load dynamic power. " + friendlyError(e) });
    });
    return () => { sequence.current++; };
  }, [client, project.id, project.domain, revision, connectedPanel]);

  async function command(input: PowerInputs | "cancel", layout?: string) {
    if (input === "cancel") {
      const current = sequence.current;
      set(prev => ({ ...prev, cancelling: true }));
      const notice = await recoverJob(() => client.cancelDynamicPower());
      if (current === sequence.current) {
        if (notice.status === "cancelled") sequence.current++;
        set(prev => ({ result: prev.result, layout: prev.layout, ...notice, active: prev.active && notice.status !== "cancelled" }));
      }
      return;
    }
    const request = ++sequence.current;
    set(prev => ({ active: true, layout: prev.layout, result: prev.result }));
    try {
      const result = await client.runDynamicPower({ project, ...input });
      if (sequence.current === request) set({ result, layout });
    } catch (e) {
      if (sequence.current === request) set(prev => ({ result: prev.result, layout: prev.layout, ...jobFailure(e) }));
    }
  }
  return { state, command };
}
