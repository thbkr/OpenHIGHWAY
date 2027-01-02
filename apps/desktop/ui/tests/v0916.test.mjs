import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement, useState } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  esbuild: { jsx: "automatic" }, server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { formatOpValue, renderBreakable } = await vite.ssrLoadModule("/src/DeviceInspector.tsx");
const { useUndo } = await vite.ssrLoadModule("/src/undoStack.ts");
const { trackFieldEdit } = await vite.ssrLoadModule("/src/desktopInput.ts");

test("OP values use four significant digits or compact scientific notation within eight characters", () => {
  for (const [value, expected] of [
    [0, "0"], [-0, "0"], [0.01, "0.01"], [-0.01, "-0.01"], [99999, "100000"],
    [1e5, "1.00e5"], [-1e5, "-1.00e5"], [1.2424, "1.242"], [0.20842, "0.2084"],
    [42.583, "42.58"], [11442, "11440"], [68415000000000, "6.84e13"], [49397000000, "4.94e10"],
    [-0.090729, "-0.09073"], [-0.066264, "-0.06626"], [-0.32762, "-0.3276"], [0.017587, "0.01759"],
    [-5.22e-12, "-5.2e-12"], [-4.44e-16, "-4.4e-16"], [-5.22e-112, "-5e-112"],
    [0.000037029, "3.70e-5"], [0.0080835, "8.08e-3"], [-0.004625, "-4.63e-3"],
    [-0.004624999999, "-4.62e-3"], [8.6734e-12, "8.67e-12"],
  ]) assert.equal(formatOpValue(value), expected, String(value));
});

test("device labels offer a break after every dot and underscore without changing the name", () => {
  const html = name => renderToStaticMarkup(createElement("span", null, renderBreakable(name)));
  assert.equal(html("xcurrent_mirror_left.xm1"), "<span>xcurrent_<wbr/>mirror_<wbr/>left.<wbr/>xm1</span>");
  assert.equal(html("xldo_main.xbg.xm1"), "<span>xldo_<wbr/>main.<wbr/>xbg.<wbr/>xm1</span>");
  assert.equal(html("nshort_model"), "<span>nshort_<wbr/>model</span>");
  assert.equal(html("xm1"), "<span>xm1</span>");
});

test("undoNotice restores the removal in one step and redo recovers the intervening edit", t => {
  globalThis.HTMLElement = class { matches() { return true; } };
  globalThis.document = { activeElement: null };
  t.after(() => {
    trackFieldEdit({ type: "blur" });
    delete globalThis.document;
    delete globalThis.HTMLElement;
  });
  const project = pads => ({ id: "chip", floorplan: { padring: { pads } } });
  const initial = project([{ instance_name: "a" }, { instance_name: "b" }]);
  const edited = project([{ instance_name: "a", cell_name: "abc" }]);
  const message = "Removed pad b";
  // Drive the real hook through one state transition per render.
  let phase = 0;
  function Scenario() {
    const [current, update] = useState(initial);
    const history = useUndo(current, update, false);
    switch (phase++) {
      case 0:
        history.edit(project([{ instance_name: "a" }]), message);
        break;
      case 1: {
        const field = Object.assign(new HTMLElement(), { value: "" });
        document.activeElement = field;
        trackFieldEdit({ type: "focus", target: field });
        field.value = "abc";
        trackFieldEdit({ type: "input", target: field });
        history.edit(edited);
        break;
      }
      case 2:
        assert.equal(history.notice, message);
        history.undoNotice();
        break;
      case 3:
        assert.deepEqual(current.floorplan, initial.floorplan);
        assert.equal(history.notice, "");
        assert.equal(history.canUndo, false);
        assert.equal(history.canRedo, true);
        history.redo();
        break;
      case 4:
        assert.deepEqual(current.floorplan, edited.floorplan);
        assert.equal(history.notice, "");
        break;
    }
    return null;
  }
  renderToStaticMarkup(createElement(Scenario));
  assert.equal(phase, 5);
});
