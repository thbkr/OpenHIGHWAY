import type { StageCheckpoint, WaveformArtifact } from "./contracts/protocol";
import { streamLayout } from "./layoutFormats";

export function surferFile(path: string) {
  return /\.(vcd|fst|ghw)$/i.test(path);
}

export function latestSimulation(files: WaveformArtifact[]) {
  let latest: WaveformArtifact | undefined;
  let newest = -Infinity;
  for (const file of files) {
    if (!surferFile(file.path)) continue;
    const time = Date.parse(file.modified_at ?? "");
    if (!latest || time > newest) {
      latest = file;
      if (Number.isFinite(time)) newest = time;
    }
  }
  return latest?.path;
}

export function openRoadFile(path: string, checkpoints: StageCheckpoint[], original?: string) {
  if (/\.odb$/i.test(path)) return path;
  for (const file of [path, original]) {
    if (!file) continue;
    const match = checkpoints.find(cp => cp.odb_path && (file === cp.gds_path || file === cp.def_path));
    if (match) return match.odb_path;
  }
  if (!streamLayout.test(path)) return path;

  // Archived GDS snapshots are separate from the flow's working checkpoints.
  const runId = (file: string) => file.match(/(?:^|[\\/])runs[\\/]([^\\/]+)[\\/]/i)?.[1];
  const run = runId(path);
  const candidates = checkpoints.flatMap(cp => cp.odb_path ? [cp.odb_path] : []);
  const sibling = path.replace(streamLayout, ".odb");
  if (candidates.includes(sibling)) return sibling;
  // A loose layout opened from Sources may belong to a different design.
  if (!run && !original) return;
  const sameRun = candidates.filter(file => run && runId(file) === run);
  const paths = sameRun.length ? sameRun : candidates.filter(file => !run || !runId(file) || runId(file) === "openhighway");
  return paths.find(file => /(?:^|[\\/])6_final\.odb$/i.test(file)) ?? paths.at(-1);
}
