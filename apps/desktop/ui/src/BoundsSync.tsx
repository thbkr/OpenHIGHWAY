import { useState } from "react";
import type { ProjectManifest } from "./contracts/protocol";
import { boundsConflicts, projectBounds, syncBounds, type Bounds } from "./floorplan";
import { CoreNotice } from "./CoreNotice";

/** Flow Config and the floorplan can both set the die and core. Shows when they disagree. */
export function BoundsSync({ project, disabled, apply }: {
  project: ProjectManifest;
  disabled: boolean;
  apply: (project: ProjectManifest) => void;
}) {
  const [before, setBefore] = useState<Bounds>();
  const conflicts = boundsConflicts(project);
  if (!conflicts.length) return <CoreNotice before={before} now={projectBounds(project)} />;
  function sync(from: "config" | "floorplan") {
    setBefore(projectBounds(project));
    apply(syncBounds(project, from));
  }
  return <div className="bounds-sync" role="status">
    <strong>Flow Config overrides the floorplan bounds.</strong>
    {conflicts.map(({ label, key, plan, flow }) => <span key={key}>
      {label} (µm) · Flow Config <code>{flow.join(" ")}</code> · Floorplan <code>{plan.join(" ")}</code>
    </span>)}
    <span>
      <button type="button" disabled={disabled} onClick={() => sync("config")}>Sync from Flow Config</button>
      <button type="button" disabled={disabled} onClick={() => sync("floorplan")}>Sync from Floorplan</button>
    </span>
  </div>;
}
