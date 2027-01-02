import type { FlowNode, FlowResumeOptions, RunRecord, StageCheckpoint } from "./contracts/protocol";

const sequence = ["synth", "floorplan", "place", "cts", "route", "finish"];

// LibreLane calls its final graph node "signoff". The resume API calls that stage "finish".
export function resumeStages(nodes: FlowNode[], checkpoints: StageCheckpoint[]) {
  return sequence.slice(1).flatMap((from, index) => {
    const node = nodes.find(n => n.id === from || (from === "finish" && n.id === "signoff"));
    if (!node) return [];
    const predecessor = checkpoints.find(cp => cp.node_id === sequence[index] &&
      (cp.odb_path?.trim() || cp.def_path?.trim()));
    return [{ node, from, predecessor }];
  });
}

export function runResume(run?: RunRecord): FlowResumeOptions | undefined {
  const value = run?.metrics.extra?.flow_resume;
  if (!value || typeof value !== "object" || Array.isArray(value)) return;
  const resume = value as FlowResumeOptions;
  const fields = [resume.from_node_id, resume.eco_tcl, resume.eco_sdc_path];
  if (fields.every(v => v == null || typeof v === "string") && fields.some(v => v?.trim())) return resume;
}

export function ecoSummary(resume?: FlowResumeOptions) {
  const text = [resume?.eco_sdc_path, resume?.eco_tcl].filter(Boolean).join(" · ").trim().replace(/\s+/g, " ");
  return text.length > 80 ? text.slice(0, 79) + "…" : text;
}
