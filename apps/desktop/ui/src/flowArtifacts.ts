import type { ArtifactRef, FlowGraph, FlowNode, RunRecord, StageCheckpoint } from "./contracts/protocol";
import { checkpointPaths } from "./flowHistory";

type Output = ArtifactRef | string;
type Report = { artifacts?: Output[]; outputs?: Output[] };

export function flowArtifacts(nodes: FlowNode[], checkpoints: StageCheckpoint[], plan?: FlowGraph & Report,
  run?: RunRecord & Report, selected?: string) {
  const files = new Map<string, Pick<ArtifactRef, "kind" | "size_bytes" | "relative_path">>();
  function add(output: Output | null | undefined, kind: string) {
    if (!output) return;
    const path = typeof output === "string" ? output : output.relative_path;
    if (!path || files.has(path)) return;
    files.set(path, typeof output === "string" ? { kind, relative_path: path } : output);
  }
  function collect(outputs: unknown, kind: string) {
    if (!Array.isArray(outputs)) return;
    for (const output of outputs) add(output, kind);
  }

  if (!selected) collect(plan?.artifacts, "Plan");
  for (const node of nodes) {
    if (selected && node.id !== selected) continue;
    collect(node.produced_artifacts, node.label);
    // Most backends declare output kinds (e.g. spice_raw), not paths.
    if (node.status.startsWith("succeeded")) {
      for (const path of node.outputs ?? []) {
        if (typeof path === "string" && /[\\/]|\.\w+$/.test(path)) add(path, node.label);
      }
    }
  }
  for (const cp of checkpoints) {
    if (!selected || cp.node_id === selected) checkpointPaths(cp).forEach(path => add(path, cp.label));
  }
  if (!selected && run) {
    add(run.layout_snapshot_path, "Layout snapshot");
    add(run.report_snapshot_path, "Report snapshot");
    collect(run.artifacts, "Run");
    collect(run.outputs, "Run");
    const extra = run.metrics.extra;
    collect(extra?.artifacts, "Run");
    collect(extra?.outputs, "Run");
    for (const [key, path] of Object.entries(extra ?? {})) {
      if ((key === "layout_document" || key.endsWith("_path")) && typeof path === "string")
        add(path, "Run");
    }
  }
  return [...files.values()];
}
