import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { MockTransport, projects: [project, counter] } = await load("transport/mockClient.ts");
const { timingMarker } = await load("signoffCanvas.ts");

test("v0.7 HTTP bodies, encoded project IDs and snake_case IPC commands", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const id = "core/1 #2";
  for (const [name, req, path, command] of [
    ["getLayoutOverlays", id, "viz/overlays/core%2F1%20%232", "get_layout_overlays"],
    ["inspectLayoutPoint", { project_id: id, document_id: "chip.gds", x_um: 3, y_um: 2, visible_layers: [[2, 0]] },
      "viz/inspect-point", "inspect_layout_point"],
    ["runCdcAudit", { project }, "rtl/cdc-audit", "run_cdc_audit"],
    ["runSdcAudit", { project }, "digital/sdc-audit", "run_sdc_audit"],
    ["generateTrrReport", { project, include_cdc_audit: false, include_layout_snapshot: true, output_path: "soc.html" },
      "digital/trr-report", "generate_trr_report"],
  ]) {
    const get = req === id;
    await http[name](req);
    assert.deepEqual(calls.pop(), [get ? "GET" : "POST", "/api/" + path, get ? undefined : req]);
    await ipc[name](req);
    assert.deepEqual(calls.pop(), [command, get ? { project_id: id } : { req }]);
  }
});

test("heatmap extents and flight lines match the corresponding design paths, even with missing paths", async () => {
  const client = new MockTransport();
  const { markers, heatmaps } = await client.getLayoutOverlays(project.id);
  assert.deepEqual(heatmaps.map(m => m.kind), ["ir_drop", "congestion", "density"]);
  for (const m of heatmaps) {
    assert.equal(m.values.length, m.cols * m.rows);
    assert.equal(m.min_value, Math.min(...m.values));
    assert.equal(m.max_value, Math.max(...m.values));
  }
  const { critical_paths } = await client.getDesignReport(project.id);
  for (const path of critical_paths) {
    const marker = timingMarker(path, [...markers].reverse());
    const [a, b, c, d] = marker.bounds_um;
    assert.ok(marker.waypoints_um.length > 2);
    assert.ok(marker.waypoints_um.every(([x, y]) => a <= x && x <= c && b <= y && y <= d));
    assert.equal(timingMarker(path, markers.filter(m => m !== marker)), undefined);
  }
  assert.deepEqual((await client.getLayoutOverlays("unknown")).markers, []);
});

test("point inspection respects layer masks, radius, empty space and unknown documents", async () => {
  const client = new MockTransport();
  const req = { document_id: "demo_soc", x_um: 100, y_um: 100 };
  const { hits } = await client.inspectLayoutPoint(req);
  assert.equal(hits[0].kind, "instance");
  assert.equal(hits[0].worst_slack_ns, -.15);
  assert.deepEqual((await client.inspectLayoutPoint({ ...req, visible_layers: [[69, 20]] })).hits.map(h => h.layer), ["met2"]);
  assert.deepEqual((await client.inspectLayoutPoint({ ...req, y_um: 116.25, x_um: 97 })).hits, []);
  const near = { ...req, y_um: 100.3, visible_layers: [[65, 20]] };
  assert.equal((await client.inspectLayoutPoint({ ...near, radius_um: 0 })).hits.length, 0);
  assert.equal((await client.inspectLayoutPoint({ ...near, radius_um: .4 })).hits.length, 1);
  await assert.rejects(client.inspectLayoutPoint({ ...req, document_id: "absent.def" }));
});

test("CDC matrix counts agree with jumps into actual RTL and audit states cover single and multiple clocks", async () => {
  const client = new MockTransport();
  const audit = await client.runCdcAudit({ project });
  assert.equal(audit.passed, false);
  for (const cell of audit.matrix) {
    assert.equal(cell.violation_count, audit.violations.filter(v =>
      v.src_clock === cell.src_clock && v.dst_clock === cell.dst_clock).length);
  }
  for (const v of audit.violations) {
    const { content } = await client.readWorkspaceFile(v.file_path);
    assert.ok(content.split("\n")[v.line - 1].includes(v.signal));
  }
  assert.equal((await client.runSdcAudit({ project })).missing_clock_groups, true);
  assert.equal((await client.runCdcAudit({ project: counter })).passed, true);
  assert.equal((await client.runSdcAudit({ project: counter })).unconstrained_endpoints, 0);
});

test("TRR writes escaped, selectable mock HTML, restricts paths and carries the latest review into the ZIP", async () => {
  const client = new MockTransport();
  for (const output_path of ["../outside.html", "outputs/wrong.pdf"])
    await assert.rejects(client.generateTrrReport({ project, output_path }));
  const trr = await client.generateTrrReport({ project, include_cdc_audit: false, include_layout_snapshot: false });
  assert.equal(trr.checklist.length, 8);
  assert.equal(trr.ready_for_tapeout, false);
  const { content } = await client.readWorkspaceFile(trr.html_path);
  assert.doesNotMatch(content, /CDC|<svg/);
  assert.ok(content.includes("SDC Audit"));
  assert.equal(trr.size_bytes, Buffer.byteLength(content));
  const zip = await client.exportTapeoutPackage({ project });
  assert.ok(zip.files.some(f => f.archive_path === "reports/trr_signoff_report.html"));
  const other = await client.generateTrrReport({ project: { ...counter, top_module: "<script>" }, output_path: "safe.html" });
  assert.equal(other.ready_for_tapeout, true);
  const html = (await client.readWorkspaceFile(other.html_path)).content;
  assert.ok(html.includes("&lt;script&gt;") && !html.includes("<script>") && html.includes("<svg"));
});
