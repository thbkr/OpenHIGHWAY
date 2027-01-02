import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { shortcut, guardWebView } = await load("desktopInput.ts");
const { initialAxis } = await load("Sweep.tsx");
const { sweepObjectives, defaultAxes, frontier } = await load("pareto.ts");
const { cornerColor, cornerArtifacts } = await load("overlayModel.ts");
const { newFileError, isTestbench } = await load("newFile.ts");
const { overallYield, trialNotes } = await load("MonteCarlo.tsx");
const { groupWarnings, isRoutine } = await load("logWarnings.ts");
const { liveRuntime } = await load("flowHistory.ts");
const { flowArtifacts } = await load("flowArtifacts.ts");

test("macOS menus and tooltips use Command and Shift glyphs", () => {
  for (const os of ["MacIntel", "Mozilla/5.0 (Macintosh; Intel Mac OS X)"]) {
    assert.equal(shortcut("S", false, os), "⌘S");
    assert.equal(shortcut("S", true, os), "⌘⇧S");
    assert.equal(shortcut("Z", false, os), "⌘Z");
  }
  for (const os of ["Linux x86_64", "Win32"]) {
    assert.equal(shortcut("S", false, os), "Ctrl+S");
    assert.equal(shortcut("S", true, os), "Ctrl+Shift+S");
    assert.equal(shortcut("Z", false, os), "Ctrl+Z");
  }
});

test("WebView blocks reload and downloads without swallowing application shortcuts", () => {
  function blocked(key, flags = {}) {
    let prevented = false;
    guardWebView({ key, ...flags, preventDefault() { prevented = true; } });
    return prevented;
  }
  assert.ok(blocked("F5"));
  assert.ok(blocked("r", { metaKey: true }));
  assert.ok(blocked("R", { ctrlKey: true, shiftKey: true }));
  assert.ok(blocked("Process", { ctrlKey: true, code: "KeyJ" }));
  assert.ok(!blocked("r", { code: "KeyR" }));
  assert.ok(!blocked("s", { ctrlKey: true }));
  assert.ok(!blocked("j"));
});

test("analog supply follows the configured VDD, then the PDK, within field limits", () => {
  const field = { key: "vdd_v", default_value: 1.8, field_type: { type: "float", min: .5, max: 5, step: .1 } };
  for (const mock of [true, false]) {
    for (const [pdk, center] of [["sky130A", 1.8], ["gf180mcuD", 3.3], ["ihp-sg13g2", 1.2]]) {
      const values = initialAxis(field, {}, mock, pdk).split(",").map(Number);
      assert.equal(values[2], center);
      assert.ok(values[0] < center && values.at(-1) > center);
      assert.equal(initialAxis(field, { vdd_v: 2 }, mock, pdk), "1.8, 1.9, 2, 2.1, 2.2");
    }
  }
  assert.equal(initialAxis(field, { vdd_v: 5 }, false), "4.5, 4.75, 5");
});

test("custom measurements supply real table values and Pareto axes for non-opamp designs", () => {
  const point = (index, ...values) => ({ index, status: "succeeded",
    metrics: { analog_corners: values.map(custom_specs => ({ custom_specs, passed: true })) } });
  const points = [point(0, { tphl: 4, tplh: 5 }, { tphl: 6 }), point(1, { tphl: 3, tplh: 4 })];
  const axes = sweepObjectives(points);
  const pair = defaultAxes(points, axes).map(i => axes[i]);
  assert.deepEqual(pair.map(o => o.label), ["tphl", "tplh"]);
  assert.equal(pair[0].value(points[0].metrics), 6);
  assert.deepEqual([...frontier(points, pair)], [1]);
  const later = sweepObjectives([...points, point(2, { dropout_mv: 0, vout: 1.1 })]);
  assert.ok(later.some(o => o.label === "dropout_mv"));
  assert.ok(later.some(o => o.label === "vout"));
});

test("corner colors survive changed analysis and discovery order", () => {
  const corners = ["tt", "ss", "ff", "sf", "fs", "tt_25c"];
  const colors = new Map(corners.map(name => [name, cornerColor(name)]));
  assert.equal(new Set(colors.values()).size, corners.length);
  for (const mode of ["dc", "ac", "noise", "tran"]) {
    for (const { label } of cornerArtifacts(corners.reverse().map(name => ({ path: "sim_" + name + "/" + mode + ".raw" }))))
      assert.equal(cornerColor(label), colors.get(label));
  }
});

test("new source paths reject spaces, special characters and traversal", () => {
  for (const path of [" bad.v", "a b.sv", "a.v ", "a[0].v", "a&b.v", "a$.v", "../a.v", "rtl/"])
    assert.ok(newFileError(path), path);
  assert.equal(newFileError("rtl/alpha-2_0.sv"), "");
});

test("file name rules ignore existing parent folder names on both platforms", () => {
  for (const dir of ["My Designs/회로 [1]/rtl/", "My Designs\\회로\\rtl\\"]) {
    assert.equal(newFileError(dir + "core.sv"), "");
    assert.ok(newFileError(dir + "bad name.sv"));
    assert.ok(newFileError(dir + "bad#.sv"));
    assert.ok(newFileError(dir));
  }
});

test("testbenches and simulation directories default to exclusion from design sources", () => {
  for (const path of ["tb_fifo.sv", "RTL/FIFO_TB.v", "top/sim/stim.v", "SIM\\lib.sv", "a_tb.test.v"])
    assert.ok(isTestbench(path));
  for (const path of ["core.sv", "simulation/core.v", "rtl/lib_tbcell.v"]) assert.ok(!isTestbench(path));
});

