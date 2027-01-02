import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { analogNodes, circuitSources, noiseOutput, sweepSource } = await vite.ssrLoadModule("/src/netlistNodes.ts");

const amp = ports => ({ path: "amp.spice", text: `.subckt amp ${ports}\nVbias bias 0 1\n.ends amp` });

test("a bare amplifier exposes only the unprefixed ADE sources and nodes", () => {
  for (const [ports, supply] of [
    ["inp inn out", false],
    ["inp inn out vdd vss", true],
    ["VOUT VIN_N VIN_P\n+ AVDD AGND params: gain=10", true],
    ["in+ in- output vpwr vgnd", true],
    ["plus minus vo vee", false],
  ]) {
    const files = [amp(ports)];
    assert.deepEqual(circuitSources(files), supply ? ["Vin", "Vsupply"] : ["Vin"]);
    assert.equal(sweepSource(files), "Vin");
    const { nodes, pinsOnly } = analogNodes(files);
    assert.equal(pinsOnly, false);
    assert.deepEqual(nodes.map(n => n.name), supply ? ["out", "inp", "inn", "vdd"] : ["out", "inp", "inn"]);
    assert.equal(noiseOutput(nodes, []), "out");
  }
});

test("co-simulation still sees the original subcircuit pins without an ADE testbench", () => {
  const { nodes, pinsOnly } = analogNodes([amp("vp vn vo avdd avss")], "cosim");
  assert.equal(pinsOnly, true);
  assert.deepEqual(nodes.map(n => n.name), ["vp", "vn", "vo", "avdd", "avss"]);
});

test("an amplifier inside a user testbench keeps the real sources and nodes", () => {
  for (const [device, sources, sweep] of [
    ["Vdrive sig 0 1", ["Vdrive"], "Vdrive"],
    ["Iload sig 0 1m", ["Iload"], ""],
    ["Rload sig 0 1k", [], ""],
    ["X1 sig 0 sense rail 0 amp", [], ""],
  ]) {
    const files = [amp("inp inn out vdd vss"), { path: "tb.cir", text: device }];
    assert.deepEqual(circuitSources(files), sources);
    assert.equal(sweepSource(files), sweep);
    assert.ok(!analogNodes(files).nodes.some(n => ["out", "inp", "inn", "vdd"].includes(n.name)));
  }
});

test("control scripts, ambiguous tops and unsupported ports do not imply an ADE testbench", () => {
  for (const files of [
    [amp("vp vn vo"), { path: "tb.sp", text: ".control\nrun\n.endc" }],
    [amp("vp vn vo"), { path: "tb.sp", text: ".tran 1n 10n" }],
    [amp("vp vn vo"), { path: "other.sp", text: ".subckt other a b\n.ends" }],
    [amp("vp vo")], [amp("vp vn vo bias")], [amp("vp vn vo vout")], [amp("vp vip vn vo")],
  ]) {
    assert.deepEqual(circuitSources(files), []);
    assert.equal(sweepSource(files), "");
    assert.equal(analogNodes(files).pinsOnly, true);
  }
});
