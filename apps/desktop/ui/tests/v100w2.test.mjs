import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { valueAt } = await load("waveformCanvas");
const { query } = await load("transport/mockWaveforms");
const { findVoltage } = await load("schematicProbes");
const { download, exportProject } = await load("projectFile");
const { frontier, analogAxes } = await load("pareto");
const { orient } = await load("floorplan");
const { importMacro } = await load("macroImport");
const { attachMacro } = await load("signoffModel");
const { beforeEdit, restore } = await load("undoStack");
const { binaryFile } = await load("layoutFormats");
const { latestSimulation, openRoadFile, surferFile } = await load("viewerFiles");

test("collapsed digital intervals never show the final bit as a measurement", () => {
  const series = { domain: "digital", initial_value: "0", bit_width: 1,
    transitions: [{ x: 10, value: "1", is_multi: true }, { x: 16, value: "0" }] };
  assert.deepEqual([9, 10, 11, 15.999, 16].map(x => valueAt(series, x, "Hex")), ["0", "≋", "≋", "≋", "0"]);
  assert.equal(valueAt(series, 11, "Hex", "0"), "0");
  assert.equal(valueAt(series, 11, "Hex", null), "—");
  assert.equal(valueAt({ ...series, bit_width: 8 }, 11, "Hex", "10110110"), "B6");
  assert.equal(valueAt({ domain: "analog", unit: "V" }, 11, "Hex", "0.125678"), "0.12568V");
});

test("mock cursor values use original digital and analog data at either resolution", () => {
  const req = { document_id: "demo_waveform", signal_ids: ["tb.dut.valid", "tran1.v(in)"],
    x_range: [0, 240], max_buckets: 64 };
  assert.ok(!("cursor_values" in query(req)));
  const cursor_x = [-2, 90, 90.125, 241, NaN];
  const coarse = query({ ...req, cursor_x });
  assert.ok(coarse.series[0].transitions.some(t => t.is_multi));
  assert.deepEqual(coarse.cursor_values, query({ ...req, cursor_x, max_buckets: 4096 }).cursor_values);
  assert.deepEqual(coarse.cursor_values["tb.dut.valid"], [null, "0", "1", "1", null]);
  const analog = coarse.cursor_values["tran1.v(in)"];
  assert.equal(Number(analog[1]), 0.9 + 0.75 * Math.sin(90 * Math.PI / 28));
  assert.deepEqual([analog[0], analog[3], analog[4]], [null, null, null]);
});

test("a newer Monte Carlo trial cannot outrank the nominal transient probe", async () => {
  const files = ["tt_25c/tran.raw", "mc/trial_10/tran.raw"].map((path, i) =>
    ({ path, format: "spice_raw", modified_at: "2026-01-0" + (i + 1) }));
  const seen = [];
  const probe = await findVoltage("out", files, undefined, async path => {
    seen.push(path);
    return { signals: [{ name: "v(out)", id: "out" }] };
  }, () => false);
  assert.equal(probe.path, files[0].path);
  assert.deepEqual(seen, [files[0].path]);
});

test("native text exports await the write, honor Cancel, and propagate write errors", async t => {
  const calls = [];
  let chosen = null, finish;
  globalThis.window = { __TAURI_INTERNALS__: { invoke(cmd, args) {
    calls.push([cmd, args]);
    if (cmd === "plugin:dialog|save") return Promise.resolve(chosen);
    return new Promise((resolve, reject) => { finish = { resolve, reject }; });
  } } };
  t.after(() => { delete globalThis.window; });
  assert.equal(await download("live.txt", "log", "text/plain"), null);
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0][1].options.filters[0].extensions, ["txt"]);
  chosen = "C:\\Design Files\\project.json";
  let done = false;
  const pending = exportProject({ id: "host" }).then(path => { done = true; return path; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(done, false);
  assert.equal(calls[1][1].options.defaultPath, "project.json");
  assert.deepEqual(calls[1][1].options.filters[0].extensions, ["json"]);
  assert.deepEqual(calls[2], ["save_exported_text", { path: chosen, content: '{\n  "id": "host"\n}\n' }]);
  finish.resolve();
  assert.equal(await pending, chosen);
  const failed = download("lines.txt", "line\n", "text/plain");
  await new Promise(resolve => setImmediate(resolve));
  finish.reject(Error("read only"));
  await assert.rejects(failed, /read only/);
});

test("browser exports click a download link and return the filename", async t => {
  let file;
  globalThis.document = { createElement(tag) {
    assert.equal(tag, "a");
    return { click() { file = this.download; } };
  } };
  t.after(() => { delete globalThis.document; });
  assert.equal(await exportProject({}), "project.json");
  assert.equal(file, "project.json");
});

test("analog spec failures cannot dominate passing points or win an empty frontier", () => {
  const point = (index, power_mw, dc_gain_db) => ({ status: "succeeded", index,
    metrics: { analog_corners: [{ power_mw, dc_gain_db }] } });
  const a = point(0, 1, 99), b = point(1, 1, 100), c = point(2, 1, 98), d = point(3, 1, 101);
  a.specs_passed = false;
  b.metrics.extra = { spec_pass: false };
  c.metrics.analog_corners[0].passed = false;
  d.metrics.analog_corners[0].failed_specs = ["ugbw_hz"];
  const e = point(6, 1, 103);
  e.metrics.extra = { corner_summary: { passed: false, failed_corners: ["tt"] } };
  const axes = analogAxes.slice(0, 2);
  assert.equal(frontier([a, b, c, d, e], axes).size, 0);
  assert.deepEqual([...frontier([a, b, c, d, point(4, 2, 70), point(5, 3, 70)], axes)], [4]);
});

