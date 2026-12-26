import { useContext, useEffect, useState } from "react";
import { isCircuit, readCircuits, type CircuitFile } from "./netlistNodes";
import { PaneVisible } from "./Pane";
import type { OpenHighwayClient } from "./transport/client";

/**
 * The circuits among some workspace paths. Reads them again whenever their tab comes back on screen, and after a
 * save in the editor, which counts up `saves`.
 */
export function useCircuits(client: OpenHighwayClient, paths: string[], saves: number, enabled = true) {
  const visible = useContext(PaneVisible);
  const key = paths.filter(isCircuit).join("\n");
  const [result, setResult] = useState<{ key: string; files: CircuitFile[]; complete: boolean }>();
  useEffect(() => {
    if (!visible || !enabled) return;
    let active = true;
    const timer = setTimeout(() => {
      void readCircuits(client, key.split("\n").filter(Boolean)).then(read => { if (active) setResult({ key, ...read }); });
    }, 200);
    return () => { active = false; clearTimeout(timer); };
  }, [client, key, saves, enabled, visible]);
  return result?.key === key ? result : undefined;
}
