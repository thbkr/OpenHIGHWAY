import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient, HttpTransport, projectConflict } = await load("transport/client.ts");
const { MockTransport } = await load("transport/mockClient.ts");

const stamp = "2026-06-01T07:08:09.123456Z";
const project = {
  id: "chip", name: "Chip", backend_id: "orfs", domain: "digital", pdk: "sky130hd", top_module: "chip", config: {},
  target: { kind: "local" }, macros: [], source_files: ["chip.v"], sim_files: [], created_at: stamp, updated_at: stamp,
};
const token = "conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded";
const sha256 = text => createHash("sha256").update(text).digest("hex");
const rejects = promise => promise.then(() => assert.fail("The save was not refused."), e => e);

test("HTTP sends expected_file_hash only when a hash is given", async t => {
  const bodies = [];
  t.mock.method(globalThis, "fetch", async (url, { body }) => {
    bodies.push([url, JSON.parse(body)]);
    return Response.json({ path: "chip.ohw", updated_at: stamp, file_hash: "b".repeat(64) });
  });
  const http = new HttpTransport();
  const saved = await http.saveProject("chip.ohw", project, "a".repeat(64));
  assert.equal(saved.file_hash, "b".repeat(64));
  await http.saveProject("chip.ohw", project);
  await http.saveProjectAs("copy.ohw", project);
  assert.deepEqual(bodies, [
    ["/api/project/save", { path: "chip.ohw", project, expected_file_hash: "a".repeat(64) }],
    ["/api/project/save", { path: "chip.ohw", project }],
    ["/api/project/save-as", { path: "copy.ohw", project }]]);
});

test("Tauri sends expectedFileHash only when a hash is given", async t => {
  const calls = [];
  // The native bridge serializes the arguments, which drops undefined ones.
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => { calls.push([cmd, JSON.parse(JSON.stringify(args))]); return {}; } } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  await tauri.saveProject("/away/chip.ohw", project, "a".repeat(64));
  await tauri.saveProject("/away/chip.ohw", project);
  await tauri.saveProjectAs("/away/copy.ohw", project);
  assert.deepEqual(calls, [
    ["save_project", { path: "/away/chip.ohw", project, expectedFileHash: "a".repeat(64) }],
    ["save_project", { path: "/away/chip.ohw", project }],
    ["save_project_as", { path: "/away/copy.ohw", project }]]);
});

test("the conflict token is found in the errors of both transports", async t => {
  let reply = [409, { error: token }];
  t.mock.method(globalThis, "fetch", async () => Response.json(reply[1], { status: reply[0] }));
  const http = new HttpTransport();
  const refused = await rejects(http.saveProject("chip.ohw", project, "a"));
  assert.equal(refused.status, 409);
  assert.equal(projectConflict(refused), true);
  // Other conflicts and failures stay ordinary errors.
  reply = [409, { error: "conflict: 'chip.json' exists and is not an OpenHIGHWAY project, so it is not replaced" }];
  assert.equal(projectConflict(await rejects(http.saveProject("chip.json", project, "a"))), false);
  reply = [500, { error: "No space left on device" }];
  assert.equal(projectConflict(await rejects(http.saveProject("chip.ohw", project, "a"))), false);

  // Tauri rejects with the plain string.
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async cmd => { if (cmd === "save_project") throw token; } } };
  t.after(() => { delete globalThis.window; });
  const tauri = await createClient();
  assert.equal(projectConflict(await rejects(tauri.saveProject("/away/chip.ohw", project, "a"))), true);
  assert.equal(projectConflict(undefined), false);
});

test("the mock returns the SHA-256 of the project file whenever it opens or writes one", async () => {
  const client = new MockTransport();
  const onDisk = async path => sha256((await client.readWorkspaceFile(path)).content);
  const opened = [
    await client.openProject("picorv32.ohw"),
    await client.createProject({ name: "Fresh", domain: "digital", backend_id: "orfs", pdk: "sky130hd", destination_dir: "fresh", import_paths: [] }),
    await client.createFromTemplate("counter_sky130_orfs", "example", "Counter"),
  ];
  for (const { path, file_hash } of opened) {
    assert.match(file_hash, /^[0-9a-f]{64}$/);
    assert.equal(file_hash, await onDisk(path));
  }
  const copy = await client.saveProjectAs("copy", project);
  assert.equal(copy.path, "copy.ohw");
  assert.equal(copy.file_hash, await onDisk("copy.ohw"));
});

test("the mock refuses a stale hash, accepts consecutive saves, and overwrites without one", async () => {
  const client = new MockTransport();
  const read = async () => (await client.readWorkspaceFile("picorv32.ohw")).content;
  const opened = await client.openProject("picorv32.ohw");
  const save = (name, hash) => client.saveProject("picorv32.ohw", { ...opened.project, name }, hash);
  const first = await save("One", opened.file_hash);
  const second = await save("Two", first.file_hash);
  assert.equal(JSON.parse(await read()).project.name, "Two");

  // Any other bytes count, so a damaged file is not replaced by accident either.
  for (const content of [(await read()).replace("Two", "Theirs"), "<<<<<<< HEAD\n"]) {
    await client.writeWorkspaceFile("picorv32.ohw", content);
    assert.equal(projectConflict(await rejects(save("Mine", second.file_hash))), true);
    assert.equal(await read(), content);
  }
  const forced = await save("Mine");
  assert.equal(JSON.parse(await read()).project.name, "Mine");
  await save("Again", forced.file_hash);

  const last = (await client.openProject("picorv32.ohw")).file_hash;
  await client.deleteWorkspaceEntry("picorv32.ohw");
  assert.equal(projectConflict(await rejects(save("Mine", last))), true);
  await save("Mine");
  assert.equal(JSON.parse(await read()).project.name, "Mine");

  // Save As still protects files that are not projects.
  await client.writeWorkspaceFile("notes.ohw", "not a project");
  assert.equal(projectConflict(await rejects(client.saveProjectAs("notes.ohw", project))), false);
});
