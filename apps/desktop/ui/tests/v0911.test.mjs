import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { liveLayoutFile } = await load("flowHistory.ts");
const { Audits } = await load("Audits.tsx");
const { normalizeFloorplan } = await load("floorplan.ts");
const { manifestEdited } = await load("projectFile.ts");
const { runInputs } = await load("runSnapshots.ts");

test("live layouts follow completed checkpoints without regressing newer metrics or historical snapshots", () => {
  const checkpoints = [
    { node_id: "floorplan", def_path: "2_floorplan.def" },
    { node_id: "place", def_path: "3_place.def" },
    { node_id: "finish", def_path: "6_final.def", gds_path: "6_final.gds" },
  ];
  const completed = ["floorplan", "place"];
  assert.equal(liveLayoutFile("", checkpoints), "");
  assert.equal(liveLayoutFile("", checkpoints, ["floorplan"]), "2_floorplan.def");
  assert.equal(liveLayoutFile("2_floorplan.def", checkpoints, completed), "3_place.def");
  assert.equal(liveLayoutFile("4_cts.def", checkpoints, completed), "4_cts.def");
  assert.equal(liveLayoutFile("6_final.def", checkpoints, [...completed, "finish"]), "6_final.gds");
  assert.equal(liveLayoutFile("snapshot.gds", checkpoints), "snapshot.gds");
});

test("missing sources mark an unsuccessful CDC audit incomplete unless an error explains the failure", () => {
  const render = (passed, severity, warnings = ["Child NOT IN THE SOURCES"]) => {
    const result = { passed, warnings, clocks: [], resets: [], matrix: [], violations: severity ? [{ severity }] : [] };
    return renderToStaticMarkup(createElement(Audits, { audits: { cdc: { result }, sdc: {} } }));
  };
  assert.match(render(false), /digital-badge amber">Incomplete/);
  assert.match(render(false, "warning"), /digital-badge amber">Incomplete/);
  assert.match(render(false, "error"), /digital-badge red">Fail/);
  assert.match(render(false, "warning", ["other warning"]), /digital-badge red">Fail/);
  assert.match(render(true), /digital-badge green">Pass/);
});

test("disabling an empty ring restores saved inputs without discarding pads or bounds", () => {
  const empty = { macro_placements: [], io_pin_groups: [] };
  const ring = { enabled: false, pads: [], die_width_um: 100, die_height_um: 100, pad_ring_margin_um: 10 };
  for (const floorplan of [null, { ...empty, die_area_um: [0, 0, 100, 100] }]) {
    const project = { floorplan, config: {} };
    const reverted = { ...project, floorplan: { ...empty, ...floorplan, padring: ring } };
    assert.equal(manifestEdited(project, reverted), false);
    assert.deepEqual(runInputs(project), runInputs(reverted));
    assert.deepEqual(normalizeFloorplan(reverted.floorplan), floorplan);
  }
  for (const padring of [{ ...ring, enabled: true }, { ...ring, pads: [{ instance_name: "u_pad" }] }])
    assert.deepEqual(normalizeFloorplan({ ...empty, padring }).padring, padring);
});
