import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { matchesSavedLvs, LvsPanel } = await load("Verification.tsx");
const { runInputs, staleAudit } = await load("runSnapshots.ts");
const { normalizeConfig, manifestEdited } = await load("projectFile.ts");
const { applyBounds, snapshotSettings } = await load("floorplan.ts");
const { runResult } = await load("jobStatus.ts");
const { checkpointsFor } = await load("flowHistory.ts");
const { Summary } = await load("Dashboard.tsx");
const { AutoTune } = await load("AutoTune.tsx");
const project = { backend_id: "orfs", pdk: "sky130hd", config: {} };
const empty = { macro_placements: [], io_pin_groups: [] };

test("saved LVS requires its run ID or legacy evidence, including zero errors", () => {
  const latest = lvs_errors => ({ run_id: "new", metrics: { digital: { lvs_errors } } });
  assert.equal(matchesSavedLvs({ run_id: "new" }, latest(null)), true);
  assert.equal(matchesSavedLvs({ run_id: "old" }, latest(0)), false);
  assert.equal(matchesSavedLvs({}, undefined), false);
  assert.equal(matchesSavedLvs({}, { metrics: {} }), false);
  for (const errors of [undefined, null, 0, 3])
    assert.equal(matchesSavedLvs({ run_id: null }, latest(errors)), errors != null);
  const result = { supported: true, passed: true, mismatches: [], sources_fingerprint: "abc" };
  const render = now => renderToStaticMarkup(createElement(LvsPanel, {
    lvs: { result, notice: {} }, outdated: staleAudit(result, { sources_fingerprint: now }),
  }));
  assert.match(render("def"), /Outdated/);
  assert.doesNotMatch(render("abc"), /Outdated/);
});

test("a saved LVS report can precede history and stops matching when the run changes", () => {
  const saved = { run_id: "delayed" };
  const legacy = {};
  const run = { run_id: "delayed", metrics: { digital: { lvs_errors: 0 } } };
  const newer = { run_id: "newer", metrics: { digital: {} } };
  for (const report of [saved, legacy]) {
    assert.equal(matchesSavedLvs(report, undefined), false);
    assert.equal(matchesSavedLvs(report, run), true);
    assert.equal(matchesSavedLvs(report, newer), false);
  }
});

test("Auto-Tune suggests Environment Doctor only for an infrastructure-only failure", () => {
  const render = (trials, overrides = {}) => renderToStaticMarkup(createElement(AutoTune, {
    project, fields: [], tunes: [{ ...project, tune_id: "test", objective: "min_area", started_at: "2026-01-01",
      completed: true, completed_trials: trials.length, max_trials: 2, trials, ...overrides }],
  }));
  const failure = (index, error) => ({ index, overrides: {}, status: "failed", error });
  const runtime = failure(1, "synthesis: runtime execution error: Docker stopped\nCommand: colima start");
  const io = failure(2, "Details\nIO error: permission denied");
  const html = render([runtime, io]);
  assert.match(html, /Trials could not run because the execution environment failed/);
  assert.match(html, /check Environment Doctor before retrying/);
  assert.doesNotMatch(html, /relax the constraints/);
  for (const trials of [[], [runtime, failure(2, "timing violation")], [runtime, failure(2, null)],
    [runtime, { ...io, status: "succeeded", error: null }]]) {
    assert.match(render(trials), /relax the constraints/);
    assert.doesNotMatch(render(trials), /check Environment Doctor/);
  }
  assert.doesNotMatch(render([runtime], { cancelled: true }), /check Environment Doctor|relax the constraints/);
});

