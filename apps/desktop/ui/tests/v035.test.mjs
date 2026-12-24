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
const { limits, clampSize, resetLayout, Splitter } = await load("Splitter.tsx");
const { hydrateStages } = await load("flowHistory.ts");
const { panelNames, readWindow, splitTabs, windowTitle } = await load("windows.ts");
const { PanelBar } = await load("PanelBar.tsx");
const { channelName, logOffset } = await load("panelSync.ts");

test("splitter bounds, orientation, keyboard targets and scoped layout reset", t => {
  const nav = limits("navigator", 1200, 900);
  assert.equal(clampSize(nav, -10), 180);
  assert.equal(clampSize(nav, 640), 420);
  const dock = limits("dock", 1200, 900);
  assert.equal(clampSize(dock, 1000), 630);
  assert.equal(clampSize(dock, 80), 110);
  assert.ok(dock.row && dock.reverse);
  for (const pane of ["sources", "layers", "browser", "config"]) {
    assert.equal(limits(pane, 400, 580).row, true);
    assert.equal(limits(pane, 650, 580).row, false);
    const handle = renderToStaticMarkup(createElement(Splitter, { pane }));
    assert.match(handle, /role="separator"/);
    assert.match(handle, /tabindex="0"/i);
  }
  const storage = { "openhighway.layout.dock": "240", "openhighway.layout.layers.stacked": "240", other: "untouched" };
  globalThis.localStorage = { ...storage, removeItem(key) { delete this[key]; } };
  globalThis.window = new EventTarget();
  t.after(() => { delete globalThis.window; delete globalThis.localStorage; });
  let resets = 0;
  window.addEventListener("openhighway-reset-layout", () => resets++);
  resetLayout();
  assert.equal(resets, 1);
  assert.deepEqual(Object.values(localStorage).filter(v => typeof v === "string"), ["untouched"]);
});

test("Split View keeps two unique tabs while switching or swapping either side", () => {
  assert.deepEqual(splitTabs("Sources", "Layout", "Layout"), { primary: "Layout", secondary: "Sources" });
  assert.deepEqual(splitTabs("Sources", "Layout", "Sweep"), { primary: "Sweep", secondary: "Layout" });
  assert.equal(splitTabs("Sources", undefined, "Layout").secondary, undefined);
  assert.equal(limits("split", 1000, 600).initial, 497);
});

test("all detached routes render compact standalone panel headers and scoped window titles", () => {
  for (const [panel, name] of Object.entries(panelNames)) {
    const route = readWindow("?detached=" + panel + "&projectPath=a%20b.ohw&doc=chip%2B1.def&projectId=p");
    assert.deepEqual(route, { panel, path: "a b.ohw", doc: "chip+1.def", projectId: "p" });
    const html = renderToStaticMarkup(createElement(PanelBar, { panel, name: "MyChip", connected: true }));
    assert.ok(html.includes(name.replace("&", "&amp;")));
    assert.match(html, /MyChip.*Connected.*Dock back/);
    assert.doesNotMatch(html, /Flow Navigator|<header/);
    assert.equal(windowTitle("MyChip", true, panel), name + " — MyChip");
  }
  assert.equal(readWindow("?detached=constructor"), undefined);
  assert.equal(windowTitle("MyChip", true), "MyChip* — OpenHIGHWAY");
  assert.equal(windowTitle("MyChip", false), "MyChip — OpenHIGHWAY");
});

test("sync sends only appended logs and restarts at zero for a different run or a clear", () => {
  const lines = [{ text: "1" }, { text: "2" }];
  assert.equal(channelName, "openhighway-sync");
  assert.equal(logOffset(lines, [...lines, { text: "3" }]), 2);
  assert.equal(logOffset(lines, structuredClone(lines)), 0);
  assert.equal(logOffset(lines, []), 0);
});

test("reopened stages respect checkpoint dependencies and partial or failed run history", () => {
  const nodes = ["synth", "place", "route", "finish"].map((id, i, names) =>
    ({ id, status: "pending", depends_on: i ? [names[i - 1]] : [] }));
  const checkpoints = [{ node_id: "place" }];
  const completed = (run, latest) => hydrateStages(nodes, checkpoints, run, latest)
    .filter(n => n.status === "succeeded").map(n => n.id);
  assert.deepEqual(completed(), ["synth", "place"]);
  assert.deepEqual(completed({ label: "MyChip (to synth)", succeeded: true }, false), ["synth"]);
  assert.deepEqual(completed({ label: "MyChip", succeeded: true }), nodes.map(n => n.id));
  assert.deepEqual(completed({ label: "MyChip", succeeded: false }, false), []);
  assert.equal(nodes[0].status, "pending");
});

test("HTTP, Mock and Tauri open panels, set titles and cancel LVS with contract arguments", async t => {
  const calls = [];
  const mock = await createClient();
  t.mock.method(globalThis, "fetch", async (url, options) => {
    calls.push([url, options.method, options.body]);
    return Response.json({ cancelled: true });
  });
  const http = await createClient();
  assert.deepEqual(calls.shift(), ["/api/hw", "GET", undefined]);
  globalThis.document = {};
  globalThis.window = { open: (...args) => { calls.push(args); return {}; } };
  t.after(() => { delete globalThis.window; delete globalThis.document; });
  const req = { panel: "layout", title: "Layout — MyChip", project_id: "a/b", project_path: "dir/a & b.ohw", document_id: "x#y.gds" };
  for (const client of [mock, http]) {
    assert.equal((await client.openDetachedWindow(req)).label, "panel-layout");
    const [url, name, features] = calls.pop();
    assert.equal(readWindow(url).path, req.project_path);
    assert.equal(readWindow(url).doc, req.document_id);
    assert.equal(new URLSearchParams(url).get("mode"), client.mode);
    assert.equal(name, "openhighway-panel-layout");
    assert.equal(features, "popup,width=1180,height=780");
    await client.setWindowTitle(client.mode);
    assert.equal(document.title, client.mode);
  }
  await http.cancelPostLvs("a/b");
  assert.deepEqual(calls.pop(), ["/api/signoff/lvs/cancel/a%2Fb", "POST", undefined]);
  window.__TAURI_INTERNALS__ = { invoke: async (...args) => { calls.push(args.slice(0, 2)); return true; } };
  const native = await createClient();
  await native.openDetachedWindow(req);
  await native.setWindowTitle(req.title);
  await native.cancelPostLvs("a/b");
  await native.closeDetachedWindow("panel-layout");
  assert.deepEqual(calls, [["open_detached_window", { req }], ["set_window_title", { title: req.title }],
    ["cancel_post_lvs", { projectId: "a/b" }], ["close_detached_window", { label: "panel-layout" }]]);
});

test("mock LVS streams milestones, isolates projects and stops cleanly on cancel", async () => {
  const client = await createClient();
  const events = [];
  let progress;
  const first = new Promise(resolve => { progress = resolve; });
  const unsubscribe = client.subscribeEvents(event => { events.push(event); progress(); });
  const job = client.runPostLvs({ project });
  await first;
  assert.equal(events[0].run_id, "lvs-" + project.id);
  assert.equal(events[0].lines[0].node_id, "lvs");
  assert.match(events[0].lines[0].text, /netlist/);
  assert.equal((await client.cancelPostLvs("other")).cancelled, false);
  assert.equal((await client.cancelPostLvs(project.id)).cancelled, true);
  await assert.rejects(job, /cancelled/);
  assert.equal((await client.cancelPostLvs(project.id)).cancelled, false);
  unsubscribe();
});
