import type { AnalogCornerMetrics, LogLine, ProjectManifest, RunMetrics, RunRecord } from "./contracts/protocol";

/** What is known about a run that failed, or that missed specifications, when no diagnostic rule explains it. */
export type RunFailure = {
  /** The run itself failed, rather than only some of its corners. */
  broken: boolean;
  errors: LogLine[];
  corners: AnalogCornerMetrics[];
  /** All corners with results. */
  total: number;
};

export function runFailure(run: RunRecord | undefined, stopped: boolean, metrics: RunMetrics | undefined, logs: LogLine[]): RunFailure | undefined {
  if (!run || stopped) return;
  const all = run.backend_id === "spice" ? metrics?.analog_corners ?? [] : [];
  const corners = all.filter(c => !c.passed);
  if (run.succeeded && !corners.length) return;
  return { broken: !run.succeeded, corners, total: all.length, errors: logs.filter(line => line.severity === "error") };
}

/** The setting that names the circuit, if a message says that it is not clear which one to simulate. */
export function circuitSetting(project: ProjectManifest, ...texts: (string | null | undefined)[]) {
  if (project.backend_id !== "spice" || !texts.some(text => /circuit to simulate is not clear/i.test(text ?? ""))) return;
  return project.domain === "mixed_signal" || project.analog_setup?.top_cell
    ? { key: "top_cell", label: "Set Analog Top Cell" } : { key: "top_module", label: "Set Top Module" };
}
