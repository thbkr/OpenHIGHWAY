import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { hydrateStages, runDuration, runOutcome } = await load("flowHistory.ts");
const { initialSignals } = await load("waveformModel.ts");
const { engineering, measurementUnits } = await load("engineering.ts");
const { padCenters } = await load("padringModel.ts");
const { initialAxis } = await load("Sweep.tsx");
const { revealLabel } = await load("SourceTools.tsx");

test("archived runtime accepts milliseconds, protocol seconds or timestamp pairs", () => {
  const run = { started_at: "2026-01-01T00:00:00Z", finished_at: "2026-01-01T00:02:03Z" };
  assert.equal(runDuration(run), 123000);
  assert.equal(runDuration({ ...run, duration_secs: 0.45 }), 450);
  assert.equal(runDuration({ ...run, duration_ms: 200 }), 200);
  assert.equal(runDuration({ ...run, finished_at: null }), undefined);
});

test("executor errors and cancellations restore stages without borrowing newer checkpoints", () => {
  const nodes = ["synth", "place", "route"].map((id, i, all) =>
    ({ id, status: "pending", depends_on: i ? [all[i - 1]] : [] }));
  const run = { succeeded: false, label: "Run 1" };
  const logs = [{ severity: "error", node_id: "place", text: "Tool failed" }];
  const failure = runOutcome(run, logs);
  assert.equal(failure.stopped, false);
  assert.deepEqual(hydrateStages(nodes, [{ node_id: "route" }], run, false, failure).map(n => n.status),
    ["succeeded", "failed", "pending"]);
  assert.deepEqual(hydrateStages(nodes, [{ node_id: "route" }], run, true, failure).map(n => n.status),
    ["succeeded", "failed", "pending"]);
  const stop = runOutcome(run, [{ severity: "warning", text: "cancelled", node_id: "place" }]);
  assert.equal(stop.stopped, true);
  assert.equal(hydrateStages(nodes, [], run, false, stop)[1].status, "cancelled");
  assert.equal(runOutcome({ ...run, label: "Run 2 (Cancelled)" }).stopped, true);
  assert.equal(runOutcome({ ...run, metrics: { extra: { cancelled: true } } }).stopped, true);
  assert.equal(runOutcome(run, [{ severity: "warning", text: "not cancelled" }]).stopped, false);
  assert.equal(nodes[1].status, "pending");
});

test("select common clock variants before reset trees and leave room for data", () => {
  const resets = Array.from({ length: 8 }, (_, i) => "reset_" + i);
  const clocks = ["clk_sys", "core_clk", "pclk", "hclk", "sclk"];
  const select = names => initialSignals(names.map(name => ({ id: name, name, scope: "tb.dut" })), "dut").ids;
  assert.deepEqual(select([...resets, ...clocks]), [...clocks, "reset_0"]);
  assert.deepEqual(select([...resets, "pclk", "a", "b", "c"]), ["pclk", "reset_0", "reset_1", "a", "b", "c"]);
});

test("format configured measurements and already scaled KPIs in engineering units", () => {
  const unit = measurementUnits({ measurements: [{ name: "delay", unit: "s" }] });
  assert.equal(engineering(9.61174e-11, unit("DELAY")), "96.1174 ps");
  assert.equal(engineering(120030000, unit("ugbw", "Hz")), "120.03 MHz");
  assert.equal(engineering(-0.24, "mW"), "-240 µW");
  assert.equal(engineering(0, "V"), "0 V");
  assert.equal(engineering(0.35, "dB"), "0.35 dB");
  assert.equal(engineering(null), "—");
  for (const [i, prefix] of ["f", "p", "n", "µ", "m", "", "k", "M", "G"].entries())
    assert.equal(engineering(1000 ** (i - 5), "A"), "1 " + prefix + "A");
});

test("LibreLane's optional FP_CORE_UTIL starts inside its schema bounds", () => {
  const field = { key: "FP_CORE_UTIL", default_value: null, field_type: { type: "float", min: 1, max: 100, step: 1 } };
  assert.equal(initialAxis(field, {}, false), "50, 51, 52");
  assert.equal(initialAxis(field, { FP_CORE_UTIL: 0 }, false), "1");
  field.field_type = { type: "integer", min: 40, max: 50 };
  assert.equal(initialAxis(field, {}, true), "40, 45, 50");
});

test("pad centers use equal free gaps or a centered fixed pitch on either axis", () => {
  assert.deepEqual(padCenters(800, 0, 100, 40), []);
  assert.deepEqual(padCenters(800, 1, 100, 40), [400]);
  assert.deepEqual(padCenters(800, 3, 100, 40), [240, 400, 560]);
  assert.deepEqual(padCenters(800, 4, 100, 40, 60), [310, 370, 430, 490]);
});

test("reveal names the platform's file manager", () => {
  assert.deepEqual(["Linux x86_64", "MacIntel", "Win32"].map(revealLabel),
    ["Reveal in File Manager", "Reveal in Finder", "Reveal in Explorer"]);
});
