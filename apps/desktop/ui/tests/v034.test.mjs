import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { projects: [project] } = await vite.ssrLoadModule("/src/demo.ts");
const { simSettings, withProfile, sourceLinks } = await vite.ssrLoadModule("/src/hdl.ts");
const { cameraFor, hierarchy, initialSignals, jumpToEdge, zoom } = await vite.ssrLoadModule("/src/waveformModel.ts");
const { bus, logicColor } = await vite.ssrLoadModule("/src/waveformCanvas.ts");
const { hasFinalGds } = await vite.ssrLoadModule("/src/Verification.tsx");
const sim = { project, simulator: "auto", testbench_file: "sim/legacy/tb_counter.v", extra_sources: [],
  sim_mode: "post_synth", build_profile: "fast_run", clean_build: true };
const edge = { document_id: "demo_waveform", signal_id: "tb.clk", from_x: 25, direction: "next" };

test("v0.3.4 simulation, edge, lint and LVS HTTP and Tauri envelopes", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([path, method, body]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const projectId = "chip/a #1";
  for (const [name, path, command, req] of [
    ["cancelRtlSim", "sim/cancel/chip%2Fa%20%231", "cancel_rtl_sim"],
    ["findWaveformEdge", "waves/edge", "find_waveform_edge", edge],
    ["lintRtlProject", "rtl/lint", "lint_rtl_project", { project }],
    ["runPostLvs", "signoff/lvs", "run_post_lvs", { project }],
    ["runRtlSim", "sim/rtl", "run_rtl_sim", sim],
  ]) {
    await http[name](req ?? projectId);
    assert.deepEqual(calls.pop(), ["/api/" + path, "POST", JSON.stringify(req)]);
    await ipc[name](req ?? projectId);
    assert.deepEqual(calls.pop(), [command, req ? { req } : { projectId }]);
  }
});

test("testbench recommendations include helpers immediately and a saved profile wins even for empty overrides", () => {
  const tb = { recommended_sources: ["pkg.sv", "core.sv"], recommended_helpers: ["score.sv"] };
  const settings = simSettings(project, sim.testbench_file, tb);
  assert.deepEqual(settings.design, tb.recommended_sources);
  assert.deepEqual(settings.extras, tb.recommended_helpers);
  const profiles = withProfile(project, { ...sim, source_files_override: [], plusargs: ["+A=1"] });
  assert.ok(!("clean_build" in profiles[0]));
  const restored = simSettings({ ...project, sim_profiles: profiles }, sim.testbench_file, tb);
  assert.deepEqual([restored.design, restored.extras, restored.mode, restored.build, restored.args],
    [[], [], "post_synth", "fast_run", "+A=1"]);
  const updated = withProfile({ ...project, sim_profiles: [...profiles, { testbench_file: "other.sv" }] }, sim);
  assert.deepEqual(updated.map(p => p.testbench_file), ["other.sv", sim.testbench_file]);
});

test("diagnostics map container and Windows filenames to workspace line and column", () => {
  const links = sourceLinks("%Error: /src/rtl/core.sv:103:4: foo\nC:\\work\\tb.v:2 bad", ["rtl/core.sv", "tb.v"]);
  assert.deepEqual(links.map(l => [l.path, l.line, l.column]), [["rtl/core.sv", 103, 4], ["tb.v", 2, 1]]);
});

test("scope filtering and initial signals prioritize clocks, resets and DUT over constants", () => {
  const signal = (scope, name, kind = "wire") => ({ scope, name, kind, id: scope + "." + name });
  const signals = [signal("types_pkg.child", "clk"), signal("tb.dut", "M", "other"),
    signal("tb", "misc"), signal("tb.dut", "data"), signal("tb", "rst_n"), signal("tb", "clock")];
  assert.deepEqual(initialSignals(signals, "arithmetic"), { primary: "tb.dut", ids: ["tb.clock", "tb.rst_n", "tb.dut.data", "tb.misc"] });
  const { root, scopes } = hierarchy(signals, true);
  assert.equal(root.size, 1);
  assert.equal(scopes.get("tb.dut").signals.length, 1);
  assert.equal(hierarchy(signals, false).root.size, 2);
});

