import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { MockTransport, projects: [, , project] } = await load("transport/mockClient.ts");
const { mergeMonteCarlo } = await load("useFlow.ts");
const { biasWarning } = await load("DeviceInspector.tsx");
const { varianceWarning } = await load("MonteCarlo.tsx");
const { cornerArtifacts, cursorValue, phaseId } = await load("overlayModel.ts");
const project_id = project.id;

test("v0.5 HTTP verbs, paths and bodies match the six Tauri command envelopes", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body]);
    return Response.json({});
  });
  const http = await createClient();
  assert.equal(http.mode, "http");
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  const req = { project_id, corner: "tt_25c" }, id = "run/id #1?", escaped = encodeURIComponent(id);
  for (const [name, path, command, arg, envelope, method] of [
    ["getAnalogOpReport", "analog/op-report", "get_analog_op_report", req, { req }, "POST"],
    ["queryWaveformOverlay", "waveforms/overlay", "query_waveform_overlay", req, { req }, "POST"],
    ["startMonteCarlo", "analog/monte-carlo/start", "start_monte_carlo", req, { req }, "POST"],
    ["cancelMonteCarlo", "analog/monte-carlo/" + escaped + "/cancel", "cancel_monte_carlo", id, { mc_id: id }, "POST"],
    ["listMonteCarloRuns", "analog/monte-carlo?project_id=" + escaped, "list_monte_carlo_runs", id, { project_id: id }, "GET"],
    ["renderSchematicPreview", "analog/schematic-preview", "render_schematic_preview", req, { req }, "POST"],
  ]) {
    await http[name](arg);
    assert.deepEqual(calls.pop(), [method, "/api/" + path, arg === req ? JSON.stringify(req) : undefined]);
    await tauri[name](arg);
    assert.deepEqual(calls.pop(), [command, envelope]);
  }
});

test("structured setup survives .ohw save and reopen without altering legacy decks", async () => {
  const client = new MockTransport();
  const legacy = await client.previewConfig(project);
  const analog_setup = {
    analyses: [{ kind: "op", include_device_table: true }, { kind: "tran", step_ns: .1, stop_ns: 300 }],
    measurements: [{ analysis: "tran", name: "maximum", expression: "MAX v(out)", unit: "V" }],
    monte_carlo: { mode: "both", corner: "tt_25c", trials: 4, seed: 9 },
  };
  await client.saveProject("test.ohw", { ...project, analog_setup });
  const saved = (await client.openProject("test.ohw")).project;
  assert.deepEqual(saved.analog_setup, analog_setup);
  assert.equal(saved.config.analog_setup, undefined);
  const preview = await client.previewConfig(saved);
  assert.match(preview.files["tb_top.spice"], /devices_op.txt[\s\S]+tran 0.1n 300n[\s\S]+\.meas tran maximum MAX v\(out\)/);
  assert.deepEqual(await client.previewConfig({ ...project, analog_setup: { analyses: [] } }), legacy);
});

test("device warnings include low headroom strictly below 50 mV and exclude bipolar devices", async () => {
  const client = new MockTransport();
  const report = await client.getAnalogOpReport({ project_id });
  assert.equal(report.corner, "tt_25c");
  assert.deepEqual(report.devices.filter(biasWarning).map(d => d.instance), ["M4", "M5"]);
  const device = report.devices[0];
  assert.equal(biasWarning({ ...device, headroom_v: .05 }), false);
  assert.equal(biasWarning({ ...device, headroom_v: .0499 }), true);
  assert.equal(biasWarning({ ...device, region: "cutoff" }), true);
  assert.equal(biasWarning({ ...device, device_type: "npn", region: "cutoff" }), false);
  await assert.rejects(client.getAnalogOpReport({ project_id, corner: "unknown" }));
});

test("analog overlays preserve corner paths, bucket limits, Bode crossovers and axis units", async () => {
  const client = new MockTransport();
  const files = cornerArtifacts(await client.listWaveforms(project_id));
  assert.equal(files.length, 12);
  const id = "ac1.db(v(out))";
  const sources = files.filter(f => f.analysis === "ac").flatMap(({ path, label }) =>
    [id, phaseId(id)].map(signal_id => ({ path, label, signal_id })));
  const data = await client.queryWaveformOverlay({ project_id, sources, max_buckets: 25 });
  assert.equal(data.traces.length, 6);
  assert.ok(data.x_is_log);
  assert.equal(new Set(data.traces.map(t => t.bode_markers?.ugbw_hz).filter(Boolean)).size, 3);
  for (const trace of data.traces.filter(t => t.bode_markers)) {
    assert.equal(trace.buckets.length, 64);
    const m = trace.bode_markers;
    const [mag, phase] = (await client.queryWaveformOverlay({ project_id, max_buckets: 128,
      sources: sources.filter(s => s.path === trace.path), x_range: [m.ugbw_hz, m.phase_crossover_hz] })).traces;
    assert.ok(Math.abs(mag.buckets[0].first) < 1e-6);
    assert.ok(Math.abs(phase.buckets[0].first + 180 - m.phase_margin_deg) < 1e-6);
    assert.ok(Math.abs(phase.buckets.at(-1).last + 180) < 1e-6);
    assert.ok(Math.abs(mag.buckets.at(-1).last + m.gain_margin_db) < .001);
  }
  for (const analysis of ["tran", "noise", "dc"]) {
    const group = files.filter(f => f.analysis === analysis);
    const doc = await client.describeWaveform(group[0].path);
    const traces = group.map(({ path, label }) => ({ path, label, signal_id: doc.signals[0].id }));
    const result = await client.queryWaveformOverlay({ project_id, sources: traces, max_buckets: 128 });
    assert.equal(result.x_unit, doc.x_unit);
    assert.equal(result.traces.length, 3);
    assert.notEqual(cursorValue(result.traces[0], doc.x_bounds[0], result.x_range), "—");
    const mixed = client.queryWaveformOverlay({ project_id, sources: [sources[0], ...traces], max_buckets: 64 });
    if (analysis === "noise") assert.equal((await mixed).traces.length, 4);
    else await assert.rejects(mixed);
  }
});

