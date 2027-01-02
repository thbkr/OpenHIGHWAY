import { useEffect, useEffectEvent, useMemo, useReducer, useRef, useState } from "react";
import type { AnalogPexResult, AnalogVerifyResult, DynamicPowerResult, FingerprintResponse, LecResult, MixedSignalCosimResult, ProjectManifest, RunRecord } from "./contracts/protocol";
import { normalizeFloorplan } from "./floorplan";
import { cosimInputs } from "./cosimResult";
import type { OpenHighwayClient } from "./transport/client";

export function signature(value: unknown) {
  return JSON.stringify(value, (_, item) => item && typeof item === "object" && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(key => [key, item[key]])) : item);
}

// The backend owns the fingerprint. This key only coalesces changes to settings
// while typing and skips edits to the project name, target and testbenches.
export function runInputs(project: ProjectManifest) {
  const { backend_id, pdk, source_files, top_module, macros, floorplan, analog_setup, config } = project;
  return { backend_id, pdk, source_files, top_module, macros, floorplan: normalizeFloorplan(floorplan), analog_setup, config };
}

type Fingerprints = { run?: string | null; verify?: string | null; cosim?: string | null };

/** Which results come from other inputs than the current ones. Results without a fingerprint say nothing. */
export function staleResults(from: Fingerprints, now: FingerprintResponse) {
  const differs = (was: string | null | undefined, is: string) => !!was && was !== is;
  return {
    run: differs(from.run, now.sources_fingerprint),
    // Servers before v0.8.7 have one fingerprint for everything.
    verify: differs(from.verify, now.analog_verify_fingerprint ?? now.sources_fingerprint),
    cosim: differs(from.cosim, now.cosim_fingerprint ?? now.sources_fingerprint),
  };
}

export function stalePex(pex?: AnalogPexResult, now?: FingerprintResponse) {
  return !!pex?.sources_fingerprint && !!now &&
    pex.sources_fingerprint !== (now.analog_verify_fingerprint ?? now.sources_fingerprint);
}

export function staleProof(proof?: LecResult, now?: FingerprintResponse) {
  if (!proof || !now) return false;
  const current = proof.target_stage === "post_pnr" ? now.lec_post_pnr_fingerprint : now.lec_post_synth_fingerprint;
  return !!current && current !== proof.sources_fingerprint;
}

export function staleAudit(audit?: { sources_fingerprint?: string | null }, now?: FingerprintResponse) {
  return !!audit?.sources_fingerprint && !!now?.sources_fingerprint && audit.sources_fingerprint !== now.sources_fingerprint;
}

export function stalePower(power?: DynamicPowerResult, now?: FingerprintResponse) {
  return !!power && !!now && power.sources_fingerprint !== (now.dynamic_power_fingerprint ?? now.sources_fingerprint);
}

