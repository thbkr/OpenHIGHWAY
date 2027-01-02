import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = file => vite.ssrLoadModule("/src/" + file);
const { createClient } = await load("transport/client.ts");
const { fileSlots, nativeFilters, pickFiles, configSlot, configFolder } = await load("filePick.ts");
const { projectSlug } = await load("projectFile.ts");
const { comparisonRows, signature } = await load("runSnapshots.ts");
const { hydrateStages, artifactTarget } = await load("flowHistory.ts");
const { friendlyError } = await load("friendlyError.ts");
const { validMount } = await load("TargetSettings.tsx");
const { createBackendSwitcher } = await load("backendSwitch.ts");

test("native picker passes normalized filters and handles single, multiple and cancelled dialogs", async t => {
  let options, selected;
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => {
    assert.equal(cmd, "plugin:dialog|open");
    options = args.options;
    return selected;
  } } };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  const filters = [{ name: "Liberty", extensions: [".LIB", "lib.gz", "*.gz", "lib", ""] }];
  selected = "c:/cells.lib.gz";
  assert.deepEqual(await client.pickImportPaths(false, { title: "Library", multiple: false, filters }), [selected]);
  assert.deepEqual(options.filters, [{ name: "Liberty", extensions: ["lib", "gz"] }, { name: "All Files", extensions: ["*"] }]);
  assert.equal(options.title, "Library");
  assert.equal(options.multiple, false);
  assert.equal(options.directory, false);
  selected = ["a", "b"];
  assert.deepEqual(await client.pickImportPaths(true), selected);
  assert.equal(options.multiple, true);
  assert.equal(options.directory, true);
  selected = null;
  assert.deepEqual(await client.pickImportPaths(false), []);
});

test("tool filters match supported formats including compressed Liberty and backend path keys", () => {
  assert.deepEqual(Object.fromEntries(Object.entries(fileSlots).map(([slot, f]) =>
    [slot, nativeFilters([f])[0].extensions.join(" ")])), {
    layout: "gds gdsii oas oasis def mag odb", lef: "lef", gds: "gds gdsii oas oasis", lib: "lib gz", waveform: "vcd fst raw csv",
    netlist: "spice sp cir ckt net sch", rtl: "v sv vh svh", physical: "gds gdsii oas oasis mag", schematic: "sch spice sp cir ckt",
  });
  for (const key of ["custom_sdc_file", "PNR_SDC_FILE", "PDN_TCL", "FOOTPRINT_TCL"])
    assert.deepEqual(configSlot({ key, field_type: { type: "string" } }).extensions, [key.endsWith("TCL") ? "tcl" : "sdc"]);
  for (const type of ["file_path", "file_list"])
    assert.deepEqual(configSlot({ key: "test", label: "Example", field_type: { type, extensions: ["foo"] } }),
      { title: "Example", extensions: ["foo"], multiple: type === "file_list" });
  assert.deepEqual(["a.sdc", "b.XDC", "c.pcf", "d.tcl", "e.lib.gz", "f.LEF", "g.gds"].map(configFolder),
    ["constraints", "constraints", "constraints", "sources", "macros", "macros", "macros"]);
});

test("local selections stay in place, external inputs import once in selection order", async () => {
  const copies = [];
  const client = {
    pickImportPaths: async () => ["C:\\work\\ip\\a.LIB", "/external/b.lib.gz", "local/c.lib", "/external/b.lib.gz"],
    listWorkspaceTree: async dir => {
      if (dir.startsWith("C:")) return [{ path: "ip/a.LIB", is_dir: false }];
      throw Error("outside");
    },
    importFilesToWorkspace: async batch => {
      copies.push(batch);
      return { imported_paths: ["macros/b.lib.gz"], skipped: [] };
    },
  };
  const slot = { title: "Libraries", extensions: [".lib"], multiple: true };
  assert.deepEqual((await pickFiles(client, slot)).paths, ["ip/a.LIB", "macros/b.lib.gz", "local/c.lib"]);
  assert.deepEqual(copies, [{ source_paths: ["/external/b.lib.gz"], target_dir: "macros" }]);
  client.pickImportPaths = async () => ["/external/a.lib", "/external/a.tar.gz"];
  await assert.rejects(pickFiles(client, slot), /Choose/);
  assert.equal(copies.length, 1);
  client.pickImportPaths = async () => [];
  assert.deepEqual((await pickFiles(client, slot)).paths, []);
});

test("project slug matches workspace UTF-8 FNV-1a and maintains ASCII naming", () => {
  assert.equal(projectSlug("  내 칩 "), "project-663b34f6");
  assert.equal(projectSlug("다른 칩"), "project-c05b1cc5");
  assert.match(projectSlug("Chip 칩"), /^chip-[0-9a-f]{8}$/);
  assert.equal(projectSlug("Main Design"), "main_design");
});