// Independently tabulated screen-space images of the DEF basis vectors.
for (const [from, r, h, v] of [
  ["N", "E", "FN", "FS"], ["E", "S", "FE", "FW"], ["S", "W", "FS", "FN"], ["W", "N", "FW", "FE"],
  ["FN", "FW", "N", "S"], ["FE", "FN", "E", "W"], ["FS", "FE", "S", "N"], ["FW", "FS", "W", "E"],
]) {
  for (const [action, to] of Object.entries({ r, h, v })) {
    test("DEF " + from + " screen " + action + " yields " + to, () => assert.equal(orient(from, action), to));
  }
}

const prefix = "macros/cpu/cpu";
const pack = { projectPath: "C:\\chip\\cpu.ohw", sourceDir: "C:/chip/macros/cpu", result: {
  macro_reference: { name: "cpu", lef_path: prefix + ".lef", gds_path: prefix + ".gds", lib_path: prefix + ".lib" },
  lib_paths: [prefix + ".lib", prefix + ".slow.lib"], blackbox_verilog_path: prefix + ".bb.v",
} };

test("cross-project attachment imports every view and uses the returned workspace paths", async () => {
  const result = await importMacro({ async importFilesToWorkspace({ source_paths, target_dir }) {
    assert.equal(target_dir, "D:/host/macros/cpu");
    assert.deepEqual(source_paths, ["lef", "gds", "lib", "slow.lib", "bb.v"].map(ext => "C:/chip/" + prefix + "." + ext));
    return { imported_paths: source_paths.reverse().map(path => path.replace("C:/chip", "host")), skipped: [] };
  } }, pack, "D:\\host\\host.ohw");
  const project = { macros: [], source_files: ["host.v", "other.bb.v"] };
  const attached = attachMacro(project, result, true);
  assert.equal(attached.macros[0].lef_path, "host/" + prefix + ".lef");
  assert.equal(attached.macros[0].gds_path, "host/" + prefix + ".gds");
  assert.equal(attached.macros[0].lib_path, "host/" + prefix + ".lib");
  assert.equal(attached.source_files.at(-1), "host/" + prefix + ".bb.v");
  const undone = restore({ ...attached, source_files: [...attached.source_files, "new.v"] }, beforeEdit(project, attached));
  assert.deepEqual(undone.macros, []);
  assert.deepEqual(undone.source_files, ["host.v", "other.bb.v", "new.v"]);
});

test("same workspace avoids copying and undo preserves pre-existing stubs", async () => {
  const result = await importMacro({}, pack, "C:/chip/host.ohw");
  const original = { macros: [], source_files: [result.blackbox_verilog_path] };
  const next = attachMacro(original, result, true);
  assert.deepEqual(restore(next, beforeEdit(original, next)).source_files, original.source_files);
});

test("partial or conflicting imports cannot register a macro", async () => {
  for (const skipped of [[], ["cpu.gds already exists"]]) {
    await assert.rejects(importMacro({ importFilesToWorkspace: async () => ({ imported_paths: ["cpu.lef"], skipped }) },
      pack, "host.ohw"), /macro/i);
  }
});

test("binary preview distinguishes layout and image files from editable sources", () => {
  for (const ext of ["gds", "GDSII", "oas", "OASIS", "odb", "png", "fst", "zip"]) assert.ok(binaryFile("out/a." + ext));
  for (const ext of ["v", "sv", "def", "lef", "sch", "tcl"]) assert.ok(!binaryFile("out/a." + ext));
});

test("OpenROAD maps run snapshots to matching or latest available databases", () => {
  const file = "runs/r2/6_final.gds";
  const stages = [{ odb_path: "3_place.odb" }, { odb_path: "5_route.odb" }];
  assert.equal(openRoadFile(file, stages), "5_route.odb");
  stages.unshift({ odb_path: "results/6_final.odb" });
  assert.equal(openRoadFile(file, stages), "results/6_final.odb");
  stages.push({ odb_path: "runs/r2/6_final.odb" });
  assert.equal(openRoadFile(file, stages), "runs/r2/6_final.odb");
  assert.equal(openRoadFile(file, []), undefined);
  assert.equal(openRoadFile("macros/unrelated.gds", stages), undefined);
  assert.equal(openRoadFile("macros/sram.gds", [...stages, { odb_path: "macros/sram.odb" }]), "macros/sram.odb");
  assert.equal(openRoadFile(file, [{ odb_path: "runs/unrelated/6_final.odb" }]), undefined);
  assert.equal(openRoadFile(file, [{ gds_path: "a.gds", odb_path: "a.odb" }, ...stages], "a.gds"), "a.odb");
  assert.equal(openRoadFile("place.def", [{ def_path: "place.def", odb_path: "place.odb" }]), "place.odb");
});

test("Surfer prefers latest compatible simulation and supports direct active waveform launch", () => {
  const files = ["first.vcd", "later.FST", "last.ghw", "tran.raw", "data.csv"].map((path, i) =>
    ({ path, modified_at: "2026-01-0" + (i + 1) + "T00:00:00Z" }));
  assert.equal(latestSimulation(files.reverse()), "last.ghw");
  assert.equal(latestSimulation(files.slice(0, 2)), undefined);
  assert.ok(surferFile("first.vcd"));
  assert.ok(!surferFile("chip.gds"));
});
