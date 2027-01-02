import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient, HttpTransport, ConnectionError, HttpError } = await load("transport/client.ts");
const { MockTransport, projects: [project] } = await load("transport/mockClient.ts");
const { powerInputs, powerRows } = await load("powerModel.ts");
const { staleProof } = await load("runSnapshots.ts");
const { isExtraVariable, parseKeyValueMap } = await load("configMap.ts");
const { brokenProjectFile } = await load("workspaceChanges.ts");

test("dynamic power uses the locked routes, arguments, null restore and bodyless cancellation", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json(null);
  });
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const http = new HttpTransport(), ipc = await createClient();
  const req = { project, activity_path: "sim/top.vcd", run_dynamic_ir_drop: true };
  assert.equal(await http.getDynamicPower("a/b"), null);
  await http.runDynamicPower(req);
  await http.cancelDynamicPower();
  await ipc.getDynamicPower("a/b");
  await ipc.runDynamicPower(req);
  await ipc.cancelDynamicPower();
  assert.deepEqual(calls, [
    ["GET", "/api/digital/dynamic-power/a%2Fb", undefined],
    ["POST", "/api/digital/dynamic-power", req],
    ["POST", "/api/digital/dynamic-power/cancel", undefined],
    ["get_dynamic_power", { project_id: "a/b" }],
    ["run_dynamic_power", { req }],
    ["cancel_dynamic_power", {}],
  ]);
});

test("activity input is workspace relative with optional window, scope and PDNSim supply", () => {
  assert.deepEqual(powerInputs(" ./sim\\top.SAIF ", " tb/top ", "0", "2.5", true, " VCC "),
    { activity_path: "sim/top.SAIF", format: "saif", scope: "tb/top", time_window_ns: [0, 2.5],
      run_dynamic_ir_drop: true, supply_net: "VCC" });
  assert.deepEqual(powerInputs("a.vcd", "", "", "", false, "stale"),
    { activity_path: "a.vcd", format: "vcd", run_dynamic_ir_drop: false });
  for (const file of ["/tmp/a.vcd", "../a.saif", "a.fst", ""])
    assert.throws(() => powerInputs(file, "", "", "", false, ""));
  for (const [a, b] of [["", "2"], ["0", ""], ["-1", "2"], ["2", "2"], ["4", "1"], ["x", "3"]])
    assert.throws(() => powerInputs("x.vcd", "", a, b, false, ""), /both times/);
});

test("power comparison distinguishes zero from missing measurements and avoids invalid deltas", () => {
  const dynamic = { internal_mw: 2, switching_mw: 0, leakage_mw: 1, total_mw: 3 };
  const baseline = { internal_mw: 1, switching_mw: 3, leakage_mw: 0, total_mw: 4 };
  assert.deepEqual(powerRows(dynamic, baseline).map(row => row[3]), ["+100.0%", "-100.0%", null, "-25.0%"]);
  assert.ok(powerRows(dynamic, null).every(row => row[3] === null));
});

test("mock power persists the report and layout grid, and cancellation preserves the previous result", async () => {
  const client = new MockTransport();
  const req = { project, activity_path: "wave.vcd", time_window_ns: [0, 15], run_dynamic_ir_drop: true };
  assert.equal(await client.getDynamicPower(project.id), null);
  const result = await client.runDynamicPower(req);
  assert.equal(result.heatmap.kind, "dynamic_ir_drop");
  assert.equal(result.sources_fingerprint, (await client.fingerprintProject({ project })).dynamic_power_fingerprint);
  assert.match((await client.readWorkspaceFile(result.report_path)).content, /Dynamic power/);
  assert.deepEqual((await client.getLayoutOverlays(project.id)).heatmaps.find(m => m.kind === "dynamic_ir_drop"), result.heatmap);
  const pending = client.runDynamicPower({ ...req, run_dynamic_ir_drop: false });
  assert.deepEqual(await client.cancelDynamicPower(), { cancelled: true });
  await assert.rejects(pending, /cancelled/);
  assert.deepEqual(await client.getDynamicPower(project.id), result);
  assert.equal(await client.getDynamicPower("other"), null);
});

test("OASIS is available to layout, floorplan, macro and physical pickers with optional hierarchy", async () => {
  const { layoutMetadata, viewerLayout } = await load("layoutFormats.ts");
  const { layoutSources } = await load("floorplan.ts");
  const { fileSlots } = await load("filePick.ts");
  for (const ext of ["oas", "oasis"]) {
    for (const key of ["layout", "gds", "physical"]) assert.ok(fileSlots[key].extensions.includes(ext));
    const file = "6_final." + ext.toUpperCase();
    assert.ok(viewerLayout.test(file));
    assert.deepEqual(layoutSources(["top." + ext], [file, "lib.gds", "a.txt"]), ["top." + ext, file]);
  }
  assert.equal(layoutMetadata({ format: "oasis", cell_count: 42, instance_count: 12840 }), "OASIS · 42 cells · 12,840 insts");
  assert.equal(layoutMetadata({ cell_count: 1, instance_count: 0 }), "1 cell · 0 insts");
  assert.equal(layoutMetadata({}), "");
});

test("#148 a proof tracks only its target stage, including after a target netlist edit", async () => {
  const client = new MockTransport();
  const first = await client.fingerprintProject({ project });
  const proof = { target_stage: "post_synth", sources_fingerprint: first.lec_post_synth_fingerprint };
  assert.equal(staleProof(proof, first), false);
  assert.equal(staleProof(proof, { sources_fingerprint: "other" }), false);
  assert.equal(staleProof({ target_stage: "post_synth" }, first), true);
  await client.writeWorkspaceFile(".openhighway-work/" + project.id + "/6_final.v", "// ECO");
  const after = await client.fingerprintProject({ project });
  assert.equal(staleProof(proof, after), false);
  assert.equal(staleProof({ target_stage: "post_pnr", sources_fingerprint: first.lec_post_pnr_fingerprint }, after), true);
  await client.writeWorkspaceFile(project.source_files[0], "// RTL changed");
  assert.equal(staleProof(proof, await client.fingerprintProject({ project })), true);
});

test("#150 both backends track invalid extra variables until corrected or cleared", () => {
  for (const key of ["extra_mk_vars", "extra_json"]) assert.ok(isExtraVariable(key));
  assert.equal(isExtraVariable("other"), false);
  assert.match(parseKeyValueMap("A =").error, /missing value/);
  assert.match(parseKeyValueMap('{"X":').error, /Invalid JSON/);
  assert.deepEqual(parseKeyValueMap(""), { value: {} });
});

test("#151 broken project reads distinguish invalid content from deletion and offline errors", () => {
  for (const error of [new HttpError(400, "invalid file"), new SyntaxError("truncated"), "expected value at line 1 column 1"])
    assert.ok(brokenProjectFile(error));
  for (const error of [new HttpError(404, "JSON not found"), new ConnectionError(), "no such file", "permission denied"])
    assert.equal(brokenProjectFile(error), false);
});
