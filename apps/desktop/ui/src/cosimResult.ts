import { useCallback, useEffect, useRef, useState } from "react";
import type { MixedSignalCosimResult, ProjectManifest, RtlPortInfo } from "./contracts/protocol";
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

export type SavedCosim = {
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
