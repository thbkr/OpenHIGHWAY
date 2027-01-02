import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path + ".ts");
const { MockTransport, projects: [project] } = await load("transport/mockClient");
const { scanProjectTop } = await load("rtlTools");
const { availableInstances, edges } = await load("floorplan");
const { importRtlPorts, onEdge } = await load("padringModel");

const ports = [
  { name: "clk", direction: "input", width: 1 },
  { name: "reset", direction: "input", width: 1 },
  { name: "data", direction: "output", width: 4 },
  { name: "gpio", direction: "inout", width: 2 },
];

test("both scans identify the top's ports and direct instances in declaration order", async () => {
  const client = new MockTransport();
  await client.writeWorkspaceFile("chip.sv", `
    module child(input other); ram nested(); endmodule
    module chip #(parameter W=4)(input clk, reset, output [W-1:0] data, inout [1:0] gpio);
      // ram false_match();
      child u_child(clk);
      ram #(.W(W)) u_ram(.clk(clk));
      ota u_ota();
      ram u_backup(.clk(clk));
    endmodule`);
  const chip = { ...project, top_module: "chip", source_files: ["chip.sv"] };
  for (const report of [await client.scanRtlProject({ paths: chip.source_files }), await scanProjectTop(client, chip)]) {
    assert.deepEqual(report.top_ports, ports);
    assert.equal(report.estimated_io_pins, 8);
    const placed = [{ instance_name: "u_ram" }];
    assert.deepEqual(availableInstances("ram", report.macro_instances, placed), ["u_backup"]);
    assert.deepEqual(availableInstances("ram", report.macro_instances, placed, 0), ["u_ram", "u_backup"]);
    assert.deepEqual(availableInstances("ota", report.macro_instances, placed), ["u_ota"]);
    assert.deepEqual(availableInstances("RAM", report.macro_instances, placed), []);
  }
  await assert.rejects(scanProjectTop(client, { ...chip, top_module: "absent" }), /instead of absent/);
  assert.deepEqual((await scanProjectTop(client, { ...chip, top_module: "child" })).macro_instances,
    [{ module_name: "ram", instance_name: "nested" }]);
});

test("pad import preserves manual mappings, appends unique names and balances by edge", () => {
  const manual = Object.freeze({ edge: "north", order: 3, role: "analog_io", signal_name: "gpio[0]",
    instance_name: "u_pad_2", cell_name: "custom", bondpad: false });
  const pads = importRtlPorts([manual], ports);
  assert.equal(pads[0], manual);
  assert.equal(pads.length, 12);
  assert.equal(new Set(pads.map(p => p.instance_name)).size, 12);
  assert.deepEqual(pads.slice(1, 5).map(p => p.role), ["vdd_core", "vss_core", "vdd_io", "vss_io"]);
  assert.deepEqual(pads.slice(5).map(p => p.signal_name), ["clk", "reset", "data[0]", "data[1]", "data[2]", "data[3]", "gpio[1]"]);
  assert.deepEqual(pads.slice(5).map(p => p.role), ["digital_in", "digital_in", ...Array(4).fill("digital_out"), "digital_inout"]);
  for (const edge of edges)
    assert.deepEqual(onEdge(pads, edge).map(p => p.order), edge === "north" ? [3, 4, 5] : [0, 1, 2]);
  assert.deepEqual(importRtlPorts(pads, ports), pads);
  assert.equal(importRtlPorts([pads[1]], ports).length, 9);
});

test("invalid and oversized ports cannot leave a partial import", () => {
  const pads = Object.freeze([]);
  for (const width of [0, -1, 1.5, Infinity, 1024, 2 ** 32])
    assert.throws(() => importRtlPorts(pads, [...ports, { name: "huge", direction: "input", width }]));
  assert.throws(() => importRtlPorts(pads, []), /No RTL ports/);
  assert.throws(() => importRtlPorts(pads, [{ name: "a", direction: "unknown" }]), /Invalid RTL/);
  assert.equal(importRtlPorts(pads, [{ name: "scalar", direction: "input" }]).at(-1).signal_name, "scalar");
});

test("mock .ohw stores the full co-simulation setup and preserves empty lists and null thresholds", async () => {
  const client = new MockTransport();
  const cosim_setup = { digital_top: "chip", digital_sources: ["pkg.sv", "chip.v"], analog_netlist: "amp.sch",
    bridges: [{ name: "clk", analog_node: "sense", direction: "analog_to_digital", bit_width: 1, vdd_v: 1.2 },
      { name: "data", analog_node: "dac", direction: "digital_to_analog", bit_width: 4 }],
    vdd_v: 1.8, v_il_v: 0, v_ih_v: 1.4, t_rise_ns: .03, t_fall_ns: .07, tran_step_ns: .01, tran_stop_ns: 200, corner: "ss" };
  const { path } = await client.saveProjectAs("mixed", { ...project, domain: "mixed_signal", cosim_setup });
  assert.equal(path, "mixed.ohw");
  assert.deepEqual(JSON.parse((await client.readWorkspaceFile(path)).content).project.cosim_setup, cosim_setup);
  const opened = await client.openProject(path);
  assert.deepEqual(opened.project.cosim_setup, cosim_setup);
  const cleared = { ...cosim_setup, v_il_v: null, digital_sources: [], bridges: [] };
  await client.saveProject(path, { ...opened.project, cosim_setup: cleared });
  assert.deepEqual((await client.openProject(path)).project.cosim_setup, cleared);
  assert.equal((await client.openProject("counter.ohw")).project.cosim_setup, undefined);
});
