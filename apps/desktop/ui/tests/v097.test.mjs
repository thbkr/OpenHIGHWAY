import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { guardClose, leaveWarning } = await load("windowSafety.ts");
const { cursorValue } = await load("overlayModel.ts");
const { overlay } = await load("transport/mockWaveforms.ts");
const { overallYield, varianceWarning } = await load("MonteCarlo.tsx");
const { numberError } = await load("configMap.ts");
const { applyBounds, configValue, projectBounds, updateConfig } = await load("floorplan.ts");
const { sweepsUtilization } = await load("Sweep.tsx");
const { staleAudit } = await load("runSnapshots.ts");
const { circuitMismatch } = await load("schematicProbes.ts");
const { addToDesign } = await load("newFile.ts");
const { regressionTests } = await load("regressionModel.ts");
const { pickFiles, fileSlots } = await load("filePick.ts");
const { copyName } = await load("projectFile.ts");

test("quit and close share one decision and cancellation never exits", async t => {
  let quit, close, answer, prompts = 0, stopped = 0, dirty = true;
  const calls = [];
  globalThis.window = { confirm: message => {
    assert.match(message, /unsaved project changes/);
    prompts++;
    return new Promise(resolve => { answer = resolve; });
  } };
  t.after(() => { delete globalThis.window; });
  const app = {
    invoke: async (...args) => calls.push(args),
    async listen(name, handler) {
      assert.equal(name, "openhighway://quit-requested");
      quit = handler;
      return () => stopped++;
    },
  };
  const stop = guardClose({
    async onCloseRequested(handler) { close = handler; return () => stopped++; },
    destroy: assert.fail,
  }, action => leaveWarning(action, dirty, false, []), assert.fail, app);
  const pending = quit();
  await quit();
  let prevented = false;
  await close({ preventDefault() { prevented = true; } });
  assert.ok(prevented);
  assert.equal(prompts, 1);
  answer(false);
  await pending;
  assert.deepEqual(calls, []);
  const accepted = quit();
  answer(true);
  await accepted;
  dirty = false;
  await quit();
  stop();
  await quit();
  assert.equal(stopped, 2);
  assert.deepEqual(calls, [["confirm_app_quit"], ["confirm_app_quit"]]);
});

test("exit cancels work while switching projects leaves it running", () => {
  for (const action of ["Close OpenHIGHWAY", "Quit OpenHIGHWAY"]) {
    const message = leaveWarning(action, false, true, ["Flow", "LEC"]);
    assert.match(message, /will cancel running jobs: Flow, LEC/);
    assert.doesNotMatch(message, /stop monitoring/);
  }
  assert.match(leaveWarning("Switch projects", false, false, ["Flow"]), /stop monitoring/);
});

test("overlay uses exact A/B values including null outside the viewport and interpolates older buckets", () => {
  const buckets = [{ x: 0, first: 0, last: 8 }, { x: 2, first: 8, last: 14 }];
  const trace = { buckets, cursor_values: [0, null] };
  assert.equal(cursorValue(trace, 1, [2, 4], 0), "0");
  assert.equal(cursorValue(trace, 3, [0, 4], 1), "—");
  assert.equal(cursorValue({ buckets }, .5, [0, 4]), "2");
  assert.equal(cursorValue({ buckets }, 3, [0, 4]), "11");
  assert.equal(cursorValue({ buckets }, 4, [0, 4]), "14");
  assert.equal(cursorValue({ buckets: [{ x: 0, first: 1, last: 1 }, { x: 2, first: 5, last: 5 }] }, 1, [0, 2]), "3");
  assert.equal(cursorValue({ buckets: [] }, 1, [0, 4]), "—");
});

test("log overlay takes Hz and keeps exact values when zoom and bucket count change", () => {
  const sources = [{ path: "sim_tt/ac.raw", label: "tt", signal_id: "ac1.db(v(out))" }];
  const cursor_x = [710.25, 41000, 0, ...Array(16).fill(17)];
  const query = (max_buckets, x_range) => overlay({ sources, max_buckets, cursor_x, x_range }).traces[0].cursor_values;
  const values = query(64);
  assert.equal(values.length, 16);
  assert.ok(Number.isFinite(values[0]) && values[0] !== values[1]);
  assert.equal(values[2], null);
  assert.deepEqual(query(700, [40000, 42000]), values);
});

test("zero simulated trials show the root cause while true spec failures have a yield", () => {
  const error = "could not find a valid modelname";
  const run = { completed_trials: 2, total_trials: 2, overall_yield_pct: 0, stats: [],
    trials: [{ succeeded: false, error }, { succeeded: false }] };
  assert.match(overallYield(run, true).value, /Failed to run \(0\/2 simulated\)/);
  assert.equal(varianceWarning(run), error);
  assert.match(varianceWarning({ ...run, warning: "model binning" }), /model binning.*valid modelname/);
  run.trials[0] = { succeeded: true, passed: false };
  assert.equal(overallYield(run, true).value, "0.0%");
});