test("reverted defaults leave live config identical to the saved representation", () => {
  const config = { period: 10, enabled: false, files: [], vars: {}, port: "clk", custom: 0 };
  const fields = Object.entries(config).slice(0, -1).map(([key, value]) => ({
    key, field_type: { type: ({ files: "file_list", vars: "key_value_map" })[key] ?? typeof value },
    default_value: typeof value === "object" ? undefined : value,
  }));
  for (const backend_id of ["orfs", "librelane", "spice"]) {
    const schema = { backend_id, sections: [{ fields }] };
    const saved = { ...project, backend_id, config: { port: "clk", custom: 0 } };
    const next = normalizeConfig(saved, { ...saved, config }, schema);
    assert.deepEqual(next, saved);
    assert.equal(manifestEdited(saved, next, schema), false);
    assert.equal(normalizeConfig(saved, { ...saved, config: { period: 2 } }, schema).config.period, 2);
    assert.equal(config.period, 10);
  }
});

test("Clear bounds and a recorded Auto snapshot remove only empty floorplans", () => {
  const die = [0, 0, 100, 100];
  const placed = applyBounds(project, die);
  const cleared = applyBounds(placed);
  assert.equal(cleared.floorplan, null);
  assert.equal(manifestEdited(project, cleared), false);
  assert.deepEqual(runInputs(project), runInputs(cleared));
  assert.equal(snapshotSettings(placed, {}).floorplan, undefined);
  for (const plan of [{}, empty, { ...empty, die_area_um: null, snap_grid_um: null, padring: null }]) {
    const auto = snapshotSettings(placed, {}, plan);
    assert.equal(auto.floorplan, null);
    assert.ok(auto.restored.includes("Floorplan"));
    assert.equal(manifestEdited(project, { ...project, floorplan: plan }), false);
  }
  for (const fields of [{ snap_grid_um: 1 }, { padring: { enabled: false, pads: [{ instance_name: "pad0" }] } },
    { macro_placements: [{ instance_name: "u0" }] }, { io_pin_groups: [{ edge: "north" }] }]) {
    const floorplan = { ...empty, ...fields };
    const restored = snapshotSettings(placed, {}, floorplan);
    assert.deepEqual(restored.floorplan, floorplan);
    assert.notEqual(restored.floorplan, floorplan);
    assert.deepEqual(applyBounds({ ...placed, floorplan: { ...floorplan, die_area_um: die } }).floorplan,
      { ...floorplan, die_area_um: undefined, core_area_um: undefined });
  }
});

test("ORFS limit violations support both aliases without double counting", () => {
  for (const limit_violations of [{ max_slew_violations: 5, max_cap_violations: 2 },
    { max_transition_violations: 5, max_capacitance_violations: 2 }]) {
    const metrics = { extra: { limit_violations, signoff: { max_slew_violations: 2 } } };
    const status = runResult({ ...project, succeeded: true, metrics });
    assert.equal(status.level, "warning");
    assert.match(status.text, /5 Slew violations.*2 Capacitance violations/);
  }
});

test("completed stages can own unscoped files on an unsaved PDK without adopting foreign artifacts", () => {
  const old = { ...project, run_id: "old", metrics: { extra: {} } };
  const target = { ...project, pdk: "asap7" };
  const current = { node_id: "place", def_path: "3_place.def", odb_path: "3_place.odb" };
  const files = [current, { node_id: "route", def_path: "5_route.def" },
    { node_id: "place", def_path: "results/sky130hd/3_place.def" },
    { node_id: "place", def_path: "archive/old/3_place.def" }];
  assert.deepEqual(checkpointsFor(files, [old], target, old), []);
  assert.deepEqual(checkpointsFor(files, [old], target, old, ["place"]), [current]);
  assert.deepEqual(checkpointsFor([current], [], target, old, ["place"]), [current]);
});

test("only live LibreLane shows typical stage labels on setup, frequency and power", () => {
  const labels = (backend, live) => renderToStaticMarkup(createElement(Summary,
    { backend, live, data: { wns_ns: 1, fmax_mhz: 90, total_power_mw: 1 } })).match(/Current stage \(typical\)/g) ?? [];
  assert.equal(labels("librelane", true).length, 3);
  assert.equal(labels("librelane", false).length, 0);
  assert.equal(labels("orfs", true).length, 0);
});
