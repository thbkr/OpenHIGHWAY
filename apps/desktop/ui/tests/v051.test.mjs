import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { MockTransport, projects: [, digital, project] } = await load("transport/mockClient.ts");
const { attachMacro, compareCorners, cornerDelta, extraSettings, pinDifferences } = await load("signoffModel.ts");
const { bodeDefault } = await load("overlayModel.ts");
const layout_path = "layouts/opamp_top.gds";
const req = { project, layout_path };

test("signoff HTTP bodies and Tauri envelopes use the exact physical commands, including snake-case cancellation", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json({});
  });
  const http = await createClient();
  assert.equal(http.mode, "http");
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  for (const [name, path, command, cancel] of [
    ["runAnalogVerify", "verify", "run_analog_verify"],
    ["cancelAnalogVerify", "verify/cancel", "cancel_analog_verify", true],
    ["extractAnalogPex", "pex", "extract_analog_pex"],
    ["cancelAnalogPex", "pex/cancel", "cancel_analog_pex", true],
    ["packageAnalogMacro", "package-macro", "package_analog_macro"],
  ]) {
    const arg = cancel ? project.id : req, body = cancel ? { project_id: project.id } : req;
    await http[name](arg);
    assert.deepEqual(calls.pop(), ["POST", "/api/analog/" + path, body]);
    await tauri[name](arg);
    assert.deepEqual(calls.pop(), [command, cancel ? body : { req }]);
  }
});

test("verify and PEX share a project lock, emit distinct logs and can both be cancelled", async () => {
  const client = new MockTransport(), logs = [];
  const stop = client.subscribeEvents(e => { if (e.event === "log_batch") logs.push(e); });
  for (const [kind, start, cancel] of [
    ["verify", "runAnalogVerify", "cancelAnalogVerify"], ["pex", "extractAnalogPex", "cancelAnalogPex"],
  ]) {
    const pending = client[start](req);
    await assert.rejects(client[kind === "verify" ? "extractAnalogPex" : "runAnalogVerify"](req), /already running/);
    assert.equal((await client[cancel]("unrelated")).cancelled, false);
    assert.equal((await client[cancel](project.id)).cancelled, true);
    await assert.rejects(pending, /Cancelled/);
    assert.equal(logs.at(-1).run_id, "analog-" + kind + "-" + project.id);
    assert.equal(logs.at(-1).lines[0].node_id, "analog_" + kind);
    assert.equal((await client[cancel](project.id)).cancelled, false);
  }
  stop();
});

test("verify reports persist rule counts and LVS mismatches and unsupported PDKs are explicit", async () => {
  const client = new MockTransport();
  const bad = await client.runAnalogVerify({ project, layout_path: "layouts/opamp_missing_pin.mag" });
  assert.equal(bad.passed, false);
  assert.equal(bad.drc.rules.reduce((n, r) => n + r.count, 0), bad.drc.violation_count);
  assert.match((await client.readWorkspaceFile(bad.drc.report_path)).content, /Metal1 spacing/);
  assert.match((await client.readWorkspaceFile(bad.lvs.report_path)).content, /INN/);
  assert.equal((await client.runAnalogVerify({ ...req, project: { ...project, pdk: "virtual" } })).supported, false);
  await assert.rejects(client.runAnalogVerify({ ...req, run_drc: false, run_lvs: false }), /DRC or LVS/);
});

test("PEX thresholds, post-layout preview and simulation view survive .ohw save and reopen", async () => {
  const client = new MockTransport();
  const result = await client.extractAnalogPex({ ...req, mode: "rc", cthresh_ff: .2, rthresh_ohm: 20 });
  assert.equal(result.port_order_matched, true);
  const { pex_netlist_path, mode: pex_mode } = result;
  const text = (await client.readWorkspaceFile(pex_netlist_path)).content;
  assert.equal(text.match(/^R/gm).length, result.parasitic_resistors);
  assert.equal(text.match(/^C/gm).length, result.parasitic_caps);
  const analog_setup = { layout_path, sim_view: "post_layout_pex", pex_mode, pex_netlist_path };
  await client.saveProject("signoff.ohw", { ...project, analog_setup });
  const saved = (await client.openProject("signoff.ohw")).project;
  assert.deepEqual(saved.analog_setup, analog_setup);
  assert.ok((await client.previewConfig(saved)).files["tb_top.spice"].includes(pex_netlist_path));
  assert.deepEqual(pinDifferences({ schematic_ports: ["a", "b", "c"], extracted_ports: ["C", "A", "d"] }),
    { missing: ["b"], extra: ["d"] });
  await assert.rejects(client.extractAnalogPex({ ...req, cthresh_ff: -1 }), /Thresholds/);
});

