import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { HttpTransport, createClient } = await load("transport/client.ts");
const { MockTransport } = await load("transport/mockClient.ts");
const { matchPath, shorten, shortCell, ns, stagesPerRow, layoutPath } = await load("schematicModel.ts");
const { layoutModule, netsOf } = await load("moduleLayout.ts");
const { terminals, pathInputs, isClockPin, GateSymbol } = await load("schematicSymbols.tsx");
const diffs = await load("runDiffModel.ts");
const { compareRuns } = await load("transport/mockRunDiff.ts");
const { cellTarget, cellMarker } = await load("layout3dCamera.ts");
const { projects } = await load("demo.ts");
const { renderToStaticMarkup } = await import("react-dom/server");
const { createElement } = await import("react");

const [cpu, , opamp] = projects;
const close = (a, b, message) => assert.ok(Math.abs(a - b) < 1e-3 + 1e-9, `${message ?? ""} ${a} ≠ ${b}`);
/** A mock workspace with the sample project open, as the app starts it. */
async function workspace() {
  const client = new MockTransport();
  await client.getDesignReport(cpu.id);
  return client;
}

test("HTTP and Tauri transports use the routes, commands and arguments of the contract", async () => {
  const requests = [], original = globalThis.fetch;
  const body = { project_id: "p", base_run_id: "a", compare_run_id: "b" };
  globalThis.fetch = async (url, init) => {
    requests.push([new URL(url, "http://localhost").pathname, init.method, JSON.parse(init.body)]);
    return new Response(JSON.stringify({ ok: true }), { headers: { "content-type": "application/json" } });
  };
  try {
    const client = new HttpTransport();
    await client.getPathSchematics({ project_id: "p", run_id: "r", max_paths: 15 });
    await client.getModuleSchematic({ project_id: "p", module_name: "alu", focus_instance: "u1" });
    assert.deepEqual(await client.diffRuns(body), { ok: true });
  } finally { globalThis.fetch = original; }
  assert.deepEqual(requests, [
    ["/api/reports/path-schematics", "POST", { project_id: "p", run_id: "r", max_paths: 15 }],
    ["/api/reports/module-schematic", "POST", { project_id: "p", module_name: "alu", focus_instance: "u1" }],
    ["/api/runs/diff", "POST", body],
  ]);
  const calls = [], before = globalThis.window;
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (command, args) => { calls.push([command, args]); return {}; } } };
  try {
    const client = await createClient();
    await client.getPathSchematics({ project_id: "p" });
    await client.getModuleSchematic({ project_id: "p" });
    await client.diffRuns(body);
  } finally { globalThis.window = before; }
  assert.deepEqual(calls, [["get_path_schematics", { req: { project_id: "p" } }],
    ["get_module_schematic", { req: { project_id: "p" } }], ["diff_runs", { req: body }]]);
});

