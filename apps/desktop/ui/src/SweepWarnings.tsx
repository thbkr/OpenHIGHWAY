import type { ProjectManifest } from "./contracts/protocol";
import { sdcKey } from "./rtlTools";

export function SweepWarnings({ project, axes }: { project: ProjectManifest; axes: { key: string }[] }) {
  const sdc = project.config[sdcKey(project)];
  const clock = axes.find(a => ["clock_period_ns", "CLOCK_PERIOD"].includes(a.key));
  if (!clock || typeof sdc !== "string" || !sdc.trim()) return null;
  return <div className="strip amber" role="note">
    Custom SDC ({sdc}) overrides {clock.key}. Remove the SDC to sweep the clock period.
  </div>;
}
