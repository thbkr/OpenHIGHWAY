import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  esbuild: { jsx: "automatic" }, server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { instanceLabels } = await load("DeviceInspector.tsx");
const { dispatchHistory, registerHistory, trackFieldEdit } = await load("desktopInput.ts");
const { emptyHistory, record, step } = await load("undoStack.ts");
const { addToDesign, isFilelist } = await load("newFile.ts");
const { Navigator } = await load("FlowPanels.tsx");

const labels = names => [...instanceLabels(names.map(instance => ({ instance }))).values()];

test("dual OTA and deep LDO devices keep only the suffix needed to distinguish siblings", () => {
  const mos = path => "m.xdut." + path + ".msky130_fd_pr__nfet_01v8";
  assert.deepEqual(labels([mos("xafe.xota1.xm1"), mos("xafe.xota2.xm1")]), ["xota1.xm1", "xota2.xm1"]);
  const ldo = ["xbg", "xreg"].flatMap(block => [1, 2, 3, 4].map(i => block + ".xm" + i));
  assert.deepEqual(labels(ldo.map(path => mos("xcore." + path))), ldo);
  const mixed = ["xa.xbg.xm1", "xb.xbg.xm1", "xreg.xm1", "xm1"];
  assert.deepEqual(labels(mixed.map(mos)), mixed);
  assert.deepEqual(labels(mixed.toReversed().map(mos)), mixed.toReversed());
});

test("unique leaves stay short and identical cleaned paths fall back to raw device names", () => {
  const leaf = Array.from({ length: 26 }, (_, i) => "xm_out_" + String(i + 1).padStart(2, "0"));
  const names = leaf.map(id => "m.xdut.xbias_generator_core.xcurrent_mirror_left." + id + ".msky130_fd_pr__nfet_01v8");
  assert.deepEqual(labels(names), leaf);
  assert.deepEqual(labels([...names, "q.xdut.xreg.q1"]), [...leaf, "q1"]);
  assert.deepEqual(labels(["m.xdut.xamp.x1", "m.xdut.xamp.x10"]), ["x1", "x10"]);
  assert.deepEqual(labels(["m.xdut.xamp", "m.xdut.xamp.x1"]), ["xamp", "x1"]);
  assert.deepEqual(labels([names[0]]), [leaf[0]]);
  assert.deepEqual(labels([names[0], names[1], leaf[0]]), ["xcurrent_mirror_left.xm_out_01", leaf[1], leaf[0]]);
  const collision = [names[0], names[0].replace("nfet", "pfet"), names[0].replace(/^m\./, "q.")];
  assert.deepEqual(labels(collision), collision);
});

function floorplanFields(t) {
  globalThis.HTMLElement = class {};
  globalThis.getComputedStyle = e => e;
  t.after(() => { delete globalThis.document; delete globalThis.HTMLElement; delete globalThis.getComputedStyle; });
  const root = {}, controls = {}, hits = [];
  const field = value => Object.assign(new HTMLElement(), { value, matches: () => true,
    closest: selector => selector === ".floorplan" ? root : null });
  const margin = field("350"), cell = field("");
  registerHistory(controls, cmd => hits.push("plan " + cmd));
  globalThis.document = { querySelector: () => null, querySelectorAll: () => [controls],
    execCommand(cmd) { hits.push("native " + cmd); document.activeElement = margin; } };
  function focus(target) {
    document.activeElement = target;
    trackFieldEdit({ type: "focus", target });
  }
  function edit(target, value) {
    target.value = value;
    trackFieldEdit({ type: "input", target });
  }
  return { margin, cell, focus, edit, hits, controls };
}

test("untouched fields bypass WebKit history and native focus changes never undo a second time", t => {
  const { margin, cell, focus, hits } = floorplanFields(t);
  focus(margin);
  trackFieldEdit({ type: "input", target: margin });
  focus(cell);
  dispatchHistory("undo");
  assert.equal(document.activeElement, cell);
  focus(margin);
  dispatchHistory("redo");
  focus(cell);
  cell.value = "edited";
  trackFieldEdit({ type: "input", target: cell });
  dispatchHistory("undo");
  assert.deepEqual(hits, ["plan undo", "plan redo", "native undo"]);
});

