import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { MockTransport, projects: [project, counter] } = await load("transport/mockClient.ts");
const { mergeRegressions, regressionTests } = await load("regressionModel.ts");

test("digital signoff HTTP paths, encoded IDs and snake_case Tauri arguments", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const id = "soc/a #2", lec = { project, target_stage: "post_pnr" };
  const regression = { project, collect_coverage: true, max_parallel: 3 };
  const zip = { project, include_sources: false, output_path: "handoff.zip" };
  for (const [name, arg, method, path, body, command, args] of [
    ["runFormalLec", lec, "POST", "digital/lec", lec, "run_formal_lec", { req: lec }],
    ["cancelFormalLec", id, "POST", "digital/lec/cancel", { project_id: id }, "cancel_formal_lec", { project_id: id }],
    ["startRtlRegression", regression, "POST", "rtl/regression/start", regression, "start_rtl_regression", { req: regression }],
    ["cancelRtlRegression", id, "POST", "rtl/regression/soc%2Fa%20%232/cancel", undefined, "cancel_rtl_regression", { reg_id: id }],
    ["listRtlRegressions", id, "GET", "rtl/regression?project_id=soc%2Fa%20%232", undefined, "list_rtl_regressions", { project_id: id }],
    ["exportTapeoutPackage", zip, "POST", "digital/tapeout-export", zip, "export_tapeout_package", { req: zip }],
  ]) {
    await http[name](arg);
    assert.deepEqual(calls.pop(), [method, "/api/" + path, body]);
    await ipc[name](arg);
    assert.deepEqual(calls.pop(), [command, args]);
  }
});