/** Compares the latest run, analog verification and co-simulation with the inputs that each of them depends on. */
export function useOutdated(client: OpenHighwayClient, project: ProjectManifest, opened: number, latest: {
  lec?: LecResult; power?: DynamicPowerResult;
  cdc?: string | null; sdc?: string | null; lvs?: string | null;
  run?: RunRecord; pex?: AnalogPexResult; verify?: AnalogVerifyResult; cosim?: MixedSignalCosimResult;
}) {
  const [revision, refresh] = useReducer((n: number) => n + 1, 0);
  const [result, setResult] = useState<{ scope: string; run?: string; from: Fingerprints; now: FingerprintResponse }>();
  const pex = latest.pex?.sources_fingerprint;
  const run = latest.run?.sources_fingerprint, verify = latest.verify?.sources_fingerprint, cosim = latest.cosim?.sources_fingerprint;
  const scope = JSON.stringify([opened, project.id, project.backend_id, project.pdk]);
  const key = JSON.stringify([scope, latest.cdc, latest.sdc, latest.lvs, latest.run?.run_id, verify, pex, cosim, latest.lec?.target_stage, latest.lec?.sources_fingerprint, latest.power?.sources_fingerprint]);
  const expected = !!(latest.cdc || latest.sdc || latest.lvs || run || verify || pex || cosim || latest.lec || latest.power);
  // A co-simulation without edits of its own runs with the defaults that the panel shows.
  const asked = useMemo(() => project.domain === "digital" ? project : { ...project, cosim_setup: cosimInputs(project) }, [project]);
  const settings = useMemo(() => signature([runInputs(asked), asked.cosim_setup]), [asked]);
  const previous = useRef<string>(undefined);
  const external = useRef(false);
  const read = useEffectEvent(() => client.fingerprintProject({ project: asked }));
  const keep = useEffectEvent((now: FingerprintResponse) =>
    setResult({ scope, run: latest.run?.run_id, from: { run, verify, cosim }, now }));
  useEffect(() => {
    if (!expected) return;
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [expected]);
  useEffect(() => {
    if (!expected) return;
    const request = JSON.stringify([key, revision]);
    const editing = previous.current === request;
    previous.current = request;
    let active = true;
    // Saving can write a source and its project together. Hash once after both
    // writes and ignore responses superseded by another run or workspace.
    const timer = setTimeout(() => {
      read().then(now => { if (active) keep(now); }, () => { if (active) setResult(undefined); });
    }, external.current ? 0 : editing ? 750 : 80);
    external.current = false;
    return () => { active = false; clearTimeout(timer); };
  }, [client, key, expected, settings, revision]);
  // A new result waits for its own answer, while the others keep theirs.
  const stale = result?.scope === scope ? staleResults(result.from, result.now) : undefined;
  return {
    fingerprints: result?.scope === scope ? result.now : undefined,
    outdated: !!stale?.run && result?.run === latest.run?.run_id && result?.from.run === run,
    pex: result?.scope === scope && stalePex(latest.pex, result.now),
    verify: !!stale?.verify && result?.from.verify === verify,
    cosim: !!stale?.cosim && result?.from.cosim === cosim,
    refresh,
    filesChanged() { if (expected) { external.current = true; refresh(); } },
  };
}

/**
 * The design report to show for a run. The project folder holds the report of the newest run,
 * while an earlier run needs its own archived copy.
 */
export function reportSource(runs: RunRecord[], selected: RunRecord | undefined, live: boolean): { runId?: string; missing?: number } {
  const index = runs.findIndex(run => run.run_id === selected?.run_id);
  if (index < 0 || (index === runs.length - 1 && !live)) return {};
  return runs[index].report_snapshot_path ? { runId: runs[index].run_id } : { missing: index + 1 };
}

export function comparisonRows(runs: RunRecord[], query: string, sort: string) {
  const needle = query.trim().toLowerCase();
  return runs.map((run, i) => ({ run, i })).filter(({ run, i }) => !needle ||
    [run.pdk, run.label, "#" + (i + 1), run.target_node_id, run.succeeded ? "passed" : "failed",
      JSON.stringify(run.config_snapshot ?? {})].join(" ").toLowerCase().includes(needle))
    .sort(({ run: a, i }, { run: b, i: j }) => {
      if (sort === "pdk") return a.pdk.localeCompare(b.pdk) || j - i;
      if (sort === "wns") return (b.metrics.digital?.wns_ns ?? -Infinity) - (a.metrics.digital?.wns_ns ?? -Infinity) || j - i;
      const order = Date.parse(a.started_at) - Date.parse(b.started_at) || i - j;
      return sort === "oldest" ? order : -order;
    });
}

/** Removing the last override must restore the saved representation (missing, null or empty). */
export function cleanSetup(next: ProjectManifest["analog_setup"], saved: ProjectManifest["analog_setup"]) {
  if (!next || next.analyses?.length || saved?.analyses?.length) return next;
  const { analyses, ...other } = next;
  const normalized = { ...other, analyses: saved?.analyses };
  return signature(normalized) === signature(saved ?? {}) ? saved : normalized;
}
