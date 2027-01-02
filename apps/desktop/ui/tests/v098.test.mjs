import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { Summary } = await load("Dashboard.tsx");
const { timingOverview, pvtStatus, timingReportKey } = await load("timingOverview.ts");
const { StaCorners } = await load("DigitalSignoff.tsx");
const { orientationKey, snapshotSettings } = await load("floorplan.ts");
const { Pane } = await load("Pane.tsx");
const { cleanSetup } = await load("runSnapshots.ts");
const { overlaySession } = await load("overlayModel.ts");
const { findVoltage, waveformCorner } = await load("schematicProbes.ts");
const { stageTimes, rememberTimes } = await load("flowHistory.ts");
const { importMacro } = await load("macroImport.ts");
const render = (component, props) => renderToStaticMarkup(createElement(component, props));

test("overview highlights a negative WHS even with green setup and reports worst slew and cap counts", () => {
  const digital = { wns_ns: 0.6, tns_ns: 0, hold_wns_ns: -0.015 };
  const result = timingOverview({ digital, extra: { signoff: { max_slew_violations: 3 } } },
    [{ max_slew_violations: 2, max_cap_violations: 4, hold_wns_ns: 0.1 }]);
  assert.deepEqual(result, { whs: -0.015, slew: 3, cap: 4 });
  assert.match(render(Summary, { ...result, data: digital, backend: "orfs" }), /class="red">Hold WHS -0.015 ns/);
  assert.deepEqual(timingOverview({ extra: { whs_ns: -0.1, max_transition_violations: 6 } }),
    { whs: -0.1, slew: 6, cap: 0 });
});

test("a rerun invalidates the live report even if the endpoint and revision are unchanged", () => {
  const key = run_id => timingReportKey("chip", { run_id }, undefined, false, 0);
  assert.notEqual(key("old"), key("new"));
  assert.notEqual(key("new"), timingReportKey("chip", undefined, undefined, true));
});

test("a cancelled run never inherits a passing STA badge from a partial report", () => {
  const run = { succeeded: false, label: "flow", metrics: { extra: { cancelled: true } } };
  const status = pvtStatus(run);
  const html = render(StaCorners, { status, corners: [{ corner_name: "tt", passed: true }] });
  assert.match(html, /Cancelled/);
  assert.doesNotMatch(html, /Pass/);
  assert.equal(pvtStatus({ ...run, metrics: {} }), "Incomplete");
});

test("physical floorplan shortcuts work with Korean IME and ignore modifiers and repeat", () => {
  for (const [code, key, expected] of [["KeyR", "ㄱ", "r"], ["KeyH", "ㅗ", "h"], ["KeyV", "ㅍ", "v"]]) {
    assert.equal(orientationKey({ code, key }), expected);
    for (const flag of ["shiftKey", "metaKey", "ctrlKey", "altKey", "repeat"])
      assert.equal(orientationKey({ code, key, [flag]: true }), undefined);
  }
});

test("hidden Sweep controls are inert for native Undo, visible split panes remain editable", () => {
  const pane = visible => render(Pane, { name: "Sweep", visible, column: 3, children: createElement("input") });
  assert.match(pane(false), /inert=""/);
  assert.doesNotMatch(pane(true), /inert/);
});

test("overlay analysis and cursor positions survive Single View within the owning project", () => {
  const saved = overlaySession();
  saved.analysis = "ac";
  saved.positions.set("ac", [100, 1e6]);
  const next = overlaySession();
  assert.equal(next.analysis, undefined);
  assert.equal(next.positions.size, 0);
  assert.deepEqual(saved.positions.get(saved.analysis), [100, 1e6]);
});

test("schematic voltage prefers the OP corner and falls back if it has no such net", async () => {
  const files = ["sim_ss/tran.raw", "out\\sim_tt_25c\\ac.raw"].map(path => ({ path, format: "spice_raw" }));
  const search = omit => findVoltage("out", files, undefined, async path => ({
    signals: path === omit ? [] : [{ id: "v(out)", name: "v(out)" }],
  }), () => false, "tt_25c");
  assert.equal(waveformCorner((await search()).path), "tt_25c");
  assert.equal((await search(files[1].path)).path, files[0].path);
});

test("removing the last analysis returns the clean manifest without hiding unrelated changes", () => {
  for (const saved of [undefined, null, {}, { analyses: [] }, { layout_path: "a.mag" }]) {
    assert.equal(cleanSetup({ ...saved, analyses: [] }, saved), saved);
    assert.deepEqual(cleanSetup({ ...saved, analyses: [{ kind: "op" }] }, saved).analyses, [{ kind: "op" }]);
  }
  assert.equal(cleanSetup({ analyses: [], layout_path: "new.mag" }, {}).layout_path, "new.mag");
});

test("restore synchronizes bounds and pin groups and preserves unrelated floorplan settings", () => {
  const pins = [{ edge: "west", patterns: ["in*"] }];
  const result = snapshotSettings({ backend_id: "orfs", floorplan: { snap_grid_um: 5, macro_placements: [] } },
    { die_area: "0 0 200 200", core_area: [1, 2, 190, 190], floorplan: { io_pin_groups: pins } });
  assert.deepEqual(result.floorplan, { snap_grid_um: 5, macro_placements: [], io_pin_groups: pins,
    die_area_um: [0, 0, 200, 200], core_area_um: [1, 2, 190, 190] });
  assert.ok(!("floorplan" in result.config));
});

test("stage timestamps survive backend changes and use archived logs for older runs", t => {
  const map = new Map();
  globalThis.localStorage = { getItem: k => map.get(k), setItem: (k, v) => map.set(k, v) };
  t.after(() => { delete globalThis.localStorage; });
  const run = { run_id: "new", project_id: "chip", backend_id: "orfs", pdk: "p" };
  const start = "2026-01-01T00:00:00Z", end = "2026-01-01T00:00:10Z";
  const nodes = [{ id: "place" }];
  const timed = [{ id: "place", started_at: start, finished_at: end }];
  rememberTimes(run, timed);
  assert.deepEqual(stageTimes(nodes, run, []), timed);
  assert.deepEqual(stageTimes(nodes, { ...run, backend_id: "other" }, []), nodes);
  assert.deepEqual(stageTimes(nodes, { ...run, run_id: "old" }, [end, start].map(timestamp =>
    ({ timestamp, node_id: "place" }))), timed);
});

test("approved macro conflict imports all views into one new directory", async () => {
  const pack = { projectPath: "old/a.ohw", result: { macro_reference: { name: "ram", lef_path: "ram.lef", gds_path: "ram.gds" } } };
  const result = await importMacro({ importFilesToWorkspace: async ({ target_dir, source_paths }) =>
    target_dir.includes("views-") ? { imported_paths: source_paths.map(p => target_dir + "/" + p), skipped: [] }
      : { imported_paths: [], skipped: ["ram.gds already exists with other content"] }
  }, pack, "host/top.ohw", async () => true);
  assert.match(result.macro_reference.lef_path, /views-.*\/ram.lef/);
});
