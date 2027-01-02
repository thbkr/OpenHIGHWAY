import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { createClient, HttpTransport } = await load("transport/client");
const { MockTransport } = await load("transport/mockClient");
const { fitCamera, dragCamera, zoomCamera, intersectDie, around, layerHint, fullSlice, slice } = await load("layout3dCamera");
const { preview } = await load("useLayout3dFrame");

const die = [0, 0, 200, 200], document_id = "demo_soc";
const camera = fitCamera(die, 6.65, 6, 2);
const viewport = { document_id, camera, width_px: 800, height_px: 400, interactive: false };
const pick = { viewport, x_px: 400, y_px: 200, project_id: "soc" };
const scan = { document_id, roi_bounds_um: [90,90,110,110] };

test("camera operates in physical coordinates and keeps pan in the die plane", () => {
  assert.deepEqual(camera.target_um, [100,100,3.325]);
  assert.equal(fitCamera(die, 6.65, 6, 1, "Top").pitch_deg, 89);
  assert.ok(fitCamera(die, 6.65, 6, .6).distance_um > camera.distance_um);
  assert.equal(dragCamera(camera, 100, 1000, false, 400).pitch_deg, 89);
  assert.equal(dragCamera(camera, 100, -1000, false, 400).pitch_deg, 2);
  const pan = dragCamera(camera, 40, 10, true, 400);
  assert.notDeepEqual(pan.target_um, camera.target_um);
  assert.equal(pan.target_um[2], camera.target_um[2]);
  assert.equal(zoomCamera(camera, -10000, die).distance_um, 2);
  assert.equal(zoomCamera(camera, 10000, die).distance_um, 1200);
  assert.equal(preview(viewport).width_px, 440);
  assert.equal(preview({ ...viewport, height_px: 4000 }).height_px, 900);
  assert.equal(preview(viewport).interactive, true);
});

test("ROI clipping, slice separation and signoff rule hints", () => {
  assert.equal(intersectDie([-10,-10,220,220], die), undefined);
  assert.equal(intersectDie([220,0,300,10], die), undefined);
  assert.deepEqual(around([2,195], 15, die), [0,180,17,200]);
  const clipped = slice(fullSlice, "z", "min", 100);
  assert.equal(clipped.z_min_frac, .98);
  assert.equal(slice(clipped, "z", "max", 1).z_max_frac, 1);
  const layers = ["via", "met1", "met2", "TopMetal2"].map(name => ({ name }));
  assert.equal(layerHint({ rule: "met2.2", label: "M1" }, layers), "met2");
  assert.equal(layerHint({ details: "M1 enclosure" }, layers), "met1");
  assert.equal(layerHint({ label: "TOPMETAL2 spacing" }, layers), "TopMetal2");
  assert.equal(layerHint({ label: "unresolved" }, layers), undefined);
});

test("SKY130 mock scan, depth limits, ray hits, visibility, clipping and overlay priority", async () => {
  const client = new MockTransport();
  const stack = await client.getLayoutStack(document_id);
  assert.equal(stack.layers.at(-1).z_max_um, stack.total_height_um);
  const all = await client.analyzeViaPillars({ document_id, max_pillars: 2 });
  assert.ok(all.total_pillars_found >= 3 && all.truncated && all.pillars.length === 2);
  assert.equal((await client.analyzeViaPillars({ document_id, min_stack_depth: 5 })).total_pillars_found, 0);
  const { pillars } = await client.analyzeViaPillars(scan);
  assert.equal(pillars.length, 1);
  assert.ok(pillars[0].single_cut_risk);
  const top = { ...viewport, camera: fitCamera(die, 6.65, 6, 2, "Top", "orthographic") };
  const hit = async opts => (await client.pickLayout3d({ ...pick, viewport: { ...top, ...opts } })).hit;
  assert.equal((await hit({})).layer_name, "met5");
  assert.equal((await hit({ visible_layers: [[69,44]] })).layer_name, "via2");
  assert.equal(await hit({ clip: { ...fullSlice, x_min_frac: .75 } }), undefined);
  assert.equal((await hit({ overlay_boxes: [{ id: "drc", kind: "drc_violation", bounds_um: [99,99,101,101] }] })).overlay_id, "drc");
  assert.equal((await client.pickLayout3d({ ...pick, x_px: 0, y_px: 0 })).hit, undefined);
});

test("HTTP 3D requests preserve JSON and binary data and download the PNG", async t => {
  const calls = [], client = new HttpTransport("/lab");
  const bytes = new Uint8Array([137,80,78,71]);
  const anchor = { click() { this.clicked = true; } };
  globalThis.document = { createElement: tag => { assert.equal(tag, "a"); return anchor; } };
  t.after(() => { delete globalThis.document; });
  t.mock.method(globalThis, "fetch", async (path, options) => {
    calls.push([path, options.method, options.body && JSON.parse(options.body)]);
    return path.includes("render3d") ? new Response(bytes, { headers: { "Content-Type": "image/png" } }) : Response.json({});
  });
  await client.getLayoutStack("my dir/a#b");
  assert.deepEqual(await client.renderLayout3dFrame(viewport), new Uint8ClampedArray(bytes));
  await client.pickLayout3d(pick);
  await client.analyzeViaPillars(scan);
  assert.deepEqual(await client.exportLayout3dPng(viewport, "chip.png"), { saved: true, bytes: 4 });
  assert.ok(anchor.clicked && anchor.download === "chip.png" && anchor.href.startsWith("blob:"));
  assert.deepEqual(calls, [
    ["/lab/api/viz/stack?id=my%20dir%2Fa%23b", "GET", undefined],
    ["/lab/api/viz/render3d", "POST", viewport], ["/lab/api/viz/pick3d", "POST", pick],
    ["/lab/api/viz/via-pillars", "POST", scan], ["/lab/api/viz/render3d/png", "POST", viewport],
  ]);
});

test("Tauri binary IPC, save dialog cancellation and native PNG request", async t => {
  const calls = [];
  let path = null;
  globalThis.window = { __TAURI_INTERNALS__: { async invoke(cmd, args) {
    calls.push([cmd, args]);
    if (cmd === "render_layout_3d_frame") return new Uint8Array([1,2,3,255]).buffer;
    if (cmd === "plugin:dialog|save") return path;
    if (cmd === "save_layout_3d_png") return { output_path: path, bytes_written: 1024 };
  } } };
  t.after(() => { delete globalThis.window; });
  const client = await createClient();
  await client.getLayoutStack(document_id);
  assert.deepEqual([...await client.renderLayout3dFrame(viewport)], [1,2,3,255]);
  await client.pickLayout3d(pick);
  await client.analyzeViaPillars(scan);
  assert.deepEqual(calls, [["get_layout_stack", { documentId: document_id }], ["render_layout_3d_frame", { req: viewport }],
    ["pick_layout_3d", { req: pick }], ["analyze_via_pillars", { req: scan }]]);
  assert.deepEqual(await client.exportLayout3dPng(viewport, "chip.png"), { saved: false });
  assert.equal(calls.length, 5);
  assert.deepEqual(calls[4][1].options.filters, [{ name: "PNG Image", extensions: ["png"] }]);
  assert.equal(calls[4][1].options.defaultPath, "chip.png");
  path = "/lab/chip.png";
  assert.deepEqual(await client.exportLayout3dPng(viewport, "chip.png"), { saved: true, path, bytes: 1024 });
  assert.deepEqual(calls.at(-1), ["save_layout_3d_png", { req: { viewport, output_path: path } }]);
});