test("yield distinguishes pre-run, cancelled, partial and no-spec runs", () => {
  const run = { cancelled: false, completed_trials: 0, total_trials: 4, stats: [] };
  assert.equal(overallYield(run, true).value, "Pending");
  assert.equal(overallYield(run, false).value, "N/A (No specs)");
  assert.deepEqual(overallYield({ ...run, cancelled: true }, true), { value: "Cancelled", partial: false });
  assert.deepEqual(overallYield({ ...run, cancelled: true, completed_trials: 2, stats: [{ limit_min: 0 }],
    overall_yield_pct: 50 }, true), { value: "50.0%", partial: true });
});

test("a completed run with no trials failed to start unless cancelled", () => {
  const run = { completed: true, cancelled: false, completed_trials: 0, total_trials: 3, stats: [] };
  for (const specs of [true, false])
    assert.deepEqual(overallYield(run, specs), { value: "Failed to start", partial: false });
  assert.deepEqual(overallYield({ ...run, cancelled: true }, true), { value: "Cancelled", partial: false });
});

test("the executor's trial error replaces all derived notes", () => {
  const error = "dropout_mv: not measured; dc_gain_db: 52.5 < 55";
  const trial = { succeeded: true, passed: false, error, measurements: { dc_gain_db: 52.5 },
    failed_specs: ["dc_gain_db"], unmeasured_specs: ["dropout_mv"] };
  assert.deepEqual(trialNotes(trial, [{ name: "dc_gain_db", limit_min: 55 }],
    "Specifications that no trial measured: dropout_mv."), [error]);
});

test("trial detail retains backend notes and explains missing or out-of-range values", () => {
  const trial = { succeeded: true, passed: false, failed_specs: ["gain too low"], unmeasured_specs: ["delay"],
    measurements: { gain: 8 } };
  assert.deepEqual(trialNotes(trial, [{ name: "delay", limit_max: 1 }, { name: "gain", limit_min: 10 }]),
    ["gain too low", "Unmeasured: delay", "gain: 8 < 10"]);
  assert.deepEqual(trialNotes({ succeeded: false }, [], "Specifications that no trial measured: tphl, tplh. Other notes."),
    ["Unmeasured: tphl", "Unmeasured: tplh"]);
});

test("runtime counts overlapping corners once and retains time before the first node", () => {
  const at = ms => new Date(ms).toISOString();
  const nodes = [{ started_at: at(2000), finished_at: at(5000) }, { started_at: at(3000) }];
  assert.equal(liveRuntime(nodes, 6000, at(1000)), 5000);
  assert.equal(liveRuntime(nodes, 6000, at(4500)), 4000);
  assert.equal(liveRuntime([], 6000, at(1000)), 5000);
  assert.equal(liveRuntime([], 6000), 0);
});

test("routine PDK warnings preserve project macro exceptions", () => {
  for (const text of [
    "[WARNING ODB-0001] Cell pad references unknown site IO.",
    "DEF units does not match reader DBU",
    "No mapping for purpose drawing",
  ]) assert.ok(isRoutine(text, []), text);
  assert.ok(!isRoutine("Macro sram_1kb references unknown site IO.", ["sram_1kb"]));
  assert.ok(!isRoutine("Lint warnings found in top.v", []));
  assert.ok(!isRoutine("12 Lint warnings found. Check module top", []));
  assert.ok(!isRoutine("Warning: undriven signal count", []));
});

test("lint totals are routine only when all Verilator messages belong to PDK cells", () => {
  const total = n => ({ severity: "warning", text: `[16:50:43] WARNING  ${n} Lint warnings found.    checker.py:122` });
  const detail = file => ({ severity: "info", text: `  %Warning-TIMESCALEMOD: ${file}:3:8: Timescale missing` });
  const cells = Array.from({ length: 313 }, () => detail("run/tmp/0ab38f8d401648898261a8b5beb37252.bb.v"));
  assert.equal(groupWarnings([total(313), ...cells], []).ignorable, 1);
  assert.equal(groupWarnings([detail("pdk/libs.ref/cell.v"), total(1)], []).ignorable, 1);
  const mixed = groupWarnings([total(315), ...cells, detail("rtl/a.v"), detail("rtl/b.v")], []);
  assert.equal(mixed.toReview, 1);
  assert.equal(mixed.review[0].text, "2 lint warnings found, without the 313 about cells of the PDK");
  for (const details of [[], cells.slice(0, 200), [...cells, detail("rtl/a.v")]]) {
    const result = groupWarnings([total(313), ...details], []);
    assert.equal(result.review[0].text, "313 Lint warnings found.");
  }
  for (const path of ["rtl/tmp/core.bb.v", "rtl/0ab38f8d401648898261a8b5beb37252.bb.v"])
    assert.equal(groupWarnings([total(1), detail(path)], []).toReview, 1);
});

test("artifacts combine unique reported files, checkpoints, snapshots and real output paths", () => {
  const entry = { relative_path: "work/place.def", kind: "def", size_bytes: 900 };
  const nodes = [{ id: "place", status: "succeeded", produced_artifacts: [entry], outputs: ["spice_raw", "work/place.log"] }];
  const plan = { artifacts: [entry, { kind: "report", relative_path: "report.rpt" }] };
  const cp = [{ node_id: "place", def_path: entry.relative_path, odb_path: "work/place.odb" }];
  const run = { layout_snapshot_path: "runs/a/final.gds", metrics: { extra: { outputs: ["sim/x.raw"] } } };
  assert.deepEqual(flowArtifacts(nodes, cp, plan, run).map(a => a.relative_path),
    ["work/place.def", "report.rpt", "work/place.log", "work/place.odb", "runs/a/final.gds", "sim/x.raw"]);
  assert.deepEqual(flowArtifacts(nodes, cp, plan, run, "other"), []);
});
