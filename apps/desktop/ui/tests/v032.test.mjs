import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { projects } = await vite.ssrLoadModule("/src/demo.ts");
const { matchesPreset, measurement, rulerPoint } = await vite.ssrLoadModule("/src/layoutTools.ts");

test("seven HTTP routes, Tauri commands, clean defaults and native multi-selection", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([path, method, body]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => {
    calls.push([cmd, args]);
    return ["a", "b"];
  } } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const projectId = "id/with #";
  const base = "/api/project/" + encodeURIComponent(projectId);
  const scan = { paths: ["rtl"] }, file = { path: "design.f" };
  const batch = { source_paths: ["a.v", "b.sv"], target_dir: "rtl" };
  const check = { project: projects[0] };
  for (const [name, inputs, path, body, command, args] of [
    ["getDesignReport", [projectId], base + "/report", undefined, "get_design_report", { projectId }],
    ["scanRtlProject", [scan], "/api/rtl/scan", scan, "scan_rtl_project", { req: scan }],
    ["importFilelist", [file], "/api/rtl/import-filelist", file, "import_filelist", { req: file }],
    ["importFilesToWorkspace", [batch], "/api/files/import", batch, "import_files_to_workspace", { req: batch }],
    ["preflightProject", [check], "/api/project/preflight", check, "preflight_project", { req: check }],
    ["cleanProjectWork", [projectId], base + "/clean?keep_history=true", undefined, "clean_project_work", { projectId, keepHistory: true }],
    ["cleanProjectWork", [projectId, false], base + "/clean?keep_history=false", undefined, "clean_project_work", { projectId, keepHistory: false }],
    ["revealInFileManager", [""], "/api/files/reveal", { path: "" }, "reveal_in_file_manager", { path: "" }],
  ]) {
    await http[name](...inputs);
    assert.deepEqual(calls.pop(), [path, name === "getDesignReport" ? "GET" : "POST", JSON.stringify(body)]);
    await ipc[name](...inputs);
    assert.deepEqual(calls.pop(), [command, args]);
  }
  for (const directory of [true, false]) {
    assert.deepEqual(await ipc.pickImportPaths(directory), ["a", "b"]);
    const [cmd, { options }] = calls.pop();
    assert.equal(cmd, "plugin:dialog|open");
    assert.equal(options.multiple, true);
    assert.equal(options.directory, directory);
  }
});

test("scoped RTL detection, package order, hierarchy, parameters and preflight fixes", async () => {
  const client = await createClient();
  for (const [path, source] of Object.entries({
    "child.sv": "module child(input clk); endmodule",
    "chip.sv": "module chip #(parameter int W=256)(input i_clk, output [W-1:0] q); child u1(i_clk); endmodule",
    "types.sv": "package types; endpackage",
    "helper.sv": "assert property (x);",
    "driver.v": "module driver; initial $finish; endmodule",
    "target/foo.v": "module foo; endmodule",
  })) await client.writeWorkspaceFile("test/" + path, source, true);
  const report = await client.scanRtlProject({ paths: ["test"] });
  assert.deepEqual(report.rtl_files, ["test/types.sv", "test/child.sv", "test/chip.sv"]);
  assert.deepEqual(report.sim_helper_files, ["test/helper.sv"]);
  assert.deepEqual(report.testbench_files, ["test/driver.v"]);
  assert.deepEqual(report.detected_modules, ["child", "chip"]);
  assert.equal(report.suggested_top_module, "chip");
  assert.equal(report.suggested_clock_port, "i_clk");
  assert.equal(report.estimated_io_pins, 257);
  assert.deepEqual(report.top_parameters, [{ name: "W", default_value: "256" }]);
  const project = { ...projects[0], top_module: "chip", config: {},
    source_files: ["test/chip.sv", "test/types.sv", "test/helper.sv", "missing.sv"] };
  const { issues, ready } = await client.preflightProject({ project });
  assert.equal(ready, false);
  assert.deepEqual(issues.map(i => i.code).sort(), ["clock_port", "high_io", "missing_source", "package_order", "simulation_source"]);
  assert.deepEqual(issues.find(i => i.quick_fix).quick_fix.action, { kind: "set_config", key: "clock_port", value: "i_clk" });
  project.source_files = report.rtl_files;
  project.config = { clock_port: "i_clk", die_area: "0 0 300 300" };
  assert.deepEqual(await client.preflightProject({ project }), { issues: [], ready: true });
  project.source_files = [];
  assert.equal((await client.preflightProject({ project })).issues[0].code, "missing_top");
});

