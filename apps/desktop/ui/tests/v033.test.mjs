import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { projects } = await vite.ssrLoadModule("/src/demo.ts");
const create = { name: "New Core", destination_dir: "designs/new", backend_id: "orfs", domain: "digital", pdk: "sky130hd" };

test("v0.3.3 HTTP and IPC names, argument envelopes and encoded path segments", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([path, method, body]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const projectId = "chip/a", runId = "run #2";
  const inspect = { project: projects[0] }, extract = { ...inspect, odb_path: "2_floorplan.odb" };
  for (const [name, params, path, body, command, args] of [
    ["createProject", [create], "project/create", create, "create_project", { req: create }],
    ["getRunLogs", [projectId, runId], "runs/chip%2Fa/run%20%232/logs", undefined, "get_run_logs", { projectId, runId }],
    ["inspectTestbenches", [inspect], "sim/inspect", inspect, "inspect_testbenches", { req: inspect }],
    ["getNetlistSummary", [projectId], "project/chip%2Fa/netlist", undefined, "get_netlist_summary", { projectId }],
    ["extractOdbDef", [extract], "viz/extract-odb", extract, "extract_odb_def", { req: extract }],
  ]) {
    await http[name](...params);
    assert.deepEqual(calls.pop(), ["/api/" + path, body ? "POST" : "GET", JSON.stringify(body)]);
    await ipc[name](...params);
    assert.deepEqual(calls.pop(), [command, args]);
  }
});

test("mock project imports, package order, constraints, testbench inspection and standalone override", async () => {
  const client = await createClient();
  for (const [path, text] of Object.entries({
    "core.sv": "module core(input clk); child inst(); endmodule",
    "child.sv": "module child; endmodule",
    "types_pkg.sv": "package types; endpackage",
    "other.sv": "module other; endmodule",
    "constraints.sdc": "create_clock",
    "scoreboard.sv": "module scoreboard; endmodule",
    "tb_core.sv": 'module tb_core; core dut(); scoreboard sb(); initial if ($test$plusargs("TRACE")) $dumpvars; endmodule',
    "old/tb_core.sv": "module old_tb; core dut(); endmodule",
  })) await client.writeWorkspaceFile("ip/" + path, text, true);
  const opened = await client.createProject({ ...create, import_paths: ["ip"] });
  const { project, path, runs } = opened;
  assert.equal(path, "designs/new/new_core.ohw");
  assert.equal(project.top_module, "core");
  assert.equal(project.config.clock_port, "clk");
  assert.match(project.config.custom_sdc_file, /constraints\/constraints.sdc$/);
  assert.ok(project.source_files[0].endsWith("types_pkg.sv"));
  assert.equal(project.sim_files.length, 3);
  assert.equal(runs.length, 0);
  assert.notEqual(project.id, projects[0].id);
  assert.deepEqual(await client.openProject(path), opened);
  assert.equal((await client.getNetlistSummary(project.id)).total_instances, 0);
  const { testbenches } = await client.inspectTestbenches({ project });
  const tb = testbenches.find(t => t.path === "designs/new/sim/tb_core.sv");
  assert.equal(tb.target_dut, "core");
  assert.ok(tb.has_dumpfile);
  assert.deepEqual(tb.detected_plusargs, ["TRACE"]);
  assert.deepEqual(tb.recommended_sources.map(p => p.split("/").pop()), ["types_pkg.sv", "core.sv", "child.sv"]);
  assert.deepEqual(tb.recommended_helpers, ["designs/new/sim/scoreboard.sv"]);
  assert.ok(testbenches.at(-1).is_legacy);
  const result = await client.runRtlSim({ project, simulator: "auto", testbench_file: "sim/legacy/tb_counter.v",
    source_files_override: [], extra_sources: [] });
  assert.equal(result.simulator_used, "iverilog");
  await assert.rejects(client.createProject({ ...create, destination_dir: "../outside" }));
});

test("mock run history, synthesis summary, sibling DEF and ODB-only checkpoints", async () => {
  const client = await createClient(), project = projects[0];
  const [run] = await client.listRuns(project.id);
  assert.ok((await client.getRunLogs(project.id, run.run_id)).length);
  assert.deepEqual(await client.getRunLogs(project.id, "missing"), []);
  const summary = await client.getNetlistSummary(project.id);
  assert.equal(summary.total_instances, summary.sequential_count + summary.combinational_count);
  assert.ok(summary.cell_types.length && summary.modules.length && summary.ports.length);
  const [synth, floor, place] = await client.listCheckpoints(project.id);
  const extract = cp => client.extractOdbDef({ project, odb_path: cp.odb_path });
  await assert.rejects(extract(synth));
  assert.equal((await extract(place)).def_path, place.def_path);
  const { def_path } = await extract(floor);
  assert.match(def_path, /odb-cache\/2_floorplan.def$/);
  assert.equal((await client.describeLayout(def_path)).document_id, def_path);
});

test("mock synthesis-only history reopens with all streamed lines after cleaning", async t => {
  globalThis.window = { setTimeout: fn => setTimeout(fn, 0), clearTimeout };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  const { path, project } = await client.createProject({ ...create, import_paths: ["apps/desktop/ui/examples/rtl/counter.v"] });
  const lines = [];
  const finished = new Promise(resolve => client.subscribeEvents(event => {
    if (event.event === "log_batch") lines.push(...event.lines);
    if (event.event === "run_finished") resolve();
  }));
  const id = await client.runFlow(project, "synth");
  await finished;
  await client.cleanProjectWork(project.id, true);
  const { runs } = await client.openProject(path);
  const { digital } = runs[0].metrics;
  assert.ok(digital.synth_area_um2 && digital.instance_count && digital.sequential_count);
  assert.equal(digital.die_area_um2, undefined);
  assert.equal(runs[0].run_id, id);
  assert.ok(lines.length > 1);
  assert.deepEqual(await client.getRunLogs(project.id, id), lines);
});
