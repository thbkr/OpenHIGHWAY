import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { closestSpec, configuredNames, measuredNames, renameSpec, unknownSpecs } = await load("specCheck.ts");
const { ambiguousTops, analogNodes, bridgeNodes, missingNodes, readCircuits, topCells } = await load("netlistNodes.ts");
const { circuitSetting, runFailure } = await load("runFailure.ts");
const { cornerWarnings, failedSpec, warningLabel } = await load("cornerStatus.ts");
const { cosimOutcome } = await load("cosimResult.ts");
const { analogTop, compareCorners, layoutCell, viewTag } = await load("signoffModel.ts");
const { bodeDefault } = await load("overlayModel.ts");
const { findLayouts, layoutSummary } = await load("layoutImports.ts");
const { MockTransport } = await load("transport/mockClient.ts");

const stamp = "2026-06-01T07:08:09Z";
const project = {
  id: "amp", name: "Amp", backend_id: "spice", domain: "analog", pdk: "sky130A", top_module: "amp",
  config: {}, target: { kind: "local" }, macros: [], source_files: ["amp.spice"], sim_files: [], created_at: stamp, updated_at: stamp,
};
const corner = (corner_name, fields = {}) => ({
  corner_name, process: "tt", voltage_v: 1.8, temperature_c: 25, passed: true, custom_specs: {}, ...fields });
const run = (run_id, analog_corners, fields = {}) => ({
  run_id, project_id: "amp", backend_id: "spice", pdk: "sky130A", label: "PVT", started_at: stamp, succeeded: true,
  metrics: { analog_corners, extra: {} }, ...fields });

test("unknown metrics are found among the built-in and the measured ones", () => {
  assert.deepEqual(unknownSpecs("gian_db >= 60, DC_GAIN_DB > 1; tphl <= 1n\nslew > 1", ["tphl", "slew"]),
    [{ name: "gian_db", meant: "dc_gain_db" }]);
  assert.deepEqual(unknownSpecs("tphll <= 1n", ["tphl"]), [{ name: "tphll", meant: "tphl" }]);
  assert.deepEqual(unknownSpecs("xyzzy > 1, xyzzy < 3", []), [{ name: "xyzzy", meant: undefined }]);
  // Nothing to complain about while a name is still being typed.
  for (const text of ["gian", "", undefined, 3]) assert.deepEqual(unknownSpecs(text, []), []);
  assert.equal(closestSpec("gain"), "dc_gain_db");
  assert.equal(renameSpec("a_db >= 1,  Gian_db>=60;\n x < 2", "gian_db", "dc_gain_db"), "a_db >= 1,  dc_gain_db>=60;\n x < 2");
  const names = measuredNames(".meas tran TPHL trig v(a) val=1\n  let slew = 3\nR1 a b 1k");
  assert.ok(names.includes("tphl") && names.includes("slew") && !names.includes("r1"));
  assert.deepEqual(configuredNames({ ...project, analog_setup: { measurements: [{ name: " Tphl " }, { name: "" }] } }), ["tphl"]);
});

test("a pass at a fixed supply is a warning, and a failed corner names its specification", () => {
  const fixed = ["Fixed 1.8V supply ignored corner VDD (1.62V)"];
  assert.equal(warningLabel(fixed), "Warning · Fixed VDD");
  assert.equal(warningLabel(["Fixed supply ignored corner VDD (1.62V)"]), "Warning · Fixed VDD");
  assert.equal(warningLabel([...fixed, "Something else"]), "Warning");
  const corners = [corner("tt"), corner("lo", { warnings: fixed }), corner("hi", { warnings: [] })];
  assert.deepEqual(cornerWarnings(corners), { warnings: ["lo · " + fixed[0]], affected: 1 });
  const bad = corner("ss", { passed: false, failed_specs: ["dc_gain_db: 52.1 < 60", "slew: the measurement failed"] });
  assert.equal(failedSpec(bad, "dc_gain_db"), "dc_gain_db: 52.1 < 60");
  assert.equal(failedSpec(bad, "Slew"), "slew: the measurement failed");
  assert.equal(failedSpec(bad, "gain_db"), undefined);
});

