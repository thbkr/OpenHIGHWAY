import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { errorJob, eventJob, jobProgress, runResult } = await load("jobStatus.ts");
const { projectReferences, remapProject } = await load("projectRefs.ts");
const { emptyHistory, record, restore, step, undoKey } = await load("undoStack.ts");
const { mergeSources } = await load("rtlTools.ts");
const { isProjectFile, saveDestination, suggestedSavePath } = await load("projectFile.ts");
const { ConnectionError, HttpTransport, saveFailure } = await load("transport/client.ts");
const { windowTitle } = await load("windows.ts");

const project = {
  id: "chip", backend_id: "orfs", top_module: "chip", config: {}, macros: [],
  source_files: ["rtl/chip.v", "rtl/alu.v"], sim_files: ["sim/tb.v"],
};
const run = (digital, extra = {}) => ({
  run_id: "r1", project_id: "chip", backend_id: "orfs", succeeded: true, metrics: { digital, extra, analog_corners: [] }, ...extra,
});

test("the footer names every active background job and skips finished ones", () => {
  const job = { completed: false, cancelled: false };
  const points = ["completed", "failed", "running", "pending"].map(status => ({ status }));
  assert.deepEqual(jobProgress({
    sweeps: [{ ...job, points }, { ...job, completed: true, points }],
    regressions: [{ ...job, completed_tests: 2, total_tests: 5 }],
    mcRuns: [{ ...job, completed_trials: 40, total_trials: 100 }, { ...job, cancelled: true, completed_trials: 1, total_trials: 2 }],
    tunes: [{ ...job, completed_trials: 2, max_trials: 10, trials: [] }],
  }), ["Sweeping · 2 / 4", "Regression · 2 / 5", "Monte Carlo · 40 / 100", "Auto-Tuning · Trial 3 / 10"]);
  assert.deepEqual(jobProgress({ sweeps: [], regressions: [], mcRuns: [], tunes: [] }), []);
});

test("a finished run reports failure, cancellation, timing violation or success", () => {
  assert.deepEqual(runResult({ ...run(), succeeded: false }), { level: "error", text: "Run failed" });
  assert.deepEqual(runResult({ ...run(), succeeded: false }, true), { level: "cancelled", text: "Run cancelled" });
  assert.deepEqual(runResult(run({ wns_ns: -0.1234 })),
    { level: "warning", text: "Flow finished · Timing violation (WNS -0.123 ns)" });
  assert.equal(runResult(run({ wns_ns: 0 })).level, "success");
  assert.equal(runResult(run({ wns_ns: null })).text, "Flow finished");
  const pvt = failed_corners => ({ ...run(), backend_id: "spice",
    metrics: { analog_corners: [], extra: { corner_summary: { failed_corners } } } });
  assert.equal(runResult(pvt(["ss_125c"])).text, "PVT run finished · 1 failing corner");
  assert.equal(runResult(pvt([])).text, "PVT run finished");
  assert.equal(windowTitle("Chip", true, undefined, "Run failed"), "Run failed · Chip* — OpenHIGHWAY");
  assert.equal(windowTitle("Chip", false, "layout", "Run failed"), windowTitle("Chip", false, "layout"));
});

test("errors and records identify the job they belong to", () => {
  assert.equal(errorJob("sweep 'sweep-7' failed: no such file"), "sweep-7");
  assert.equal(errorJob("Failed to save Monte Carlo analysis 'mc-1'"), "mc-1");
  assert.equal(errorJob("Cannot open the project"), undefined);
  assert.deepEqual(eventJob({ event: "auto_tune_updated", run: { tune_id: "t1", project_id: "other" } }), { job: "t1", project: "other" });
  assert.equal(eventJob({ event: "log_batch", lines: [] }), undefined);
});

