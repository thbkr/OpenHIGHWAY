import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { MockTransport, projects: [digital, , analog] } = await load("transport/mockClient.ts");
const { HttpTransport, createClient } = await load("transport/client.ts");
const { snapshotSettings, undoPlan } = await load("floorplan.ts");
const { beforeEdit, restore } = await load("undoStack.ts");
const { attachMacro, removeMacro } = await load("signoffModel.ts");
const { staleAudit, stalePex } = await load("runSnapshots.ts");
const { monteCarloInputs } = await load("MonteCarlo.tsx");
const { runResult } = await load("jobStatus.ts");
const { manifestEdited } = await load("projectFile.ts");
const { blockHiddenHistory } = await load("desktopInput.ts");
const { Summary } = await load("Dashboard.tsx");

test("Restore Settings handles a full plan, explicit null and a legacy run, with one-step Undo", () => {
  const before = { macro_placements: [], io_pin_groups: [], snap_grid_um: 1 };
  const project = { ...digital, floorplan: before };
  const plan = { die_area_um: [0, 0, 300, 300], core_area_um: [10, 10, 290, 290], snap_grid_um: 2,
    macro_placements: [{ macro_name: "ram", instance_name: "u_ram", x_um: 40, y_um: 20,
      orientation: "N", halo_um: [1, 2, 3, 4] }], io_pin_groups: [{ edge: "west", patterns: ["a*"] }] };
  for (const floorplan_snapshot of [plan, null]) {
    const config_snapshot = { clock_period_ns: 3 };
    const next = snapshotSettings(project, config_snapshot, floorplan_snapshot);
    assert.deepEqual(next.restored, ["Flow Config", "PDK", "Floorplan"]);
    assert.deepEqual(next.config, config_snapshot);
    assert.deepEqual(next.floorplan, floorplan_snapshot);
    assert.deepEqual(undoPlan({ ...project, ...next }, { before, after: next.floorplan }), before);
  }
  const legacy = snapshotSettings(project, { clock_period_ns: 2 });
  assert.equal(legacy.floorplan, undefined);
  assert.deepEqual(legacy.restored, ["Flow Config", "PDK"]);
});

test("CDC, SDC, LVS and PEX hydration uses the locked nullable HTTP and IPC contracts", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json(null);
  });
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => {
    calls.push([cmd, args]);
    return null;
  } } };
  t.after(() => { delete globalThis.window; });
  const http = new HttpTransport(), ipc = await createClient();
  const req = { project: digital };
  for (const [name, route, command, post] of [
    ["getCdcAudit", "rtl/cdc-audit/latest", "get_cdc_audit", true],
    ["getSdcAudit", "digital/sdc-audit/latest", "get_sdc_audit", true],
    ["getPostLvs", "signoff/lvs/a%2Fb", "get_post_lvs", false],
    ["getAnalogPex", "analog/pex/a%2Fb", "get_analog_pex", false],
  ]) {
    const arg = post ? req : "a/b";
    assert.equal(await http[name](arg), null);
    assert.equal(await ipc[name](arg), null);
    assert.deepEqual(calls.splice(0), [[post ? "POST" : "GET", "/api/" + route, post ? req : undefined],
      [command, post ? { req } : { projectId: arg }]]);
  }
});

test("saved audits refresh on floorplan and hold edits, then distinguish SDC from RTL changes", async () => {
  const client = new MockTransport();
  const project = { ...digital, config: { custom_sdc_file: "timing.sdc" } };
  await client.writeWorkspaceFile("timing.sdc", "# initial");
  assert.equal(await client.getCdcAudit({ project }), null);
  assert.equal(await client.getSdcAudit({ project }), null);
  await client.runCdcAudit({ project });
  await client.runSdcAudit({ project });
  const changed = { project: { ...project, config: { ...project.config, hold_margin: 0.5 },
    floorplan: { die_area_um: [0, 0, 200, 200] } } };
  const check = async (cdc, sdc) => {
    const now = await client.fingerprintProject(changed);
    const crossings = await client.getCdcAudit(changed), constraints = await client.getSdcAudit(changed);
    assert.ok(crossings && constraints);
    assert.equal(staleAudit(crossings, now), cdc);
    assert.equal(staleAudit(constraints, now), sdc);
  };
  await check(false, false);
  await client.writeWorkspaceFile("timing.sdc", "# revised");
  await check(false, true);
  await client.writeWorkspaceFile(project.source_files[0], "// revised");
  await check(true, true);
  await client.cleanProjectWork(project.id);
  assert.equal(await client.getCdcAudit(changed), null);
  assert.equal(await client.getSdcAudit(changed), null);
});

