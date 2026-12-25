import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { runSelection, pathPdk, artifactTarget, checkpointsFor, hydrateStages } =
  await vite.ssrLoadModule("/src/flowHistory.ts");

const target = { backend_id: "orfs", pdk: "asap7" };
const other = { ...target, pdk: "nangate45" };
const first = { ...target, run_id: "r1", metrics: { extra: { layout_document: "archive/first.gds" } } };
const last = { ...target, run_id: "r2", metrics: { extra: {} } };
const foreign = { ...other, run_id: "r3", metrics: { extra: { layout_document: "latest.gds" } } };
const libre = { ...first, backend_id: "librelane", run_id: "r4", metrics: { extra: {} } };
const history = [first, last, foreign, libre];

test("the newest matching backend and PDK drive the default KPIs and navigator", () => {
  assert.deepEqual(runSelection(history, target), { latest: last, selected: last, navigatorRun: last });
  assert.equal(runSelection(history, target, "r1").navigatorRun, first);
  assert.equal(runSelection(history, target, "r4").selected, last);
  assert.equal(runSelection(history, target, undefined, true).selected, undefined);
});

test("historical review across PDKs leaves the active flow independent", () => {
  assert.deepEqual(runSelection(history, target, "r3"), { latest: last, selected: foreign, navigatorRun: last });
  const empty = runSelection([first], other);
  assert.deepEqual(empty, { latest: undefined, selected: undefined, navigatorRun: undefined });
  assert.deepEqual(runSelection([first], other, "r1"), { ...empty, selected: first });
});

test("ORFS paths identify the PDK on Windows and POSIX, including without run history", () => {
  const cp = { node_id: "finish", gds_path: "C:\\cache\\results\\asap7\\chip\\base\\6_final.gds" };
  const ng = { node_id: "place", odb_path: ".openhighway-work/chip/results/nangate45/chip/base/3_place.odb" };
  assert.equal(pathPdk(cp.gds_path), "asap7");
  assert.equal(pathPdk("reports/asap7/chip/base/timing.rpt"), "asap7");
  assert.equal(pathPdk("oldresults/asap7/final.def"), undefined);
  assert.deepEqual(checkpointsFor([cp, ng], [], other, target), [ng]);
  assert.deepEqual(checkpointsFor([cp, ng], history, target, other), [cp]);
  assert.deepEqual(checkpointsFor([cp], history, libre, target), []);
  const plan = [{ id: "finish", status: "pending" }];
  assert.equal(hydrateStages(plan, checkpointsFor([cp], history, other, target))[0].status, "pending");
});

test("legacy checkpoint ownership uses layout paths, run IDs and the opened target", () => {
  const cp = { def_path: "legacy/place.def" };
  assert.equal(artifactTarget(["archive\\first.gds"], history), first);
  assert.equal(artifactTarget(["cache/r2/place.odb"], history), last);
  assert.equal(artifactTarget(["runs/openhighway/final/gds/design.gds"], history), libre);
  assert.deepEqual(checkpointsFor([cp], history, target, target), []);
  assert.deepEqual(checkpointsFor([cp], [], target, target), [cp]);
  assert.deepEqual(checkpointsFor([cp], [], other, target), []);
});
