import { after, test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { EditorState } from "@codemirror/state";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { createClient, HttpTransport } = await load("transport/client");
const { MockTransport } = await load("transport/mockClient");
const { listenForHistory, dispatchHistory, registerHistory } = await load("desktopInput");
const { readSource, externalSource, diskText, editSource } = await load("sourceText");
const { filelistSnapshot, restoreFilelist } = await load("rtlTools");
const { discardViews, importMacro, recreateViews } = await load("macroImport");
const { runResult } = await load("jobStatus");

test("startup warning is optional on older desktop builds and absent on HTTP and mock", async t => {
  assert.equal(await new HttpTransport().getStartupWarning(), null);
  assert.equal(await new MockTransport().getStartupWarning(), null);
  const warning = "Documents is read-only. Using /tmp/OpenHIGHWAY";
  globalThis.window = { __TAURI_INTERNALS__: { async invoke(name) {
    assert.equal(name, "get_startup_warning");
    return warning;
  } } };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  assert.equal(await client.getStartupWarning(), warning);
  window.__TAURI_INTERNALS__.invoke = async () => { throw Error("Unknown command"); };
  assert.equal(await client.getStartupWarning(), null);
});

test("menu commands prioritize the focused editor and ignore hidden controls", t => {
  assert.equal(listenForHistory(), undefined);
  globalThis.HTMLElement = class {};
  globalThis.getComputedStyle = e => e;
  t.after(() => { delete globalThis.HTMLElement; delete globalThis.getComputedStyle; delete globalThis.document; });
  const hits = [], pane = {}, cm = {}, controls = {};
  const field = Object.assign(new HTMLElement(), { parentElement: pane, matches: () => true, closest: () => cm });
  globalThis.document = { activeElement: field, execCommand: cmd => { field.value = "restored"; hits.push("input " + cmd); },
    querySelector: () => null, querySelectorAll: () => [controls] };
  const remove = registerHistory(cm, cmd => hits.push("cm " + cmd));
  registerHistory(controls, cmd => hits.push("plan " + cmd));
  dispatchHistory("undo");
  remove();
  field.closest = () => null;
  dispatchHistory("redo");
  pane.hidden = true;
  dispatchHistory("undo");
  controls.hidden = true;
  for (const hidden of [{ hidden: true }, { inert: true }, { display: "none" }, { visibility: "hidden" }]) {
    field.parentElement = hidden;
    dispatchHistory("redo");
  }
  assert.deepEqual(hits, ["cm undo", "input redo", "plan undo"]);
});

function edit(source, changes) {
  const startState = EditorState.create({ doc: source.text });
  const transaction = startState.update({ changes });
  return editSource(source, { startState, state: transaction.state, changes: transaction.changes });
}

test("mixed EOL follows duplicate lines through multiple insertions, deletion and an external EOL change", () => {
  const original = "a\r\na\nb\nc\r\nd\n";
  const open = { ...readSource(original), version: 1 };
  assert.equal(open.mixed, true);
  assert.equal(diskText(open), original);
  const more = edit(open, [{ from: 0, insert: "a\n" }, { from: 6, insert: "x\n" }]);
  assert.equal(diskText(more), "a\na\r\na\nb\nx\nc\r\nd\n");
  const fewer = edit(more, { from: 4, to: 6 });
  assert.equal(diskText(fewer), "a\na\r\nb\nx\nc\r\nd\n");
  const peer = externalSource(fewer, "a\na\nb\r\nc\nd\r\n");
  assert.equal(diskText(peer), "a\na\nb\r\nx\nc\nd\r\n");
  const crlf = readSource("a\r\nb\nc\r\nd");
  assert.equal(diskText(edit(crlf, { from: 4, insert: "new\n" })), "a\r\nb\nnew\r\nc\r\nd");
});

test("Enter after a minority ending preserves that line, including across a save", () => {
  const open = readSource("first\r\nsecond\nthird\n");
  const expected = "first\r\nnew\nsecond\nthird\n";
  assert.equal(diskText(edit(open, { from: 5, insert: "\nnew" })), expected);
  assert.equal(diskText({ ...open, text: "first\nnew\nsecond\nthird\n" }), expected);
  assert.equal(diskText(readSource(expected)), expected);
  assert.equal(diskText(edit(readSource(expected), { from: 5, to: 9 })), diskText(open));
});

test("filelist undo restores exact compile order and only the opted-in defines", () => {
  const sources = ["z.sv", "rtl/A.sv", "a.sv", "last.v"];
  for (const key of [undefined, "verilog_defines", "VERILOG_DEFINES"]) {
    const before = { source_files: [...sources], config: { verilog_defines: "TEST" } };
    const saved = filelistSnapshot(before, key);
    const project = { source_files: before.source_files.reverse(), config: { clock: 7, verilog_defines: "NEW" } };
    if (key) project.config[key] = "NEW";
    assert.deepEqual(restoreFilelist(project, saved), { source_files: sources,
      config: { clock: 7, verilog_defines: key === "verilog_defines" ? "TEST" : "NEW" } });
  }
});

test("only owned, unreferenced macro revisions are discarded and redo can reimport them", async () => {
  const versions = [], deleted = [], imported = [], entries = [];
  const client = {
    async importFilesToWorkspace({ source_paths, target_dir }) {
      if (!target_dir.includes("views-")) return { imported_paths: [], skipped: ["already exists"] };
      imported.push(target_dir);
      return { imported_paths: source_paths.map(name => target_dir + "/" + name), skipped: [] };
    },
    async listWorkspaceTree() { return entries; },
    async readWorkspaceFile() { return { content: JSON.stringify({ project: { macros: [ref] } }) }; },
    async deleteWorkspaceEntry(dir, recursive) { deleted.push([dir, recursive]); return { deleted: true }; },
  };
  const pack = { projectPath: "old/chip.ohw", result: { macro_reference: { name: "ram", lef_path: "ram.lef", gds_path: "ram.gds" } } };
  const { macro_reference: ref } = await importMacro(client, pack, "top.ohw", async () => true, v => versions.push(v));
  const [dir] = imported;
  assert.match(dir, /^macros\/ram\/views-/);
  await discardViews(client, { source_files: [ref.lef_path] }, versions);
  entries.push({ path: "sibling.ohw" });
  await discardViews(client, {}, versions);
  entries[0] = { path: dir + "/extra.lib" };
  await discardViews(client, {}, versions);
  assert.deepEqual(deleted, []);
  entries.pop();
  await recreateViews(client, await discardViews(client, {}, versions));
  assert.deepEqual(deleted, [[dir, true]]);
  assert.deepEqual(imported, [dir, dir]);
  client.deleteWorkspaceEntry = async () => { throw Error("denied"); };
  assert.deepEqual(await discardViews(client, {}, versions), []);
});

test("Retina backing dimensions retain the 2x ceiling up to 2048 CSS pixels", () => {
  const layout = readFileSync("src/Layout.tsx", "utf8");
  assert.match(layout, /Math.min\(devicePixelRatio, 2, 4096 \/ Math.max\(canvas.clientWidth, canvas.clientHeight\)\)/);
});

test("violation summaries retain full counts and use a single-line ellipsis", () => {
  const result = runResult({ succeeded: true, metrics: { digital: { drc_violations: 999 },
    extra: { max_cap_violations: 456 } } });
  assert.match(result.text, /456 Capacitance violations · 999 DRC violations/);
  const css = readFileSync("src/style.css", "utf8");
  assert.match(css, /footer \.job-summary\s*\{[^}]*overflow: hidden; text-overflow: ellipsis; white-space: nowrap/);
});
