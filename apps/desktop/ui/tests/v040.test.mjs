import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { projects: [project] } = await load("demo.ts");
const { dragged, editorPlan, orient, orientations, patchPlan, reorder, snap, transform } = await load("floorplan.ts");
const { FloorplanCanvas } = await load("FloorplanCanvas.tsx");
const { viewerProps } = await load("Layout.tsx");
const { needsSdc, scanBadge, sdcKey, applyDeepScan } = await load("rtlTools.ts");

const macro = { name: "sram", lef_path: "macros/sram.lef", gds_path: "macros/sram.gds", lib_path: "macros/sram.lib" };
const instance = { instance_name: "u_ram", macro_name: "sram", orientation: "N", x_um: 100, y_um: 120 };
const groups = ["north", "south", "east", "west"].map(edge => ({ edge, patterns: [edge + "_.*"], spacing_multiplier: 2 }));
const plan = { ...editorPlan(project), macro_placements: [instance], io_pin_groups: groups };
const design = { ...project, macros: [macro], floorplan: plan };

test("HTTP and Tauri send exact v0.4.0 envelopes and a bodyless viewer probe", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (url, options) => {
    calls.push([url, options.method, options.body]);
    return Response.json({});
  });
  const http = await createClient();
  calls.shift();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (...args) => calls.push(args.slice(0, 2)) } };
  t.after(() => { delete globalThis.window; });
  const native = await createClient();
  for (const [method, path, command, req] of [
    ["inspectMacroLef", "floorplan/inspect-lef", "inspect_macro_lef", { lef_path: macro.lef_path }],
    ["validateFloorplan", "floorplan/validate", "validate_floorplan", { project: design }],
    ["generateStarterSdc", "rtl/generate-sdc", "generate_starter_sdc", { project, clock_ports: ["clk"] }],
    ["deepScanRtl", "rtl/deep-scan", "deep_scan_rtl", { project, force_refresh: true }],
    ["checkExternalViewers", "viewers/status", "check_external_viewers"],
  ]) {
    await http[method](req);
    await native[method](req);
    assert.deepEqual(calls.splice(0), [
      ["/api/" + path, req ? "POST" : "GET", JSON.stringify(req)],
      [command, req ? { req } : {}],
    ]);
  }
});

test("LEF geometry, snapped drag, locking, rotations and reflections preserve the lower-left anchor", async () => {
  const client = await createClient();
  const info = await client.inspectMacroLef({ lef_path: macro.lef_path });
  assert.deepEqual(info.pins.map(pin => pin.name), ["clk", "data"]);
  assert.deepEqual(info.pins[1].bounds_um, [177, 68, 180, 72]);
  await assert.rejects(client.inspectMacroLef({ lef_path: "../secret.lef" }));
  assert.equal(snap(0.99, 0.46), 0.92);
  assert.deepEqual(dragged(instance, 4.1, -9.8, 2), { ...instance, x_um: 104, y_um: 110 });
  assert.equal(dragged({ ...instance, locked: true }, 50, 20, 1).x_um, 100);
  assert.equal(orient("N", "r"), "E");
  assert.equal(orient("N", "h"), "FN");
  assert.equal(orient("N", "v"), "FS");
  for (const o of orientations) {
    assert.equal(Array(4).fill("r").reduce(orient, o), o);
    for (const key of ["h", "v"]) assert.equal(orient(orient(o, key), key), o);
    const { matrix: [a, b, c, d, x, y], width, height } = transform(info, o);
    assert.deepEqual([width, height], /[EW]$/.test(o) ? [100, 180] : [180, 100]);
    for (const i of [0, 180]) for (const j of [0, 100]) {
      assert.ok([0, width].includes(a * i + c * j + x));
      assert.ok([0, height].includes(b * i + d * j + y));
    }
  }
  const html = renderToStaticMarkup(createElement(FloorplanCanvas, {
    plan, selected: 0, issues: [], library: new Map([["sram", info]]),
  }));
  for (const { edge } of groups) assert.ok(html.includes('data-edge="' + edge + '"'));
  assert.match(html, /width="180" height="100"/);
  assert.equal(html.match(/<line /g).length, 2);
});

test("validation flags rotated bounds, halo overlaps, missing files, coverage and duplicate pin edges", async () => {
  const client = await createClient();
  const validate = (macro_placements, extra) => client.validateFloorplan({
    project: { ...design, floorplan: { ...plan, macro_placements, ...extra } },
  });
  const neighbor = { ...instance, instance_name: "u_neighbor", x_um: 280 };
  assert.equal((await validate([instance, neighbor])).valid, true);
  const result = await validate([{ ...instance, halo_um: [0, 0, 1, 0] }, neighbor,
    { ...instance, instance_name: "u_oob", orientation: "W", y_um: 780 }],
    { io_pin_groups: [...groups, { edge: "west", patterns: groups[0].patterns }] });
  assert.equal(result.valid, false);
  assert.equal(result.macro_area_um2, 54000);
  assert.deepEqual(result.issues.filter(i => i.code === "macro_overlap").map(i => i.instance_name).sort(), ["u_neighbor", "u_ram"]);
  assert.equal(result.issues.find(i => i.code === "macro_out_of_bounds").instance_name, "u_oob");
  assert.ok(result.issues.some(i => i.code === "duplicate_pin_pattern" && i.severity === "warning"));
  const full = await validate([instance], { core_area_um: [100, 120, 280, 220] });
  assert.equal(full.macro_coverage_pct, 100);
  assert.equal(full.issues[0].code, "high_macro_coverage");
  const missing = await client.validateFloorplan({ project: { ...design, macros: [{ ...macro, gds_path: "missing.gds" }] } });
  assert.equal(missing.issues[0].code, "missing_macro_file");
});

