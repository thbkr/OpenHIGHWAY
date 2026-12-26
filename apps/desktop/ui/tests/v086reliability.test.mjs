import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { hydrateStages } = await load("flowHistory");
const { topModuleError } = await load("hdl");
const { hasMeasurements, measuredCorners } = await load("cornerStatus");
const { applyBounds, configValue } = await load("floorplan");
const { circuitSources, analogNodes } = await load("netlistNodes");
const { initialSignals } = await load("waveformModel");
const { missingOutputs } = await load("cosimResult");
const { digitalAxes, frontier } = await load("pareto");

test("restored PVT stages keep missed limits and supply warnings even after a successful exit", () => {
  const nodes = ["netlist", "sim_tt", "sim_ss", "sim_ff", "summarize"].map(id => ({ id, status: "pending" }));
  const run = { succeeded: true, label: "PVT", metrics: { analog_corners: [
    { corner_name: "tt", passed: true }, { corner_name: "ss", passed: false },
    { corner_name: "ff", passed: true, warnings: ["Fixed supply"] },
  ] } };
  assert.deepEqual(hydrateStages(nodes, [], run).map(n => n.status),
    ["succeeded", "succeeded", "succeeded_with_warnings", "succeeded_with_warnings", "succeeded_with_warnings"]);
  assert.equal(hydrateStages(nodes, [], { ...run, succeeded: false,
    metrics: { ...run.metrics, extra: { failed_node_id: "sim_ss" } } })[2].status, "failed");
});

test("only analog or SPICE flows can leave the top module blank", () => {
  assert.equal(topModuleError("", { domain: "analog" }), "");
  assert.equal(topModuleError("  ", { backend_id: "spice", domain: "mixed_signal" }), "");
  assert.match(topModuleError("", { domain: "digital", backend_id: "orfs" }), /required/);
});

test("coverage counts finite measurements including zero but excludes corner conditions", () => {
  const conditions = { temperature_c: 25, voltage_v: 1.8, custom_specs: {} };
  const corners = [conditions, { ugbw_hz: 0, custom_specs: { delay: 0 } }, { ugbw_hz: null, custom_specs: { delay: 2 } }];
  assert.deepEqual(corners.map(hasMeasurements), [false, true, true]);
  assert.equal(measuredCorners(corners, "ugbw_hz"), 1);
  assert.equal(measuredCorners(corners, "delay"), 2);
});

test("die area inherits the floorplan without creating an override and respects explicit values", () => {
  for (const [backend_id, key] of [["orfs", "die_area"], ["librelane", "DIE_AREA"]]) {
    const next = applyBounds({ backend_id, config: {} }, [0, 0, 240, 160], [5, 5, 230, 150]);
    assert.equal(configValue(next, key), "0 0 240 160");
    assert.deepEqual(next.config, {});
    assert.equal(configValue({ ...next, config: { [key]: "0 0 300 300" } }, key), "0 0 300 300");
  }
});

test("DC source suggestions exclude subcircuits, control scripts and comments", () => {
  const files = [{ path: "test.cir", text: [
    "* Vin fake 0 1", ".subckt child a b", "Vhidden a b 1", ".ends", "Iload out 0 10u",
    "VDD supply 0 1.8", ".control", "Vother out 0 1", ".endc", "vdd supply 0 1.8",
  ].join("\n") }];
  assert.deepEqual(circuitSources(files), ["Iload", "VDD"]);
  assert.deepEqual(analogNodes(files).nodes.map(n => n.name), ["out", "supply"]);
});

test("Co-Sim selects ports and voltages before internal currents and recognizes bus bits", () => {
  const signal = (name, domain, kind) => ({ id: name, scope: "cosim", name, domain, kind });
  const signals = [
    ...Array.from({ length: 10 }, (_, i) => signal("i(v" + i + ")", "analog", "current")),
    ...["clk", "result", "done", "dac_0", "dac_1", "dac_2"].map(name => signal(name, "digital", "wire")),
    signal("v(out)", "analog", "voltage"),
  ];
  assert.deepEqual(initialSignals(signals, "cosim").ids, ["clk", "dac_0", "dac_1", "dac_2", "result", "done", "v(out)"]);
  const ports = ["dac", "result", "done", "missing"].map(name => ({ name, direction: "output" }));
  ports.push({ name: "clk", direction: "input" });
  assert.deepEqual(missingOutputs(ports, ["v(dig2_dac_0)", "dig_result[7:0]", "done"]), ["missing"]);
});

test("synthesis objectives minimize cell area and instance count without post-route metrics", () => {
  const axes = digitalAxes.filter(a => /Synth Area|Instances/.test(a.label));
  assert.equal(axes.length, 2);
  const points = [[1, 3], [2, 4], [3, 2]].map(([synth_area_um2, instance_count], index) =>
    ({ index, status: "succeeded", metrics: { digital: { synth_area_um2, instance_count } } }));
  assert.deepEqual([...frontier(points, axes)], [0, 2]);
});