test("mock timing paths agree with the design report and their own stages", async () => {
  const client = await workspace();
  const report = await client.getDesignReport(cpu.id);
  const { paths, layout_document, warnings } = await client.getPathSchematics({ project_id: cpu.id, max_paths: 15 });
  assert.deepEqual(warnings, []);
  assert.equal(paths.length, report.critical_paths.length);
  for (const row of report.critical_paths) {
    const path = matchPath(paths, row);
    assert.equal(path.slack_ns, row.slack_ns);
    assert.equal(path.edges.length, path.nodes.length - 1);
    close(path.nodes.at(-1).arrival_ns, row.arrival_ns, path.path_id);
    // Each share is rounded to one decimal.
    assert.ok(Math.abs(path.nodes.reduce((sum, n) => sum + n.delay_share_pct, 0) - 100) <= .05 * path.nodes.length);
    const slowest = Math.max(...path.nodes.map(n => n.delay_share_pct));
    assert.ok(path.nodes.every(n => n.is_bottleneck === (n.delay_share_pct === slowest || n.delay_share_pct >= 20)), path.path_id);
    path.edges.forEach((edge, i) => {
      assert.deepEqual([edge.from_index, edge.to_index], [i, i + 1]);
      assert.equal(edge.net_delay_ns, path.nodes[i + 1].net_delay_ns);
      assert.ok(edge.manhattan_um > 0);
    });
  }
  const worst = paths[0];
  // DFF → NAND → AOI → BUF → … → DFF
  assert.deepEqual(worst.nodes.slice(0, 4).map(n => n.symbol), ["dff", "nand", "aoi_oai", "buf"]);
  assert.equal(worst.nodes.at(-1).symbol, "dff");
  assert.equal(worst.nodes.find(n => n.is_bottleneck).symbol, "buf");
  assert.ok(layout_document.endsWith(".def"));
  const info = await client.describeLayout(layout_document);
  for (const { layout_bounds_um: [a, b, c, d] } of worst.nodes)
    assert.ok(a >= info.bounds_um[0] && b >= info.bounds_um[1] && c <= info.bounds_um[2] && d <= info.bounds_um[3] && a < c && b < d);
  // The source and the report line exist.
  const source = worst.nodes.find(n => n.rtl_file);
  const rtl = (await client.readWorkspaceFile(source.rtl_file)).content.split("\n")[source.rtl_line - 1];
  assert.ok(rtl.trim());
  const text = (await client.readWorkspaceFile(worst.report_file)).content.split("\n");
  for (const path of paths) assert.equal(text[path.report_line - 1], "Startpoint: " + path.startpoint);
});

test("mock timing paths of other runs, limits and unknown runs", async () => {
  const client = await workspace();
  assert.equal((await client.getPathSchematics({ project_id: cpu.id, max_paths: 1 })).paths.length, 1);
  const old = await client.getPathSchematics({ project_id: cpu.id, run_id: "003" });
  assert.equal(old.run_id, "003");
  assert.ok(old.warnings.length && old.paths.every(p => !p.nodes.length && !p.edges.length));
  await assert.rejects(client.getPathSchematics({ project_id: cpu.id, run_id: "gone" }), /not found/);
});

test("a path is found by its ends and type, and its rank only breaks a tie", () => {
  const paths = [["setup", "a", "b", 1], ["hold", "a", "b", 1], ["setup", "a", "b", 4], ["setup", "b", "a", 2]]
    .map(([path_type, startpoint, endpoint, rank]) => ({ path_type, startpoint, endpoint, rank }));
  assert.equal(matchPath(paths, paths[1]), paths[1]);
  assert.equal(matchPath(paths, { ...paths[0], path_type: "Setup", rank: 4 }), paths[2]);
  assert.equal(matchPath(paths, { ...paths[3], rank: 9 }), paths[3]);
  assert.equal(matchPath(paths, { ...paths[0], endpoint: "c" }), undefined);
});

test("labels keep the useful end of names and the precision of short delays", () => {
  assert.equal(shorten("u_core/u_alu/_0951_", 30), "u_core/u_alu/_0951_");
  const short = shorten("u_core/u_execute/u_alu/_0951_", 14);
  assert.ok(short.length === 14 && short.startsWith("u_") && short.endsWith("_0951_"));
  assert.equal(shortCell("sky130_fd_sc_hd__nand2_1"), "nand2_1");
  assert.equal(shortCell("sg13g2_nand2_1"), "nand2_1");
  assert.equal(shortCell("gf180mcu_fd_sc_mcu7t5v0__nand2_1"), "nand2_1");
  assert.equal(shortCell("NAND2x1_ASAP7_75t_R"), "NAND2x1");
  assert.deepEqual([ns(.54, true), ns(1.34), ns(.018, true), ns(0, true), ns(-.15, true), ns(null)],
    ["+0.54 ns", "1.34 ns", "+0.018 ns", "+0.00 ns", "-0.15 ns", "—"]);
});