test("a failed run without diagnostics is summed up from its errors and corners", () => {
  const bad = corner("ss", { passed: false });
  const line = { severity: "error", text: "singular matrix", seq: 1, timestamp: stamp };
  const metrics = { analog_corners: [corner("tt"), bad], extra: {} };
  assert.deepEqual(runFailure(run("a", []), false, metrics, []), { broken: false, corners: [bad], total: 2, errors: [] });
  const failed = run("b", [], { succeeded: false });
  assert.deepEqual(runFailure(failed, false, undefined, [line, { ...line, severity: "info" }]),
    { broken: true, corners: [], total: 0, errors: [line] });
  assert.equal(runFailure(failed, true, undefined, [line]), undefined, "cancelled");
  assert.equal(runFailure(run("c", []), false, { analog_corners: [corner("tt")], extra: {} }, [line]), undefined);
  assert.equal(runFailure(undefined, false, undefined, [line]), undefined);
});

test("an unclear circuit leads to the setting that names it", () => {
  const text = "the circuit to simulate is not clear, because there are two";
  assert.equal(circuitSetting({ ...project, domain: "mixed_signal" }, undefined, text).key, "top_cell");
  assert.equal(circuitSetting(project, "The circuit to simulate is not clear").key, "top_module");
  assert.equal(circuitSetting({ ...project, backend_id: "orfs" }, text), undefined);
  assert.equal(circuitSetting(project, "no convergence"), undefined);
  assert.equal(analogTop({ ...project, analog_setup: { top_cell: "ota" } }), "ota");
  assert.equal(analogTop(project), "amp");
  assert.equal(layoutCell({ ...project, analog_setup: { top_cell: "ota" } }, "x/other.gds"), "ota");
});

const netlist = `* bench
.subckt inv a y vdd vss ; W=1
M1 y a vss vss nfet w=1
M2 y a vdd vdd pfet
.ends
.SUBCKT dac4 vin vout
+ vss params: r=1k
Xi vin n0 vdd vss inv
R1 n0 vout {r}
.ends
Xdac in out 0 dac4 r=2k
Vdd vdd 0 1.8
R0 dac_0 out 1k
R1 dac_1 out 1k
Rb q[0] q[1] 1k
B1 fb 0 V=V(out)*2
.control
print sar
.endc
`;

test("circuits and nodes are read from netlists and schematics", () => {
  const files = [{ path: "a/dac.spice", text: netlist }];
  assert.deepEqual(topCells(files), { top: [], inner: ["inv", "dac4"] });
  assert.deepEqual(topCells([{ path: "a.spice", text: ".subckt a x\nX1 x b\n.ends\n.subckt b y\n.ends" }]), { top: ["a"], inner: ["b"] });
  const two = { path: "a.sp", text: ".subckt a x\n.ends\n.subckt b y\n.ends" };
  assert.deepEqual(ambiguousTops([two], false), ["a", "b"]);
  // A testbench runs as it is. With analyses from the project, its devices make it one.
  for (const bench of [".tran 1n 9n", ".control\nrun\n.endc"])
    assert.deepEqual(ambiguousTops([two, { path: "tb.sp", text: bench }], false), []);
  const devices = [two, { path: "tb.sp", text: "R1 a b 1" }];
  assert.deepEqual([false, true].map(analyses => ambiguousTops(devices, analyses).length), [2, 0]);
  assert.deepEqual(ambiguousTops([{ path: "x.sch", text: "" }, { path: "y.sch", text: "" }], false), ["x", "y"]);
  const { nodes, pinsOnly } = analogNodes(files);
  const names = nodes.map(n => n.name);
  assert.equal(pinsOnly, false);
  for (const name of ["in", "out", "vdd", "dac", "dac_0", "q", "q[1]", "fb", "Xdac.n0"]) assert.ok(names.includes(name), name);
  for (const name of ["0", "dac4", "a", "print", "sar", "n0"]) assert.ok(!names.includes(name), name);

  // Nodes inside of subcircuits cannot be bridged under their own name.
  const cell = analogNodes([{ path: "a.sp", text: ".subckt sar vin clk\nR1 vin clk 1\n.ends" }]);
  assert.deepEqual([cell.pinsOnly, cell.nodes.map(n => n.name)], [true, ["vin", "clk"]]);

  const schematic = "C {lab_pin.sym} 0 0 0 0 {name=p1 lab=VOUT}\nN 0 0 1 1 {lab=dac[1:0]}\nN 0 0 1 1 {lab=#net1}";
  const drawn = analogNodes([{ path: "tb.sch", text: schematic }]).nodes.map(n => n.name);
  assert.deepEqual(drawn, ["dac", "VOUT", "dac[0]", "dac[1]"]);
  assert.deepEqual(topCells([{ path: "tb.sch", text: "C {lib/ota.sym} 0 0 0 0 {}" }, { path: "lib/ota.sch", text: "" }]),
    { top: ["tb"], inner: ["ota"] });
});