test("digital backend switches translate only equivalent keys in either direction", () => {
  const orfs = { id: "orfs", supported_pdks: ["sky130hd"] };
  const libre = { id: "librelane", supported_pdks: ["sky130A"] };
  const a = { clock_period_ns: 1.2, clock_port: "main", core_utilization: 51, custom_sdc_file: "a.sdc",
    die_area: "0 0 100 100", core_area: "1 1 99 99" };
  const b = { CLOCK_PERIOD: 1.2, CLOCK_PORT: "main", FP_CORE_UTIL: 51, PNR_SDC_FILE: "a.sdc",
    DIE_AREA: a.die_area, CORE_AREA: a.core_area };
  const first = { id: "chip", pdk: "sky130hd", backend_id: "orfs", config: { ...a, PDN_TCL: "grid.tcl" } };
  const switched = createBackendSwitcher()(first, libre, () => true);
  assert.deepEqual(switched.config, b);
  assert.deepEqual(createBackendSwitcher()(switched, orfs, () => true).config, first.config);
  assert.deepEqual(createBackendSwitcher()({ ...switched, backend_configs: undefined }, orfs, () => true).config, a);
});

test("snapshot lookup, stable run numbering, partial stages and order-independent settings", () => {
  const runs = ["asap7", "sky130hd"].map((pdk, i) => ({ pdk, label: "chip", backend_id: "orfs",
    run_id: String(i), metrics: { extra: {} }, succeeded: true, target_node_id: "synth",
    started_at: new Date(1000 * i).toISOString(), layout_snapshot_path: "archive/" + pdk + ".gds" }));
  assert.equal(artifactTarget(["archive/asap7.gds"], runs), runs[0]);
  assert.deepEqual(comparisonRows(runs, "", "newest").map(r => r.i), [1, 0]);
  assert.deepEqual(comparisonRows(runs, "SKY", "oldest").map(r => r.i), [1]);
  const stages = ["synth", "place"].map(id => ({ id, status: "pending" }));
  assert.deepEqual(hydrateStages(stages, [], runs[0], true).map(n => n.status), ["succeeded", "pending"]);
  assert.equal(signature({ a: { c: 0, d: 2 }, b: 2 }), signature({ b: 2, a: { d: 2, c: 0 } }));
  assert.notEqual(signature(["a", "b"]), signature(["b", "a"]));
});

test("friendly messages and Docker mount validation", () => {
  assert.equal(friendlyError("Error: configuration error: runtime execution error: No clock"), "No clock");
  assert.equal(friendlyError(new Error("Invalid input: try again")), "Invalid input: try again");
  for (const value of ["/data:/pdk:ro", "C:\\PDK data:/pdk:rw", "/dir:/opt"]) assert.ok(validMount(value));
  for (const value of ["host", ":empty", "/host:", "a:b", "/host:/data:bad"]) assert.ok(!validMount(value));
});

test("HTTP and Tauri fingerprint the same project manifest, including unsaved settings", async t => {
  const { projects } = await load("demo.ts");
  const { HttpTransport } = await load("transport/client.ts");
  const req = { project: { ...projects[0], config: { clock_period_ns: 6 } } };
  const result = { sources_fingerprint: "abcd" };
  t.mock.method(globalThis, "fetch", async (path, init) => {
    assert.equal(path, "/api/project/fingerprint");
    assert.equal(init.method, "POST");
    assert.deepEqual(JSON.parse(init.body), JSON.parse(JSON.stringify(req)));
    return Response.json(result);
  });
  assert.deepEqual(await new HttpTransport().fingerprintProject(req), result);
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => {
    assert.equal(cmd, "fingerprint_project");
    assert.deepEqual(args, { req });
    return result;
  } } };
  t.after(() => { delete globalThis.window; });
  assert.deepEqual(await (await createClient()).fingerprintProject(req), result);
});

test("mock fingerprints respond to disk content and build settings, ignoring name and testbenches", async () => {
  const { projects } = await load("demo.ts");
  const { MockTransport } = await load("transport/mockClient.ts");
  const client = new MockTransport();
  const project = projects[0];
  const hash = async changes => (await client.fingerprintProject({ project: { ...project, ...changes } })).sources_fingerprint;
  const before = await hash();
  assert.match(before, /^[0-9a-f]{64}$/);
  assert.equal(await hash({ name: "Renamed", sim_files: ["tb.v"] }), before);
  assert.notEqual(await hash({ config: { clock_period_ns: 5.25 } }), before);
  const path = project.source_files[0];
  const { content } = await client.readWorkspaceFile(path);
  await client.writeWorkspaceFile(path, content + "\n// changed on disk");
  assert.notEqual(await hash(), before);
  await client.writeWorkspaceFile(path, content);
  assert.equal(await hash(), before);
});