test("rows wrap to the pane, flow from left to right and lose no stage or wire", async () => {
  const { paths: [path] } = await (await workspace()).getPathSchematics({ project_id: cpu.id });
  assert.equal(stagesPerRow(14, 4000, 200), 14);
  assert.equal(stagesPerRow(14, 200, 4000), 1);
  const columns = stagesPerRow(14, 900, 500);
  assert.ok(columns > 3 && columns < 9);
  const { stages, wires, bounds: [x, y, w, h] } = layoutPath(path, columns);
  assert.equal(stages.length, path.nodes.length);
  assert.equal(wires.length, path.edges.length);
  stages.forEach((stage, i) => {
    assert.ok(stage.x >= x && stage.x <= x + w && stage.y >= y && stage.y <= y + h);
    if (i % columns) assert.ok(stage.x > stages[i - 1].x && stage.y === stages[i - 1].y);
    else if (i) assert.ok(stage.x < stages[i - 1].x && stage.y > stages[i - 1].y);
  });
  assert.equal(wires.filter(wire => wire.wraps).length, Math.ceil(14 / columns) - 1);
  // An index list with a gap must not draw a wire to nowhere.
  assert.equal(layoutPath({ nodes: path.nodes.slice(0, 3), edges: path.edges }, 3).wires.length, 2);
  assert.deepEqual(layoutPath({ nodes: [], edges: [] }, 1).stages, []);
});

test("every symbol kind has its own drawing with the pins that it is asked for", () => {
  const kinds = ["port_in", "port_out", "dff", "latch", "buf", "inv", "and", "nand", "or", "nor", "xor", "xnor", "mux", "aoi_oai", "adder", "macro", "combo"];
  const drawings = new Set();
  for (const kind of kinds) {
    const pins = terminals(kind, pathInputs(kind, kind === "port_in" ? null : "A"), kind === "port_out" ? [] : ["Y"]);
    const svg = renderToStaticMarkup(createElement("svg", null, createElement(GateSymbol, { kind, pins, active: ["A", "Y"] })));
    assert.ok(!/NaN|undefined/.test(svg), kind);
    assert.match(svg, new RegExp(`data-symbol="${kind}"`));
    // Compare the shape alone.
    drawings.add(svg.replace(/class="[^"]*"|data-symbol="[^"]*"/g, ""));
    if (kind !== "port_in") assert.ok(pins.inputs.some(pin => pin.name === "A"), kind);
  }
  assert.equal(drawings.size, kinds.length);
  const bubbles = kind => renderToStaticMarkup(createElement(GateSymbol, { kind, pins: terminals(kind, ["A"], ["Y"]) })).split("<circle").length - 1;
  assert.deepEqual(["buf", "inv", "and", "nand", "or", "nor", "xor", "xnor"].map(bubbles), [0, 1, 0, 1, 0, 1, 0, 1]);
});

test("pins keep their places for scan flops, wide muxes and wide macros", () => {
  assert.deepEqual(pathInputs("dff", "CK"), ["D", "CK"]);
  assert.deepEqual(pathInputs("nand", "B"), ["A", "B"]);
  assert.deepEqual(pathInputs("mux", "S0"), ["A0", "A1", "S0"]);
  assert.ok(["CLK", "CK", "CP", "GATE", "CLK_N"].every(isClockPin) && !["D", "A", "Q", "CIN"].some(isClockPin));
  const flop = terminals("dff", ["CLK", "D", "RESET_B", "SCD", "SCE"], ["Q", "Q_N"]);
  assert.equal(flop.inputs.at(-1).name, "CLK");
  assert.equal(new Set(flop.inputs.map(pin => pin.y)).size, 5);
  const wide = terminals("macro", Array.from({ length: 30 }, (_, i) => "I" + i), ["O"]);
  assert.ok(wide.height >= 360 && wide.inputs.every(pin => Math.abs(pin.y) < wide.height / 2));
  const mux = terminals("mux", ["A0", "A1", "A2", "A3", "S0", "S1"], ["X"]);
  assert.ok(mux.inputs.filter(pin => pin.name[0] === "S").every(pin => pin.y > 22));
});

