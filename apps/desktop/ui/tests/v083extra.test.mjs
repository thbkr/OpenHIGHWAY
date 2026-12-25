import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { constant, hierarchy, initialSignals } = await load("waveformModel.ts");
const { trialNumber } = await load("autoTuneModel.ts");
const { savedLec } = await load("savedLec.ts");
const { powerBasis } = await load("Dashboard.tsx");

test("Co-Sim digital and dig_ buses remain available when parameters are hidden", () => {
  const bus = { name: "data", id: "bus", kind: "other", domain: "digital", scope: "cosim", bit_width: 8 };
  const legacy = { ...bus, id: "legacy", domain: "analog", name: "DiG_code" };
  const param = { ...bus, id: "param", domain: "analog", name: "WIDTH" };
  assert.deepEqual([bus, legacy, param].map(constant), [false, false, true]);
  assert.deepEqual(hierarchy([bus, param, legacy], true).scopes.get("cosim").signals, [bus, legacy]);
  assert.deepEqual(initialSignals([bus, param, legacy], "cosim").ids, ["bus", "legacy"]);
});

test("Auto-Tune reports the active one-based trial and bounds the next trial between events", () => {
  const run = { completed_trials: 2, max_trials: 8, trials: [] };
  assert.equal(trialNumber(run), 3);
  assert.equal(trialNumber({ ...run, completed_trials: 8 }), 8);
  assert.equal(trialNumber({ ...run, trials: [{ status: "running", index: 4 }] }), 4);
});

test("power identifies a unique STA corner and does not guess between ties", () => {
  const tt = { corner_name: "nom_tt_025C", total_power_mw: 12.8 };
  const ss = { corner_name: "min_ss", total_power_mw: 11.2 };
  assert.match(powerBasis("librelane", [ss, tt], 12.80000001), /nom_tt_025C/);
  assert.doesNotMatch(powerBasis("librelane", [tt, { ...ss, total_power_mw: 12.8 }], 12.8), /nom_tt|min_ss/);
  assert.match(powerBasis("orfs"), /stage/i);
});

test("saved proofs prefer post-PnR, tolerate missing or invalid files and validate the stage", async () => {
  const paths = [];
  const result = { passed: true, engine: "eqy", target_stage: "post_pnr", netlist_path: "chip.v",
    checked_points: 12, unproven_points: 0, duration_ms: 125, detail: "All equivalent" };
  const synth = { ...result, target_stage: "post_synth" };
  const read = (pnr, fallback) => savedLec({ async readWorkspaceFile(path) {
    paths.push(path);
    const content = path.endsWith("post_pnr.json") ? pnr : fallback;
    if (!content) throw new Error("HTTP 404");
    return { content };
  } }, "chip");
  assert.deepEqual(await read(JSON.stringify({ result })), result);
  assert.deepEqual(paths, [".openhighway-work/chip/lec/lec_post_pnr.json"]);
  assert.deepEqual(await read(null, JSON.stringify(synth)), synth);
  assert.equal(paths.at(-1), ".openhighway-work/chip/lec/lec_post_synth.json");
  assert.deepEqual(await read("{bad", JSON.stringify({ result: synth })), synth);
  assert.equal(await read(JSON.stringify(synth), JSON.stringify(result)), undefined);
  assert.equal(await read(JSON.stringify({ ...result, mismatches: [{}] })), undefined);
  assert.equal(await read(), undefined);
});
