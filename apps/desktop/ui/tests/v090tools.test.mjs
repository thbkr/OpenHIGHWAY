import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient, HttpTransport } = await load("transport/client.ts");
const { MockTransport, projects: [project] } = await load("transport/mockClient.ts");
const { probeDevice, findVoltage, voltageId } = await load("schematicProbes.ts");
const { fileKey } = await load("workspaceChanges.ts");
const { staleResults } = await load("runSnapshots.ts");
const pdk = "sky130A";
const launches = [
  ["vs_code", "demo.sch", { line: 17 }, "code -g demo.sch:17"],
  ["magic", "layouts/opamp_missing_pin.mag", { pdk, cell_name: "amp" },
    "magic -rcfile $PDK_ROOT/sky130A/libs.tech/magic/sky130A.magicrc layouts/opamp_missing_pin.mag"],
  ["xschem", "demo.sch", { pdk }, "xschem --rcfile $PDK_ROOT/sky130A/libs.tech/xschem/xschemrc demo.sch"],
  ["k_layout", "layouts/opamp_top.gds", { pdk },
    "klayout -l $PDK_ROOT/sky130A/libs.tech/klayout/tech/sky130A.lyp layouts/opamp_top.gds"],
  ["vs_code", "demo.sch", undefined, "code demo.sch"],
];

test("native launches use snake case over HTTP and camel case over Tauri, including legacy requests", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (url, { method, body }) => {
    calls.push([url, method, JSON.parse(body)]);
    return Response.json({ launched: true, command: "tool" });
  });
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const http = new HttpTransport();
  for (const [viewer, artifactPath, options] of launches) {
    await http.openExternalViewer(viewer, artifactPath, options);
    await ipc.openExternalViewer(viewer, artifactPath, options);
    assert.deepEqual(calls.splice(0), [
      ["/api/viewer/open", "POST", { viewer, artifact_path: artifactPath, ...options }],
      ["open_external_viewer", { viewer, artifactPath, ...(options && {
        pdk: options.pdk, cellName: options.cell_name, line: options.line }) }],
    ]);
  }
});

test("mock status and commands cover native tools, line jumps and PDK setup", async () => {
  const client = new MockTransport();
  const statuses = await client.checkExternalViewers();
  for (const [viewer, path, options, command] of launches) {
    assert.ok(statuses.some(item => item.viewer === viewer && item.available && item.hint));
    assert.deepEqual(await client.openExternalViewer(viewer, path, options), { launched: true, command });
  }
  await assert.rejects(client.openExternalViewer("vs_code", "missing.v"));
});

test("workspace notifications match normalized paths and forced previews bypass the cache", async () => {
  const client = new MockTransport();
  assert.equal(fileKey(".\\src\\foo.sch"), "src/foo.sch");
  assert.notEqual(fileKey("rtl/a.v"), fileKey("sim/a.v"));
  const req = { project, schematic_path: "demo.sch" };
  await client.renderSchematicPreview(req);
  assert.ok((await client.renderSchematicPreview(req)).cache_hit);
  assert.equal((await client.renderSchematicPreview({ ...req, force_refresh: true })).cache_hit, false);
  assert.ok(staleResults({ run: "saved" }, { sources_fingerprint: "edited" }).run);
});

test("PDK probes match a complete subcircuit name inside an ngspice MOSFET instance", () => {
  const device = { instance: "m.xm1.msky130_fd_pr__nfet_01v8" };
  const other = { instance: "m.xm10.msky130_fd_pr__nfet_01v8" };
  assert.equal(probeDevice([other, device], { name: "M1", spice_name: "xm1" }), device);
});

test("PDK probes resolve a nested MOSFET only when the subcircuit is unique", () => {
  const target = { name: "M1", spice_name: "xm1" };
  const first = { instance: "m.x1.xm1.msky130_fd_pr__nfet_01v8" };
  const second = { instance: "m.x2.xm1.msky130_fd_pr__nfet_01v8" };
  assert.equal(probeDevice([first], target), first);
  assert.equal(probeDevice([first, second], target), undefined);
});

test("mock probe targets resolve SPICE bias and waveform voltage without guessing ambiguous instances", async () => {
  const client = new MockTransport();
  const { probes } = await client.renderSchematicPreview({ project, schematic_path: "demo.sch" });
  const { devices } = await client.getAnalogOpReport({ project_id: project.id });
  const device = probes.find(p => p.kind === "device");
  assert.equal(probeDevice(devices, device).gm_us, 360);
  const nested = [{ instance: "x1.m1" }, { instance: "x2.m1" }];
  assert.equal(probeDevice(nested, device), undefined);
  assert.equal(probeDevice(nested, { ...device, spice_name: "X2.M1" }), nested[1]);
  const net = probes.find(p => p.kind === "net");
  const files = await client.listWaveforms(project.id);
  const describe = path => client.describeWaveform(path);
  const match = await findVoltage(net.name.toUpperCase(), files, undefined, describe, () => false);
  assert.ok(match.id.endsWith(".v(out)"));
  assert.equal(voltageId(match.info, net.name), match.id);
  assert.equal(await findVoltage("absent", files, match.path, describe, () => false), undefined);
});
