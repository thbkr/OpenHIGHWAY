import { useEffect, useEffectEvent, useRef } from "react";
import type { ProjectManifest, RunRecord, WaveformArtifact } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

/** Clocks of the file system and of the server can differ a little. */
const tolerance = 5000;

/** The nominal corner by its name, or else the first one of the project. */
export function nominalCorner(names: string[], configured: string[]) {
  const order = [...configured, ...[...names].sort()].filter(name => names.includes(name));
  for (const pattern of [/^tt_25c$/i, /^(?:tt|typ|nom)[a-z]*_(?:25|27)c/i, /^(?:tt|typ|nom)/i]) {
    const found = order.find(name => pattern.test(name));
    if (found) return found;
  }
  return order[0];
}

/**
 * The waveform to show after an analog run: the open one if the run has written it again, or else the first
 * analysis of the nominal corner. Files from before the run do not count.
 */
export function runWaveform(files: WaveformArtifact[], project: ProjectManifest, startedAt: string, open?: string) {
  const start = Date.parse(startedAt) - tolerance;
  const written = files.flatMap(({ path, modified_at }) => {
    const match = /(?:^|\/)sim_([^/]+)\/([a-z]+)(_\d+)?\.raw$/i.exec(path.replaceAll("\\", "/"));
    if (!match || (modified_at && Date.parse(modified_at) < start)) return [];
    return [{ path, corner: match[1], analysis: match[2].toLowerCase(), first: !match[3] }];
  });
  if (written.some(file => file.path === open)) return open;
  const corner = nominalCorner([...new Set(written.map(file => file.corner))], String(project.config.corners ?? "").split(/[,\s]+/));
  // An operating point is a single value for each node, so it comes last.
  const kinds: string[] = (project.analog_setup?.analyses ?? []).map(a => a.kind);
  const order = [...kinds.filter(kind => kind !== "op"), "tran", "ac", "dc", "noise"];
  const rank = (file: typeof written[number]) => (order.indexOf(file.analysis) + 1 || order.length + 1) + (file.first ? 0 : .5);
  return written.filter(file => file.corner === corner).sort((a, b) => rank(a) - rank(b))[0]?.path;
}

/** Opens the nominal corner of an analog run that has ended while this window was open. */
export function useCornerWaveform(client: OpenHighwayClient, project: ProjectManifest, run: RunRecord | undefined,
  current: string | undefined, open: (path: string) => void) {
  const handled = useRef("");
  const show = useEffectEvent((files: WaveformArtifact[], { run_id, started_at }: RunRecord) => {
    handled.current = run_id;
    const path = runWaveform(files, project, started_at, current);
    if (path) open(path);
  });
  useEffect(() => {
    if (!run || run.backend_id !== "spice" || handled.current === run.run_id) return;
    let active = true;
    // The Waveforms page reports a list that cannot be read.
    client.listWaveforms(run.project_id).then(files => { if (active) show(files, run); }, () => {});
    return () => { active = false; };
  }, [client, run]);
}
