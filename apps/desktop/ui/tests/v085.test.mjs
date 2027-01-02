import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

process.env.TZ = "America/Los_Angeles";
const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { changedOnDisk, diskBaseline, newProjectId, projectScope, sameProject } = await load("projectFile.ts");
const { boundsConflicts, ownLayout, syncBounds, updateConfig } = await load("floorplan.ts");
const { restore } = await load("undoStack.ts");
const { detectionPaths } = await load("rtlTools.ts");
const { reportSource } = await load("runSnapshots.ts");
const { runResult } = await load("jobStatus.ts");
const { tapeoutRisks } = await load("DigitalSignoff.tsx");
const { power } = await load("engineering.ts");
const { logText, logTime } = await load("logText.ts");
const { friendlyError } = await load("friendlyError.ts");
const { orfsMissing } = await load("orfsLocation.ts");
const { createBackendSwitcher } = await load("backendSwitch.ts");
const { findSignals, initialSignals, signalLabel } = await load("waveformModel.ts");
const { recallWaveform, rememberWaveform } = await load("waveSession.ts");
const { createClient } = await load("transport/client.ts");

const stamp = "2026-06-01T07:08:09.123456Z";
const project = {
  id: "chip", name: "Chip", backend_id: "orfs", domain: "digital", pdk: "sky130hd", top_module: "chip",
  config: { clock_period_ns: 10, die_area: "0 0 100 100" }, target: { kind: "local" }, macros: [],
  source_files: ["a/rtl/chip.v"], sim_files: [], created_at: stamp, updated_at: stamp,
};
const ohw = value => JSON.stringify({ format_version: 1, project: value });
const file = path => ({ path, name: path.split("/").at(-1), is_dir: false });

test("a project file counts as changed only when its content differs from the loaded copy", () => {
  const baseline = diskBaseline(stamp, ohw(project));
  assert.equal(changedOnDisk(baseline, ohw(project)), false);
  // The backend writes config keys in any order and stamps each save.
  const reordered = { ...project, updated_at: "2026-06-02T00:00:00Z", config: { die_area: "0 0 100 100", clock_period_ns: 10 } };
  assert.equal(changedOnDisk(baseline, ohw(reordered)), false);
  assert.equal(sameProject(project, reordered), true);
  assert.equal(changedOnDisk(baseline, ohw({ ...project, config: { clock_period_ns: 8 } })), true);
  // An editor can leave the timestamp alone or break the file.
  assert.equal(changedOnDisk(baseline, "{"), true);
  // Array order carries meaning, such as the compile order of sources.
  const ordered = { ...project, source_files: ["a.v", "b.v"] };
  assert.equal(sameProject(ordered, { ...ordered, source_files: ["b.v", "a.v"] }), false);
});

test("without the loaded text, the save time decides whether the file changed", () => {
  // The file on disk already belongs to a later save of another window.
  const later = { ...project, name: "Theirs", updated_at: "2026-06-01T07:09:00Z" };
  const baseline = diskBaseline(stamp, ohw(later));
  assert.equal(baseline.text, undefined);
  assert.equal(changedOnDisk(baseline, ohw(later)), true);
  assert.equal(changedOnDisk(baseline, ohw(project)), false);
  assert.equal(changedOnDisk(baseline, "not a project"), true);
});

test("each copy of a project gets its own ID", () => {
  const ids = new Set(Array.from({ length: 50 }, () => newProjectId("My Chip")));
  assert.equal(ids.size, 50);
  for (const id of ids) assert.match(id, /^my_chip-[0-9a-f]{12}$/);
  assert.match(newProjectId("카운터"), /^[\w-]+$/);
});

