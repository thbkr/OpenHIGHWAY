import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { parseKeyValueMap } = await load("configMap.ts");
const { MockTransport, projects: [orfs, libre] } = await load("transport/mockClient.ts");
const { matchesPath, affectsWorkspaceTree, gone } = await load("workspaceChanges.ts");
const { HttpError } = await load("transport/client.ts");
const { runResume, ecoSummary } = await load("flowResume.ts");
const { simulate } = await load("transport/simulate.ts");

test("extra variables accept a JSON object or typed assignments without losing embedded equals signs", () => {
  assert.deepEqual(parseKeyValueMap(" \r\n"), { value: {} });
  const value = { MAX_ROUTING_LAYER: "met4", RUN: true, OFF: false, N: -0.025, LIST: [1, "two"],
    DATA: { path: "a=b" }, TEXT: "true", FLAG: "A=1 B=2", BIG: "1e400" };
  assert.deepEqual(parseKeyValueMap(JSON.stringify(value, null, 2)), { value });
  assert.deepEqual(parseKeyValueMap([
    "  # Routing", "", "export MAX_ROUTING_LAYER = met4 ", "RUN=true", "OFF = false", "N=-2.5e-2",
    'LIST = [1, "two"]', 'DATA={"path":"a=b"}', 'TEXT = "true"', "FLAG = A=1 B=2", "BIG=1e400",
  ].join("\r\n")), { value });
  assert.deepEqual(parseKeyValueMap("__proto__ = safe").value, JSON.parse('{"__proto__":"safe"}'));
});

test("invalid entries fail the entire map and identify the offending line", () => {
  for (const text of ["{oops}", "[]", "null", "false", "42", '"a=b"'])
    assert.ok(parseKeyValueMap(text).error, text);
  for (const line of ["BAD", "BAD-NAME=x", "1X=5", "KEY = ", "X=[", 'X="oops', "X={bad}"]) {
    const result = parseKeyValueMap("OK=1\n# comment\n" + line);
    assert.match(result.error, /Line 3:/);
    assert.equal(result.value, undefined);
  }
});

test("macro mode and extra variables are visible by default on both digital backends", async () => {
  const client = new MockTransport();
  for (const [id, extra] of [["orfs", "extra_mk_vars"], ["librelane", "extra_json"]]) {
    const fields = (await client.getConfigSchema(id)).sections.flatMap(s => s.fields).filter(f => !f.advanced);
    const macro = fields.find(f => f.key === "build_as_macro");
    assert.equal(macro.label, "Build as Hard Macro");
    assert.equal(macro.field_type.type, "boolean");
    assert.equal(macro.default_value, false);
    assert.equal(fields.find(f => f.key === extra).field_type.type, "key_value_map");
  }
});

test("mock macro previews reserve the top layer and respect routing and PDN overrides", async () => {
  const client = new MockTransport();
  const preview = async (project, pdk, config) =>
    (await client.previewConfig({ ...project, pdk, config: { build_as_macro: true, ...config } })).files;
  for (const [pdk, layer] of Object.entries({ sky130hd: "met4", gf180: "Metal4", "ihp-sg13g2": "TopMetal1",
    nangate45: "metal6", asap7: "M5" })) {
    const files = await preview(orfs, pdk);
    assert.ok(files["config.mk"].includes("export MAX_ROUTING_LAYER = " + layer));
    assert.match(files["config.mk"], /export PDN_TCL = pdn_macro_block.tcl/);
    assert.ok(files["pdn_macro_block.tcl"]);
  }
  const custom = await preview(orfs, "sky130hd", { extra_mk_vars: { MAX_ROUTING_LAYER: "met3", PDN_TCL: "custom.tcl" } });
  assert.doesNotMatch(custom["config.mk"], /met4|pdn_macro_block/);
  assert.match(custom["config.mk"], /MAX_ROUTING_LAYER = met3/);
  const settings = async config => JSON.parse((await preview(libre, "gf180mcuD", config))["config.json"]);
  const defaults = await settings();
  assert.equal(defaults.PDN_MULTILAYER, false);
  assert.equal(defaults.RT_MAX_LAYER, "Metal4");
  assert.equal(defaults.build_as_macro, undefined);
  assert.equal((await settings({ RT_MAX_LAYER: "Metal3" })).RT_MAX_LAYER, "Metal3");
  assert.equal((await settings({ extra_json: { RT_MAX_LAYER: "Metal2" } })).RT_MAX_LAYER, "Metal2");
});

test("project events match absolute and relative paths on segment boundaries", () => {
  const paths = new Set(["designs/core.ohw"]);
  for (const path of ["./designs/core.ohw", "/lab/designs/core.ohw", "C:\\lab\\designs\\core.ohw"])
    assert.ok(matchesPath(paths, path));
  for (const path of ["", "core.ohw", "other/designs/core.ohw", "/lab/mydesigns/core.ohw"])
    assert.equal(matchesPath(paths, path), false);
  assert.ok(matchesPath(new Set(["/lab/designs/core.ohw"]), "designs/core.ohw"));
  assert.ok(gone(new HttpError(404, "missing")));
  assert.ok(gone(new Error("No such file or directory")));
  assert.equal(gone(new HttpError(500, "not found")), false);
});

test("workspace tree refresh skips batches containing only generated output", () => {
  const paths = new Set([".openhighway-work", "./.openhighway-work/out.def", ".openhighway-work\\run.log"]);
  assert.equal(affectsWorkspaceTree(paths), false);
  paths.add("sources");
  assert.ok(affectsWorkspaceTree(paths));
  assert.ok(affectsWorkspaceTree(new Set([".openhighway-work-backup/top.v"])));
});

test("cancelled mock ECO keeps the full resume payload but comparison summaries stay short", t => {
  const resume = { from_node_id: "route", eco_tcl: "repair_timing -hold\n" + "report_checks\n".repeat(25),
    eco_sdc_path: "constraints/new.sdc" };
  const events = [];
  globalThis.window = { setTimeout, clearTimeout };
  t.after(() => { delete globalThis.window; });
  simulate(orfs, { nodes: [{ id: "route", depends_on: [] }] }, undefined, e => events.push(e), "route", resume).cancel();
  const run = events.at(-1).record;
  assert.equal(run.succeeded, false);
  assert.match(run.label, /\(ECO from route\)/);
  assert.deepEqual(runResume(run), resume);
  const summary = ecoSummary(runResume(run));
  assert.match(summary, /new.sdc.*repair_timing -hold report_checks/);
  assert.ok(summary.length <= 80 && summary.endsWith("…"));
  assert.equal(ecoSummary({ from_node_id: "route" }), "");
  assert.equal(ecoSummary({ eco_sdc_path: "new.sdc" }), "new.sdc");
  assert.equal(runResume(), undefined);
  assert.equal(runResume({ metrics: { extra: { flow_resume: { eco_tcl: 7 } } } }), undefined);
});