test("ordered pins and macro placements round trip through .ohw and both backend previews", async () => {
  const client = await createClient();
  const input = { ...groups[0], patterns: ["data_.*", "clk"] };
  const ordered = reorder(input, 1, -1);
  assert.deepEqual(ordered.patterns, ["clk", "data_.*"]);
  assert.equal(input.patterns[0], "data_.*");
  const pinsOnly = patchPlan(project, { io_pin_groups: [ordered] });
  assert.equal(pinsOnly.die_area_um, undefined);
  const placed = patchPlan({ ...project, floorplan: pinsOnly }, { macro_placements: [instance] });
  assert.deepEqual(placed.io_pin_groups, [ordered]);
  assert.deepEqual(placed.die_area_um, plan.die_area_um);
  const changed = { ...design, floorplan: { ...plan, io_pin_groups: [ordered, ...groups.slice(1)] } };
  await client.saveProject("placed.ohw", changed);
  const saved = (await client.openProject("placed.ohw")).project;
  assert.deepEqual(saved.floorplan, changed.floorplan);
  assert.deepEqual(saved.macros, changed.macros);
  const { files } = await client.previewConfig(saved);
  assert.match(files["macro_placement.tcl"], /u_ram -location \{100 120\} -orientation N/);
  assert.match(files["io_constraints.tcl"], /top:\* -pin_names \{clk data_\.\*\}/);
  const libre = await client.previewConfig({ ...saved, backend_id: "librelane", pdk: "sky130A" });
  const config = JSON.parse(libre.files["config.json"]);
  assert.deepEqual(config.MACROS.sram.instances.u_ram.location, [100, 120]);
  assert.match(libre.files[config.FP_PIN_ORDER_CFG], /#N\n#@min_distance=2\nclk\ndata_\.\*/);
});

test("deep scan reports clocks, pin count and parameters, then preflight clears after starter SDC binding", async () => {
  const client = await createClient();
  await client.writeWorkspaceFile("two.sv", "module two #(parameter W=8)(input spi_clk, clk, clk_en, input [W-1:0] data_clk); endmodule");
  for (const backend_id of ["orfs", "librelane"]) {
    const chip = { ...project, top_module: "two", backend_id, source_files: ["two.sv"] };
    const result = await client.deepScanRtl({ project: chip });
    assert.match(scanBadge(result), /^Rust fallback/);
    assert.equal(scanBadge({ engine: "slang_native", duration_ms: 28 }), "slang native · 28 ms");
    assert.equal(scanBadge({ engine: "slang_docker", cache_hit: true }), "slang docker · cached");
    assert.equal(result.report.estimated_io_pins, 11);
    assert.deepEqual(result.report.detected_clocks, ["clk", "spi_clk"]);
    const applied = applyDeepScan(chip, result.report, true);
    if (backend_id === "orfs") assert.equal(applied.config.verilog_top_params, "W=8");
    else assert.deepEqual(applied.config.extra_json.SYNTH_PARAMETERS, ["W=8"]);
    const warning = async project => (await client.preflightProject({ project })).issues.some(i => i.code === "multiple_clocks_without_sdc");
    assert.ok(await warning(applied));
    const sdc = await client.generateStarterSdc({ project: applied });
    assert.equal(sdc.path, "constraints/two.sdc");
    assert.equal((await client.readWorkspaceFile(sdc.path)).content, sdc.content);
    assert.match(sdc.content, /create_clock -name spi_clk/);
    assert.match(sdc.content, /# set_clock_groups -asynchronous/);
    assert.equal(sdcKey(chip), backend_id === "orfs" ? "custom_sdc_file" : "PNR_SDC_FILE");
    applied.config[sdcKey(chip)] = sdc.path;
    assert.equal(needsSdc(applied, result.report.detected_clocks), false);
    assert.equal(await warning(applied), false);
  }
});

test("unavailable and unverified viewer buttons stay disabled with installation guidance", async () => {
  const client = await createClient();
  const statuses = await client.checkExternalViewers();
  assert.deepEqual(statuses.map(s => s.viewer).sort(), ["k_layout", "magic", "open_road_gui", "surfer", "vs_code", "xschem"]);
  const road = statuses.find(s => s.viewer === "open_road_gui");
  assert.deepEqual(viewerProps(road), { disabled: true, title: road.hint });
  assert.match(road.hint, /Docker/);
  assert.equal(viewerProps().disabled, true);
  assert.equal(viewerProps(statuses.find(s => s.viewer === "k_layout")).disabled, false);
});