test("seeded Monte Carlo streams snapshots, rejects overlap, cancels and retains yield history", async () => {
  const client = new MockTransport();
  const events = [];
  const off = client.subscribeEvents(e => { if (e.event === "monte_carlo_updated") events.push(e.run); });
  const req = { project, trials: 4, seed: 42, mode: "both", corner: "tt_25c" };
  await assert.rejects(client.startMonteCarlo({ ...req, trials: 1 }));
  const first = await client.startMonteCarlo(req);
  await assert.rejects(client.startMonteCarlo(req));
  const cancelled = await client.cancelMonteCarlo(first.mc_id);
  assert.ok(cancelled.cancelled && cancelled.completed);
  assert.deepEqual(mergeMonteCarlo([cancelled], [first]), [cancelled]);
  const run = await client.startMonteCarlo(req);
  await new Promise((resolve, reject) => {
    const timeout = setTimeout(() => reject(Error("Missing completion")), 3000);
    const stop = client.subscribeEvents(e => {
      if (e.event === "monte_carlo_updated" && e.run.mc_id === run.mc_id && e.run.completed) {
        clearTimeout(timeout); stop(); resolve();
      }
    });
  });
  off();
  const final = events.at(-1);
  assert.deepEqual(events.map(e => e.completed_trials), [0, 1, 2, 3, 4]);
  assert.equal(final.overall_yield_pct, final.trials.filter(t => t.passed).length * 25);
  for (const stat of final.stats) {
    assert.equal(stat.bins.reduce((n, b) => n + b.count, 0), 4);
    assert.equal(stat.bins.reduce((n, b) => n + b.pass_count, 0), stat.passed_count);
    const variance = final.trials.reduce((sum, t) => sum + (t.measurements[stat.name] - stat.mean) ** 2, 0) / 3;
    assert.equal(stat.std_dev, Math.sqrt(variance));
  }
  assert.deepEqual(await client.listMonteCarloRuns(project_id), [cancelled, final]);
  assert.deepEqual(await client.listMonteCarloRuns("other"), []);
  assert.equal(varianceWarning(final), "");
  assert.match(varianceWarning({ ...final, stats: [{ std_dev: 0 }] }), /Zero variance/);
});

test("schematic preview isolates SVG and invalidates its cache on refresh and source edits", async () => {
  const client = new MockTransport();
  const req = { project, schematic_path: "demo.sch" };
  const result = await client.renderSchematicPreview(req);
  assert.match(result.svg, /^<svg/);
  assert.doesNotMatch(result.svg, /<script|foreignObject|javascript:|\son\w+=/i);
  assert.equal(result.cache_hit, false);
  assert.equal((await client.renderSchematicPreview(req)).cache_hit, true);
  assert.equal((await client.renderSchematicPreview({ ...req, force_refresh: true })).cache_hit, false);
  await client.writeWorkspaceFile(req.schematic_path, "v {}");
  assert.equal((await client.renderSchematicPreview(req)).cache_hit, false);
  await assert.rejects(client.renderSchematicPreview({ project, schematic_path: "file.txt" }));
});

test("Tauri delivers sweep and Monte Carlo events once through app-event and tears down cleanly", async t => {
  const calls = [], received = [];
  let handler, stop;
  globalThis.window = {
    __TAURI_INTERNALS__: {
      transformCallback(callback) { handler = callback; return 1; },
      invoke: async (command, args) => { calls.push([command, args?.event]); return 2; },
    },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
  };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  await new Promise(resolve => { stop = client.subscribeEvents(event => received.push(event), resolve); });
  assert.deepEqual(calls, [["plugin:event|listen", "app-event"], ["subscribe_events", undefined]]);
  const payload = { event: "monte_carlo_updated", run: { mc_id: "abc", project_id } };
  const sweep = { event: "sweep_updated", sweep: { project_id } };
  handler({ payload: sweep });
  handler({ payload });
  stop();
  handler({ payload });
  assert.deepEqual(received, [sweep, payload]);
  assert.deepEqual(calls.at(-1), ["plugin:event|unlisten", "app-event"]);
});
