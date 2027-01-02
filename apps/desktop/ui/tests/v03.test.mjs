// Run with node --test tests/v03.test.mjs from apps/desktop/ui.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { projects } = await vite.ssrLoadModule("/src/demo.ts");
const { bus, measure } = await vite.ssrLoadModule("/src/waveformCanvas.ts");
const { digitalAxes, analogAxes, frontier } = await vite.ssrLoadModule("/src/pareto.ts");

test("v0.3 HTTP paths and Tauri argument envelopes", async t => {
  const calls = [];
  const payload = { project: projects[0] };
  const id = "id/with #";
  const encoded = encodeURIComponent(id);
  const cases = [
    ["listWaveforms", id, "/api/waveforms/" + encoded, undefined, "list_waveforms", { projectId: id }],
    ["describeWaveform", id, "/api/waveform/info?id=" + encoded, undefined, "describe_waveform", { documentId: id }],
    ["queryWaveform", payload, "/api/waveform/query", payload, "query_waveform", { req: payload }],
    ["runRtlSim", payload, "/api/sim/rtl", payload, "run_rtl_sim", { req: payload }],
    ["runSweep", payload, "/api/sweep/run", payload, "run_sweep", { req: payload }],
    ["cancelSweep", id, "/api/sweep/cancel", { sweep_id: id }, "cancel_sweep", { sweepId: id }],
    ["listSweeps", id, "/api/sweeps/" + encoded, undefined, "list_sweeps", { projectId: id }],
    ["analyzeDiagnostics", payload, "/api/diagnostics/analyze", payload, "analyze_diagnostics", { req: payload }],
  ];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([path, method, body]);
    return Response.json({});
  });
  const http = await createClient();
  assert.equal(http.mode, "http");
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  assert.equal(tauri.mode, "tauri");
  for (const [name, input, path, body, command, args] of cases) {
    await http[name](input);
    assert.deepEqual(calls.pop(), [path, body ? "POST" : "GET", JSON.stringify(body)]);
    await tauri[name](input);
    assert.deepEqual(calls.pop(), [command, args]);
  }
});

test("bus width, unknown states and time conversion", () => {
  assert.equal(bus("1".repeat(80), 80, "Signed"), "-1");
  assert.equal(bus("00000011", 8, "Hex"), "03");
  assert.equal(bus("10xz", 4, "Dec"), "10xz");
  assert.equal(bus("1010", 4, "Bin"), "1010");
  assert.equal(bus("1010", 4, "Dec"), "10");
  assert.equal(measure([23, 13], "ns")[3], "100 MHz");
  assert.equal(measure([10, 10], "ps")[3], "—");
});

test("mock viewport stays bounded, preserves extrema and marks dense transitions", async () => {
  const client = await createClient();
  const doc = await client.describeWaveform("demo_waveform");
  const { series } = await client.queryWaveform({
    document_id: doc.document_id, x_range: doc.x_bounds, max_buckets: 64, signal_ids: doc.signals.map(s => s.id),
  });
  assert.equal(series.length, 6);
  assert.ok(series.some(s => s.transitions?.some(t => t.is_multi)));
  for (const s of series) {
    if (s.domain === "digital") assert.ok(s.transitions.length <= 64);
    else {
      assert.equal(s.buckets.length, 64);
      assert.ok(s.buckets.every(b => b.min <= Math.min(b.first, b.last) && b.max >= Math.max(b.first, b.last)));
    }
  }
});

test("frontier accounts for objective direction, DRC, ties and worst corners", () => {
  const points = [[1, 2, 0], [2, 4, 0], [2, 3, 0], [1, 5, 1], [2, 4, 0]].map(
    ([total_power_mw, fmax_mhz, drc_violations], index) => ({
      index, status: "succeeded", metrics: { digital: { total_power_mw, fmax_mhz, drc_violations } },
    }));
  assert.deepEqual([...frontier(points, digitalAxes.slice(0, 2))], [0, 1, 4]);
  const metrics = { analog_corners: [{ power_mw: 1, dc_gain_db: 80 }, { power_mw: 2, dc_gain_db: 60 }] };
  assert.deepEqual(analogAxes.slice(0, 2).map(a => a.value(metrics)), [2, 60]);
});

test("mock LibreLane stages, sweep safety cap, live replay and cancellation", async t => {
  globalThis.window = { setTimeout };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  const project = projects[1];
  const { nodes } = await client.planFlow(project);
  assert.deepEqual(nodes.map(n => n.id), ["synth", "floorplan", "place", "cts", "route", "signoff"]);
  const run = values => client.runSweep({ project, name: "test", max_parallel: 1,
    axes: [{ key: "CLOCK_PERIOD", label: "Clock period", values }] });
  await assert.rejects(run([]));
  await assert.rejects(run(Array(65).fill(9)));
  const { sweep_id } = await run([9, 10]);
  const events = [];
  const stop = client.subscribeEvents(event => events.push(event));
  await client.cancelSweep(sweep_id);
  stop();
  assert.equal(events[0].event, "sweep_updated");
  assert.equal(events[0].sweep.points[0].status, "running");
  assert.ok(events.at(-1).sweep.cancelled);
  assert.ok((await client.listSweeps(project.id))[0].points.every(p => p.status === "cancelled"));
});

test("diagnostics identify source coordinates and emit all four quick fixes", async () => {
  const client = await createClient();
  const { diagnostics } = await client.analyzeDiagnostics({
    project: projects[0],
    logs: ["routing congestion", "rtl/other.sv:42: syntax error", "yosys: command not found"]
      .map((text, seq) => ({ text, seq, timestamp: "2026-01-01T00:00:00Z", severity: "error" })),
  });
  const actions = diagnostics.flatMap(d => d.quick_fixes.map(f => f.action));
  assert.deepEqual(actions.map(a => a.kind).sort(), ["open_file", "run_command_hint", "set_config", "switch_target"]);
  assert.deepEqual(actions.find(a => a.kind === "open_file"), { kind: "open_file", path: "rtl/other.sv", line: 42 });
});
