import { friendlyError } from "./friendlyError";
import { useCallback, useEffect, useRef, useState } from "react";
import { isCancelled } from "./JobNotice";
import type { AnalogPexResult, AnalogSetupConfig, AnalogVerifyResult, PexMode, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export type PhysicalCommand =
  | { kind: "verify"; cell_name?: string; schematic_path?: string; run_drc: boolean; run_lvs: boolean }
  | { kind: "pex"; cell_name?: string; mode: PexMode; cthresh_ff: number; rthresh_ohm: number | null }
  | { kind: "cancel" };

export type PhysicalState = {
  active?: "verify" | "pex";
  cancelling?: boolean;
  cancelled?: "verify" | "pex";
  log?: string;
  error?: string;
  verify?: AnalogVerifyResult;
  pex?: AnalogPexResult;
};

/** What a post-layout simulation needs after a refresh. */
export type ExtractedView = Pick<AnalogSetupConfig, "layout_path" | "pex_netlist_path" | "pex_mode" | "sim_view">;

export function useSignoff(client: OpenHighwayClient, project: ProjectManifest, revision: string,
  extracted: (view: ExtractedView) => void) {
  const [state, set] = useState<PhysicalState>({});
  const job = useRef<PhysicalCommand | undefined>(undefined);
  const setup = project.analog_setup;
  const layout_path = setup?.layout_path;
  useEffect(() => {
    set({});
    return () => { job.current = undefined; };
  }, [project.id, project.backend_id, project.top_module, setup?.top_cell, project.pdk, layout_path, revision]);
  // The latest check of this layout outlives a refresh. Another top cell only clears it.
  useEffect(() => {
    if (project.domain === "digital" || !layout_path) return;
    let active = true;
    client.getAnalogVerify(project.id).then(verify => {
      if (!active || verify?.layout_path !== layout_path) return;
      set(prev => prev.active || prev.verify || prev.cancelled ? prev : { ...prev, verify });
    }, () => { /* The checks still run without the previous result. */ });
    return () => { active = false; };
  }, [client, project.id, project.domain, project.backend_id, project.pdk, layout_path, revision]);

  const pexRequest = useRef(0);
  useEffect(() => {
    if (project.domain === "digital") return;
    const request = ++pexRequest.current;
    client.getAnalogPex(project.id).then(pex => {
      if (pex && pexRequest.current === request) set(prev => ({ ...prev, pex }));
    }, () => { /* PEX remains available without a saved result. */ });
    return () => { pexRequest.current++; };
  }, [client, project.id, project.domain, project.backend_id, project.pdk, layout_path, setup?.top_cell, project.top_module, revision]);

  const onLog = useCallback((kind: PhysicalState["active"], log?: string) => {
    if (log) set(prev => prev.active === kind ? { ...prev, log } : prev);
  }, []);

  async function run(command: PhysicalCommand) {
    if (command.kind === "cancel") {
      const current = job.current;
      if (!current) return;
      set(prev => ({ ...prev, cancelling: true }));
      try {
        if (current.kind === "verify") await client.cancelAnalogVerify(project.id);
        else await client.cancelAnalogPex(project.id);
      } catch (e) {
        if (job.current === current) set(prev => ({ ...prev, error: friendlyError(e), cancelling: false }));
      }
      return;
    }
    if (job.current || !layout_path) return;
    if (command.kind === "pex") pexRequest.current++;
    job.current = command;
    set(prev => ({ ...prev, [command.kind]: undefined, active: command.kind, cancelled: undefined, error: "", log: "" }));
    try {
      const request = { project, layout_path, cell_name: command.cell_name };
      if (command.kind === "verify") {
        const { run_drc, run_lvs, schematic_path } = command;
        const verify = await client.runAnalogVerify({ ...request, run_drc, run_lvs, schematic_path });
        if (job.current === command) set(prev => isCancelled(verify) ? { ...prev, cancelled: "verify" } : { ...prev, verify });
      } else {
        const { mode, cthresh_ff, rthresh_ohm } = command;
        const pex = await client.extractAnalogPex({ ...request, mode, cthresh_ff, rthresh_ohm });
        if (job.current !== command) return;
        if (isCancelled(pex)) return set(prev => ({ ...prev, cancelled: "pex" }));
        set(prev => ({ ...prev, pex }));
        if (pex.supported && pex.pex_netlist_path) extracted({
          layout_path, pex_netlist_path: pex.pex_netlist_path, pex_mode: pex.mode, sim_view: setup?.sim_view,
        });
      }
    } catch (e) {
      if (job.current === command) set(prev => isCancelled(e) ? { ...prev, cancelled: command.kind } : { ...prev, error: friendlyError(e) });
    } finally {
      if (job.current === command) {
        job.current = undefined;
        set(prev => ({ ...prev, active: undefined, cancelling: false }));
      }
    }
  }
  return { state, run, onLog };
}
