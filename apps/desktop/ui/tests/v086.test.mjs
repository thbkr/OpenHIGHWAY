import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { claimOwner, createPanelOrder, openingOwner } = await vite.ssrLoadModule("/src/panelSync.ts");

test("a delayed context cannot undo a detached edit before or after its echo", () => {
  const order = createPanelOrder();
  assert.equal(order.accept("chip", 1), true);
  const edit = order.sent("chip");
  assert.equal(order.accept("chip", 3), false);
  assert.equal(order.accept("previous", 2), false);
  assert.equal(order.accept("chip", 5, edit), true);
  assert.equal(order.accept("chip", 4), false);
  assert.equal(order.accept("chip", 5, edit), false);
});

test("typing twice requires the latest acknowledgement, even when React batches edits", () => {
  const order = createPanelOrder();
  const first = order.sent("chip");
  const second = order.sent("chip");
  assert.equal(order.accept("chip", 1, first), false);
  assert.equal(order.accept("chip", 2, second), true);
  order.sent("chip");
  const last = order.sent("chip");
  assert.equal(order.accept("chip", 3, last), true);
});

test("main-window changes apply immediately after acknowledgement or in place of an older echo", () => {
  const order = createPanelOrder();
  const edit = order.sent("chip");
  assert.equal(order.accept("chip", 2, edit), true);
  assert.equal(order.accept("chip", 3, edit), true);
  const reload = order.sent("chip");
  assert.equal(order.accept("chip", 4, edit), false);
  assert.equal(order.accept("chip", 6, reload), true);
  assert.equal(order.accept("chip", 5, reload), false);
});

test("a project switch supersedes a pending edit and a late echo cannot switch back", () => {
  const order = createPanelOrder();
  const edit = order.sent("chip");
  assert.equal(order.accept("copy", 3), true);
  assert.equal(order.accept("chip", 2, edit), false);
  assert.equal(order.accept("chip", 4), true);
});

test("a reloaded main window counts from the start again and must confirm a pending edit", () => {
  const order = createPanelOrder();
  assert.equal(order.accept("chip", 9), true);
  assert.equal(order.restart(), false);
  assert.equal(order.accept("chip", 1), true);
  order.sent("chip");
  assert.equal(order.restart(), true);
  const again = order.sent("chip");
  assert.equal(order.accept("chip", 1), false);
  assert.equal(order.accept("chip", 2, again), true);
  assert.equal(order.restart(), false);
});

test("a main window keeps its ID when it is reloaded, and a copy of its tab gets another one", () => {
  const load = (stored) => {
    const listeners = {};
    const storage = {
      getItem: key => stored.get(key) ?? null, setItem: (key, value) => stored.set(key, value), removeItem: key => stored.delete(key),
    };
    globalThis.window = { addEventListener: (type, f) => { listeners[type] = f; } };
    globalThis.sessionStorage = storage;
    claimOwner();
    return { id: window.openHighwayOwner, stored, fire: type => {
      globalThis.sessionStorage = storage;
      listeners[type]();
    } };
  };
  try {
    const first = load(new Map());
    assert.ok(first.id);
    const copy = load(new Map(first.stored));
    assert.notEqual(copy.id, first.id);
    first.fire("pagehide");
    const again = load(first.stored);
    assert.equal(again.id, first.id);
    assert.notEqual(load(new Map(again.stored)).id, first.id);
    // The browser shows the page again from its cache.
    again.fire("pagehide");
    again.fire("pageshow");
    assert.notEqual(load(new Map(again.stored)).id, first.id);

    globalThis.window = { addEventListener() {} };
    globalThis.sessionStorage = { getItem() { throw new Error("blocked"); } };
    claimOwner();
    assert.ok(window.openHighwayOwner);
  } finally { delete globalThis.window; delete globalThis.sessionStorage; }
});

test("a panel belongs to the window that opened it, as long as that window can be reached", () => {
  const opener = (value) => { globalThis.window = value; return openingOwner(); };
  try {
    assert.equal(opener({ opener: { openHighwayOwner: "main" } }), "main");
    assert.equal(opener({ opener: {} }), undefined);
    assert.equal(opener({ opener: null }), undefined);
    assert.equal(opener({ opener: { get openHighwayOwner() { throw new Error("cross-origin"); } } }), undefined);
  } finally { delete globalThis.window; }
});