test("bus bits are named as the backend connects them", () => {
  const files = [{ path: "a/dac.spice", text: netlist }], circuit = { files, complete: true };
  assert.deepEqual(bridgeNodes(files, "dac", 2), ["dac_0", "dac_1"]);
  assert.deepEqual(bridgeNodes(files, "q", 2), ["q[0]", "q[1]"]);
  assert.deepEqual(bridgeNodes(files, "out", 1), ["out"]);
  assert.deepEqual(missingNodes(circuit, "dac", 4), ["dac_2", "dac_3"]);
  assert.deepEqual(missingNodes(circuit, "OUT", 1), []);
  assert.deepEqual(missingNodes(circuit, "nope", 1), ["nope"]);
  // Not certain without every included file, and never inside of an instance.
  assert.deepEqual(missingNodes({ ...circuit, complete: false }, "nope", 1), []);
  assert.deepEqual(missingNodes(circuit, "xdac.n7", 1), []);
});

test("included files are read once, and unreadable ones make the result incomplete", async () => {
  const files = {
    "a/tb.spice": '.include "../lib/ota.spice"\n.inc ota2.sp\nR1 a b 1', "lib/ota.spice": ".include ../a/tb.spice\n.subckt ota x\n.ends", "a/ota2.sp": "*",
  };
  const reads = [];
  const client = { async readWorkspaceFile(path) {
    reads.push(path);
    if (!(path in files)) throw new Error("missing");
    return { path, content: files[path] };
  } };
  const all = await readCircuits(client, ["a/tb.spice", "rtl/top.v"]);
  assert.deepEqual([all.complete, reads], [true, ["a/tb.spice", "lib/ota.spice", "a/ota2.sp"]]);
  files["a/tb.spice"] += "\n.include $PDK/all.spice";
  assert.equal((await readCircuits(client, ["a/tb.spice"])).complete, false);
  assert.equal((await readCircuits(client, ["gone.sp"])).complete, false);
});

test("a co-simulation with warnings is no plain success", () => {
  const result = { succeeded: true, engine: "e", duration_ms: 1 };
  assert.deepEqual(cosimOutcome(result), { warnings: [], tone: "green", text: "Succeeded" });
  const drives = "The port 'dac' drives nothing: the circuit has no node dac_0.";
  const { tone, text, warnings } = cosimOutcome({ ...result, warnings: ["Slow", drives] });
  assert.deepEqual([tone, text], ["amber", "Completed with warnings"]);
  assert.deepEqual(warnings, [{ text: drives, unconnected: true }, { text: "Slow", unconnected: false }]);
  assert.equal(cosimOutcome({ ...result, succeeded: false, warnings: [drives] }).tone, "red");
});

test("runs are compared by their own measurements and labelled by their view", () => {
  const before = run("a", [corner("tt", { custom_specs: { tphl: 1e-10, only_pre: 2 } })], { sim_view: "schematic" });
  const after = run("b", [corner("tt", { custom_specs: { tphl: 1.5e-10 } })], { sim_view: "post_layout_pex" });
  const { pre, post, rows } = compareCorners([before, after]);
  assert.deepEqual([pre, post].map(viewTag), ["[Schematic]", "[Post-Layout PEX]"]);
  // The usual metrics of an amplifier would all be blank here.
  assert.deepEqual(rows[0].values.map(v => [v.key, v.delta && Math.round(v.delta), v.custom]), [["only_pre", null, true], ["tphl", 50, true]]);
  // Older records only have the view among their metrics, and a digital run has none.
  const legacy = { ...after, sim_view: undefined, metrics: { ...after.metrics, extra: { sim_view: "post_layout_pex" } } };
  assert.equal(viewTag(legacy), "[Post-Layout PEX]");
  assert.equal(viewTag(run("c", [], { backend_id: "orfs", sim_view: "schematic" })), "");
  assert.equal(viewTag(run("d", [])), "");
});