test("module drawing: columns follow the signal, loops go back and nothing overlaps", async () => {
  const client = await workspace();
  const { nodes, edges } = await client.getModuleSchematic({ project_id: cpu.id, module_name: "u_regs" });
  for (const clock of [false, true]) {
    const drawing = layoutModule(nodes, edges, clock);
    // The clock port has nothing to drive while its net is hidden.
    assert.equal(drawing.gates.length, nodes.length - !clock);
    assert.equal(drawing.clocks, 1);
    assert.equal(drawing.nets.some(net => net.clock), clock);
    for (const [i, a] of drawing.gates.entries()) {
      assert.ok(a.x > 0 && a.x < drawing.width && a.y > 0 && a.y < drawing.height);
      for (const b of drawing.gates.slice(i + 1))
        assert.ok(Math.abs(a.x - b.x) >= 124 || Math.abs(a.y - b.y) >= (a.pins.height + b.pins.height) / 2 + 20, a.node.id + " over " + b.node.id);
    }
    assert.ok(drawing.nets.every(net => net.d && !/NaN|undefined/.test(net.d)));
  }
  const at = Object.fromEntries(layoutModule(nodes, edges, false).gates.map(gate => [gate.node.id, gate.x]));
  assert.ok(at["port:d[0]"] < at._0200_ && at._0200_ < at._0201_ && at._0201_ < at._0202_ && at._0202_ < at["value_q[0]"] && at["value_q[0]"] < at["port:q[0]"]);
});

test("module drawing of loops, unknown ends, parallel wires and an empty module", () => {
  const node = (id, symbol = "combo") => ({ id, instance_name: id, cell_type: id, symbol, ports: [] });
  const edge = (from_node, to_node, from_pin = "Y", to_pin = "A") => ({ from_node, to_node, from_pin, to_pin, net_name: from_node + "_n" });
  const loop = layoutModule([node("a"), node("b"), node("c")],
    [edge("a", "b"), edge("b", "c"), edge("c", "a"), edge("b", "b"), edge("a", "gone"), edge("a", "b")], false);
  assert.equal(loop.gates.length, 3);
  assert.equal(loop.nets.length, 3);
  assert.ok(loop.nets.every(net => !/NaN/.test(net.d)));
  assert.equal(netsOf([node("a"), node("b")], [edge("a", "b"), edge("a", "b"), edge("a", "b", "Y", "B")])[0].sinks.length, 2);
  const empty = layoutModule([], [], false);
  assert.deepEqual([empty.gates, empty.nets], [[], []]);
  // The largest answer of the backend, as a worst case for the time it takes.
  const many = Array.from({ length: 250 }, (_, i) => node("n" + i));
  const wires = many.flatMap((_, i) => [1, 7, 31].filter(step => i + step < 250).map((step, k) => edge("n" + i, "n" + (i + step), "Y", "ABC"[k])));
  const start = performance.now();
  assert.equal(layoutModule(many, wires, false).gates.length, 250);
  assert.ok(performance.now() - start < 8000);
});

test("mock module schematic: top, focus, limits and missing netlist", async () => {
  const client = await workspace();
  const top = await client.getModuleSchematic({ project_id: cpu.id });
  const modules = (await client.getNetlistSummary(cpu.id)).modules.map(m => m.module_name);
  assert.deepEqual(top.nodes.filter(n => n.symbol === "macro").map(n => n.cell_type), modules);
  const ids = new Set(top.nodes.map(n => n.id));
  assert.equal(ids.size, top.nodes.length);
  assert.ok(top.edges.every(e => ids.has(e.from_node) && ids.has(e.to_node)));
  const regs = { project_id: cpu.id, module_name: "u_regs" };
  const near = await client.getModuleSchematic({ ...regs, focus_instance: "value_q[3]" });
  assert.ok(near.nodes.length < (await client.getModuleSchematic(regs)).nodes.length && near.nodes.some(n => n.id === "value_q[3]"));
  const unknown = await client.getModuleSchematic({ ...regs, focus_instance: "nope" });
  assert.match(unknown.warnings[0], /nope/);
  const small = await client.getModuleSchematic({ ...regs, max_nodes: 10 });
  assert.ok(small.truncated && small.nodes.length === 10 && small.total_cells > 10);
  await assert.rejects(client.getModuleSchematic({ ...regs, module_name: "nope" }), /not found/);
});

