import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { cosimInputs, cosimSetup } = await load("cosimResult");
const { createBackendSwitcher } = await load("backendSwitch");
const { initialSignals } = await load("waveformModel");
const { overlayDefault } = await load("overlayModel");
const { analogNodes, noiseOutput, sweepSource } = await load("netlistNodes");
const { defaultAxes, digitalAxes, analogAxes } = await load("pareto");

test("Co-Sim inherits the live or saved SPICE voltage unless the setup overrides it", () => {
  const spice = { id: "chip", backend_id: "spice", pdk: "sky130A", source_files: [],
    backend_configs: { spice: { vdd_v: 1.9 } }, config: { vdd_v: 1.6 } };
  assert.equal(cosimSetup(spice).vdd_v, 1.6);
  for (const id of ["orfs", "librelane"]) {
    const switched = createBackendSwitcher()(spice, { id, supported_pdks: ["sky130hd"] }, () => true);
    assert.equal(cosimInputs(switched).vdd_v, 1.6);
    const digital = { ...switched, config: { vdd_v: 1.7 } };
    assert.equal(cosimInputs({ ...digital, cosim_setup: { vdd_v: null } }).vdd_v, 1.6);
    assert.equal(cosimInputs({ ...digital, cosim_setup: { vdd_v: 1.2 } }).vdd_v, 1.2);
    assert.equal(cosimSetup({ ...digital, backend_configs: {} }).vdd_v, 1.7);
    assert.equal(cosimSetup({ ...switched, backend_configs: {} }).vdd_v, 1.8);
  }
});

const voltages = names => names.map(node => ({ name: "v(" + node + ")", id: node, scope: "tran1",
  kind: "voltage", domain: "analog" }));
const internal = ["m1#body", "m1#dbody", "m1#sbody", "x1.int", "@m1", "x2#other"];
const supplies = ["vdd", "vss", "vpwr", "vgnd", "vpb", "vnb"];
const inputs = ["in", "vin", "a", "b", "d", "vi"];

test("transient plots and overlays start with output voltages even after device internals", () => {
  for (const output of ["out", "vout", "tb_out", "Y", "q", "z", "vo"]) {
    const signals = voltages([...internal, ...supplies, ...inputs, output]);
    assert.deepEqual(initialSignals(signals, "inv").ids, [output, ...inputs.slice(0, 5)]);
    assert.equal(overlayDefault({ config: {} }, "tran", signals), output);
  }
  const signals = voltages(["a", ...internal, "y", "sense"]);
  assert.deepEqual(initialSignals(signals, "inv", ["sense"]).ids.slice(0, 3), ["sense", "y", "a"]);
  assert.equal(overlayDefault({ config: { output_node: "V(SENSE)" } }, "tran", signals), "sense");
});

test("transient ranking leaves mixed digital ports and AC traces alone", () => {
  const signals = voltages(["a", "y"]);
  const clock = { id: "clk", name: "clk", scope: "tran1", domain: "digital", kind: "wire" };
  assert.equal(initialSignals([...signals, clock], "inv").ids[0], "clk");
  assert.deepEqual(initialSignals(signals.map(s => ({ ...s, scope: "ac1" })), "inv").ids, ["a", "y"]);
});

test("Noise prefers project outputs, then actual circuit outputs and an input voltage source", () => {
  const files = [{ path: "tb.spice", text: "* inverter\nVdd vpwr 0 1.8\nV1 a 0 0.9\nX1 a sense Y vpwr vgnd inv" }];
  const { nodes } = analogNodes(files);
  assert.equal(noiseOutput(nodes, ["sense"]), "sense");
  assert.equal(noiseOutput(nodes, []), "Y");
  assert.equal(sweepSource(files), "V1");
  const ignored = [...inputs, ...supplies].map(name => ({ name }));
  assert.equal(noiseOutput(ignored, []), "");
  assert.equal(noiseOutput([...ignored, { name: "probe" }], []), "probe");
  const bus = analogNodes([{ path: "bus.sp", text: "R1 out_0 out_1 1k" }]);
  assert.equal(noiseOutput(bus.nodes, []), "out_0");
});

test("Pareto axes require finite metrics together on a successful point and follow display order", () => {
  const point = (digital, status = "succeeded") => ({ status, metrics: { digital } });
  const synth = point({ synth_area_um2: 0, instance_count: 23 });
  const full = { total_power_mw: 1, fmax_mhz: 200 };
  const partial = [point(full, "failed"), point({ total_power_mw: 1 }), point({ fmax_mhz: 200 }),
    point({ total_power_mw: Infinity, fmax_mhz: 100 }), { status: "pending" }];
  assert.deepEqual(defaultAxes(partial, digitalAxes), [0, 1]);
  assert.deepEqual(defaultAxes([...partial, synth], digitalAxes), [6, 7]);
  assert.deepEqual(defaultAxes([synth, point({ fmax_mhz: 100, die_area_um2: 20 })], digitalAxes), [1, 2]);
  assert.deepEqual(defaultAxes([synth, point(full)], digitalAxes), [0, 1]);
  assert.deepEqual(defaultAxes([{ status: "succeeded", metrics: { analog_corners: [
    { dc_gain_db: 48, ugbw_hz: 3e6 }] } }], analogAxes), [1, 2]);
});