test("re-run camera retention, zoom and off-screen edge panning respect bounds", () => {
  const info = { x_bounds: [0, 100], x_is_log: false };
  const cam = cameraFor(info);
  cam.range = zoom(info, cam, "ab");
  assert.deepEqual(cam.range, [25, 75]);
  cam.secondary = true;
  jumpToEdge(info, cam, 95);
  assert.deepEqual(cam, { cursors: [25, 95], range: [50, 100], secondary: true });
  assert.deepEqual(cameraFor(info, cam), cam);
  assert.deepEqual(cameraFor({ x_bounds: [0, 70] }, cam).range, [20, 70]);
  assert.deepEqual(zoom(info, cam, "fit"), [0, 100]);
  assert.deepEqual(zoom(info, cam, "in"), [62.5, 87.5]);
});

test("radix conversions preserve X and Z on scalar and vector traces", () => {
  for (const [value, color] of [["x", "#f87171"], ["10X0", "#f87171"], ["Z", "#fbbf24"], ["001z", "#fbbf24"]]) {
    assert.equal(logicColor(bus(value, value.length, "Hex"), "normal"), color);
  }
  assert.equal(bus("11111110", 8, "Signed"), "-2");
  assert.equal(bus("11111110", 8, "Hex"), "FE");
});

test("mock edges are strict even at boundaries and in dense signal windows", async () => {
  const client = await createClient();
  assert.equal((await client.findWaveformEdge(edge)).x, 30);
  assert.equal((await client.findWaveformEdge({ ...edge, direction: "prev" })).x, 20);
  assert.equal((await client.findWaveformEdge({ ...edge, from_x: 240 })).found, false);
  assert.equal((await client.findWaveformEdge({ ...edge, signal_id: "tb.dut.valid", from_x: 90 })).x, 90.125);
});

test("mock sim cancellation, streaming, cached re-run, clean rebuild and GLS", async () => {
  const client = await createClient();
  const events = [];
  const unsubscribe = client.subscribeEvents(event => events.push(event));
  const running = client.runRtlSim(sim);
  assert.equal((await client.cancelRtlSim(project.id)).cancelled, true);
  assert.match((await running).error, /cancel/i);
  assert.equal((await client.cancelRtlSim(project.id)).cancelled, false);
  const run = await client.runRtlSim(sim);
  assert.equal(run.sim_mode_used, "post_synth");
  assert.equal(run.cache_hit, false);
  assert.ok(events.some(event => event.run_id === "sim-" + project.id && event.lines[0].node_id === "sim"));
  unsubscribe();
  assert.ok((await client.runRtlSim({ ...sim, clean_build: false, plusargs: ["+SEED=2"] })).cache_hit);
  assert.equal((await client.runRtlSim(sim)).cache_hit, false);
  assert.equal((await client.runRtlSim({ ...sim, sim_mode: "post_pnr", clean_build: false })).cache_hit, false);
});

test("mock lint, signoff prerequisites, LVS report and unsupported PDK", async () => {
  const client = await createClient();
  const lint = await client.lintRtlProject({ project });
  assert.ok(lint.passed && lint.warning_count > 0);
  assert.equal((await client.lintRtlProject({ project, files: ["missing.v"] })).error_count, 1);
  assert.ok(hasFinalGds(await client.listCheckpoints(project.id), ""));
  assert.ok(!hasFinalGds([{ gds_path: "old_6_final.gds" }], "stage.def"));
  assert.ok(hasFinalGds([], "C:\\build\\6_final.gds"));
  const result = await client.runPostLvs({ project });
  assert.ok(result.passed && result.error_count === 0);
  assert.equal((await client.openProject("picorv32.ohw")).runs.at(-1).metrics.digital.lvs_errors, 0);
  assert.match((await client.readWorkspaceFile(result.report_path)).content, /match uniquely/);
  assert.ok(!(await client.runPostLvs({ project: { ...project, pdk: "asap7" } })).supported);
});

test("mock .ohw reopens with saved TB options and clean work removes cached builds", async () => {
  const client = await createClient();
  const req = { ...sim, sim_mode: "rtl", clean_build: false, plusargs: ["+TRACE"] };
  const sim_profiles = withProfile(project, req);
  await client.saveProject("picorv32.ohw", { ...project, sim_profiles });
  const reopened = await client.openProject("picorv32.ohw");
  assert.equal(simSettings(reopened.project, sim.testbench_file).args, "+TRACE");
  assert.equal((await client.runRtlSim(req)).cache_hit, false);
  assert.equal((await client.runRtlSim(req)).cache_hit, true);
  await client.cleanProjectWork(project.id);
  assert.equal((await client.runRtlSim(req)).cache_hit, false);
  assert.match((await client.runRtlSim(sim)).error, /gate netlist/);
});