test("mock run diff: bands come from runs that differ only in their seeds", async () => {
  const client = await workspace();
  const diff = await client.diffRuns({ project_id: cpu.id, base_run_id: "009", compare_run_id: "010" });
  const row = Object.fromEntries(diff.digital_metrics.map(m => [m.key, m]));
  assert.deepEqual(diff.seed_noise.run_ids, ["008", "009", "010"]);
  assert.equal(diff.seed_noise.sample_count, 3);
  assert.equal(diff.seed_noise.method, "student_t_95");
  assert.equal(diff.seed_noise.confidence_pct, 95);
  close(diff.seed_noise.wns_band_ns, 4.30265273 * Math.SQRT2 * .09);
  assert.match(diff.warnings.join(" "), /wide 95% interval.*5\+ seed runs/);
  assert.ok(diff.same_sources_fingerprint);
  assert.deepEqual([row.wns_ns.verdict, row.die_area_um2.verdict, row.total_power_mw.verdict, row.drc_violations.verdict],
    ["within_noise", "within_noise", "within_noise", "unchanged"]);
  for (const m of diff.digital_metrics) {
    close(m.delta, m.compare_value - m.base_value, m.key);
    if (m.verdict === "within_noise") assert.ok(Math.abs(m.delta) <= m.noise_band + 1e-9);
  }
  assert.deepEqual(diff.config_diffs.filter(c => c.section === "config").map(c => c.key),
    ["extra_mk_vars.GPL_RANDOM_SEED", "extra_mk_vars.GRT_SEED"]);
  const back = await client.diffRuns({ project_id: cpu.id, base_run_id: "010", compare_run_id: "009" });
  back.digital_metrics.forEach((m, i) => close(m.delta, -diff.digital_metrics[i].delta, m.key));
  const other = await client.diffRuns({ project_id: cpu.id, base_run_id: "001", compare_run_id: "002" });
  assert.equal(other.same_sources_fingerprint, false);
  assert.ok(other.config_diffs.some(c => c.key === "clock_period_ns"));
  assert.match(other.warnings[0], /noise band/);
  await assert.rejects(client.diffRuns({ project_id: cpu.id, base_run_id: "009", compare_run_id: "x" }), /not found: run x/);
});

test("mock run diff: analog corners and values that only one run has", async () => {
  const client = new MockTransport();
  const diff = await client.diffRuns({ project_id: opamp.id, base_run_id: "opamp-schematic", compare_run_id: "opamp-post_layout_pex" });
  assert.equal(diff.digital_metrics, undefined);
  assert.equal(diff.seed_noise, undefined);
  const flips = Object.fromEntries(diff.analog_corners.map(c => [c.corner_name, diffs.transition(c.base_passed, c.compare_passed)[0]]));
  assert.deepEqual(flips, { tt_25c: "PASS", ss_125c: "FAIL", ff_m40c: "PASS → FAIL" });
  assert.deepEqual(diff.config_diffs.map(c => c.key), ["sim_view"]);
  const corner = (corner_name, custom_specs) => ({ corner_name, process: "TT", voltage_v: 1.8, temperature_c: 25, passed: true, custom_specs });
  const run = (run_id, analog_corners, extra) => ({ run_id, label: run_id, project_id: "p", backend_id: "spice", pdk: "sky130A",
    started_at: "2027-01-01T00:00:00Z", succeeded: true, metrics: { analog_corners, extra: {} }, ...extra });
  const runs = [run("a", [corner("tt", { slew: 2, psrr: 60 })]), run("b", [corner("tt", { slew: 2.5 }), corner("ss", {})]),
    { ...run("c", []), backend_id: "orfs", metrics: { digital: { wns_ns: .1 }, analog_corners: [], extra: {} } }];
  const [tt, ss] = compareRuns(runs, { project_id: "p", base_run_id: "a", compare_run_id: "b" }).analog_corners;
  assert.deepEqual(tt.metrics.map(m => [m.key, m.delta, m.verdict]), [["slew", .5, "changed"], ["psrr", undefined, "changed"]]);
  assert.ok(diffs.oneSided(tt.metrics[1]) && !diffs.oneSided(tt.metrics[0]));
  assert.deepEqual([ss.base_passed, ss.compare_passed], [undefined, true]);
  const mixed = compareRuns(runs, { project_id: "p", base_run_id: "a", compare_run_id: "c" });
  assert.ok(mixed.digital_metrics.every(diffs.oneSided) && mixed.base_backend_id !== mixed.compare_backend_id);
});

