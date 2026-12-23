// Run with node --test tests/*.test.mjs from apps/desktop/ui.
import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({
  configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null },
});
after(() => vite.close());
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { projects } = await vite.ssrLoadModule("/src/demo.ts");
const { extraCandidates, packagesFirst, simulationRequest, topModuleError } = await vite.ssrLoadModule("/src/hdl.ts");
const client = await createClient();
const [orfs, libre] = projects;

test("Top Module updates both previews and rejects invalid design identifiers", async () => {
  for (const name of ["", " ", "0core", "top module", "dut-0", "core$"]) {
    assert.ok(topModuleError(name));
    await assert.rejects(client.previewConfig({ ...orfs, top_module: name }));
  }
  const top_module = "_core_0";
  const mk = await client.previewConfig({ ...orfs, top_module });
  const json = await client.previewConfig({ ...libre, top_module });
  assert.match(mk.files["config.mk"], /^export DESIGN_NAME = _core_0$/m);
  assert.equal(JSON.parse(json.files["config.json"]).DESIGN_NAME, top_module);
});

test("Packages First is a stable partition by filename and preserves preview order", async () => {
  const files = ["pkg/top.sv", "rtl/a_pkg.sv", "tb.v", "dir/subPkgDefs.SV", "io.svh", "defs.vh", "last.sv"];
  const ordered = packagesFirst(files);
  assert.deepEqual(ordered, [files[1], files[3], files[4], files[5], files[0], files[2], files[6]]);
  assert.deepEqual(packagesFirst(ordered), ordered);
  const result = await client.previewConfig({ ...libre, source_files: ordered });
  assert.deepEqual(JSON.parse(result.files["config.json"]).VERILOG_FILES, ordered);
});

test("RTL request keeps project top separate, filters duplicate files and forwards plusargs", async () => {
  const extra = ["sim/assertions_a.sv", "sim/a_scoreboard_a.sv"];
  const all = ["./tb.sv", ...extra, ...orfs.source_files, extra[0], "rtl/defines.svh", "note.txt"];
  assert.deepEqual(extraCandidates(all, orfs.source_files, "tb.sv"), extra);
  const req = simulationRequest(orfs, "auto", " tb.sv ", " tb_top ", " +DUMP_VCD  \t+N_CYCLES=1000 ", all);
  assert.equal(req.testbench_file, "tb.sv");
  assert.equal(req.top_module, "tb_top");
  assert.equal(req.project.top_module, "picorv32");
  assert.deepEqual(req.plusargs, ["+DUMP_VCD", "+N_CYCLES=1000"]);
  assert.deepEqual(req.extra_sources, extra);
  const result = await client.runRtlSim(req);
  assert.equal(result.simulator_used, "verilator");
  assert.ok(result.stdout.includes(extra.join(" ")));
  assert.ok(result.stdout.includes("+DUMP_VCD +N_CYCLES=1000"));
  assert.ok(result.stdout.includes("tb_top"));
  const auto = simulationRequest(orfs, "iverilog", "tb.sv", "", "  ", []);
  assert.equal(auto.top_module, undefined);
  assert.deepEqual(auto.plusargs, []);
  assert.equal((await client.runRtlSim(auto)).simulator_used, "iverilog");
  for (const arg of ["NO_PLUS", "+BAD;echo", "+BAD ARG", "+BAD|CMD"]) {
    await assert.rejects(client.runRtlSim({ ...auto, plusargs: [arg] }), /plusarg/);
  }
});

test("ORFS selects slang by source or override and insets the core for absolute sizing", async () => {
  const mk = async (config, source_files = ["top.v", "defs.svh"]) =>
    (await client.previewConfig({ ...orfs, config, source_files })).files["config.mk"];
  assert.match(await mk({}), /SYNTH_HDL_FRONTEND = slang/);
  assert.doesNotMatch(await mk({ hdl_frontend: "default" }), /SYNTH_HDL_FRONTEND/);
  assert.doesNotMatch(await mk({}, ["top.v"]), /SYNTH_HDL_FRONTEND/);
  assert.match(await mk({ hdl_frontend: "slang" }, ["top.v"]), /SYNTH_HDL_FRONTEND = slang/);
  const die_area = "0 0 800 800";
  const core_area = "20 20 780 780";
  const automatic = await mk({ die_area });
  assert.match(automatic, /DIE_AREA = 0 0 800 800/);
  assert.match(automatic, /CORE_AREA = 40 40 760 760/);
  assert.doesNotMatch(automatic, /CORE_UTILIZATION/);
  assert.match(await mk({ die_area, core_area }), /CORE_AREA = 20 20 780 780/);
  await assert.rejects(mk({ core_area }), /requires die_area/);
});

test("LibreLane respects legacy booleans and emits numeric rectangles only when set", async () => {
  const json = async config => JSON.parse((await client.previewConfig({
    ...libre, source_files: ["top.sv"], config,
  })).files["config.json"]);
  assert.equal((await json({})).USE_SLANG, true);
  for (const value of ["true", "false", true, false]) {
    assert.equal((await json({ USE_SLANG: value })).USE_SLANG, String(value) === "true");
  }
  const DIE_AREA = "0 0 800 800";
  const CORE_AREA = "5 5 795 795";
  const auto = await json({ DIE_AREA, FP_CORE_UTIL: 60 });
  assert.equal(auto.FP_SIZING, "absolute");
  assert.deepEqual(auto.DIE_AREA, [0, 0, 800, 800]);
  assert.ok(!("CORE_AREA" in auto) && !("FP_CORE_UTIL" in auto));
  assert.deepEqual((await json({ DIE_AREA, CORE_AREA })).CORE_AREA, [5, 5, 795, 795]);
  await assert.rejects(json({ CORE_AREA }), /requires DIE_AREA/);
});

test("mock auto simulator examines .v content and validates the optional top", async () => {
  await client.writeWorkspaceFile("legacy.v", "module legacy; import types::*; endmodule", true);
  await client.writeWorkspaceFile("tb.v", "module tb; endmodule", true);
  const project = { ...orfs, source_files: ["legacy.v"] };
  const req = simulationRequest(project, "auto", "tb.v", "tb", "", []);
  assert.equal((await client.runRtlSim(req)).simulator_used, "verilator");
  await assert.rejects(client.runRtlSim({ ...req, top_module: "bad-top" }), /top module/);
});
