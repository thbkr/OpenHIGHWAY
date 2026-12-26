import { useCallback, useEffect, useRef, useState } from "react";
import type { MixedSignalBridgePin, MixedSignalCosimResult, MixedSignalCosimSetup, ProjectManifest, RtlPortInfo } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

/** A port that drives no node, or a node that the circuit does not have. The results then say nothing about it. */
const unconnected = (warning: string) => /drives nothing|has no node/i.test(warning);

/** ngspice can expose a port as a bus, individual bits or a voltage on a dig_ node. */
export function missingOutputs(ports: RtlPortInfo[], signals: string[]) {
  const names = new Set<string>();
  for (const signal of signals) {
    const name = signal.toLowerCase().replace(/^v\((.*)\)$/, "$1").replace(/^dig\d*_/, "");
    names.add(name);
    names.add(name.replace(/(?:_\d+|\[\d+(?::\d+)?\])$/, ""));
  }
  return ports.filter(p => p.direction === "output" && !names.has(p.name.toLowerCase())).map(p => p.name);
}

export function cosimOutcome(result: MixedSignalCosimResult) {
  const all = result.warnings ?? [];
  const warnings = [...all.filter(unconnected), ...all.filter(w => !unconnected(w))]
    .map(text => ({ text, unconnected: unconnected(text) }));
  return {
    warnings,
    ...(!result.succeeded ? { tone: "red", text: "Stopped" } as const
      : warnings.length ? { tone: "amber", text: "Completed with warnings" } as const
      : { tone: "green", text: "Succeeded" } as const),
  };
}

/** The setup of the project, with defaults for what it leaves open. */
export function cosimSetup(project: ProjectManifest) {
  const tran = project.analog_setup?.analyses?.find(a => a.kind === "tran");
  const savedVdd = project.backend_id === "spice" ? undefined : project.backend_configs?.spice?.vdd_v;
  return {
    digital_top: project.domain === "mixed_signal" ? project.top_module : "",
    digital_sources: project.source_files.filter(f => /\.s?v$/i.test(f)),
    analog_netlist: project.source_files.find(f => /\.(spice|sp|cir|sch)$/i.test(f)) ?? "",
    bridges: [blankPin()],
    tran_step_ns: tran?.step_ns,
    tran_stop_ns: tran?.stop_ns,
    ...project.cosim_setup,
    vdd_v: project.cosim_setup?.vdd_v ?? Number(savedVdd ?? project.config.vdd_v ?? 1.8),
  };
}

export const blankPin = (): MixedSignalBridgePin => ({ name: "", analog_node: "", direction: "analog_to_digital", bit_width: 1 });

/** What a co-simulation of the project runs with. */
export function cosimInputs(project: ProjectManifest) {
  const setup = cosimSetup(project);
  return {
    digital_top: setup.digital_top?.trim() ?? "", analog_netlist: setup.analog_netlist?.trim() ?? "",
    digital_sources: setup.digital_sources,
    bridges: setup.bridges.map(p => ({ ...p, name: p.name.trim(), analog_node: p.analog_node.trim() })),
    vdd_v: setup.vdd_v, v_il_v: setup.v_il_v ?? null, v_ih_v: setup.v_ih_v ?? null,
    t_rise_ns: setup.t_rise_ns ?? null, t_fall_ns: setup.t_fall_ns ?? null,
    tran_step_ns: setup.tran_step_ns ?? null, tran_stop_ns: setup.tran_stop_ns ?? null, corner: setup.corner?.trim() || null,
  } satisfies MixedSignalCosimSetup;
}

export type SavedCosim = {
  /** Its inputs have changed since. */
  outdated?: boolean;
  result?: MixedSignalCosimResult;
  record: (result?: MixedSignalCosimResult) => void;
};

/** The latest co-simulation of the project, also after a refresh or a restart. */
export function useCosimResult(client: OpenHighwayClient, project: ProjectManifest, revision: string): SavedCosim {
  const { id, domain } = project;
  const [latest, set] = useState<{ id: string; result?: MixedSignalCosimResult }>();
  const changes = useRef(0);
  useEffect(() => {
    set(undefined);
    if (domain === "digital") return;
    const before = ++changes.current;
    // A run that starts in the meantime has the newer result.
    client.getMixedSignalCosim(id).then(result => {
      if (changes.current === before && result && typeof result.succeeded === "boolean") set({ id, result });
    }, () => { /* The panel still works without the previous result. */ });
    return () => { changes.current++; };
  }, [client, id, domain, revision]);
  const record = useCallback((result?: MixedSignalCosimResult) => {
    changes.current++;
    set({ id, result });
  }, [id]);
  return { result: latest?.id === id ? latest.result : undefined, record };
}