test("a rename follows every project reference and a deletion removes it", () => {
  const macro = { name: "sram", lef_path: "macros/sram.lef", gds_path: "macros/sram.gds", lib_path: "macros/sram.lib" };
  const chip = { ...project, macros: [macro],
    config: { custom_sdc_file: "constraints/chip.sdc", extra: { files: ["rtl/alu.v", "keep.v"] }, corner: "rtl" },
    sim_profiles: [{ name: "smoke", testbench_file: "sim/tb.v", extra_sources: ["rtl/alu.v"] }] };
  assert.deepEqual(projectReferences(chip, "rtl/alu.v").map(r => r.label),
    ["Design source", "Simulation profile", "Flow Config extra"]);
  assert.deepEqual(projectReferences(chip, "macros").map(r => r.path), [macro.lef_path, macro.gds_path, macro.lib_path]);
  assert.deepEqual(projectReferences(chip, "rtl/al"), []);

  const moved = remapProject(chip, "rtl", "src/rtl");
  assert.deepEqual(moved.source_files, ["src/rtl/chip.v", "src/rtl/alu.v"]);
  assert.deepEqual(moved.config, { ...chip.config, extra: { files: ["src/rtl/alu.v", "keep.v"] } });
  assert.deepEqual(moved.sim_profiles[0].extra_sources, ["src/rtl/alu.v"]);
  assert.equal(remapProject(chip, "docs/readme.md", "docs/a.md"), chip);

  const deleted = remapProject(chip, "constraints/chip.sdc");
  assert.equal("custom_sdc_file" in deleted.config, false);
  assert.deepEqual(remapProject(chip, "sim/tb.v").sim_profiles, []);
  // A macro cannot exist without its LEF and GDS, so only the optional Liberty goes.
  assert.deepEqual(remapProject(chip, "macros").macros, [{ ...macro, lib_path: null }]);
  assert.deepEqual(chip.source_files, ["rtl/chip.v", "rtl/alu.v"]);
});

test("undo and redo walk the history and never revert unrelated project settings", () => {
  let history = record(record(emptyHistory, "a"), "b");
  let now = step(history, "c", false);
  assert.deepEqual([now.value, now.history], ["b", { past: ["a"], future: ["c"] }]);
  assert.equal(step(now.history, now.value, true).value, "c");
  assert.deepEqual(record(now.history, "b").future, []);
  assert.equal(step(emptyHistory, "a", false), undefined);
  for (let i = 0; i < 150; i++) history = record(history, i);
  assert.equal(history.past.length, 100);

  const edited = { ...project, source_files: ["new.v"], config: { die_area: "0 0 9 9", clock_port: "clk" }, macros: [{ name: "x" }] };
  const back = restore(edited, { macros: [], floorplan: undefined, bounds: {} });
  assert.deepEqual([back.macros, back.source_files, back.config], [[], ["new.v"], { clock_port: "clk" }]);

  const key = (key, more = {}) => undoKey({ key, ctrlKey: true, metaKey: false, shiftKey: false, altKey: false, ...more });
  assert.deepEqual([key("z"), key("Z", { shiftKey: true }), key("y"), key("z", { ctrlKey: false }), key("z", { altKey: true })],
    ["undo", "redo", "redo", undefined, undefined]);
});

test("imported sources are appended once and the configured top module stays", () => {
  const report = { suggested_top_module: "other", suggested_clock_port: "clk_i" };
  const merged = mergeSources(project, ["./rtl/alu.v", "rtl/new.v", "rtl/new.v"], ["sim/tb.v", "sim/tb2.v"], report);
  assert.deepEqual(merged.project.source_files, ["rtl/chip.v", "rtl/alu.v", "rtl/new.v"]);
  assert.deepEqual(merged.project.sim_files, ["sim/tb.v", "sim/tb2.v"]);
  assert.deepEqual([merged.design, merged.simulation], [["rtl/new.v"], ["sim/tb2.v"]]);
  assert.equal(merged.project.top_module, "chip");
  assert.deepEqual(merged.project.config, {});
  const empty = mergeSources({ ...project, source_files: [], top_module: "" }, ["a.v"], [], report).project;
  assert.deepEqual([empty.top_module, empty.config.clock_port], ["other", "clk_i"]);
});

test("project destinations always end in .ohw", () => {
  assert.equal(isProjectFile("designs/chip.OHW"), true);
  assert.equal(isProjectFile("project.json"), false);
  assert.equal(suggestedSavePath("project.json"), "project.ohw");
  assert.equal(suggestedSavePath("chip.ohw"), "chip-copy.ohw");
  assert.equal(suggestedSavePath("", project), "chip.ohw");
  assert.equal(saveDestination(" designs/chip ", false), "designs/chip.ohw");
  assert.throws(() => saveDestination(" ", false), /file name/);
});

test("a dead server gives a friendly save error and real server errors stay as they are", async t => {
  const client = new HttpTransport("http://127.0.0.1");
  const answer = t.mock.method(globalThis, "fetch", async () => { throw new TypeError("Failed to fetch"); });
  await assert.rejects(client.writeWorkspaceFile("a.v", ""), ConnectionError);
  answer.mock.mockImplementation(async () => new Response("", { status: 502 }));
  await assert.rejects(client.writeWorkspaceFile("a.v", ""), ConnectionError);
  answer.mock.mockImplementation(async () => Response.json({ error: "disk full" }, { status: 500 }));
  await assert.rejects(client.writeWorkspaceFile("a.v", ""), /disk full/);
  assert.match(saveFailure(new ConnectionError()), /^Not saved\. The server is disconnected\. .*still open/);
  assert.match(saveFailure(new Error("disk full")), /disk full/);
});