test("the project scope ends where another project begins", () => {
  const entries = ["a/a.ohw", "a/rtl/chip.v", "a/ip/ip.ohw", "a/ip/ip.v", "b/b.ohw", "b/other.v"].map(file);
  const scope = projectScope("a/a.ohw", entries);
  assert.equal(scope.dir, "a");
  assert.equal(scope.nested, true);
  assert.deepEqual(entries.map(e => e.path).filter(scope.has), ["a/a.ohw", "a/rtl/chip.v"]);
  // The desktop app binds an absolute path.
  assert.equal(projectScope("/home/me/work/b/b.ohw", entries).dir, "b");
  assert.deepEqual(projectScope("top.ohw", ["top.ohw", "other.ohw", "x.v"].map(file)).neighbors, ["other.ohw"]);
});

test("Auto-Detect reads the project folder and never the files of a sibling project", async () => {
  const client = (paths, others = {}) => ({
    listWorkspaceTree: async () => paths.map(file),
    readWorkspaceFile: async path => ({ path, content: others[path] ?? "" }),
  });
  assert.deepEqual(await detectionPaths(client(["a/a.ohw", "a/rtl/chip.v", "b/b.ohw", "b/evil.v"]), project, "a/a.ohw"), ["a"]);
  assert.deepEqual(await detectionPaths(client(["a/a.ohw", "a/rtl/chip.v", "a/extra.sv", "a/ip/ip.ohw", "a/ip/ip.v"]), project, "a/a.ohw"),
    ["a/rtl/chip.v", "a/extra.sv"]);
  // Two projects share one folder. The other one lists the files that it owns.
  const shared = client(["one.ohw", "two.ohw", "one.v", "two.v", "new.v"],
    { "two.ohw": ohw({ ...project, id: "two", source_files: ["two.v"] }) });
  assert.deepEqual(await detectionPaths(shared, { ...project, source_files: ["one.v"] }, "one.ohw"), ["one.v", "new.v"]);
  assert.deepEqual(await detectionPaths(client(["one.v"]), project, "one.ohw"), []);
});

test("the default floorplan layout never comes from another project", () => {
  const theirs = ".openhighway-work/other/results/6_final.gds", mine = ".openhighway-work/chip/results/6_final.gds";
  assert.equal(ownLayout([theirs], "chip", true), "");
  assert.equal(ownLayout([theirs, mine], "chip", true), mine);
  assert.equal(ownLayout(["flow/results/6_final.gds"], "chip", false), "");
  assert.equal(ownLayout(["flow/results/6_final.gds"], "chip", true), "flow/results/6_final.gds");
  assert.equal(ownLayout([".openhighway-work/chip-2/results/6_final.gds"], "chip", true), "");
});

test("floorplan bounds follow Flow Config, and a remaining difference can be synced both ways", () => {
  const planned = { ...project, floorplan: { die_area_um: [0, 0, 100, 100], macros: [] } };
  assert.deepEqual(boundsConflicts(planned), []);
  const edited = updateConfig(planned, { ...planned.config, die_area: "0 0 200 200" });
  assert.deepEqual(edited.floorplan.die_area_um, [0, 0, 200, 200]);
  assert.deepEqual(updateConfig(planned, { ...planned.config, clock_period_ns: 5 }).floorplan, planned.floorplan);
  // Without floorplan bounds there is nothing to move.
  assert.equal(updateConfig(project, { die_area: "0 0 50 50" }).floorplan, undefined);

  const conflict = { ...planned, config: { ...planned.config, die_area: "0 0 300 300" } };
  assert.deepEqual(boundsConflicts(conflict).map(c => [c.label, c.key]), [["Die area", "die_area"]]);
  assert.deepEqual(syncBounds(conflict, "config").floorplan.die_area_um, [0, 0, 300, 300]);
  assert.equal(syncBounds(conflict, "floorplan").config.die_area, "0 0 100 100");
  for (const from of ["config", "floorplan"]) assert.deepEqual(boundsConflicts(syncBounds(conflict, from)), []);
  const libre = { ...conflict, backend_id: "librelane", config: { DIE_AREA: "0 0 300 300" } };
  assert.equal(syncBounds(libre, "floorplan").config.DIE_AREA, "0 0 100 100");
});