test("mock LVS and PEX survive reopen and disappear on Clean Build, PEX follows analog inputs", async () => {
  const client = new MockTransport();
  const project = { ...digital, pdk: "sky130hd" };
  const layout_path = "layouts/opamp_top.gds";
  assert.equal(await client.getPostLvs(project.id), null);
  assert.equal(await client.getAnalogPex(analog.id), null);
  const [lvs, pex] = await Promise.all([client.runPostLvs({ project }), client.extractAnalogPex({ project: analog, layout_path })]);
  assert.equal(lvs.run_id, (await client.listRuns(project.id)).at(-1).run_id);
  assert.equal(lvs.sources_fingerprint, (await client.fingerprintProject({ project })).sources_fingerprint);
  assert.deepEqual(await client.getPostLvs(project.id), lvs);
  assert.deepEqual(await client.getAnalogPex(analog.id), pex);
  const now = await client.fingerprintProject({ project: analog });
  assert.ok(pex.sources_fingerprint);
  assert.equal(stalePex(pex, now), false);
  assert.equal(stalePex(pex, { ...now, analog_verify_fingerprint: "new" }), true);
  assert.equal(stalePex(pex, { sources_fingerprint: "new" }), true);
  assert.equal(stalePex({}, now), false);
  await client.cleanProjectWork(analog.id);
  await client.cleanProjectWork(project.id);
  assert.equal(await client.getAnalogPex(analog.id), null);
  assert.equal(await client.getPostLvs(project.id), null);
});

test("Monte Carlo remount restores every draft field only for its project", () => {
  const config = { trials: 12, max_parallel: 4, seed: 0, corner: "ss", mode: "both" };
  const draft = { projectId: analog.id, config };
  assert.deepEqual(monteCarloInputs({ ...analog }, ["tt", "ss"], draft), config);
  assert.equal(monteCarloInputs({ ...analog, id: "other" }, ["tt"], draft).trials, 30);
});

test("macro removal drops just the attached blackbox and Undo restores it", () => {
  const project = { ...digital, floorplan: null, source_files: ["host.v", "other/ram.bb.v"] };
  const macro_reference = { name: "ram", lef_path: "ip/ram.lef", gds_path: "ip/ram.gds" };
  const attached = attachMacro(project, { macro_reference, blackbox_verilog_path: "ip/ram.bb.v" }, true);
  const removed = removeMacro(attached, macro_reference);
  assert.deepEqual(removed, project);
  assert.deepEqual(restore(removed, beforeEdit(attached, removed)), attached);
  const ordered = { ...attached, source_files: [...attached.source_files, "last.v"] };
  const next = removeMacro(ordered, macro_reference);
  assert.deepEqual(restore(next, beforeEdit(ordered, next)), ordered);
});

test("a clean setup cannot mask hold, slew, capacitance, DRC or antenna violations", () => {
  const run = (digital, extra = {}) => runResult({ backend_id: "orfs", succeeded: true, metrics: { digital, extra } });
  const warning = run({ wns_ns: 0.1, drc_violations: 3, antenna_violations: 1 },
    { whs_ns: -29.5, signoff: { max_slew_violations: 4, max_cap_violations: 2 } });
  assert.equal(warning.level, "warning");
  for (const text of ["Hold violation (WHS -29.5 ns)", "4 Slew", "2 Capacitance", "3 DRC", "1 Antenna"])
    assert.ok(warning.text.includes(text), warning.text);
  assert.match(run({ drc_violations: 3 }, { clock_warning: true }).text, /Clock missing.*3 DRC/);
  assert.equal(run({ hold_wns_ns: -0.1 }).level, "warning");
  assert.equal(run({ hold_wns_ns: 0, drc_violations: 0 }).level, "success");
});

test("native history events cannot undo or redo in a hidden ancestor", t => {
  globalThis.HTMLElement = class {};
  globalThis.getComputedStyle = element => element;
  t.after(() => { delete globalThis.HTMLElement; delete globalThis.getComputedStyle; });
  function blocked(inputType, ancestor) {
    const target = Object.assign(new HTMLElement(), { parentElement: ancestor });
    let prevented = false;
    blockHiddenHistory({ target, inputType, preventDefault: () => { prevented = true; } });
    return prevented;
  }
  for (const type of ["historyUndo", "historyRedo"]) {
    for (const pane of [{ hidden: true }, { inert: true }, { display: "none" }]) assert.ok(blocked(type, pane));
    assert.equal(blocked(type, { display: "block" }), false);
  }
  assert.equal(blocked("insertText", { hidden: true }), false);
});

test("manifest dirty state clears on return to the original or implicit value", () => {
  const schema = { backend_id: digital.backend_id, sections: [{ fields: [
    { key: "period", default_value: 10, field_type: { type: "float" } },
    { key: "vars", field_type: { type: "key_value_map" } },
  ] }] };
  for (const config of [{}, { period: 10 }, { period: 7 }]) {
    const saved = { ...digital, config };
    const edited = period => manifestEdited(saved, { ...saved, updated_at: "new", config: { period, vars: {} } }, schema);
    assert.equal(edited(12), true);
    assert.equal(edited(config.period ?? 10), false);
  }
});

test("LibreLane live power uses a typical-stage label until signoff", () => {
  const render = live => renderToStaticMarkup(createElement(Summary, { backend: "librelane", data: { total_power_mw: 1 }, live }));
  assert.match(render(true), /Current stage \(typical\)/);
  assert.doesNotMatch(render(true), /Worst STA corner/);
  assert.match(render(false), /Worst STA corner/);
});