test("run diff wording never claims more than the backend knows", () => {
  const pill = (same, runs, config_diffs = []) => diffs.sourcesPill({ same_sources_fingerprint: same, config_diffs }, runs)[0];
  const known = { sources_fingerprint: "x" }, unknown = {};
  const seed = { section: "config", key: "extra_mk_vars.GRT_SEED" }, period = { section: "config", key: "clock_period_ns" };
  assert.equal(pill(true, [known, known]), "Same sources");
  assert.equal(pill(false, [known, known]), "Sources or settings changed");
  assert.equal(pill(false, [known, unknown]), "Sources not recorded");
  assert.equal(pill(false, [known, unknown], [seed]), "Sources not recorded");
  assert.equal(pill(false, [unknown, unknown], [seed, period]), "Sources or settings changed");
  assert.deepEqual(diffs.transition(true, null), ["PASS · Baseline only", "muted"]);
  assert.deepEqual(diffs.transition(undefined, false), ["FAIL · Compare only", "muted"]);
  assert.deepEqual(diffs.transition(null, null), ["Not simulated", "muted"]);
  assert.deepEqual(diffs.transition(false, true), ["FAIL → PASS", "green"]);
  assert.deepEqual(diffs.verdict("brand_new"), ["brand new", "muted"]);
});

test("path filters, default runs and number formats", () => {
  const paths = ["new_violation", "regressed", "fixed_violation", "improved", "added", "within_noise"].map(status => ({ status }));
  assert.deepEqual(diffs.pathFilters.map(name => diffs.filterPaths(paths, name).length), [6, 2, 1, 1]);
  const run = (run_id, backend_id = "orfs") => ({ run_id, backend_id });
  const runs = [run("a"), run("b"), run("x", "librelane"), run("c")];
  assert.deepEqual(diffs.defaultPair(runs, "orfs"), { base: "b", compare: "c" });
  assert.deepEqual(diffs.defaultPair(runs, "orfs", "b"), { base: "a", compare: "b" });
  // The first run has none before it.
  assert.deepEqual(diffs.defaultPair(runs, "orfs", "a"), { base: "a", compare: "b" });
  // A backend with a single run is compared with the others.
  assert.deepEqual(diffs.defaultPair(runs, "librelane", "x"), { base: "b", compare: "x" });
  assert.deepEqual([...diffs.runNumbers(runs).values()], [1, 2, 1, 3]);
  const { amount, percent, measurement } = diffs;
  assert.deepEqual([amount(.18, "ns", true), amount(-.03, "ns", true), amount(40920, "µm²"), amount(-440, "µm²", true), amount(0, "", true),
    amount(12.3, "mW"), amount(null, "ns"), amount(.00002, "ns", true)],
  ["+0.180", "−0.030", "40,920", "−440", "0", "12.30", "—", "+0.000020"]);
  assert.deepEqual([percent(-1.075), percent(216.13), percent(0), percent(undefined)], ["−1.07%", "+216.1%", "0.00%", "—"]);
  assert.deepEqual([measurement(24e6, "Hz"), measurement(-2.88e6, "Hz", true), measurement(68, "°"), measurement(.03075, "mW", true)],
    ["24 MHz", "−2.88 MHz", "68°", "+30.75 µW"]);
});

test("a cell in 3D keeps its surroundings and a large macro stays in view", () => {
  const die = [0, 0, 1000, 1000];
  const small = cellTarget(cellMarker({ name: "u1", bounds: [100, 100, 105, 104] }), die);
  assert.deepEqual(small.roi, [87.5, 87, 117.5, 117]);
  assert.equal(small.marker.kind, "macro_boundary");
  const macro = cellTarget(cellMarker({ name: "ram", bounds: [200, 200, 600, 400] }), die);
  assert.deepEqual(macro.roi, [100, 0, 700, 600]);
});