test("floorplan undo keeps every Flow Config edit", () => {
  const macros = [{ name: "sram", lef_path: "s.lef", gds_path: "s.gds" }];
  const before = { macros: [], floorplan: { die_area_um: [0, 0, 100, 100] } };
  const now = { ...project, macros, config: { clock_period_ns: 7, die_area: "0 0 400 400" } };
  const undone = restore(now, before);
  assert.deepEqual(undone.config, now.config);
  assert.deepEqual([undone.macros, undone.floorplan], [before.macros, before.floorplan]);
});

test("an older run reads its archived report, or says that none exists", () => {
  const runs = [{ run_id: "r1" }, { run_id: "r2", report_snapshot_path: "runs/r2/report.json" }, { run_id: "r3" }];
  assert.deepEqual(reportSource(runs, runs[2], false), {});
  assert.deepEqual(reportSource(runs, runs[1], false), { runId: "r2" });
  assert.deepEqual(reportSource(runs, runs[0], false), { missing: 1 });
  // A flow in progress replaces the project report, so even the newest record needs its archive.
  assert.deepEqual(reportSource(runs, runs[2], true), { missing: 3 });
  assert.deepEqual(reportSource(runs, undefined, false), {});
});

test("the report request names a historical run on both transports", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async url => { calls.push(url); return Response.json({}); });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (...call) => { calls.push(call); return {}; } } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  calls.length = 0;
  for (const client of [http, tauri]) {
    await client.getDesignReport("my chip");
    await client.getDesignReport("my chip", "run/1");
  }
  assert.deepEqual(calls.map(call => typeof call === "string" ? call : call.slice(0, 2)), [
    "/api/project/my%20chip/report", "/api/project/my%20chip/report?run_id=run%2F1",
    ["get_design_report", { projectId: "my chip" }], ["get_design_report", { projectId: "my chip", runId: "run/1" }]]);
});

test("a run up to one stage is never called a finished flow", () => {
  const run = { backend_id: "orfs", succeeded: true, target_node_id: "synth", metrics: { digital: {}, extra: {}, analog_corners: [] } };
  assert.equal(runResult(run).text, "Stage finished (synth)");
  assert.equal(runResult({ ...run, target_node_id: null }).text, "Flow finished");
  assert.match(runResult({ ...run, metrics: { ...run.metrics, digital: { wns_ns: -0.2 } } }).text, /^Stage finished \(synth\) · Timing violation/);
  assert.equal(runResult({ ...run, succeeded: false }).text, "Run failed");
});

test("tapeout names every reason to stop first", () => {
  assert.deepEqual(tapeoutRisks(false), []);
  assert.equal(tapeoutRisks(true).length, 1);
  assert.match(tapeoutRisks(false, "synth")[0], /stopped at synth/);
  assert.equal(tapeoutRisks(true, "synth").length, 2);
});

test("small powers use SI units", () => {
  assert.deepEqual([0.061, 0.00085, 1.24, 1.23456, 1500, 0, null, undefined].map(power),
    ["61 µW", "850 nW", "1.24 mW", "1.23 mW", "1.5 W", "0 mW", "—", "—"]);
});

test("log times are local, on screen and in the saved text", () => {
  assert.equal(logTime(stamp), "00:08:09");
  assert.equal(logTime("2026-01-01T07:08:09Z"), "23:08:09");
  const lines = [
    { timestamp: stamp, seq: 1, severity: "warning", text: "slow corner", node_id: "synth" },
    { timestamp: "2026-01-01T07:08:09Z", seq: 2, severity: "info", text: "done" },
  ];
  assert.equal(logText(lines), "2026-06-01 00:08:09 WARN [synth] slow corner\n2025-12-31 23:08:09 INFO [system] done\n");
  assert.equal(logText([]), "");
});

test("errors drop the internal backend prefix", () => {
  assert.equal(friendlyError(new Error("backend 'orfs' error: make failed")), "make failed");
  assert.equal(friendlyError("error: backend 'librelane' error: configuration error: no PDK"), "no PDK");
  assert.equal(friendlyError("backend 'orfs' is not installed"), "backend 'orfs' is not installed");
});