test("Tauri shares a single app-event subscription for regression, LEC and flow events", async t => {
  const calls = [], events = [];
  let listener, stop;
  globalThis.window = {
    __TAURI_INTERNALS__: {
      transformCallback(callback) { listener = callback; return 1; },
      invoke: async (name, args) => { calls.push([name, args?.event]); return 2; },
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
  };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  await new Promise(resolve => { stop = client.subscribeEvents(e => events.push(e), resolve); });
  const payloads = [{ event: "regression_updated", run: { reg_id: "r" } },
    { event: "log_batch", run_id: "lec-" + project.id, lines: [] }, { event: "run_started", run_id: "flow" }];
  for (const payload of payloads) listener({ payload });
  stop();
  listener({ payload: payloads[0] });
  assert.deepEqual(events, payloads);
  assert.deepEqual(calls, [["plugin:event|listen", "app-event"], ["subscribe_events", undefined],
    ["plugin:event|unlisten", "app-event"]]);
});

test("saved testbench settings override discovery without adding helpers or unrelated workspace tests", async () => {
  const { testbenches } = await new MockTransport().inspectTestbenches({ project });
  const profile = { testbench_file: "./sim/tb_picorv32.sv", simulator: "iverilog", top_module: "custom",
    sim_mode: "post_pnr", plusargs: ["+TRACE"], source_files_override: [], extra_sources: [] };
  const tests = regressionTests({ ...project, sim_profiles: [{ ...profile, build_profile: "fast_run" }] }, testbenches);
  assert.deepEqual(tests[0], profile);
  assert.deepEqual(tests.map(t => t.testbench_file), [profile.testbench_file, "sim/tb_reset.sv"]);
  assert.deepEqual(regressionTests(counter, testbenches), []);
});

test("streamed tests and terminal results survive stale list and start responses", () => {
  const initial = { reg_id: "1", completed_tests: 0, results: [] };
  const running = { ...initial, results: [{ status: "running" }] };
  const done = { ...initial, completed_tests: 1, completed: true, cancelled: true };
  assert.deepEqual(mergeRegressions([running], [initial]), [running]);
  assert.deepEqual(mergeRegressions([running], [done, running]), [done]);
  const records = Array.from({ length: 25 }, (_, i) => ({ ...initial, reg_id: i, started_at: new Date(i).toISOString() }));
  const history = mergeRegressions([], records);
  assert.equal(history.length, 20);
  assert.equal(history[0].reg_id, 24);
});

test("LEC streams milestones, supports cancellation and blocks overlap and cleaning", async () => {
  const client = new MockTransport(), events = [];
  const stop = client.subscribeEvents(event => events.push(event));
  const pending = client.runFormalLec({ project });
  await assert.rejects(client.runFormalLec({ project }), /already running/);
  await assert.rejects(client.cleanProjectWork(project.id), /active/);
  assert.equal((await client.cancelFormalLec(project.id)).cancelled, true);
  await assert.rejects(pending, /cancelled/);
  assert.equal(events[0].run_id, "lec-" + project.id);
  assert.equal(events[0].lines[0].node_id, "lec");
  stop();
  const result = await client.runFormalLec({ project, target_stage: "post_pnr" });
  assert.equal(result.passed, false);
  assert.equal(result.unproven_points, result.mismatches.length);
  assert.ok((await client.readWorkspaceFile(result.report_path)).content.includes(result.mismatches[0].signal));
  await client.cleanProjectWork(project.id);
  await assert.rejects(client.runFormalLec({ project }), /Synthesis/);
});

test("regressions respect parallelism, cancel unfinished tests, and retain history only on request", async () => {
  const client = new MockTransport();
  const run = await client.startRtlRegression({ project, max_parallel: 1 });
  assert.deepEqual(run.results.map(t => t.status), ["running", "pending"]);
  await assert.rejects(client.startRtlRegression({ project }), /already running/);
  await assert.rejects(client.cleanProjectWork(project.id), /active/);
  const cancelled = await client.cancelRtlRegression(run.reg_id);
  assert.ok(cancelled.completed && cancelled.cancelled && cancelled.results.every(r => r.status === "cancelled"));
  await client.cleanProjectWork(project.id);
  assert.deepEqual(await client.listRtlRegressions(project.id), [cancelled]);
  assert.deepEqual(await client.listRtlRegressions(counter.id), []);
  await client.cleanProjectWork(project.id, false);
  assert.deepEqual(await client.listRtlRegressions(project.id), []);
  await assert.rejects(client.startRtlRegression({ project: counter }), /No testbenches/);
});

test("per-test outcomes include distinct waveforms, failures, Icarus warning and one-based source coverage", async () => {
  const client = new MockTransport(), snapshots = [];
  const final = new Promise(resolve => client.subscribeEvents(e => {
    if (e.event !== "regression_updated") return;
    snapshots.push(e.run);
    if (e.run.completed) resolve(e.run);
  }));
  await client.startRtlRegression({ project, collect_coverage: true, tests: [
    { simulator: "verilator", testbench_file: project.sim_files[0] },
    { simulator: "iverilog", testbench_file: project.sim_files[1] },
    { simulator: "auto", testbench_file: "missing.sv" },
  ] });
  const run = await final;
  assert.equal(run.passed_tests, 2);
  assert.equal(run.failed_tests, 1);
  assert.match(run.results[2].error, /missing.sv/);
  assert.equal(snapshots[0].completed_tests, 0);
  assert.equal(run.completed_tests, 3);
  assert.notEqual(run.results[0].waveform_path, run.results[1].waveform_path);
  await client.describeWaveform(run.results[1].waveform_path);
  assert.match(run.coverage.warning, /Icarus/);
  assert.ok(run.coverage.line_coverage_pct > 0 && run.coverage.line_coverage_pct < 100);
  for (const file of run.coverage.files) {
    assert.ok(project.source_files.includes(file.file_path));
    const lines = (await client.readWorkspaceFile(file.file_path)).content.split("\n");
    assert.ok(file.uncovered_lines.every(n => n > 0 && lines[n - 1].trim()));
    assert.equal(file.uncovered_lines.length, file.lines_total - file.lines_hit);
  }
});

test("corner evidence and tapeout checklist reflect actual options, LEC and missing GDS", async () => {
  const client = new MockTransport();
  const report = await client.getDesignReport(project.id);
  assert.ok(report.sta_corners.length > 1 && report.critical_paths.every(p => report.sta_corners.some(c => c.corner_name === p.corner)));
  assert.ok(report.ir_drop.some(n => n.drop_pct === 5 && n.passed));
  assert.ok(report.ir_drop.some(n => n.drop_pct > 5 && !n.passed));
  const output_path = "handoff/core.zip";
  await assert.rejects(client.exportTapeoutPackage({ project, output_path: "../core.zip" }));
  await assert.rejects(client.exportTapeoutPackage({ project, output_path: "core.tar" }));
  const zip = await client.exportTapeoutPackage({ project, output_path, include_reports: true, include_netlists: true, include_sources: false });
  assert.equal(zip.ready_for_tapeout, false);
  assert.equal(zip.checklist.length, 7);
  assert.deepEqual(new Set(zip.checklist.map(c => c.status)), new Set(["pass", "warn", "fail", "missing"]));
  assert.ok(zip.files.every(f => /^[a-f0-9]{64}$/.test(f.sha256)));
  assert.ok(zip.files.some(f => f.category === "netlists") && !zip.files.some(f => f.category === "sources"));
  assert.equal((await client.revealInFileManager(zip.zip_path)).path, output_path);
  await client.runFormalLec({ project: counter });
  const clean = await client.exportTapeoutPackage({ project: counter, include_sources: true });
  assert.equal(clean.ready_for_tapeout, true);
  assert.equal(clean.checklist.find(c => c.name === "Formal LEC").status, "pass");
  await client.cleanProjectWork(project.id);
  await assert.rejects(client.exportTapeoutPackage({ project }), /GDSII/);
});
