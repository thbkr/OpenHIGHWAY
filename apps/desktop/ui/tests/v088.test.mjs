import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { createBackendSwitcher } = await load("backendSwitch.ts");
const { configFix, boundsConflicts } = await load("floorplan.ts");
const { overlayDefault } = await load("overlayModel.ts");
const { runInputs } = await load("runSnapshots.ts");

const backend = id => ({ id, supported_pdks: [id === "orfs" ? "sky130hd" : "sky130A"] });
const switchAfterReload = (project, id) => createBackendSwitcher()(
  JSON.parse(JSON.stringify(project)), backend(id), message => {
    assert.doesNotMatch(message, /until.*reload/i);
    return true;
  });

test("saved backend settings survive reopening each time, including a digital translation", () => {
  const start = { id: "chip", backend_id: "orfs", pdk: "sky130hd", config: { clock_period_ns: 7, place_density: .6 } };
  const analog = switchAfterReload(start, "spice");
  assert.deepEqual(analog.config, {});
  analog.config = { output_node: "sense", corners: "ss tt" };
  const digital = switchAfterReload(analog, "orfs");
  assert.deepEqual(runInputs(digital), runInputs(start));
  const libre = switchAfterReload(digital, "librelane");
  assert.deepEqual(libre.config, { CLOCK_PERIOD: 7 });
  libre.config = { CLOCK_PERIOD: 8, extra_json: { RUN_DRC: true } };
  const back = switchAfterReload(libre, "orfs");
  assert.deepEqual(back.config, { clock_period_ns: 8, place_density: .6 });
  assert.deepEqual(switchAfterReload(back, "spice").config, analog.config);
  assert.deepEqual(switchAfterReload(back, "librelane").config, libre.config);
  assert.equal(start.backend_configs, undefined);
});

test("reopening an earlier version of the same project cannot restore discarded settings", () => {
  const change = createBackendSwitcher();
  const project = { id: "chip", backend_id: "spice", pdk: "sky130A", config: { output_node: "discard" } };
  const digital = change(project, backend("orfs"), () => true);
  assert.deepEqual(change({ ...digital, backend_configs: undefined }, backend("spice"), assert.fail).config, {});
});

test("DC overlay prefers the selected output, then usual outputs, then another voltage", () => {
  const signals = ["in", "vdd", "probe", "vout", "sense"].map(name =>
    ({ name: "v(" + name + ")", id: "dc1.v(" + name + ")", kind: "voltage", domain: "analog", scope: "dc1" }));
  const pick = (analog_setup, traces = signals) => overlayDefault({ config: {}, analog_setup }, "dc", traces);
  assert.equal(pick({ output_node: "V(SENSE)" }), "dc1.v(sense)");
  assert.equal(pick({ analyses: [{ kind: "ac", output_node: "sense" }] }), "dc1.v(sense)");
  assert.equal(pick({}), "dc1.v(vout)");
  assert.equal(pick({}, signals.slice(0, 3)), "dc1.v(probe)");
  const internal = { ...signals[2], name: "v(x.n1)", id: "dc1.v(x.n1)" };
  assert.equal(pick({}, [signals[0], internal]), internal.id);
});

for (const [backend_id, die, core, utilization] of [
  ["orfs", "die_area", "core_area", "core_utilization"], ["librelane", "DIE_AREA", "CORE_AREA", "FP_CORE_UTIL"],
]) test(backend_id + " area fixes resize the old core, preserve placements and honor explicit insets", () => {
  const floorplan = { macro_placements: [{ instance_name: "u_dac" }], io_pin_groups: [],
    die_area_um: [0, 0, 60, 60], core_area_um: [5, 5, 55, 55] };
  const start = { backend_id, floorplan, config: { [utilization]: 40, [core]: "5 5 55 55", other: true } };
  const fixed = configFix(start, die, "0 0 150 150");
  assert.deepEqual(fixed.config, { [die]: "0 0 150 150", [core]: "7.5 7.5 142.5 142.5", other: true });
  assert.deepEqual(fixed.floorplan, { ...floorplan, die_area_um: [0, 0, 150, 150], core_area_um: [7.5, 7.5, 142.5, 142.5] });
  const inset = configFix(fixed, core, [10, 10, 140, 140]);
  assert.deepEqual(boundsConflicts(inset), []);
  assert.equal(inset.config[core], "10 10 140 140");
  assert.deepEqual(inset.floorplan.core_area_um, [10, 10, 140, 140]);
  assert.throws(() => configFix(fixed, core, "0 0 500 500"));
  assert.throws(() => configFix(start, die, "invalid"));
  assert.equal(start.config[utilization], 40);
});