test("only a missing ORFS checkout links to its location setting", () => {
  const text = "OpenROAD-flow-scripts was not found. Set ORFS Location.";
  assert.equal(orfsMissing(project, "missing_tool", text), true);
  assert.equal(orfsMissing(project, "env.missing_tool_or_shell", null, text), true);
  assert.equal(orfsMissing(project, "missing_tool", "Verilator is not installed"), false);
  assert.equal(orfsMissing({ backend_id: "librelane" }, "missing_tool", text), false);
});

test("a backend round trip keeps the latest shared settings", () => {
  const backend = (id, pdk) => ({ id, display_name: id, supported_pdks: [pdk], supported_domains: ["digital"] });
  const orfs = backend("orfs", "sky130hd"), libre = backend("librelane", "sky130A");
  const change = createBackendSwitcher(), yes = () => true;
  const start = { ...project, config: { clock_period_ns: 7, core_utilization: 40, place_density: 0.6 } };
  const visited = change(start, libre, yes);
  assert.equal(visited.config.CLOCK_PERIOD, 7);
  const { FP_CORE_UTIL, ...rest } = visited.config;
  assert.equal(FP_CORE_UTIL, 40);
  const back = change({ ...visited, config: { ...rest, CLOCK_PERIOD: 5 } }, orfs, yes);
  // The clock edited in LibreLane wins, a removed setting stays removed, and the others come back.
  assert.deepEqual(back.config, { clock_period_ns: 5, place_density: 0.6 });
});

const signal = (scope, name, extra = {}) => ({ id: scope + "." + name, scope, name, width: 1, kind: "wire", domain: "digital", ...extra });

test("signal search covers every module by its full name", () => {
  const signals = [signal("tb", "clk"), signal("tb.dut", "count"), signal("tb.dut.u_alu", "carry_out")];
  const found = query => findSignals(signals, query, false).map(signalLabel);
  assert.deepEqual(found("carry"), ["tb.dut.u_alu.carry_out"]);
  assert.deepEqual(found("dut.count"), ["tb.dut.count"]);
  assert.deepEqual(found("ALU out"), ["tb.dut.u_alu.carry_out"]);
  assert.equal(found("").length, 3);
});

test("the first signals include design outputs without repeating a net", () => {
  const signals = [
    signal("tb_counter", "clk", { kind: "reg" }), signal("tb_counter", "rst_n", { kind: "reg" }), signal("tb_counter", "count[3:0]", { width: 4 }),
    signal("tb_counter.dut", "clk"), signal("tb_counter.dut", "rst_n"), signal("tb_counter.dut", "count", { width: 4, kind: "reg" }),
    signal("tb_counter.dut", "next_state"), signal("tb_counter.dut", "led_out"),
  ];
  const { ids } = initialSignals(signals, "counter");
  assert.equal(ids.filter(id => /clk/.test(id)).length, 1);
  assert.equal(ids.filter(id => /count/.test(id.split(".").at(-1))).length, 1);
  assert.ok(ids.includes("tb_counter.dut.count") && ids.includes("tb_counter.dut.led_out"), ids.join());
  assert.ok(ids.indexOf("tb_counter.dut.count") < ids.indexOf("tb_counter.dut.next_state"), ids.join());
});

test("each project remembers its own waveform", () => {
  const values = new Map();
  globalThis.sessionStorage = { getItem: k => values.get(k) ?? null, setItem: (k, v) => values.set(k, v), removeItem: k => values.delete(k) };
  try {
    rememberWaveform("a", { path: "a.vcd", ids: ["1", "2"] });
    assert.deepEqual(recallWaveform("a"), { path: "a.vcd", ids: ["1", "2"] });
    assert.equal(recallWaveform("b"), undefined);
    rememberWaveform("a");
    assert.equal(recallWaveform("a"), undefined);
    for (const broken of ["{", "null", '{"path":1}', '{"path":"x"}']) {
      values.set("openhighway.waveform.a", broken);
      assert.equal(recallWaveform("a"), undefined, broken);
    }
  } finally { delete globalThis.sessionStorage; }
});
