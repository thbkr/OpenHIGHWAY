import type { ProjectManifest, RegressionRecord, RegressionTestItem, SimMode, TestbenchInfo } from "./contracts/protocol";
import { pathKey } from "./hdl";

export const modes = { rtl: "RTL", post_synth: "Post-Synth", post_pnr: "Post-PnR" };

export function regressionTests(project: ProjectManifest, benches: TestbenchInfo[], mode?: SimMode) {
  const tests = new Map<string, RegressionTestItem>();
  for (const { build_profile: _, ...profile } of project.sim_profiles ?? []) {
    tests.set(pathKey(profile.testbench_file), profile);
  }
  const detected = new Map(benches.map(tb => [pathKey(tb.path), tb]));
  for (const testbench_file of project.sim_files ?? []) {
    const key = pathKey(testbench_file);
    const tb = detected.get(key);
    if (!tb || tests.has(key)) continue;
    tests.set(key, { testbench_file, simulator: "auto", top_module: tb.top_module,
      extra_sources: tb.recommended_helpers, source_files_override: tb.recommended_sources.length ? tb.recommended_sources : undefined });
  }
  return [...tests.values()].map(t => mode ? { ...t, sim_mode: mode } : t);
}

// A late list or start response must not undo a streamed completion or a TB start.
export function mergeRegressions(previous: RegressionRecord[], incoming: RegressionRecord[]) {
  const runs = new Map(previous.map(run => [run.reg_id, run]));
  for (const run of incoming) {
    const old = runs.get(run.reg_id);
    if (old?.completed) continue;
    if (old && !run.completed && (run.completed_tests < old.completed_tests ||
      (run.completed_tests === old.completed_tests && running(run) < running(old)))) continue;
    runs.set(run.reg_id, run);
  }
  return [...runs.values()].sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at)).slice(0, 20);
}

function running(run: RegressionRecord) {
  return run.results.filter(test => test.status === "running").length;
}