test("filelist resolution, copying directories, collision handling and workspace boundaries", async () => {
  const client = await createClient();
  const path = "ip/files.f";
  await client.writeWorkspaceFile("ip/unit.v", "module unit; endmodule", true);
  await client.writeWorkspaceFile(path, "# comment\n+incdir+../rtl +define+SYNTH -DN=2\n../rtl/counter_pkg.sv unit.v // comment");
  assert.deepEqual(await client.importFilelist({ path }), {
    source_files: ["rtl/counter_pkg.sv", "ip/unit.v"], include_dirs: ["rtl"], defines: ["SYNTH", "N=2"], warnings: [],
  });
  const req = { source_paths: ["ip"], target_dir: "rtl" };
  const copy = await client.importFilesToWorkspace(req);
  assert.deepEqual(copy.imported_paths, ["rtl/ip/unit.v", "rtl/ip/files.f"]);
  assert.equal((await client.importFilesToWorkspace(req)).skipped.length, 2);
  assert.equal((await client.revealInFileManager("rtl/ip/unit.v")).revealed, true);
  await assert.rejects(client.revealInFileManager("../outside"));
  await assert.rejects(client.importFilesToWorkspace({ ...req, target_dir: "../outside" }));
  for (const escape of ["../../outside.v", "+incdir+/outside", "\\outside.v"]) {
    await client.writeWorkspaceFile(path, escape);
    await assert.rejects(client.importFilelist({ path }));
  }
});

test("project report and cleaning respect active sweeps and retained history", async t => {
  globalThis.window = { setTimeout };
  t.after(() => { delete globalThis.window; });
  const client = await createClient(), project = projects[0], id = project.id;
  const report = await client.getDesignReport(id);
  assert.ok(report.critical_paths.some(p => p.slack_ns < 0));
  assert.equal(report.hierarchy_area.reduce((n, row) => n + row.area_pct, 0), 100);
  const { internal_mw, switching_mw, leakage_mw, total_mw } = report.power;
  assert.equal(internal_mw + switching_mw + leakage_mw, total_mw);
  const history = await client.listRuns(id);
  const { sweep_id } = await client.runSweep({ project, max_parallel: 1, name: "check",
    axes: [{ key: "clock_period_ns", label: "Period", values: [10, 20] }] });
  await assert.rejects(client.cleanProjectWork(id), /active sweep/);
  await client.cancelSweep(sweep_id);
  assert.equal((await client.cleanProjectWork(id)).cleaned, true);
  assert.deepEqual((await client.getDesignReport(id)).critical_paths, []);
  assert.deepEqual(await client.listRuns(id), history);
  assert.equal((await client.listSweeps(id)).length, 1);
  await client.cleanProjectWork(id, false);
  assert.deepEqual(await client.listRuns(id), []);
  assert.deepEqual(await client.listSweeps(id), []);
});

test("PDK presets and world-coordinate ruler stay consistent across zoom", async () => {
  const { layers } = await (await createClient()).describeLayout("demo_soc");
  const names = preset => layers.filter(l => matchesPreset(l, preset)).map(l => l.name);
  assert.deepEqual(names("Routing"), ["met1", "met2", "met3"]);
  assert.deepEqual(names("Cells"), ["diff"]);
  assert.deepEqual(names("Boundary"), ["prBoundary"]);
  assert.ok(matchesPreset({ category: "via" }, "Routing"));
  assert.ok(matchesPreset({ category: "cells" }, "Cells"));
  assert.ok(!matchesPreset({}, "Boundary"));
  const a = rulerPoint(0.5, 0.5, [-10, -10, 10, 10]);
  const b = rulerPoint(0.75, 0.75, [-6, -8, 6, 8]);
  assert.deepEqual(b, rulerPoint(1, 1, [-3, -4, 3, 4]));
  assert.deepEqual(measurement(a, b), { dx: 3, dy: -4, distance: 5 });
});

test("advanced ASIC previews include filelist defines, SDC overrides and typed settings", async () => {
  const client = await createClient();
  const { defines } = await client.importFilelist({ path: "design.f" });
  const orfs = async config => (await client.previewConfig({ ...projects[0], pdk: "asap7", config })).files;
  const files = await orfs({ verilog_defines: defines.join(" "), custom_sdc_file: "rtl/top.sdc",
    verilog_top_params: "SIZE=4", synth_hierarchical: true, setup_slack_margin: 0.25, extra_mk_vars: { ABC: 1 } });
  assert.ok(!("constraint.sdc" in files));
  for (const line of ["VERILOG_DEFINES = -DSIM -DWIDTH=8", "SDC_FILE = rtl/top.sdc", "SYNTH_HIERARCHICAL = 1",
    "VERILOG_TOP_PARAMS = SIZE=4", "SETUP_SLACK_MARGIN = 250", "ABC = 1"])
    assert.ok(files["config.mk"].includes("export " + line));
  await assert.rejects(orfs({ extra_mk_vars: { BAD: "$(shell cmd)" } }));
  await assert.rejects(orfs({ custom_sdc_file: "../escape.sdc" }));
  const libre = async config => JSON.parse((await client.previewConfig({ ...projects[1], config })).files["config.json"]);
  const json = await libre({ VERILOG_DEFINES: defines.join(" "), RUN_LVS: "false",
    DIE_AREA: "0 0 400 400", FP_ASPECT_RATIO: 1.5, extra_json: { CUSTOM: [1, 2] } });
  assert.deepEqual(json.VERILOG_DEFINES, defines);
  assert.deepEqual(json.CUSTOM, [1, 2]);
  assert.equal(json.RUN_LVS, false);
  assert.ok(!("RUN_MAGIC_DRC" in json) && !("FP_ASPECT_RATIO" in json));
  await assert.rejects(libre({ extra_json: { VERILOG_FILES: 42 } }));
});