test("the Bode view starts with an output voltage", () => {
  const id = (...names) => names.map(name => "ac1.db(" + name + ")");
  assert.equal(bodeDefault(project, id("i(l1)", "v(in)", "v(tb_out)")), id("v(tb_out)")[0]);
  assert.equal(bodeDefault(project, id("i(l1)", "v(in)", "v(outn)", "v(VOUT)")), id("v(VOUT)")[0]);
  assert.equal(bodeDefault(project, id("i(l1)", "v(net_out)", "v(x)")), id("v(net_out)")[0]);
  assert.equal(bodeDefault(project, id("i(l1)", "l1#branch", "v(x)")), id("v(x)")[0]);
  assert.equal(bodeDefault(project, id("i(l1)")), id("i(l1)")[0]);
  const setup = { ...project, analog_setup: { analyses: [{ kind: "ac", output_node: "sense" }] } };
  assert.equal(bodeDefault(setup, id("v(out)", "v(sense)")), id("v(sense)")[0]);
});

test("layouts of a new project are listed with their folder", async () => {
  const list = async dir => {
    if (dir !== "ip") throw new Error("missing");
    return [["ip/a.GDS", false], ["ip/b.mag", false], ["ip/a.lef", false], ["ip/old.gds", true]].map(([path, is_dir]) => ({ path, is_dir }));
  };
  const found = await findLayouts(["ip", "c.gds", "top.v", "typo", "/home/me/chip"], list);
  assert.deepEqual(found, { layouts: ["c.gds", "ip/a.GDS", "ip/b.mag"], unread: ["/home/me/chip"] });
  assert.deepEqual(layoutSummary(found, "mixed_signal", true).files[1], { path: "ip/a.GDS", name: "a.GDS", folder: "macros/" });
  const single = layoutSummary({ layouts: ["c.gds"], unread: [] }, "analog", true);
  assert.equal(single.files[0].folder, "sources/analog/");
  assert.match(single.notes.join(" "), /becomes the layout/);
  assert.doesNotMatch(layoutSummary(found, "digital", true).notes.join(" "), /PEX/);
});

test("the offline transport restores checks and co-simulations, and suggests metrics", async () => {
  const client = new MockTransport();
  assert.equal(await client.getAnalogVerify("amp"), null);
  assert.equal(await client.getMixedSignalCosim("amp"), null);
  const verify = await client.runAnalogVerify({ project, layout_path: "layouts/opamp_top.gds", run_drc: true, run_lvs: true });
  assert.deepEqual(await client.getAnalogVerify("amp"), verify);
  assert.equal(await client.getAnalogVerify("other"), null);
  const source = "amp.spice";
  await client.writeWorkspaceFile(source, ".subckt amp a\n.ends\n.meas tran tphl trig v(a) val=1");
  const design = { ...project, source_files: [source], config: { specs: "gian_db >= 60, tphl < 1" } };
  const { ready, issues } = await client.preflightProject({ project: design });
  assert.equal(ready, false);
  assert.deepEqual(issues.map(i => i.code), ["unknown_spec"]);
  assert.deepEqual(issues[0].quick_fix.action, { kind: "set_config", key: "specs", value: "dc_gain_db >= 60, tphl < 1" });
  await client.writeWorkspaceFile("pll.gds", "GDS");
  const create = domain => client.createProject({ name: "New " + domain, destination_dir: domain, domain, backend_id: "spice",
    pdk: "sky130A", target: { kind: "local" }, import_paths: ["pll.gds"], copy_sources: true });
  assert.equal((await create("mixed_signal")).project.analog_setup.layout_path, "mixed_signal/macros/pll.gds");
  assert.equal((await create("analog")).project.analog_setup.layout_path, "analog/sources/analog/pll.gds");
});