test("delta comparison pairs legacy runs by corner, respects strict loss thresholds and handles absent or zero baselines", async () => {
  const runs = await new MockTransport().listRuns(project.id);
  const { pre, post, rows } = compareCorners(runs);
  assert.equal(rows.length, 3);
  assert.ok(rows.some(r => r.values.some(v => v.degraded)));
  const legacy = { ...pre, metrics: { ...pre.metrics, extra: {}, analog_corners: pre.metrics.analog_corners.toReversed() } };
  assert.deepEqual(compareCorners([post, legacy]).rows, rows.toReversed());
  assert.equal(compareCorners([post, { ...legacy, pdk: "different" }]), undefined);
  const before = { phase_margin_deg: 65, ugbw_hz: 100, power_mw: 0 };
  const values = cornerDelta(before, { phase_margin_deg: 60, ugbw_hz: 90, power_mw: 1 });
  assert.deepEqual(values.map(v => v.delta), [null, -10, -5, null, null, null]);
  assert.ok(values.every(v => !v.degraded));
  assert.equal(cornerDelta(before, { phase_margin_deg: 59, ugbw_hz: 89 }).filter(v => v.degraded).length, 2);
});

test("macro packaging creates four artifacts, honors pin overrides and attaches the reference and optional stub once", async () => {
  const client = new MockTransport();
  const result = await client.packageAnalogMacro({ ...req, macro_name: "amp", leakage_power_mw: .34,
    pins: [{ name: "OUT", role: "digital_out", capacitance_pf: .23 }] });
  assert.equal(result.macro_reference.power.vdd_pin, "VDD");
  for (const [key, pattern] of [["lef_path", /OBS/], ["gds_path", /GDS/], ["lib_path", /capacitance : 0.23/],
    ["blackbox_verilog_path", /output OUT/]]) {
    assert.match(result[key], /^macros\/amp\/amp\./);
    assert.match((await client.readWorkspaceFile(result[key])).content, pattern);
  }
  assert.equal(attachMacro(project, result, true).source_files, project.source_files);
  const attached = attachMacro({ ...digital, domain: "mixed_signal" }, result, true);
  assert.equal(attached.source_files.at(-1), result.blackbox_verilog_path);
  assert.deepEqual(attached.macros, [result.macro_reference]);
  assert.throws(() => attachMacro(attached, result, true), /already/);
});

test("LibreLane streamout quick-fix preserves existing JSON settings and clears the warning", async () => {
  const client = new MockTransport();
  const macros = [(await client.packageAnalogMacro(req)).macro_reference];
  const issue = async project => (await client.preflightProject({ project })).issues.find(i => i.code === "librelane_macro_streamout_tool");
  for (const pdk of ["sky130A", "gf180mcuD"]) {
    const design = { ...digital, macros, pdk, config: { extra_json: { KEEP: 42 } } };
    const action = (await issue(design)).quick_fix.action;
    assert.equal(action.kind, "set_config");
    assert.equal(action.key, "extra_json");
    const extra_json = extraSettings(action.value);
    assert.deepEqual(extra_json, { KEEP: 42, PRIMARY_GDSII_STREAMOUT_TOOL: "klayout" });
    assert.equal(await issue({ ...design, config: { extra_json } }), undefined);
    assert.equal(await issue({ ...design, macros: [] }), undefined);
  }
});

test("Bode signal prefers the AC output, then config, then a voltage that is named like an output", () => {
  const ids = ["ac1.db(v(in))", "ac1.db(v(out))", "ac1.db(v(Sense))"];
  const design = { ...project, config: { output_node: "V(OUT)" } };
  assert.equal(bodeDefault(design, ids), ids[1]);
  assert.equal(bodeDefault({ ...design, analog_setup: { analyses: [{ kind: "ac", output_node: "sense" }] } }, ids), ids[2]);
  assert.equal(bodeDefault(project, ids), ids[1]);
});
