import type { FlowNode, RunRecord, StageCheckpoint } from "./contracts/protocol";

// The executor labels partial runs "<project> (to <node_id>)". Checkpoints belong
// to the current workspace, so never infer an older run's outcome from newer files.
export function hydrateStages(nodes: FlowNode[], checkpoints: StageCheckpoint[], run?: RunRecord, latest = true) {
  const completed = new Set<string>();
  const byId = new Map(nodes.map(n => [n.id, n]));
  function complete(id: string) {
    const node = byId.get(id);
    if (!node || completed.has(id)) return;
    completed.add(id);
    node.depends_on?.forEach(complete);
  }
  const target = run?.label.match(/\(to (.+)\)$/)?.[1];
  if (run?.succeeded) {
    if (target) complete(target);
    else nodes.forEach(n => complete(n.id));
  } else if (latest) {
    checkpoints.forEach(checkpoint => complete(checkpoint.node_id));
  }
  return nodes.map(n => n.status === "pending" && completed.has(n.id) ? { ...n, status: "succeeded" as const } : n);
}