test("Cmd+Z clears Cell Override then restores the deleted pad without undoing Pad Ring Margin", t => {
  const { margin, cell, focus, edit, hits, controls } = floorplanFields(t);
  focus(margin);
  edit(margin, "360");
  let pads = ["pad1", "pad2"];
  const history = record(emptyHistory, pads);
  pads = pads.slice(0, 1);
  registerHistory(controls, command => {
    hits.push("plan " + command);
    pads = step(history, pads, command === "redo").value;
  });
  focus(cell);
  edit(cell, "abc");
  document.execCommand = command => {
    hits.push("native " + command);
    if (cell.value === "") return focus(margin);
    cell.value = "";
    trackFieldEdit({ type: "input", inputType: "historyUndo", target: cell });
  };
  dispatchHistory("undo");
  assert.equal(cell.value, "");
  assert.deepEqual(hits, ["native undo"]);
  assert.deepEqual(pads, ["pad1"]);
  dispatchHistory("undo");
  assert.deepEqual(hits, ["native undo", "plan undo"]);
  assert.deepEqual(pads, ["pad1", "pad2"]);
  assert.equal(document.activeElement, cell);
  assert.equal(margin.value, "360");
});

test("native undo stays in a field until its focus value returns, even with delayed history events", t => {
  const { margin, focus, edit, hits } = floorplanFields(t);
  focus(margin);
  edit(margin, "360");
  edit(margin, "370");
  const values = ["360", "350"];
  document.execCommand = command => {
    hits.push("native " + command);
    edit(margin, values.shift());
  };
  dispatchHistory("undo");
  assert.equal(margin.value, "360");
  dispatchHistory("undo");
  assert.equal(margin.value, "350");
  for (const inputType of ["historyUndo", "historyRedo"]) {
    trackFieldEdit({ type: "input", inputType, target: margin });
    dispatchHistory("undo");
  }
  assert.deepEqual(hits, ["native undo", "native undo", "plan undo", "plan undo"]);
});

test("native history cannot reenter dispatch and an exception releases the guard", t => {
  const { cell, focus, edit, hits } = floorplanFields(t);
  focus(cell);
  edit(cell, "abc");
  document.execCommand = () => {
    dispatchHistory("undo");
    throw Error("native failure");
  };
  assert.throws(() => dispatchHistory("undo"), /native failure/);
  document.execCommand = command => hits.push("native " + command);
  dispatchHistory("undo");
  dispatchHistory("undo");
  assert.deepEqual(hits, ["native undo", "plan undo", "plan undo"]);
});

test("browser recognizes filelists regardless of case and new files never default to raw .f sources", () => {
  for (const path of ["sources/rtl/design.f", "rtl\\chip.F"]) {
    assert.ok(isFilelist(path));
    assert.equal(addToDesign(path, false), false);
    assert.equal(addToDesign(path, true), false);
  }
  assert.equal(isFilelist("rtl/design.f.sv"), false);
  assert.equal(addToDesign("rtl/design.f.sv", false), true);
});

test("Flow Navigator separates partial status from outdated and review notices", () => {
  function status(props) {
    const run = { target_node_id: "synth", succeeded: true };
    const html = renderToStaticMarkup(createElement(Navigator, { nodes: [], checkpoints: [], run, ...props }));
    return html.split('class="progress">')[1].split("<div>")[0].replace(/<[^>]+>/g, "");
  }
  assert.equal(status({ outdated: true }), "Outdated · inputs changed since latest run · Partial (synth)");
  assert.equal(status({ outdated: true, live: true }), "Partial (synth)");
  assert.equal(status({ reviewNumber: 2 }), "Workspace checkpoints hidden for Run #2 · Partial (synth)");
});