test("every outstanding numeric draft blocks a run until corrected", () => {
  const drafts = { density: { label: "Placement Density", text: "1.5" }, count: { label: "Count", text: "" } };
  assert.match(numberError(drafts), /Placement Density, Count/);
  delete drafts.density;
  assert.match(numberError(drafts), /Count/);
  assert.equal(numberError({}), "");
});

test("both bounds editors unset inherited overrides and keep macro placements", () => {
  for (const [backend_id, die, core, util] of [["orfs", "die_area", "core_area", "core_utilization"],
    ["librelane", "DIE_AREA", "CORE_AREA", "FP_CORE_UTIL"]]) {
    const floorplan = { macro_placements: [{ instance_name: "ram" }], io_pin_groups: [] };
    const p = applyBounds({ backend_id, floorplan, config: { [util]: 45 } }, [0, 0, 50, 50], [5, 5, 45, 45]);
    assert.ok(projectBounds(p).die && sweepsUtilization([{ key: util }]));
    assert.ok(!sweepsUtilization([{ key: "clock_period_ns" }]));
    const blank = { ...p, config: { ...p.config, [die]: "" } };
    assert.ok(!projectBounds(updateConfig(blank, blank.config, blank, die)).die);
    const coreOnly = updateConfig(p, { ...p.config, [core]: "" });
    assert.ok(configValue(coreOnly, die));
    assert.ok(!configValue(coreOnly, core));
    for (const next of [applyBounds(p), updateConfig(p, { ...p.config, [die]: "" })]) {
      assert.deepEqual(next.config, { [util]: 45 });
      assert.deepEqual(projectBounds(next), { die: undefined, core: undefined });
      assert.equal(next.floorplan.macro_placements, floorplan.macro_placements);
    }
  }
});

test("CDC and SDC staleness requires two comparable digital fingerprints", () => {
  const current = { sources_fingerprint: "now" };
  assert.ok(staleAudit({ sources_fingerprint: "previous" }, current));
  assert.ok(!staleAudit(current, current));
  assert.ok(!staleAudit({}, current));
  assert.ok(!staleAudit(current));
});

test("OP probes reject an unrelated M1 but allow linked netlists and legacy reports", () => {
  const op = { source_path: "sim/other.spice", top_cell: "other", devices: [{ instance: "M1" }] };
  assert.match(circuitMismatch(op, "amp.sch"), /other.spice.*has not been simulated/);
  assert.ok(!circuitMismatch(op, "circuits/other.sch"));
  assert.ok(!circuitMismatch({ ...op, top_cell: "AMP" }, "amp.sch"));
  assert.ok(!circuitMismatch({ source_path: "src\\amp.sch" }, "src/amp.sch"));
  assert.ok(!circuitMismatch({}, "amp.sch"));
});

test("SPICE benches are design inputs and digital benches remain separate", () => {
  for (const ext of ["sp", "spice", "cir", "sch"]) assert.ok(addToDesign("sim/tb_bias." + ext, true));
  for (const path of ["tb_core.v", "CORE_TB.sv", "sim/helper.v"]) assert.ok(!addToDesign(path, false));
  assert.ok(addToDesign("counter.sv", false));
});

test("a selected regression mode overrides saved modes without changing profiles", () => {
  const project = { sim_profiles: [{ testbench_file: "a.v", sim_mode: "post_pnr", simulator: "auto" }] };
  assert.equal(regressionTests(project, [], "rtl")[0].sim_mode, "rtl");
  assert.equal(project.sim_profiles[0].sim_mode, "post_pnr");
  assert.equal(copyName("design/next.ohw", "chip"), "next");
  assert.equal(copyName("rev2\\chip.ohw", "chip"), "chip (rev2)");
});

test("a conflicting macro view is imported under a new path so undo retains the old bytes", async () => {
  const requests = [];
  const client = {
    pickImportPaths: async () => ["/external/ram.lib"],
    listWorkspaceTree: async () => [],
    importFilesToWorkspace: async req => {
      requests.push(req);
      return req.target_dir === "macros" ? { imported_paths: [], skipped: ["ram.lib already exists with other content"] } :
        { imported_paths: [req.target_dir + "/ram.lib"], skipped: [] };
    },
  };
  const { paths, skipped } = await pickFiles(client, { ...fileSlots.lib, versionOnConflict: true });
  assert.equal(requests.length, 2);
  assert.deepEqual(skipped, []);
  assert.match(paths[0], /^macros\/views-[\w-]+\/ram\.lib$/);
});
