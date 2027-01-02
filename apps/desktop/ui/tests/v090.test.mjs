import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient, HttpTransport } = await load("transport/client.ts");
const { MockTransport, projects: [project, libre] } = await load("transport/mockClient.ts");
const { attachMacro } = await load("signoffModel.ts");
const { resumeStages } = await load("flowResume.ts");
const { checkpointsFor } = await load("flowHistory.ts");
const { panelDestination } = await load("windows.ts");
const { savedLec } = await load("savedLec.ts");

test("digital packaging, formal proof and resume use the locked HTTP and Tauri arguments", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, JSON.parse(body)]);
    return Response.json({ run_id: "new" });
  });
  const http = new HttpTransport();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const pack = { project, macro_name: "cpu", run_id: "old", output_dir: "ip", generate_liberty: false, include_blackbox_stub: true };
  const proof = { project, hierarchical_blackbox: false, use_svf_guidance: true };
  const resume = { from_node_id: "cts", eco_sdc_path: "new.sdc", eco_tcl: "repair_timing -hold" };
  await http.packageDigitalMacro(pack);
  await http.runFormalLec(proof);
  assert.equal(await http.runFlow(project, "route", resume), "new");
  await http.runFlow(project);
  await ipc.packageDigitalMacro(pack);
  await ipc.runFormalLec(proof);
  await ipc.runFlow(project, "route", resume);
  await ipc.runFlow(project, "synth");
  assert.deepEqual(calls, [
    ["POST", "/api/digital/package-macro", pack],
    ["POST", "/api/digital/lec", proof],
    ["POST", "/api/flow/run", { project, target_node_id: "route", ...resume }],
    ["POST", "/api/flow/run", { project }],
    ["package_digital_macro", { req: pack }],
    ["run_formal_lec", { req: proof }],
    ["run_flow", { project, targetNodeId: "route", fromNodeId: "cts", ecoSdcPath: "new.sdc", ecoTcl: resume.eco_tcl }],
    ["run_flow", { project, targetNodeId: "synth" }],
  ]);
});

test("mock package writes usable digital views and attaches its stub exactly once", async () => {
  const client = new MockTransport();
  const result = await client.packageDigitalMacro({ project, macro_name: "core" });
  const ref = result.macro_reference;
  assert.equal(ref.kind, "digital");
  assert.equal(ref.lef_path, "macros/core/core.lef");
  assert.deepEqual(result.lib_paths, [ref.lib_path]);
  const lef = await client.inspectMacroLef({ lef_path: ref.lef_path });
  assert.equal(lef.pins.length, result.pin_count);
  assert.deepEqual([lef.width_um, lef.height_um], [result.width_um, result.height_um]);
  assert.deepEqual([ref.power.vdd_pin, ref.power.gnd_pin], ["VPWR", "VGND"]);
  assert.match((await client.readWorkspaceFile(result.blackbox_verilog_path)).content, /blackbox.*module core/);
  const soc = attachMacro(project, result, true);
  assert.equal(soc.source_files.at(-1), result.blackbox_verilog_path);
  assert.throws(() => attachMacro(soc, result, true), /already/);
  const minimal = await client.packageDigitalMacro({ project, output_dir: "other", generate_liberty: false, include_blackbox_stub: false });
  assert.deepEqual(minimal.lib_paths, []);
  assert.equal(minimal.blackbox_verilog_path, "");
  assert.deepEqual(attachMacro(project, minimal, true).source_files, project.source_files);
  for (const suffix of [".lib", ".bb.v"])
    await assert.rejects(client.readWorkspaceFile("other/" + project.top_module + suffix));
  await client.cleanProjectWork(project.id);
  await assert.rejects(client.packageDigitalMacro({ project }), /GDSII/);
});

test("LEC defaults blackbox attached macros, persist guidance and honor explicit opt-outs", async () => {
  const client = new MockTransport();
  const soc = { ...project, macros: [{ name: "cpu" }, { name: "adc" }] };
  const proof = await client.runFormalLec({ project: soc });
  assert.deepEqual(proof.blackboxed_macros, ["cpu", "adc"]);
  assert.equal(proof.svf_guidance_used, true);
  assert.deepEqual(await savedLec(client, soc.id), proof);
  const flat = await client.runFormalLec({ project: soc, hierarchical_blackbox: false, use_svf_guidance: false });
  assert.deepEqual(flat.blackboxed_macros, []);
  assert.equal(flat.svf_guidance_used, false);
});

test("resume requires the immediate predecessor database for the active backend and PDK", async () => {
  const client = new MockTransport();
  const { nodes } = await client.planFlow(project);
  const files = checkpointsFor([
    { node_id: "synth", odb_path: "results/asap7/1_synth.odb" },
    { node_id: "floorplan", gds_path: "bad.gds" },
    { node_id: "place", def_path: "3_place.def" },
    { node_id: "cts", odb_path: "4_cts.odb" },
    { node_id: "route", def_path: " " },
  ], [], project, project);
  assert.deepEqual(resumeStages(nodes, files).filter(s => s.predecessor).map(s => s.from), ["cts", "route"]);
  const final = resumeStages((await client.planFlow(libre)).nodes, await client.listCheckpoints(libre.id)).at(-1);
  assert.deepEqual([final.from, final.node.id, final.predecessor.node_id], ["finish", "signoff", "route"]);
});

test("mock resume runs only the selected interval and rejects missing or reversed stages", async t => {
  globalThis.window = { setTimeout: fn => setTimeout(fn, 0), clearTimeout };
  t.after(() => { delete globalThis.window; });
  const client = new MockTransport();
  const resume = { from_node_id: "cts", eco_tcl: "repair_timing", eco_sdc_path: "updated.sdc" };
  await client.writeWorkspaceFile("updated.sdc", "# test constraints");
  await assert.rejects(client.runFlow(project, "place", resume), /Target/);
  const prior = (await client.listCheckpoints(project.id)).find(cp => cp.node_id === "place").odb_path;
  await client.writeWorkspaceFile(prior, "saved placement");
  const started = [], messages = [];
  const finished = new Promise(resolve => client.subscribeEvents(event => {
    if (event.event === "node_status_changed" && event.status === "running") started.push(event.node_id);
    if (event.event === "log_batch") messages.push(...event.lines.map(l => l.text));
    if (event.event === "run_finished") resolve(event.record);
  }));
  const run = await client.runFlow(project, "route", resume);
  assert.equal((await finished).run_id, run);
  assert.deepEqual(started, ["cts", "route"]);
  assert.equal((await client.readWorkspaceFile(prior)).content, "saved placement");
  assert.match(messages.join(" "), /updated.sdc.*ECO Tcl/);
  await client.cleanProjectWork(project.id);
  await assert.rejects(client.runFlow(project, undefined, resume), /checkpoint/);
});

test("OpenPanel resolves the seven wire IDs and preserves explicit field focus", () => {
  assert.deepEqual(panelDestination("analog_setup", "dc_source"), { tab: "Flow Config", focus: "dc_source" });
  assert.equal(panelDestination("analog_setup").focus, "analog_setup");
  assert.deepEqual(panelDestination("macro_packager"), { dialog: "macro_packager" });
  assert.deepEqual(panelDestination("cosim"), { tab: "Waveforms", cosim: true });
  assert.deepEqual(panelDestination("floorplan"), { tab: "Layout", floorplan: true });
  assert.equal(panelDestination("config").tab, "Flow Config");
  assert.equal(panelDestination("signoff").tab, "PPA & Timing");
  assert.equal(panelDestination("sources").tab, "Sources");
  assert.equal(panelDestination("unknown"), undefined);
});
