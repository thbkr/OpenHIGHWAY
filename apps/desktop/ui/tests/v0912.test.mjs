import { after, test } from "node:test";
import assert from "node:assert/strict";
import { EditorState } from "@codemirror/state";
import { history, undo, redo } from "@codemirror/commands";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { instanceLabels } = await load("DeviceInspector.tsx");
const { dispatchHistory, registerHistory, trackFieldEdit } = await load("desktopInput.ts");
const { flowConnection } = await load("useFlow.ts");
const { nodeRank, outputNodes } = await load("nodeNames.ts");
const { sweptSignals } = await load("waveformModel.ts");
const { readSource, editSource, diskText, externalSource, sourceHistory } = await load("sourceText.ts");

test("nested DC sweeps rank the underlying node and retain every selected output curve", () => {
  const suffixes = [" (temp=-40C)", " (v(vdd)=1.6V)", " (i(ibias)=10.5uA)", " [1]"];
  const curves = node => suffixes.map(suffix => {
    const name = "v(" + node + ")" + suffix;
    return { id: "dc1." + name, scope: "dc1", name, kind: "voltage", domain: "analog" };
  });
  const chosen = outputNodes({ config: { output_node: "V(Sense)" } });
  const signals = [];
  for (const [node, rank] of [["vin", 5], ["vdd", 6], ["x1.mid", 4], ["sense", 3], ["out", 1]]) {
    for (const signal of curves(node)) {
      assert.equal(nodeRank(signal.name), rank, signal.name);
      assert.equal(nodeRank(signal.name, chosen), node === "sense" ? 0 : rank, signal.name);
      signals.push(signal);
    }
  }
  assert.deepEqual(sweptSignals(signals, []), curves("out"));
  assert.deepEqual(sweptSignals(signals, chosen), curves("sense"));
});

test("only whitespace-separated sweep labels and indices are removed from node names", () => {
  for (const name of ["count[7:0]", "count[1]", "count (raw)"]) {
    assert.deepEqual(outputNodes({ config: { output_node: name } }), [name]);
    assert.equal(nodeRank("v(" + name + ") [12]", [name]), 0);
  }
});

test("instance labels drop redundant hierarchy and preserve distinct original names on collisions", () => {
  const nfet = ".msky130_fd_pr__nfet_g5v0d10v5";
  const pfet = ".msky130_fd_pr__pfet_g5v0d10v5";
  const names = ["m.xdut.xbg.xms3" + nfet, "m.xdut.xreg.xmt" + pfet, "q.xdut.xref.q1",
    "m.xdut.xpair.x1" + nfet, "m.xdut.xpair.x1" + pfet, "xamp.m1", "m.xdut.xamp.m1", "m1"];
  const labels = instanceLabels(names.map(instance => ({ instance })));
  assert.deepEqual([...labels.values()], ["xms3", "xmt", "q1", ...names.slice(3)]);
});

test("a live stream needs no plan, but runs require the currently subscribed graph", () => {
  const graph = { id: "chip" };
  assert.deepEqual(flowConnection({}), { connected: true, disconnected: false, planReady: false });
  assert.equal(flowConnection(undefined, graph).connected, false);
  assert.equal(flowConnection(null, graph).disconnected, true);
  assert.equal(flowConnection({ graph }, { ...graph }).planReady, false);
  assert.equal(flowConnection({ graph }, graph).planReady, true);
});

test("only a native history no-op outside a dialog falls back to visible floorplan controls", t => {
  globalThis.HTMLElement = class {};
  globalThis.getComputedStyle = e => e;
  t.after(() => { delete globalThis.document; delete globalThis.getComputedStyle; delete globalThis.HTMLElement; });
  const field = Object.assign(new HTMLElement(), { value: "", selectionStart: 0, selectionEnd: 0,
    matches: () => true, closest: () => null });
  const controls = {}, hidden = { hidden: true }, commands = [];
  registerHistory(controls, cmd => commands.push(cmd));
  registerHistory(hidden, () => assert.fail("hidden stack"));
  globalThis.document = { activeElement: field, execCommand: () => true,
    querySelector: () => null, querySelectorAll: () => [hidden, controls] };
  trackFieldEdit({ type: "input", target: field });
  dispatchHistory("undo");
  dispatchHistory("redo");
  document.execCommand = () => { field.value = "typed"; };
  dispatchHistory("redo");
  document.execCommand = () => { field.selectionEnd = 2; };
  dispatchHistory("undo");
  document.querySelector = () => ({ open: true });
  dispatchHistory("undo");
  assert.deepEqual(commands, ["undo", "redo"]);
});

function editor(content) {
  let buffer = { ...readSource(content), version: 1 };
  const view = {
    state: EditorState.create({ doc: buffer.text, extensions: [history(), sourceHistory(() => buffer)] }),
    dispatch(tr) {
      buffer = editSource(buffer, { startState: tr.startState, state: tr.state, changes: tr.changes, transactions: [tr] });
      view.state = tr.state;
    },
  };
  return {
    edit: changes => view.dispatch(view.state.update({ changes, userEvent: "input.paste" })),
    undo: () => assert.ok(undo(view)),
    redo: () => assert.ok(redo(view)),
    save() {
      content = diskText(externalSource(buffer, content));
      buffer = { ...buffer, ...readSource(content), origins: undefined };
      return content;
    },
  };
}

for (const [major, minor] of [["\n", "\r\n"], ["\r\n", "\n"]]) {
  const original = "a" + major + "b" + minor + "c" + major;
  const deleted = "a" + major + "c" + major;
  const label = minor === "\n" ? "LF" : "CRLF";
  test("restoring a minority " + label + " break after saving a deletion also supports redo", () => {
    const file = editor(original);
    file.edit({ from: 2, to: 4 });
    assert.equal(file.save(), deleted);
    file.undo();
    assert.equal(file.save(), original);
    file.redo();
    assert.equal(file.save(), deleted);
  });

  test("undoing a deletion keeps an unrelated edit and the original " + label + " break", () => {
    const file = editor(original);
    file.edit({ from: 0, to: 1, insert: "A" });
    file.edit({ from: 2, to: 4 });
    file.undo();
    assert.equal(file.save(), "A" + original.slice(1));
  });
}
