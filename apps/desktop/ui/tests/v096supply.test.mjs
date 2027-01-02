import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { nominalSupply } = await load("supplyVoltage.ts");
const { cosimInputs, cosimSetup } = await load("cosimResult.ts");
const { initialAxis } = await load("Sweep.tsx");

const nominal = [["sky130hd", 1.8], ["sky130A", 1.8], ["ihp-sg13g2", 1.2], ["gf180", 3.3], ["gf180mcuD", 3.3],
  ["asap7", .7], ["nangate45", 1.1]];
const project = (pdk, more) => ({ id: "chip", backend_id: "orfs", pdk, source_files: [], config: {}, ...more });

test("every supported PDK has the nominal supply of the backend", () => {
  for (const [pdk, volts] of [...nominal, [" IHP-SG13G2 ", 1.2], ["sg13g2", 1.2], ["freepdk45", 1.1], ["my_pdk", 1.8]])
    assert.equal(nominalSupply(pdk), volts, pdk);
});

test("Co-Sim starts with the supply of the PDK and leaves the saved setup alone", () => {
  for (const [pdk, volts] of nominal) {
    const chip = project(pdk, { cosim_setup: { vdd_v: null, digital_top: "adc" } });
    assert.equal(cosimSetup(chip).vdd_v, volts, pdk);
    assert.equal(cosimInputs(chip).vdd_v, volts, pdk);
    assert.equal(chip.cosim_setup.vdd_v, null);
    assert.equal(cosimSetup(project(pdk)).vdd_v, volts, pdk);
  }
});

test("Co-Sim reads the SPICE supply as the backend does", () => {
  const chip = vdd_v => project("ihp-sg13g2", { backend_configs: { spice: { vdd_v } } });
  for (const [setting, volts] of [[1.5, 1.5], [" 1.5 ", 1.5], ["", 1.2], [" ", 1.2], [null, 1.2], ["x", 1.2], [0, 1.2],
    [-1, 1.2], [101, 1.2], [true, 1.2]])
    assert.equal(cosimSetup(chip(setting)).vdd_v, volts, JSON.stringify(setting));
  // Its own setting counts, even an empty one, and not one that the digital backend still has.
  assert.equal(cosimSetup({ ...chip(""), config: { vdd_v: 1.7 } }).vdd_v, 1.2);
  assert.equal(cosimSetup(project("ihp-sg13g2", { config: { vdd_v: 1.7 } })).vdd_v, 1.7);
  assert.equal(cosimSetup({ ...chip(1.5), cosim_setup: { vdd_v: 3.3 } }).vdd_v, 3.3);
});

test("supply sweeps are around the same supply", () => {
  const field = { key: "vdd_v", default_value: null, field_type: { type: "float", min: .5, max: 5, step: .1 } };
  for (const [pdk, volts] of nominal) assert.equal(Number(initialAxis(field, {}, false, pdk).split(",")[2]), volts, pdk);
  assert.equal(initialAxis(field, { vdd_v: "" }, false, "ihp-sg13g2"), "1.08, 1.14, 1.2, 1.26, 1.32");
});
