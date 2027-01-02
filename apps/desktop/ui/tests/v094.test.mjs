import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { changeActivity, formatPower, powerForm, powerInputs, powerRows } = await vite.ssrLoadModule("/src/powerModel.ts");

const saved = { activity_path: "sim/top.vcd", scope: "tb/dut", time_window_ns: [0, 200.5], engine: "openroad+pdnsim" };

test("#158 rerunning a restored analysis sends the same file, scope, window and IR option", () => {
  const { activity, scope, window, ir } = powerForm({}, saved);
  assert.deepEqual(powerInputs(activity, scope, ...window, ir, ""), {
    activity_path: "sim/top.vcd", format: "vcd", scope: "tb/dut", time_window_ns: [0, 200.5], run_dynamic_ir_drop: true,
  });
});

test("#158 PDNSim engine, IR rows and heatmap each restore IR independently", () => {
  const plain = { activity_path: "file.saif", engine: "opensta", dynamic_ir_drop: [], scope: null, time_window_ns: null };
  assert.deepEqual(powerForm({}, plain), { activity: "file.saif", scope: "", window: ["", ""], ir: false });
  for (const evidence of [{ engine: saved.engine }, { dynamic_ir_drop: [{}] }, { heatmap: {} }])
    assert.equal(powerForm({}, { ...plain, ...evidence }).ir, true);
});

test("#158 late results respect edited fields, including an explicit blank scope and unchecked IR", () => {
  assert.deepEqual(powerForm({ scope: "", ir: false }, saved), {
    activity: saved.activity_path, scope: "", window: ["0", "200.5"], ir: false,
  });
  assert.deepEqual(powerForm({ window: ["10", ""], scope: "tb/custom" }, saved), {
    activity: saved.activity_path, scope: "tb/custom", window: ["10", ""], ir: true,
  });
});

test("#160 changing the trace before restore excludes the old window and scope but still restores IR", () => {
  const draft = changeActivity({}, "", "short.saif");
  assert.deepEqual(powerForm(draft, saved), { activity: "short.saif", scope: "", window: ["", ""], ir: true });
  const back = changeActivity(draft, "short.saif", saved.activity_path);
  assert.deepEqual(powerForm(back, saved).window, ["", ""]);
});

test("#160 a new file clears even edited times but preserves manual scope and IR choices", () => {
  const draft = { window: ["5", "15"], scope: "other/dut", ir: false };
  const changed = changeActivity(draft, saved.activity_path, "sim/other.vcd");
  assert.deepEqual(powerForm(changed, saved), { activity: "sim/other.vcd", scope: "other/dut", window: ["", ""], ir: false });
  assert.doesNotThrow(() => changeActivity(draft, saved.activity_path, "../"));
});

test("#160 equivalent workspace paths retain the restored scope and window", () => {
  const activity = " ./sim\\top.vcd ";
  const draft = changeActivity({}, saved.activity_path, activity);
  assert.deepEqual(powerForm(draft, saved), { ...powerForm({}, saved), activity });
});

test("power units scale at SI boundaries and use three significant digits without exponents", () => {
  assert.deepEqual([1000, 1, 0.001, 1e-6, 1e-9, 0.04472858, 2.299119e-7, -1.23456e-5, 1e-16].map(formatPower),
    ["1 W", "1 mW", "1 µW", "1 nW", "1 pW", "44.7 µW", "230 pW", "-12.3 nW", "0.0000001 pW"]);
});

test("zero is measured, missing power stays absent and delta uses unrounded mW", () => {
  assert.deepEqual([0, null, undefined].map(formatPower), ["0 mW", "—", "—"]);
  const rows = powerRows({ internal_mw: 0.001004, switching_mw: 0, leakage_mw: 1 },
    { internal_mw: 0.001, switching_mw: 0.001, leakage_mw: 0, total_mw: 2 });
  assert.deepEqual(rows.map(row => row[3]), ["+0.4%", "-100.0%", null, null]);
});
